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
        if !h.in_browsing_context(node) {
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
                    if let Some(i) = doc.lookup_atom("integrity").and_then(|a| doc.attribute(node, a)) {
                        h.script_integrity.insert(node, i.to_string());
                    }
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
        Plan::Inline(source) => {
            if !crate::csp::allow_inline_script(cx, node, &source) {
                return Ok(());
            }
            execute(cx, node, &source, false, None)
        }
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
    let parser_inserted = host_opt(cx).is_some_and(|h| h.parser_inserted.contains(&node));
    let fetched = if crate::csp::allow_script_url(cx, node, url, parser_inserted) {
        match host_opt(cx) {
            Some(h) => fetch_script(h, node, url),
            None => return Ok(()),
        }
    } else {
        Err("refused by the Content Security Policy".to_string())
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

/// Fetches a classic script: through the session's fetcher when there is
/// one (its cookies and cache; `no-cors`, or `cors` with a `crossorigin`
/// attribute; SRI with an `integrity` attribute), else the loader.
fn fetch_script(h: &mut crate::host::HostState, node: NodeId, url: &str) -> Result<String, String> {
    let doc = &h.doc;
    let integrity = h.script_integrity.get(&node).cloned();
    let crossorigin = doc.lookup_atom("crossorigin").and_then(|a| doc.attribute(node, a)).map(str::to_ascii_lowercase);
    let referrer_policy = doc.lookup_atom("referrerpolicy").and_then(|a| doc.attribute(node, a)).map(str::to_string);
    let Some(fetcher) = h.net.fetcher.clone() else {
        let source = match h.loader.as_mut() {
            Some(loader) => loader.fetch(url)?,
            None => return Err("no script loader".to_string()),
        };
        if let Some(i) = integrity.as_deref()
            && !feather_security::sri::IntegrityMetadata::parse(i).verify(source.as_bytes())
        {
            return Err("the integrity check failed".into());
        }
        return Ok(source);
    };
    let page = match h.realm.doc {
        Some(d) => h.document_url(d).clone(),
        None => h.url.clone(),
    };
    let mut request = feather_fetch::FetchRequest::get(url);
    request.origin = Some(feather_fetch::Origin::from_url(&page));
    request.referrer = Some(page.href().to_string());
    let policy = referrer_policy.unwrap_or_else(|| h.referrer_policy.clone());
    if let Some(p) = feather_fetch::ReferrerPolicy::parse_token(&policy) {
        request.referrer_policy = p;
    }
    match crossorigin.as_deref() {
        None => request.mode = feather_fetch::RequestMode::NoCors,
        Some("use-credentials") => {
            request.mode = feather_fetch::RequestMode::Cors;
            request.credentials = feather_fetch::CredentialsMode::Include;
        }
        Some(_) => request.mode = feather_fetch::RequestMode::Cors,
    }
    request.headers.push(("Accept".into(), "*/*".into()));
    let response = fetcher.fetch(&request).map_err(|e| e.to_string())?;
    if !(200..300).contains(&response.status) && !response.opaque {
        return Err(format!("status {}", response.status));
    }
    if crate::net::corp_blocks(&page, &response) {
        return Err("blocked by Cross-Origin-Resource-Policy".into());
    }
    // Fetch's "should response to request be blocked due to its MIME type"
    // and nosniff (Fetch §3.5); an opaque HTML, XML or JSON answer is a
    // network error (ORB).
    let essence = response
        .internal_header("content-type")
        .map(|t| t.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        .unwrap_or_default();
    if essence.starts_with("image/") || essence.starts_with("audio/") || essence.starts_with("video/") || essence == "text/csv" {
        return Err(format!("a script cannot be {essence}"));
    }
    let nosniff = response
        .internal_header("x-content-type-options")
        .is_some_and(|v| v.split(',').next().unwrap_or("").trim().eq_ignore_ascii_case("nosniff"));
    if nosniff && !is_javascript_mime(&essence) {
        return Err(format!("nosniff: {essence} is not JavaScript"));
    }
    if response.opaque
        && (essence == "text/html"
            || essence == "text/xml"
            || essence == "application/xml"
            || essence.ends_with("+xml")
            || essence.ends_with("json")
            || (nosniff && essence == "text/plain")
            || orb_blocklisted(&essence)
            || json_security_prefix(&response.body))
    {
        return Err(format!("blocked by ORB: an opaque {essence} response"));
    }
    if let Some(i) = integrity.as_deref() {
        let meta = feather_security::sri::IntegrityMetadata::parse(i);
        if !meta.is_empty() && (response.opaque || !meta.verify(&response.body)) {
            return Err("the integrity check failed".into());
        }
    }
    let charset = doc_charset(h, node, response.charset());
    let body = &response.body;
    let text = match feather_encoding::byte_order_mark(body) {
        Some((e, n)) => e.decode_without_mark(&body[n..]),
        None => feather_encoding::Encoding::for_label(&charset)
            .unwrap_or_else(feather_encoding::Encoding::utf8)
            .decode_without_mark(body),
    };
    Ok(text)
}

/// ORB's opaque-blocklisted MIME types (never script).
fn orb_blocklisted(essence: &str) -> bool {
    matches!(
        essence,
        "application/pdf"
            | "application/zip"
            | "application/gzip"
            | "application/x-gzip"
            | "application/x-protobuf"
            | "application/msword"
            | "application/dash+xml"
            | "text/event-stream"
            | "application/vnd.apple.mpegurl"
            | "audio/mpegurl"
    ) || essence.starts_with("multipart/")
        || essence.starts_with("application/vnd.ms-")
        || essence.starts_with("application/vnd.openxmlformats")
}

/// A body that starts with a JSON security prefix (ORB sniffing).
fn json_security_prefix(body: &[u8]) -> bool {
    let start = body.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(body.len());
    let rest = &body[start..];
    rest.starts_with(b")]}'") || rest.starts_with(b"{}&&") || rest.starts_with(b"{} &&")
}

/// A JavaScript MIME type essence (MIME Sniffing §4.6).
fn is_javascript_mime(essence: &str) -> bool {
    matches!(
        essence,
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

/// A script's encoding: the response's `charset`, else the element's
/// `charset` attribute, else the document's.
fn doc_charset(h: &crate::host::HostState, node: NodeId, from_response: Option<String>) -> String {
    if let Some(c) = from_response {
        return c;
    }
    if let Some(c) = h.doc.lookup_atom("charset").and_then(|a| h.doc.attribute(node, a)) {
        return c.to_string();
    }
    h.character_set.clone()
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
    let (realm, realm_index) = {
        let realm = host_opt(cx)
            .and_then(|h| h.script_realm(node))
            .unwrap_or_else(|| cx.current_realm());
        let ri = host_opt(cx).map_or(0, |h| h.realm_index_for_id(realm));
        if let Some(h) = host_opt(cx) {
            h.incumbent_realm.push(ri);
        }
        (realm, ri)
    };
    let _ = realm_index;
    // Named by its address (an inline script by the document's), for
    // the stack traces of its errors. A script that does not compile is
    // given to `eval_script_nested`, which throws its SyntaxError.
    let result = match feather_js::compile_script(source) {
        Ok(script) => {
            let name = match url {
                Some(u) => u.to_string(),
                None => host_opt(cx).map_or_else(String::new, |h| {
                    let d = h.node_document(node);
                    h.document_url(d).href().to_string()
                }),
            };
            script.set_file_name(&name);
            // Nested: a script inserted by script runs inside that
            // script's run, whose end (`finish`) the caller owns.
            match cx.run_script_nested(&script, realm) {
                Ok(_) => Ok(()),
                Err(Thrown::Exception) => {
                    let e = cx.take_exception();
                    report_exception(cx, e);
                    Ok(())
                }
                Err(Thrown::Terminate) => Err(Thrown::Terminate),
            }
        }
        Err(_) => match cx.eval_script_nested(source, realm) {
            Ok(_) => Ok(()),
            Err(Thrown::Exception) => {
                let e = cx.take_exception();
                report_exception(cx, e);
                Ok(())
            }
            Err(Thrown::Terminate) => Err(Thrown::Terminate),
        },
    };
    if let Some(h) = host_opt(cx) {
        h.incumbent_realm.pop();
        h.current_script = old;
    }
    match result {
        Ok(()) => {}
        Err(_) => {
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
        // Media and image elements: made by a fragment parse, or given a `<source>` or `<track>`.
        crate::media::scan_new(h);
        crate::images::after_insert(h, nodes);
        for &n in nodes {
            if h.doc.is_html_element(n, feather_dom::atom::SOURCE) {
                crate::media::source_inserted(h, n);
            } else if h.doc.is_html_element(n, feather_dom::atom::TRACK) {
                crate::media::track_inserted(h, n);
            }
        }
        // Adopting: what went into another document's tree is that
        // document's now.
        if !h.docs.is_empty() || !h.owners.is_empty() {
            for &n in nodes {
                if let Some(p) = h.doc.parent(n) {
                    crate::docs::adopt_into(h, n, p);
                }
            }
        }
        let doc = &h.doc;
        let mut out = Vec::new();
        // Scripts and frame elements, in tree order: their
        // post-connection steps run in that order.
        let frame = |c: NodeId| {
            (doc.is_html_element(c, feather_dom::atom::IFRAME) || doc.is_html_element(c, feather_dom::atom::FRAME))
                && !h.frame_of.contains_key(&c)
        };
        for &n in nodes {
            if !h.in_browsing_context(n) {
                // A text child added to a connected script.
                if let Some(p) = doc.parent(n)
                    && is_script(doc, p)
                    && h.in_browsing_context(p)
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
            if (is_script(doc, n) && !h.started.contains(&n)) || frame(n) {
                out.push(n);
            }
            let mut at = doc.first_child(n);
            while let Some(c) = at {
                if (is_script(doc, c) && !h.started.contains(&c)) || frame(c) {
                    out.push(c);
                }
                at = next_in_tree(doc, n, c);
            }
        }
        out
    };
    if let Some(h) = host_opt(cx) {
        h.pending_frames.extend(scripts.iter().copied().filter(|s| !is_script(&h.doc, *s)));
    }
    for s in scripts {
        let script = match host_opt(cx) {
            Some(h) => {
                h.pending_frames.retain(|p| *p != s);
                is_script(&h.doc, s)
            }
            None => false,
        };
        let result = if script {
            prepare(cx, s, false)
        } else {
            crate::frames::ensure_frame(cx, s, true).map(|_| ())
        };
        if result.is_err() {
            if let Some(h) = host_opt(cx) {
                h.pending_frames.clear();
            }
            return result;
        }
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
            h.listeners.set_handler(key, kind, None, 0);
        }
        return Ok(());
    }
    if lower == "width" || lower == "height" {
        if let Some(h) = host_opt(cx) {
            crate::canvas::dimensions_changed(h, element);
        }
        return Ok(());
    }
    if (lower == "src" || lower == "srcset" || lower == "loop" || lower == "default")
        && let Some(h) = host_opt(cx)
    {
        if lower == "src" || lower == "srcset" {
            crate::images::src_changed(h, element);
        }
        crate::media::attribute_changed(h, element, &lower);
    }
    if (lower == "src" || lower == "srcdoc")
        && host_opt(cx).is_some_and(|h| h.frame_of.contains_key(&element))
    {
        return crate::frames::attribute_changed(cx, element, &lower);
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
