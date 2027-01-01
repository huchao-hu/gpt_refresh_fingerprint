-- 仅首次保存设置、指定账号或记录手动查询结果时创建。不改写 accounts 中已有的记录。
CREATE TABLE subscription_settings (
    singleton INTEGER PRIMARY KEY CHECK (singleton=1),
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
    minutes INTEGER NOT NULL DEFAULT 60 CHECK (minutes BETWEEN 1 AND 9007199254740991),
    concurrency INTEGER NOT NULL DEFAULT 1 CHECK(concurrency BETWEEN 1 AND 9007199254740991),
    manual_concurrency INTEGER NOT NULL DEFAULT 3 CHECK(manual_concurrency BETWEEN 1 AND 9007199254740991),
    batch_check_concurrency INTEGER NOT NULL DEFAULT 3 CHECK(batch_check_concurrency BETWEEN 1 AND 9007199254740991),
    search_key BLOB NOT NULL DEFAULT (randomblob(16)),
    membership_key BLOB NOT NULL DEFAULT (randomblob(16)),
    plans INTEGER NOT NULL DEFAULT 511 CHECK (plans BETWEEN 0 AND 511),
    proxy TEXT NOT NULL DEFAULT '',
    proxy_blocked INTEGER NOT NULL DEFAULT 0 CHECK (proxy_blocked IN (0,1)),
    proxy_revision INTEGER NOT NULL DEFAULT 0 CHECK(proxy_revision>=0),
    revision INTEGER NOT NULL DEFAULT 0 CHECK(revision>=0)
) STRICT;
INSERT INTO subscription_settings(singleton) VALUES (1);

-- 每个账号最多一行。period=-1 跟随全局，0 关闭，正数是独立分钟数。
CREATE TABLE subscriptions (
    account_id TEXT PRIMARY KEY,
    period INTEGER NOT NULL DEFAULT 0,
    tier INTEGER NOT NULL,
    authorized_until INTEGER NOT NULL,
    attempted_at INTEGER NOT NULL DEFAULT 0,
    confirmed_at INTEGER NOT NULL DEFAULT 0,
    -- 最近一次自动确认、原计划最近一格和失败起点相互独立。手动查询不推进自动时钟。
    automatic_at INTEGER NOT NULL DEFAULT 0,
    plan_at INTEGER NOT NULL DEFAULT 0,
    retry_from INTEGER NOT NULL DEFAULT 0,
    base_at INTEGER GENERATED ALWAYS AS (max(plan_at,retry_from)) STORED,
    valid_until INTEGER,
    failure TEXT NOT NULL DEFAULT '',
    revision INTEGER NOT NULL DEFAULT 0,
    -- 写入时只校验一次。即使外部工具忽略 CHECK 写入坏行，队列和进度也能直接排除该行。
    readable INTEGER GENERATED ALWAYS AS (
      period BETWEEN -1 AND 9007199254740991 AND tier IN (1,2,4,8,16,32,64,128,256)
      AND authorized_until>=0 AND revision>=0
      AND min(attempted_at,confirmed_at,automatic_at,plan_at,retry_from,ifnull(valid_until,0))>=0
      AND max(attempted_at,confirmed_at,automatic_at,plan_at,retry_from,ifnull(valid_until,0))<=253402300799
      AND failure IN ('','network','proxy','restricted','unconfirmed','authorization')
    ) STORED CHECK(readable=1)
) STRICT, WITHOUT ROWID;

-- 全局间隔、套餐筛选均在查询时应用，修改设置无需更新整份名单。
-- 队首过期时仅遍历索引，不为每条失效记录随机读取订阅表。
CREATE INDEX subscription_follow ON subscriptions(tier, base_at, authorized_until, account_id)
    WHERE period=-1 AND authorized_until>0 AND failure<>'authorization' AND readable=1;
CREATE INDEX subscription_custom ON subscriptions(base_at + period * 60, authorized_until, account_id, period, base_at)
    WHERE period>0 AND authorized_until>0 AND failure<>'authorization' AND readable=1;
-- 覆盖设置页分组和实时进度。SQLite 对生成列也会检查其依赖字段，缺少尾部三列会逐行回表。
CREATE INDEX subscription_members ON subscriptions(period,tier,authorized_until,failure,base_at,
    confirmed_at,automatic_at,retry_from,valid_until,readable,plan_at,revision,attempted_at)
    WHERE period<>0;

-- 位值顺序与 subscriptions.rs 的 PLANS 一致。只投影已确认的套餐和授权，不取凭据。
CREATE VIEW subscription_source AS
    SELECT id AS account_id,
      CASE plan
        WHEN 'FREE' THEN 1 WHEN 'GO' THEN 2 WHEN 'PLUS' THEN 4
        WHEN 'PRO' THEN 8 WHEN 'PRO 100' THEN 8 WHEN 'PRO 200' THEN 8 WHEN 'PRO 500' THEN 8
        WHEN 'TEAM' THEN 16 WHEN 'BUSINESS' THEN 32 WHEN 'ENTERPRISE' THEN 64
        WHEN 'EDU' THEN 128 ELSE 256
      END AS tier,
      CASE WHEN state<>'available' THEN 0
           WHEN expires_at=0 THEN 253402300799 ELSE expires_at END AS authorized_until
    FROM accounts;

-- 套餐及授权变化触发器与本脚本一起加载，定义见 subscriptions/account_changed.sql。
CREATE TRIGGER subscriptions_deleted AFTER DELETE ON accounts BEGIN
    DELETE FROM subscriptions WHERE account_id=OLD.id;
    UPDATE subscription_settings SET search_key=randomblob(16);
END;

-- 短连接之间用同一事务内的随机版本校验缓存。只写确认时间和下一次计划时，两种计数都能复用。
CREATE TRIGGER subscription_search_added AFTER INSERT ON accounts BEGIN
    UPDATE subscription_settings SET search_key=randomblob(16);
END;
CREATE TRIGGER subscription_search_changed AFTER UPDATE ON accounts
WHEN NEW.email COLLATE BINARY<>OLD.email OR NEW.note_key<>OLD.note_key OR NEW.state<>OLD.state
BEGIN
    UPDATE subscription_settings SET search_key=randomblob(16);
END;
CREATE TRIGGER subscription_member_added AFTER INSERT ON subscriptions WHEN NEW.period<>0 BEGIN
    UPDATE subscription_settings SET membership_key=randomblob(16);
END;
CREATE TRIGGER subscription_member_removed AFTER DELETE ON subscriptions WHEN OLD.period<>0 BEGIN
    UPDATE subscription_settings SET membership_key=randomblob(16);
END;
CREATE TRIGGER subscription_member_changed AFTER UPDATE ON subscriptions
WHEN (OLD.period<>0 OR NEW.period<>0) AND
     (NEW.period<>OLD.period OR NEW.tier<>OLD.tier OR NEW.authorized_until<>OLD.authorized_until
      OR NEW.readable<>OLD.readable OR NEW.account_id<>OLD.account_id OR (NEW.failure='authorization')<>(OLD.failure='authorization'))
BEGIN
    UPDATE subscription_settings SET membership_key=randomblob(16);
END;
