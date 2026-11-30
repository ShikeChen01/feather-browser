use std::cell::RefCell;
use std::rc::Rc;

use feather_webcore::{AbortController, AbortListenerId, AbortReason, AbortSignal};

#[test]
fn abort_controller_lifecycle_idempotence_and_listener_removal() {
    let ctrl = AbortController::new();
    let sig = ctrl.signal();

    assert!(!ctrl.aborted());
    assert!(!sig.aborted());
    assert_eq!(sig.reason(), None);
    assert_eq!(sig.throw_if_aborted(), Ok(()));

    let log = Rc::new(RefCell::new(Vec::new()));
    let l3_holder: Rc<RefCell<Option<AbortListenerId>>> = Rc::new(RefCell::new(None));

    let log1 = Rc::clone(&log);
    let sig_for_l1 = sig.clone();
    let l3_for_l1 = Rc::clone(&l3_holder);
    sig.add_listener(move |reason| {
        assert!(sig_for_l1.aborted());
        assert_eq!(sig_for_l1.reason().as_ref(), Some(reason));
        log1.borrow_mut().push(("l1", reason.clone()));
        // Remove l3 mid-abort so l3 must not run!
        if let Some(id) = *l3_for_l1.borrow() {
            assert!(sig_for_l1.remove_listener(id));
        }
    });

    let log2 = Rc::clone(&log);
    let l2 = sig
        .add_listener(move |reason| {
            log2.borrow_mut().push(("l2_removed_before_abort", reason.clone()));
        })
        .expect("listener registered");
    assert!(sig.remove_listener(l2));

    let log3 = Rc::clone(&log);
    let l3 = sig
        .add_listener(move |reason| {
            log3.borrow_mut().push(("l3_removed_mid_abort", reason.clone()));
        })
        .expect("listener registered");
    *l3_holder.borrow_mut() = Some(l3);

    let log4 = Rc::clone(&log);
    sig.add_listener(move |reason| {
        log4.borrow_mut().push(("l4", reason.clone()));
    });

    assert_eq!(sig.listener_count(), 3);

    // First abort transitions signal and runs remaining listeners once.
    assert!(ctrl.abort_with_reason(AbortReason::custom("user cancelled")));
    assert!(ctrl.aborted());
    assert!(sig.aborted());
    assert_eq!(sig.reason(), Some(AbortReason::custom("user cancelled")));
    assert_eq!(
        sig.throw_if_aborted(),
        Err(AbortReason::custom("user cancelled"))
    );
    assert_eq!(sig.listener_count(), 0);
    assert_eq!(
        *log.borrow(),
        vec![
            ("l1", AbortReason::custom("user cancelled")),
            ("l4", AbortReason::custom("user cancelled")),
        ]
    );

    // Subsequent aborts are idempotent no-ops and never overwrite reason.
    assert!(!ctrl.abort());
    assert!(!ctrl.abort_with_reason(AbortReason::TimeoutError));
    assert_eq!(sig.reason(), Some(AbortReason::custom("user cancelled")));
    assert_eq!(log.borrow().len(), 2);

    // Adding a listener to an already-aborted signal returns None.
    assert!(sig.add_listener(|_| panic!("must not fire")).is_none());
}

#[test]
fn reentrant_abort_inside_listener_is_safe_noop() {
    let ctrl = Rc::new(AbortController::new());
    let sig = ctrl.signal();
    let count = Rc::new(RefCell::new(0usize));

    let ctrl_clone = Rc::clone(&ctrl);
    let count_clone = Rc::clone(&count);
    sig.add_listener(move |_| {
        *count_clone.borrow_mut() += 1;
        assert!(!ctrl_clone.abort());
    });

    assert!(ctrl.abort());
    assert_eq!(*count.borrow(), 1);
}

