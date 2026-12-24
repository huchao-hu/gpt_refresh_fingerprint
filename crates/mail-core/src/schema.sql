-- 邮箱库独立于账号和指纹。所有时间均为 UTC 毫秒，0 表示尚未发生。
CREATE TABLE mail_address(
 id TEXT PRIMARY KEY NOT NULL,
 kind TEXT NOT NULL CHECK(kind IN ('ACCOUNT','ALIAS')),
 email TEXT NOT NULL, email_key TEXT NOT NULL UNIQUE,
 label TEXT NOT NULL DEFAULT '',
 state TEXT NOT NULL DEFAULT 'ACTIVE' CHECK(state IN ('ACTIVE','DISABLED')),
 deleted_at INTEGER NOT NULL DEFAULT 0, revision INTEGER NOT NULL DEFAULT 1,
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE INDEX address_filter ON mail_address(kind,deleted_at,state,updated_at DESC,id);
CREATE TABLE mail_account(
 id TEXT PRIMARY KEY NOT NULL REFERENCES mail_address(id),
 service TEXT NOT NULL CHECK(service IN ('DUCK','ICLOUD')),
 service_login TEXT NOT NULL DEFAULT '', region TEXT NOT NULL DEFAULT '',
 imap_host TEXT NOT NULL, imap_port INTEGER NOT NULL CHECK(imap_port BETWEEN 1 AND 65535),
 imap_login TEXT NOT NULL, folder TEXT NOT NULL,
 tls_enabled INTEGER NOT NULL CHECK(tls_enabled IN (0,1)),
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
 UNIQUE(id,service)
);
CREATE UNIQUE INDEX account_login ON mail_account(service,service_login) WHERE service_login<>'';
CREATE TABLE mail_alias(
 id TEXT PRIMARY KEY NOT NULL REFERENCES mail_address(id),
 account_id TEXT NOT NULL, service TEXT NOT NULL, remote_id TEXT NOT NULL DEFAULT '',
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
 FOREIGN KEY(account_id,service) REFERENCES mail_account(id,service), UNIQUE(account_id,id)
);
CREATE UNIQUE INDEX remote_alias ON mail_alias(service,remote_id) WHERE remote_id<>'';
CREATE TABLE mail_auth(
 account_id TEXT NOT NULL REFERENCES mail_account(id),
 channel TEXT NOT NULL CHECK(channel IN ('IMAP','SERVICE')),
 protected_value BLOB NOT NULL DEFAULT X'', status TEXT NOT NULL DEFAULT 'PENDING'
 CHECK(status IN ('PENDING','READY','REAUTH','FAILED')),
 verified_at INTEGER NOT NULL DEFAULT 0, error_code TEXT NOT NULL DEFAULT '',
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
 PRIMARY KEY(account_id,channel), CHECK(status<>'READY' OR length(protected_value)>0)
);
CREATE TABLE mail_cursor(
 account_id TEXT NOT NULL REFERENCES mail_account(id), folder TEXT NOT NULL,
 uid_validity INTEGER NOT NULL CHECK(uid_validity>0), next_uid INTEGER NOT NULL CHECK(next_uid>0),
 initialized_at INTEGER NOT NULL, last_checked_at INTEGER NOT NULL DEFAULT 0,
 state TEXT NOT NULL DEFAULT 'READY' CHECK(state IN ('READY','RANGE_CHANGED')),
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY(account_id,folder)
);
-- 只按已确认的单个别名归档，进度与归档同事务提交。
CREATE TABLE mail_message(
 id TEXT PRIMARY KEY NOT NULL, account_id TEXT NOT NULL, alias_id TEXT NOT NULL,
 folder TEXT NOT NULL, uid_validity INTEGER NOT NULL, uid INTEGER NOT NULL,
 sender TEXT NOT NULL, subject TEXT NOT NULL, received_at INTEGER NOT NULL,
 read_at INTEGER NOT NULL DEFAULT 0, size_bytes INTEGER NOT NULL CHECK(size_bytes>=0),
 has_attachment INTEGER NOT NULL CHECK(has_attachment IN (0,1)),
 content_state TEXT NOT NULL CHECK(content_state IN ('COMPLETE','TOO_LARGE','UNREADABLE')),
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
 FOREIGN KEY(account_id,alias_id) REFERENCES mail_alias(account_id,id),
 UNIQUE(account_id,folder,uid_validity,uid)
);
CREATE INDEX alias_time ON mail_message(alias_id,received_at DESC,id DESC);
CREATE INDEX alias_unread ON mail_message(alias_id) WHERE read_at=0;
CREATE TABLE mail_content(
 message_id TEXT PRIMARY KEY NOT NULL REFERENCES mail_message(id),
 protected_mime BLOB NOT NULL, format_version INTEGER NOT NULL DEFAULT 1,
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE mail_schedule(
 account_id TEXT PRIMARY KEY NOT NULL REFERENCES mail_account(id),
 cron_expr TEXT NOT NULL, zone_id TEXT NOT NULL,
 create_count INTEGER NOT NULL CHECK(create_count BETWEEN 1 AND 100),
 enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
 next_due_at INTEGER NOT NULL DEFAULT 0,last_due_at INTEGER NOT NULL DEFAULT 0,
 last_result TEXT NOT NULL DEFAULT '', revision INTEGER NOT NULL DEFAULT 1,
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE INDEX due ON mail_schedule(next_due_at,account_id) WHERE enabled=1;
CREATE TABLE mail_job(
 id TEXT PRIMARY KEY NOT NULL, account_id TEXT NOT NULL REFERENCES mail_account(id),
 alias_id TEXT NOT NULL DEFAULT '', kind TEXT NOT NULL CHECK(kind IN ('RECEIVE','CREATE_ALIAS','SYNC_ALIAS')),
 origin TEXT NOT NULL CHECK(origin='MANUAL' OR (origin='SCHEDULE' AND kind='CREATE_ALIAS')),
 request_id TEXT NOT NULL UNIQUE, scheduled_at INTEGER NOT NULL DEFAULT 0, label TEXT NOT NULL DEFAULT '',
 total INTEGER NOT NULL DEFAULT 0, state TEXT NOT NULL, error_code TEXT NOT NULL DEFAULT '',
 started_at INTEGER NOT NULL DEFAULT 0,finished_at INTEGER NOT NULL DEFAULT 0,
 summary_json TEXT NOT NULL DEFAULT '{}',created_at INTEGER NOT NULL,updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX one_fire ON mail_job(account_id,scheduled_at) WHERE origin='SCHEDULE';
CREATE UNIQUE INDEX one_active ON mail_job(account_id,kind) WHERE state IN ('RUNNING','QUEUED');
CREATE INDEX job_history ON mail_job(created_at DESC,id);
CREATE TABLE mail_job_item(
 job_id TEXT NOT NULL REFERENCES mail_job(id), ordinal INTEGER NOT NULL CHECK(ordinal>0),
 state TEXT NOT NULL, error_code TEXT NOT NULL DEFAULT '', result_key TEXT NOT NULL DEFAULT '',
 remote_id TEXT NOT NULL DEFAULT '',sent_at INTEGER NOT NULL DEFAULT 0,finished_at INTEGER NOT NULL DEFAULT 0,
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY(job_id,ordinal)
);
CREATE INDEX item_state ON mail_job_item(job_id,state,ordinal);
CREATE TABLE mail_import(
 id TEXT PRIMARY KEY NOT NULL,request_id TEXT NOT NULL UNIQUE,
 source_id TEXT NOT NULL,package_id TEXT NOT NULL,format_version INTEGER NOT NULL,
 package_digest TEXT NOT NULL,summary_json TEXT NOT NULL DEFAULT '{}',
 created_at INTEGER NOT NULL,updated_at INTEGER NOT NULL, UNIQUE(source_id,package_id)
);
CREATE TABLE mail_import_map(
 source_id TEXT NOT NULL,source_kind TEXT NOT NULL,source_row_id TEXT NOT NULL,
 address_id TEXT NOT NULL REFERENCES mail_address(id),import_id TEXT NOT NULL REFERENCES mail_import(id),
 created_at INTEGER NOT NULL,updated_at INTEGER NOT NULL,
 PRIMARY KEY(source_id,source_kind,source_row_id)
);
CREATE INDEX import_address ON mail_import_map(address_id);
CREATE INDEX import_batch ON mail_import_map(import_id);
PRAGMA user_version=1;
