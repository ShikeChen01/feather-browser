use std::cell::RefCell;
use std::rc::Rc;

use feather_dom::{Document, Namespace, atom};
use feather_webcore::{
    DispatchError, Event, EventPhase, EventRegistry, EventTargetId, ListenerId, ListenerOptions,
    MAX_DISPATCH_DEPTH, MAX_PROPAGATION_PATH_LEN,
};

fn build_connected_tree() -> (
    Document,
    feather_dom::NodeId,
    feather_dom::NodeId,
    feather_dom::NodeId,
    feather_dom::NodeId,
) {
    let mut doc = Document::new();
    let html = doc.create_element(Namespace::Html, atom::HTML);
    let body = doc.create_element(Namespace::Html, atom::BODY);
    let div = doc.create_element(Namespace::Html, atom::DIV);
    let button = doc.create_element(Namespace::Html, atom::BUTTON);
    doc.append_child(doc.root(), html);
    doc.append_child(html, body);
    doc.append_child(body, div);
    doc.append_child(div, button);
    (doc, html, body, div, button)
}

#[test]
fn capture_at_target_bubble_order_connected_dom() {
    let (doc, html, body, div, button) = build_connected_tree();
    let reg = EventRegistry::new();

    let targets = [
        ("window", EventTargetId::Window),
        ("document", EventTargetId::Document),
        ("html", EventTargetId::Node(html)),
        ("body", EventTargetId::Node(body)),
        ("div", EventTargetId::Node(div)),
        ("button", EventTargetId::Node(button)),
    ];

    for (idx, &(_, t)) in targets.iter().enumerate() {
        let base = (idx as u64 + 1) * 10;
        assert!(reg.add_listener(t, "click", ListenerId(base + 1), ListenerOptions::capture()));
        assert!(reg.add_listener(t, "click", ListenerId(base + 2), ListenerOptions::default()));
    }

    let expected_path = vec![
        EventTargetId::Node(button),
        EventTargetId::Node(div),
        EventTargetId::Node(body),
        EventTargetId::Node(html),
        EventTargetId::Document,
        EventTargetId::Window,
    ];

    let mut log = Vec::new();
    let mut event = Event::with_options("click", true, true, true);
    assert!(event.composed_path().is_empty());

    let result = reg.dispatch(&doc, EventTargetId::Node(button), &mut event, |ev, id| {
        assert!(ev.dispatching);
        assert_eq!(ev.target, Some(EventTargetId::Node(button)));
        assert_eq!(ev.composed_path(), expected_path.as_slice());
        log.push((id.get(), ev.phase, ev.current_target));
    });

    assert_eq!(result, Ok(true));
    // Post-dispatch cleanup per DOM §2.9 step 15.
    assert!(!event.dispatching);
    assert_eq!(event.phase, EventPhase::None);
    assert_eq!(event.current_target, None);
    assert_eq!(event.target, Some(EventTargetId::Node(button)));
    assert!(event.composed_path().is_empty());

    assert_eq!(
        log,
        vec![
            // Capture: Window -> Document -> html -> body -> div
            (11, EventPhase::Capturing, Some(EventTargetId::Window)),
            (21, EventPhase::Capturing, Some(EventTargetId::Document)),
            (31, EventPhase::Capturing, Some(EventTargetId::Node(html))),
            (41, EventPhase::Capturing, Some(EventTargetId::Node(body))),
            (51, EventPhase::Capturing, Some(EventTargetId::Node(div))),
            // AtTarget: button (registration order: capture 61 then bubble 62)
            (61, EventPhase::AtTarget, Some(EventTargetId::Node(button))),
            (62, EventPhase::AtTarget, Some(EventTargetId::Node(button))),
            // Bubble: div -> body -> html -> Document -> Window
            (52, EventPhase::Bubbling, Some(EventTargetId::Node(div))),
            (42, EventPhase::Bubbling, Some(EventTargetId::Node(body))),
            (32, EventPhase::Bubbling, Some(EventTargetId::Node(html))),
            (22, EventPhase::Bubbling, Some(EventTargetId::Document)),
            (12, EventPhase::Bubbling, Some(EventTargetId::Window)),
        ]
    );
}

#[test]
fn at_target_respects_registration_order_for_bubble_before_capture() {
    let (doc, _, _, _, button) = build_connected_tree();
    let reg = EventRegistry::new();
    let target = EventTargetId::Node(button);

    // Register bubble listener BEFORE capture listener on the target itself.
    reg.add_listener(target, "ping", ListenerId(1), ListenerOptions::default());
    reg.add_listener(target, "ping", ListenerId(2), ListenerOptions::capture());

    let mut log = Vec::new();
    let mut ev = Event::with_options("ping", false, false, false);
    assert_eq!(
        reg.dispatch(&doc, target, &mut ev, |e, id| {
            log.push((id.get(), e.phase));
        }),
        Ok(true)
    );
    assert_eq!(
        log,
        vec![(1, EventPhase::AtTarget), (2, EventPhase::AtTarget)]
    );
}

