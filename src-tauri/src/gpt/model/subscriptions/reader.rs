//! 用一条主键查询读取一组账号和计划。释放读游标后，按原顺序逐条解密并交付。
use super::*;
use crate::gpt::model::storage::record;
use crate::gpt::model::{Account, Status};

struct Pending {
    account: Account,
    stored: Stored,
    expires: u64,
    available: bool,
    readable: bool,
    had_plan_error: bool,
}

// 首次手动刷新时订阅表可能还没创建。位置由本地生成，所有账号编号都通过参数绑定。
fn query(installed: bool, len: usize) -> &'static str {
    const ACCOUNT: &str = "a.state,a.expires_at,a.email,a.note,a.method,a.sms,a.payment,
        a.login_error,a.token_error,a.trial_error,a.plan,a.plan_at AS account_plan_at,
        a.plan_source,a.plan_error,a.official_reason,a.revision AS account_revision,a.session";
    use std::sync::OnceLock;
    static SQL: [[OnceLock<String>; READ_GROUP]; 2] =
        [const { [const { OnceLock::new() }; READ_GROUP] }; 2];
    SQL[usize::from(installed)][len - 1].get_or_init(|| {
        let (columns, join) = if installed {
            (
                format!("{},", entry::COLUMNS),
                "LEFT JOIN subscriptions s ON s.account_id=a.id",
            )
        } else {
            (String::new(), "")
        };
        if len == 1 {
            return format!("SELECT {columns}{ACCOUNT} FROM accounts a {join} WHERE a.id=?1");
        }
        let values = (0..len)
            .map(|n| format!("({n},?)"))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "WITH picked(pos,id) AS (VALUES {values})
            SELECT {columns}{ACCOUNT},p.pos FROM picked p JOIN accounts a ON a.id=p.id {join}"
        )
    })
}

// 仅在本批次的阻塞读任务中使用。共用配置和 SQL 语句，各账号仍单独核对状态和会话。
pub(in crate::gpt) struct JobReader {
    db: Connection,
    config: Config,
    installed: bool,
    writable: bool,
    proxy: std::cell::OnceCell<R<Option<Zeroizing<String>>>>,
}

impl JobReader {
    pub fn snapshot(path: &Path) -> R<Self> {
        Self::open(path, OpenMode::ReadOnly)
    }

    pub fn confirm_proxy(path: &Path) -> R<Self> {
        Self::open(path, OpenMode::UpdateExisting)
    }

    pub fn needs_confirmation(&self) -> bool {
        !self.writable && !self.config.blocked && self.proxy.get().is_some_and(Result::is_err)
    }

    fn open(path: &Path, mode: OpenMode) -> R<Self> {
        let db = open(path, mode)?.ok_or(NOT_FOUND)?;
        let installed = installed(&db)?;
        let config = if installed {
            Config::load(&db)?
        } else {
            Config::default()
        };
        Ok(Self {
            db,
            config,
            installed,
            writable: matches!(mode, OpenMode::UpdateExisting),
            proxy: Default::default(),
        })
    }

    pub fn read(&self, id: &str, automatic: bool, at: u64) -> R<Option<Job>> {
        if automatic && !self.installed {
            return Ok(None);
        }
        let mut stmt = self
            .db
            .prepare_cached(query(self.installed, 1))
            .map_err(sql_error)?;
        let mut rows = stmt.query([id]).map_err(sql_error)?;
        let item = rows
            .next()
            .map_err(sql_error)?
            .map(|row| self.parse(row, id))
            .transpose()?;
        drop(rows);
        drop(stmt);
        self.activate(item, automatic, at)
    }

