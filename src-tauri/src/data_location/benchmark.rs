//! 离线计时。AEGIS_TEST_VOLUME 可指定另一个盘上的已有目录，只在新建的临时子目录内写入。
use super::*;
use rusqlite::{Connection, OpenFlags};
use std::time::Instant;

const PROFILES: usize = 32;
const PROFILE_BYTES: usize = 256 * 1024;

/// 比较同一目录的完整清单与轻量预览。容量仅指预览持有的容器及路径，不含分配器和进程开销。
#[test]
#[ignore = "offline: measure preview on 4096 synthetic profile files"]
fn migration_preview_benchmark() {
    let f = fixture();
    let storage = f.open();
    let dir = storage
        .paths
        .profiles
        .join("account_profiles/demo/web_Codex/cache");
    fs::create_dir_all(&dir).unwrap();
    for i in 0..4096 {
        fs::write(dir.join(format!("entry-{i:05}.bin")), b"fixture").unwrap();
    }
    let full = || {
        let start = Instant::now();
        let items = enumerate(&storage.paths, &storage.stop).unwrap();
        let elapsed = start.elapsed();
        let retained = items.capacity() * std::mem::size_of::<Item>()
            + items
                .iter()
                .map(|i| i.name.as_os_str().len())
                .sum::<usize>();
        let bytes = items.iter().map(|i| i.size).sum::<u64>();
        (items.len(), bytes, retained, elapsed)
    };
    let preview = || {
        let start = Instant::now();
        let stats = scan(&storage.paths, &storage.stop).unwrap();
        let elapsed = start.elapsed();
        let retained = stats.mail.capacity() * std::mem::size_of::<PathBuf>()
            + stats.mail.iter().map(|name| name.capacity()).sum::<usize>();
        (stats.count, stats.bytes, retained, elapsed)
    };
    for round in 0..5 {
        let (a, b) = if round % 2 == 0 {
            (full(), preview())
        } else {
            let b = preview();
            (full(), b)
        };
        assert_eq!((a.0, a.1), (b.0, b.1));
        println!(
            "preview_sample={round} items={} retained_bytes={}/{} time={:?}/{:?}",
            a.0, a.2, b.2, a.3, b.3
        );
    }
}

fn seed(f: &Fixture) {
    let paths = &f.home.legacy;
    // 使用真实建库流程和触发器，只写合成的地址与邮件元数据。
    drop(mail_core::Mailbox::open(&paths.mail, true, |_| {}).unwrap());
    let db = Connection::open_with_flags(paths.mail.join(DB), OpenFlags::SQLITE_OPEN_READ_WRITE)
        .unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
         PRAGMA journal_mode=WAL;
         BEGIN;
         INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at,account_service)
           VALUES('owner','ACCOUNT','main@example.test','main@example.test',1,1,'ICLOUD');
         INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
           VALUES('owner','ICLOUD','imap.example.test',993,'main@example.test','INBOX',1,1,1);
         CREATE TEMP TABLE n AS WITH RECURSIVE numbers(i) AS
           (SELECT 1 UNION ALL SELECT i+1 FROM numbers WHERE i<37500) SELECT i FROM numbers;
         INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at)
           SELECT 'addr'||i,'ALIAS','box'||i||'@example.test','box'||i||'@example.test',i,i
           FROM n WHERE i<=750;
         INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
           SELECT 'addr'||i,'owner','ICLOUD',i,i FROM n WHERE i<=750;
         INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,
                                  received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
           SELECT 'm'||i,'owner','addr'||(1+(i-1)%750),'INBOX',45,i,'Team','message '||i,
                  i,200,0,'UNREADABLE',i,i FROM n;
         COMMIT;",
    )
    .unwrap();
    let payload = "x".repeat(PROFILE_BYTES);
    for i in 0..PROFILES {
        let profile = paths.profiles.join(format!("account_profiles/bench-{i}"));
        write(profile.join("profile_meta.json"), r#"{"fixture":true}"#);
        write(profile.join("web_Codex/data.bin"), &payload);
    }
}

