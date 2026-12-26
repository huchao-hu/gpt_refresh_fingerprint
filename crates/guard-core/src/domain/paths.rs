use std::path::PathBuf;

/// 守护程序涉及的全部本地路径配置（100% 兼容现有 ~/.codex 档案结构）
#[derive(Debug, Clone)]
pub struct GuardPaths {
    /// 用户指定的应用存储目录。官方 Codex 和外部程序仍使用原位置。
    data_root: Option<PathBuf>,
    /// ~/.codex 根目录
    pub codex_dir: PathBuf,
    /// %APPDATA%\Codex\web\Codex 目录
    pub roaming_web_dir: PathBuf,
    /// ~/.antigravity_cockpit/config.json 路径（用于环境自检与防抢跑开关修复）
    pub cockpit_config_file: PathBuf,
}

impl GuardPaths {
    /// 获取当前 Windows 用户的默认系统路径
    pub fn default_system() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(dirs::config_dir)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"));

        Self {
            data_root: None,
            codex_dir: home.join(".codex"),
            roaming_web_dir: appdata.join("Codex").join("web").join("Codex"),
            cockpit_config_file: home.join(".antigravity_cockpit").join("config.json"),
        }
    }

    /// 构造自定义沙箱路径（用于 100% 隔离单元测试，绝不触碰真实目录）
    pub fn custom(
        codex_dir: PathBuf,
        roaming_web_dir: PathBuf,
        cockpit_config_file: PathBuf,
    ) -> Self {
        Self {
            data_root: None,
            codex_dir,
            roaming_web_dir,
            cockpit_config_file,
        }
    }

    pub fn auth_file(&self) -> PathBuf {
        self.codex_dir.join("auth.json")
    }

    pub fn cockpit_auth_marker(&self) -> PathBuf {
        self.codex_dir.join(".cockpit_codex_auth.json")
    }

    pub fn installation_id_file(&self) -> PathBuf {
        self.codex_dir.join("installation_id")
    }

    pub fn config_toml_file(&self) -> PathBuf {
        self.codex_dir.join("config.toml")
    }

    pub fn models_cache_file(&self) -> PathBuf {
        self.codex_dir.join("models_cache.json")
    }

    pub fn global_state_db(&self) -> PathBuf {
        self.codex_dir.join(".codex-global-state.sqlite")
    }

    pub fn global_state_json(&self) -> PathBuf {
        self.codex_dir.join(".codex-global-state.json")
    }

    pub fn state_db(&self) -> PathBuf {
        self.codex_dir.join("state_5.sqlite")
    }

    pub fn codex_sqlite_db(&self) -> PathBuf {
        self.codex_dir.join("sqlite").join("codex.db")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.codex_dir.join("cache")
    }

    pub fn with_data_root(mut self, root: Option<PathBuf>) -> Self {
        self.data_root = root;
        self
    }

    pub fn profile_data(&self) -> PathBuf {
        self.data_root
            .as_ref()
            .map(|p| p.join("profiles"))
            .unwrap_or_else(|| self.codex_dir.clone())
    }

    pub fn profiles_root(&self) -> PathBuf {
        self.profile_data().join("account_profiles")
    }

    pub fn retired_root(&self) -> PathBuf {
        self.profiles_root().join("_retired")
    }

    pub fn active_account_file(&self) -> PathBuf {
        self.profile_data().join(".active_fingerprint_account")
    }

    pub fn active_meta_file(&self) -> PathBuf {
        self.profile_data().join(".active_fingerprint_meta.json")
    }

    pub fn legacy_pid_file(&self) -> PathBuf {
        self.codex_dir.join(".fingerprint_guard.pid")
    }

    pub fn log_file(&self) -> PathBuf {
        self.data_root
            .as_ref()
            .map(|p| p.join("logs"))
            .unwrap_or_else(|| self.codex_dir.clone())
            .join("fingerprint_guard.log")
    }

    /// Cockpit 根目录（由 cockpit_config_file 自动推导，测试沙箱与真实环境通用）
    pub fn cockpit_root_dir(&self) -> PathBuf {
        self.cockpit_config_file
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// Cockpit 实时账号索引 SQLite（只读查询 summaries 表的 account_id <-> email）
    pub fn cockpit_accounts_db(&self) -> PathBuf {
        self.cockpit_root_dir().join("codex_accounts.sqlite")
    }

    /// Cockpit 日志目录（只读解析 codex-api.log* 的 DirectIdentity 记录）
    pub fn cockpit_logs_dir(&self) -> PathBuf {
        self.cockpit_root_dir().join("logs")
    }
}
