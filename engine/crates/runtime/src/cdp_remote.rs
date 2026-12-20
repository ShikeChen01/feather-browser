//! CDP RemoteObject registry, deep value serialization, `Runtime.callFunctionOn`,
//! `awaitPromise` settlement hooks, and `DOM.resolveNode`/`DOM.requestNode`.

use feather_dom::NodeId;
use feather_js::{Args, Cx, Intrinsic, JsResult, NativeSpec, ObjRef, Thrown, Value};

use crate::binding::{host_opt, node_of, wrap};
use crate::drain_jobs;

/// Maximum number of pinned CDP RemoteObjects retained per runtime.
const MAX_REMOTE_OBJECTS: usize = 4096;

/// Maximum recursion depth for `returnByValue` JSON serialization and argument parsing.
const MAX_JSON_DEPTH: usize = 64;

/// Options controlling `Runtime.evaluate` / `Runtime.callFunctionOn`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CdpEvalOptions {
    pub return_by_value: bool,
    pub await_promise: bool,
    pub object_group: Option<String>,
    pub silent: bool,
}

/// Structured CDP `Runtime.RemoteObject` representation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdpRemoteObject {
    pub object_type: String,
    pub subtype: Option<String>,
    pub class_name: Option<String>,
    /// JSON-encoded value (omitted for `undefined`, unserializable floats, and object handles).
    pub value_json: Option<String>,
    /// `"NaN"`, `"Infinity"`, `"-Infinity"`, `"-0"`, or BigInt literal `"123n"`.
    pub unserializable_value: Option<String>,
    pub description: Option<String>,
    pub object_id: Option<String>,
}

impl CdpRemoteObject {
    pub fn undefined() -> Self {
        Self {
            object_type: "undefined".to_owned(),
            subtype: None,
            class_name: None,
            value_json: None,
            unserializable_value: None,
            description: None,
            object_id: None,
        }
    }
}

/// Argument passed to `Runtime.callFunctionOn`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CdpCallArgument {
    ValueJson(String),
    Unserializable(String),
    ObjectId(String),
    Undefined,
}

/// Result of `Runtime::evaluate_cdp` or `Runtime::call_function_on`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CdpEvalOutcome {
    Ready {
        result: CdpRemoteObject,
        exception: Option<String>,
    },
    /// Evaluation returned a Promise/thenable while `await_promise: true`;
    /// the embedder should pump fetches + event loop and poll via
    /// [`Runtime::poll_cdp_promise`](crate::Runtime::poll_cdp_promise).
    Pending(u64),
}

pub(crate) enum PendingPromiseState {
    Waiting,
    Fulfilled(Value),
    Rejected(Value),
}

pub(crate) struct PendingCdpPromise {
    pub state: PendingPromiseState,
    pub options: CdpEvalOptions,
}

pub(crate) fn json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_finite_number(n: f64) -> String {
    if n == 0.0 {
        return "0".to_owned();
    }
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        return format!("{}", n as i64);
    }
    format!("{n}")
}

fn inherits_intrinsic(cx: &mut Cx<'_>, o: ObjRef, intrinsic: Intrinsic) -> bool {
    let proto = cx.intrinsic(intrinsic);
    let mut at = Value::object(o);
    for _ in 0..32 {
        let Some(obj) = at.as_object() else {
            return false;
        };
        match cx.get_prototype_of(obj) {
            Ok(p) if p == Value::object(proto) => return true,
            Ok(p) => at = p,
            Err(_) => {
                let _ = cx.take_exception();
                return false;
            }
        }
    }
    false
}

fn describe_exception_value(cx: &mut Cx<'_>, e: Value) -> String {
    let (name, message) = cx.describe_exception(e);
    if message.is_empty() {
        name
    } else {
        format!("{name}: {message}")
    }
}

pub(crate) fn register_remote_object(
    cx: &mut Cx<'_>,
    value: Value,
    object_group: Option<String>,
) -> String {
    let Some(h) = host_opt(cx) else {
        return String::new();
    };
    if h.remote_objects.len() >= MAX_REMOTE_OBJECTS {
        // Evict roughly half of the oldest entries to stay strictly bounded.
        let mut keys: Vec<String> = h.remote_objects.keys().cloned().collect();
        keys.sort();
        for key in keys.into_iter().take(MAX_REMOTE_OBJECTS / 2) {
            h.remote_objects.remove(&key);
        }
    }
    let id = h.next_remote_object_id;
    h.next_remote_object_id = h.next_remote_object_id.wrapping_add(1).max(1);
    let key = format!("obj-{id}");
    h.remote_objects.insert(key.clone(), (value, object_group));
    key
}

