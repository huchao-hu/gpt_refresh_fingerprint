use super::*;
use std::path::Component;

const APP_ID: &str = "com.goelia.gpt-refresh-fingerprint";
pub(super) const BUCKETS: [&str; 4] = ["mail", "profiles", "settings", "logs"];
pub(super) const MARK: &str = ".aegis-data.json";
pub(super) const DB: &str = "mail.sqlite3";
pub(super) const PREFS: &str = "preferences.json";
pub(crate) const GPT_ACCOUNTS: &str = "gpt-accounts.sqlite3";
pub(crate) const GPT_MARKER: &str = "gpt-accounts.sqlite3.initialized";
pub(super) const BACKGROUND: &str = "background.json";
pub(super) const LEGACY_PREFS: &str = "legacy-preferences.json";
pub(super) const LEGACY_BG: &str = "legacy-background.json";
pub(super) const STOP: &str = "已取消数据迁移";
pub(super) const BUSY: &str = "应用正在迁移或被其他实例占用，请稍后重试";

#[derive(Clone, Debug)]
pub(crate) struct Paths {
    pub mail: PathBuf,
    pub profiles: PathBuf,
    pub settings: PathBuf,
    pub logs: PathBuf,
}
impl Paths {
    pub(super) fn unified(root: &Path) -> Self {
        Self {
            mail: root.join("mail"),
            profiles: root.join("profiles"),
            settings: root.join("settings"),
            logs: root.join("logs"),
        }
    }
    pub(super) fn dirs(&self) -> [&Path; 4] {
        [&self.mail, &self.profiles, &self.settings, &self.logs]
    }
    pub(super) fn file(&self, item: &Item) -> R<PathBuf> {
        let root = self.dirs().get(item.kind).copied().ok_or("未知存储类别")?;
        if !allowed(item.kind, &item.name) {
            return Err("迁移清单包含异常路径".into());
        }
        Ok(root.join(&item.name))
    }
}
#[derive(Clone)]
pub(super) struct Home {
    pub fixed: PathBuf,
    pub legacy: Paths,
}
impl Home {
    pub(super) fn system() -> R<Self> {
        let local = dirs::data_local_dir()
            .ok_or("无法定位用户应用目录")?
            .join(APP_ID);
        let codex = dirs::home_dir().ok_or("无法定位用户主目录")?.join(".codex");
        Ok(Self {
            fixed: local.join("storage"),
            legacy: Paths {
                mail: local.join("mail"),
                profiles: codex.clone(),
                logs: codex,
                settings: dirs::config_dir().ok_or("无法定位配置目录")?.join(APP_ID),
            },
        })
    }
    pub(super) fn layout(&self, loc: Option<&Location>) -> Paths {
        loc.map(|v| Paths::unified(&v.root))
            .unwrap_or_else(|| self.legacy.clone())
    }
    pub(super) fn check_root(&self, root: &Path) -> R<()> {
        local(root)?;
        // 固定配置目录及外部程序数据绝不能成为迁移目标。
        let cockpit = self.legacy.profiles.with_file_name(".antigravity_cockpit");
        let official = self.legacy.settings.with_file_name("Codex");
        for other in [
            self.fixed.parent().ok_or("无法定位固定目录")?,
            &self.legacy.profiles,
            &self.legacy.settings,
            &cockpit,
            &official,
        ] {
            if overlap(root, other) {
                return Err("不能使用程序配置目录或其上下级目录".into());
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                if same(root, dir)
                    || contains(root, &exe)
                    || (cfg!(feature = "installed") && overlap(root, dir))
                {
                    return Err("请勿使用程序所在目录".into());
                }
            }
        }
        Ok(())
    }
    pub(super) fn target(
        &self,
        pick: &Path,
        subfolder: bool,
        src: Option<&Location>,
    ) -> R<PathBuf> {
        local(pick)?;
        if !pick.is_dir() {
            return Err("所选目录无法访问".into());
        }
        let root = if subfolder {
            pick.join("AegisData")
        } else {
            pick.to_owned()
        };
        self.check_root(&root)?;
        if src.is_some_and(|v| overlap(&v.root, &root)) {
            return Err("新旧目录不能相同或相互包含".into());
        }
        if subfolder {
            if exists(&root)? {
                return Err("AegisData 已存在，请重新选择空目录".into());
            }
        } else if !empty(&root)? {
            return Err("目录不为空，请使用独立子目录或重选".into());
        }
        Ok(root)
    }
}

