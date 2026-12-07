//! Web Storage (HTML §11.2): `localStorage` and `sessionStorage` by
//! origin, shared by every document of that origin in the runtime (the
//! page and its frames) and, when the embedder gives a
//! [`SharedStorage`](crate::SharedStorage), by every page of the session;
//! the `storage` event at the other same-origin windows.

use std::sync::{Arc, Mutex, MutexGuard};

use feather_js::{Cx, JsResult, Value};
use feather_webcore::{StorageChange, StorageError, StorageManager, TaskSource};

use crate::binding::host_opt;
use crate::host::{HostState, Task};

/// A storage event to fire at one window.
pub(crate) struct StorageEvent {
    pub realm: usize,
    pub local: bool,
    pub change: StorageChange,
    pub url: String,
}

fn lock(m: &Mutex<StorageManager>) -> MutexGuard<'_, StorageManager> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn manager(h: &mut HostState, local: bool) -> crate::SharedStorage {
    let slot = if local { &mut h.shared_local } else { &mut h.shared_session };
    Arc::clone(slot.get_or_insert_with(|| Arc::new(Mutex::new(StorageManager::new()))))
}

/// The storage key of a document URL's origin (an opaque origin takes the
/// page's; a `file:` page shares one key).
fn origin_key(h: &HostState, url: &feather_url::Url) -> String {
    let o = url.origin();
    if o != "null" {
        return o;
    }
    let page = h.url.origin();
    if page != "null" {
        return page;
    }
    "file://local".to_string()
}

/// The origin key of the running realm's document.
fn current_origin(h: &HostState) -> String {
    match h.realm.doc {
        Some(d) => origin_key(h, h.document_url(d)),
        None => origin_key(h, &h.url),
    }
}

pub(crate) fn len(h: &mut HostState, local: bool) -> usize {
    let origin = current_origin(h);
    let m = manager(h, local);
    let g = lock(&m);
    g.len(&origin).unwrap_or(0)
}

pub(crate) fn key(h: &mut HostState, local: bool, index: usize) -> Option<String> {
    let origin = current_origin(h);
    let m = manager(h, local);
    let g = lock(&m);
    g.key(&origin, index).ok().flatten().map(str::to_string)
}

pub(crate) fn keys(h: &mut HostState, local: bool) -> Vec<String> {
    let origin = current_origin(h);
    let m = manager(h, local);
    let g = lock(&m);
    match g.area(&origin) {
        Ok(Some(area)) => (0..area.len()).filter_map(|i| area.key(i).map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn get(h: &mut HostState, local: bool, key: &str) -> Option<String> {
    let origin = current_origin(h);
    let m = manager(h, local);
    let g = lock(&m);
    g.get_item(&origin, key).ok().flatten().map(str::to_string)
}

/// Sets an item; `Err` is a quota error.
pub(crate) fn set(h: &mut HostState, local: bool, key: &str, value: &str) -> Result<(), StorageError> {
    let origin = current_origin(h);
    let m = manager(h, local);
    let change = lock(&m).set_item(&origin, key, value)?;
    if let Some(change) = change {
        broadcast(h, local, &origin, change);
    }
    Ok(())
}

pub(crate) fn remove(h: &mut HostState, local: bool, key: &str) {
    let origin = current_origin(h);
    let m = manager(h, local);
    let change = lock(&m).remove_item(&origin, key).ok().flatten();
    if let Some(change) = change {
        broadcast(h, local, &origin, change);
    }
}

pub(crate) fn clear(h: &mut HostState, local: bool) {
    let origin = current_origin(h);
    let m = manager(h, local);
    let cleared = lock(&m).clear_origin(&origin).unwrap_or(false);
    if cleared {
        broadcast(h, local, &origin, StorageChange { key: None, old_value: None, new_value: None });
    }
}

/// Queues a `storage` event for every other window of the runtime whose
/// document has `origin`.
fn broadcast(h: &mut HostState, local: bool, origin: &str, change: StorageChange) {
    let me = h.realm_index;
    let url = match h.realm.doc {
        Some(d) => h.document_url(d).href().to_string(),
        None => h.url.href().to_string(),
    };
    let count = h.realm_ids.len();
    for i in 0..count {
        if i == me {
            continue;
        }
        let Some(data) = h.realm_data(i) else {
            continue;
        };
        if !data.window.is_object() {
            continue;
        }
        let doc_url = match data.doc {
            Some(d) => h.document_url(d).clone(),
            None => h.url.clone(),
        };
        // A frame that was discarded has no document in a browsing context.
        if let Some(f) = data.frame
            && h.frame_list.get(f as usize).is_none_or(|fr| !fr.alive)
        {
            continue;
        }
        if origin_key(h, &doc_url) != origin {
            continue;
        }
        if h.storage_events.len() < 4096 {
            h.storage_events.push_back(StorageEvent { realm: i, local, change: change.clone(), url: url.clone() });
            h.event_loop.post_task(TaskSource::DomManipulation, Task::Storage);
        }
    }
}

/// Fires the next queued `storage` event at its window.
pub(crate) fn fire_next(cx: &mut Cx<'_>) -> JsResult<()> {
    let (event, realm_id) = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let Some(event) = h.storage_events.pop_front() else {
            return Ok(());
        };
        let Some(&id) = h.realm_ids.get(event.realm) else {
            return Ok(());
        };
        (event, id)
    };
    let event_realm = event.realm;
    if let Some(h) = host_opt(cx) {
        h.incumbent_realm.push(event_realm);
    }
    let result = cx.in_realm(realm_id, |cx| -> JsResult<()> {
        let window = cx.global_object();
        let ctor = cx.get_named(window, "StorageEvent")?;
        if !cx.is_constructor(ctor) {
            return Ok(());
        }
        let mark = cx.roots_mark();
        let area = cx.get_named(window, if event.local { "localStorage" } else { "sessionStorage" })?;
        cx.root(area);
        let init = cx.new_object();
        cx.root(Value::object(init));
        let opt = |cx: &mut Cx<'_>, s: &Option<String>| match s {
            Some(s) => cx.string(s),
            None => Value::NULL,
        };
        let fields = [
            ("key", opt(cx, &event.change.key)),
            ("oldValue", opt(cx, &event.change.old_value)),
            ("newValue", opt(cx, &event.change.new_value)),
        ];
        for (name, v) in fields {
            let k = cx.key(name);
            cx.create_data_property_or_throw(init, k, v)?;
        }
        let url = cx.string(&event.url);
        let k = cx.key("url");
        cx.create_data_property_or_throw(init, k, url)?;
        let k = cx.key("storageArea");
        cx.create_data_property_or_throw(init, k, area)?;
        let kind = cx.string("storage");
        let ev = cx.construct(ctor, &[kind, Value::object(init)], ctor)?;
        cx.root(ev);
        let dispatch = cx.get_named(window, "dispatchEvent")?;
        let r = cx.call(dispatch, Value::object(window), &[ev]);
        cx.reset_roots(mark);
        r.map(|_| ())
    });
    if let Some(h) = host_opt(cx) {
        h.incumbent_realm.pop();
    }
    result
}
