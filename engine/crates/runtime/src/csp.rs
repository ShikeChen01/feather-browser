//! Content Security Policy for script (CSP Level 3): the page's policies
//! (response headers given by the embedder, then each
//! `<meta http-equiv=content-security-policy>` in the head as the parser
//! inserts it), `script-src` / `script-src-elem` / `script-src-attr` for
//! inline scripts, script URLs and event handler attributes (nonces,
//! hashes, `'strict-dynamic'`, `'unsafe-inline'`), `'unsafe-eval'` for
//! `eval` and `Function`, `connect-src` for the network (see `net.rs`),
//! report-only policies, and `securitypolicyviolation` events.

use feather_dom::{NodeId, atom};
use feather_js::{Cx, JsResult, Value};
use feather_security::csp::{CspDisposition, CspSource, CspViolation, PolicySet};
use feather_url::Url;
use feather_webcore::TaskSource;

use crate::binding::host_opt;
use crate::event::TargetKey;
use crate::host::{HostState, Task};
use crate::ConsoleLevel;

/// The page's policies and what was learnt of them.
#[derive(Default)]
pub(crate) struct CspState {
    pub set: PolicySet,
    /// The text of each policy in `set`, by index (`originalPolicy`).
    pub texts: Vec<String>,
    /// `<meta>` elements already taken.
    pub metas: Vec<NodeId>,
    /// Violations waiting for their task.
    pub queue: std::collections::VecDeque<Report>,
}

pub(crate) struct Report {
    pub violation: CspViolation,
    pub element: Option<NodeId>,
    pub sample: String,
}

impl CspState {
    pub(crate) fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    /// Adds the policies of a header or `<meta>` value.
    pub(crate) fn add(&mut self, value: &str, report_only: bool, source: CspSource) {
        let disposition = if report_only { CspDisposition::ReportOnly } else { CspDisposition::Enforce };
        for segment in value.split(',') {
            let one = PolicySet::parse_header(segment, disposition, source);
            if one.is_empty() {
                continue;
            }
            let before = self.set.policies().len();
            self.set.extend_from(one);
            if self.set.policies().len() > before {
                self.texts.push(segment.trim().to_string());
            }
        }
    }
}

impl std::ops::Deref for CspState {
    type Target = PolicySet;
    fn deref(&self) -> &PolicySet {
        &self.set
    }
}

/// Takes the `<meta http-equiv=content-security-policy>` children of the
/// page's `<head>` not seen before (CSP3 §3.3: only in the head).
pub(crate) fn scan_meta(h: &mut HostState) {
    let doc = &h.doc;
    let Some(html) = doc.children(doc.root()).find(|&c| doc.is_html_element(c, atom::HTML)) else {
        return;
    };
    let Some(head) = doc.children(html).find(|&c| doc.is_html_element(c, atom::HEAD)) else {
        return;
    };
    let mut found = Vec::new();
    for child in doc.children(head) {
        if !doc.is_html_element(child, atom::META) || h.csp.metas.contains(&child) {
            continue;
        }
        let Some(equiv) = doc.lookup_atom("http-equiv").and_then(|a| doc.attribute(child, a)) else {
            continue;
        };
        if !equiv.trim().eq_ignore_ascii_case("content-security-policy") {
            continue;
        }
        let Some(content) = doc.attribute(child, atom::CONTENT) else {
            continue;
        };
        found.push((child, content.to_string()));
    }
    for (node, content) in found {
        h.csp.metas.push(node);
        h.csp.add(&content, false, CspSource::MetaElement);
    }
}

/// The URL of the running realm's document.
fn page_url(h: &HostState) -> Url {
    match h.realm.doc {
        Some(d) => h.document_url(d).clone(),
        None => h.url.clone(),
    }
}

fn nonce_of(h: &HostState, node: NodeId) -> Option<String> {
    let a = h.doc.lookup_atom("nonce")?;
    h.doc.attribute(node, a).map(str::to_string).filter(|n| !n.is_empty())
}

