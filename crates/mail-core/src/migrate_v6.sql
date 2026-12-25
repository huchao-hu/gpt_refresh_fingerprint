-- 登录验证时间与成功读取地址清单的时间独立。旧会话没有已知的上次拉取时间。
ALTER TABLE mail_auth ADD COLUMN last_pull_at INTEGER NOT NULL DEFAULT 0;
PRAGMA user_version=6;
