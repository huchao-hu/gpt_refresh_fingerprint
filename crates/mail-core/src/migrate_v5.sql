-- 登录选择独立于旧资料包的原始地区，后者参与重复导入判断。
ALTER TABLE mail_auth ADD COLUMN login_region TEXT NOT NULL DEFAULT ''
 CHECK(login_region IN ('','CN','GLOBAL'));

-- 本地删除不回退 IMAP 游标。QQ 的另一条通道可能稍后才到，仅保留配对所需的收件标识。
CREATE TABLE mail_qq_seen(
 account_id TEXT NOT NULL, folder TEXT NOT NULL, uid_validity INTEGER NOT NULL,
 alias_id TEXT NOT NULL, uid INTEGER, uidl BLOB, fingerprint BLOB,
 FOREIGN KEY(account_id,alias_id) REFERENCES mail_alias(account_id,id),
 CHECK(uid IS NOT NULL OR uidl IS NOT NULL)
);
CREATE UNIQUE INDEX seen_pop ON mail_qq_seen(account_id,folder,uid_validity,uidl) WHERE uidl IS NOT NULL;
CREATE UNIQUE INDEX seen_imap ON mail_qq_seen(account_id,folder,uid_validity,uid) WHERE uid IS NOT NULL;
CREATE INDEX seen_unpaired ON mail_qq_seen(account_id,folder,uid_validity,fingerprint,alias_id)
 WHERE fingerprint IS NOT NULL;
PRAGMA user_version=5;
