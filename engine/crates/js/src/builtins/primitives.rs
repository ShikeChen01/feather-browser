//! `Number`, `Boolean`, `Symbol` and `Reflect`.

use super::{define_tag, wrapped};
use crate::heap::shape::{ATTR_CONFIGURABLE, ATTR_HIDDEN};
use crate::heap::{Kind, PropKey, WELL_KNOWN_SYMBOLS, WellKnown};
use crate::numconv;
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

/// The description of a symbol as `Symbol(description)`.
pub(super) fn symbol_descriptive_string(cx: &mut Cx<'_>, symbol: Value) -> Value {
    let mut units: Vec<u16> = "Symbol(".encode_utf16().collect();
    if let Some(sym) = symbol.as_symbol()
        && let Some(d) = cx.agent.heap.symbol_description(sym).as_string()
    {
        units.extend(cx.string_units(d));
    }
    units.push(u16::from(b')'));
    cx.string_from_units(&units)
}

// ===== Number =====

static NUMBER: NativeSpec = NativeSpec::constructor("Number", 1, number_construct);
static NUMBER_STATICS: &[NativeSpec] = &[
    NativeSpec::function("isFinite", 1, number_is_finite),
    NativeSpec::function("isInteger", 1, number_is_integer),
    NativeSpec::function("isNaN", 1, number_is_nan),
    NativeSpec::function("isSafeInteger", 1, number_is_safe_integer),
];
static NUMBER_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("toExponential", 1, to_exponential),
    NativeSpec::function("toFixed", 1, to_fixed),
    NativeSpec::function("toLocaleString", 0, number_to_locale_string),
    NativeSpec::function("toPrecision", 1, to_precision),
    NativeSpec::function("toString", 1, number_to_string),
    NativeSpec::function("valueOf", 0, number_value_of),
];

pub(super) fn create_number(cx: &mut Cx<'_>) {
    let object_proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    let proto = cx.new_wrapper(Kind::NumberObj, Value::object(object_proto), Value::int(0));
    cx.set_intrinsic(Intrinsic::NumberPrototype, proto);
    let constructor = cx.make_constructor(&NUMBER, proto);
    cx.set_intrinsic(Intrinsic::Number, constructor);
    cx.define_functions(constructor, NUMBER_STATICS);
    cx.define_functions(proto, NUMBER_PROTOTYPE);
    let constants = [
        ("EPSILON", f64::EPSILON),
        ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
        ("MAX_VALUE", f64::MAX),
        ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
        ("MIN_VALUE", 5e-324),
        ("NaN", f64::NAN),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("POSITIVE_INFINITY", f64::INFINITY),
    ];
    for (name, value) in constants {
        cx.define_value(constructor, name, Value::number(value), 0);
    }
    // The same function objects as the globals.
    let parse_float = cx.intrinsic(Intrinsic::ParseFloat);
    cx.define_value(
        constructor,
        "parseFloat",
        Value::object(parse_float),
        ATTR_HIDDEN,
    );
    let parse_int = cx.intrinsic(Intrinsic::ParseInt);
    cx.define_value(
        constructor,
        "parseInt",
        Value::object(parse_int),
        ATTR_HIDDEN,
    );
}

fn number_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let value = if args.is_empty() {
        Value::int(0)
    } else {
        let prim = cx.to_numeric(args.get(cx, 0))?;
        if let Some(b) = prim.as_bigint() {
            Value::number(cx.agent.heap.bigint(b).to_f64())
        } else {
            prim
        }
    };
    if !args.is_construct() {
        return Ok(value);
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::NumberPrototype)?;
    Ok(Value::object(cx.new_wrapper(
        Kind::NumberObj,
        Value::object(proto),
        value,
    )))
}

fn this_number_value(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<f64> {
    if let Some(n) = this.as_number() {
        return Ok(n);
    }
    match wrapped(cx, this, Kind::NumberObj).and_then(|v| v.as_number()) {
        Some(n) => Ok(n),
        None => Err(cx.type_error(&format!(
            "Number.prototype.{method} requires that 'this' be a Number"
        ))),
    }
}

fn number_value_of(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::number(this_number_value(cx, this, "valueOf")?))
}

