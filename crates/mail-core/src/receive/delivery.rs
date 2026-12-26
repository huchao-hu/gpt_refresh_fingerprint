use super::{imap, storage, Connection, Result, Settings};
use rusqlite::Row;
use std::collections::HashMap;

#[derive(Clone)]
pub(super) enum Address {
    Active(String),
    Disabled,
    Removed,
}
impl Address {
    pub(super) fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(if row.get::<_, i64>(2)? != 0 {
            Self::Removed
        } else if row.get_ref(1)?.as_str()? != "ACTIVE" {
            Self::Disabled
        } else {
            Self::Active(row.get(0)?)
        })
    }
}
#[derive(Default, Clone)]
pub(super) struct AddressBook {
    pub entries: HashMap<String, Address>,
    pub revision: i64,
    has_duck: bool,
    has_cloud: bool,
    pub direct_issue: Option<String>,
    registration: Option<String>,
    apple_login: Option<String>,
    pub conflicting_key: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(super) enum Delivery {
    Child(String),
    Direct,
    Fallback,
    Disabled,
    Removed,
    Unmatched,
}

impl Delivery {
    pub(super) fn alias<'a>(&'a self, owner: &'a str) -> Option<&'a str> {
        match self {
            Self::Child(id) => Some(id),
            Self::Direct | Self::Fallback => Some(owner),
            _ => None,
        }
    }
}

impl AddressBook {
    pub(super) fn load(db: &Connection, owner: &str, cfg: &Settings) -> Result<Self> {
        let (has_duck, has_cloud) = db
            .prepare_cached(
                "SELECT coalesce(max(a.service<>'ICLOUD'),0),coalesce(max(a.service='ICLOUD'),0)
            FROM mail_receive_route r JOIN mail_account a ON a.id=r.source_id WHERE r.target_id=?",
            )?
            .query_row([owner], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut book = Self {
            revision: crate::routing::epoch(db)?,
            has_duck,
            has_cloud,
            ..Default::default()
        };
        let mut query = db.prepare_cached(
            "SELECT id,state,deleted_at,email_key FROM mail_route_members WHERE target_id=?",
        )?;
        let mut rows = query.query([owner])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(3)?;
            if cfg.icloud() && row.get_ref(0)? == rusqlite::types::ValueRef::Text(owner.as_bytes())
            {
                // 主卡登记地址可能是另一个邮箱，不作为 iCloud 收件依据。
                book.registration = Some(key);
                continue;
            }
            book.entries.insert(key, Address::read(row)?);
        }
        if cfg.icloud() {
            let apple_login: String = db
                .prepare_cached("SELECT service_login FROM mail_account WHERE id=?")?
                .query_row([owner], |row| row.get(0))?;
            book.apple_login = crate::email_key(&apple_login).ok();
            match storage::icloud_direct_key(db, owner, &cfg.login) {
                Ok(email) => {
                    book.entries
                        .insert(email, Address::Active(owner.to_owned()));
                }
                Err(err)
                    if matches!(
                        err.0.as_str(),
                        storage::INCOMPLETE_LOGIN | storage::CONFLICTING_LOGIN
                    ) =>
                {
                    book.conflicting_key = crate::email_key(&cfg.login).ok();
                    book.direct_issue = Some(err.0);
                }
                Err(err) => return Err(err),
            }
        }
        Ok(book)
    }

    pub(super) fn missing(&self, cfg: &Settings, address: &str) -> bool {
        (((cfg.icloud() || self.has_cloud) && address.ends_with("@icloud.com"))
            || ((!cfg.icloud() || self.has_duck) && address.ends_with("@duck.com")))
            && !self.entries.contains_key(address)
            && self.registration.as_deref() != Some(address)
            && self.apple_login.as_deref() != Some(address)
            && !address.eq_ignore_ascii_case(&cfg.login)
    }

    pub(super) fn destination(
        &self,
        cfg: &Settings,
        owner: &str,
        mail: &imap::Fetched,
    ) -> Delivery {
        // metadata 已统一地址大小写和空格。只有明确的停收记录才会拦截转发。
        let mut child = None;
        let mut multiple = false;
        let mut disabled = false;
        let mut forwarded = mail.duck_relay;
        let mut direct = cfg.host == storage::NETEASE_HOST;
        for address in &mail.recipients {
            match self.entries.get(address) {
                Some(Address::Removed) => return Delivery::Removed,
                Some(Address::Disabled) => disabled = true,
                Some(Address::Active(id)) if id != owner => {
                    multiple |= child.is_some_and(|old| old != id);
                    child = Some(id);
                }
                Some(_) => direct = true,
                None if address.eq_ignore_ascii_case(&cfg.login) => direct = true,
                None => forwarded |= self.missing(cfg, address),
            }
        }
        if disabled {
            Delivery::Disabled
        } else if multiple {
            Delivery::Fallback
        } else if let Some(id) = child {
            Delivery::Child(id.clone())
        } else if forwarded {
            Delivery::Fallback
        } else if direct {
            Delivery::Direct
        } else {
            Delivery::Unmatched
        }
    }
}
