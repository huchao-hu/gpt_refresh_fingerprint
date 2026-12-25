-- 登录起点不能由最近一次验证或拉取的时间推断。仅旧 iCloud 服务会话需重新登录。
ALTER TABLE mail_auth ADD COLUMN icloud_login_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE mail_auth ADD COLUMN icloud_renew_at INTEGER NOT NULL DEFAULT 0;
UPDATE mail_auth SET status='REAUTH', protected_value=X''
 WHERE channel='SERVICE' AND status='READY'
 AND account_id IN (SELECT id FROM mail_account WHERE service='ICLOUD');
PRAGMA user_version=8;
