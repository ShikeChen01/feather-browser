//! Script elements (HTML 4.12.1): "prepare the script element", the
//! blocking / `defer` / `async` / script-inserted orders, `currentScript`,
//! and `document.write` from parser-inserted scripts.

use feather_dom::{NodeId, NodeKind, atom};
use feather_js::{Cx, JsResult, Thrown};
use feather_webcore::TaskSource;

use crate::binding::host_opt;
use crate::event::{TargetKey, fire, report_exception};
use crate::host::Task;
use crate::util::next_in_tree;
use crate::ConsoleLevel;

/// The most text all `document.write` calls of a page may insert.
pub(crate) const MAX_WRITTEN_BYTES: usize = 4 << 20;
/// The most script elements a page may run (a script that inserts
/// scripts that insert scripts... stops here).
const MAX_SCRIPTS: usize = 100_000;

#[derive(PartialEq, Eq)]
enum Kind {
    Classic,
    Module,
    Other,
}

const JS_TYPES: &[&str] = &[
    "application/ecmascript",
    "application/javascript",
    "application/x-ecmascript",
    "application/x-javascript",
    "text/ecmascript",
    "text/javascript",
    "text/javascript1.0",
    "text/javascript1.1",
    "text/javascript1.2",
    "text/javascript1.3",
    "text/javascript1.4",
    "text/javascript1.5",
    "text/jscript",
    "text/livescript",
    "text/x-ecmascript",
    "text/x-javascript",
];

fn script_kind(doc: &feather_dom::Document, node: NodeId) -> Kind {
    let ty = match doc.attribute(node, atom::TYPE) {
        Some(t) => Some(t.trim_matches(['\t', '\n', '\x0C', '\r', ' ']).to_string()),
        None => match doc.attribute(node, atom::LANGUAGE) {
            Some(l) if !l.is_empty() => Some(format!("text/{l}")),
            _ => None,
        },
    };
    let Some(ty) = ty else {
        return Kind::Classic;
    };
    if ty.is_empty() {
        return Kind::Classic;
    }
    let lower = ty.to_ascii_lowercase();
    if JS_TYPES.contains(&lower.as_str()) {
        Kind::Classic
    } else if lower == "module" {
        Kind::Module
    } else {
        Kind::Other
    }
}

fn is_script(doc: &feather_dom::Document, node: NodeId) -> bool {
    doc.is_html_element(node, atom::SCRIPT)
}

fn child_text(doc: &feather_dom::Document, node: NodeId) -> String {
    doc.children(node).filter_map(|c| doc.text(c)).collect()
}

/// What preparing a script decided.
enum Plan {
    Nothing,
    /// Run this source now.
    Inline(String),
    /// Fetch and run now (a parser-blocking script).
    Blocking(String),
}

/// "Prepare the script element". Runs what must run now; queues the rest.
pub(crate) fn prepare(cx: &mut Cx<'_>, node: NodeId, parser_inserted: bool) -> JsResult<()> {
    let plan = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let doc = &h.doc;
        if h.started.contains(&node) || !is_script(doc, node) {
            return Ok(());
        }
        let has_src = doc.has_attribute(node, atom::SRC);
        let source = child_text(doc, node);
        if !has_src && source.is_empty() {
            return Ok(());
        }
        if !doc.is_connected(node) {
            return Ok(());
        }
        let kind = script_kind(doc, node);
        if kind == Kind::Other {
            return Ok(());
        }
        h.started.insert(node);
        if h.started.len() > MAX_SCRIPTS {
            h.log(ConsoleLevel::Error, "too many scripts; the rest are not run".into());
            return Ok(());
        }
        if kind == Kind::Module {
            h.log(ConsoleLevel::Warn, "module scripts are not supported yet".into());
            return Ok(());
        }
        if doc.lookup_atom("nomodule").is_some_and(|a| doc.has_attribute(node, a)) {
            return Ok(());
        }
        if parser_inserted {
            h.parser_inserted.insert(node);
        }
        if has_src {
            let src = doc.attribute(node, atom::SRC).unwrap_or("").to_string();
            let url = if src.is_empty() { None } else { crate::util::resolve_url(h, &src) };
            match url {
                None => {
                    // An error event in a task; it is fired at once here.
                    Plan::Nothing
                }
                Some(url) => {
                    h.script_urls.insert(node, url.clone());
                    let is_async = doc.has_attribute(node, atom::ASYNC);
                    let is_defer = doc.has_attribute(node, atom::DEFER);
                    if parser_inserted && is_defer && !is_async {
                        h.deferred.push(node);
                        Plan::Nothing
                    } else if parser_inserted && !is_async {
                        Plan::Blocking(url)
                    } else {
                        h.event_loop.post_task(TaskSource::DomManipulation, Task::Script(node));
                        Plan::Nothing
                    }
                }
            }
        } else {
            Plan::Inline(source)
        }
    };
    let src_failed = host_opt(cx).is_some_and(|h| {
        h.started.contains(&node) && h.doc.has_attribute(node, atom::SRC) && !h.script_urls.contains_key(&node)
    });
    match plan {
        Plan::Inline(source) => execute(cx, node, &source, false, None),
        Plan::Blocking(url) => fetch_and_execute(cx, node, &url),
        Plan::Nothing => {
            if src_failed {
                fire(cx, TargetKey::Node(node), "error", false, false)?;
            }
            Ok(())
        }
    }
}