fn number_to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let n = this_number_value(cx, this, "toString")?;
    let radix = args.get(cx, 0);
    let radix = if radix.is_undefined() {
        10.0
    } else {
        cx.to_integer_or_infinity(radix)?
    };
    if !(2.0..=36.0).contains(&radix) {
        return Err(cx.range_error("toString() radix must be between 2 and 36"));
    }
    if radix == 10.0 {
        return Ok(cx.number_to_string(n));
    }
    let text = numconv::number_to_string_radix(n, radix as u32);
    Ok(cx.string(&text))
}

fn number_to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let n = this_number_value(cx, this, "toLocaleString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    super::intl::number_format::to_locale_string(cx, Value::number(n), locales, options)
}

fn to_fixed(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let n = this_number_value(cx, this, "toFixed")?;
    let digits = cx.to_integer_or_infinity(args.get(cx, 0))?;
    if !digits.is_finite() || !(0.0..=100.0).contains(&digits) {
        return Err(cx.range_error("toFixed() digits argument must be between 0 and 100"));
    }
    if !n.is_finite() || n.abs() >= 1e21 {
        return Ok(cx.number_to_string(n));
    }
    let text = numconv::to_fixed(n, digits as u32);
    Ok(cx.string(&text))
}

fn to_exponential(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let n = this_number_value(cx, this, "toExponential")?;
    let argument = args.get(cx, 0);
    let digits = cx.to_integer_or_infinity(argument)?;
    if !n.is_finite() {
        return Ok(cx.number_to_string(n));
    }
    if !digits.is_finite() || !(0.0..=100.0).contains(&digits) {
        return Err(cx.range_error("toExponential() argument must be between 0 and 100"));
    }
    let digits = if argument.is_undefined() {
        None
    } else {
        Some(digits as u32)
    };
    let text = numconv::to_exponential(n, digits);
    Ok(cx.string(&text))
}

fn to_precision(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let n = this_number_value(cx, this, "toPrecision")?;
    let argument = args.get(cx, 0);
    if argument.is_undefined() {
        return Ok(cx.number_to_string(n));
    }
    let precision = cx.to_integer_or_infinity(argument)?;
    if !n.is_finite() {
        return Ok(cx.number_to_string(n));
    }
    if !precision.is_finite() || !(1.0..=100.0).contains(&precision) {
        return Err(cx.range_error("toPrecision() argument must be between 1 and 100"));
    }
    let text = numconv::to_precision(n, precision as u32);
    Ok(cx.string(&text))
}

fn number_is_finite(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(
        args.get(cx, 0).as_number().is_some_and(f64::is_finite),
    ))
}

fn number_is_nan(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(
        args.get(cx, 0).as_number().is_some_and(f64::is_nan),
    ))
}

fn number_is_integer(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(
        args.get(cx, 0)
            .as_number()
            .is_some_and(|n| n.is_finite() && n.trunc() == n),
    ))
}

fn number_is_safe_integer(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(args.get(cx, 0).as_number().is_some_and(
        |n| n.is_finite() && n.trunc() == n && n.abs() <= 9_007_199_254_740_991.0,
    )))
}

// ===== Boolean =====

static BOOLEAN: NativeSpec = NativeSpec::constructor("Boolean", 1, boolean_construct);
static BOOLEAN_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("toString", 0, boolean_to_string),
    NativeSpec::function("valueOf", 0, boolean_value_of),
];

pub(super) fn create_boolean(cx: &mut Cx<'_>) {
    let object_proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    let proto = cx.new_wrapper(Kind::BooleanObj, Value::object(object_proto), Value::FALSE);
    cx.set_intrinsic(Intrinsic::BooleanPrototype, proto);
    let constructor = cx.make_constructor(&BOOLEAN, proto);
    cx.set_intrinsic(Intrinsic::Boolean, constructor);
    cx.define_functions(proto, BOOLEAN_PROTOTYPE);
}

fn boolean_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let value = Value::boolean(cx.to_boolean(args.get(cx, 0)));
    if !args.is_construct() {
        return Ok(value);
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::BooleanPrototype)?;
    Ok(Value::object(cx.new_wrapper(
        Kind::BooleanObj,
        Value::object(proto),
        value,
    )))
}

fn this_boolean_value(cx: &mut Cx<'_>, this: Value) -> JsResult<bool> {
    if let Some(b) = this.as_boolean() {
        return Ok(b);
    }
    match wrapped(cx, this, Kind::BooleanObj).and_then(|v| v.as_boolean()) {
        Some(b) => Ok(b),
        None => Err(cx.type_error("Boolean.prototype method requires that 'this' be a Boolean")),
    }
}

