//! SQLite 列与资料字段的转换。列表和单条编辑使用同一套摘要映射。
use super::{sql_error, Account, Connection, Summary, DUPLICATE, ISOLATED, R};
use crate::gpt::model::{
    email_key, Confirmation, History, IsolatedSummary, OfficialRejection, Row, Status,
};
use rusqlite::{named_params, OptionalExtension, Row as SqlRow, ToSql};
use std::{borrow::Cow, sync::OnceLock};

// 复用现有试用错误列存放本地固定代码。读取时还原为独立标记，避免靠报错文案判断权限。
const TRIAL_RESTRICTED: &str = "gpt:trial_restricted";
const TRIAL_PRECHECK: &str = "gpt:trial_precheck:";

pub(super) fn trial_error(history: &History) -> Cow<'_, str> {
    if history.restricted {
        TRIAL_RESTRICTED.into()
    } else if history.precheck_failed {
        format!("{TRIAL_PRECHECK}{}", history.error).into()
    } else {
        history.error.as_str().into()
    }
}

impl Status {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Available => "available",
            Self::Retired => "retired",
            Self::OfficialDisabled => "officialDisabled",
        }
    }
}

pub(super) fn status(row: &SqlRow<'_>) -> rusqlite::Result<Option<Status>> {
    status_at(row, "state")
}

pub(super) fn status_at(
    row: &SqlRow<'_>,
    col: impl rusqlite::RowIndex,
) -> rusqlite::Result<Option<Status>> {
    Ok(match row.get_ref(col)?.as_str()? {
        "pending" => Some(Status::Pending),
        "available" => Some(Status::Available),
        "retired" => Some(Status::Retired),
        "officialDisabled" => Some(Status::OfficialDisabled),
        _ => None,
    })
}

pub(super) const DETAIL_FIELDS: [&str; 11] = [
    "email",
    "note",
    "method",
    "sms",
    "payment",
    "login_error",
    "token_error",
    "trial_error",
    "plan",
    "plan_source",
    "plan_error",
];

pub(super) fn readable_details(row: &SqlRow<'_>) -> rusqlite::Result<bool> {
    readable_details_at(row, &DETAIL_FIELDS, "official_reason")
}

// 按列名读取单条记录和按列号核对预览，使用同一套逐字段隔离规则。
pub(super) fn readable_details_at<I: rusqlite::RowIndex + Copy>(
    row: &SqlRow<'_>,
    fields: &[I],
    official_reason: I,
) -> rusqlite::Result<bool> {
    for &col in fields {
        if row.get_ref(col)?.as_str().is_err() {
            return Ok(false);
        }
    }
    Ok(row.get_ref(official_reason)?.as_str_or_null().is_ok())
}

// 按名称绑定一次，整页复用列号。视图与完整记录列顺序不同，不能硬编码下标。
macro_rules! summary_columns {
    ($($field:ident),+ $(,)?) => {
        pub(super) struct SummaryColumns { $($field: usize),+ }
        impl SummaryColumns {
            pub(super) fn bind(stmt: &rusqlite::Statement<'_>) -> rusqlite::Result<Self> {
                Ok(Self { $($field: stmt.column_index(stringify!($field))?),+ })
            }
        }
    };
}
summary_columns!(
    id,
    email,
    state,
    note,
    method,
    sms,
    payment,
    login_at,
    login_error,
    login_cancelled,
    expires_at,
    renewable,
    refreshed_at,
    plan,
    plan_at,
    plan_source,
    plan_error,
    token_attempted_at,
    token_error,
    token_cancelled,
    token_checked_at,
    token_value,
    trial_attempted_at,
    trial_error,
    trial_cancelled,
    trial_checked_at,
    trial_value,
    has_password,
    has_mfa,
    has_session,
    official_reason,
    official_at,
    login_attempted_at,
);

