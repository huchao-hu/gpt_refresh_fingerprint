use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::Local;

mod summary;
pub use summary::SwitchSummary;

/// 单日志文件最大体积（2MB 自动轮转）
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

/// 线程安全审计日志器（落盘至 ~/.codex/fingerprint_guard.log，与现有脚本格式完全兼容）
pub struct AuditLogger {
    log_file: PathBuf,
    suspended: Mutex<bool>,
}

impl AuditLogger {
    pub fn new(log_file: PathBuf) -> Self {
        Self {
            log_file,
            suspended: Mutex::new(false),
        }
    }

    /// 和写日志共用同一把锁，返回时最后一次轮转、追加已经完成。
    pub fn suspend(&self, paused: bool) {
        *self.suspended.lock().unwrap_or_else(|e| e.into_inner()) = paused;
    }

    /// 迁移收尾时与日志追加、轮转串行，避免校验句柄短暂占用日志导致漏写。
    pub fn with_log_locked<T>(&self, check: impl FnOnce() -> T) -> T {
        let _guard = self.suspended.lock().unwrap_or_else(|e| e.into_inner());
        check()
    }

    pub fn info(&self, message: &str) {
        self.write_line("INFO", message);
    }

    pub fn warn(&self, message: &str) {
        self.write_line("WARN", message);
    }

    pub fn error(&self, message: &str) {
        self.write_line("ERROR", message);
    }

    /// 写入单条带本地时间戳的脱敏审计日志
    fn write_line(&self, level: &str, message: &str) {
        let Ok(suspended) = self.suspended.lock() else {
            return;
        };
        if *suspended {
            return;
        }
        if let Some(parent) = self.log_file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        // 超过 2MB 自动轮转，防止日志无限膨胀
        if let Ok(meta) = fs::metadata(&self.log_file) {
            if meta.len() > MAX_LOG_BYTES {
                let rotated = PathBuf::from(format!("{}.old", self.log_file.display()));
                let _ = fs::remove_file(&rotated);
                let _ = fs::rename(&self.log_file, &rotated);
            }
        }
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S");
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_file)
        {
            let _ = writeln!(file, "[{ts}] [{level}] {message}");
        }
    }

    /// 读取最近 max_lines 条日志用于前端实时展示
    pub fn read_recent_lines(&self, max_lines: usize) -> Vec<String> {
        read_tail_lines(&self.log_file, max_lines)
    }
}

/// 读取文件末尾 N 行（UTF-8 容错）
pub fn read_tail_lines(path: &Path, max_lines: usize) -> Vec<String> {
    fs::File::open(path)
        .and_then(|mut file| tail(&mut file, max_lines))
        .unwrap_or_default()
}

fn tail(file: &mut (impl Read + Seek), max_lines: usize) -> io::Result<Vec<String>> {
    tail_through(file, max_lines, None)
}

// 展示只需固定行数。汇总另需覆盖完整时间窗，按块向前扩展到边界，不把额外日志传给前端。
fn tail_through(
    file: &mut (impl Read + Seek),
    min_lines: usize,
    cutoff: Option<&str>,
) -> io::Result<Vec<String>> {
    if min_lines == 0 {
        return Ok(Vec::new());
    }
    let end = file.seek(SeekFrom::End(0))?;
    let mut size = end.min(8192);
    let mut bytes = Vec::new();
    loop {
        let start = end - size;
        file.seek(SeekFrom::Start(start))?;
        bytes.resize(size as usize, 0);
        file.read_exact(&mut bytes)?;
        // 非首块可能从半个字符或半行开始，舍弃不完整的首行。
        let complete = if start == 0 {
            &bytes[..]
        } else {
            bytes.splitn(2, |&b| b == b'\n').nth(1).unwrap_or_default()
        };
        let text = String::from_utf8_lossy(complete);
        let mut lines = Vec::new();
        let mut done = false;
        for line in text
            .lines()
            .rev()
            .map(str::trim_end)
            .filter(|s| !s.is_empty())
        {
            lines.push(line);
            if lines.len() >= min_lines
                && cutoff.map_or(true, |end| line.get(..21).is_some_and(|ts| ts <= end))
            {
                done = true;
                break;
            }
        }
        if start == 0 || done {
            lines.reverse();
            return Ok(lines.into_iter().map(str::to_owned).collect());
        }
        size = (size * 2).min(end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn tail_preserves_order_and_skips_blank_lines() {
        let mut log = Cursor::new(b"old\n  abc  \r\n \r\ninvalid\xff\nlast");
        assert_eq!(tail(&mut log, 2).unwrap(), ["invalid\u{fffd}", "last"]);
        assert_eq!(
            tail(&mut log, 4).unwrap(),
            ["old", "  abc", "invalid\u{fffd}", "last"]
        );
        assert!(tail(&mut log, 0).unwrap().is_empty());
        assert!(tail(&mut Cursor::new(b""), 80).unwrap().is_empty());
    }

    #[test]
    fn tail_handles_multibyte_text_across_block_boundaries() {
        let long = "日志".repeat(5000);
        let mut log = Cursor::new(format!("first\n{long}\r\n\n结束\n"));
        assert_eq!(tail(&mut log, 2).unwrap(), [long.as_str(), "结束"]);
    }

    #[test]
    fn normal_tail_fits_in_one_read() {
        let mut log = Cursor::new("short record\n".repeat(100_000));
        let lines = tail(&mut log, 80).unwrap();
        assert_eq!(lines.len(), 80);
        assert!(lines.iter().all(|s| s == "short record"));
    }
}