pub(super) fn empty(dir: &Path) -> R<bool> {
    Ok(fs::read_dir(dir).map_err(io)?.next().is_none())
}
pub(super) fn exists(path: &Path) -> R<bool> {
    path.try_exists().map_err(io)
}
pub(super) fn io(e: std::io::Error) -> String {
    format!("文件操作失败，请检查目录权限、可用空间和磁盘连接（{}）", e)
}
pub(super) fn check_stop(stop: &AtomicBool) -> R<()> {
    if stop.load(Ordering::Acquire) {
        Err(STOP.into())
    } else {
        Ok(())
    }
}
pub(super) fn safe_id(s: &str) -> bool {
    (1..=100).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn simple(p: &Path) -> String {
    p.to_string_lossy()
        .trim_start_matches(r"\\?\")
        .trim_end_matches(['\\', '/'])
        .to_lowercase()
}
fn resolved(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| match (p.parent(), p.file_name()) {
        (Some(parent), Some(file)) => fs::canonicalize(parent)
            .unwrap_or_else(|_| parent.into())
            .join(file),
        _ => p.to_owned(),
    })
}
fn same(a: &Path, b: &Path) -> bool {
    simple(&resolved(a)) == simple(&resolved(b))
}
fn contains(parent: &Path, p: &Path) -> bool {
    Path::new(&simple(&resolved(p))).starts_with(simple(&resolved(parent)))
}
pub(super) fn overlap(a: &Path, b: &Path) -> bool {
    contains(a, b) || contains(b, a)
}
pub(super) fn local(p: &Path) -> R<()> {
    if !p.is_absolute()
        || p.parent().is_none()
        || p.to_str().is_none()
        || p.components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err("请选择本机磁盘中的文件夹".into());
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(p.components().next(),Some(Component::Prefix(d)) if matches!(d.kind(),Prefix::Disk(_)))
        {
            return Err("不支持网络共享或设备路径".into());
        }
        for c in p.components() {
            if let Component::Normal(n) = c {
                let n = n.to_string_lossy();
                if n.ends_with([' ', '.']) || n.contains(':') {
                    return Err("目录名称无效".into());
                }
            }
        }
        use std::os::windows::ffi::OsStrExt;
        let drive: Vec<_> = p
            .ancestors()
            .last()
            .unwrap()
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        // SAFETY: drive 是本地路径的根，已补齐字符串终止符。
        if !matches!(
            unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(drive.as_ptr()) },
            2 | 3 | 6
        ) {
            return Err("请连接本地磁盘或选择本机目录".into());
        }
    }
    clean_path(p)
}
pub(crate) fn clean_path(p: &Path) -> R<()> {
    #[cfg(windows)]
    if let Some(result) = check_disk_attributes(p) {
        return result;
    }
    for part in p.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        check_link(part)?;
    }
    Ok(())
}

const LINK_ERROR: &str = "发现符号链接或目录联接，已停止操作";

// 常规盘符路径只编码一次。仍逐级查询当前属性，不跨文件缓存检查结果。
// 长路径、特殊前缀及不明确的属性错误均交给原有文件系统检查。
#[cfg(windows)]
fn check_disk_attributes(path: &Path) -> Option<R<()>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesW, FILE_ATTRIBUTE_REPARSE_POINT, INVALID_FILE_ATTRIBUTES,
    };
    let mut buf = [0u16; 260];
    let mut len = 0;
    for c in path.as_os_str().encode_wide() {
        if len == buf.len() - 1 || c == 0 {
            return None;
        }
        buf[len] = if c == b'/' as u16 { b'\\' as u16 } else { c };
        len += 1;
    }
    if len < 3
        || !u8::try_from(buf[0]).ok()?.is_ascii_alphabetic()
        || buf[1] != b':' as u16
        || buf[2] != b'\\' as u16
    {
        return None;
    }
    for i in 3..=len {
        if i != len && buf[i] != b'\\' as u16 {
            continue;
        }
        if i > 3
            && (buf[i - 1] == b'.' as u16
                || buf[i - 1] == b' ' as u16
                || buf[i - 1] == b'\\' as u16)
        {
            return None;
        }
        let saved = std::mem::replace(&mut buf[i], 0);
        // SAFETY: buf 在调用期间存活，此次检查的前缀以 NUL 结尾。
        let attributes = unsafe { GetFileAttributesW(buf.as_ptr()) };
        buf[i] = saved;
        if attributes == INVALID_FILE_ATTRIBUTES {
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::NotFound {
                return None;
            }
        } else if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Some(Err(LINK_ERROR.into()));
        }
    }
    Some(Ok(()))
}
pub(super) fn check_link(p: &Path) -> R<()> {
    child_metadata(p).map(|_| ())
}

// 仅检查末级。检查同一目录内的一组文件时，由调用方先验证公共父路径。
pub(crate) fn child_metadata(p: &Path) -> R<Option<fs::Metadata>> {
    let m = match fs::symlink_metadata(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
        Ok(m) => m,
    };
    reject_link(&m)?;
    Ok(Some(m))
}

