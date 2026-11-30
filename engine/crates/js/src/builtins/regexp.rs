//! `RegExp`, `RegExp.prototype`, `%RegExpStringIteratorPrototype%`, and the
//! String/RegExp protocol helpers (ECMA-262 22.2 & Annex B.2.4), built on
//! `feather-regexp`.

use super::{define_tag, is_regexp, iter_result, species_constructor};
use crate::heap::shape::ATTR_WRITABLE;
use crate::heap::{Kind, PropKey, WellKnown};
use crate::value::{ObjRef, StrRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use feather_regexp::{Captures, Flags, Regex};
use std::sync::Arc;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("RegExp", 2, construct);
static STATICS: &[NativeSpec] = &[NativeSpec::function("escape", 1, escape)];
static SPECIES: NativeSpec = NativeSpec::function("[Symbol.species]", 0, species);

static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("compile", 2, compile_method),
    NativeSpec::function("exec", 1, exec),
    NativeSpec::function("test", 1, test),
    NativeSpec::function("toString", 0, to_string),
];

static GET_FLAGS: NativeSpec = NativeSpec::function("flags", 0, get_flags);
static GET_SOURCE: NativeSpec = NativeSpec::function("source", 0, get_source);
static GET_HAS_INDICES: NativeSpec = NativeSpec::function("hasIndices", 0, get_has_indices);
static GET_GLOBAL: NativeSpec = NativeSpec::function("global", 0, get_global);
static GET_IGNORE_CASE: NativeSpec = NativeSpec::function("ignoreCase", 0, get_ignore_case);
static GET_MULTILINE: NativeSpec = NativeSpec::function("multiline", 0, get_multiline);
static GET_DOT_ALL: NativeSpec = NativeSpec::function("dotAll", 0, get_dot_all);
static GET_UNICODE: NativeSpec = NativeSpec::function("unicode", 0, get_unicode);
static GET_UNICODE_SETS: NativeSpec = NativeSpec::function("unicodeSets", 0, get_unicode_sets);
static GET_STICKY: NativeSpec = NativeSpec::function("sticky", 0, get_sticky);

static SYM_MATCH: NativeSpec = NativeSpec::function("[Symbol.match]", 1, sym_match);
static SYM_MATCH_ALL: NativeSpec = NativeSpec::function("[Symbol.matchAll]", 1, sym_match_all);
static SYM_REPLACE: NativeSpec = NativeSpec::function("[Symbol.replace]", 2, sym_replace);
static SYM_SEARCH: NativeSpec = NativeSpec::function("[Symbol.search]", 1, sym_search);
static SYM_SPLIT: NativeSpec = NativeSpec::function("[Symbol.split]", 2, sym_split);

static ITERATOR_NEXT: &[NativeSpec] = &[NativeSpec::function("next", 0, iterator_next)];

static LEGACY_GET_INPUT: NativeSpec = NativeSpec::function("input", 0, legacy_get_input);
static LEGACY_SET_INPUT: NativeSpec = NativeSpec::function("input", 1, legacy_set_input);
static LEGACY_GET_LAST_MATCH: NativeSpec =
    NativeSpec::function("lastMatch", 0, legacy_get_last_match);
static LEGACY_GET_LAST_PAREN: NativeSpec =
    NativeSpec::function("lastParen", 0, legacy_get_last_paren);
static LEGACY_GET_LEFT_CONTEXT: NativeSpec =
    NativeSpec::function("leftContext", 0, legacy_get_left_context);
static LEGACY_GET_RIGHT_CONTEXT: NativeSpec =
    NativeSpec::function("rightContext", 0, legacy_get_right_context);
static LEGACY_GET_P1: NativeSpec = NativeSpec::function("$1", 0, legacy_get_p1);
static LEGACY_GET_P2: NativeSpec = NativeSpec::function("$2", 0, legacy_get_p2);
static LEGACY_GET_P3: NativeSpec = NativeSpec::function("$3", 0, legacy_get_p3);
static LEGACY_GET_P4: NativeSpec = NativeSpec::function("$4", 0, legacy_get_p4);
static LEGACY_GET_P5: NativeSpec = NativeSpec::function("$5", 0, legacy_get_p5);
static LEGACY_GET_P6: NativeSpec = NativeSpec::function("$6", 0, legacy_get_p6);
static LEGACY_GET_P7: NativeSpec = NativeSpec::function("$7", 0, legacy_get_p7);
static LEGACY_GET_P8: NativeSpec = NativeSpec::function("$8", 0, legacy_get_p8);
static LEGACY_GET_P9: NativeSpec = NativeSpec::function("$9", 0, legacy_get_p9);