/// Whether every policy that restricts scripts has `'strict-dynamic'`.
fn strict_dynamic(set: &feather_security::csp::PolicySet) -> bool {
    use feather_security::csp::{Directive, SourceExpression};
    let mut any = false;
    for p in set.policies() {
        let list = p.directive(Directive::ScriptSrcElem).or_else(|| p.directive(Directive::ScriptSrc)).or_else(|| p.directive(Directive::DefaultSrc));
        if let Some(list) = list {
            if !list.expressions().contains(&SourceExpression::StrictDynamic) {
                return false;
            }
            any = true;
        }
    }
    any
}

/// May the inline script `node` with `source` run?
pub(crate) fn allow_inline_script(cx: &mut Cx<'_>, node: NodeId, source: &str) -> bool {
    let Some(h) = host_opt(cx) else {
        return true;
    };
    scan_meta(h);
    if h.csp.is_empty() {
        return true;
    }
    let page = page_url(h);
    let nonce = nonce_of(h, node);
    let mut decision = h.csp.set.check_inline_script(&page, source.as_bytes(), nonce.as_deref(), false);
    // A script that script inserted is trusted under `'strict-dynamic'`
    // (what browsers do, and the tests expect).
    if !decision.allowed && !h.parser_inserted.contains(&node) && strict_dynamic(&h.csp.set) {
        decision.allowed = true;
        decision.violations.clear();
    }
    let allowed = decision.allowed;
    let sample: String = source.chars().take(40).collect();
    queue(h, decision.violations, Some(node), &sample);
    allowed
}

/// May the external script `node` load from `url`? `parser_inserted`
/// scripts do not get `'strict-dynamic'`'s trust.
pub(crate) fn allow_script_url(cx: &mut Cx<'_>, node: NodeId, url: &str, parser_inserted: bool) -> bool {
    let Some(h) = host_opt(cx) else {
        return true;
    };
    scan_meta(h);
    if h.csp.is_empty() {
        return true;
    }
    let page = page_url(h);
    let Ok(target) = Url::parse(url, Some(&page)) else {
        return true;
    };
    let nonce = nonce_of(h, node);
    let integrity = h.script_integrity.get(&node).cloned();
    let decision = if parser_inserted {
        h.csp
            .set
            .check_request(feather_security::csp::ResourceKind::Script, &target, &page, nonce.as_deref(), integrity.as_deref())
    } else {
        h.csp.set.check_dynamic_script_request(&target, &page, nonce.as_deref(), integrity.as_deref())
    };
    let allowed = decision.allowed;
    queue(h, decision.violations, Some(node), "");
    allowed
}

/// May the image `node` load from `url`?
pub(crate) fn allow_image_url(h: &mut HostState, node: NodeId, url: &str) -> bool {
    scan_meta(h);
    if h.csp.is_empty() {
        return true;
    }
    let page = page_url(h);
    let Ok(target) = Url::parse(url, Some(&page)) else {
        return true;
    };
    let decision = h
        .csp
        .set
        .check_request(feather_security::csp::ResourceKind::Image, &target, &page, None, None);
    let allowed = decision.allowed;
    queue(h, decision.violations, Some(node), "");
    allowed
}

/// May the event handler attribute `source` on `node` be compiled?
pub(crate) fn allow_handler(cx: &mut Cx<'_>, node: NodeId, source: &str) -> bool {
    let Some(h) = host_opt(cx) else {
        return true;
    };
    scan_meta(h);
    if h.csp.is_empty() {
        return true;
    }
    let page = page_url(h);
    let decision = h.csp.set.check_inline_script(&page, source.as_bytes(), None, true);
    let allowed = decision.allowed;
    let sample: String = source.chars().take(40).collect();
    queue(h, decision.violations, Some(node), &sample);
    allowed
}

