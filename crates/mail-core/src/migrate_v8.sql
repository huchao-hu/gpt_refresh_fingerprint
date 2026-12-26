-- 旧会话没有登录起点，保留现有凭据。首次检查会向 Apple 验证，不从本机时间推断会话失效。
ALTER TABLE mail_auth ADD COLUMN icloud_login_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE mail_auth ADD COLUMN icloud_renew_at INTEGER NOT NULL DEFAULT 0;
PRAGMA user_version=8;
