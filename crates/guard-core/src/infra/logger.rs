use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::Local;

/// 单日志文件最大体积（2MB 自动轮转）
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

/// 线程安全审计日志器（落盘至 ~/.codex/fingerprint_guard.log，与现有脚本格式完全兼容）
pub struct AuditLogger {
    log_file: PathBuf,
    write_lock: Mutex<()>,
}

impl AuditLogger {
    pub fn new(log_file: PathBuf) -> Self {
        Self {
            log_file,
            write_lock: Mutex::new(()),
        }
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
        let Ok(_guard) = self.write_lock.lock() else {
            return;
        };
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
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<String> = text
        .lines()
        .map(|l| l.trim_end().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() <= max_lines {
        lines
    } else {
        lines[lines.len() - max_lines..].to_vec()
    }
}