#[test]
fn non_bubbling_event_runs_capture_and_at_target_only() {
    let (doc, _, _, div, button) = build_connected_tree();
    let reg = EventRegistry::new();

    reg.add_listener(EventTargetId::Window, "focus", ListenerId(1), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Window, "focus", ListenerId(2), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(div), "focus", ListenerId(3), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Node(div), "focus", ListenerId(4), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(button), "focus", ListenerId(5), ListenerOptions::default());

    let mut log = Vec::new();
    let mut ev = Event::with_options("focus", false, false, false);
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(button), &mut ev, |_, id| log.push(id.get())),
        Ok(true)
    );
    assert_eq!(log, vec![1, 3, 5]);
}

#[test]
fn detached_subtree_never_reaches_document_or_window() {
    let mut doc = Document::new();
    let detached_div = doc.create_element(Namespace::Html, atom::DIV);
    let detached_span = doc.create_element(Namespace::Html, atom::SPAN);
    doc.append_child(detached_div, detached_span);
    assert!(!doc.is_connected(detached_div));
    assert!(!doc.is_connected(detached_span));

    let reg = EventRegistry::new();
    reg.add_listener(EventTargetId::Window, "custom", ListenerId(1), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Window, "custom", ListenerId(2), ListenerOptions::default());
    reg.add_listener(EventTargetId::Document, "custom", ListenerId(3), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Document, "custom", ListenerId(4), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(detached_div), "custom", ListenerId(5), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Node(detached_div), "custom", ListenerId(6), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(detached_span), "custom", ListenerId(7), ListenerOptions::default());

    let mut log = Vec::new();
    let mut seen_path = Vec::new();
    let mut ev = Event::with_options("custom", true, false, false);
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(detached_span), &mut ev, |e, id| {
            if seen_path.is_empty() {
                seen_path = e.composed_path().to_vec();
            }
            log.push(id.get());
        }),
        Ok(true)
    );
    assert_eq!(
        seen_path,
        vec![
            EventTargetId::Node(detached_span),
            EventTargetId::Node(detached_div)
        ]
    );
    assert_eq!(log, vec![5, 7, 6]);
}

#[test]
fn document_load_event_does_not_propagate_to_window() {
    let (doc, _, _, _, button) = build_connected_tree();
    let reg = EventRegistry::new();

    reg.add_listener(EventTargetId::Window, "load", ListenerId(1), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Window, "load", ListenerId(2), ListenerOptions::default());
    reg.add_listener(EventTargetId::Document, "load", ListenerId(3), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Document, "load", ListenerId(4), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(button), "load", ListenerId(5), ListenerOptions::default());

    let mut log = Vec::new();
    let mut ev = Event::with_options("load", true, false, false);
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(button), &mut ev, |_, id| log.push(id.get())),
        Ok(true)
    );
    assert_eq!(log, vec![3, 5, 4]);

    // Dispatching "load" directly at Window still invokes Window listeners.
    log.clear();
    let mut win_load = Event::new("load");
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Window, &mut win_load, |_, id| log.push(id.get())),
        Ok(true)
    );
    assert_eq!(log, vec![1, 2]);
}

#[test]
fn stop_propagation_and_stop_immediate_propagation() {
    let (doc, _, _, div, button) = build_connected_tree();
    let reg = EventRegistry::new();

    // Two capture listeners on div: first calls stop_propagation -> second STILL runs,
    // but target (button) and bubble never run.
    reg.add_listener(EventTargetId::Node(div), "click", ListenerId(1), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Node(div), "click", ListenerId(2), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Node(button), "click", ListenerId(3), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(div), "click", ListenerId(4), ListenerOptions::default());

    let mut log = Vec::new();
    let mut ev = Event::with_options("click", true, true, false);
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(button), &mut ev, |e, id| {
            log.push(id.get());
            if id.get() == 1 {
                e.stop_propagation();
            }
        }),
        Ok(true)
    );
    assert_eq!(log, vec![1, 2]);

    // stop_immediate_propagation stops the second listener on the same target too.
    log.clear();
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(button), &mut ev, |e, id| {
            log.push(id.get());
            if id.get() == 1 {
                e.stop_immediate_propagation();
            }
        }),
        Ok(true)
    );
    assert_eq!(log, vec![1]);
}

