use super::*;
use serde_json::json;

fn queue() -> Queue {
    Queue {
        limits: Some(Limits {
            automatic: 20,
            manual: 5,
        }),
        ..Queue::default()
    }
}

#[test]
fn deadline_card_reports_capacity_only_when_automatic_requests_are_full() {
    let mut q = queue();
    q.limits.as_mut().unwrap().automatic = 1;
    let wait = |q: &Queue| json!(q.activity(&[]).unwrap())["automaticWait"].clone();
    q.admit("a".into(), 100).unwrap();
    q.admit("b".into(), 100).unwrap();
    assert!(wait(&q).is_null());
    assert_eq!(q.take(Lane::Automatic, 8), ["a"]);
    assert!(q.begin("a"));
    assert_eq!(wait(&q), "capacity");
    q.seal("a", WRITE_BUFFER_BYTES);
    assert_eq!(wait(&q), "writes");
    q.finish("a");
    assert!(wait(&q).is_null());
}

#[test]
fn deadline_coalesces_results_and_keeps_due_work_when_no_slot_is_free() {
    let mut q = queue();
    q.limits.as_mut().unwrap().automatic = 1;
    q.rescan();
    assert_eq!(q.automatic_step(100, 8), AutomaticStep::Scan);
    assert!(q.advance_scan(Some(104)));
    assert!(q.advance_scan(Some(102)));
    assert!(!q.advance_scan(Some(102)));
    assert!(!q.advance_scan(Some(105)));
    assert!(!q.advance_scan(None));
    assert_eq!(q.automatic_step(101, 8), AutomaticStep::Wait(Some(102)));
    q.admit("running".into(), 101).unwrap();
    assert_eq!(q.take(Lane::Automatic, 8), ["running"]);
    assert!(q.begin("running"));
    q.admit("waiting".into(), 101).unwrap();
    assert_eq!(q.automatic_step(102, 8), AutomaticStep::Wait(None));
    q.seal("running", WRITE_BUFFER_BYTES);
    assert_eq!(q.automatic_step(103, 8), AutomaticStep::Wait(None));
    q.finish("running");
    assert_eq!(q.take(Lane::Automatic, 8), ["waiting"]);
    assert_eq!(q.automatic_step(103, 8), AutomaticStep::Scan);
    assert_eq!(q.automatic_step(103, 8), AutomaticStep::Wait(None));
}

#[test]
fn deadline_manual_save_failure_restores_only_the_original_automatic_plan() {
    for (due, next, hold) in [
        (None, None, None),
        (Some(105), Some(105), None),
        (Some(100), Some(130), Some(130)),
    ] {
        let mut q = queue();
        q.enqueue("manual".into()).unwrap();
        assert_eq!(q.take(Lane::Manual, 1), ["manual"]);
        assert!(q.begin("manual"));
        assert_eq!(q.seal("manual", 1), None);
        // 手动进入保存阶段后，自动选号暂时跳过同一个账号。
        assert_eq!(q.excluded(100), ["manual"]);
        q.recheck_later("manual", due, 100, Duration::from_secs(30));
        q.finish("manual");
        assert_eq!(q.rechecks.get("manual").copied(), hold);
        assert_eq!(q.automatic_step(100, 1), AutomaticStep::Wait(next));
    }
}

#[test]
fn deadline_rechecks_survive_earlier_wakeups_and_expire_independently() {
    let mut q = queue();
    for (id, at) in [("a", 120), ("b", 130)] {
        q.admit(id.into(), 100).unwrap();
        q.recheck_later(id, None, 100, Duration::from_secs(at - 100));
        q.finish(id);
    }
    q.advance_scan(Some(105));
    assert_eq!(q.automatic_step(105, 8), AutomaticStep::Scan);
    let mut skip = q.excluded(105);
    skip.sort();
    assert_eq!(skip, ["a", "b"]);
    assert_eq!(q.automatic_step(106, 8), AutomaticStep::Wait(Some(120)));
    q.admit("a".into(), 106).unwrap();
    assert_eq!(q.outstanding(), 0);
    assert_eq!(q.automatic_step(120, 8), AutomaticStep::Scan);
    assert_eq!(q.excluded(120), ["b"]);
    assert_eq!(q.automatic_step(120, 8), AutomaticStep::Wait(Some(130)));
    q.admit("a".into(), 120).unwrap();
    assert_eq!(q.take(Lane::Automatic, 8), ["a"]);
    q.finish("a");
    assert_eq!(q.automatic_step(130, 8), AutomaticStep::Scan);
    assert!(q.excluded(130).is_empty());
    assert_eq!(q.automatic_step(130, 8), AutomaticStep::Wait(None));
}

