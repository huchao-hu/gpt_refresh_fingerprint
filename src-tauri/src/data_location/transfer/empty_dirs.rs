use super::*;

// 文件清单不含空目录。只进入统一布局中允许存放档案和背景图片的目录。
fn managed_dir(kind: usize, rel: &Path) -> bool {
    if kind != 1 {
        return kind == 2 && rel == Path::new("images");
    }
    let Ok(rest) = rel.strip_prefix("account_profiles") else {
        return false;
    };
    let profile = rest.strip_prefix("_retired").unwrap_or(rest);
    profile
        .iter()
        .nth(1)
        .map_or(true, |name| name == "web_Codex")
}

// 返回此目录是否已经消失。用户文件及其父目录原样保留，不影响其他分支的检查。
fn prune_dir(kind: usize, base: &Path, dir: &Path) -> R<bool> {
    clean_path(dir)?;
    if !exists(dir)? {
        return Ok(true);
    }
    let mut empty = true;
    for entry in fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let path = entry.path();
        let rel = path.strip_prefix(base).map_err(|_| "旧目录路径已变化")?;
        if managed_dir(kind, rel) {
            check_link(&path)?;
            if entry.file_type().map_err(io)?.is_dir() {
                empty &= prune_dir(kind, base, &path)?;
                continue;
            }
        }
        // 清单之外新出现的应用文件、数据库附属文件均不能在这里删除。
        if paths::allowed(kind, rel)
            || (kind == 0
                && matches!(
                    rel.to_str(),
                    Some(
                        "mail.sqlite3-wal"
                            | "mail.sqlite3-shm"
                            | "mail.sqlite3-journal"
                            | "writer.lock"
                    )
                ))
        {
            return Err("旧位置仍有应用数据".into());
        }
        empty = false;
    }
    if empty {
        clean_path(dir)?;
        fs::remove_dir(dir).map_err(io)?;
    }
    Ok(empty)
}

pub(super) fn finish(old: &Paths, location: &Location, owned_root: bool) -> bool {
    if old.dirs() != Paths::unified(&location.root).dirs() || !safe_id(&location.id) {
        return false;
    }
    finish_checked(old, location, owned_root).unwrap_or(false)
}