#[test]
fn prevent_default_respects_cancelable_and_passive() {
    let (doc, _, _, _, button) = build_connected_tree();
    let target = EventTargetId::Node(button);
    let reg = EventRegistry::new();

    reg.add_listener(target, "wheel", ListenerId(1), ListenerOptions::passive());
    reg.add_listener(target, "wheel", ListenerId(2), ListenerOptions::default());

    // 1. Non-cancelable event: prevent_default is a no-op everywhere.
    let mut non_cancelable = Event::with_options("wheel", true, false, false);
    let mut saw_passive = Vec::new();
    let res = reg.dispatch(&doc, target, &mut non_cancelable, |e, id| {
        saw_passive.push((id.get(), e.in_passive_listener));
        e.prevent_default();
    });
    assert_eq!(res, Ok(true));
    assert!(!non_cancelable.default_prevented);
    assert_eq!(saw_passive, vec![(1, true), (2, false)]);

    // 2. Cancelable event: passive listener's prevent_default is ignored,
    //    non-passive listener's prevent_default succeeds.
    let mut cancelable = Event::with_options("wheel", true, true, false);
    let mut prevented_after = Vec::new();
    let res = reg.dispatch(&doc, target, &mut cancelable, |e, id| {
        e.prevent_default();
        prevented_after.push((id.get(), e.default_prevented));
    });
    assert_eq!(res, Ok(false));
    assert!(cancelable.default_prevented);
    assert_eq!(prevented_after, vec![(1, false), (2, true)]);
}

#[test]
fn once_listener_is_removed_before_invocation_and_survives_nested_dispatch() {
    let (doc, _, _, _, button) = build_connected_tree();
    let target = EventTargetId::Node(button);
    let reg = EventRegistry::new();

    reg.add_listener(target, "ping", ListenerId(1), ListenerOptions::once());
    reg.add_listener(target, "ping", ListenerId(2), ListenerOptions::default());

    let log = Rc::new(RefCell::new(Vec::new()));
    let mut ev = Event::new("ping");
    let res = reg.dispatch(&doc, target, &mut ev, |_, id| {
        log.borrow_mut().push(id.get());
        if id.get() == 1 {
            // Must ALREADY be removed before the callback executes.
            assert_eq!(reg.target_listener_count(target), 1);
            // Nested dispatch on the same target must NOT re-invoke ListenerId(1).
            let mut nested = Event::new("ping");
            let nested_log = Rc::clone(&log);
            let nested_res = reg.dispatch(&doc, target, &mut nested, |_, nid| {
                nested_log.borrow_mut().push(nid.get() + 100);
            });
            assert_eq!(nested_res, Ok(true));
        }
    });
    assert_eq!(res, Ok(true));
    // Outer invokes 1 -> nested invokes 2 (102) -> outer invokes 2.
    assert_eq!(*log.borrow(), vec![1, 102, 2]);
    assert_eq!(reg.target_listener_count(target), 1);
}

#[test]
fn listener_dedup_and_mid_dispatch_add_remove_semantics() {
    let (doc, _, _, div, button) = build_connected_tree();
    let target = EventTargetId::Node(button);
    let reg = EventRegistry::new();

    // Deduplication by (target, type, id, capture).
    assert!(reg.add_listener(target, "x", ListenerId(1), ListenerOptions::default()));
    assert!(!reg.add_listener(target, "x", ListenerId(1), ListenerOptions::once()));
    assert!(reg.add_listener(target, "x", ListenerId(1), ListenerOptions::capture()));
    assert_eq!(reg.target_listener_count(target), 2);
    assert!(reg.remove_listener(target, "x", ListenerId(1), true));
    assert_eq!(reg.target_listener_count(target), 1);

    // Register 2 and 3 on target.
    assert!(reg.add_listener(target, "x", ListenerId(2), ListenerOptions::default()));
    assert!(reg.add_listener(target, "x", ListenerId(3), ListenerOptions::default()));

    // Mid-dispatch:
    // - Listener 1 removes Listener 2 AND re-adds Listener 2 (ABA: must NOT fire in this dispatch!)
    // - Listener 1 adds Listener 4 on target (must NOT fire in this dispatch!)
    // - Listener 1 adds Listener 5 on ancestor `div` for bubble (WILL fire in Bubble phase!)
    let mut log = Vec::new();
    let mut ev = Event::with_options("x", true, false, false);
    assert_eq!(
        reg.dispatch(&doc, target, &mut ev, |_, id| {
            log.push(id.get());
            if id.get() == 1 {
                assert!(reg.remove_listener(target, "x", ListenerId(2), false));
                assert!(reg.add_listener(target, "x", ListenerId(2), ListenerOptions::default()));
                assert!(reg.add_listener(target, "x", ListenerId(4), ListenerOptions::default()));
                assert!(reg.add_listener(
                    EventTargetId::Node(div),
                    "x",
                    ListenerId(5),
                    ListenerOptions::default()
                ));
            }
        }),
        Ok(true)
    );
    assert_eq!(log, vec![1, 3, 5]);

    // On the next dispatch, re-added 2 and newly added 4 DO fire in registration order.
    log.clear();
    let mut ev2 = Event::with_options("x", true, false, false);
    assert_eq!(
        reg.dispatch(&doc, target, &mut ev2, |_, id| log.push(id.get())),
        Ok(true)
    );
    assert_eq!(log, vec![1, 3, 2, 4, 5]);
}