pub(super) fn create(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::RegExpPrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::RegExp, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_accessor(constructor, WellKnown::Species.key(), Some(&SPECIES), None);

    let empty = cx.string("");
    let legacy = cx.new_list(&[empty; 14]);
    let realm = cx.agent.realm as usize;
    cx.agent.realms[realm].regexp_legacy = Value::object(legacy);
    for name in ["input", "$_"] {
        let key = cx.key(name);
        cx.define_accessor(
            constructor,
            key,
            Some(&LEGACY_GET_INPUT),
            Some(&LEGACY_SET_INPUT),
        );
    }
    let legacy_ro: [(&str, &'static NativeSpec); 17] = [
        ("lastMatch", &LEGACY_GET_LAST_MATCH),
        ("$&", &LEGACY_GET_LAST_MATCH),
        ("lastParen", &LEGACY_GET_LAST_PAREN),
        ("$+", &LEGACY_GET_LAST_PAREN),
        ("leftContext", &LEGACY_GET_LEFT_CONTEXT),
        ("$`", &LEGACY_GET_LEFT_CONTEXT),
        ("rightContext", &LEGACY_GET_RIGHT_CONTEXT),
        ("$'", &LEGACY_GET_RIGHT_CONTEXT),
        ("$1", &LEGACY_GET_P1),
        ("$2", &LEGACY_GET_P2),
        ("$3", &LEGACY_GET_P3),
        ("$4", &LEGACY_GET_P4),
        ("$5", &LEGACY_GET_P5),
        ("$6", &LEGACY_GET_P6),
        ("$7", &LEGACY_GET_P7),
        ("$8", &LEGACY_GET_P8),
        ("$9", &LEGACY_GET_P9),
    ];
    for (name, spec) in legacy_ro {
        let key = cx.key(name);
        cx.define_accessor(constructor, key, Some(spec), None);
    }

    cx.define_functions(proto, PROTOTYPE);
    let accessors: [(&str, &'static NativeSpec); 10] = [
        ("flags", &GET_FLAGS),
        ("source", &GET_SOURCE),
        ("hasIndices", &GET_HAS_INDICES),
        ("global", &GET_GLOBAL),
        ("ignoreCase", &GET_IGNORE_CASE),
        ("multiline", &GET_MULTILINE),
        ("dotAll", &GET_DOT_ALL),
        ("unicode", &GET_UNICODE),
        ("unicodeSets", &GET_UNICODE_SETS),
        ("sticky", &GET_STICKY),
    ];
    for (name, spec) in accessors {
        let key = cx.key(name);
        cx.define_accessor(proto, key, Some(spec), None);
    }
    cx.define_function(proto, WellKnown::Match.key(), &SYM_MATCH);
    cx.define_function(proto, WellKnown::MatchAll.key(), &SYM_MATCH_ALL);
    cx.define_function(proto, WellKnown::Replace.key(), &SYM_REPLACE);
    cx.define_function(proto, WellKnown::Search.key(), &SYM_SEARCH);
    cx.define_function(proto, WellKnown::Split.key(), &SYM_SPLIT);

    let iter_proto = cx.intrinsic(Intrinsic::IteratorPrototype);
    let rx_iter_proto = cx.new_object_with_proto(Value::object(iter_proto));
    cx.define_functions(rx_iter_proto, ITERATOR_NEXT);
    define_tag(cx, rx_iter_proto, "RegExp String Iterator");
    cx.set_intrinsic(Intrinsic::RegExpStringIteratorPrototype, rx_iter_proto);
}

fn species(_cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(this)
}

fn legacy_list(cx: &mut Cx<'_>, this: Value) -> JsResult<ObjRef> {
    let ctor = cx.intrinsic(Intrinsic::RegExp);
    if this != Value::object(ctor) {
        return Err(cx.type_error("Legacy RegExp static property called on incompatible receiver"));
    }
    let realm = cx.agent.realm as usize;
    match cx.agent.realms[realm].regexp_legacy.as_object() {
        Some(list) => Ok(list),
        None => Err(cx.internal("missing legacy RegExp state")),
    }
}

fn legacy_get(cx: &mut Cx<'_>, this: Value, index: u32) -> JsResult<Value> {
    let list = legacy_list(cx, this)?;
    let heap = &cx.agent.heap;
    let i = heap.idx(list);
    let val = heap.dense_get(i, index);
    if val.is_hole() {
        let empty = cx.agent.names.empty;
        Ok(cx.agent.heap.key_value(empty))
    } else {
        Ok(val)
    }
}

fn legacy_get_input(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 0)
}
fn legacy_set_input(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let list = legacy_list(cx, this)?;
    let s = cx.to_string(args.get(cx, 0))?;
    let heap = &mut cx.agent.heap;
    let i = heap.idx(list);
    heap.dense_set(i, 0, Value::string(s));
    Ok(Value::UNDEFINED)
}
fn legacy_get_last_match(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 1)
}
fn legacy_get_last_paren(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 2)
}
fn legacy_get_left_context(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 3)
}
fn legacy_get_right_context(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 4)
}
fn legacy_get_p1(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 5)
}
fn legacy_get_p2(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 6)
}
fn legacy_get_p3(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 7)
}
fn legacy_get_p4(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 8)
}
fn legacy_get_p5(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 9)
}
fn legacy_get_p6(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 10)
}
fn legacy_get_p7(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 11)
}
fn legacy_get_p8(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 12)
}
fn legacy_get_p9(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    legacy_get(cx, this, 13)
}

fn update_legacy_statics(
    cx: &mut Cx<'_>,
    realm: u32,
    input: StrRef,
    units: &[u16],
    caps: &Captures,
    group_count: usize,
) {
    let Some(list) = cx
        .agent
        .realms
        .get(realm as usize)
        .and_then(|r| r.regexp_legacy.as_object())
    else {
        return;
    };
    let (match_start, match_end) = caps.full_match();
    let last_match = cx.string_from_units(&units[match_start..match_end]);
    let left_context = cx.string_from_units(&units[..match_start]);
    let right_context = cx.string_from_units(&units[match_end..]);
    let empty = cx.string("");
    let last_paren = if group_count > 0 {
        match caps.get(group_count) {
            Some((a, b)) => cx.string_from_units(&units[a..b]),
            None => empty,
        }
    } else {
        empty
    };
    let mut parens = [empty; 9];
    for (idx, slot) in parens.iter_mut().enumerate() {
        if let Some((a, b)) = caps.get(idx + 1) {
            *slot = cx.string_from_units(&units[a..b]);
        }
    }
    let heap = &mut cx.agent.heap;
    let i = heap.idx(list);
    heap.dense_set(i, 0, Value::string(input));
    heap.dense_set(i, 1, last_match);
    heap.dense_set(i, 2, last_paren);
    heap.dense_set(i, 3, left_context);
    heap.dense_set(i, 4, right_context);
    for (idx, val) in parens.into_iter().enumerate() {
        heap.dense_set(i, (5 + idx) as u32, val);
    }
}

// ----- creation & initialization -----

/// Allocates a `Kind::RegExp` object with `lastIndex` writable, non-enumerable,
/// non-configurable, and 4 internal slots:
/// `(re_id, original_source, original_flags, legacy_realm)`.
fn regexp_alloc(cx: &mut Cx<'_>, new_target: Value) -> JsResult<ObjRef> {
    let proto = cx.prototype_from_constructor(new_target, Intrinsic::RegExpPrototype)?;
    let obj = cx.new_object_of(Kind::RegExp, Value::object(proto), 4);
    cx.root(Value::object(obj));
    let is_builtin_ctor = new_target == Value::object(cx.intrinsic(Intrinsic::RegExp));
    if is_builtin_ctor {
        let realm = cx.agent.realm;
        cx.agent.heap.set_slot(obj, 3, Value::raw(realm));
    }
    let last_index = cx.key("lastIndex");
    cx.define_direct(obj, last_index, Value::UNDEFINED, ATTR_WRITABLE);
    Ok(obj)
}

fn compile_pattern_flags(
    cx: &mut Cx<'_>,
    pattern_str: StrRef,
    flags_str: StrRef,
) -> JsResult<(Arc<Regex>, Flags)> {
    let f_units = cx.string_units(flags_str);
    let flags = match Flags::parse_utf16(&f_units) {
        Ok(f) => f,
        Err(e) => return Err(cx.syntax_error(e.message)),
    };
    let p_units = cx.string_units(pattern_str);
    let compiled = match feather_regexp::compile(&p_units, flags) {
        Ok(r) => r,
        Err(e) => return Err(cx.syntax_error(e.message)),
    };
    Ok((Arc::new(compiled), flags))
}

/// 22.2.3.3 RegExpInitialize ( obj, pattern, flags ).
fn regexp_initialize(
    cx: &mut Cx<'_>,
    obj: ObjRef,
    pattern: Value,
    flags: Value,
) -> JsResult<Value> {
    cx.root(Value::object(obj));
    let p_str = if pattern.is_undefined() {
        cx.string("").as_string().unwrap_or(StrRef::new(0, 0))
    } else {
        cx.to_string(pattern)?
    };
    cx.root(Value::string(p_str));
    let f_str = if flags.is_undefined() {
        cx.string("").as_string().unwrap_or(StrRef::new(0, 0))
    } else {
        cx.to_string(flags)?
    };
    cx.root(Value::string(f_str));
    let (compiled, parsed_flags) = compile_pattern_flags(cx, p_str, f_str)?;
    let canonical_flags = cx.string(&parsed_flags.to_string());
    let existing_id = cx.agent.heap.slot(obj, 0).as_raw();
    let re_id = match existing_id {
        Some(id) => {
            cx.agent.heap.set_regexp(id, compiled);
            id
        }
        None => cx.agent.heap.alloc_regexp(compiled),
    };
    let heap = &mut cx.agent.heap;
    heap.set_slot(obj, 0, Value::raw(re_id));
    heap.set_slot(obj, 1, Value::string(p_str));
    heap.set_slot(obj, 2, canonical_flags);
    let last_index = cx.key("lastIndex");
    cx.set_or_throw(obj, last_index, Value::int(0))?;
    Ok(Value::object(obj))
}

