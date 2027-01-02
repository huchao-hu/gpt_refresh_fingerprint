-- 跨页勾选的失效标记。每 2048 个相邻 seq 共用一个标记，不存邮箱、编号或凭据。
-- INTEGER PRIMARY KEY 使用表自身的 rowid。负数保留给结构变化，正常 seq 从 1 开始。
CREATE TABLE roster_versions (
    part INTEGER PRIMARY KEY,
    mark BLOB NOT NULL
) STRICT;
INSERT INTO roster_versions VALUES(-1, randomblob(16));

-- 插入可能隐含 REPLACE 删除，删除后位置也可能复用。此时需要重新核对原始编号。
CREATE TRIGGER roster_added AFTER INSERT ON accounts BEGIN
    UPDATE roster_versions SET mark=randomblob(16) WHERE part=-1;
END;
CREATE TRIGGER roster_deleted AFTER DELETE ON accounts BEGIN
    UPDATE roster_versions SET mark=randomblob(16) WHERE part=-1;
END;

-- 只跟踪能影响筛选、资料可读性或勾选资格的变化，不跟踪一般时间字段与订阅进度。
CREATE TRIGGER roster_changed AFTER UPDATE ON accounts
WHEN OLD.seq<>NEW.seq OR OLD.id<>NEW.id OR OLD.state<>NEW.state
  OR (OLD.has_session AND OLD.token_value IS 0)<>(NEW.has_session AND NEW.token_value IS 0)
  OR OLD.email COLLATE BINARY<>NEW.email OR OLD.note_key<>NEW.note_key
  OR OLD.note<>NEW.note OR OLD.method<>NEW.method OR OLD.sms<>NEW.sms OR OLD.payment<>NEW.payment
  OR OLD.login_error<>NEW.login_error OR OLD.token_error<>NEW.token_error
  OR OLD.trial_error<>NEW.trial_error OR OLD.plan<>NEW.plan OR OLD.plan_source<>NEW.plan_source
  OR OLD.plan_error<>NEW.plan_error OR OLD.official_reason IS NOT NEW.official_reason
BEGIN
    INSERT INTO roster_versions(part,mark)
    VALUES(CASE WHEN OLD.seq<>NEW.seq OR OLD.id<>NEW.id OR OLD.email COLLATE BINARY<>NEW.email
                      OR NEW.seq<0 THEN -1 ELSE NEW.seq >> 11 END, randomblob(16))
    ON CONFLICT(part) DO UPDATE SET mark=excluded.mark;
END;
