-- 收件目标按管理账户整组变更。历史关系用于原主邮箱补收，直收地址不参与转移。
CREATE TABLE mail_receive_route(
 route_id INTEGER PRIMARY KEY, source_id TEXT NOT NULL REFERENCES mail_account(id),
 target_id TEXT NOT NULL REFERENCES mail_account(id), previous_id INTEGER REFERENCES mail_receive_route(route_id),
 request_id TEXT UNIQUE, active INTEGER NOT NULL DEFAULT 1 CHECK(active IN (0,1)),
 address_count INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX current_route ON mail_receive_route(source_id) WHERE active=1;
CREATE INDEX route_target ON mail_receive_route(target_id,source_id,route_id);
INSERT INTO mail_receive_route(source_id,target_id,created_at)
 SELECT id,id,created_at FROM mail_account ORDER BY rowid;
CREATE TRIGGER first_receive_route AFTER INSERT ON mail_account BEGIN
 INSERT INTO mail_receive_route(source_id,target_id,created_at) VALUES(NEW.id,NEW.id,NEW.created_at);
END;
CREATE TABLE mail_route_epoch(id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL, address_revision INTEGER NOT NULL);
INSERT INTO mail_route_epoch VALUES(1,0,0);
ALTER TABLE mail_alias ADD COLUMN first_route_id INTEGER NOT NULL DEFAULT 0;
CREATE TRIGGER register_route AFTER INSERT ON mail_alias WHEN NEW.id<>NEW.account_id BEGIN
 UPDATE mail_alias SET first_route_id=(SELECT route_id FROM mail_receive_route WHERE source_id=NEW.account_id AND active=1) WHERE id=NEW.id;
 UPDATE mail_route_epoch SET revision=revision+1;
END;
-- 追加地址可以增量拼接，修改、停用与移除必须让其他窗口重新读取索引。
CREATE TRIGGER address_epoch AFTER UPDATE OF state,deleted_at,email_key,label,revision ON mail_address BEGIN
 UPDATE mail_route_epoch SET revision=revision+1,address_revision=address_revision+1;
END;
-- 实际账户、UID 和原件不移动。跨账号时 alias_id 保持物理直收地址，独立记录展示位置。
ALTER TABLE mail_message ADD COLUMN archive_alias_id TEXT REFERENCES mail_alias(id);
ALTER TABLE mail_message ADD COLUMN display_alias_id TEXT GENERATED ALWAYS AS (coalesce(archive_alias_id,alias_id)) VIRTUAL;
ALTER TABLE mail_message ADD COLUMN merged_into TEXT REFERENCES mail_message(id) CHECK(merged_into<>id);
ALTER TABLE mail_message ADD COLUMN ingest_route_id INTEGER NOT NULL DEFAULT 0;
ALTER TABLE mail_message ADD COLUMN delivery_digest BLOB;
ALTER TABLE mail_message ADD COLUMN receipt_login TEXT;
ALTER TABLE mail_qq_seen ADD COLUMN archive_alias_id TEXT;
-- 旧单账户索引已被展示地址索引取代，复用其空间。删除预览也需要命中隐藏副本。
DROP INDEX alias_time;
DROP INDEX alias_unread;
DROP INDEX gpt_time;
CREATE INDEX display_time ON mail_message(display_alias_id,received_at DESC,id DESC,merged_into);
CREATE INDEX display_unread ON mail_message(display_alias_id) WHERE read_at=0 AND merged_into IS NULL;
CREATE INDEX display_gpt ON mail_message(display_alias_id,received_at DESC,id DESC) WHERE gpt_related=1 AND merged_into IS NULL;
CREATE INDEX merged_copies ON mail_message(merged_into) WHERE merged_into IS NOT NULL;
-- 摘要放在首列，防止优化器将去重索引用于仅按地址统计未读的查询。
CREATE INDEX archive_identity ON mail_message(delivery_digest,display_alias_id) WHERE merged_into IS NULL;
CREATE INDEX archive_direct ON mail_message(account_id,id) WHERE display_alias_id=account_id AND merged_into IS NULL;
CREATE TABLE mail_rearchive_task(
 route_id INTEGER PRIMARY KEY REFERENCES mail_receive_route(route_id),
 state TEXT NOT NULL CHECK(state IN ('PENDING','RUNNING','DONE','FAILED','SUPERSEDED')),
 last_id TEXT NOT NULL DEFAULT '', checked INTEGER NOT NULL DEFAULT 0,
 moved INTEGER NOT NULL DEFAULT 0, merged INTEGER NOT NULL DEFAULT 0, kept INTEGER NOT NULL DEFAULT 0,
 ambiguous INTEGER NOT NULL DEFAULT 0, missing INTEGER NOT NULL DEFAULT 0, skipped INTEGER NOT NULL DEFAULT 0,
 error TEXT NOT NULL DEFAULT '', updated_at INTEGER NOT NULL
);
CREATE INDEX rearchive_queue ON mail_rearchive_task(state,route_id);
-- 同一组转回同一目标时，按最近一次生效版本判断哪些子地址曾使用过它。
CREATE VIEW mail_route_members AS
 SELECT r.target_id, a.id, a.account_id, a.first_route_id, d.email_key,
 CASE WHEN p.state='ACTIVE' THEN d.state ELSE 'DISABLED' END AS state,
 max(d.deleted_at,p.deleted_at) AS deleted_at
 FROM (SELECT target_id,source_id,max(route_id) AS last_route FROM mail_receive_route GROUP BY target_id,source_id) r
 JOIN mail_alias a ON a.account_id=r.source_id AND a.first_route_id<=r.last_route
 JOIN mail_address d ON d.id=a.id JOIN mail_address p ON p.id=a.account_id
 WHERE a.id<>a.account_id OR a.id=r.target_id;
PRAGMA user_version=10;