/// 22.2.3.4 RegExpCreate ( P, F ).
pub(crate) fn regexp_create(cx: &mut Cx<'_>, pattern: Value, flags: Value) -> JsResult<Value> {
    let ctor = Value::object(cx.intrinsic(Intrinsic::RegExp));
    let obj = regexp_alloc(cx, ctor)?;
    regexp_initialize(cx, obj, pattern, flags)
}

/// Evaluates a regular expression literal `(func, site)` in `script`,
/// caching the compiled `Arc<Regex>` on the `LinkedScript`.
pub(crate) fn from_literal(cx: &mut Cx<'_>, script: u32, func: u32, site: u32) -> JsResult<Value> {
    let (pat_key, flg_key, cached) = {
        let Some(Some(linked)) = cx.agent.scripts.get(script as usize) else {
            return Err(cx.internal("regexp literal of unlinked script"));
        };
        let Some(&(pat_idx, flg_idx)) = linked
            .code
            .functions
            .get(func as usize)
            .and_then(|f| f.regexps.get(site as usize))
        else {
            return Err(cx.internal("regexp literal out of range"));
        };
        let pat_key = linked.keys.get(pat_idx as usize).copied();
        let flg_key = linked.keys.get(flg_idx as usize).copied();
        let cached = linked.regexps.get(&(func, site)).cloned();
        (pat_key, flg_key, cached)
    };
    let (Some(pat_key), Some(flg_key)) = (pat_key, flg_key) else {
        return Err(cx.internal("regexp literal name out of range"));
    };
    let pat_val = cx.agent.heap.key_value(pat_key);
    let flg_val = cx.agent.heap.key_value(flg_key);
    let Some(pat_str) = pat_val.as_string() else {
        return Err(cx.internal("regexp pattern is not a string"));
    };
    let Some(flg_str) = flg_val.as_string() else {
        return Err(cx.internal("regexp flags is not a string"));
    };
    let regex = match cached {
        Some(r) => r,
        None => {
            let (compiled, _) = compile_pattern_flags(cx, pat_str, flg_str)?;
            if let Some(Some(linked)) = cx.agent.scripts.get_mut(script as usize) {
                linked.regexps.insert((func, site), Arc::clone(&compiled));
            }
            compiled
        }
    };
    let canonical_flags = cx.string(&regex.flags().to_string());
    let proto = cx.intrinsic(Intrinsic::RegExpPrototype);
    let re_id = cx.agent.heap.alloc_regexp(regex);
    let realm = cx.agent.realm;
    let obj = cx.new_object_of(Kind::RegExp, Value::object(proto), 4);
    let heap = &mut cx.agent.heap;
    heap.set_slot(obj, 0, Value::raw(re_id));
    heap.set_slot(obj, 1, pat_val);
    heap.set_slot(obj, 2, canonical_flags);
    heap.set_slot(obj, 3, Value::raw(realm));
    let last_index = cx.key("lastIndex");
    cx.define_direct(obj, last_index, Value::int(0), ATTR_WRITABLE);
    Ok(Value::object(obj))
}

/// 22.2.4.1 RegExp ( pattern, flags ).
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let pattern = args.get(cx, 0);
    let flags = args.get(cx, 1);
    let pattern_is_regexp = is_regexp(cx, pattern)?;
    let new_target = if args.is_construct() {
        args.new_target
    } else {
        let active = Value::object(args.callee);
        if pattern_is_regexp
            && flags.is_undefined()
            && let Some(p_obj) = pattern.as_object()
        {
            let ctor_key = PropKey::Key(cx.agent.names.constructor);
            let pattern_ctor = cx.get(p_obj, ctor_key, pattern)?;
            if cx.same_value(active, pattern_ctor) {
                return Ok(pattern);
            }
        }
        active
    };
    let (p, f) = if let Some(p_obj) = pattern.as_object()
        && cx.agent.heap.kind(p_obj) == Kind::RegExp
    {
        let orig_p = cx.agent.heap.slot(p_obj, 1);
        let orig_f = if flags.is_undefined() {
            cx.agent.heap.slot(p_obj, 2)
        } else {
            flags
        };
        (orig_p, orig_f)
    } else if pattern_is_regexp {
        if let Some(p_obj) = pattern.as_object() {
            let source_key = cx.key("source");
            let p_val = cx.get(p_obj, source_key, pattern)?;
            cx.root(p_val);
            let f_val = if flags.is_undefined() {
                let flags_key = cx.key("flags");
                cx.get(p_obj, flags_key, pattern)?
            } else {
                flags
            };
            cx.root(f_val);
            (p_val, f_val)
        } else {
            (pattern, flags)
        }
    } else {
        (pattern, flags)
    };
    cx.root(p);
    cx.root(f);
    let obj = regexp_alloc(cx, new_target)?;
    regexp_initialize(cx, obj, p, f)
}

// ----- RegExp.escape (22.2.5.1 / ES2025) -----

fn is_syntax_char_or_slash(cp: u32) -> bool {
    matches!(
        cp,
        0x5E | 0x24 | 0x5C | 0x2E | 0x2A | 0x2B | 0x3F | 0x28 | 0x29 | 0x5B | 0x5D | 0x7B | 0x7D
            | 0x7C | 0x2F
    )
}

fn is_other_punctuator(cp: u32) -> bool {
    matches!(
        cp,
        0x2C | 0x2D | 0x3D | 0x3C | 0x3E | 0x23 | 0x26 | 0x21 | 0x25 | 0x3A | 0x3B | 0x40 | 0x7E
            | 0x27 | 0x60 | 0x22
    )
}

fn push_hex_escape(out: &mut Vec<u16>, cp: u32) {
    if cp <= 0xFF {
        out.extend(format!("\\x{cp:02x}").encode_utf16());
    } else {
        out.extend(format!("\\u{cp:04x}").encode_utf16());
    }
}

/// 22.2.5.1 RegExp.escape ( S ).
fn escape(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let Some(s) = args.get(cx, 0).as_string() else {
        return Err(cx.type_error("RegExp.escape requires a string argument"));
    };
    let units = cx.string_units(s);
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    let mut first = true;
    while i < units.len() {
        cx.tick()?;
        let u = units[i];
        let (cp, is_surrogate_pair) = if (0xD800..0xDC00).contains(&u)
            && let Some(&lo) = units.get(i + 1)
            && (0xDC00..0xE000).contains(&lo)
        {
            i += 2;
            (
                0x10000 + ((u32::from(u) - 0xD800) << 10) + (u32::from(lo) - 0xDC00),
                true,
            )
        } else {
            i += 1;
            (u32::from(u), false)
        };
        if first && matches!(cp, 0x30..=0x39 | 0x41..=0x5A | 0x61..=0x7A) {
            push_hex_escape(&mut out, cp);
        } else if is_syntax_char_or_slash(cp) {
            out.push(u16::from(b'\\'));
            out.push(cp as u16);
        } else if matches!(cp, 0x09..=0x0D) {
            out.push(u16::from(b'\\'));
            out.push(match cp {
                0x09 => u16::from(b't'),
                0x0A => u16::from(b'n'),
                0x0B => u16::from(b'v'),
                0x0C => u16::from(b'f'),
                _ => u16::from(b'r'),
            });
        } else if is_other_punctuator(cp)
            || (cp <= 0xFFFF && crate::numconv::is_js_whitespace(cp as u16))
            || (!is_surrogate_pair && (0xD800..=0xDFFF).contains(&cp))
        {
            push_hex_escape(&mut out, cp);
        } else if is_surrogate_pair {
            let v = cp - 0x10000;
            out.push((0xD800 + (v >> 10)) as u16);
            out.push((0xDC00 + (v & 0x3FF)) as u16);
        } else {
            out.push(cp as u16);
        }
        first = false;
    }
    Ok(cx.string_from_units(&out))
}