#[test]
fn reentrant_same_event_rejected_and_max_depth_protected() {
    let (doc, _, _, _, button) = build_connected_tree();
    let target = EventTargetId::Node(button);
    let reg = EventRegistry::new();

    // 1. Re-dispatching the exact same in-flight Event returns AlreadyDispatching.
    reg.add_listener(target, "self", ListenerId(1), ListenerOptions::default());
    let mut ev = Event::new("self");
    let mut inner_err = None;
    let outer = reg.dispatch(&doc, target, &mut ev, |in_flight, _| {
        inner_err = Some(reg.dispatch(&doc, target, in_flight, |_, _| {}));
    });
    assert_eq!(outer, Ok(true));
    assert_eq!(inner_err, Some(Err(DispatchError::AlreadyDispatching)));
    assert_eq!(reg.dispatch_depth(), 0);

    // 2. Recursive dispatch of fresh events hits MAX_DISPATCH_DEPTH cleanly without stack overflow.
    reg.add_listener(target, "recurse", ListenerId(2), ListenerOptions::default());

    fn recurse(
        reg: &EventRegistry,
        doc: &Document,
        target: EventTargetId,
        max_seen: &Rc<RefCell<usize>>,
        hit_err: &Rc<RefCell<Option<DispatchError>>>,
    ) {
        let mut ev = Event::new("recurse");
        let res = reg.dispatch(doc, target, &mut ev, |_, _| {
            let depth = reg.dispatch_depth();
            let mut m = max_seen.borrow_mut();
            if depth > *m {
                *m = depth;
            }
            drop(m);
            recurse(reg, doc, target, max_seen, hit_err);
        });
        if let Err(err) = res {
            *hit_err.borrow_mut() = Some(err);
        }
    }

    let max_seen = Rc::new(RefCell::new(0usize));
    let hit_err = Rc::new(RefCell::new(None));
    recurse(&reg, &doc, target, &max_seen, &hit_err);

    assert_eq!(*max_seen.borrow(), MAX_DISPATCH_DEPTH);
    assert_eq!(*hit_err.borrow(), Some(DispatchError::MaxDepthExceeded));
    assert_eq!(reg.dispatch_depth(), 0);
}

#[test]
fn remove_target_cleans_up_listeners_and_custom_targets_work() {
    let (doc, _, _, div, button) = build_connected_tree();
    let reg = EventRegistry::new();

    let custom = EventTargetId::Custom(42);
    reg.add_listener(custom, "abort", ListenerId(99), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(div), "click", ListenerId(1), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(button), "click", ListenerId(2), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(button), "keydown", ListenerId(3), ListenerOptions::capture());

    assert_eq!(reg.listener_count(), 4);
    assert_eq!(reg.remove_target(EventTargetId::Node(button)), 2);
    assert_eq!(reg.target_listener_count(EventTargetId::Node(button)), 0);
    assert_eq!(reg.listener_count(), 2);

    // Custom target dispatches cleanly on its own.
    let mut fired = Vec::new();
    let mut ev = Event::new("abort");
    assert_eq!(
        reg.dispatch(&doc, custom, &mut ev, |_, id| fired.push(id.get())),
        Ok(true)
    );
    assert_eq!(fired, vec![99]);

    reg.shrink_to_fit();
    reg.clear();
    assert_eq!(reg.listener_count(), 0);
}

#[test]
fn pre_stopped_event_skips_all_listeners_and_resets_flags() {
    let (doc, _, _, _, button) = build_connected_tree();
    let target = EventTargetId::Node(button);
    let reg = EventRegistry::new();
    reg.add_listener(target, "tap", ListenerId(1), ListenerOptions::default());

    let mut ev = Event::with_options("tap", true, false, false);
    ev.stop_propagation();

    let mut count = 0usize;
    assert_eq!(
        reg.dispatch(&doc, target, &mut ev, |_, _| count += 1),
        Ok(true)
    );
    assert_eq!(count, 0);
    assert!(!ev.propagation_stopped);
    assert!(!ev.immediate_propagation_stopped);

    // Re-dispatching after cleanup invokes the listener normally.
    assert_eq!(
        reg.dispatch(&doc, target, &mut ev, |_, _| count += 1),
        Ok(true)
    );
    assert_eq!(count, 1);
}

