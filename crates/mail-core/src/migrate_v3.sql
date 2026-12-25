-- 仅 QQ 默认收件箱使用。旧原件按需核对，不在启动时解密、扫描或重写邮件内容。
ALTER TABLE mail_message ADD COLUMN qq_key BLOB;
ALTER TABLE mail_message ADD COLUMN qq_uidl BLOB;
CREATE UNIQUE INDEX qq_pop_identity ON mail_message(account_id,folder,uid_validity,qq_uidl)
 WHERE qq_uidl IS NOT NULL;
CREATE INDEX qq_cross_protocol ON mail_message(account_id,folder,uid_validity,qq_key,alias_id)
 WHERE qq_key IS NOT NULL;
PRAGMA user_version=3;
