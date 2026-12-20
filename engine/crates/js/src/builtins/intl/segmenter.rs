//! `Intl.Segmenter` (ECMA-402 19), its `Segments` objects and their
//! iterators. A `Segments` object segments its string once (ICU's break
//! iterator over the UTF-16 text) and shares the boundaries with its
//! iterators.

use super::{
    OptValue, canonicalize_locale_list, get_options_object, get_string_option, icu_error,
    incompatible, install, new_service, options_object, resolve_locale, slot, state, state_mut,
    supported_locales_of,
};
use crate::builtins::{define_tag, iter_result};
use crate::heap::WellKnown;
use crate::heap::shape::ATTR_HIDDEN;
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use feather_icu::{Granularity, Segmenter};
use std::sync::Arc;

struct SegmenterState {
    locale: String,
    granularity: &'static str,
    icu: Segmenter,
}

/// The boundaries of one string: `(start, end, rule status)`.
struct SegmentData {
    units: Vec<u16>,
    segments: Vec<(usize, usize, i32)>,
    word: bool,
}

/// A `Segments` object: slot 0 is the string.
struct SegmentsState {
    data: Arc<SegmentData>,
}

/// A segment iterator: slot 0 is the string.
struct SegmentIteratorState {
    data: Arc<SegmentData>,
    next: usize,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Segmenter", 0, construct);
static STATICS: &[NativeSpec] = &[NativeSpec::function("supportedLocalesOf", 1, supported)];
static METHODS: &[NativeSpec] = &[
    NativeSpec::function("resolvedOptions", 0, resolved_options),
    NativeSpec::function("segment", 1, segment),
];
static SEGMENTS_METHODS: &[NativeSpec] = &[NativeSpec::function("containing", 1, containing)];
static SEGMENTS_ITERATOR: NativeSpec = NativeSpec::function("[Symbol.iterator]", 0, segments_iterator);
static ITERATOR_METHODS: &[NativeSpec] = &[NativeSpec::function("next", 0, iterator_next)];

pub(super) fn create(cx: &mut Cx<'_>, intl: ObjRef) {
    install(
        cx,
        intl,
        &CONSTRUCTOR,
        Intrinsic::IntlSegmenter,
        Intrinsic::IntlSegmenterPrototype,
        "Intl.Segmenter",
        STATICS,
        METHODS,
    );
    let segments = cx.new_object();
    cx.set_intrinsic(Intrinsic::IntlSegmentsPrototype, segments);
    cx.define_functions(segments, SEGMENTS_METHODS);
    let f = cx.native_function(&SEGMENTS_ITERATOR);
    cx.define_direct(segments, WellKnown::Iterator.key(), Value::object(f), ATTR_HIDDEN);
    let iterator_proto = cx.intrinsic(Intrinsic::IteratorPrototype);
    let iterator = cx.new_object_with_proto(Value::object(iterator_proto));
    cx.set_intrinsic(Intrinsic::IntlSegmentIteratorPrototype, iterator);
    cx.define_functions(iterator, ITERATOR_METHODS);
    define_tag(cx, iterator, "Segmenter String Iterator");
}

fn supported(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    supported_locales_of(cx, &args)
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor Intl.Segmenter requires 'new'"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::IntlSegmenterPrototype)?;
    cx.root(Value::object(proto));
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let requested = canonicalize_locale_list(cx, locales)?;
    let options = get_options_object(cx, options)?;
    get_string_option(cx, options, "localeMatcher", &["lookup", "best fit"], Some("best fit"))?;
    let resolved = resolve_locale(cx, &requested, &[], &[], &|_, _| Vec::new());
    let granularity = get_string_option(
        cx,
        options,
        "granularity",
        &["grapheme", "word", "sentence"],
        Some("grapheme"),
    )?;
    let (granularity, icu_granularity) = match granularity.as_deref() {
        Some("word") => ("word", Granularity::Word),
        Some("sentence") => ("sentence", Granularity::Sentence),
        _ => ("grapheme", Granularity::Grapheme),
    };
    let icu = match Segmenter::new(&resolved.data_locale, icu_granularity) {
        Ok(icu) => icu,
        Err(e) => return Err(icu_error(cx, e)),
    };
    let state_value = SegmenterState {
        locale: resolved.locale,
        granularity,
        icu,
    };
    Ok(Value::object(new_service(cx, proto, state_value, 0)))
}

fn resolved_options(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let Some(s) = state::<SegmenterState>(cx, this) else {
        return Err(incompatible(cx, "Intl.Segmenter.prototype.resolvedOptions"));
    };
    let entries = [
        ("locale", OptValue::Str(s.locale.clone())),
        ("granularity", OptValue::Str(s.granularity.to_string())),
    ];
    options_object(cx, &entries)
}

fn segment(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if state::<SegmenterState>(cx, this).is_none() {
        return Err(incompatible(cx, "Intl.Segmenter.prototype.segment"));
    }
    let input = args.get(cx, 0);
    let string = cx.to_string(input)?;
    cx.root(Value::string(string));
    let units = cx.string_units(string);
    let result = match state::<SegmenterState>(cx, this) {
        Some(s) => s
            .icu
            .segment_utf16(&units)
            .map(|segments| (segments, s.granularity == "word")),
        None => return Err(incompatible(cx, "Intl.Segmenter.prototype.segment")),
    };
    let (segments, word) = result.map_err(|e| icu_error(cx, e))?;
    let bytes = segments.len() * std::mem::size_of::<(usize, usize, i32)>() + units.len() * 2;
    let data = Arc::new(SegmentData {
        units,
        segments,
        word,
    });
    let proto = cx.intrinsic(Intrinsic::IntlSegmentsPrototype);
    let object = cx.agent.heap.alloc_intl(
        Value::object(proto),
        1,
        Box::new(SegmentsState { data }),
        bytes,
    );
    super::set_slot(cx, object, 0, Value::string(string));
    Ok(Value::object(object))
}

/// CreateSegmentDataObject (19.7.1) for segment `index` of `data`.
fn segment_data_object(
    cx: &mut Cx<'_>,
    string: Value,
    data: &SegmentData,
    index: usize,
) -> JsResult<Value> {
    let (start, end, status) = data.segments[index];
    let piece = cx.string_from_units(data.units.get(start..end).unwrap_or(&[]));
    cx.root(piece);
    let object = cx.new_object();
    cx.root(Value::object(object));
    let key = cx.key("segment");
    cx.create_data_property_or_throw(object, key, piece)?;
    let key = cx.key("index");
    cx.create_data_property_or_throw(object, key, Value::from_usize(start))?;
    let key = cx.key("input");
    cx.create_data_property_or_throw(object, key, string)?;
    if data.word {
        let key = cx.key("isWordLike");
        cx.create_data_property_or_throw(object, key, Value::boolean(status >= 100))?;
    }
    Ok(Value::object(object))
}

fn containing(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(data) = state::<SegmentsState>(cx, this).map(|s| s.data.clone()) else {
        return Err(incompatible(cx, "%Segments.prototype%.containing"));
    };
    let Some(object) = this.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let string = slot(cx, object, 0);
    let index = args.get(cx, 0);
    let n = cx.to_number(index)?;
    let n = crate::value::to_integer_or_infinity(n);
    if n < 0.0 || n >= data.units.len() as f64 {
        return Ok(Value::UNDEFINED);
    }
    let n = n as usize;
    let found = data.segments.partition_point(|&(_, end, _)| end <= n);
    if found >= data.segments.len() || data.segments[found].0 > n {
        return Ok(Value::UNDEFINED);
    }
    segment_data_object(cx, string, &data, found)
}

fn segments_iterator(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let Some(data) = state::<SegmentsState>(cx, this).map(|s| s.data.clone()) else {
        return Err(incompatible(cx, "%Segments.prototype%[@@iterator]"));
    };
    let Some(object) = this.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let string = slot(cx, object, 0);
    let proto = cx.intrinsic(Intrinsic::IntlSegmentIteratorPrototype);
    let iterator = new_service(cx, proto, SegmentIteratorState { data, next: 0 }, 1);
    super::set_slot(cx, iterator, 0, string);
    Ok(Value::object(iterator))
}

fn iterator_next(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let Some((data, next)) =
        state::<SegmentIteratorState>(cx, this).map(|s| (s.data.clone(), s.next))
    else {
        return Err(incompatible(cx, "%SegmentIterator.prototype%.next"));
    };
    let Some(object) = this.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    if next >= data.segments.len() {
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    }
    if let Some(s) = state_mut::<SegmentIteratorState>(cx, this) {
        s.next = next + 1;
    }
    let string = slot(cx, object, 0);
    let value = segment_data_object(cx, string, &data, next)?;
    cx.root(value);
    Ok(iter_result(cx, value, false))
}