fn finish_checked(old: &Paths, location: &Location, owned_root: bool) -> R<bool> {
    local(&location.root)?;
    let marker = location.root.join(MARK);
    if !fs::symlink_metadata(&marker).map_err(io)?.is_file() {
        return Ok(false);
    }
    // 始终持有已核对的标记，Windows 使用同一个句柄删除，避免误删替换后的文件。
    let Some((file, _)) = removal::guarded_open(&marker, true, false)? else {
        return Ok(false);
    };
    if !serde_json::from_reader::<_, Marker>(std::io::BufReader::new(&file))
        .is_ok_and(|m| m.version == 1 && m.id == location.id)
    {
        return Ok(false);
    }
    for (kind, dir) in old.dirs().into_iter().enumerate() {
        prune_dir(kind, dir, dir)?;
    }
    clean_path(&marker)?;
    #[cfg(windows)]
    if !removal::mark_for_deletion(&file)? {
        return Ok(false);
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let held = file.metadata().map_err(io)?;
        let current = fs::symlink_metadata(&marker).map_err(io)?;
        if (held.dev(), held.ino()) != (current.dev(), current.ino())
            || !load::<Marker>(&marker).is_ok_and(|m| m.version == 1 && m.id == location.id)
        {
            return Ok(false);
        }
        fs::remove_file(marker).map_err(io)?;
    }
    drop(file);
    if owned_root {
        clean_path(&location.root)?;
        let first = fs::read_dir(&location.root)
            .map_err(io)?
            .next()
            .transpose()
            .map_err(io)?;
        if first.is_none() {
            fs::remove_dir(&location.root).map_err(io)?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Location, Paths) {
        let tmp = tempfile::tempdir().unwrap();
        let location = Location {
            root: tmp.path().join("AegisData"),
            id: "old".into(),
            owned: false,
        };
        let old = Paths::unified(&location.root);
        for dir in old.dirs() {
            fs::create_dir_all(dir).unwrap();
        }
        store(
            &location.root.join(MARK),
            &json!({
                "version": 1, "id": "old", "mail": false, "profiles": true
            }),
        )
        .unwrap();
        (tmp, location, old)
    }

    #[test]
    fn removes_unlisted_empty_caches_but_only_removes_an_owned_root() {
        for owned in [false, true] {
            let (_tmp, location, old) = fixture();
            for name in ["demo", "_retired/旧档案"] {
                fs::create_dir_all(
                    old.profiles
                        .join("account_profiles")
                        .join(name)
                        .join("web_Codex/cache/a"),
                )
                .unwrap();
            }
            fs::create_dir(old.settings.join("images")).unwrap();
            assert!(finish(&old, &location, owned));
            assert!(!location.root.join(MARK).exists());
            assert!(old.dirs().iter().all(|p| !p.exists()));
            assert_eq!(location.root.exists(), !owned);
        }
    }

    #[test]
    fn keeps_unrelated_entries_even_in_an_owned_root() {
        let (_tmp, location, old) = fixture();
        let profile = old.profiles.join("account_profiles/demo");
        fs::create_dir_all(profile.join("personal/empty")).unwrap();
        fs::create_dir_all(profile.join("web_Codex/cache")).unwrap();
        fs::create_dir_all(old.settings.join("images/private")).unwrap();
        fs::write(location.root.join("notes"), "keep").unwrap();
        fs::write(old.mail.join("other.sqlite3"), "keep").unwrap();
        assert!(finish(&old, &location, true));
        assert!(profile.join("personal/empty").is_dir());
        assert!(!profile.join("web_Codex").exists());
        assert!(old.settings.join("images/private").is_dir());
        assert_eq!(fs::read(location.root.join("notes")).unwrap(), b"keep");
        assert_eq!(fs::read(old.mail.join("other.sqlite3")).unwrap(), b"keep");
        assert!(!location.root.join(MARK).exists());
    }

    #[test]
    fn changed_marker_or_new_managed_files_keep_the_marker() {
        let (_tmp, mut location, old) = fixture();
        location.id = "different".into();
        assert!(!finish(&old, &location, true));
        assert!(old.dirs().iter().all(|p| p.exists()));
        location.id = "old".into();
        for path in [
            old.mail.join("mail.sqlite3-wal"),
            old.profiles
                .join("account_profiles/demo/web_Codex/cache/new"),
            old.settings.join(PREFS),
        ] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "new").unwrap();
            assert!(!finish(&old, &location, true));
            assert_eq!(fs::read(&path).unwrap(), b"new");
            assert!(location.root.join(MARK).is_file());
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn refuses_to_follow_a_link_under_a_managed_cache() {
        let (tmp, location, old) = fixture();
        let profile = old.profiles.join("account_profiles/demo/web_Codex");
        fs::create_dir_all(&profile).unwrap();
        let external = tmp.path().join("external");
        fs::create_dir_all(external.join("empty")).unwrap();
        let link = profile.join("cache");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&external, &link).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // 普通用户可创建目录联接，无需开启开发者模式。
            let output = std::process::Command::new("powershell.exe")
                .creation_flags(0x08000000)
                .args(["-NoProfile", "-NonInteractive", "-Command",
                    "New-Item -ItemType Junction -Path $env:TEST_LINK -Target $env:TEST_TARGET -ErrorAction Stop | Out-Null"])
                .env("TEST_LINK", &link)
                .env("TEST_TARGET", &external)
                .output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        assert!(!finish(&old, &location, true));
        assert!(external.join("empty").is_dir());
        assert!(location.root.join(MARK).is_file());
        #[cfg(windows)]
        fs::remove_dir(link).unwrap();
    }
}