#[cfg(all(windows, test))]
#[test]
fn attribute_walk_checks_every_parent_and_falls_back_for_long_paths() {
    use std::os::windows::process::CommandExt;
    let root = tempfile::tempdir().unwrap();
    let real = root.path().join("真实目录");
    let link = root.path().join("linked");
    fs::create_dir(&real).unwrap();
    let missing = real.join("文件夹").join("还未创建.txt");
    clean_path(&missing).unwrap();
    assert!(check_disk_attributes(&missing).unwrap().is_ok());
    let long = real.join("a".repeat(170)).join("b".repeat(120));
    assert!(check_disk_attributes(&long).is_none());
    clean_path(&long).unwrap();
    // 在隔离目录建立普通用户也能创建的目录联接，覆盖目标文件尚不存在的情形。
    let result = std::process::Command::new("powershell.exe")
        .creation_flags(0x08000000)
        .args(["-NoProfile","-NonInteractive","-Command",
          "New-Item -ItemType Junction -Path $env:TEST_LINK -Target $env:TEST_TARGET -ErrorAction Stop | Out-Null"])
        .env("TEST_LINK", &link)
        .env("TEST_TARGET", &real)
        .output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(clean_path(&link).unwrap_err(), LINK_ERROR);
    assert_eq!(child_metadata(&link).unwrap_err(), LINK_ERROR);
    assert!(child_metadata(&real).unwrap().unwrap().is_dir());
    assert!(child_metadata(&missing).unwrap().is_none());
    assert_eq!(
        clean_path(&link.join("missing/child")).unwrap_err(),
        LINK_ERROR
    );
    assert_eq!(
        clean_path(&link.join("a".repeat(160)).join("b".repeat(150))).unwrap_err(),
        LINK_ERROR
    );
    fs::remove_dir(link).unwrap();
    assert!(real.is_dir());
}