/// Fetches an external script and runs it (or fires `error`).
pub(crate) fn fetch_and_execute(cx: &mut Cx<'_>, node: NodeId, url: &str) -> JsResult<()> {
    let fetched = match host_opt(cx) {
        Some(h) => match h.loader.as_mut() {
            Some(loader) => loader.fetch(url),
            None => Err("no script loader".to_string()),
        },
        None => return Ok(()),
    };
    match fetched {
        Ok(source) => execute(cx, node, &source, true, Some(url)),
        Err(why) => {
            if let Some(h) = host_opt(cx) {
                h.log(ConsoleLevel::Error, format!("failed to load script {url}: {why}"));
            }
            fire(cx, TargetKey::Node(node), "error", false, false)?;
            Ok(())
        }
    }
}

/// Runs a queued (async or script-inserted) external script.
pub(crate) fn run_queued(cx: &mut Cx<'_>, node: NodeId) -> JsResult<()> {
    let url = host_opt(cx).and_then(|h| h.script_urls.get(&node).cloned());
    match url {
        Some(url) => fetch_and_execute(cx, node, &url),
        None => Ok(()),
    }
}

/// "Execute the script element".
pub(crate) fn execute(
    cx: &mut Cx<'_>,
    node: NodeId,
    source: &str,
    external: bool,
    url: Option<&str>,
) -> JsResult<()> {
    let old = match host_opt(cx) {
        Some(h) => {
            h.scripts_run += 1;
            h.current_script.replace(node)
        }
        None => return Ok(()),
    };
    let realm = cx.current_realm();
    let result = cx.eval_script_nested(source, realm);
    if let Some(h) = host_opt(cx) {
        h.current_script = old;
    }
    match result {
        Ok(_) => {}
        Err(Thrown::Exception) => {
            let e = cx.take_exception();
            report_exception(cx, e);
        }
        Err(Thrown::Terminate) => {
            if let Some(h) = host_opt(cx) {
                let what = url.unwrap_or("an inline script");
                h.log(ConsoleLevel::Error, format!("{what} was stopped (time or memory limit)"));
                h.errors.push(format!("script stopped: {what}"));
            }
            return Err(Thrown::Terminate);
        }
    }
    if external {
        fire(cx, TargetKey::Node(node), "load", false, false)?;
    }
    Ok(())
}

/// The insertion steps of scripts: each script element that became
/// connected (in tree order) is prepared; a script whose children changed
/// is too.
pub(crate) fn after_insert(cx: &mut Cx<'_>, nodes: &[NodeId]) -> JsResult<()> {
    let scripts: Vec<NodeId> = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let doc = &h.doc;
        let mut out = Vec::new();
        for &n in nodes {
            if !doc.is_connected(n) {
                // A text child added to a connected script.
                if let Some(p) = doc.parent(n)
                    && is_script(doc, p)
                    && doc.is_connected(p)
                    && !h.started.contains(&p)
                    && !out.contains(&p)
                {
                    out.push(p);
                }
                continue;
            }
            if doc.kind(n) == NodeKind::Text
                && let Some(p) = doc.parent(n)
                && is_script(doc, p)
                && !h.started.contains(&p)
                && !out.contains(&p)
            {
                out.push(p);
                continue;
            }
            if is_script(doc, n) && !h.started.contains(&n) {
                out.push(n);
            }
            let mut at = doc.first_child(n);
            while let Some(c) = at {
                if is_script(doc, c) && !h.started.contains(&c) {
                    out.push(c);
                }
                at = next_in_tree(doc, n, c);
            }
        }
        out
    };
    for s in scripts {
        prepare(cx, s, false)?;
    }
    Ok(())
}

/// A content attribute of `element` changed: `src` on a script that has
/// not started prepares it; `on<type>` forgets the compiled handler.
pub(crate) fn attribute_changed(cx: &mut Cx<'_>, element: NodeId, name: &str) -> JsResult<()> {
    let lower = name.to_ascii_lowercase();
    if let Some(kind) = lower.strip_prefix("on") {
        if let Some(h) = host_opt(cx) {
            if let Some(a) = h.doc.lookup_atom(&lower) {
                h.compiled_handlers.remove(&(element, a));
            }
            let key = crate::window::handler_target_doc(h, TargetKey::Node(element), kind);
            h.listeners.set_handler(key, kind, None);
        }
        return Ok(());
    }
    if lower == "src" {
        let ready = host_opt(cx).is_some_and(|h| {
            is_script(&h.doc, element)
                && h.doc.is_connected(element)
                && !h.started.contains(&element)
                && !h.parser_inserted.contains(&element)
        });
        if ready {
            prepare(cx, element, false)?;
        }
    }
    Ok(())
}

/// Runs the parser-inserted `defer` scripts, in order.
pub(crate) fn run_deferred(cx: &mut Cx<'_>) -> JsResult<()> {
    loop {
        let next = match host_opt(cx) {
            Some(h) if !h.deferred.is_empty() => h.deferred.remove(0),
            _ => return Ok(()),
        };
        run_queued(cx, next)?;
    }
}