#[test]
fn bounded_manual_queue_retains_exact_positions_and_deduplicates() {
    let mut q = queue();
    for n in 0..8192 {
        q.enqueue(format!("m{n}")).unwrap();
    }
    assert!(
        q.tickets.len() <= 256,
        "{} 个等待编号仍有常驻任务",
        q.tickets.len()
    );
    q.enqueue("m7890".into()).unwrap();
    assert!(q.cancel("m300").unwrap());
    let view = json!(q
        .activity(&["m120".into(), "m7890".into(), "m8191".into()])
        .unwrap());
    assert_eq!(view["manual"]["queued"], 8191);
    assert_eq!(view["items"]["m120"]["position"], 121);
    assert_eq!(view["items"]["m7890"]["position"], 7890);
    assert_eq!(view["items"]["m8191"]["position"], 8191);
    q.admit("m8000".into(), 44).unwrap();
    assert_eq!(q.take(Lane::Automatic, 32), ["m8000"]);
    assert!(q.begin("m8000"));
    assert_eq!(q.seal("m8000", 512), Some(44));
    assert!(q.finish("m8000"));
    assert_eq!(json!(q.activity(&[]).unwrap())["manual"]["queued"], 8190);
}

#[test]
fn waiting_snapshot_survives_phase_changes_but_detects_spill_edits() {
    let mut q = queue();
    for n in 0..900 {
        q.enqueue(format!("pick-{n}")).unwrap();
    }
    let revision = q.revision();
    let page = q.waiting_page(revision, "").unwrap().unwrap();
    assert_eq!(page.len(), 512);
    assert!(page.is_sorted());
    let cursor = page.last().unwrap();
    assert_eq!(q.take(Lane::Manual, 1), ["pick-0"]);
    assert!(q.begin("pick-0"));
    assert!(q.waiting_page(revision, cursor).unwrap().is_some());
    assert!(q.cancel("pick-812").unwrap());
    assert!(q.waiting_page(revision, cursor).unwrap().is_none());
}

#[test]
fn manual_continuous_refill_cancellation_and_lane_handoff_keep_order() {
    let mut q = queue();
    let mut expected = VecDeque::new();
    for n in 0..1024 {
        let id = format!("m{n}");
        q.enqueue(id.clone()).unwrap();
        expected.push_back(id);
    }
    for i in 0..120 {
        let extra = format!("extra-{i}");
        q.enqueue(extra.clone()).unwrap();
        expected.push_back(extra);
        let cancelled = expected.remove(212).unwrap();
        assert!(q.cancel(&cancelled).unwrap());
        // 让一条还在临时库的手动任务复用自动查询，另一次点击仍只能有一个位置。
        let handoff = expected.remove(229).unwrap();
        q.admit(handoff.clone(), 10).unwrap();
        q.enqueue(handoff.clone()).unwrap();
        let automatic = q.take(Lane::Automatic, 1);
        assert_eq!(automatic, std::slice::from_ref(&handoff));
        assert!(q.begin(&handoff));
        assert_eq!(q.seal(&handoff, 256), Some(10));
        assert!(q.finish(&handoff));
        q.refill(3).unwrap();
        let batch = q.take(Lane::Manual, 5);
        assert_eq!(batch.len(), 5);
        for id in &batch {
            assert_eq!(&expected.pop_front().unwrap(), id);
            assert!(q.begin(id));
            q.seal(id, WRITE_BUFFER_BYTES / 4);
        }
        assert!(q.take(Lane::Manual, 1).is_empty());
        for id in &batch {
            assert!(q.finish(id));
        }
        assert!(q.tickets.len() <= MANUAL_WINDOW);
        assert_eq!(q.outstanding(), expected.len());
        let last = expected.back().unwrap();
        let view = q.activity(std::slice::from_ref(last)).unwrap();
        assert_eq!(view.items[last.as_str()].position, Some(expected.len()));
    }
    while !expected.is_empty() {
        q.refill(3).unwrap();
        let batch = q.take(Lane::Manual, 5);
        assert!(!batch.is_empty());
        for id in batch {
            assert_eq!(expected.pop_front().unwrap(), id);
            assert!(q.finish(&id));
        }
    }
    assert!(!q.manual_active());
    assert_eq!(q.outstanding(), 0);
}

#[test]
fn buffer_status_exposes_independent_write_protection() {
    let mut q = queue();
    q.enqueue("m".into()).unwrap();
    q.admit("a".into(), 9).unwrap();
    for (lane, id, size) in [
        (Lane::Manual, "m", 320),
        (Lane::Automatic, "a", 8 * 1024 * 1024),
    ] {
        assert_eq!(q.take(lane, 5), [id]);
        assert!(q.begin(id));
        q.seal(id, size);
    }
    let data = json!(q.activity(&[]).unwrap());
    assert_eq!(data["saving"], 2);
    assert_eq!(data["writes"]["limitBytes"], 8388608);
    assert_eq!(
        data["writes"]["automatic"],
        json!({"pending":1,"bytes":8388608,"protected":true})
    );
    assert_eq!(
        data["writes"]["manual"],
        json!({"pending":1,"bytes":320,"protected":false})
    );
    assert_eq!(data["outstanding"], 2);
    q.finish("a");
    let done = json!(q.activity(&[]).unwrap());
    assert_eq!(done["writes"]["automatic"]["protected"], false);
    assert_eq!(done["outstanding"], 1);
}