fn serialize_json_value(
    cx: &mut Cx<'_>,
    value: Value,
    visited: &mut Vec<ObjRef>,
    depth: usize,
) -> Result<String, String> {
    if depth > MAX_JSON_DEPTH {
        return Err("Object reference chain is too long".to_owned());
    }
    if value.is_null() || value.is_undefined() {
        return Ok("null".to_owned());
    }
    if let Some(b) = value.as_boolean() {
        return Ok(if b { "true" } else { "false" }.to_owned());
    }
    if let Some(n) = value.as_number() {
        if !n.is_finite() {
            return Ok("null".to_owned());
        }
        return Ok(format_finite_number(n));
    }
    if let Some(s) = value.as_string() {
        return Ok(json_quote(&cx.string_lossy(s)));
    }
    if value.is_symbol() {
        return Ok("null".to_owned());
    }
    if value.is_bigint() {
        return Err("Do not know how to serialize a BigInt".to_owned());
    }
    let Some(obj) = value.as_object() else {
        return Ok("null".to_owned());
    };
    if cx.is_callable(value) {
        return Ok("null".to_owned());
    }
    if visited.contains(&obj) {
        return Err("Object reference chain is too long".to_owned());
    }
    visited.push(obj);

    let mark = cx.roots_mark();
    cx.root(value);

    let result = if cx.is_array(value).unwrap_or(false) {
        let len = cx.length_of(obj).unwrap_or(0).min(100_000);
        let mut out = String::from("[");
        for i in 0..len {
            if i > 0 {
                out.push(',');
            }
            let key = cx.index_key(i);
            let elem = match cx.get(obj, key, value) {
                Ok(v) => v,
                Err(_) => {
                    let _ = cx.take_exception();
                    Value::UNDEFINED
                }
            };
            if elem.is_undefined() || elem.is_symbol() || cx.is_callable(elem) {
                out.push_str("null");
            } else {
                out.push_str(&serialize_json_value(cx, elem, visited, depth + 1)?);
            }
        }
        out.push(']');
        Ok(out)
    } else {
        let keys = cx.own_keys(obj).unwrap_or_default();
        let mut out = String::from("{");
        let mut first = true;
        for key in keys.into_iter().take(10_000) {
            let kv = cx.key_value(key);
            if kv.is_symbol() {
                continue;
            }
            // Only serialize enumerable own properties.
            let enumerable = match cx.get_own_property(obj, key) {
                Ok(Some(prop)) => prop.enumerable(),
                Ok(None) => false,
                Err(_) => {
                    let _ = cx.take_exception();
                    false
                }
            };
            if !enumerable {
                continue;
            }
            let name = match cx.to_rust_string(kv) {
                Ok(s) => s,
                Err(_) => {
                    let _ = cx.take_exception();
                    continue;
                }
            };
            let prop_val = match cx.get(obj, key, value) {
                Ok(v) => v,
                Err(_) => {
                    let _ = cx.take_exception();
                    continue;
                }
            };
            if prop_val.is_undefined() || prop_val.is_symbol() || cx.is_callable(prop_val) {
                continue;
            }
            let encoded = serialize_json_value(cx, prop_val, visited, depth + 1)?;
            if !first {
                out.push(',');
            }
            first = false;
            out.push_str(&json_quote(&name));
            out.push(':');
            out.push_str(&encoded);
        }
        out.push('}');
        Ok(out)
    };

    cx.reset_roots(mark);
    visited.pop();
    result
}