// ----- accessors -----

fn get_regex(cx: &Cx<'_>, obj: ObjRef) -> Option<Arc<Regex>> {
    if cx.agent.heap.kind(obj) != Kind::RegExp {
        return None;
    }
    let id = cx.agent.heap.slot(obj, 0).as_raw()?;
    cx.agent.heap.get_regexp(id)
}

fn flag_getter(cx: &mut Cx<'_>, this: Value, f: impl FnOnce(Flags) -> bool) -> JsResult<Value> {
    let Some(obj) = this.as_object() else {
        return Err(cx.type_error("RegExp.prototype flag getter called on non-object"));
    };
    if let Some(re) = get_regex(cx, obj) {
        return Ok(Value::boolean(f(re.flags())));
    }
    if obj == cx.intrinsic(Intrinsic::RegExpPrototype) {
        return Ok(Value::UNDEFINED);
    }
    Err(cx.type_error("RegExp.prototype flag getter called on incompatible receiver"))
}

fn get_has_indices(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    flag_getter(cx, this, |f| f.has_indices)
}
fn get_global(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    flag_getter(cx, this, |f| f.global)
}
fn get_ignore_case(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    flag_getter(cx, this, |f| f.ignore_case)
}
fn get_multiline(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    flag_getter(cx, this, |f| f.multiline)
}
fn get_dot_all(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    flag_getter(cx, this, |f| f.dot_all)
}
fn get_unicode(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    flag_getter(cx, this, |f| f.unicode)
}
fn get_unicode_sets(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    flag_getter(cx, this, |f| f.unicode_sets)
}
fn get_sticky(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    flag_getter(cx, this, |f| f.sticky)
}

/// 22.2.6.4 get RegExp.prototype.flags.
fn get_flags(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let Some(obj) = this.as_object() else {
        return Err(cx.type_error("RegExp.prototype.flags getter called on non-object"));
    };
    let table = [
        ("hasIndices", 'd'),
        ("global", 'g'),
        ("ignoreCase", 'i'),
        ("multiline", 'm'),
        ("dotAll", 's'),
        ("unicode", 'u'),
        ("unicodeSets", 'v'),
        ("sticky", 'y'),
    ];
    let mut out = String::with_capacity(8);
    for (prop, ch) in table {
        let key = cx.key(prop);
        let val = cx.get(obj, key, this)?;
        if cx.to_boolean(val) {
            out.push(ch);
        }
    }
    Ok(cx.string(&out))
}

/// 22.2.3.2.5 EscapeRegExpPattern ( P, F ).
fn escape_regexp_pattern(units: &[u16], unicode_sets: bool) -> Vec<u16> {
    if units.is_empty() {
        return "(?:)".encode_utf16().collect();
    }
    let mut out = Vec::with_capacity(units.len());
    let mut escaped = false;
    let mut class_depth: usize = 0;
    for &u in units {
        if escaped {
            escaped = false;
            match u {
                0x0A => out.push(u16::from(b'n')),
                0x0D => out.push(u16::from(b'r')),
                0x2028 => out.extend("u2028".encode_utf16()),
                0x2029 => out.extend("u2029".encode_utf16()),
                _ => out.push(u),
            }
            continue;
        }
        match u {
            0x5C => {
                escaped = true;
                out.push(0x5C);
            }
            0x5B => {
                if unicode_sets || class_depth == 0 {
                    class_depth += 1;
                }
                out.push(u);
            }
            0x5D => {
                class_depth = class_depth.saturating_sub(1);
                out.push(u);
            }
            0x2F if class_depth == 0 => {
                out.push(u16::from(b'\\'));
                out.push(0x2F);
            }
            0x0A => {
                out.push(u16::from(b'\\'));
                out.push(u16::from(b'n'));
            }
            0x0D => {
                out.push(u16::from(b'\\'));
                out.push(u16::from(b'r'));
            }
            0x2028 => out.extend("\\u2028".encode_utf16()),
            0x2029 => out.extend("\\u2029".encode_utf16()),
            _ => out.push(u),
        }
    }
    out
}

/// 22.2.6.12 get RegExp.prototype.source.
fn get_source(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let Some(obj) = this.as_object() else {
        return Err(cx.type_error("RegExp.prototype.source getter called on non-object"));
    };
    if let Some(re) = get_regex(cx, obj) {
        let src = cx.agent.heap.slot(obj, 1);
        let units = match src.as_string() {
            Some(s) => cx.string_units(s),
            None => Vec::new(),
        };
        let escaped = escape_regexp_pattern(&units, re.flags().unicode_sets);
        return Ok(cx.string_from_units(&escaped));
    }
    if obj == cx.intrinsic(Intrinsic::RegExpPrototype) {
        return Ok(cx.string("(?:)"));
    }
    Err(cx.type_error("RegExp.prototype.source getter called on incompatible receiver"))
}

// ----- exec, test, toString, compile -----

/// 22.2.7.2.1 AdvanceStringIndex ( S, index, unicode ).
pub(crate) fn advance_string_index(units: &[u16], index: usize, unicode: bool) -> usize {
    if !unicode || index + 1 >= units.len() {
        return index.saturating_add(1);
    }
    let first = units[index];
    if (0xD800..0xDC00).contains(&first) && (0xDC00..0xE000).contains(&units[index + 1]) {
        index + 2
    } else {
        index + 1
    }
}

/// 22.2.7.2 RegExpBuiltinExec ( R, S ).
fn regexp_builtin_exec(cx: &mut Cx<'_>, r: ObjRef, s: StrRef) -> JsResult<Value> {
    if get_regex(cx, r).is_none() {
        return Err(cx.type_error("Method RegExp.prototype.exec called on incompatible receiver"));
    }
    cx.root(Value::object(r));
    cx.root(Value::string(s));
    let last_index_key = cx.key("lastIndex");
    let last_index_val = cx.get_of(r, last_index_key)?;
    let last_index = cx.to_length(last_index_val)?;
    // Re-read the compiled RegExp and flags after ToLength(lastIndex), since
    // valueOf() may have called RegExp.prototype.compile() and updated them.
    let Some(regex) = get_regex(cx, r) else {
        return Err(cx.type_error("Method RegExp.prototype.exec called on incompatible receiver"));
    };
    let flags = regex.flags();
    let global_or_sticky = flags.global || flags.sticky;
    let start_index = if global_or_sticky { last_index } else { 0 };
    let units = cx.string_units(s);
    if start_index > units.len() as u64 {
        if global_or_sticky {
            cx.set_or_throw(r, last_index_key, Value::int(0))?;
        }
        return Ok(Value::NULL);
    }
    let Some(caps) = cx.exec_regexp_with_budget(&regex, &units, start_index as usize)? else {
        if global_or_sticky {
            cx.set_or_throw(r, last_index_key, Value::int(0))?;
        }
        return Ok(Value::NULL);
    };
    let (match_start, match_end) = caps.full_match();
    if global_or_sticky {
        cx.set_or_throw(r, last_index_key, Value::from_usize(match_end))?;
    }
    if let Some(legacy_realm) = cx.agent.heap.slot(r, 3).as_raw() {
        update_legacy_statics(cx, legacy_realm, s, &units, &caps, regex.group_count());
    }
    build_match_array(cx, &regex, s, &units, &caps, match_start)
}