fn boolean_to_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let b = this_boolean_value(cx, this)?;
    Ok(cx.string(if b { "true" } else { "false" }))
}

fn boolean_value_of(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::boolean(this_boolean_value(cx, this)?))
}

// ===== Symbol =====

static SYMBOL: NativeSpec = NativeSpec::constructor("Symbol", 0, symbol_construct);
static SYMBOL_STATICS: &[NativeSpec] = &[
    NativeSpec::function("for", 1, symbol_for),
    NativeSpec::function("keyFor", 1, symbol_key_for),
];
static SYMBOL_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("toString", 0, symbol_to_string),
    NativeSpec::function("valueOf", 0, symbol_value_of),
];
static SYMBOL_DESCRIPTION: NativeSpec = NativeSpec::function("description", 0, symbol_description);
static SYMBOL_TO_PRIMITIVE: NativeSpec =
    NativeSpec::function("[Symbol.toPrimitive]", 1, symbol_value_of);

pub(super) fn create_symbol(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::SymbolPrototype, proto);
    let constructor = cx.make_constructor(&SYMBOL, proto);
    cx.set_intrinsic(Intrinsic::Symbol, constructor);
    cx.define_functions(constructor, SYMBOL_STATICS);
    for (which, description) in WELL_KNOWN_SYMBOLS {
        let name = description.strip_prefix("Symbol.").unwrap_or(description);
        cx.define_value(constructor, name, Value::symbol(which.symbol()), 0);
    }
    cx.define_functions(proto, SYMBOL_PROTOTYPE);
    let description = cx.key("description");
    cx.define_accessor(proto, description, Some(&SYMBOL_DESCRIPTION), None);
    let to_primitive = cx.native_function(&SYMBOL_TO_PRIMITIVE);
    cx.define_direct(
        proto,
        WellKnown::ToPrimitive.key(),
        Value::object(to_primitive),
        ATTR_CONFIGURABLE,
    );
    define_tag(cx, proto, "Symbol");
}

fn symbol_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if args.is_construct() {
        return Err(cx.type_error("Symbol is not a constructor"));
    }
    let description = args.get(cx, 0);
    let description = if description.is_undefined() {
        Value::UNDEFINED
    } else {
        Value::string(cx.to_string(description)?)
    };
    Ok(Value::symbol(cx.agent.heap.alloc_symbol(description)))
}

fn symbol_for(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let key = Value::string(cx.to_string(args.get(cx, 0))?);
    for index in 0..cx.agent.symbol_registry.len() {
        let (existing, symbol) = cx.agent.symbol_registry[index];
        if cx.strict_equals(existing, key) {
            return Ok(symbol);
        }
    }
    let sym = cx.agent.heap.alloc_symbol(key);
    cx.agent.heap.set_symbol_registered(sym);
    let symbol = Value::symbol(sym);
    cx.agent.symbol_registry.push((key, symbol));
    Ok(symbol)
}

fn symbol_key_for(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let symbol = args.get(cx, 0);
    if symbol.as_symbol().is_none() {
        return Err(cx.type_error("Symbol.keyFor requires a symbol"));
    }
    for &(key, registered) in &cx.agent.symbol_registry {
        if registered == symbol {
            return Ok(key);
        }
    }
    Ok(Value::UNDEFINED)
}

fn this_symbol_value(cx: &mut Cx<'_>, this: Value) -> JsResult<Value> {
    if this.as_symbol().is_some() {
        return Ok(this);
    }
    match wrapped(cx, this, Kind::SymbolObj) {
        Some(value) if value.as_symbol().is_some() => Ok(value),
        _ => Err(cx.type_error("Symbol.prototype method requires that 'this' be a Symbol")),
    }
}

fn symbol_to_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let symbol = this_symbol_value(cx, this)?;
    Ok(symbol_descriptive_string(cx, symbol))
}

fn symbol_value_of(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    this_symbol_value(cx, this)
}

fn symbol_description(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let symbol = this_symbol_value(cx, this)?;
    Ok(match symbol.as_symbol() {
        Some(sym) => cx.agent.heap.symbol_description(sym),
        None => Value::UNDEFINED,
    })
}

// ===== Reflect =====

