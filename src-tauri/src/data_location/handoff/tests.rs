//! 使用临时目录隔离每条管道。两端都在测试进程内，不运行应用或创建窗口。
use super::{pipe::Pipe, *};

const WAIT: Duration = Duration::from_secs(3);

fn channel() -> (Pipe, Pipe) {
    let tmp = tempfile::tempdir().unwrap();
    let home = Home {
        fixed: tmp.path().join("storage"),
        legacy: Paths::unified(tmp.path()),
    };
    let server = Pipe::listen(&home).unwrap();
    let pid = std::process::id();
    let client = Pipe::open(&home, Some(pid), WAIT).unwrap();
    assert_eq!(server.accept().unwrap(), Some(pid));
    (server, client)
}

fn connect(snapshot: Snapshot, request: &str, id: &str) -> R<(Pipe, Link)> {
    let (server, client) = channel();
    server.send(&Message::Hello(snapshot)).map_err(io)?;
    let link = Link::connect(client, request.to_owned(), id, WAIT)?;
    Ok((server, link))
}

#[test]
fn empty_pipe_is_idle_and_cancellation_is_consumed_once() {
    let id = mail_core::id();
    let (server, mut source) = connect(Snapshot::new(id.clone()), "request", &id).unwrap();
    for _ in 0..3 {
        assert!(server.read::<Message>().unwrap().is_none());
        assert!(!source.cancel_requested());
        assert!(source.connected);
    }
    server.send(&Message::Cancel).unwrap();
    assert!(source.cancel_requested());
    assert!(!source.cancel_requested());
    assert!(source.connected);
    source.stop();
    assert!(matches!(server.wait(WAIT).unwrap(), Message::Stop));
    server.disconnect();
    assert!(!source.cancel_requested());
    assert!(!source.connected);
}

#[test]
fn handshake_checks_migration_id_and_process_role() {
    let mut snapshot = Snapshot::new(mail_core::id());
    assert!(connect(snapshot.clone(), "request", &mail_core::id()).is_err());
    assert!(connect(snapshot.clone(), "", &snapshot.id).is_err());
    snapshot.attempt = 1;
    assert!(connect(snapshot.clone(), "request", &snapshot.id).is_err());
}

#[test]
fn late_cancel_does_not_replace_handoff_acknowledgement() {
    let id = mail_core::id();
    let (server, mut source) = connect(Snapshot::new(id.clone()), "request", &id).unwrap();
    assert!(source.summary().is_none());
    source.step(Phase::Switching, 0, 0);
    let Message::Frame(before) = server.wait(WAIT).unwrap() else {
        panic!("缺少切换进度");
    };
    assert_eq!(before.phase, Phase::Switching);
    server.send(&Message::Cancel).unwrap();
    let mut next = std::thread::scope(|s| {
        let commit = s.spawn(|| source.commit());
        let Message::Frame(restart) = server.wait(WAIT).unwrap() else {
            panic!("缺少重启进度");
        };
        assert!(before.newer(&restart));
        let Message::Commit(end) = server.wait(WAIT).unwrap() else {
            panic!("缺少交接请求");
        };
        assert_eq!(end.id, id);
        assert_eq!(end.phase, Phase::Restarting);
        assert_eq!(end.seq, restart.seq);
        server.send(&Message::Accepted).unwrap();
        assert!(commit.join().unwrap());
        end
    });
    assert!(source.pipe.read::<Message>().unwrap().is_none());
    next.attempt = 1;
    let (receiver, mut app) = connect(next.clone(), "", &id).unwrap();
    app.step(Phase::Activating, 0, 0);
    let Message::Frame(active) = receiver.wait(WAIT).unwrap() else {
        panic!("缺少接手进度");
    };
    assert!(next.newer(&active));
    assert_eq!(active.phase, Phase::Activating);
    assert_eq!(app.summary().unwrap()["attempt"], 1);
    assert!(app.visible());
    assert!(matches!(receiver.wait(WAIT).unwrap(), Message::Visible));
}

#[test]
fn only_accept_newer_frames_from_the_current_attempt() {
    let mut current = Snapshot::new(mail_core::id());
    current.attempt = 2;
    current.update(Phase::Activating, 0, 2, 100);
    let mut next = current.clone();
    next.update(Phase::Activating, 1, 2, 100);
    assert!(current.newer(&next));
    assert!(!next.newer(&next));
    assert!(!next.newer(&current));
    for stale in [
        Snapshot {
            id: mail_core::id(),
            ..next.clone()
        },
        Snapshot {
            attempt: 1,
            ..next.clone()
        },
        Snapshot {
            attempt: 3,
            ..next.clone()
        },
        Snapshot {
            phase: Phase::Restarting,
            ..next.clone()
        },
        Snapshot {
            elapsed: 99,
            ..next
        },
    ] {
        assert!(!current.newer(&stale));
    }
}

