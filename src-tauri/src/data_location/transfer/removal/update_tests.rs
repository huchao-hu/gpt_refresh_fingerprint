use super::*;

const LOG: &str = "fingerprint_guard.log";

fn create(path: &Path, kind: usize, name: &str, bytes: &[u8]) -> Entry {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    let (identity, hash) = digest(path, &AtomicBool::new(false)).unwrap();
    Entry::new(
        Item {
            kind,
            name: Path::new(name).into(),
            size: bytes.len() as u64,
            modified: stamp(&path.metadata().unwrap()),
        },
        identity,
        hash,
    )
}

#[test]
fn only_an_append_to_the_original_active_log_allows_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("old");
    let dst = dir.path().join("new");
    let before = vec![b'x'; 32 * 1024 + 3];
    let mut appended = before.clone();
    appended.extend_from_slice(b"new\n");
    for (kind, name) in [
        (3, "fingerprint_guard.log.old"),
        (1, "account_profiles/a/web_Codex/fingerprint_guard.log"),
        (3, LOG),
    ] {
        let source = create(&src, kind, name, &before);
        let target = create(&dst, kind, name, &before);
        fs::write(&dst, &appended).unwrap();
        let active = name == LOG;
        assert_eq!(
            checked_remove(&src, &source, &dst, &target).unwrap(),
            active
        );
        assert_eq!(src.exists(), !active);
        assert_eq!(fs::read(&dst).unwrap(), appended);
    }
}

#[test]
fn edited_prefix_truncation_rotation_and_unproven_baselines_keep_the_old_log() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("old");
    let dst = dir.path().join("new");
    let source = create(&src, 3, LOG, b"history");
    let mut target = create(&dst, 3, LOG, b"history");
    for changed in ["hist", "historX + append"] {
        fs::write(&dst, changed).unwrap();
        assert!(!checked_remove(&src, &source, &dst, &target).unwrap());
    }
    fs::write(&dst, b"history + append").unwrap();
    target.hash[0] ^= 1;
    assert!(!checked_remove(&src, &source, &dst, &target).unwrap());
    target.hash[0] ^= 1;
    fs::rename(&dst, dir.path().join("rotated")).unwrap();
    fs::write(&dst, b"history + append").unwrap();
    assert!(!checked_remove(&src, &source, &dst, &target).unwrap());
    assert_eq!(fs::read(&src).unwrap(), b"history");
}

#[test]
fn identical_edits_to_both_files_cannot_replace_the_source_digest() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("old");
    let dst = dir.path().join("new");
    let source = create(&src, 3, LOG, b"data");
    let target = create(&dst, 3, LOG, b"data");
    let time = src.metadata().unwrap().modified().unwrap();
    fs::write(&src, b"edit").unwrap();
    File::options()
        .write(true)
        .open(&src)
        .unwrap()
        .set_modified(time)
        .unwrap();
    fs::write(&dst, b"edit + append").unwrap();
    assert!(!checked_remove(&src, &source, &dst, &target).unwrap());
    assert_eq!(fs::read(&src).unwrap(), b"edit");
}

#[cfg(windows)]
#[test]
fn both_handles_remain_protected_after_verifying_an_append() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old");
    let dst = dir.path().join("new");
    let source = create(&path, 3, LOG, b"data");
    let target = create(&dst, 3, LOG, b"data");
    fs::write(&dst, b"data + append").unwrap();
    let writer = File::options().append(true).open(&dst).unwrap();
    assert!(checked_remove(&path, &source, &dst, &target).is_err());
    drop(writer);
    let pair = Pair {
        path: &path,
        source: &source,
        dst: &dst,
        target: &target,
    };
    let mut original = checked_open(&path, &source, true, false).unwrap().unwrap();
    let pinned = updates::verify(
        &pair,
        &mut original,
        &mut Reader::default(),
        &AtomicBool::new(false),
    )
    .unwrap()
    .unwrap();
    for file in [&path, &dst] {
        assert!(File::options().write(true).open(file).is_err());
        assert!(fs::rename(file, dir.path().join("replacement")).is_err());
    }
    drop((original, pinned));
    assert!(checked_remove(&path, &source, &dst, &target).unwrap());
}

fn settings(badges: &str) -> Value {
    json!({"cg_privacy":"1", "cg_plan_badges_v1":badges})
}