fn build_match_array(
    cx: &mut Cx<'_>,
    regex: &Regex,
    input: StrRef,
    units: &[u16],
    caps: &Captures,
    match_start: usize,
) -> JsResult<Value> {
    let n = regex.group_count();
    let array = cx.new_array(n + 1);
    cx.root(Value::object(array));

    for i in 0..=n {
        let val = match caps.get(i) {
            Some((a, b)) => cx.string_from_units(&units[a..b]),
            None => Value::UNDEFINED,
        };
        cx.create_data_property_or_throw(array, PropKey::Index(i as u32), val)?;
    }
    let index_key = cx.key("index");
    cx.create_data_property_or_throw(array, index_key, Value::from_usize(match_start))?;
    let input_key = cx.key("input");
    cx.create_data_property_or_throw(array, input_key, Value::string(input))?;

    let group_names = regex.group_names();
    let groups_val = if group_names.is_empty() {
        Value::UNDEFINED
    } else {
        let groups = cx.new_object_with_proto(Value::NULL);
        cx.root(Value::object(groups));
        for (name, indices) in group_names {
            let mut val = Value::UNDEFINED;
            for &g in indices {
                if let Some((a, b)) = caps.get(g) {
                    val = cx.string_from_units(&units[a..b]);
                    break;
                }
            }
            let k = cx.key(name);
            cx.create_data_property_or_throw(groups, k, val)?;
        }
        Value::object(groups)
    };
    let groups_key = cx.key("groups");
    cx.create_data_property_or_throw(array, groups_key, groups_val)?;

    if regex.flags().has_indices {
        let indices = cx.new_array(n + 1);
        cx.root(Value::object(indices));
        for i in 0..=n {
            let pair = match caps.get(i) {
                Some((a, b)) => {
                    Value::object(cx.array_from(&[Value::from_usize(a), Value::from_usize(b)]))
                }
                None => Value::UNDEFINED,
            };
            cx.create_data_property_or_throw(indices, PropKey::Index(i as u32), pair)?;
        }
        let idx_groups_val = if group_names.is_empty() {
            Value::UNDEFINED
        } else {
            let ig = cx.new_object_with_proto(Value::NULL);
            cx.root(Value::object(ig));
            for (name, group_indices) in group_names {
                let mut pair = Value::UNDEFINED;
                for &g in group_indices {
                    if let Some((a, b)) = caps.get(g) {
                        pair = Value::object(
                            cx.array_from(&[Value::from_usize(a), Value::from_usize(b)]),
                        );
                        break;
                    }
                }
                let k = cx.key(name);
                cx.create_data_property_or_throw(ig, k, pair)?;
            }
            Value::object(ig)
        };
        cx.create_data_property_or_throw(indices, groups_key, idx_groups_val)?;
        let indices_key = cx.key("indices");
        cx.create_data_property_or_throw(array, indices_key, Value::object(indices))?;
    }

    Ok(Value::object(array))
}

/// 22.2.7.1 RegExpExec ( R, S ).
fn regexp_exec(cx: &mut Cx<'_>, r: ObjRef, s: StrRef) -> JsResult<Value> {
    let exec_key = cx.key("exec");
    let exec_fn = cx.get_of(r, exec_key)?;
    if cx.is_callable(exec_fn) {
        let result = cx.call(exec_fn, Value::object(r), &[Value::string(s)])?;
        if !result.is_object() && !result.is_null() {
            return Err(cx.type_error("RegExp exec method returned something other than an Object or null"));
        }
        return Ok(result);
    }
    regexp_builtin_exec(cx, r, s)
}

/// 22.2.6.2 RegExp.prototype.exec ( string ).
fn exec(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(r) = this.as_object() else {
        return Err(cx.type_error("Method RegExp.prototype.exec called on incompatible receiver"));
    };
    if cx.agent.heap.kind(r) != Kind::RegExp {
        return Err(cx.type_error("Method RegExp.prototype.exec called on incompatible receiver"));
    }
    let s = cx.to_string(args.get(cx, 0))?;
    regexp_builtin_exec(cx, r, s)
}

/// 22.2.6.15 RegExp.prototype.test ( S ).
fn test(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(r) = this.as_object() else {
        return Err(cx.type_error("Method RegExp.prototype.test called on non-object"));
    };
    let s = cx.to_string(args.get(cx, 0))?;
    let m = regexp_exec(cx, r, s)?;
    Ok(Value::boolean(!m.is_null()))
}

/// 22.2.6.16 RegExp.prototype.toString ( ).
fn to_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let Some(r) = this.as_object() else {
        return Err(cx.type_error("Method RegExp.prototype.toString called on non-object"));
    };
    let source_key = cx.key("source");
    let source_val = cx.get(r, source_key, this)?;
    let pattern = cx.to_string(source_val)?;
    cx.root(Value::string(pattern));
    let flags_key = cx.key("flags");
    let flags_val = cx.get(r, flags_key, this)?;
    let flags = cx.to_string(flags_val)?;
    let mut out = Vec::new();
    out.push(u16::from(b'/'));
    out.extend(cx.string_units(pattern));
    out.push(u16::from(b'/'));
    out.extend(cx.string_units(flags));
    Ok(cx.string_from_units(&out))
}

/// Annex B.2.4.1 RegExp.prototype.compile ( pattern, flags ).
fn compile_method(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(obj) = this.as_object() else {
        return Err(cx.type_error("Method RegExp.prototype.compile called on incompatible receiver"));
    };
    if cx.agent.heap.kind(obj) != Kind::RegExp
        || cx.agent.heap.slot(obj, 3).as_raw() != Some(cx.agent.realm)
    {
        return Err(cx.type_error("Method RegExp.prototype.compile called on incompatible receiver"));
    }
    let pattern = args.get(cx, 0);
    let flags = args.get(cx, 1);
    let (p, f) = if let Some(p_obj) = pattern.as_object()
        && cx.agent.heap.kind(p_obj) == Kind::RegExp
    {
        if !flags.is_undefined() {
            return Err(cx.type_error("Cannot supply flags when constructing one RegExp from another"));
        }
        (cx.agent.heap.slot(p_obj, 1), cx.agent.heap.slot(p_obj, 2))
    } else {
        (pattern, flags)
    };
    regexp_initialize(cx, obj, p, f)
}

// ----- Well-known symbol methods -----

/// Reads `Get(rx, "flags")` as string, returns `(global, unicode_or_v)`.
fn flags_str_contains(units: &[u16], ch: u8) -> bool {
    units.contains(&u16::from(ch))
}

