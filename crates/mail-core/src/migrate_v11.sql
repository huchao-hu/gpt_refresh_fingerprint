-- 保留其他表、直收触发器和路由视图对 mail_address 原名的引用。
-- 外键在事务外暂时关闭，由调用方核对新旧地址 ID 后删除旧表并恢复。
PRAGMA legacy_alter_table=ON;
ALTER TABLE mail_address RENAME TO mail_address_v10;
PRAGMA legacy_alter_table=OFF;
DROP INDEX address_filter;
DROP TRIGGER address_epoch;

CREATE TABLE mail_address(
 id TEXT PRIMARY KEY NOT NULL,
 kind TEXT NOT NULL CHECK(kind IN ('ACCOUNT','ALIAS')),
 email TEXT NOT NULL, email_key TEXT NOT NULL,
 label TEXT NOT NULL DEFAULT '',
 state TEXT NOT NULL DEFAULT 'ACTIVE' CHECK(state IN ('ACTIVE','DISABLED')),
 deleted_at INTEGER NOT NULL DEFAULT 0, revision INTEGER NOT NULL DEFAULT 1,
 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
 account_service TEXT NOT NULL DEFAULT '',
 CHECK((kind='ACCOUNT' AND account_service IN ('DUCK','ICLOUD','NETEASE163'))
    OR (kind='ALIAS' AND account_service='')),
 UNIQUE(email_key,account_service)
);

-- 主邮箱缺少对应账户时 CHECK 会阻止迁移。保留行号、原始地址和全部历史状态。
INSERT INTO mail_address(rowid,id,kind,email,email_key,label,state,deleted_at,revision,created_at,updated_at,account_service)
 SELECT d.rowid,d.id,d.kind,d.email,d.email_key,d.label,d.state,d.deleted_at,d.revision,
        d.created_at,d.updated_at,coalesce(a.service,'')
 FROM mail_address_v10 d LEFT JOIN mail_account a ON a.id=d.id;
CREATE INDEX address_filter ON mail_address(kind,deleted_at,state,updated_at DESC,id);
CREATE TRIGGER address_epoch AFTER UPDATE OF state,deleted_at,email_key,label,revision ON mail_address BEGIN
 UPDATE mail_route_epoch SET revision=revision+1,address_revision=address_revision+1;
END;

-- 普通隐私地址仍全局唯一，且不与任何主邮箱共用地址，包括已移除记录。
CREATE TRIGGER address_kind_insert BEFORE INSERT ON mail_address
WHEN EXISTS(SELECT 1 FROM mail_address WHERE email_key=NEW.email_key AND kind<>NEW.kind)
BEGIN
 SELECT RAISE(ABORT,'Address kind conflict');
END;
CREATE TRIGGER address_identity_update BEFORE UPDATE OF id,kind,account_service,email_key ON mail_address
WHEN NEW.id<>OLD.id OR NEW.kind<>OLD.kind OR NEW.account_service<>OLD.account_service
 OR EXISTS(SELECT 1 FROM mail_address WHERE email_key=NEW.email_key AND kind<>NEW.kind)
BEGIN
 SELECT RAISE(ABORT,'Address identity conflict');
END;

ALTER TABLE mail_account ADD COLUMN imap_login_state TEXT NOT NULL DEFAULT 'NORMAL'
 CHECK(imap_login_state IN ('NORMAL','LEGACY','REVIEW','UNSET'));
CREATE TRIGGER account_service_insert BEFORE INSERT ON mail_account
WHEN NOT EXISTS(SELECT 1 FROM mail_address WHERE id=NEW.id AND account_service=NEW.service)
BEGIN
 SELECT RAISE(ABORT,'Account service conflict');
END;
CREATE TRIGGER account_identity_update BEFORE UPDATE OF id,service ON mail_account
WHEN NEW.id<>OLD.id OR NEW.service<>OLD.service
BEGIN
 SELECT RAISE(ABORT,'Account identity conflict');
END;