    pub fn read_each(
        &self,
        ids: &[String],
        automatic: bool,
        check: impl Fn(&str) -> R<()>,
        mut ready: impl FnMut(R<Option<Job>>) -> bool,
    ) -> R<()> {
        for group in ids.chunks(READ_GROUP) {
            // 单个任务直接交付。两个任务保留逐条读取，第二条可看见第一条交付后的修改。
            if group.len() < 3 || (automatic && !self.installed) {
                for id in group {
                    let item = check(id).and_then(|_| self.read(id, automatic, now()));
                    if !ready(item) {
                        return Ok(());
                    }
                }
                continue;
            }
            let mut items: Vec<_> = group.iter().map(|id| check(id).map(|_| None)).collect();
            {
                let params = group
                    .iter()
                    .zip(&items)
                    .map(|(id, item)| item.is_ok().then_some(id));
                let mut stmt = self
                    .db
                    .prepare(query(self.installed, group.len()))
                    .map_err(sql_error)?;
                let mut rows = stmt
                    .query(rusqlite::params_from_iter(params))
                    .map_err(sql_error)?;
                while let Some(row) = rows.next().map_err(sql_error)? {
                    let i: usize = row.get("pos").map_err(sql_error)?;
                    items[i] = self.parse(row, &group[i]).map(Some);
                }
            }
            for (id, item) in group.iter().zip(items) {
                let job = item.and_then(|pending| {
                    check(id)?;
                    self.activate(pending, automatic, now())
                });
                if !ready(job) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn parse(&self, row: &rusqlite::Row<'_>, id: &str) -> R<Pending> {
        let stored = if self.installed {
            Stored::from_row(row).map_err(|_| DAMAGED)?
        } else {
            Stored::Missing
        };
        let expires = row.get("expires_at").map_err(sql_error)?;
        let available = record::status(row).map_err(sql_error)? == Some(Status::Available);
        let readable = record::readable_details(row).map_err(sql_error)?;
        let mut info = Summary {
            id: id.to_owned(),
            email: row.get("email").map_err(sql_error)?,
            ..Default::default()
        };
        if readable {
            info.plan = row.get("plan").map_err(sql_error)?;
            info.plan_at = row.get("account_plan_at").map_err(sql_error)?;
            info.plan_source = row.get("plan_source").map_err(sql_error)?;
        }
        let had_plan_error = row
            .get_ref("plan_error")
            .map_err(sql_error)?
            .as_str()
            .is_ok_and(|error| !error.is_empty());
        let account = Account {
            info,
            revision: row.get("account_revision").map_err(sql_error)?,
            session: row.get("session").map_err(sql_error)?,
            ..Default::default()
        };
        Ok(Pending {
            account,
            stored,
            expires,
            available,
            readable,
            had_plan_error,
        })
    }

    fn activate(&self, item: Option<Pending>, automatic: bool, at: u64) -> R<Option<Job>> {
        let Self { db, config, .. } = self;
        let Some(Pending {
            account,
            stored,
            expires,
            available,
            readable,
            had_plan_error,
        }) = item
        else {
            return if automatic {
                Ok(None)
            } else {
                Err(NOT_FOUND.into())
            };
        };
        let id = &account.info.id;
        let (revision, period, tier, planned, due, was_invalid) = match stored {
            Stored::Damaged => return Err(DAMAGED.into()),
            Stored::Missing => (None, 0, 0, 0, None, false),
            Stored::Valid(entry) => {
                let failed = entry.failure == "authorization" || entry.authorized_until <= at;
                (
                    Some(entry.revision),
                    entry.period,
                    entry.tier,
                    entry.plan_at,
                    entry.item(config, id, at).next_at,
                    failed,
                )
            }
        };
        if automatic && due.is_none_or(|next| next > at) {
            return Ok(None);
        }
        if !available || (expires != 0 && expires <= at) {
            return Err(NO_AUTH.into());
        }
        let proxy = self
            .proxy
            .get_or_init(|| {
                config.open_proxy().inspect_err(|_| {
                    if self.writable && !config.blocked {
                        let _ = config.block_proxy(db);
                    }
                })
            })
            .clone()?;
        let session = if readable {
            account
                .session()
                .ok()
                .flatten()
                .filter(|session| {
                    !session.workspace.is_empty()
                        && !session.access.is_empty()
                        && (session.expires == 0 || session.expires > at)
                })
                .map(Box::new)
        } else {
            None
        };
        let before = AccountSnapshot {
            id: account.info.id,
            email: account.info.email,
            revision: account.revision,
            session: account.session,
            expires,
            plan: account.info.plan,
            plan_at: account.info.plan_at,
            plan_source: account.info.plan_source,
            had_plan_error,
        };
        Ok(Some(Job {
            account: before,
            session,
            proxy,
            proxy_revision: config.proxy_revision,
            period,
            tier,
            planned,
            interval: config.interval(period, tier),
            due,
            automatic,
            revision,
            was_invalid,
            observed_at: None,
        }))
    }
}