/// Converts a JS `Value` into a CDP `RemoteObject`, registering it in
/// `HostState::remote_objects` when `!options.return_by_value`.
pub(crate) fn serialize_remote_object(
    cx: &mut Cx<'_>,
    value: Value,
    options: &CdpEvalOptions,
) -> Result<CdpRemoteObject, String> {
    if value.is_undefined() {
        return Ok(CdpRemoteObject::undefined());
    }
    if value.is_null() {
        return Ok(CdpRemoteObject {
            object_type: "object".to_owned(),
            subtype: Some("null".to_owned()),
            class_name: None,
            value_json: Some("null".to_owned()),
            unserializable_value: None,
            description: None,
            object_id: None,
        });
    }
    if let Some(b) = value.as_boolean() {
        return Ok(CdpRemoteObject {
            object_type: "boolean".to_owned(),
            subtype: None,
            class_name: None,
            value_json: Some(if b { "true" } else { "false" }.to_owned()),
            unserializable_value: None,
            description: None,
            object_id: None,
        });
    }
    if let Some(n) = value.as_number() {
        if n.is_nan() {
            return Ok(CdpRemoteObject {
                object_type: "number".to_owned(),
                subtype: None,
                class_name: None,
                value_json: None,
                unserializable_value: Some("NaN".to_owned()),
                description: Some("NaN".to_owned()),
                object_id: None,
            });
        }
        if n.is_infinite() {
            let tag = if n.is_sign_positive() {
                "Infinity"
            } else {
                "-Infinity"
            };
            return Ok(CdpRemoteObject {
                object_type: "number".to_owned(),
                subtype: None,
                class_name: None,
                value_json: None,
                unserializable_value: Some(tag.to_owned()),
                description: Some(tag.to_owned()),
                object_id: None,
            });
        }
        if n == 0.0 && n.is_sign_negative() {
            return Ok(CdpRemoteObject {
                object_type: "number".to_owned(),
                subtype: None,
                class_name: None,
                value_json: None,
                unserializable_value: Some("-0".to_owned()),
                description: Some("-0".to_owned()),
                object_id: None,
            });
        }
        let s = format_finite_number(n);
        return Ok(CdpRemoteObject {
            object_type: "number".to_owned(),
            subtype: None,
            class_name: None,
            value_json: Some(s.clone()),
            unserializable_value: None,
            description: Some(s),
            object_id: None,
        });
    }
    if let Some(s) = value.as_string() {
        let text = cx.string_lossy(s);
        return Ok(CdpRemoteObject {
            object_type: "string".to_owned(),
            subtype: None,
            class_name: None,
            value_json: Some(json_quote(&text)),
            unserializable_value: None,
            description: None,
            object_id: None,
        });
    }
    if value.is_symbol() {
        let desc = cx.to_rust_string(value).unwrap_or_else(|_| {
            let _ = cx.take_exception();
            "Symbol()".to_owned()
        });
        return Ok(CdpRemoteObject {
            object_type: "symbol".to_owned(),
            subtype: None,
            class_name: None,
            value_json: None,
            unserializable_value: None,
            description: Some(desc),
            object_id: None,
        });
    }
    if value.is_bigint() {
        let digits = cx.to_rust_string(value).unwrap_or_else(|_| {
            let _ = cx.take_exception();
            "0".to_owned()
        });
        let lit = format!("{digits}n");
        return Ok(CdpRemoteObject {
            object_type: "bigint".to_owned(),
            subtype: None,
            class_name: None,
            value_json: None,
            unserializable_value: Some(lit.clone()),
            description: Some(lit),
            object_id: None,
        });
    }

    let Some(obj) = value.as_object() else {
        return Ok(CdpRemoteObject::undefined());
    };

    let is_fn = cx.is_callable(value);
    if options.return_by_value {
        if is_fn {
            return Ok(CdpRemoteObject {
                object_type: "function".to_owned(),
                subtype: None,
                class_name: Some("Function".to_owned()),
                value_json: None,
                unserializable_value: None,
                description: Some("function() { [native code] }".to_owned()),
                object_id: None,
            });
        }
        let mut visited = Vec::new();
        let json = serialize_json_value(cx, value, &mut visited, 0)?;
        return Ok(CdpRemoteObject {
            object_type: "object".to_owned(),
            subtype: None,
            class_name: None,
            value_json: Some(json),
            unserializable_value: None,
            description: None,
            object_id: None,
        });
    }

    let mark = cx.roots_mark();
    cx.root(value);
    let (subtype, class_name, description) = if is_fn {
        (None, Some("Function".to_owned()), Some("function".to_owned()))
    } else if node_of(cx, value).is_some() {
        let desc = crate::window::display(cx, value, 0);
        (
            Some("node".to_owned()),
            Some("Node".to_owned()),
            Some(desc),
        )
    } else if cx.is_array(value).unwrap_or(false) {
        let len = cx.length_of(obj).unwrap_or(0);
        (
            Some("array".to_owned()),
            Some("Array".to_owned()),
            Some(format!("Array({len})")),
        )
    } else if inherits_intrinsic(cx, obj, Intrinsic::ErrorPrototype) {
        (
            Some("error".to_owned()),
            Some("Error".to_owned()),
            Some(describe_exception_value(cx, value)),
        )
    } else if inherits_intrinsic(cx, obj, Intrinsic::RegExpPrototype) {
        let desc = cx.to_rust_string(value).unwrap_or_else(|_| {
            let _ = cx.take_exception();
            "RegExp".to_owned()
        });
        (
            Some("regexp".to_owned()),
            Some("RegExp".to_owned()),
            Some(desc),
        )
    } else if inherits_intrinsic(cx, obj, Intrinsic::DatePrototype) {
        let desc = cx.to_rust_string(value).unwrap_or_else(|_| {
            let _ = cx.take_exception();
            "Date".to_owned()
        });
        (
            Some("date".to_owned()),
            Some("Date".to_owned()),
            Some(desc),
        )
    } else if inherits_intrinsic(cx, obj, Intrinsic::PromisePrototype) {
        (
            Some("promise".to_owned()),
            Some("Promise".to_owned()),
            Some("Promise".to_owned()),
        )
    } else {
        (
            None,
            Some("Object".to_owned()),
            Some("Object".to_owned()),
        )
    };
    let object_id = register_remote_object(cx, value, options.object_group.clone());
    cx.reset_roots(mark);

    Ok(CdpRemoteObject {
        object_type: if is_fn { "function" } else { "object" }.to_owned(),
        subtype,
        class_name,
        value_json: None,
        unserializable_value: None,
        description,
        object_id: Some(object_id),
    })
}

