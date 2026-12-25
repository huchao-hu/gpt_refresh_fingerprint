-- 直收与主邮箱共用地址 ID。已有子地址、游标和邮件归属均保持原样。
DROP TRIGGER check_direct_address;
CREATE TRIGGER check_direct_address BEFORE INSERT ON mail_alias
WHEN (NEW.id=NEW.account_id AND (NEW.service NOT IN ('DUCK','NETEASE163') OR NEW.remote_id<>''))
 OR (NEW.id<>NEW.account_id AND NOT EXISTS(
    SELECT 1 FROM mail_address WHERE id=NEW.id AND kind='ALIAS'
    AND (NEW.service<>'NETEASE163' OR email_key LIKE '%@duck.com')))
BEGIN
 SELECT RAISE(ABORT,'Invalid delivery address');
END;

INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
 SELECT id,id,service,created_at,updated_at FROM mail_account a
 WHERE service='DUCK' AND NOT EXISTS (SELECT 1 FROM mail_alias WHERE id=a.id);
CREATE TRIGGER qq_delivery_address AFTER INSERT ON mail_account WHEN NEW.service='DUCK'
BEGIN
 INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
 VALUES(NEW.id,NEW.id,NEW.service,NEW.created_at,NEW.updated_at);
END;

INSERT INTO mail_auth(account_id,channel,created_at,updated_at)
 SELECT id,'SERVICE',created_at,updated_at FROM mail_account WHERE service='NETEASE163'
 ON CONFLICT(account_id,channel) DO NOTHING;
PRAGMA user_version=7;
