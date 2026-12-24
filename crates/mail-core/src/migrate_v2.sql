-- v1 的服务商白名单为表级约束。只替换主邮箱表，保留所有原始 ID 和关联数据。
CREATE TABLE mail_account_v2(
 id TEXT PRIMARY KEY NOT NULL REFERENCES mail_address(id),
 service TEXT NOT NULL CHECK(service IN ('DUCK','ICLOUD','NETEASE163')),
 service_login TEXT NOT NULL DEFAULT '', region TEXT NOT NULL DEFAULT '',
 imap_host TEXT NOT NULL, imap_port INTEGER NOT NULL CHECK(imap_port BETWEEN 1 AND 65535),
 imap_login TEXT NOT NULL, folder TEXT NOT NULL,
 tls_enabled INTEGER NOT NULL CHECK(tls_enabled IN (0,1)),
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
 UNIQUE(id,service),
 CHECK(service<>'NETEASE163' OR
       (imap_host='imap.163.com' AND imap_port=993 AND tls_enabled=1 AND folder='INBOX'))
);
INSERT INTO mail_account_v2 SELECT id,service,service_login,region,imap_host,imap_port,
    imap_login,folder,tls_enabled,created_at,updated_at FROM mail_account;
DROP TABLE mail_account;
ALTER TABLE mail_account_v2 RENAME TO mail_account;
CREATE UNIQUE INDEX account_login ON mail_account(service,service_login) WHERE service_login<>'';

-- mail_alias 也作为收件入口。直收入口只引用主地址自身，不能指向第二个地址。
CREATE TRIGGER check_direct_address BEFORE INSERT ON mail_alias
WHEN NEW.service='NETEASE163' AND (NEW.id<>NEW.account_id OR NEW.remote_id<>'')
BEGIN
 SELECT RAISE(ABORT,'Invalid direct address');
END;

-- 本地快捷分类也覆盖升级前的邮件。分类不参与收件归属或发件人认证。
ALTER TABLE mail_message ADD COLUMN gpt_related INTEGER GENERATED ALWAYS AS (
    instr(lower(sender),'openai')>0 OR instr(lower(subject),'openai')>0 OR
    instr(lower(sender),'gpt')>0 OR instr(lower(subject),'gpt')>0
) VIRTUAL;
CREATE INDEX gpt_time ON mail_message(alias_id,received_at DESC,id DESC) WHERE gpt_related=1;
PRAGMA user_version=2;