#[test]
fn fragment_and_template_contents_never_reach_document_or_window() {
    let mut doc = Document::new();
    let html = doc.create_element(Namespace::Html, atom::HTML);
    let tpl = doc.create_element(Namespace::Html, atom::TEMPLATE);
    doc.append_child(doc.root(), html);
    doc.append_child(html, tpl);

    let frag = doc.create_fragment();
    let inner_p = doc.create_element(Namespace::Html, atom::P);
    doc.append_child(frag, inner_p);
    doc.set_template_contents(tpl, frag);

    let reg = EventRegistry::new();
    reg.add_listener(EventTargetId::Window, "e", ListenerId(1), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Document, "e", ListenerId(2), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(tpl), "e", ListenerId(3), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(frag), "e", ListenerId(4), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(inner_p), "e", ListenerId(5), ListenerOptions::default());

    let mut fired = Vec::new();
    let mut ev = Event::with_options("e", true, false, false);
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(inner_p), &mut ev, |_, id| {
            fired.push(id.get());
        }),
        Ok(true)
    );
    assert_eq!(fired, vec![5, 4]);
}

#[test]
fn capture_listener_can_add_bubble_listener_on_same_ancestor_and_remove_target_mid_dispatch() {
    let (doc, _, _, div, button) = build_connected_tree();
    let reg = EventRegistry::new();

    reg.add_listener(EventTargetId::Node(div), "go", ListenerId(1), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Node(button), "go", ListenerId(2), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(button), "go", ListenerId(3), ListenerOptions::default());

    let mut log = Vec::new();
    let mut ev = Event::with_options("go", true, false, false);
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(button), &mut ev, |_, id| {
            log.push(id.get());
            if id.get() == 1 {
                // Adding a bubble listener on `div` during `div`'s capture phase fires in Bubble.
                reg.add_listener(
                    EventTargetId::Node(div),
                    "go",
                    ListenerId(4),
                    ListenerOptions::default(),
                );
            } else if id.get() == 2 {
                // Removing `button` as a target skips ListenerId(3) immediately.
                reg.remove_target(EventTargetId::Node(button));
            }
        }),
        Ok(true)
    );
    assert_eq!(log, vec![1, 2, 4]);
}

/// A chain `doc > div > div > ... > div` with `depth` divs; returns the
/// deepest one.
fn deep_chain(doc: &mut Document, depth: usize) -> feather_dom::NodeId {
    let mut cur = doc.root();
    for _ in 0..depth {
        let d = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(cur, d);
        cur = d;
    }
    cur
}

#[test]
fn propagation_path_bound_is_exact_and_never_truncates() {
    let mut doc = Document::new();
    let leaf = deep_chain(&mut doc, 8);
    let registry = EventRegistry::new();
    assert_eq!(registry.max_path_len(), MAX_PROPAGATION_PATH_LEN);
    let hits = Rc::new(RefCell::new(0usize));
    registry.add_listener(EventTargetId::Window, "x", ListenerId::new(1), ListenerOptions::capture());
    registry.add_listener(EventTargetId::Node(leaf), "x", ListenerId::new(2), ListenerOptions::default());
    // Path: 8 divs + Document + Window = 10 entries.
    registry.set_max_path_len(10);
    let mut ev = Event::with_options("x", true, false, false);
    let h = Rc::clone(&hits);
    let ok = registry.dispatch(&doc, EventTargetId::Node(leaf), &mut ev, |e, _| {
        assert_eq!(e.composed_path().len(), 10);
        *h.borrow_mut() += 1;
    });
    assert_eq!(ok, Ok(true));
    assert_eq!(*hits.borrow(), 2);
    // One entry short: nothing runs, the event is left untouched.
    registry.set_max_path_len(9);
    let mut ev = Event::with_options("x", true, false, false);
    let h = Rc::clone(&hits);
    let err = registry.dispatch(&doc, EventTargetId::Node(leaf), &mut ev, |_, _| *h.borrow_mut() += 1);
    assert_eq!(err, Err(DispatchError::PathTooLong));
    assert_eq!(*hits.borrow(), 2, "no listener saw a truncated path");
    assert!(!ev.dispatching && ev.target.is_none());
    assert_eq!(registry.dispatch_depth(), 0);
    // `load` does not reach Window, so its path is one shorter.
    let mut load = Event::new("load");
    assert_eq!(registry.dispatch(&doc, EventTargetId::Node(leaf), &mut load, |_, _| {}), Ok(true));
}

