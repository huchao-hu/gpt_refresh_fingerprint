//! 只在设置弹窗需要时读取进度。按当前有效间隔汇总，每个账号只有一行，手动和自动不会重复相加。
use super::*;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

pub(in crate::gpt) struct Snapshot {
    pub groups: Vec<Group>,
    pub concurrency: usize,
    pub manual_concurrency: usize,
    pub blocked: bool,
}

impl Snapshot {
    fn new(config: Config, groups: Vec<Group>) -> Self {
        Self {
            groups,
            concurrency: config.concurrency,
            manual_concurrency: config.manual_concurrency,
            blocked: config.blocked,
        }
    }

    pub fn unclaimed(&self) -> u64 {
        self.groups.iter().map(|group| group.queued).sum()
    }
}

#[derive(Default, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub(in crate::gpt) struct Group {
    minutes: u64,
    total: u64,
    confirmed: u64,
    automatic: u64,
    manual_only: u64,
    no_paid: u64,
    queued: u64,
    waiting: u64,
    oldest_at: Option<u64>,
}

pub(in crate::gpt) fn read_progress(
    path: &Path,
    version: u64,
    excluded: &[String],
    running: &[String],
    at: u64,
    writers: &Arc<AtomicUsize>,
    mut waiting: impl FnMut(&str) -> R<Option<Vec<String>>>,
) -> R<Option<Snapshot>> {
    let _stage = measure(Stage::SubscriptionProgress);
    if writers.load(Ordering::Acquire) > 0 {
        return Ok(None);
    }
    let Some(mut db) = open(path, OpenMode::Page { read_only: true })? else {
        return empty(version).map(Some);
    };
    // 只在手动排队溢出时分段建临时索引，避免全部编号常驻或重复计数。
    // 在主库统计事务前完成，期间不阻塞订阅写入。临时队列改变时放弃本次统计。
    let Some(page) = waiting("")? else {
        return Ok(None);
    };
    let spilled = !page.is_empty();
    if spilled {
        if !installed(&db)? {
            return empty(version).map(Some);
        }
        // 纯手动刷新无需遍历其余的手动编号。只探测自动名单的索引首项。
        let scheduled: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM subscriptions
                    INDEXED BY subscription_members WHERE period<>0)",
                [],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        if !scheduled {
            let config = Config::load(&db)?;
            if config.revision != version {
                return Err(STALE.into());
            }
            return Ok(Some(Snapshot::new(config, Vec::new())));
        }
        if !index_waiting(&mut db, page, waiting, writers, running)? {
            return Ok(None);
        }
    }
    let tx = db.transaction().map_err(sql_error)?;
    if !spilled && !installed(&tx)? {
        return empty(version).map(Some);
    }
    let config = Config::load(&tx)?;
    if config.revision != version {
        return Err(STALE.into());
    }
    // 仅这条只读连接让位于结果写回。写方必须等本次快照释放读锁，期间计数不会降为零。
    // 放弃的统计不作为空名单返回。界面稍后重新取完整快照，不能拼接两个时刻的数据。
    let pending = Arc::clone(writers);
    tx.progress_handler(16384, Some(move || pending.load(Ordering::Acquire) > 0));
    let groups = match snapshot(&tx, &config, excluded, running, at, spilled) {
        Err(_) if writers.load(Ordering::Acquire) > 0 => return Ok(None),
        other => other?,
    };
    Ok(Some(Snapshot::new(config, groups)))
}

// 临时索引按页构建，设置窗口既不持有全部等待编号，也不需要长时间持有队列锁。
fn index_waiting(
    db: &mut Connection,
    mut page: Vec<String>,
    mut waiting: impl FnMut(&str) -> R<Option<Vec<String>>>,
    writers: &AtomicUsize,
    resident: &[String],
) -> R<bool> {
    db.execute_batch(
        "PRAGMA temp_store=FILE; PRAGMA temp.cache_size=-256;
        CREATE TEMP TABLE waiting(id TEXT PRIMARY KEY) WITHOUT ROWID;",
    )
    .map_err(sql_error)?;
    let tmp = db.transaction().map_err(sql_error)?;
    {
        // 按页批量绑定，完整页共用同一条语句，最后不足一页的编号也要纳入。
        let width = page.len();
        let sql = format!(
            "INSERT INTO temp.waiting(id) VALUES (?){}",
            ",(?)".repeat(width - 1)
        );
        let mut bulk = tmp.prepare(&sql).map_err(sql_error)?;
        let mut single = tmp
            .prepare("INSERT INTO temp.waiting(id) VALUES(?1)")
            .map_err(sql_error)?;
        for id in resident {
            single.execute([id]).map_err(sql_error)?;
        }
        while let Some(last) = page.last() {
            if writers.load(Ordering::Acquire) > 0 {
                return Ok(false);
            }
            if page.len() == width {
                bulk.execute(rusqlite::params_from_iter(&page))
                    .map_err(sql_error)?;
            } else {
                for id in &page {
                    single.execute([id]).map_err(sql_error)?;
                }
            }
            let Some(next) = waiting(last)? else {
                return Ok(false);
            };
            page = next;
        }
    }
    tmp.commit().map_err(sql_error)?;
    Ok(true)
}

