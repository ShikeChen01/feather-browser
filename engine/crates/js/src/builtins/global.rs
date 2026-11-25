//! The function properties of the global object (19.2).

use crate::numconv;
use crate::value::Value;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static EVAL: NativeSpec = NativeSpec::function("eval", 1, eval);
static IS_NAN: NativeSpec = NativeSpec::function("isNaN", 1, is_nan);
static IS_FINITE: NativeSpec = NativeSpec::function("isFinite", 1, is_finite);
static PARSE_INT: NativeSpec = NativeSpec::function("parseInt", 2, parse_int);
static PARSE_FLOAT: NativeSpec = NativeSpec::function("parseFloat", 1, parse_float);

pub(super) fn create(cx: &mut Cx<'_>) {
    let table = [
        (Intrinsic::Eval, &EVAL),
        (Intrinsic::IsNaN, &IS_NAN),
        (Intrinsic::IsFinite, &IS_FINITE),
        (Intrinsic::ParseInt, &PARSE_INT),
        (Intrinsic::ParseFloat, &PARSE_FLOAT),
    ];
    for (id, spec) in table {
        let function = cx.native_function(spec);
        cx.set_intrinsic(id, function);
    }
}

/// 19.2.1 eval ( x ), called indirectly. (A direct call is performed by
/// the interpreter.)
fn eval(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let x = args.get(cx, 0);
    match x.as_string() {
        Some(source) => cx.indirect_eval(source),
        None => Ok(x),
    }
}

fn is_nan(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let n = cx.to_number(args.get(cx, 0))?;
    Ok(Value::boolean(n.is_nan()))
}

fn is_finite(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let n = cx.to_number(args.get(cx, 0))?;
    Ok(Value::boolean(n.is_finite()))
}

pub(super) fn parse_int(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let s = cx.to_string(args.get(cx, 0))?;
    cx.root(Value::string(s));
    let radix = cx.to_int32(args.get(cx, 1))?;
    let units = cx.string_units(s);
    Ok(Value::number(numconv::parse_int(&units, radix)))
}

pub(super) fn parse_float(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let s = cx.to_string(args.get(cx, 0))?;
    let units = cx.string_units(s);
    Ok(Value::number(numconv::parse_float(&units)))
}