#[test]
fn default_propagation_path_bound_on_a_deep_tree() {
    let mut doc = Document::new();
    // MAX - 2 divs + Document + Window = exactly MAX entries.
    let at_bound = deep_chain(&mut doc, MAX_PROPAGATION_PATH_LEN - 2);
    let registry = EventRegistry::new();
    let mut ev = Event::with_options("x", true, false, false);
    assert_eq!(registry.dispatch(&doc, EventTargetId::Node(at_bound), &mut ev, |_, _| {}), Ok(true));
    let below = doc.create_element(Namespace::Html, atom::DIV);
    doc.append_child(at_bound, below);
    let mut ev = Event::with_options("x", true, false, false);
    assert_eq!(
        registry.dispatch(&doc, EventTargetId::Node(below), &mut ev, |_, _| {}),
        Err(DispatchError::PathTooLong)
    );
    // A detached subtree has no Document/Window entries.
    doc.detach(below);
    let mut ev = Event::with_options("x", true, false, false);
    assert_eq!(registry.dispatch(&doc, EventTargetId::Node(below), &mut ev, |_, _| {}), Ok(true));
}

#[test]
fn shadow_event_composed_false_stops_at_shadow_root_and_clears_target() {
    use feather_dom::ShadowRootInit;
    use feather_webcore::{build_event_path, composed_path};

    let mut doc = Document::new();
    let body = doc.create_element(Namespace::Html, atom::BODY);
    let host = doc.create_element(Namespace::Html, atom::DIV);
    doc.append_child(doc.root(), body);
    doc.append_child(body, host);

    let sr = doc.attach_shadow(host, ShadowRootInit::open()).unwrap();
    let inner = doc.create_element(Namespace::Html, atom::BUTTON);
    doc.append_child(sr, inner);

    // build_event_path with composed = false stops at shadow root.
    let path = build_event_path(&doc, inner, false, None);
    let targets: Vec<_> = path.iter().map(|e| e.invocation_target).collect();
    assert_eq!(targets, vec![inner, sr]);
    assert!(path.iter().all(|e| e.shadow_adjusted_target == inner));
    assert_eq!(composed_path(&doc, inner, &path), vec![inner, sr]);

    // Dispatch with composed = false never reaches host, body, Document, or Window.
    let reg = EventRegistry::new();
    reg.add_listener(EventTargetId::Window, "ping", ListenerId(1), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Document, "ping", ListenerId(2), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(host), "ping", ListenerId(3), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Node(host), "ping", ListenerId(4), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(sr), "ping", ListenerId(5), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Node(sr), "ping", ListenerId(6), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(inner), "ping", ListenerId(7), ListenerOptions::default());

    let mut log = Vec::new();
    let mut ev = Event::new("ping").with_bubbles(true).with_composed(false);
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(inner), &mut ev, |e, id| {
            log.push((id.get(), e.phase, e.target, e.current_target));
        }),
        Ok(true)
    );
    assert_eq!(
        log,
        vec![
            (5, EventPhase::Capturing, Some(EventTargetId::Node(inner)), Some(EventTargetId::Node(sr))),
            (7, EventPhase::AtTarget, Some(EventTargetId::Node(inner)), Some(EventTargetId::Node(inner))),
            (6, EventPhase::Bubbling, Some(EventTargetId::Node(inner)), Some(EventTargetId::Node(sr))),
        ]
    );
    // WHATWG DOM §2.9 step 5.15 clearTargets: target was in shadow tree -> cleared to None.
    assert_eq!(ev.target, None);
}