fn reject_link(m: &fs::Metadata) -> R<()> {
    #[cfg(windows)]
    let link = {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let link = m.file_type().is_symlink();
    if link {
        return Err(LINK_ERROR.into());
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub(super) struct Item {
    pub kind: usize,
    // 相对路径在入表后不再拼接。紧凑持有，磁盘清单仍为原来的字符串格式。
    pub name: Box<Path>,
    pub size: u64,
    pub modified: u128,
}
pub(super) fn allowed(kind: usize, p: &Path) -> bool {
    if p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return false;
    }
    let Some(s) = p.to_str() else { return false };
    if s.contains(':') {
        return false;
    }
    let mut parts = p.iter();
    let Some(first) = parts.next() else {
        return false;
    };
    match kind {
        0 => {
            s == DB
                || s.strip_prefix("mail.before-v10-")
                    .or_else(|| s.strip_prefix("mail.before-v11-"))
                    .or_else(|| s.strip_prefix("mail.before-v12-"))
                    .and_then(|x| x.strip_suffix(".sqlite3"))
                    .is_some_and(|h| {
                        h.len() == 64
                            && h.bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    })
        }
        1 => {
            matches!(
                s,
                ".active_fingerprint_account" | ".active_fingerprint_meta.json"
            ) || (first == "account_profiles" && {
                let mut sub = parts.peekable();
                if sub.peek().is_some_and(|c| *c == "_retired") {
                    sub.next();
                }
                sub.next().is_some()
                    && match sub.next().and_then(|s| s.to_str()) {
                        Some("installation_id" | "models_cache.json" | "profile_meta.json") => {
                            sub.next().is_none()
                        }
                        Some("web_Codex") => sub.next().is_some(),
                        _ => false,
                    }
            })
        }
        2 => {
            matches!(
                s,
                "close-behavior.json"
                    | GPT_ACCOUNTS
                    | GPT_MARKER
                    | PREFS
                    | BACKGROUND
                    | LEGACY_PREFS
                    | LEGACY_BG
            ) || (first == "images"
                && parts
                    .next()
                    .and_then(|v| v.to_str())
                    .and_then(|v| v.strip_suffix(".webp"))
                    .is_some_and(safe_id)
                && parts.next().is_none())
        }
        3 => matches!(s, "fingerprint_guard.log" | "fingerprint_guard.log.old"),
        _ => false,
    }
}
fn list_dir(
    root: &Path,
    rel: &Path,
    kind: usize,
    legacy: bool,
    visit: &mut dyn FnMut(Item),
    stop: &AtomicBool,
) -> R<()> {
    let dir = root.join(rel);
    check_link(&dir)?;
    if !exists(&dir)? {
        return Ok(());
    }
    for e in fs::read_dir(dir).map_err(io)? {
        check_stop(stop)?;
        let e = e.map_err(io)?;
        let name = e.file_name();
        // 深层档案的相对路径会在两份清单中同时驻留。一次分配，避免 join 扩容后保留多余容量。
        let mut p = PathBuf::with_capacity(rel.as_os_str().len() + 1 + name.len());
        p.push(rel);
        p.push(&name);
        let is_dir = e.file_type().map_err(io)?.is_dir();
        let nested = match kind {
            1 if rel.as_os_str().is_empty() => p == Path::new("account_profiles"),
            1 if rel == Path::new("account_profiles")
                || rel == Path::new("account_profiles/_retired") =>
            {
                true
            }
            1 => name == "web_Codex" || rel.iter().any(|s| s == "web_Codex"),
            2 => p == Path::new("images"),
            _ => false,
        };
        if nested && is_dir {
            check_link(&e.path())?;
            // 旧位置与其他程序共用。以档案标记确认归属，规则与卸载器一致。
            if legacy
                && kind == 1
                && (rel == Path::new("account_profiles")
                    || rel == Path::new("account_profiles/_retired"))
                && p != Path::new("account_profiles/_retired")
                && !exists(&e.path().join("profile_meta.json"))?
                && !exists(&e.path().join("installation_id"))?
            {
                continue;
            }
            list_dir(root, &p, kind, legacy, visit, stop)?
        } else if nested || allowed(kind, &p) {
            // DirEntry::metadata 不跟随链接。Windows 枚举已返回属性，避免在每一轮扫描
            // 为每份档案再查一次元数据。实际读写及删除前依旧重新检查整条路径。
            let m = e.metadata().map_err(io)?;
            reject_link(&m)?;
            if nested && !allowed(kind, &p) {
                continue;
            }
            if !m.is_file() {
                return Err("数据项不是常规文件".into());
            }
            visit(Item {
                kind,
                name: p.into_boxed_path(),
                size: m.len(),
                modified: stamp(&m),
            });
        }
    }
    Ok(())
}
pub(super) fn stamp(m: &fs::Metadata) -> u128 {
    m.modified()
        .ok()
        .and_then(|x| x.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|v| v.as_nanos())
        .unwrap_or_default()
}
pub(super) fn visit_files(paths: &Paths, stop: &AtomicBool, mut visit: impl FnMut(Item)) -> R<()> {
    let legacy = paths.profiles == paths.logs;
    for (i, p) in paths.dirs().into_iter().enumerate() {
        check_stop(stop)?;
        clean_path(p)?;
        if i == 2 {
            // 迁移按文件复制。日志尚未合并时禁止只复制主库。
            crate::gpt::check_transfer(&p.join(GPT_ACCOUNTS))?;
        }
        if i == 2 && legacy {
            // 旧版界面偏好和图库由 WebView 导出，独立账号库始终由原生端迁移。
            for name in ["close-behavior.json", GPT_ACCOUNTS, GPT_MARKER] {
                let file = p.join(name);
                check_link(&file)?;
                if !exists(&file)? {
                    continue;
                }
                let m = file.metadata().map_err(io)?;
                if !m.is_file() {
                    return Err(format!("{name} 不是文件"));
                }
                visit(Item {
                    kind: i,
                    name: Path::new(name).into(),
                    size: m.len(),
                    modified: stamp(&m),
                });
            }
            continue;
        }
        list_dir(p, Path::new(""), i, legacy, &mut visit, stop)?;
    }
    Ok(())
}

// 预览只需要容量和邮箱库名称。长时间停留在确认页时不保留整份档案目录树。
#[derive(Default)]
pub(super) struct Scan {
    pub count: usize,
    pub bytes: u64,
    pub mail: Vec<PathBuf>,
}

pub(super) fn scan(paths: &Paths, stop: &AtomicBool) -> R<Scan> {
    let mut stats = Scan::default();
    visit_files(paths, stop, |item| {
        stats.count += 1;
        stats.bytes = stats.bytes.saturating_add(item.size);
        if item.kind == 0 {
            stats.mail.push(item.name.into_path_buf());
        }
    })?;
    Ok(stats)
}

pub(super) fn enumerate(paths: &Paths, stop: &AtomicBool) -> R<Vec<Item>> {
    enumerate_sized(paths, stop, 0)
}

pub(super) fn enumerate_sized(paths: &Paths, stop: &AtomicBool, count: usize) -> R<Vec<Item>> {
    // 预览和源清单只用于预留空间。仍然重新遍历，发现新增文件时正常扩容。
    let mut out = Vec::new();
    out.try_reserve_exact(count)
        .map_err(|_| "无法为迁移文件列表分配内存")?;
    visit_files(paths, stop, |item| out.push(item))?;
    out.sort_unstable_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    Ok(out)
}