fn empty(version: u64) -> R<Snapshot> {
    if version != 0 {
        return Err(STALE.into());
    }
    Ok(Snapshot {
        groups: Vec::new(),
        concurrency: Config::default().concurrency,
        manual_concurrency: Config::default().manual_concurrency,
        blocked: false,
    })
}

// 只取每组的一行统计。授权暂停、待核对退出、已取消指定的账号不计入分母。
// 时间窗口为 (at - interval, at]，错误和系统时钟回拨都不能延长上次成功。
fn snapshot(
    db: &Connection,
    config: &Config,
    excluded: &[String],
    running: &[String],
    at: u64,
    spilled: bool,
) -> R<Vec<Group>> {
    if config.blocked {
        return Ok(Vec::new());
    }
    let excluded = serde_json::to_string(excluded).map_err(|_| STALE)?;
    let running = if spilled {
        String::new()
    } else {
        serde_json::to_string(running).map_err(|_| STALE)?
    };
    let mut result = BTreeMap::new();
    // 常规路径没有代理故障、在途任务或退出限制，不为每一个账号重复做 JSON 集合判断。
    let groups = schedule::groups(db, config)?;
    let deferred = groups
        .iter()
        .any(|(key, _)| config.backoff.window(*key).is_some());
    let base = if deferred {
        "CASE WHEN ?6>0 AND base_at<=?7 AND (?8='[]' OR account_id NOT IN (SELECT value FROM json_each(?8)))
            THEN ?6 ELSE base_at END"
    } else {
        "base_at"
    };
    // 同一行的未领取数、重试数和最早到期时间只核对一次等待索引。
    let (join, idle) = if spilled {
        (
            "LEFT JOIN temp.waiting w ON w.id=account_id",
            "w.id IS NULL",
        )
    } else if running == "[]" {
        ("", "1")
    } else {
        ("", "account_id NOT IN (SELECT value FROM json_each(?5))")
    };
    let eligible = if excluded == "[]" {
        "1"
    } else {
        "account_id NOT IN (SELECT value FROM json_each(?9))"
    };
    let mut stmt = db.prepare(&format!(
        "WITH slots AS (
            SELECT confirmed_at,automatic_at,valid_until,retry_from,authorized_until,base_at,
                {base} + ?4 AS due, {idle} AS idle
            FROM subscriptions INDEXED BY subscription_members {join}
            WHERE period<>0 AND period=?1 AND tier BETWEEN ?2 AND ?11
              AND authorized_until>?3 AND failure<>'authorization' AND {READABLE}
              AND {eligible}
        )
        SELECT count(*),
               count(*) FILTER (WHERE confirmed_at>?10 AND confirmed_at<=?3),
               count(*) FILTER (WHERE automatic_at>?10 AND automatic_at<=?3),
               count(*) FILTER (WHERE confirmed_at>?10 AND confirmed_at<=?3 AND valid_until IS NULL),
               count(*) FILTER (WHERE idle AND due<=?3),
               count(*) FILTER (WHERE idle AND due>?3 AND due<authorized_until
                  AND (retry_from>0 OR due>base_at+?4)),
               min(due) FILTER (WHERE idle AND due<=?3),
               count(*) FILTER (WHERE confirmed_at>?10 AND confirmed_at<=?3 AND (automatic_at<=?10 OR automatic_at>?3))
        FROM slots"
    )).map_err(sql_error)?;
    for (key, seconds) in groups {
        let (period, tier) = if key < 0 { (-1, -key) } else { (key, 0) };
        let (failure, cutoff, except) = match config.backoff.window(key) {
            Some((cut, failed, ids)) => {
                (failed, cut, serde_json::to_string(ids).map_err(|_| STALE)?)
            }
            None => (0, 0, String::from("[]")),
        };
        let minutes = seconds / 60;
        stmt.query_row(
            params![
                period,
                tier,
                at,
                seconds,
                running,
                failure,
                cutoff,
                except,
                excluded,
                at.saturating_sub(seconds),
                if tier == 0 { 256 } else { tier }
            ],
            |r| {
                let total = r.get::<_, u64>(0)?;
                if total != 0 {
                    let group = result.entry(minutes).or_insert_with(|| Group {
                        minutes,
                        ..Group::default()
                    });
                    group.total += total;
                    group.confirmed += r.get::<_, u64>(1)?;
                    group.automatic += r.get::<_, u64>(2)?;
                    group.no_paid += r.get::<_, u64>(3)?;
                    group.queued += r.get::<_, u64>(4)?;
                    group.waiting += r.get::<_, u64>(5)?;
                    group.manual_only += r.get::<_, u64>(7)?;
                    if let Some(oldest) = r.get::<_, Option<u64>>(6)? {
                        group.oldest_at = Some(oldest.min(group.oldest_at.unwrap_or(oldest)));
                    }
                }
                Ok(())
            },
        )
        .map_err(sql_error)?;
    }
    Ok(result.into_values().collect())
}
