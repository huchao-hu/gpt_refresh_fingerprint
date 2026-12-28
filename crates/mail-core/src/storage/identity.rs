//! 主邮箱以服务和登记地址标识。直收入口和普通隐私地址另行核对归属。
use super::*;

#[derive(PartialEq)]
struct PendingReview {
    id: String,
    revision: i64,
}

#[derive(PartialEq, Eq)]
enum AddMode {
    Verify,
    Later,
    Legacy,
}

pub(crate) struct NewAccount<'a> {
    account: &'a Account,
    pub host: &'static str,
    pub login: &'a str,
    pub folder: &'a str,
    login_state: &'static str,
    review: Option<PendingReview>,
}

impl<'a> NewAccount<'a> {
    pub fn verify(db: &Connection, account: &'a Account) -> Result<Self> {
        Self::prepare(db, account, AddMode::Verify)
    }

    pub fn later(tx: &Transaction<'_>, account: &'a Account) -> Result<String> {
        Self::prepare(tx, account, AddMode::Later)?.write(tx)
    }

    // 旧 saveAccount 接口允许短用户名，且省略登录名时沿用登记地址。
    pub(super) fn legacy(tx: &Transaction<'_>, account: &'a Account) -> Result<String> {
        Self::prepare(tx, account, AddMode::Legacy)?.write(tx)
    }

    fn prepare(db: &Connection, account: &'a Account, mode: AddMode) -> Result<Self> {
        let address = &account.address;
        if !address.id.is_empty()
            || (mode != AddMode::Legacy && (address.state.is_some() || address.revision != 0))
        {
            return Err("添加邮箱不能修改已有资料".into());
        }
        label_ok(&address.label)?;
        let (host, mut login, folder) = connection(account)?;
        let mut login_state = "NORMAL";
        if account.service == "ICLOUD" {
            match mode {
                AddMode::Later if account.imap_login.trim().is_empty() => login_state = "UNSET",
                AddMode::Legacy if account.imap_login.trim().is_empty() => {
                    let taken = db.prepare_cached(
                        "SELECT 1 FROM mail_address WHERE email_key=? AND account_service='NETEASE163'"
                    )?.exists([email_key(login)?])?;
                    login_state = if taken { "UNSET" } else { "LEGACY" };
                }
                AddMode::Legacy => {}
                _ => {
                    email_key(login).map_err(|_| INCOMPLETE_LOGIN)?;
                }
            }
            if login_state == "UNSET" {
                login = "";
            }
        }
        let review = check_identity(db, account, login)?;
        Ok(Self {
            account,
            host,
            login,
            folder,
            login_state,
            review,
        })
    }

    // 联网期间不持数据库锁，提交时不能把新出现或已变更的旧账户自动改成待配置。
    pub fn commit_verified(self, tx: &Transaction<'_>) -> Result<String> {
        if check_identity(tx, self.account, self.login)? != self.review {
            return Err("主邮箱资料已变化，请刷新后再添加".into());
        }
        self.write(tx)
    }

    fn write(self, tx: &Transaction<'_>) -> Result<String> {
        let t = now();
        if let Some(old) = self.review {
            if tx.execute("UPDATE mail_address SET revision=revision+1,updated_at=?3 WHERE id=?1 AND revision=?2",
                params![old.id,old.revision,t])? != 1 ||
                tx.execute("UPDATE mail_account SET imap_login_state='REVIEW',updated_at=?2
                    WHERE id=?1 AND imap_login_state='LEGACY'",params![old.id,t])? != 1 {
                return Err("旧邮箱资料已变化，请刷新后再添加".into());
            }
        }
        let a = self.account;
        let key = save_address(tx, &a.address, Some(&a.service))?;
        tx.execute("INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at,imap_login_state)
            VALUES(?1,?2,?3,993,?4,?5,1,?6,?6,?7)",params![key,a.service,self.host,self.login,self.folder,t,self.login_state])?;
        // QQ 和 iCloud 的直收入口由表触发器创建。
        if a.service == NETEASE {
            tx.execute(
                "INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
                VALUES(?1,?1,?2,?3,?3)",
                params![key, NETEASE, t],
            )?;
        }
        for channel in ["IMAP", "SERVICE"] {
            tx.execute("INSERT INTO mail_auth(account_id,channel,created_at,updated_at) VALUES(?1,?2,?3,?3)",params![key,channel,t])?;
        }
        edit_state(tx, &key, &a.address)?;
        Ok(key)
    }
}

fn check_identity(db: &Connection, a: &Account, login: &str) -> Result<Option<PendingReview>> {
    let key = email_key(&a.address.email)?;
    if let Some((kind, removed)) = db.prepare_cached(
        "SELECT kind,deleted_at<>0 FROM mail_address WHERE email_key=?1 AND account_service IN ('',?2)"
    )?.query_row(params![key,a.service], |r| Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?))).optional()? {
        return Err(if kind == "ALIAS" {
            "该地址已被隐私邮箱占用，请核对地址"
        } else if removed {
            "该类型的主邮箱已移除，请在批量管理中恢复"
        } else {
            "该类型的主邮箱已存在，请在已有邮箱中管理"
        }.into());
    }

    let logins = ImapLogins::load(db)?;
    if logins.icloud_owner(&key, "").is_some() {
        // 网易 163 只能用登记地址直收。唯一允许释放的占位值来自未使用的旧版同名 iCloud。
        if a.service == NETEASE {
            if let Some(review) = unused_legacy_login(db, &logins, &key)? {
                return Ok(Some(review));
            }
        }
        return Err(CONFLICTING_LOGIN.into());
    }
    if let Ok(login) = email_key(login) {
        if logins.conflict(db, &a.service, "", &login)?.is_some() {
            return Err(CONFLICTING_LOGIN.into());
        }
    }
    Ok(None)
}

fn unused_legacy_login(
    db: &Connection,
    logins: &ImapLogins,
    key: &str,
) -> Result<Option<PendingReview>> {
    let Some([owner]) = logins.owners.get(key).map(Vec::as_slice) else {
        return Ok(None);
    };
    // 修改过登录设置也会回到 PENDING。所有文件夹的进度、历史收件和过期授权都要保护。
    let review = db
        .prepare_cached(
            "SELECT d.revision FROM mail_address d JOIN mail_account a ON a.id=d.id
         JOIN mail_auth im ON im.account_id=a.id AND im.channel='IMAP'
         WHERE d.id=?1 AND d.email_key=?2 AND d.deleted_at=0 AND d.state='ACTIVE'
         AND a.service='ICLOUD' AND a.imap_login_state='LEGACY'
         AND im.status='PENDING' AND im.verified_at=0 AND length(im.protected_value)=0
         AND NOT EXISTS(SELECT 1 FROM mail_cursor WHERE account_id=?1)
         AND NOT EXISTS(SELECT 1 FROM mail_message WHERE account_id=?1)
         AND NOT EXISTS(SELECT 1 FROM mail_job WHERE account_id=?1 AND kind='RECEIVE')",
        )?
        .query_row(params![owner.id, key], |r| {
            Ok(PendingReview {
                id: owner.id.clone(),
                revision: r.get(0)?,
            })
        })
        .optional()?;
    if review.is_some() {
        ensure_idle(db, &owner.id)?;
    }
    Ok(review)
}