fn queue(h: &mut HostState, violations: Vec<CspViolation>, element: Option<NodeId>, sample: &str) {
    for v in violations {
        let what = if v.disposition == CspDisposition::ReportOnly { "[Report Only] " } else { "" };
        h.log(
            ConsoleLevel::Error,
            format!("{what}Refused by the Content Security Policy directive '{}': {}", v.violated_directive.as_str(), v.blocked_uri),
        );
        if h.csp.queue.len() < 1024 {
            h.csp.queue.push_back(Report { violation: v, element, sample: sample.to_string() });
            h.event_loop.post_task(TaskSource::DomManipulation, Task::Violation);
        }
    }
}

/// Reports violations found elsewhere (`connect-src` in `net.rs`).
pub(crate) fn report(cx: &mut Cx<'_>, violations: &[CspViolation], element: Option<NodeId>) {
    if let Some(h) = host_opt(cx) {
        queue(h, violations.to_vec(), element, "");
    }
}

/// Fires the next queued `securitypolicyviolation` event (at the element
/// if it is still in the document, else at the document; it bubbles to
/// the window).
pub(crate) fn fire_next(cx: &mut Cx<'_>) -> JsResult<()> {
    let (report, text, target, referrer) = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let Some(report) = h.csp.queue.pop_front() else {
            return Ok(());
        };
        let text = h.csp.texts.get(report.violation.policy_index).cloned().unwrap_or_default();
        let target = match report.element {
            Some(e) if h.doc.is_connected(e) => TargetKey::Node(e),
            _ => TargetKey::Node(h.doc.root()),
        };
        (report, text, target, String::new())
    };
    let target_value = crate::event::target_value(cx, target);
    let global = cx.global_object();
    let ctor = cx.get_named(global, "SecurityPolicyViolationEvent")?;
    if !cx.is_constructor(ctor) {
        return Ok(());
    }
    let mark = cx.roots_mark();
    let init = cx.new_object();
    cx.root(Value::object(init));
    let v = &report.violation;
    let blocked = v.blocked_uri.clone();
    let fields: [(&str, String); 9] = [
        ("documentURI", v.document_uri.clone()),
        ("referrer", referrer),
        ("blockedURI", blocked),
        ("violatedDirective", v.effective_directive.as_str().to_string()),
        ("effectiveDirective", v.effective_directive.as_str().to_string()),
        ("originalPolicy", text),
        ("disposition", if v.disposition == CspDisposition::ReportOnly { "report".into() } else { "enforce".into() }),
        ("sourceFile", String::new()),
        ("sample", report.sample.clone()),
    ];
    for (name, value) in fields {
        let s = cx.string(&value);
        let key = cx.key(name);
        cx.create_data_property_or_throw(init, key, s)?;
    }
    for name in ["bubbles", "composed"] {
        let key = cx.key(name);
        cx.create_data_property_or_throw(init, key, Value::TRUE)?;
    }
    let kind = cx.string("securitypolicyviolation");
    let event = cx.construct(ctor, &[kind, Value::object(init)], ctor)?;
    cx.root(event);
    let result = match target_value.as_object() {
        Some(t) => {
            let dispatch = cx.get_named(t, "dispatchEvent")?;
            cx.call(dispatch, target_value, &[event]).map(|_| ())
        }
        None => Ok(()),
    };
    cx.reset_roots(mark);
    result
}

/// HostEnsureCanCompileStrings: without `'unsafe-eval'`, `eval` and the
/// `Function` constructors throw an `EvalError` (a report-only policy
/// reports and lets them run). Called by feather-js before it compiles a
/// string.
pub(crate) fn ensure_can_compile(h: &mut HostState) -> Result<(), String> {
    scan_meta(h);
    if h.csp.is_empty() {
        return Ok(());
    }
    let page = page_url(h);
    let decision = h.csp.set.check_eval(&page);
    let allowed = decision.allowed;
    queue(h, decision.violations, None, "");
    if allowed {
        Ok(())
    } else {
        Err("Refused to evaluate a string as JavaScript because 'unsafe-eval' is not an allowed source of script in the Content Security Policy.".to_string())
    }
}