static REFLECT: &[NativeSpec] = &[
    NativeSpec::function("apply", 3, reflect_apply),
    NativeSpec::function("construct", 2, reflect_construct),
    NativeSpec::function("defineProperty", 3, reflect_define_property),
    NativeSpec::function("deleteProperty", 2, reflect_delete_property),
    NativeSpec::function("get", 2, reflect_get),
    NativeSpec::function(
        "getOwnPropertyDescriptor",
        2,
        reflect_get_own_property_descriptor,
    ),
    NativeSpec::function("getPrototypeOf", 1, reflect_get_prototype_of),
    NativeSpec::function("has", 2, reflect_has),
    NativeSpec::function("isExtensible", 1, reflect_is_extensible),
    NativeSpec::function("ownKeys", 1, reflect_own_keys),
    NativeSpec::function("preventExtensions", 1, reflect_prevent_extensions),
    NativeSpec::function("set", 3, reflect_set),
    NativeSpec::function("setPrototypeOf", 2, reflect_set_prototype_of),
];

pub(super) fn create_reflect(cx: &mut Cx<'_>) {
    let reflect = cx.new_object();
    cx.set_intrinsic(Intrinsic::Reflect, reflect);
    cx.define_functions(reflect, REFLECT);
    define_tag(cx, reflect, "Reflect");
}

fn target(cx: &mut Cx<'_>, args: Args) -> JsResult<ObjRef> {
    match args.get(cx, 0).as_object() {
        Some(object) => Ok(object),
        None => Err(cx.type_error("Reflect method called on non-object")),
    }
}

fn reflect_apply(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let function = args.get(cx, 0);
    if !cx.is_callable(function) {
        return Err(cx.type_error("Reflect.apply target is not callable"));
    }
    let list = cx.list_from_array_like(args.get(cx, 2))?;
    cx.call(function, args.get(cx, 1), &list)
}

fn reflect_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let function = args.get(cx, 0);
    if !cx.is_constructor(function) {
        return Err(cx.type_error("Reflect.construct target is not a constructor"));
    }
    let new_target = if args.len() > 2 {
        args.get(cx, 2)
    } else {
        function
    };
    if !cx.is_constructor(new_target) {
        return Err(cx.type_error("Reflect.construct newTarget is not a constructor"));
    }
    let list = cx.list_from_array_like(args.get(cx, 1))?;
    cx.construct(function, &list, new_target)
}

fn reflect_define_property(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    let rooted = cx.key_value(key);
    cx.root(rooted);
    let desc = super::object::to_property_descriptor(cx, args.get(cx, 2))?;
    Ok(Value::boolean(cx.define_own_property(object, key, &desc)?))
}

fn reflect_delete_property(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    Ok(Value::boolean(cx.delete(object, key)?))
}

fn reflect_get(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    let receiver = if args.len() > 2 {
        args.get(cx, 2)
    } else {
        args.get(cx, 0)
    };
    cx.get(object, key, receiver)
}

fn reflect_get_own_property_descriptor(
    cx: &mut Cx<'_>,
    _this: Value,
    args: Args,
) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    let prop = cx.get_own_property(object, key)?;
    Ok(super::object::from_property_descriptor(cx, prop))
}

fn reflect_get_prototype_of(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    cx.get_prototype_of(object)
}

fn reflect_has(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    Ok(Value::boolean(cx.has_property(object, key)?))
}

fn reflect_is_extensible(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    Ok(Value::boolean(cx.is_extensible(object)?))
}

fn reflect_own_keys(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let mut values = Vec::new();
    for key in cx.own_keys(object)? {
        let is_symbol = matches!(key, PropKey::Key(k) if k.is_symbol());
        values.push(if is_symbol {
            cx.key_value(key)
        } else {
            cx.key_string(key)
        });
    }
    Ok(Value::object(cx.array_from(&values)))
}

fn reflect_prevent_extensions(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    Ok(Value::boolean(cx.prevent_extensions(object)?))
}

fn reflect_set(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    let receiver = if args.len() > 3 {
        args.get(cx, 3)
    } else {
        args.get(cx, 0)
    };
    Ok(Value::boolean(cx.set(
        object,
        key,
        args.get(cx, 2),
        receiver,
    )?))
}

fn reflect_set_prototype_of(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let proto = args.get(cx, 1);
    if !proto.is_object() && !proto.is_null() {
        return Err(cx.type_error("Object prototype may only be an Object or null"));
    }
    Ok(Value::boolean(cx.set_prototype_of(object, proto)?))
}
