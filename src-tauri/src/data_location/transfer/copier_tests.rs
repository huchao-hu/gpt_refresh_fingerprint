use super::*;

fn file(index: usize, size: u64) -> Item {
    Item {
        kind: 1,
        name: PathBuf::from(format!(
            "account_profiles/测试/web_Codex/{}/{index:04}.bin",
            index / 32
        ))
        .into_boxed_path(),
        size,
        modified: 0,
    }
}

#[test]
fn both_flush_modes_preserve_distinct_files_hashes_order_and_progress() {
    let tmp = tempfile::tempdir().unwrap();
    let src = Paths::unified(&tmp.path().join("src"));
    let stop = AtomicBool::new(false);
    let limit = STREAM_BYTES as u64;
    let sizes = [
        0,
        1,
        65535,
        65536,
        65537,
        limit - 1,
        limit,
        limit + 1,
        5,
        5,
        0,
        1,
        2 * limit + 13,
    ];
    for (index, size) in sizes.into_iter().enumerate() {
        let path = src.file(&file(index, size)).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![index as u8; size as usize]).unwrap();
    }
    let items = enumerate(&src, &stop).unwrap();
    assert_eq!(items.len(), sizes.len());
    for grouped in [true, false] {
        let dst = Paths::unified(&tmp.path().join(grouped.to_string()));
        let mut copier = Copier::new(&src, &dst, &stop);

        let mut report = |_: &str, _, _| {};
        let mut meter = Progress::new(sizes.iter().sum(), &mut report);
        let mut entries = Vec::new();
        with_flushes(items.len(), grouped, &stop, |flush| {
            copier.copy(items.clone().into_iter(), &mut entries, &mut meter, flush)
        })
        .unwrap();
        assert_eq!(copier.reader.buf.capacity(), STREAM_BYTES);
        assert_eq!(meter.done, meter.total);
        assert!(entries.iter().map(|e| &e.item).eq(items.iter()));
        for (index, entry) in entries.iter().enumerate() {
            let path = dst.file(&entry.item).unwrap();
            let expected = vec![index as u8; sizes[index] as usize];
            assert_eq!(fs::read(path).unwrap(), expected);
            assert_eq!(entry.hash, FileHash::from(Sha256::digest(expected)));
        }
    }
}

#[test]
fn rotating_reader_narrows_large_windows_and_restores_small_ones() {
    assert_eq!(source_width(12, 12 * bulk::LARGE), 2);
    assert_eq!(source_width(512, bulk::WINDOW_BYTES), 3);
    assert_eq!(source_width(2, 8 * bulk::LARGE), 2);
    assert_eq!(source_width(128, 0), 3);
}

#[test]
fn parallel_windows_and_serial_files_share_one_ordered_inventory() {
    for layout in [drive::Layout::SeparateHdd, drive::Layout::HddToSolid] {
        check_parallel_windows(layout);
    }
}

fn check_parallel_windows(layout: drive::Layout) {
    let tmp = tempfile::tempdir().unwrap();
    let src = Paths::unified(&tmp.path().join("source"));
    let dst = Paths::unified(&tmp.path().join("destination"));
    let stop = AtomicBool::new(false);
    let mut items = Vec::new();
    for i in 0..(bulk::WINDOW + 36) {
        let size = if i == 17 {
            PARALLEL_LIMIT + 1
        } else if i == bulk::WINDOW + 19 {
            1024 * 1024
        } else {
            32
        };
        let item = file(i, size);
        let path = src.file(&item).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![i as u8; size as usize]).unwrap();
        items.push(item);
    }
    let mut copier = Copier::new(&src, &dst, &stop);
    copier.written = Some(Vec::new());
    copier.layout = layout;
    let mut entries = Vec::new();
    let mut report = |_: &str, _, _| {};
    let mut meter = Progress::new(items.iter().map(|i| i.size).sum(), &mut report);
    copier
        .copy(
            items.clone().into_iter(),
            &mut entries,
            &mut meter,
            &mut |_| panic!("普通档案不能进入前台落盘队列"),
        )
        .unwrap();
    assert_eq!(meter.done, meter.total);
    assert!(entries.iter().map(|e| &e.item).eq(&items));
    let ids = copier.written.unwrap();
    assert_eq!(ids.len(), entries.len());
    for (id, entry) in ids.iter().zip(entries) {
        let (actual, hash) = digest(&dst.file(&entry.item).unwrap(), &stop).unwrap();
        assert_eq!(actual, **id);
        assert_eq!(hash, entry.hash);
    }
}

#[test]
fn changed_length_aborts_before_scheduling_a_partial_file() {
    let tmp = tempfile::tempdir().unwrap();
    let src = Paths::unified(&tmp.path().join("src"));
    let dst = Paths::unified(&tmp.path().join("dst"));
    let stop = AtomicBool::new(false);
    let mut copier = Copier::new(&src, &dst, &stop);
    let item = file(0, 2);
    let path = src.file(&item).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"x").unwrap();
    let mut report = |_: &str, _, _| {};
    let mut meter = Progress::new(2, &mut report);
    let err = copier
        .copy(
            std::iter::once(item),
            &mut Vec::new(),
            &mut meter,
            &mut |_| panic!("已变更的文件不能进入确认队列"),
        )
        .unwrap_err();
    assert!(err.contains("大小发生变化"));
    assert_eq!(fs::read(path).unwrap(), b"x");
}

#[test]
fn stopping_after_first_write_does_not_open_the_next_file() {
    let tmp = tempfile::tempdir().unwrap();
    let src = Paths::unified(&tmp.path().join("src"));
    let dst = Paths::unified(&tmp.path().join("dst"));
    let stop = AtomicBool::new(false);
    let mut copier = Copier::new(&src, &dst, &stop);

    let items = vec![file(0, 1), file(1, 1)];
    for item in &items {
        let path = src.file(item).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }
    let second = dst.file(&items[1]).unwrap();
    let mut report = |_: &str, _, _| {};
    let mut meter = Progress::new(2, &mut report);
    let err = copier
        .copy(items.into_iter(), &mut Vec::new(), &mut meter, &mut |out| {
            out.sync_all().unwrap();
            stop.store(true, Ordering::Release);
            Ok(())
        })
        .unwrap_err();
    assert_eq!(err, STOP);
    assert_eq!(meter.done, 1);
    assert!(!second.exists());
}

#[test]
fn directory_cache_never_overwrites_or_recreates_a_removed_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let mut output = Output::default();
    let path = tmp.path().join("target/file");
    output
        .create(&path)
        .unwrap()
        .write_all(b"original")
        .unwrap();
    assert!(output.create(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"original");
    fs::rename(path.parent().unwrap(), tmp.path().join("old")).unwrap();
    assert!(output.create(&path).is_err());
    assert!(!path.exists());
}