fn on_promise_fulfill(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let id = args.captured(cx, 0).as_number().unwrap_or(0.0) as u64;
    let val = args.get(cx, 0);
    if let Some(h) = host_opt(cx)
        && let Some(entry) = h.pending_cdp_promises.get_mut(&id)
        && matches!(entry.state, PendingPromiseState::Waiting)
    {
        entry.state = PendingPromiseState::Fulfilled(val);
    }
    Ok(Value::UNDEFINED)
}

fn on_promise_reject(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let id = args.captured(cx, 0).as_number().unwrap_or(0.0) as u64;
    let err = args.get(cx, 0);
    if let Some(h) = host_opt(cx)
        && let Some(entry) = h.pending_cdp_promises.get_mut(&id)
        && matches!(entry.state, PendingPromiseState::Waiting)
    {
        entry.state = PendingPromiseState::Rejected(err);
    }
    Ok(Value::UNDEFINED)
}

fn settle_or_attach(
    cx: &mut Cx<'_>,
    value: Value,
    options: CdpEvalOptions,
) -> Result<CdpEvalOutcome, String> {
    if options.await_promise
        && let Some(obj) = value.as_object()
    {
        let mark = cx.roots_mark();
        cx.root(value);
        let then_key = cx.key("then");
        let then_val = match cx.get(obj, then_key, value) {
            Ok(v) => v,
            Err(_) => {
                let _ = cx.take_exception();
                Value::UNDEFINED
            }
        };
        if cx.is_callable(then_val) {
            cx.root(then_val);
            let pending_id = {
                let Some(h) = host_opt(cx) else {
                    cx.reset_roots(mark);
                    return Err("runtime host unavailable".to_owned());
                };
                let id = h.next_cdp_promise_id;
                h.next_cdp_promise_id = h.next_cdp_promise_id.wrapping_add(1).max(1);
                h.pending_cdp_promises.insert(
                    id,
                    PendingCdpPromise {
                        state: PendingPromiseState::Waiting,
                        options: options.clone(),
                    },
                );
                id
            };
            static FULFILL: NativeSpec = NativeSpec::function("", 1, on_promise_fulfill);
            static REJECT: NativeSpec = NativeSpec::function("", 1, on_promise_reject);
            let id_val = Value::number(pending_id as f64);
            let fulfill_fn = Value::object(cx.native_function_with(&FULFILL, "", &[id_val]));
            cx.root(fulfill_fn);
            let reject_fn = Value::object(cx.native_function_with(&REJECT, "", &[id_val]));
            cx.root(reject_fn);
            let call_res = cx.call(then_val, value, &[fulfill_fn, reject_fn]);
            cx.reset_roots(mark);
            if let Err(Thrown::Exception) = call_res {
                let e = cx.take_exception();
                if let Some(h) = host_opt(cx) {
                    h.pending_cdp_promises.remove(&pending_id);
                }
                return Ok(CdpEvalOutcome::Ready {
                    result: CdpRemoteObject::undefined(),
                    exception: Some(describe_exception_value(cx, e)),
                });
            }
            if let Err(Thrown::Terminate) = call_res {
                if let Some(h) = host_opt(cx) {
                    h.pending_cdp_promises.remove(&pending_id);
                }
                return Ok(CdpEvalOutcome::Ready {
                    result: CdpRemoteObject::undefined(),
                    exception: Some("script terminated".to_owned()),
                });
            }
            drain_jobs(cx);
            if let Some(settled) = poll_pending_in_cx(cx, pending_id) {
                let (result, exception) = settled?;
                return Ok(CdpEvalOutcome::Ready { result, exception });
            }
            return Ok(CdpEvalOutcome::Pending(pending_id));
        }
        cx.reset_roots(mark);
    }

    let result = serialize_remote_object(cx, value, &options)?;
    Ok(CdpEvalOutcome::Ready {
        result,
        exception: None,
    })
}