/// 22.2.6.8 RegExp.prototype [ @@match ] ( string ).
fn sym_match(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(rx) = this.as_object() else {
        return Err(cx.type_error("RegExp.prototype[Symbol.match] called on non-object"));
    };
    let s = cx.to_string(args.get(cx, 0))?;
    cx.root(Value::string(s));
    let flags_key = cx.key("flags");
    let flags_val = cx.get(rx, flags_key, this)?;
    let flags_str = cx.to_string(flags_val)?;
    let flags_units = cx.string_units(flags_str);
    if !flags_str_contains(&flags_units, b'g') {
        return regexp_exec(cx, rx, s);
    }
    let full_unicode =
        flags_str_contains(&flags_units, b'u') || flags_str_contains(&flags_units, b'v');
    let last_index_key = cx.key("lastIndex");
    cx.set_or_throw(rx, last_index_key, Value::int(0))?;
    let a = cx.new_array(0);
    cx.root(Value::object(a));
    let s_units = cx.string_units(s);
    let mut n = 0u64;
    loop {
        cx.tick()?;
        let mark = cx.roots_mark();
        let result = regexp_exec(cx, rx, s)?;
        if result.is_null() {
            cx.reset_roots(mark);
            return Ok(if n == 0 {
                Value::NULL
            } else {
                Value::object(a)
            });
        }
        cx.root(result);
        let match_val = match result.as_object() {
            Some(obj) => cx.get(obj, PropKey::Index(0), result)?,
            None => Value::UNDEFINED,
        };
        let match_str = cx.to_string(match_val)?;
        let key = cx.index_key(n);
        cx.create_data_property_or_throw(a, key, Value::string(match_str))?;
        if cx.agent.heap.str_len(match_str) == 0 {
            let li = cx.get_of(rx, last_index_key)?;
            let this_index = cx.to_length(li)?;
            let next_index = if this_index > s_units.len() as u64 {
                this_index + 1
            } else {
                advance_string_index(&s_units, this_index as usize, full_unicode) as u64
            };
            cx.set_or_throw(rx, last_index_key, Value::number(next_index as f64))?;
        }
        cx.reset_roots(mark);
        n += 1;
    }
}

/// 22.2.6.9 RegExp.prototype [ @@matchAll ] ( string ).
fn sym_match_all(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(r) = this.as_object() else {
        return Err(cx.type_error("RegExp.prototype[Symbol.matchAll] called on non-object"));
    };
    let s = cx.to_string(args.get(cx, 0))?;
    cx.root(Value::string(s));
    let c = species_constructor(cx, r, Intrinsic::RegExp)?;
    cx.root(c);
    let flags_key = cx.key("flags");
    let flags_val = cx.get(r, flags_key, this)?;
    let flags_str = cx.to_string(flags_val)?;
    cx.root(Value::string(flags_str));
    let matcher_val = cx.construct(c, &[this, Value::string(flags_str)], c)?;
    let Some(matcher) = matcher_val.as_object() else {
        return Err(cx.type_error("RegExp species constructor did not return an object"));
    };
    cx.root(matcher_val);
    let last_index_key = cx.key("lastIndex");
    let li_val = cx.get(r, last_index_key, this)?;
    let last_index = cx.to_length(li_val)?;
    cx.set_or_throw(matcher, last_index_key, Value::number(last_index as f64))?;
    let flags_units = cx.string_units(flags_str);
    let global = flags_str_contains(&flags_units, b'g');
    let full_unicode =
        flags_str_contains(&flags_units, b'u') || flags_str_contains(&flags_units, b'v');
    let flag_bits = (i32::from(global)) | (i32::from(full_unicode) << 1);
    let proto = cx.intrinsic(Intrinsic::RegExpStringIteratorPrototype);
    let iter = cx.new_object_of(Kind::RegExpStringIterator, Value::object(proto), 4);
    let heap = &mut cx.agent.heap;
    heap.set_slot(iter, 0, matcher_val);
    heap.set_slot(iter, 1, Value::string(s));
    heap.set_slot(iter, 2, Value::int(flag_bits));
    heap.set_slot(iter, 3, Value::FALSE);
    Ok(Value::object(iter))
}

/// 22.2.9.2.1 %RegExpStringIteratorPrototype%.next ( ).
fn iterator_next(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let iter = match this.as_object() {
        Some(o) if cx.agent.heap.kind(o) == Kind::RegExpStringIterator => o,
        _ => return Err(cx.type_error("next method called on an incompatible receiver")),
    };
    if cx.agent.heap.slot(iter, 3) == Value::TRUE {
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    }
    let matcher_val = cx.agent.heap.slot(iter, 0);
    let s_val = cx.agent.heap.slot(iter, 1);
    let flag_bits = cx.agent.heap.slot(iter, 2).as_int().unwrap_or(0);
    let global = (flag_bits & 1) != 0;
    let full_unicode = (flag_bits & 2) != 0;
    let (Some(matcher), Some(s)) = (matcher_val.as_object(), s_val.as_string()) else {
        cx.agent.heap.set_slot(iter, 3, Value::TRUE);
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    };
    let m = regexp_exec(cx, matcher, s)?;
    if m.is_null() {
        cx.agent.heap.set_slot(iter, 3, Value::TRUE);
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    }
    cx.root(m);
    if global {
        let match_0 = match m.as_object() {
            Some(obj) => cx.get(obj, PropKey::Index(0), m)?,
            None => Value::UNDEFINED,
        };
        let match_str = cx.to_string(match_0)?;
        if cx.agent.heap.str_len(match_str) == 0 {
            let last_index_key = cx.key("lastIndex");
            let li_val = cx.get_of(matcher, last_index_key)?;
            let this_index = cx.to_length(li_val)?;
            let s_units = cx.string_units(s);
            let next_index = if this_index > s_units.len() as u64 {
                this_index + 1
            } else {
                advance_string_index(&s_units, this_index as usize, full_unicode) as u64
            };
            cx.set_or_throw(matcher, last_index_key, Value::number(next_index as f64))?;
        }
        Ok(iter_result(cx, m, false))
    } else {
        cx.agent.heap.set_slot(iter, 3, Value::TRUE);
        Ok(iter_result(cx, m, false))
    }
}

/// Appends `slice` to `out`, enforcing `max_string_length`, `heap_bytes`, and `try_reserve`.
pub(crate) fn append_units(cx: &mut Cx<'_>, out: &mut Vec<u16>, slice: &[u16]) -> JsResult<()> {
    let limit = cx.agent.limits.max_string_length as usize;
    let Some(new_len) = out.len().checked_add(slice.len()) else {
        return Err(cx.range_error("Invalid string length"));
    };
    if new_len > limit {
        return Err(cx.range_error("Invalid string length"));
    }
    if new_len.saturating_mul(2) > cx.agent.limits.heap_bytes
        || out.try_reserve(slice.len()).is_err()
    {
        return Err(cx.terminate(crate::Termination::OutOfMemory));
    }
    out.extend_from_slice(slice);
    Ok(())
}