#[test]
fn shadow_event_composed_true_retargets_and_hides_closed_shadow_in_composed_path() {
    use feather_dom::ShadowRootInit;
    use feather_webcore::{build_event_path, composed_path};

    let mut doc = Document::new();
    let body = doc.create_element(Namespace::Html, atom::BODY);
    let host = doc.create_element(Namespace::Html, atom::DIV);
    doc.append_child(doc.root(), body);
    doc.append_child(body, host);

    // Closed shadow root containing an inner host with an OPEN shadow root.
    let closed_sr = doc.attach_shadow(host, ShadowRootInit::closed()).unwrap();
    let inner_host = doc.create_element(Namespace::Html, atom::DIV);
    doc.append_child(closed_sr, inner_host);
    let open_sr = doc.attach_shadow(inner_host, ShadowRootInit::open()).unwrap();
    let btn = doc.create_element(Namespace::Html, atom::BUTTON);
    doc.append_child(open_sr, btn);

    // Node-level build_event_path + composed_path checks:
    let path = build_event_path(&doc, btn, true, None);
    let expected_inv: Vec<_> = path.iter().map(|e| e.invocation_target).collect();
    assert_eq!(
        expected_inv,
        vec![btn, open_sr, inner_host, closed_sr, host, body, doc.root()]
    );
    let expected_sat: Vec<_> = path.iter().map(|e| e.shadow_adjusted_target).collect();
    assert_eq!(
        expected_sat,
        vec![btn, btn, inner_host, inner_host, host, host, host]
    );

    // Inside closed_sr (and inside open_sr nested within closed_sr): full path visible!
    assert_eq!(composed_path(&doc, btn, &path), expected_inv);
    assert_eq!(composed_path(&doc, inner_host, &path), expected_inv);
    assert_eq!(composed_path(&doc, closed_sr, &path), expected_inv);
    // Outside closed_sr (host, body, doc.root()): BOTH closed_sr AND open_sr inside it are HIDDEN!
    assert_eq!(composed_path(&doc, host, &path), vec![host, body, doc.root()]);
    assert_eq!(composed_path(&doc, body, &path), vec![host, body, doc.root()]);

    // Full EventRegistry::dispatch verifies event.target, event.phase, and event.composed_path()!
    let reg = EventRegistry::new();
    reg.add_listener(EventTargetId::Window, "click", ListenerId(1), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(host), "click", ListenerId(2), ListenerOptions::capture());
    reg.add_listener(EventTargetId::Node(host), "click", ListenerId(3), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(closed_sr), "click", ListenerId(4), ListenerOptions::default());
    reg.add_listener(EventTargetId::Node(btn), "click", ListenerId(5), ListenerOptions::default());

    let mut observed = Vec::new();
    let mut ev = Event::new("click").with_bubbles(true).with_composed(true);
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(btn), &mut ev, |e, id| {
            observed.push((id.get(), e.phase, e.target, e.composed_path().to_vec()));
        }),
        Ok(true)
    );

    let outer_cp = vec![
        EventTargetId::Node(host),
        EventTargetId::Node(body),
        EventTargetId::Document,
        EventTargetId::Window,
    ];
    let inner_cp = vec![
        EventTargetId::Node(btn),
        EventTargetId::Node(open_sr),
        EventTargetId::Node(inner_host),
        EventTargetId::Node(closed_sr),
        EventTargetId::Node(host),
        EventTargetId::Node(body),
        EventTargetId::Document,
        EventTargetId::Window,
    ];

    assert_eq!(
        observed,
        vec![
            // Capture on host: phase is AtTarget because event.target retargeted to host!
            (2, EventPhase::AtTarget, Some(EventTargetId::Node(host)), outer_cp.clone()),
            // AtTarget on btn: sees full path including closed_sr & open_sr.
            (5, EventPhase::AtTarget, Some(EventTargetId::Node(btn)), inner_cp.clone()),
            // Bubble on closed_sr: target retargeted to inner_host, sees full path.
            (4, EventPhase::Bubbling, Some(EventTargetId::Node(inner_host)), inner_cp),
            // Bubble on host: phase is AtTarget, target is host, closed shadow hidden!
            (3, EventPhase::AtTarget, Some(EventTargetId::Node(host)), outer_cp.clone()),
            // Bubble on Window: target is host, closed shadow hidden!
            (1, EventPhase::Bubbling, Some(EventTargetId::Node(host)), outer_cp),
        ]
    );
    // Post-dispatch target is the retargeted light-tree host, never the closed shadow node!
    assert_eq!(ev.target, Some(EventTargetId::Node(host)));
}

#[test]
fn shadow_event_slotted_light_node_and_fallback_in_closed_shadow() {
    use feather_dom::ShadowRootInit;
    use feather_webcore::{build_event_path, composed_path};

    let mut doc = Document::new();
    let host = doc.create_element(Namespace::Html, atom::DIV);
    let light_btn = doc.create_element(Namespace::Html, atom::BUTTON);
    doc.append_child(doc.root(), host);
    doc.append_child(host, light_btn);

    let sr = doc.attach_shadow(host, ShadowRootInit::closed()).unwrap();
    let wrap = doc.create_element(Namespace::Html, atom::DIV);
    let slot = doc.create_element(Namespace::Html, atom::SLOT);
    let fallback_slot = doc.create_element(Namespace::Html, atom::SLOT);
    doc.set_attribute(fallback_slot, atom::NAME, "unused");
    let fb_span = doc.create_element(Namespace::Html, atom::SPAN);
    doc.append_child(fallback_slot, fb_span);
    doc.append_child(wrap, slot);
    doc.append_child(sr, wrap);
    doc.append_child(sr, fallback_slot);

    // 1. Non-composed event on slotted light_btn STILL bubbles through <slot>, wrap, SR, host, root!
    let path = build_event_path(&doc, light_btn, false, None);
    let inv: Vec<_> = path.iter().map(|e| e.invocation_target).collect();
    assert_eq!(inv, vec![light_btn, slot, wrap, sr, host, doc.root()]);
    // Target is light_btn everywhere (never retargeted because it's in the light tree).
    assert!(path.iter().all(|e| e.shadow_adjusted_target == light_btn));
    assert!(path[1].slot_in_closed_tree);
    assert!(path[3].root_of_closed_tree);

    // From light tree (light_btn, host, root): closed shadow (<slot>, wrap, sr) is HIDDEN!
    assert_eq!(composed_path(&doc, light_btn, &path), vec![light_btn, host, doc.root()]);
    assert_eq!(composed_path(&doc, host, &path), vec![light_btn, host, doc.root()]);
    // From inside closed shadow (slot, wrap, sr): full path visible!
    assert_eq!(composed_path(&doc, slot, &path), inv);
    assert_eq!(composed_path(&doc, wrap, &path), inv);
    assert_eq!(composed_path(&doc, sr, &path), inv);

    // 2. Fallback child inside <slot> in closed shadow does NOT set slot_in_closed_tree
    //    and MUST NOT leak out of closed shadow to host!
    let fb_path = build_event_path(&doc, fb_span, true, None);
    let fb_inv: Vec<_> = fb_path.iter().map(|e| e.invocation_target).collect();
    assert_eq!(fb_inv, vec![fb_span, fallback_slot, sr, host, doc.root()]);
    assert!(!fb_path[1].slot_in_closed_tree);
    assert_eq!(composed_path(&doc, host, &fb_path), vec![host, doc.root()]);
    assert_eq!(composed_path(&doc, fb_span, &fb_path), fb_inv);
}