#[test]
#[ignore = "offline: 750 aliases, 37500 message headers and 32 synthetic profiles"]
fn migration_full_flow_benchmark() {
    let f = fixture();
    seed(&f);
    let mut base = std::env::var_os("AEGIS_TEST_VOLUME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| f.tmp.path().to_owned());
    if cfg!(windows) && base.as_os_str().len() == 2 && base.to_string_lossy().ends_with(':') {
        base.push(std::path::MAIN_SEPARATOR_STR);
    }
    assert!(base.is_absolute() && base.is_dir(), "请指定已有的绝对目录");
    let target = tempfile::Builder::new()
        .prefix("aegis-bench-")
        .tempdir_in(base)
        .unwrap();
    let before = Instant::now();
    let source = f.open();
    let old_open = before.elapsed();
    let started = Instant::now();
    let pv = preview(&source, target.path().to_owned(), false);
    let scanned = started.elapsed();
    let files = pv.scan.count;
    let bytes = pv.scan.bytes;
    let mut verifying = None;
    let mut switching = None;
    // run 走真实的排空、Job::perform、快照和文件校验，计时不包含造数。
    let job_start = Instant::now();
    run(&source, pv, |phase, _, _| match phase {
        "verifying" if verifying.is_none() => verifying = Some(job_start.elapsed()),
        "switching" => switching = Some(job_start.elapsed()),
        _ => {}
    })
    .unwrap();
    let job = job_start.elapsed();
    assert!(source.paths.mail.join(DB).is_file());
    drop(source);
    let restart = Instant::now();
    let active = Storage::open(f.home.clone(), true).unwrap();
    let reopen = restart.elapsed();
    let total = started.elapsed();
    assert!(active.session().success, "{}", active.session().notice);
    assert_eq!(active.root().as_deref(), Some(target.path()));
    assert!(active.home.record().unwrap().cleanup.is_none());
    assert!(!f.home.legacy.mail.join(DB).exists());
    assert!(f.home.legacy.profiles.join("user.txt").is_file());
    let db =
        Connection::open_with_flags(active.paths.mail.join(DB), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let counts: (i64, i64) = db.query_row(
        "SELECT (SELECT count(*) FROM mail_alias WHERE id<>account_id), (SELECT count(*) FROM mail_message)",
        [], |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!(counts, (750, 37_500));
    for i in 0..PROFILES {
        let file = format!("account_profiles/bench-{i}/web_Codex/data.bin");
        assert_eq!(
            active.paths.profiles.join(&file).metadata().unwrap().len(),
            PROFILE_BYTES as u64
        );
        assert!(!f.home.legacy.profiles.join(file).exists());
    }
    let verify_at = verifying.unwrap();
    let switch_at = switching.unwrap();
    drop(db);
    finish_web(&active);
    drop(active);
    let after = Instant::now();
    let reopened = f.open();
    let new_open = after.elapsed();
    assert_eq!(reopened.root().as_deref(), Some(target.path()));
    assert!(!reopened.recovery);
    println!("old_open={old_open:?} new_open={new_open:?}");
    println!(
        "files={files} bytes={bytes} preview={scanned:?} prepare_copy={verify_at:?} verify={:?} switch={:?} job={job:?} restart_verify_cleanup={reopen:?} total={total:?}",
        switch_at - verify_at, job - switch_at
    );
}

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;

fn bench_dir(key: &str) -> TempDir {
    let base = PathBuf::from(std::env::var_os(key).unwrap_or_else(|| panic!("未设置 {key}")));
    // local 拒绝直接把盘符根目录用作数据目录。这里只在盘内创建临时子目录。
    if base.parent().is_none() && base.is_absolute() {
        local(&base.join("aegis-bench")).unwrap();
    } else {
        local(&base).unwrap();
    }
    assert!(base.is_dir(), "{key} 必须是已存在的本机绝对目录");
    tempfile::Builder::new()
        .prefix("aegis-distribution-")
        .tempdir_in(base)
        .unwrap()
}

struct Band {
    count: usize,
    bytes: u64,
    min: u64,
    max: u64,
}

fn distribution(sample: &str, base: &Scan) -> Vec<Band> {
    const SMALL: u64 = 419_973_556;
    const LARGE: u64 = 2_990_743_251;
    const MEDIUM: u64 = 4_861_817_364 - SMALL - LARGE;
    let fixed = |count: usize, size: u64| Band {
        count,
        bytes: count as u64 * size,
        min: size,
        max: size,
    };
    match sample {
        "one" => vec![fixed(1, 256 * MIB)],
        "small" => vec![fixed(4096, 64 * KIB)],
        "compact" => vec![fixed(256, 8 * KIB), fixed(32, 384 * KIB), fixed(2, 6 * MIB)],
        "boundary2" => vec![fixed(384, 8 * KIB), fixed(2, 6 * MIB)],
        "boundary3" => vec![fixed(384, 8 * KIB), fixed(3, 6 * MIB)],
        "large" => vec![fixed(128, 4 * KIB), fixed(24, 6 * MIB)],
        "dense" => vec![fixed(16_384, KIB)],
        "mixed" | "full" => {
            let scale = if sample == "full" { 1 } else { 32 };
            // 统一目录自身的设置也会被复制，计入首档，保证 full 的总量精确。
            vec![
                Band {
                    count: 60_261 / scale - base.count,
                    bytes: SMALL / scale as u64 - base.bytes,
                    min: 1,
                    max: 64 * KIB,
                },
                Band {
                    count: 5850 / scale,
                    bytes: MEDIUM / scale as u64,
                    min: 64 * KIB + 1,
                    max: MIB - 1,
                },
                Band {
                    count: 459 / scale,
                    bytes: LARGE / scale as u64,
                    min: MIB,
                    max: u64::MAX,
                },
            ]
        }
        _ => panic!("不支持的 AEGIS_BENCH_SAMPLE"),
    }
}

fn seed_distribution(profiles: &Path, bands: &[Band]) {
    // 每对文件在均值上做等量加减，余数按字节分配。各档大小和总字节可复现。
    let block: Vec<u8> = (0..256 * KIB).map(|i| (i % 251) as u8).collect();
    let mut dir = PathBuf::new();
    let mut index = 0;
    for band in bands {
        let mean = band.bytes / band.count as u64;
        let remainder = band.bytes % band.count as u64;
        let range = (mean - band.min).min(band.max.saturating_sub(mean + 1));
        for i in 0..band.count {
            let offset = (i as u64 / 2 * 104_729) % (range + 1);
            let size = mean + u64::from((i as u64) < remainder);
            let size = if i % 2 == 1 {
                size - offset
            } else if i + 1 < band.count {
                size + offset
            } else {
                size
            };
            assert!((band.min..=band.max).contains(&size));
            if index % 128 == 0 {
                let group = index / 128;
                dir = profiles.join(format!(
                    "account_profiles/bench-{:02}/web_Codex/cache/{group:04}",
                    group % PROFILES
                ));
                fs::create_dir_all(&dir).unwrap();
            }
            let mut file = File::create(dir.join(format!("entry-{index:06}.bin"))).unwrap();
            let mut left = size;
            while left > 0 {
                let n = left.min(block.len() as u64) as usize;
                file.write_all(&block[..n]).unwrap();
                left -= n as u64;
            }
            index += 1;
        }
    }
}

/// 在两个指定的本机目录内分别使用临时目录。首次迁移仅用于建立真实的统一目录，
/// 计时只覆盖第二次预览、复制、校验、切换、重新打开及旧数据清理。
#[test]
#[ignore = "offline: AEGIS_BENCH_SOURCE, AEGIS_BENCH_TARGET and AEGIS_BENCH_SAMPLE"]
fn migration_distribution_benchmark() {
    let src = bench_dir("AEGIS_BENCH_SOURCE");
    let dst = bench_dir("AEGIS_BENCH_TARGET");
    let sample = std::env::var("AEGIS_BENCH_SAMPLE").expect("请设置 AEGIS_BENCH_SAMPLE");
    let f = Fixture {
        home: sandbox_home(src.path()),
        tmp: src,
    };
    let original = stage(&f);
    let source = f.open();
    assert_eq!(source.root().as_deref(), Some(original.as_path()));
    finish_web(&source);
    let protected = original.join("do-not-migrate.txt");
    write(&protected, "unrelated");
    let base = scan(&source.paths, &source.stop).unwrap();
    let bands = distribution(&sample, &base);
    let payload_files = bands.iter().map(|b| b.count).sum::<usize>();
    let payload_bytes = bands.iter().map(|b| b.bytes).sum::<u64>();
    let files = base.count + payload_files;
    let bytes = base.bytes + payload_bytes;
    if sample == "full" {
        assert_eq!((files, bytes), (66_570, 4_861_817_364));
    }
    let seeding = Instant::now();
    seed_distribution(&source.paths.profiles, &bands);
    println!(
        "sample={sample} payload_files={payload_files} payload_bytes={payload_bytes} files={files} bytes={bytes} seed={:?}",
        seeding.elapsed()
    );
    if std::env::var("AEGIS_BENCH_SEED_ONLY").as_deref() == Ok("1") {
        let check = scan(&source.paths, &source.stop).unwrap();
        assert_eq!((check.count, check.bytes), (files, bytes));
        return;
    }

    let start = Instant::now();
    let pv = preview(&source, dst.path().to_owned(), false);
    let preview_time = start.elapsed();
    assert_eq!((pv.scan.count, pv.scan.bytes), (files, bytes));
    let mut copying = None;
    let mut verifying = None;
    let mut switching = None;
    let mut last = None;
    let mut report = Instant::now();
    run(&source, pv, |phase, done, total| {
        match phase {
            "copying" if copying.is_none() => copying = Some(start.elapsed()),
            "verifying" if verifying.is_none() => verifying = Some(start.elapsed()),
            "switching" if switching.is_none() => switching = Some(start.elapsed()),
            _ => {}
        }
        if last.as_deref() != Some(phase) || report.elapsed().as_secs() >= 30 {
            println!(
                "phase={phase} done={done}/{total} elapsed={:?}",
                start.elapsed()
            );
            last = Some(phase.to_owned());
            report = Instant::now();
        }
    })
    .unwrap();
    assert!(original.join(MARK).is_file());
    drop(source);
    let restart = start.elapsed();
    let active = f.open();
    let total = start.elapsed();
    assert!(active.session().success, "{}", active.session().notice);
    assert_eq!(active.root().as_deref(), Some(dst.path()));
    let mut record = f.home.record().unwrap();
    assert!(record.pending.is_none() && !record.legacy_cleanup);
    let background = active.cleaning.load(Ordering::Acquire);
    assert_eq!(record.cleanup.is_some(), background);
    assert_eq!(original.join(MARK).exists(), background);
    assert_eq!(fs::read_to_string(protected).unwrap(), "unrelated");
    assert!(!dst.path().join("do-not-migrate.txt").exists());
    let old = scan(&Paths::unified(&original), &active.stop).unwrap();
    assert_eq!(old.count, if background { files } else { 0 });
    let moved = scan(&active.paths, &active.stop).unwrap();
    assert_eq!((moved.count, moved.bytes), (files, bytes));
    let copy_start = copying.unwrap();
    let verify_start = verifying.unwrap();
    let switch_start = switching.unwrap();
    let copy = verify_start - copy_start;
    let seconds = copy.as_secs_f64();
    println!(
        "sample={sample} files={files} bytes={bytes} preview={preview_time:?} prepare={:?} copy={copy:?} copy_ns={} verify={:?} switch={:?} restart_verify={:?} background={background} ready={total:?} ready_ns={} files_per_s={:.2} MiB_per_s={:.2}",
        copy_start - preview_time,
        copy.as_nanos(),
        switch_start - verify_start,
        restart - switch_start,
        total - restart,
        total.as_nanos(),
        files as f64 / seconds,
        bytes as f64 / MIB as f64 / seconds,
    );
    if background && std::env::var("AEGIS_BENCH_CLEANUP").as_deref() == Ok("1") {
        let state = sandbox_runtime(&f, active);
        state.storage.access.exclusive().unwrap();
        let cleanup_start = Instant::now();
        let kept = cleanup_running(&f.home, &mut record, |_, _| {}, Some(&state)).unwrap();
        let elapsed = cleanup_start.elapsed();
        state.storage.access.downgrade().unwrap();
        assert_eq!(kept, 0);
        assert!(record.cleanup.is_none());
        assert!(state.storage.home.record().unwrap().cleanup.is_none());
        assert!(!original.join(MARK).exists());
        assert_eq!(
            fs::read_to_string(original.join("do-not-migrate.txt")).unwrap(),
            "unrelated"
        );
        assert_eq!(
            scan(&Paths::unified(&original), &state.storage.stop)
                .unwrap()
                .count,
            0
        );
        let verified = scan(&state.storage.paths, &state.storage.stop).unwrap();
        assert_eq!((verified.count, verified.bytes), (files, bytes));
        println!(
            "background_cleanup={elapsed:?} cleanup_ns={} ready_plus_cleanup_ns={}",
            elapsed.as_nanos(),
            (total + elapsed).as_nanos()
        );
    }
}