/// 22.1.3.18.1 GetSubstitution ( matched, str, position, captures, namedCaptures, replacementTemplate ).
pub(crate) fn get_substitution(
    cx: &mut Cx<'_>,
    matched: &[u16],
    str_units: &[u16],
    position: usize,
    captures: &[Option<StrRef>],
    named_captures: Value,
    template: &[u16],
) -> JsResult<Vec<u16>> {
    let tail_pos = position + matched.len();
    let m = captures.len();
    let mut out = Vec::new();
    if out.try_reserve(template.len().min(4096)).is_err() {
        return Err(cx.terminate(crate::Termination::OutOfMemory));
    }
    let mut i = 0;
    while i < template.len() {
        cx.tick()?;
        let u = template[i];
        if u != u16::from(b'$') || i + 1 >= template.len() {
            append_units(cx, &mut out, &[u])?;
            i += 1;
            continue;
        }
        let next = template[i + 1];
        match next {
            0x24 => {
                // $$
                append_units(cx, &mut out, &[0x24])?;
                i += 2;
            }
            0x26 => {
                // $&
                append_units(cx, &mut out, matched)?;
                i += 2;
            }
            0x60 => {
                // $`
                append_units(cx, &mut out, &str_units[..position])?;
                i += 2;
            }
            0x27 => {
                // $'
                if tail_pos <= str_units.len() {
                    append_units(cx, &mut out, &str_units[tail_pos..])?;
                }
                i += 2;
            }
            0x3C => {
                // $<name>
                if named_captures.is_undefined() {
                    append_units(cx, &mut out, &[0x24, 0x3C])?;
                    i += 2;
                } else if let Some(rel_gt) = template[i + 2..].iter().position(|&c| c == 0x3E) {
                    let group_name = &template[i + 2..i + 2 + rel_gt];
                    if let Some(nc_obj) = named_captures.as_object() {
                        let name_val = cx.string_from_units(group_name);
                        let key = match name_val.as_string() {
                            Some(ns) => cx.agent.heap.string_key(ns),
                            None => PropKey::Key(cx.agent.names.empty),
                        };
                        let cap = cx.get(nc_obj, key, named_captures)?;
                        if !cap.is_undefined() {
                            let s = cx.to_string(cap)?;
                            let units = cx.string_units(s);
                            append_units(cx, &mut out, &units)?;
                        }
                    }
                    i = i + 2 + rel_gt + 1;
                } else {
                    append_units(cx, &mut out, &[0x24, 0x3C])?;
                    i += 2;
                }
            }
            0x30..=0x39 => {
                let d1 = (next - 0x30) as usize;
                let mut matched_group: Option<(usize, usize)> = None;
                if let Some(&third) = template.get(i + 2)
                    && (0x30..=0x39).contains(&third)
                {
                    let n2 = d1 * 10 + (third - 0x30) as usize;
                    if n2 >= 1 && n2 <= m {
                        matched_group = Some((n2, 3));
                    }
                }
                if matched_group.is_none() && d1 >= 1 && d1 <= m {
                    matched_group = Some((d1, 2));
                }
                if let Some((idx, advance)) = matched_group {
                    if let Some(cap_str) = captures[idx - 1] {
                        let units = cx.string_units(cap_str);
                        append_units(cx, &mut out, &units)?;
                    }
                    i += advance;
                } else {
                    append_units(cx, &mut out, &[0x24])?;
                    i += 1;
                }
            }
            _ => {
                append_units(cx, &mut out, &[0x24])?;
                i += 1;
            }
        }
    }
    Ok(out)
}

/// 22.2.6.10 RegExp.prototype [ @@replace ] ( string, replaceValue ).
fn sym_replace(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(rx) = this.as_object() else {
        return Err(cx.type_error("RegExp.prototype[Symbol.replace] called on non-object"));
    };
    let s = cx.to_string(args.get(cx, 0))?;
    cx.root(Value::string(s));
    let s_units = cx.string_units(s);
    let replace_value = args.get(cx, 1);
    let functional = cx.is_callable(replace_value);
    let template_units: Vec<u16> = if functional {
        Vec::new()
    } else {
        let r = cx.to_string(replace_value)?;
        cx.string_units(r)
    };
    let flags_key = cx.key("flags");
    let flags_val = cx.get(rx, flags_key, this)?;
    let flags_str = cx.to_string(flags_val)?;
    let flags_units = cx.string_units(flags_str);
    let global = flags_str_contains(&flags_units, b'g');
    let full_unicode = if global {
        let last_index_key = cx.key("lastIndex");
        cx.set_or_throw(rx, last_index_key, Value::int(0))?;
        flags_str_contains(&flags_units, b'u') || flags_str_contains(&flags_units, b'v')
    } else {
        false
    };
    // Collect match results in a heap List so every result object stays rooted.
    let results_list = cx.new_list(&[]);
    cx.root(Value::object(results_list));
    let last_index_key = cx.key("lastIndex");
    loop {
        cx.tick()?;
        let mark = cx.roots_mark();
        let result = regexp_exec(cx, rx, s)?;
        if result.is_null() {
            cx.reset_roots(mark);
            break;
        }
        cx.root(result);
        {
            let heap = &mut cx.agent.heap;
            let li = heap.idx(results_list);
            let len = heap.dense_len(li);
            if !heap.dense_set(li, len, result) {
                return Err(cx.terminate(crate::Termination::OutOfMemory));
            }
        }
        if !global {
            cx.reset_roots(mark);
            break;
        }
        let m0 = match result.as_object() {
            Some(obj) => cx.get(obj, PropKey::Index(0), result)?,
            None => Value::UNDEFINED,
        };
        let match_str = cx.to_string(m0)?;
        if cx.agent.heap.str_len(match_str) == 0 {
            let li = cx.get_of(rx, last_index_key)?;
            let this_index = cx.to_length(li)?;
            let next_index = if this_index > s_units.len() as u64 {
                this_index + 1
            } else {
                advance_string_index(&s_units, this_index as usize, full_unicode) as u64
            };
            cx.set_or_throw(rx, last_index_key, Value::number(next_index as f64))?;
        }
        cx.reset_roots(mark);
    }

    let mut accumulated: Vec<u16> = Vec::new();
    let mut next_source_pos: usize = 0;
    let index_key = cx.key("index");
    let groups_key = cx.key("groups");
    let count = {
        let heap = &cx.agent.heap;
        heap.dense_len(heap.idx(results_list))
    };
    for ri in 0..count {
        cx.tick()?;
        let mark = cx.roots_mark();
        let result = {
            let heap = &cx.agent.heap;
            heap.dense_get(heap.idx(results_list), ri)
        };
        let Some(res_obj) = result.as_object() else {
            cx.reset_roots(mark);
            continue;
        };
        let result_len = cx.length_of(res_obj)?;
        let n_captures = result_len.saturating_sub(1);
        let m0 = cx.get(res_obj, PropKey::Index(0), result)?;
        let matched_str = cx.to_string(m0)?;
        cx.root(Value::string(matched_str));
        let matched_units = cx.string_units(matched_str);
        let idx_val = cx.get(res_obj, index_key, result)?;
        let pos_num = cx.to_integer_or_infinity(idx_val)?;
        let position = pos_num.clamp(0.0, s_units.len() as f64) as usize;
        let mut captures: Vec<Option<StrRef>> =
            Vec::with_capacity((n_captures as usize).min(64));
        for n in 1..=n_captures {
            cx.tick()?;
            let key = cx.index_key(n);
            let cap_val = cx.get(res_obj, key, result)?;
            if captures.len() * std::mem::size_of::<Option<StrRef>>() > cx.agent.limits.heap_bytes
                || captures.try_reserve(1).is_err()
            {
                return Err(cx.terminate(crate::Termination::OutOfMemory));
            }
            if cap_val.is_undefined() {
                captures.push(None);
            } else {
                let cs = cx.to_string(cap_val)?;
                cx.root(Value::string(cs));
                captures.push(Some(cs));
            }
        }
        let mut named_captures = cx.get(res_obj, groups_key, result)?;
        cx.root(named_captures);
        let replacement_units: Vec<u16> = if functional {
            if captures.len() + 4 > cx.agent.limits.max_registers {
                return Err(cx.range_error("Maximum call stack size exceeded"));
            }
            let mut call_args = Vec::new();
            if call_args.try_reserve(captures.len() + 4).is_err() {
                return Err(cx.terminate(crate::Termination::OutOfMemory));
            }
            call_args.push(Value::string(matched_str));
            for cap in &captures {
                call_args.push(match cap {
                    Some(cs) => Value::string(*cs),
                    None => Value::UNDEFINED,
                });
            }
            call_args.push(Value::from_usize(position));
            call_args.push(Value::string(s));
            if !named_captures.is_undefined() {
                call_args.push(named_captures);
            }
            let ret = cx.call(replace_value, Value::UNDEFINED, &call_args)?;
            let rs = cx.to_string(ret)?;
            cx.string_units(rs)
        } else {
            if !named_captures.is_undefined() {
                let nc_obj = cx.to_object(named_captures)?;
                named_captures = Value::object(nc_obj);
                cx.root(named_captures);
            }
            get_substitution(
                cx,
                &matched_units,
                &s_units,
                position,
                &captures,
                named_captures,
                &template_units,
            )?
        };
        if position >= next_source_pos {
            append_units(cx, &mut accumulated, &s_units[next_source_pos..position])?;
            append_units(cx, &mut accumulated, &replacement_units)?;
            next_source_pos = position + matched_units.len();
        }
        cx.reset_roots(mark);
    }
    if next_source_pos < s_units.len() {
        append_units(cx, &mut accumulated, &s_units[next_source_pos..])?;
    }
    Ok(cx.string_from_units(&accumulated))
}