fn info(row: &SqlRow<'_>, c: &SummaryColumns) -> rusqlite::Result<Option<Summary>> {
    let Some(status) = status_at(row, c.state)? else {
        return Ok(None);
    };
    let Ok(trial_error) = row.get_ref(c.trial_error)?.as_str() else {
        return Ok(None);
    };
    let restricted = trial_error == TRIAL_RESTRICTED;
    let precheck = trial_error.strip_prefix(TRIAL_PRECHECK);
    // 可选时间损坏时只省略该时间，不影响同页的其他账号。
    let optional_time = |index: usize| -> rusqlite::Result<Option<u64>> {
        Ok(row
            .get::<_, Option<i64>>(index)?
            .filter(|t| (1..=8_640_000_000_000).contains(t))
            .map(|t| t as u64))
    };
    let Ok(code) = row.get_ref(c.official_reason)?.as_str_or_null() else {
        return Ok(None);
    };
    let (official_reason, official_at) = if status == Status::OfficialDisabled {
        (
            code.and_then(OfficialRejection::from_code),
            optional_time(c.official_at)?,
        )
    } else {
        (None, None)
    };
    Ok(Some(Summary {
        id: row.get(c.id)?,
        email: row.get(c.email)?,
        status,
        official_reason,
        official_at,
        official_unsaved: false,
        retirement_unsaved: false,
        logout_unsaved: false,
        login_attempted_at: optional_time(c.login_attempted_at)?,
        note: row.get(c.note)?,
        method: row.get(c.method)?,
        sms: row.get(c.sms)?,
        payment: row.get(c.payment)?,
        login_at: row.get(c.login_at)?,
        login_error: row.get(c.login_error)?,
        login_cancelled: row.get(c.login_cancelled)?,
        expires_at: row.get(c.expires_at)?,
        renewable: row.get(c.renewable)?,
        refreshed_at: row.get(c.refreshed_at)?,
        plan: row.get(c.plan)?,
        plan_at: row.get(c.plan_at)?,
        plan_source: row.get(c.plan_source)?,
        plan_error: row.get(c.plan_error)?,
        token: History {
            attempted_at: row.get(c.token_attempted_at)?,
            error: row.get(c.token_error)?,
            cancelled: row.get(c.token_cancelled)?,
            checked_at: row.get(c.token_checked_at)?,
            value: row.get(c.token_value)?,
            restricted: false,
            precheck_failed: false,
        },
        trial: History {
            attempted_at: row.get(c.trial_attempted_at)?,
            error: if restricted {
                "试用查询受限".into()
            } else {
                precheck.unwrap_or(trial_error).into()
            },
            restricted,
            precheck_failed: precheck.is_some(),
            cancelled: row.get(c.trial_cancelled)?,
            checked_at: row.get(c.trial_checked_at)?,
            value: row.get(c.trial_value)?,
        },
    }))
}

pub(super) fn isolated_summary(row: &SqlRow<'_>) -> rusqlite::Result<IsolatedSummary> {
    // 只有出现损坏时才逐项恢复，避免给正常分页增加额外的查询和解密。
    let text = |name: &str, limit: usize| -> rusqlite::Result<Option<String>> {
        Ok(row
            .get_ref(name)?
            .as_str()
            .ok()
            .filter(|s| s.len() <= limit * 4 && s.chars().count() <= limit && !s.contains('\0'))
            .map(str::to_owned))
    };
    let stamp = |name: &str| -> rusqlite::Result<Option<u64>> {
        Ok(u64::try_from(row.get::<_, i64>(name)?)
            .ok()
            .filter(|&n| n <= 8_640_000_000_000))
    };
    let confirmation = |time: &str, value: &str| -> rusqlite::Result<Option<Confirmation>> {
        let checked_at = stamp(time)?;
        let value = match row.get::<_, Option<i64>>(value)? {
            Some(0) => Some(false),
            Some(1) => Some(true),
            None if checked_at == Some(0) => None,
            _ => return Ok(None),
        };
        Ok(Some(Confirmation { checked_at, value }))
    };
    Ok(IsolatedSummary {
        damaged: true,
        issue: ISOLATED,
        email: text("email", 254)?.filter(|s| email_key(s).is_ok()),
        note: text("note", 2000)?,
        method: text("method", 100)?,
        sms: text("sms", 100)?,
        payment: text("payment", 100)?,
        plan: text("plan", 32)?.filter(|s| {
            s.is_empty()
                || gpt_refresh_core::infra::plan_summary::explicit_plan(s) == Some(s.as_str())
        }),
        plan_at: stamp("plan_at")?,
        token: confirmation("token_checked_at", "token_value")?,
        trial: confirmation("trial_checked_at", "trial_value")?,
        login_at: stamp("login_at")?,
        expires_at: stamp("expires_at")?,
        refreshed_at: stamp("refreshed_at")?,
    })
}

pub(super) fn summary(row: &SqlRow<'_>) -> rusqlite::Result<Row<Summary>> {
    SummaryColumns::bind(row.as_ref())?.summary(row)
}