#[test]
fn cancellation_ends_before_directory_switch() {
    use Phase::*;
    for phase in [Waiting, Copying, Settings, Flushing, Verifying] {
        assert!(phase.cancellable(), "{phase:?}");
    }
    for phase in [
        Preparing, Switching, Restarting, Activating, Cleaning, Legacy, Opening, Recovery, Reverted,
    ] {
        assert!(!phase.cancellable(), "{phase:?}");
    }
}

#[test]
fn substeps_keep_their_original_start_time_across_restart() {
    let mut state = Snapshot::new(mail_core::id());
    for (phase, at) in [
        (Phase::Waiting, 3),
        (Phase::Copying, 7),
        (Phase::Settings, 20),
        (Phase::Flushing, 23),
        (Phase::Verifying, 31),
        (Phase::Switching, 42),
        (Phase::Restarting, 43),
        (Phase::Activating, 2042),
        (Phase::Cleaning, 2060),
        (Phase::Legacy, 2070),
        (Phase::Opening, 2096),
    ] {
        state.update(phase, 0, 0, at);
    }
    assert_eq!(state.times, [7, 24, 11, 2000, 18, 36].map(Some));
    let summary = state.summary();
    assert_eq!(summary["elapsedMs"], 2096);
    for step in summary["steps"].as_array().unwrap() {
        assert_eq!(step["status"], "已完成");
    }
}

#[test]
fn missing_steps_and_failed_validation_are_not_reported_as_success() {
    for (phase, reason) in [
        (Phase::Reverted, "未通过，已回退"),
        (Phase::Recovery, "需要恢复"),
    ] {
        let mut state = Snapshot::new(mail_core::id());
        state.update(Phase::Restarting, 0, 0, 45);
        state.update(Phase::Activating, 0, 0, 80);
        state.update(phase, 0, 0, 120);
        let summary = state.summary();
        let steps = &summary["steps"];
        for i in [1usize, 2] {
            assert_eq!(steps[i]["status"], "未记录");
            assert!(steps[i]["ms"].is_null());
        }
        assert_eq!(steps[4]["status"], reason);
        assert_eq!(steps[5]["status"], "未执行");
        assert!(steps[5]["ms"].is_null());
    }
}

#[test]
fn kept_files_survive_a_legacy_error_and_a_second_startup() {
    let id = mail_core::id();
    let mut state = Snapshot::new(id.clone());
    state.attempt = 1;
    let (_server, mut app) = connect(state, "", &id).unwrap();
    app.step(Phase::Cleaning, 0, 2);
    app.finish(Phase::Legacy, Cleanup::Kept(2));
    app.legacy_done(false, Some(1));
    assert_eq!(
        app.summary().unwrap()["steps"][5]["status"],
        "已保留 2 个文件"
    );
    let mut saved = app.snapshot;
    saved.attempt += 1;
    let (_next_server, mut retry) = connect(saved, "", &id).unwrap();
    retry.finish(Phase::Opening, Cleanup::Unneeded);
    assert_eq!(
        retry.summary().unwrap()["steps"][5]["status"],
        "已保留 2 个文件"
    );
}

#[test]
fn background_cleanup_allows_showing_the_app_even_after_a_legacy_error() {
    for legacy_ok in [true, false] {
        let id = mail_core::id();
        let mut state = Snapshot::new(id.clone());
        state.attempt = 1;
        let (receiver, mut app) = connect(state, "", &id).unwrap();
        app.finish(Phase::Legacy, Cleanup::Background);
        assert!(matches!(receiver.wait(WAIT).unwrap(), Message::Frame(_)));
        app.legacy_done(legacy_ok, Some(7));
        assert!(matches!(receiver.wait(WAIT).unwrap(), Message::Frame(_)));
        let step = &app.summary().unwrap()["steps"][5];
        assert_eq!(step["status"], "后台处理中");
        assert!(step["ms"].is_null());
        assert!(app.visible());
        assert!(matches!(receiver.wait(WAIT).unwrap(), Message::Visible));
    }
}

#[test]
fn legacy_cleanup_excludes_webview_loading_and_reports_pending_work() {
    let id = mail_core::id();
    for (ok, expected) in [(true, "已完成"), (false, "待重试")] {
        let mut state = Snapshot::new(id.clone());
        state.attempt = 1;
        state.update(Phase::Cleaning, 0, 2, 100);
        state.update(Phase::Legacy, 0, 0, 135);
        let (_server, mut app) = connect(state, "", &id).unwrap();
        // 模拟 WebView 加载了 3 秒，实际清理旧偏好只花了 7 毫秒。
        app.base += 3007;
        app.legacy_done(ok, Some(7));
        let summary = app.summary().unwrap();
        assert!(summary["elapsedMs"].as_u64().unwrap() >= 3142);
        assert_eq!(summary["steps"][5]["ms"], 42);
        assert_eq!(summary["steps"][5]["status"], expected);
    }
}
