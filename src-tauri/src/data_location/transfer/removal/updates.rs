//! 只识别新进程启动后能逐项核实的两种更新。其他变化仍保留旧件。
use super::*;
use std::io::Seek;

const BADGES: &str = "cg_plan_badges_v1";
const MAX_PREFS: u64 = 4 * 1024 * 1024;

pub(super) fn supported(pair: &Pair<'_>) -> bool {
    let (old, new) = (&pair.source.item, &pair.target.item);
    old.kind == new.kind
        && old.name == new.name
        && matches!(
            (old.kind, old.name.to_str()),
            (3, Some("fingerprint_guard.log")) | (2, Some(PREFS))
        )
}

pub(super) fn verify(
    pair: &Pair<'_>,
    original: &mut File,
    reader: &mut Reader,
    stop: &AtomicBool,
) -> R<Option<(File, FileInfo)>> {
    check_stop(stop)?;
    let Some((mut destination, info)) = guarded_open(pair.dst, false, false)? else {
        return Ok(None);
    };
    if info.identity == *pair.source.identity {
        return Ok(None);
    }
    #[cfg(not(windows))]
    {
        FileExt::try_lock_shared(original).map_err(io)?;
        FileExt::try_lock_shared(&destination).map_err(io)?;
    }
    original.rewind().map_err(io)?;
    let (source, target) = (pair.source, pair.target);
    let size = source.item.size;
    let ok = match source.item.kind {
        // 轮转会替换日志句柄。必须是同一个日志文件增长，且旧内容逐字节完整保留。
        3 if source.hash == target.hash
            && size == target.item.size
            && info.identity == *target.identity
            && info.len > size =>
        {
            prefix_matches(original, &mut destination, size, reader, stop)?
        }
        // 保存偏好使用原子替换，目标身份可以更新。异常大文件不进入 JSON 比对。
        2 if size <= MAX_PREFS && info.len <= MAX_PREFS && target.item.size <= MAX_PREFS => {
            let mut before = vec![0; size as usize];
            let mut after = vec![0; info.len as usize];
            original.read_exact(&mut before).map_err(io)?;
            destination.read_exact(&mut after).map_err(io)?;
            check_stop(stop)?;
            preferences_match(&before, &after, source, target)
        }
        _ => false,
    };
    Ok(ok.then_some((destination, info)))
}

fn prefix_matches(
    original: &mut File,
    destination: &mut File,
    mut remaining: u64,
    reader: &mut Reader,
    stop: &AtomicBool,
) -> R<bool> {
    const BLOCK: usize = 16 * 1024;
    if reader.buf.len() < 2 * BLOCK {
        reader.buf.resize(2 * BLOCK, 0);
    }
    let (old, new) = reader.buf.split_at_mut(BLOCK);
    while remaining > 0 {
        check_stop(stop)?;
        let n = remaining.min(BLOCK as u64) as usize;
        original.read_exact(&mut old[..n]).map_err(io)?;
        destination.read_exact(&mut new[..n]).map_err(io)?;
        if old[..n] != new[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(true)
}

// 普通 JSON 对象解析会静默覆盖重名字段。清理时必须先排除重复键，再复用偏好白名单。
fn preferences(bytes: &[u8]) -> Option<Value> {
    struct Unique;
    impl<'de> serde::de::Visitor<'de> for Unique {
        type Value = Value;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("偏好设置对象")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
            let mut values = serde_json::Map::new();
            while let Some((key, value)) = map.next_entry::<String, String>()? {
                if values.insert(key, Value::String(value)).is_some() {
                    return Err(serde::de::Error::custom("偏好设置字段重复"));
                }
            }
            Ok(Value::Object(values))
        }
    }
    let mut input = serde_json::Deserializer::from_slice(bytes);
    let values = serde::Deserializer::deserialize_map(&mut input, Unique).ok()?;
    input.end().ok()?;
    prefs::check_values(&values).ok()?;
    Some(values)
}

fn preferences_match(before: &[u8], after: &[u8], source: &Entry, target: &Entry) -> bool {
    let (Some(mut old), Some(mut new)) = (preferences(before), preferences(after)) else {
        return false;
    };
    // 二次迁移会用前端快照重写设置。若清单两端不同，只接受从原件重新序列化
    // 后能精确复现目标摘要的情况，不能猜测已经被后续保存覆盖的迁移内容。
    if source.hash != target.hash || source.item.size != target.item.size {
        let Ok(bytes) = serde_json::to_vec(&old) else {
            return false;
        };
        if bytes.len() as u64 != target.item.size
            || FileHash::from(Sha256::digest(&bytes)) != target.hash
        {
            return false;
        }
    }
    let Some(Value::String(previous)) = old.as_object_mut().and_then(|m| m.remove(BADGES)) else {
        return false;
    };
    let Some(Value::String(current)) = new.as_object_mut().and_then(|m| m.remove(BADGES)) else {
        return false;
    };
    old == new && timestamps_advanced(&previous, &current)
}

fn timestamps_advanced(previous: &str, current: &str) -> bool {
    type Badges = Vec<(String, String, u64)>;
    let (Ok(old), Ok(new)) = (
        serde_json::from_str::<Badges>(previous),
        serde_json::from_str::<Badges>(current),
    ) else {
        return false;
    };
    if old.len() != new.len() {
        return false;
    }
    // 与 ui/plans.js 持久化的 [账号标识, 套餐, 秒时间戳] 及其有效范围一致。
    let mut seen = HashSet::new();
    let mut advanced = false;
    for ((key, plan, time), (next_key, next_plan, next_time)) in old.iter().zip(&new) {
        if key.trim().is_empty()
            || !seen.insert(key)
            || key != next_key
            || plan != next_plan
            || !matches!(
                plan.as_str(),
                "FREE"
                    | "GO"
                    | "PLUS"
                    | "PRO 100"
                    | "PRO 200"
                    | "PRO 500"
                    | "TEAM"
                    | "BUSINESS"
                    | "ENTERPRISE"
                    | "EDU"
            )
            || *time == 0
            || next_time < time
            || *next_time > 8_640_000_000_000
        {
            return false;
        }
        advanced |= next_time > time;
    }
    advanced
}
