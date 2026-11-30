//! `BigInt` and `BigInt.prototype` (ECMA-262 21.2), built on `feather-bigint`.

use super::{define_tag, wrapped};
use crate::heap::Kind;
use crate::value::{BigRef, Value};
use crate::vm::convert::Hint;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use feather_bigint::BigInt;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("BigInt", 1, construct);
static STATICS: &[NativeSpec] = &[
    NativeSpec::function("asIntN", 2, as_int_n),
    NativeSpec::function("asUintN", 2, as_uint_n),
];
static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("toLocaleString", 0, to_locale_string),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("valueOf", 0, value_of),
];

pub(super) fn create(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::BigIntPrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::BigInt, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_functions(proto, PROTOTYPE);
    define_tag(cx, proto, "BigInt");
}

/// 21.2.1.1 BigInt ( value ).
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if args.is_construct() {
        return Err(cx.type_error("BigInt is not a constructor"));
    }
    let prim = cx.to_primitive(args.get(cx, 0), Hint::Number)?;
    if let Some(n) = prim.as_number() {
        let bi = BigInt::from_f64(n).map_err(|e| cx.bigint_error(e))?;
        return Ok(cx.alloc_bigint(bi));
    }
    Ok(Value::bigint(cx.to_bigint(prim)?))
}

/// 21.2.2.1 BigInt.asIntN ( bits, bigint ).
fn as_int_n(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let bits = cx.to_index(args.get(cx, 0))?;
    let bi = cx.to_bigint(args.get(cx, 1))?;
    let res = cx
        .agent
        .heap
        .bigint(bi)
        .as_int_n(bits)
        .map_err(|e| cx.bigint_error(e))?;
    Ok(cx.alloc_bigint(res))
}

/// 21.2.2.2 BigInt.asUintN ( bits, bigint ).
fn as_uint_n(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let bits = cx.to_index(args.get(cx, 0))?;
    let bi = cx.to_bigint(args.get(cx, 1))?;
    let res = cx
        .agent
        .heap
        .bigint(bi)
        .as_uint_n(bits)
        .map_err(|e| cx.bigint_error(e))?;
    Ok(cx.alloc_bigint(res))
}

fn this_bigint_value(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<BigRef> {
    if let Some(b) = this.as_bigint() {
        return Ok(b);
    }
    match wrapped(cx, this, Kind::BigIntObj).and_then(|v| v.as_bigint()) {
        Some(b) => Ok(b),
        None => Err(cx.type_error(&format!(
            "BigInt.prototype.{method} requires that 'this' be a BigInt"
        ))),
    }
}

/// 21.2.3.3 BigInt.prototype.toString ( [ radix ] ).
fn to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let b = this_bigint_value(cx, this, "toString")?;
    let radix = args.get(cx, 0);
    let r = if radix.is_undefined() {
        10.0
    } else {
        cx.to_integer_or_infinity(radix)?
    };
    if !(2.0..=36.0).contains(&r) {
        return Err(cx.range_error("toString() radix argument must be between 2 and 36"));
    }
    let text = cx
        .agent
        .heap
        .bigint(b)
        .to_string_radix(r as u32)
        .map_err(|e| cx.bigint_error(e))?;
    Ok(cx.string(&text))
}

/// 21.2.3.2 BigInt.prototype.toLocaleString ( [ reserved1 [ , reserved2 ] ] ).
fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let b = this_bigint_value(cx, this, "toLocaleString")?;
    cx.root(Value::bigint(b));
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    super::intl::number_format::to_locale_string(cx, Value::bigint(b), locales, options)
}

/// 21.2.3.4 BigInt.prototype.valueOf ( ).
fn value_of(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::bigint(this_bigint_value(cx, this, "valueOf")?))
}