#[test]
fn atomic_preference_save_accepts_only_proven_timestamp_updates() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("old");
    let dst = dir.path().join("new");
    let old = settings(r#"[["A","PLUS",1],["B","FREE",2]]"#);
    let new = settings(r#"[["A","PLUS",10],["B","FREE",2]]"#);
    for before in [
        serde_json::to_vec(&old).unwrap(),
        serde_json::to_vec_pretty(&old).unwrap(),
    ] {
        let source = create(&src, 2, PREFS, &before);
        let mut target = create(&dst, 2, PREFS, &serde_json::to_vec(&old).unwrap());
        store(&dst, &new).unwrap();
        target.hash[0] ^= 1;
        assert!(!checked_remove(&src, &source, &dst, &target).unwrap());
        target.hash[0] ^= 1;
        assert!(checked_remove(&src, &source, &dst, &target).unwrap());
        assert!(!src.exists());
        assert_eq!(load::<Value>(&dst).unwrap(), new);
    }
}

#[test]
fn malformed_duplicate_or_unrelated_changes_preserve_preferences() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("old");
    let dst = dir.path().join("new");
    let old = settings(r#"[["A","PLUS",1],["B","FREE",2]]"#).to_string();
    let new = settings(r#"[["A","PLUS",2],["B","FREE",2]]"#).to_string();
    let keeps = |before: &str, after: &str| {
        let source = create(&src, 2, PREFS, before.as_bytes());
        let target = create(&dst, 2, PREFS, before.as_bytes());
        atomic(&dst, after.as_bytes()).unwrap();
        assert!(
            !checked_remove(&src, &source, &dst, &target).unwrap(),
            "{after}"
        );
        assert!(src.is_file() && dst.is_file());
    };
    for badges in [
        r#"[["A","PLUS",2],["B","FREE",1]]"#,
        r#"[["A","PLUS",2],["C","FREE",2]]"#,
        r#"[["A","GO",2],["B","FREE",2]]"#,
        r#"[["A","PLUS",2],["A","FREE",2]]"#,
        r#"[["A","PLUS",2]]"#,
        r#"[["A","PLUS","2"],["B","FREE",2]]"#,
        r#"[["A","PLUS",2.5],["B","FREE",2]]"#,
        r#"[["A","PLUS",8640000000001],["B","FREE",2]]"#,
        r#"[["A","PLUS",2,3],["B","FREE",2]]"#,
        "broken",
    ] {
        keeps(&old, &settings(badges).to_string());
    }
    keeps(&old, &old);
    keeps(
        &old,
        &new.replace(r#""cg_privacy":"1""#, r#""cg_privacy":"0""#),
    );
    for field in [r#""unknown":"1","#, r#""cg_privacy":"1","#] {
        keeps(
            &old.replacen('{', &format!("{{{field}"), 1),
            &new.replacen('{', &format!("{{{field}"), 1),
        );
    }
    for (from, to) in [("PLUS", "UNKNOWN"), ("B", "A")] {
        keeps(&old.replace(from, to), &new.replace(from, to));
    }
}

#[test]
fn retained_counts_only_existing_files_and_uses_current_lengths() {
    let dir = tempfile::tempdir().unwrap();
    let old = Paths::unified(&dir.path().join("old"));
    let new = Paths::unified(&dir.path().join("new"));
    let mut items = Inventory::default();
    let keep = HashSet::from([PathBuf::from("account_profiles/a")]);
    for (kind, name) in [
        (1, "account_profiles/a/web_Codex/remaining"),
        (1, "account_profiles/a/web_Codex/missing"),
        (3, LOG),
    ] {
        let src = old.dirs()[kind].join(name);
        let dst = new.dirs()[kind].join(name);
        items.source.push(create(&src, kind, name, b"original"));
        items
            .destination
            .push(create(&dst, kind, name, b"original"));
        if name.ends_with("missing") {
            fs::remove_file(src).unwrap();
        } else {
            fs::write(src, b"now").unwrap();
        }
    }
    let cleanup = Cleanup {
        old: &old,
        new: &new,
        keep: &keep,
        live: None,
        solid_target: false,
    };
    let result = cleanup
        .run(items, 0, &mut bulk::Pressure::new(None), |_, _| {})
        .unwrap();
    assert_eq!((result.count, result.bytes, result.profiles), (2, 6, 1));
}

#[test]
fn small_archive_checks_both_contents_and_reuses_only_current_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("old");
    let dst = dir.path().join("new");
    let name = "account_profiles/a/web_Codex/file";
    let mut reader = Reader::default();
    let stop = AtomicBool::new(false);
    for size in [32768, 1, 0, 8193, 32769, 8192, 32] {
        let data = vec![0x93; size];
        let source = create(&src, 1, name, &data);
        let target = create(&dst, 1, name, &data);
        let pair = Pair {
            path: &src,
            source: &source,
            dst: &dst,
            target: &target,
        };
        assert_eq!(pair.inline(true), size <= INLINE_LIMIT as usize);
        assert!(!pair.inline(false));
        if size != 0 {
            for path in [&src, &dst] {
                let modified = path.metadata().unwrap().modified().unwrap();
                let mut edit = data.clone();
                edit[size - 1] ^= 1;
                for content in [&edit, &data] {
                    fs::write(path, content).unwrap();
                    File::options()
                        .write(true)
                        .open(path)
                        .unwrap()
                        .set_modified(modified)
                        .unwrap();
                    if content == &edit {
                        assert!(!pair.remove(&mut reader, &stop, None, true).unwrap());
                        assert!(src.exists() && dst.exists());
                    }
                }
            }
        }
        assert!(pair.remove(&mut reader, &stop, None, true).unwrap());
        assert!(!src.exists());
        assert_eq!(fs::read(&dst).unwrap(), data);
        assert!(reader.buf.capacity() <= INLINE_LIMIT as usize);
    }
}