pub(crate) fn poll_pending_in_cx(
    cx: &mut Cx<'_>,
    pending_id: u64,
) -> Option<Result<(CdpRemoteObject, Option<String>), String>> {
    let state_and_opts = {
        let h = host_opt(cx)?;
        let entry = h.pending_cdp_promises.get(&pending_id)?;
        if matches!(entry.state, PendingPromiseState::Waiting) {
            return None;
        }
        h.pending_cdp_promises.remove(&pending_id)?
    };
    match state_and_opts.state {
        PendingPromiseState::Waiting => None,
        PendingPromiseState::Fulfilled(val) => {
            let mark = cx.roots_mark();
            cx.root(val);
            let res = serialize_remote_object(cx, val, &state_and_opts.options)
                .map(|obj| (obj, None));
            cx.reset_roots(mark);
            Some(res)
        }
        PendingPromiseState::Rejected(err) => {
            let mark = cx.roots_mark();
            cx.root(err);
            let desc = describe_exception_value(cx, err);
            cx.reset_roots(mark);
            Some(Ok((CdpRemoteObject::undefined(), Some(desc))))
        }
    }
}

pub(crate) fn evaluate_in_cx(
    cx: &mut Cx<'_>,
    source: &str,
    options: CdpEvalOptions,
) -> Result<CdpEvalOutcome, String> {
    let realm = cx.current_realm();
    if let Some(h) = host_opt(cx) {
        h.incumbent_realm.push(0);
    }
    let result = cx.eval_script_nested(source, realm);
    if let Some(h) = host_opt(cx) {
        h.incumbent_realm.pop();
    }
    match result {
        Ok(value) => settle_or_attach(cx, value, options),
        Err(Thrown::Exception) => {
            let e = cx.take_exception();
            Ok(CdpEvalOutcome::Ready {
                result: CdpRemoteObject::undefined(),
                exception: Some(describe_exception_value(cx, e)),
            })
        }
        Err(Thrown::Terminate) => Ok(CdpEvalOutcome::Ready {
            result: CdpRemoteObject::undefined(),
            exception: Some("script terminated".to_owned()),
        }),
    }
}