#[test]
fn shadow_event_related_target_retargeting_and_non_bubbling_focus() {
    use feather_dom::ShadowRootInit;
    use feather_webcore::{EventInit, EventPayload, FocusEventData, build_event_path};

    let mut doc = Document::new();
    let host = doc.create_element(Namespace::Html, atom::DIV);
    let outside = doc.create_element(Namespace::Html, atom::SPAN);
    doc.append_child(doc.root(), host);
    doc.append_child(doc.root(), outside);

    let sr = doc.attach_shadow(host, ShadowRootInit::open()).unwrap();
    let a = doc.create_element(Namespace::Html, atom::INPUT);
    let b = doc.create_element(Namespace::Html, atom::INPUT);
    doc.append_child(sr, a);
    doc.append_child(sr, b);

    // 1. Focus moves between sibling nodes `a` and `b` inside the same shadow root:
    //    propagation stops at `sr` and does NOT reach `host` because both retarget to `host`!
    let internal_path = build_event_path(&doc, a, true, Some(b));
    let inv: Vec<_> = internal_path.iter().map(|e| e.invocation_target).collect();
    assert_eq!(inv, vec![a, sr]);
    assert_eq!(internal_path[0].related_target, Some(b));

    // 2. Focus moves from shadow child `a` to its host `host` (target=host, related=a):
    //    retarget(a, host) == host == target while originally a != host -> empty path / no dispatch!
    assert!(build_event_path(&doc, host, true, Some(a)).is_empty());

    let reg = EventRegistry::new();
    reg.add_listener(EventTargetId::Node(host), "focus", ListenerId(1), ListenerOptions::default());
    let mut suppressed = Event::with_payload(
        "focus",
        EventInit::new(false, false, true),
        EventPayload::Focus(FocusEventData {
            related_target: Some(EventTargetId::Node(a)),
            ..Default::default()
        }),
    );
    let mut fired = Vec::new();
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(host), &mut suppressed, |_, id| {
            fired.push(id.get());
        }),
        Ok(true)
    );
    assert!(fired.is_empty());

    // 3. Non-bubbling composed `focus` event on `a` with relatedTarget = `outside`:
    //    host's non-capture listener STILL fires with phase == AtTarget, target == host,
    //    relatedTarget == outside!
    reg.add_listener(EventTargetId::Node(a), "focus", ListenerId(2), ListenerOptions::default());
    reg.add_listener(EventTargetId::Document, "focus", ListenerId(3), ListenerOptions::default());
    let mut focus_ev = Event::with_payload(
        "focus",
        EventInit::new(false, false, true),
        EventPayload::Focus(FocusEventData {
            related_target: Some(EventTargetId::Node(outside)),
            ..Default::default()
        }),
    );
    let mut log = Vec::new();
    assert_eq!(
        reg.dispatch(&doc, EventTargetId::Node(a), &mut focus_ev, |e, id| {
            log.push((id.get(), e.phase, e.target, e.payload.related_target()));
        }),
        Ok(true)
    );
    assert_eq!(
        log,
        vec![
            (2, EventPhase::AtTarget, Some(EventTargetId::Node(a)), Some(EventTargetId::Node(outside))),
            (1, EventPhase::AtTarget, Some(EventTargetId::Node(host)), Some(EventTargetId::Node(outside))),
        ]
    );
    assert_eq!(focus_ev.target, Some(EventTargetId::Node(host)));
    assert_eq!(focus_ev.payload.related_target(), Some(EventTargetId::Node(outside)));
}