#[test]
fn abort_signal_any_propagation_first_reason_and_idempotence() {
    // Empty `any` produces a non-aborted signal.
    let empty = AbortSignal::any(&[]);
    assert!(!empty.aborted());
    assert_eq!(empty.reason(), None);

    // Already-aborted inputs immediately return aborted with FIRST aborted reason.
    let c_live = AbortController::new();
    let pre1 = AbortSignal::abort(Some(AbortReason::TimeoutError));
    let pre2 = AbortSignal::abort(Some(AbortReason::custom("second")));
    let immediate = AbortSignal::any(&[&c_live.signal(), &pre1, &pre2]);
    assert!(immediate.aborted());
    assert_eq!(immediate.reason(), Some(AbortReason::TimeoutError));

    // Composite of two live controllers (with a duplicate to test deduplication).
    let c1 = AbortController::new();
    let c2 = AbortController::new();
    let s1 = c1.signal();
    let s2 = c2.signal();
    let composite = AbortSignal::any(&[&s1, &s1, &s2]);

    let fired = Rc::new(RefCell::new(Vec::new()));
    let f_clone = Rc::clone(&fired);
    composite.add_listener(move |r| f_clone.borrow_mut().push(r.clone()));

    let aborted_list = c2.abort_collecting_signals(Some(AbortReason::custom("c2 fired")));
    assert_eq!(aborted_list, vec![s2.clone(), composite.clone()]);
    assert!(composite.aborted());
    assert_eq!(composite.reason(), Some(AbortReason::custom("c2 fired")));
    assert_eq!(*fired.borrow(), vec![AbortReason::custom("c2 fired")]);

    // Aborting c1 later must NOT overwrite composite's reason or re-fire its listener.
    let aborted_c1 = c1.abort_collecting_signals(Some(AbortReason::custom("c1 later")));
    assert_eq!(aborted_c1, vec![s1]);
    assert_eq!(composite.reason(), Some(AbortReason::custom("c2 fired")));
    assert_eq!(fired.borrow().len(), 1);
}

#[test]
fn abort_signal_any_deep_nesting_is_flattened_and_survives_intermediate_drops() {
    let root_ctrl = AbortController::new();
    let mut current = root_ctrl.signal();

    // Chain 2,000 nested AbortSignal::any layers, dropping every intermediate signal!
    for _ in 0..2_000 {
        current = AbortSignal::any(&[&current]);
    }

    let fired = Rc::new(RefCell::new(false));
    let f_clone = Rc::clone(&fired);
    current.add_listener(move |reason| {
        assert_eq!(*reason, AbortReason::TimeoutError);
        *f_clone.borrow_mut() = true;
    });

    assert!(!current.aborted());
    assert!(root_ctrl.abort_with_reason(AbortReason::TimeoutError));
    assert!(current.aborted());
    assert_eq!(current.reason(), Some(AbortReason::TimeoutError));
    assert!(*fired.borrow());
}

#[test]
fn cascading_cross_controller_abort_and_temporary_composite_pruning() {
    let c1 = AbortController::new();
    let c2 = Rc::new(AbortController::new());
    let s1 = c1.signal();
    let s2 = c2.signal();
    let composite = AbortSignal::any(&[&s1, &s2]);

    // Create and drop 5,000 temporary composite signals on `s1` to exercise pruning.
    for _ in 0..5_000 {
        let _temp = AbortSignal::any(&[&s1]);
    }

    let log = Rc::new(RefCell::new(Vec::new()));
    let c2_for_s1 = Rc::clone(&c2);
    let log_s1 = Rc::clone(&log);
    s1.add_listener(move |r| {
        log_s1.borrow_mut().push(("s1", r.clone()));
        // Trigger c2 while c1 is aborting: composite must already hold c1's reason
        // and fire its listener only ONCE!
        assert!(c2_for_s1.abort_with_reason(AbortReason::custom("from_c2")));
    });

    let log_comp = Rc::clone(&log);
    composite.add_listener(move |r| {
        log_comp.borrow_mut().push(("composite", r.clone()));
    });

    assert!(c1.abort_with_reason(AbortReason::custom("from_c1")));
    assert_eq!(composite.reason(), Some(AbortReason::custom("from_c1")));
    assert_eq!(
        *log.borrow(),
        vec![
            ("s1", AbortReason::custom("from_c1")),
            ("composite", AbortReason::custom("from_c1")),
        ]
    );
}