pub(crate) fn call_function_on_in_cx(
    cx: &mut Cx<'_>,
    function_declaration: &str,
    object_id: Option<&str>,
    arguments: &[CdpCallArgument],
    options: CdpEvalOptions,
) -> Result<CdpEvalOutcome, String> {
    let mark = cx.roots_mark();

    let this_val = match object_id {
        Some(id) => {
            let found = host_opt(cx)
                .and_then(|h| h.remote_objects.get(id))
                .map(|(v, _)| *v);
            match found {
                Some(v) => v,
                None => {
                    cx.reset_roots(mark);
                    return Err(format!("Could not find object with id '{id}'"));
                }
            }
        }
        None => host_opt(cx).map_or(Value::UNDEFINED, |h| h.realm.window),
    };
    cx.root(this_val);

    let mut js_args = Vec::with_capacity(arguments.len());
    for arg in arguments {
        let v = match arg {
            CdpCallArgument::Undefined => Value::UNDEFINED,
            CdpCallArgument::Unserializable(s) => match s.as_str() {
                "NaN" => Value::number(f64::NAN),
                "Infinity" => Value::number(f64::INFINITY),
                "-Infinity" => Value::number(f64::NEG_INFINITY),
                "-0" => Value::number(-0.0),
                "undefined" => Value::UNDEFINED,
                _ => Value::UNDEFINED,
            },
            CdpCallArgument::ObjectId(id) => {
                let found = host_opt(cx)
                    .and_then(|h| h.remote_objects.get(id))
                    .map(|(v, _)| *v);
                match found {
                    Some(v) => v,
                    None => {
                        cx.reset_roots(mark);
                        return Err(format!("Could not find argument object with id '{id}'"));
                    }
                }
            }
            CdpCallArgument::ValueJson(json) => match parse_json_to_value(cx, json) {
                Ok(v) => v,
                Err(e) => {
                    cx.reset_roots(mark);
                    return Err(format!("Invalid call argument JSON: {e}"));
                }
            },
        };
        cx.root(v);
        js_args.push(v);
    }

    let realm = cx.current_realm();
    let wrapped = format!("({function_declaration})");
    if let Some(h) = host_opt(cx) {
        h.incumbent_realm.push(0);
    }
    let compiled = cx.eval_script_nested(&wrapped, realm);
    let func_val = match compiled {
        Ok(v) => v,
        Err(Thrown::Exception) => {
            if let Some(h) = host_opt(cx) {
                h.incumbent_realm.pop();
            }
            let e = cx.take_exception();
            let desc = describe_exception_value(cx, e);
            cx.reset_roots(mark);
            return Ok(CdpEvalOutcome::Ready {
                result: CdpRemoteObject::undefined(),
                exception: Some(desc),
            });
        }
        Err(Thrown::Terminate) => {
            if let Some(h) = host_opt(cx) {
                h.incumbent_realm.pop();
            }
            cx.reset_roots(mark);
            return Ok(CdpEvalOutcome::Ready {
                result: CdpRemoteObject::undefined(),
                exception: Some("script terminated".to_owned()),
            });
        }
    };
    cx.root(func_val);
    if !cx.is_callable(func_val) {
        if let Some(h) = host_opt(cx) {
            h.incumbent_realm.pop();
        }
        cx.reset_roots(mark);
        return Err("functionDeclaration did not evaluate to a function".to_owned());
    }

    let call_res = cx.call(func_val, this_val, &js_args);
    if let Some(h) = host_opt(cx) {
        h.incumbent_realm.pop();
    }
    let outcome = match call_res {
        Ok(value) => settle_or_attach(cx, value, options),
        Err(Thrown::Exception) => {
            let e = cx.take_exception();
            Ok(CdpEvalOutcome::Ready {
                result: CdpRemoteObject::undefined(),
                exception: Some(describe_exception_value(cx, e)),
            })
        }
        Err(Thrown::Terminate) => Ok(CdpEvalOutcome::Ready {
            result: CdpRemoteObject::undefined(),
            exception: Some("script terminated".to_owned()),
        }),
    };
    cx.reset_roots(mark);
    outcome
}

pub(crate) fn resolve_node_in_cx(
    cx: &mut Cx<'_>,
    node: NodeId,
    object_group: Option<String>,
) -> Result<CdpRemoteObject, String> {
    let val = wrap(cx, node);
    let opts = CdpEvalOptions {
        return_by_value: false,
        await_promise: false,
        object_group,
        silent: false,
    };
    serialize_remote_object(cx, val, &opts)
}

