use std::cell::RefCell;
use std::rc::Rc;

use feather_webcore::{EventLoop, RafId, TaskSource, TimerId};

#[test]
fn task_and_microtask_checkpoint_ordering() {
    let el = EventLoop::<&'static str>::new();
    el.post_task(TaskSource::DomManipulation, "task1");
    el.post_task(TaskSource::DomManipulation, "task2");

    let mut log = Vec::new();
    let r1 = el.step_turn_with(
        0,
        &mut log,
        |log, task| {
            log.push(task);
            el.queue_microtask("m1");
            el.queue_microtask("m2");
        },
        |log, micro| {
            log.push(micro);
            if micro == "m1" {
                el.queue_microtask("m1_nested");
            }
        },
    );
    assert!(r1.ran_task);
    assert_eq!(r1.task_source, Some(TaskSource::DomManipulation));
    assert_eq!(r1.microtasks.executed, 3);
    assert!(!r1.microtasks.hit_cap);
    assert_eq!(log, vec!["task1", "m1", "m2", "m1_nested"]);

    let shared_log = RefCell::new(log);
    let r2 = el.step_turn(
        0,
        |task| shared_log.borrow_mut().push(task),
        |micro| shared_log.borrow_mut().push(micro),
    );
    assert!(r2.ran_task);
    assert_eq!(r2.microtasks.executed, 0);
    assert_eq!(
        *shared_log.borrow(),
        vec!["task1", "m1", "m2", "m1_nested", "task2"]
    );
}

#[test]
fn runaway_microtask_loop_stops_at_cap_and_reentrant_drain_is_noop() {
    let el = EventLoop::<usize>::new();
    el.queue_microtask(0);

    let mut seen = 0usize;
    let report = el.drain_microtasks(25, |n| {
        seen += 1;
        // Re-entrant drain inside a microtask must be a no-op per HTML §8.1.7.3.
        let nested = el.drain_microtasks(10, |_| {
            panic!("re-entrant drain_microtasks must not execute callbacks");
        });
        assert_eq!(nested.executed, 0);
        el.queue_microtask(n + 1);
    });

    assert_eq!(seen, 25);
    assert_eq!(report.executed, 25);
    assert!(report.hit_cap);
    assert_eq!(report.remaining, 1);
    assert_eq!(el.pending_microtask_count(), 1);
}