/// 22.2.6.11 RegExp.prototype [ @@search ] ( string ).
fn sym_search(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(rx) = this.as_object() else {
        return Err(cx.type_error("RegExp.prototype[Symbol.search] called on non-object"));
    };
    let s = cx.to_string(args.get(cx, 0))?;
    cx.root(Value::string(s));
    let last_index_key = cx.key("lastIndex");
    let prev_last_index = cx.get(rx, last_index_key, this)?;
    cx.root(prev_last_index);
    if !cx.same_value(prev_last_index, Value::int(0)) {
        cx.set_or_throw(rx, last_index_key, Value::int(0))?;
    }
    let result = regexp_exec(cx, rx, s)?;
    cx.root(result);
    let current_last_index = cx.get(rx, last_index_key, this)?;
    if !cx.same_value(current_last_index, prev_last_index) {
        cx.set_or_throw(rx, last_index_key, prev_last_index)?;
    }
    if result.is_null() {
        return Ok(Value::int(-1));
    }
    let index_key = cx.key("index");
    match result.as_object() {
        Some(obj) => cx.get(obj, index_key, result),
        None => Ok(Value::UNDEFINED),
    }
}

/// 22.2.6.13 RegExp.prototype [ @@split ] ( string, limit ).
fn sym_split(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(rx) = this.as_object() else {
        return Err(cx.type_error("RegExp.prototype[Symbol.split] called on non-object"));
    };
    let s = cx.to_string(args.get(cx, 0))?;
    cx.root(Value::string(s));
    let c = species_constructor(cx, rx, Intrinsic::RegExp)?;
    cx.root(c);
    let flags_key = cx.key("flags");
    let flags_val = cx.get(rx, flags_key, this)?;
    let flags_str = cx.to_string(flags_val)?;
    let flags_units = cx.string_units(flags_str);
    let unicode_matching =
        flags_str_contains(&flags_units, b'u') || flags_str_contains(&flags_units, b'v');
    let new_flags = if flags_str_contains(&flags_units, b'y') {
        Value::string(flags_str)
    } else {
        let mut nf = flags_units;
        nf.push(u16::from(b'y'));
        cx.string_from_units(&nf)
    };
    cx.root(new_flags);
    let splitter_val = cx.construct(c, &[this, new_flags], c)?;
    let Some(splitter) = splitter_val.as_object() else {
        return Err(cx.type_error("RegExp species constructor did not return an object"));
    };
    cx.root(splitter_val);
    let a = cx.new_array(0);
    cx.root(Value::object(a));
    let mut length_a: u32 = 0;
    let limit_arg = args.get(cx, 1);
    let lim = if limit_arg.is_undefined() {
        u32::MAX
    } else {
        cx.to_uint32(limit_arg)?
    };
    if lim == 0 {
        return Ok(Value::object(a));
    }
    let s_units = cx.string_units(s);
    let size = s_units.len();
    if size == 0 {
        let z = regexp_exec(cx, splitter, s)?;
        if !z.is_null() {
            return Ok(Value::object(a));
        }
        cx.create_data_property_or_throw(a, PropKey::Index(0), Value::string(s))?;
        return Ok(Value::object(a));
    }
    let last_index_key = cx.key("lastIndex");
    let mut p: usize = 0;
    let mut q: usize = 0;
    while q < size {
        cx.tick()?;
        let mark = cx.roots_mark();
        cx.set_or_throw(splitter, last_index_key, Value::from_usize(q))?;
        let z = regexp_exec(cx, splitter, s)?;
        if z.is_null() {
            q = advance_string_index(&s_units, q, unicode_matching);
            cx.reset_roots(mark);
            continue;
        }
        cx.root(z);
        let li_val = cx.get_of(splitter, last_index_key)?;
        let e = cx.to_length(li_val)?;
        let e = (e as usize).min(size);
        if e == p {
            q = advance_string_index(&s_units, q, unicode_matching);
            cx.reset_roots(mark);
            continue;
        }
        let t = cx.string_from_units(&s_units[p..q]);
        cx.create_data_property_or_throw(a, PropKey::Index(length_a), t)?;
        length_a += 1;
        if length_a == lim {
            cx.reset_roots(mark);
            return Ok(Value::object(a));
        }
        p = e;
        if let Some(z_obj) = z.as_object() {
            let num_captures = cx.length_of(z_obj)?.saturating_sub(1);
            for i in 1..=num_captures {
                cx.tick()?;
                let key = cx.index_key(i);
                let next_cap = cx.get(z_obj, key, z)?;
                cx.create_data_property_or_throw(a, PropKey::Index(length_a), next_cap)?;
                length_a += 1;
                if length_a == lim {
                    cx.reset_roots(mark);
                    return Ok(Value::object(a));
                }
            }
        }
        q = p;
        cx.reset_roots(mark);
    }
    let t = cx.string_from_units(&s_units[p..size]);
    cx.create_data_property_or_throw(a, PropKey::Index(length_a), t)?;
    Ok(Value::object(a))
}