// ----- minimal tamper-proof JSON -> JS Value parser -----

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, cx: &mut Cx<'_>, depth: usize) -> Result<Value, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded".to_owned());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'n') => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(Value::NULL)
                } else {
                    Err("unexpected token".to_owned())
                }
            }
            Some(b't') => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(Value::TRUE)
                } else {
                    Err("unexpected token".to_owned())
                }
            }
            Some(b'f') => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(Value::FALSE)
                } else {
                    Err("unexpected token".to_owned())
                }
            }
            Some(b'"') => {
                let s = self.parse_string()?;
                Ok(cx.string(&s))
            }
            Some(b'[') => self.parse_array(cx, depth + 1),
            Some(b'{') => self.parse_object(cx, depth + 1),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => Err("unexpected JSON token".to_owned()),
        }
    }

    fn parse_number(&mut self) -> Result<Value, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number".to_owned())?;
        let n: f64 = slice.parse().map_err(|_| "invalid number".to_owned())?;
        Ok(Value::number(n))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"'".to_owned());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err("unterminated escape".to_owned());
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&hex)
                                && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
                            {
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let cp = 0x10000
                                        + ((u32::from(hex) - 0xD800) << 10)
                                        + (u32::from(low) - 0xDC00);
                                    if let Some(ch) = char::from_u32(cp) {
                                        out.push(ch);
                                        continue;
                                    }
                                }
                                out.push('\u{FFFD}');
                            } else if let Some(ch) = char::from_u32(u32::from(hex)) {
                                out.push(ch);
                            } else {
                                out.push('\u{FFFD}');
                            }
                        }
                        _ => return Err("invalid string escape".to_owned()),
                    }
                }
                _ => {
                    let start = self.pos - 1;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                    {
                        self.pos += 1;
                    }
                    let chunk = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| "invalid UTF-8 in JSON string".to_owned())?;
                    out.push_str(chunk);
                }
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let Some(slice) = self.bytes.get(self.pos..self.pos + 4) else {
            return Err("truncated \\u escape".to_owned());
        };
        self.pos += 4;
        let text = std::str::from_utf8(slice).map_err(|_| "invalid \\u escape".to_owned())?;
        u16::from_str_radix(text, 16).map_err(|_| "invalid \\u hex".to_owned())
    }

    fn parse_array(&mut self, cx: &mut Cx<'_>, depth: usize) -> Result<Value, String> {
        self.pos += 1; // '['
        let mark = cx.roots_mark();
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            let arr = cx.new_array(0);
            cx.reset_roots(mark);
            return Ok(Value::object(arr));
        }
        loop {
            let val = match self.parse_value(cx, depth) {
                Ok(v) => v,
                Err(e) => {
                    cx.reset_roots(mark);
                    return Err(e);
                }
            };
            cx.root(val);
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    let arr = cx.array_from(&items);
                    cx.reset_roots(mark);
                    return Ok(Value::object(arr));
                }
                _ => {
                    cx.reset_roots(mark);
                    return Err("expected ',' or ']' in JSON array".to_owned());
                }
            }
        }
    }

    fn parse_object(&mut self, cx: &mut Cx<'_>, depth: usize) -> Result<Value, String> {
        self.pos += 1; // '{'
        let mark = cx.roots_mark();
        let obj = cx.new_object();
        cx.root(Value::object(obj));
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            cx.reset_roots(mark);
            return Ok(Value::object(obj));
        }
        loop {
            self.skip_ws();
            let key = match self.parse_string() {
                Ok(k) => k,
                Err(e) => {
                    cx.reset_roots(mark);
                    return Err(e);
                }
            };
            self.skip_ws();
            if self.peek() != Some(b':') {
                cx.reset_roots(mark);
                return Err("expected ':' in JSON object".to_owned());
            }
            self.pos += 1;
            let val = match self.parse_value(cx, depth) {
                Ok(v) => v,
                Err(e) => {
                    cx.reset_roots(mark);
                    return Err(e);
                }
            };
            cx.root(val);
            cx.define_value(obj, &key, val, feather_js::ATTR_DEFAULT);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    cx.reset_roots(mark);
                    return Ok(Value::object(obj));
                }
                _ => {
                    cx.reset_roots(mark);
                    return Err("expected ',' or '}' in JSON object".to_owned());
                }
            }
        }
    }
}

pub(crate) fn parse_json_to_value(cx: &mut Cx<'_>, json: &str) -> Result<Value, String> {
    let mut parser = JsonParser::new(json);
    let val = parser.parse_value(cx, 0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("trailing characters after JSON value".to_owned());
    }
    Ok(val)
}