#[test]
fn round_robin_fairness_across_task_sources() {
    let el = EventLoop::<(&'static str, u32)>::new();
    // Flood Networking with 4 tasks, plus 2 UserInteraction and 1 Generic.
    for i in 1..=4 {
        el.post_task(TaskSource::Networking, ("net", i));
    }
    el.post_task(TaskSource::UserInteraction, ("ui", 1));
    el.post_task(TaskSource::UserInteraction, ("ui", 2));
    el.post_task(TaskSource::Generic, ("gen", 1));

    let mut order = Vec::new();
    while el.has_pending_work() {
        let rep = el.step_turn(0, |t| order.push(t), |_| {});
        assert!(rep.ran_task);
    }

    // First round gives every non-empty source a turn before Networking runs its 2nd task.
    assert_eq!(
        order,
        vec![
            ("ui", 1),
            ("net", 1),
            ("gen", 1),
            ("ui", 2),
            ("net", 2),
            ("net", 3),
            ("net", 4),
        ]
    );
}

#[test]
fn timeout_ordering_due_times_and_nonzero_ids() {
    assert_eq!(TimerId::new(0), None);
    assert_eq!(RafId::new(0), None);

    let el = EventLoop::<&'static str>::new();
    assert_eq!(el.next_due_ms(), None);

    let id_a = el.set_timeout(100, 20, "due_120_first");
    let id_b = el.set_timeout(100, 10, "due_110");
    let id_c = el.set_timeout(100, 20, "due_120_second");
    assert!(id_a.get() >= 1);
    assert!(id_b.get() >= 1);
    assert!(id_c.get() >= 1);
    assert_ne!(id_a, id_b);
    assert_ne!(id_b, id_c);

    assert_eq!(el.next_due_ms(), Some(110));
    assert!(!el.has_immediate_work(109));
    assert!(el.has_immediate_work(110));

    let mut fired = Vec::new();
    // Before 110ms nothing fires.
    let rep = el.step_turn(105, |t| fired.push(t), |_| {});
    assert!(!rep.ran_task);
    assert!(fired.is_empty());

    // At 120ms all three are due: earliest due_ms first, ties broken FIFO.
    while el.has_immediate_work(120) {
        el.step_turn(120, |t| fired.push(t), |_| {});
    }
    assert_eq!(fired, vec!["due_110", "due_120_first", "due_120_second"]);
    assert_eq!(el.next_due_ms(), None);
    assert_eq!(el.active_timer_count(), 0);
}

#[test]
fn nested_timeout_clamps_to_4ms_after_level_5() {
    let el = EventLoop::<u32>::new();
    let mut recorded_due_times = Vec::new();

    // Level 1 scheduled from top-level (nesting = 1 -> 0ms delay).
    el.set_timeout(1000, 0, 1);
    recorded_due_times.push((1u32, el.next_due_ms()));

    let mut now = 1000u64;
    for expected_level in 1..=8u32 {
        let due = el.next_due_ms().expect("expected scheduled timer");
        now = now.max(due);
        let mut ran = None;
        el.step_turn(
            now,
            |level| {
                assert_eq!(el.current_timer_nesting_level(), level);
                ran = Some(level);
                if level < 8 {
                    let next = level + 1;
                    // Request 0ms (or 1ms on level 7) to test clamping.
                    let requested_delay = if next == 7 { 1 } else { 0 };
                    el.set_timeout(now, requested_delay, next);
                    recorded_due_times.push((next, el.next_due_ms()));
                }
            },
            |_| {},
        );
        assert_eq!(ran, Some(expected_level));
        // Nesting resets back to 0 outside timer callbacks.
        assert_eq!(el.current_timer_nesting_level(), 0);
    }

    // Levels 1..=5: 0ms delay (all due at 1000ms).
    // Level 6 (nesting 6 > 5): clamped 0 -> 4ms (due at 1004ms).
    // Level 7 (nesting 7 > 5): clamped 1 -> 4ms (due at 1008ms).
    // Level 8 (nesting 8 > 5): clamped 0 -> 4ms (due at 1012ms).
    assert_eq!(
        recorded_due_times,
        vec![
            (1, Some(1000)),
            (2, Some(1000)),
            (3, Some(1000)),
            (4, Some(1000)),
            (5, Some(1000)),
            (6, Some(1004)),
            (7, Some(1008)),
            (8, Some(1012)),
        ]
    );
}

#[test]
fn set_interval_repeats_clamps_and_self_cancels_cleanly() {
    let el = EventLoop::<&'static str>::new();
    let interval_id = el.set_interval(0, 10, "tick");
    assert_eq!(el.next_due_ms(), Some(10));

    let mut ticks = 0usize;
    let mut now = 10u64;
    for _ in 0..5 {
        let rep = el.step_turn(
            now,
            |msg| {
                assert_eq!(msg, "tick");
                ticks += 1;
                if ticks == 3 {
                    assert!(el.clear_timer(interval_id));
                    // Double clear is a safe no-op returning false.
                    assert!(!el.clear_timer(interval_id));
                }
            },
            |_| {},
        );
        if ticks < 3 {
            assert!(rep.ran_task);
            now = el.next_due_ms().expect("interval should reschedule");
        }
    }
    assert_eq!(ticks, 3);
    assert_eq!(el.next_due_ms(), None);
    assert_eq!(el.active_timer_count(), 0);

    // Verify 0ms interval also clamps to 4ms once nesting > 5.
    let zero_id = el.set_interval(500, 0, "fast");
    let mut due_history = Vec::new();
    for _ in 0..7 {
        let due = el.next_due_ms().expect("active interval");
        due_history.push(due);
        el.step_turn(due, |_| {}, |_| {});
    }
    assert!(el.clear_timer(zero_id));
    assert_eq!(due_history, vec![500, 500, 500, 500, 500, 504, 508]);
}

#[test]
fn raf_snapshot_defers_new_raf_cancels_pending_and_drains_microtasks() {
    let el = EventLoop::<&'static str>::new();
    let r2_holder: Rc<RefCell<Option<RafId>>> = Rc::new(RefCell::new(None));

    let _r1 = el.request_animation_frame("raf1");
    let r2 = el.request_animation_frame("raf2_cancelled");
    let _r3 = el.request_animation_frame("raf3");
    *r2_holder.borrow_mut() = Some(r2);

    let mut log = Vec::new();
    let rep1 = el.run_animation_frames_with(
        16,
        &mut log,
        |log, ts, name| {
            log.push((ts, name));
            if name == "raf1" {
                // Cancel r2 before it runs in this frame.
                if let Some(id) = *r2_holder.borrow() {
                    assert!(el.cancel_animation_frame(id));
                }
                // Queue a new rAF: must be deferred to the NEXT frame.
                el.request_animation_frame("raf_next_frame");
                // Queue a microtask: must drain BEFORE raf3 runs!
                el.queue_microtask("micro_after_raf1");
            }
        },
        |log, micro| {
            log.push((16, micro));
        },
    );

    assert_eq!(rep1.executed, 2);
    assert_eq!(rep1.microtasks_executed, 1);
    assert!(!rep1.microtask_cap_hit);
    assert_eq!(
        log,
        vec![
            (16, "raf1"),
            (16, "micro_after_raf1"),
            (16, "raf3"),
        ]
    );
    assert_eq!(el.pending_raf_count(), 1);

    // Second frame runs the deferred rAF callback.
    let rep2 = el.run_animation_frames(32, |ts, name| log.push((ts, name)), |_| {});
    assert_eq!(rep2.executed, 1);
    assert_eq!(
        log,
        vec![
            (16, "raf1"),
            (16, "micro_after_raf1"),
            (16, "raf3"),
            (32, "raf_next_frame"),
        ]
    );
    assert_eq!(el.pending_raf_count(), 0);
}

#[test]
fn event_loop_supports_non_clone_payloads() {
    struct NonCloneTask(u32);

    let el = EventLoop::<NonCloneTask>::new();
    el.post_task(TaskSource::Generic, NonCloneTask(1));
    el.set_timeout(0, 5, NonCloneTask(2));
    el.request_animation_frame(NonCloneTask(3));

    let mut seen = Vec::new();
    el.step_turn(0, |t| seen.push(t.0), |_| {});
    el.step_turn(5, |t| seen.push(t.0), |_| {});
    el.run_animation_frames(16, |_, t| seen.push(t.0), |_| {});
    assert_eq!(seen, vec![1, 2, 3]);
}

#[test]
fn standalone_microtasks_interval_cancel_from_microtask_and_heap_compaction() {
    let el = EventLoop::<&'static str>::new();

    // 1. Standalone microtasks drain on step_turn even with no macrotasks.
    el.queue_microtask("solo_micro");
    let mut ran = Vec::new();
    let rep = el.step_turn_with(
        0,
        &mut ran,
        |_, _| panic!("no macrotask should run"),
        |ran, m| ran.push(m),
    );
    assert!(!rep.ran_task);
    assert_eq!(rep.task_source, None);
    assert_eq!(rep.microtasks.executed, 1);
    assert_eq!(ran, vec!["solo_micro"]);

    // 2. Cancelling an interval from a microtask queued during its callback prevents next tick.
    let iv = el.set_interval(0, 10, "iv_tick");
    let mut count = 0usize;
    el.step_turn_with(
        10,
        &mut count,
        |count, _| {
            *count += 1;
            el.queue_microtask("cancel_iv");
        },
        |_, _| {
            assert!(el.clear_timer(iv));
        },
    );
    assert_eq!(count, 1);
    assert_eq!(el.active_timer_count(), 0);
    assert_eq!(el.next_due_ms(), None);

    // 3. Mass timer cancellation compacts the heap and keeps next_due_ms exact.
    let mut ids = Vec::new();
    for i in 0..500u64 {
        ids.push(el.set_timeout(100, i + 1, "bulk"));
    }
    let survivor = el.set_timeout(100, 999, "survivor");
    for id in ids {
        assert!(el.clear_timer(id));
    }
    assert_eq!(el.active_timer_count(), 1);
    assert_eq!(el.next_due_ms(), Some(1099));
    let mut out = Vec::new();
    el.step_turn(1099, |t| out.push(t), |_| {});
    assert_eq!(out, vec!["survivor"]);
    assert!(!el.clear_timer(survivor));

    // 4. Timestamp overflow saturates cleanly without panicking.
    let sat = el.set_timeout(u64::MAX - 5, 100, "sat");
    assert_eq!(el.next_due_ms(), Some(u64::MAX));
    assert!(el.clear_timer(sat));
}
