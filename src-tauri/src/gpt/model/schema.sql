-- 仅供新建 GPT 资料库时使用。
PRAGMA application_id = 0x47505441;
PRAGMA user_version = 3;

CREATE TABLE accounts (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    note_key TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    note TEXT NOT NULL DEFAULT '',
    method TEXT NOT NULL DEFAULT '',
    sms TEXT NOT NULL DEFAULT '',
    payment TEXT NOT NULL DEFAULT '',
    login_at INTEGER NOT NULL DEFAULT 0,
    login_error TEXT NOT NULL DEFAULT '',
    login_cancelled INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER NOT NULL DEFAULT 0,
    renewable INTEGER NOT NULL DEFAULT 0,
    refreshed_at INTEGER NOT NULL DEFAULT 0,
    plan TEXT NOT NULL DEFAULT '',
    plan_at INTEGER NOT NULL DEFAULT 0,
    plan_source TEXT NOT NULL DEFAULT '',
    plan_error TEXT NOT NULL DEFAULT '',
    token_attempted_at INTEGER NOT NULL DEFAULT 0,
    token_error TEXT NOT NULL DEFAULT '',
    token_cancelled INTEGER NOT NULL DEFAULT 0,
    token_checked_at INTEGER NOT NULL DEFAULT 0,
    token_value INTEGER,
    trial_attempted_at INTEGER NOT NULL DEFAULT 0,
    trial_error TEXT NOT NULL DEFAULT '',
    trial_cancelled INTEGER NOT NULL DEFAULT 0,
    trial_checked_at INTEGER NOT NULL DEFAULT 0,
    trial_value INTEGER,
    has_password INTEGER GENERATED ALWAYS AS (password <> '') STORED,
    has_mfa INTEGER GENERATED ALWAYS AS (mfa <> '') STORED,
    has_session INTEGER GENERATED ALWAYS AS (session <> '') STORED,
    -- 隔离行仍占用邮箱与编号。只在该行写入时计算，翻页不解析其他行。
    state TEXT GENERATED ALWAYS AS (
        CASE
          WHEN id = '' OR instr(email, '@') <= 1 OR email <> trim(email)
            OR status NOT IN ('pending','available','retired','officialDisabled')
            OR (status = 'available' AND (NOT has_session OR token_value IS NOT 1))
            OR token_value NOT IN (0,1) OR trial_value NOT IN (0,1)
            OR login_cancelled NOT IN (0,1) OR renewable NOT IN (0,1)
            OR token_cancelled NOT IN (0,1) OR trial_cancelled NOT IN (0,1)
            OR min(login_at,expires_at,refreshed_at,plan_at,token_attempted_at,
                   token_checked_at,trial_attempted_at,trial_checked_at) < 0
            OR password GLOB '*[^A-Za-z0-9+/=]*' OR length(password) % 4 <> 0
            OR mfa GLOB '*[^A-Za-z0-9+/=]*' OR length(mfa) % 4 <> 0
            OR session GLOB '*[^A-Za-z0-9+/=]*' OR length(session) % 4 <> 0
          THEN 'damaged'
          ELSE status
        END
    ) STORED,
    revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    password TEXT NOT NULL DEFAULT '',
    mfa TEXT NOT NULL DEFAULT '',
    session TEXT NOT NULL DEFAULT '',
    official_reason TEXT,
    official_at INTEGER,
    login_attempted_at INTEGER
) STRICT;

-- 页面投影只包含公开资料，不返回密文和记录版本号。
CREATE VIEW account_list AS
    SELECT seq, id, email, state, note, method, sms, payment,
           login_at, login_error, login_cancelled, expires_at, renewable, refreshed_at,
           plan, plan_at, plan_source, plan_error,
           token_attempted_at, token_error, token_cancelled, token_checked_at, token_value,
           trial_attempted_at, trial_error, trial_cancelled, trial_checked_at, trial_value,
           has_password, has_mfa, has_session, official_reason, official_at, login_attempted_at
    FROM accounts;

-- 按状态和顺序翻页使用窄索引。任意子串查找只扫描邮箱与折叠后的备注。
CREATE INDEX accounts_state ON accounts(state);
CREATE INDEX accounts_search ON accounts(seq, email, note_key, state);

-- 无搜索词时只读取状态计数。与资料同事务提交，改备注不会重写计数。
CREATE TABLE account_counts (
    state TEXT PRIMARY KEY CHECK (state IN ('pending','available','retired','officialDisabled','damaged')),
    n INTEGER NOT NULL DEFAULT 0 CHECK (n >= 0)
) STRICT, WITHOUT ROWID;
INSERT INTO account_counts(state) VALUES ('pending'),('available'),('retired'),('officialDisabled'),('damaged');

CREATE TRIGGER accounts_insert AFTER INSERT ON accounts BEGIN
    UPDATE account_counts SET n=n+1 WHERE state=NEW.state;
END;
CREATE TRIGGER accounts_delete AFTER DELETE ON accounts BEGIN
    UPDATE account_counts SET n=n-1 WHERE state=OLD.state;
END;
CREATE TRIGGER accounts_update AFTER UPDATE ON accounts WHEN NEW.state <> OLD.state BEGIN
    UPDATE account_counts SET n=n-1 WHERE state=OLD.state;
    UPDATE account_counts SET n=n+1 WHERE state=NEW.state;
END;