impl SummaryColumns {
    pub(super) fn summary(&self, row: &SqlRow<'_>) -> rusqlite::Result<Row<Summary>> {
        // SQLite 的 TEXT 可能含无效 UTF-8。只隔离该行，缺列、读盘错误等仍返回给调用方。
        let decoded = match info(row, self) {
            Err(
                rusqlite::Error::Utf8Error(_)
                | rusqlite::Error::FromSqlConversionFailure(_, rusqlite::types::Type::Text, _),
            ) => None,
            other => other?,
        };
        match decoded {
            Some(info) => Ok(Row::Normal {
                info,
                has_password: row.get(self.has_password)?,
                has_mfa: row.get(self.has_mfa)?,
                has_session: row.get(self.has_session)?,
            }),
            None => Ok(Row::Isolated(Box::new(isolated_summary(row)?))),
        }
    }

    pub(super) fn record(&self, row: &SqlRow<'_>) -> rusqlite::Result<Account> {
        let Some(info) = info(row, self)? else {
            return Ok(Account {
                issue: Some(ISOLATED),
                ..Default::default()
            });
        };
        let mut account = Account {
            info,
            password: row.get("password")?,
            mfa: row.get("mfa")?,
            session: row.get("session")?,
            revision: row.get("revision")?,
            ..Default::default()
        };
        if !account.session.is_empty() {
            match account.session() {
                Ok(Some(value)) if !value.chat_cookie.is_empty() => account.has_session = true,
                _ => account.issue = Some(ISOLATED),
            }
        }
        Ok(account)
    }
}

pub(super) fn record(row: &SqlRow<'_>) -> rusqlite::Result<Account> {
    SummaryColumns::bind(row.as_ref())?.record(row)
}

pub(super) fn write(conn: &Connection, account: &Account, existing: bool) -> R<()> {
    let a = &account.info;
    let note_key = a.note.to_lowercase();
    let fields = named_params! {
        ":id":a.id, ":email":a.email,
        ":note_key":note_key, ":status":a.status.key(), ":note":a.note,
        ":official_reason":a.official_reason.map(OfficialRejection::code),
        ":official_at":a.official_at, ":login_attempted_at":a.login_attempted_at,
        ":method":a.method, ":sms":a.sms, ":payment":a.payment,
        ":login_at":a.login_at, ":login_error":a.login_error, ":login_cancelled":a.login_cancelled,
        ":expires_at":a.expires_at, ":renewable":a.renewable, ":refreshed_at":a.refreshed_at,
        ":plan":a.plan, ":plan_at":a.plan_at, ":plan_source":a.plan_source, ":plan_error":a.plan_error,
        ":token_attempted_at":a.token.attempted_at, ":token_error":a.token.error,
        ":token_cancelled":a.token.cancelled, ":token_checked_at":a.token.checked_at,
        ":token_value":a.token.value, ":trial_attempted_at":a.trial.attempted_at,
        ":trial_error":trial_error(&a.trial), ":trial_cancelled":a.trial.cancelled,
        ":trial_checked_at":a.trial.checked_at, ":trial_value":a.trial.value,
        ":revision":account.revision, ":password":account.password, ":mfa":account.mfa, ":session":account.session
    };
    // 仅缓存从静态列名生成的 SQL，不保留连接、绑定参数或任何账号数据。
    static INSERT: OnceLock<String> = OnceLock::new();
    static UPDATE: OnceLock<String> = OnceLock::new();
    let statement = if existing { &UPDATE } else { &INSERT };
    let sql = statement.get_or_init(|| write_sql(fields, existing));
    let state: Option<String> = conn
        .query_row(sql, fields, |row| row.get(0))
        .optional()
        .map_err(sql_error)?;
    match state.as_deref() {
        Some("damaged") => Err(ISOLATED.into()),
        None if !existing => Err(DUPLICATE.into()),
        _ => Ok(()),
    }
}

fn write_sql(fields: &[(&str, &dyn ToSql)], existing: bool) -> String {
    let mut names = String::new();
    let mut values = String::new();
    for (name, _) in fields {
        if existing && matches!(*name, ":id" | ":email") {
            continue;
        }
        if !names.is_empty() {
            names.push(',');
            values.push(',');
        }
        names.push_str(&name[1..]);
        values.push_str(name);
    }
    if existing {
        format!(
            "UPDATE accounts SET ({names})=({values})
            WHERE id=:id AND email=:email AND ({names}) IS NOT ({values}) RETURNING state"
        )
    } else {
        format!("INSERT INTO accounts({names}) VALUES({values}) ON CONFLICT(email) DO NOTHING RETURNING state")
    }
}
