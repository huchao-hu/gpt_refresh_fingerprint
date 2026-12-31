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
