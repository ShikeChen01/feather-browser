//! `Object` and `Object.prototype` (20.1).

use crate::heap::shape::{
    ATTR_CONFIGURABLE, ATTR_DEFAULT, ATTR_ENUMERABLE, ATTR_HIDDEN, ATTR_WRITABLE,
};
use crate::heap::{Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::object::{Descriptor, Prop};
use crate::vm::{Cx, Intrinsic, JsResult};

static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("hasOwnProperty", 1, has_own_property),
    NativeSpec::function("isPrototypeOf", 1, is_prototype_of),
    NativeSpec::function("propertyIsEnumerable", 1, property_is_enumerable),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("toLocaleString", 0, to_locale_string),
    NativeSpec::function("valueOf", 0, value_of),
];

static PROTO_GET: NativeSpec = NativeSpec::function("__proto__", 0, proto_get);
static PROTO_SET: NativeSpec = NativeSpec::function("__proto__", 1, proto_set);

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Object", 1, construct);

static STATICS: &[NativeSpec] = &[
    NativeSpec::function("assign", 2, assign),
    NativeSpec::function("create", 2, create),
    NativeSpec::function("defineProperties", 2, define_properties),
    NativeSpec::function("defineProperty", 3, define_property),
    NativeSpec::function("entries", 1, entries),
    NativeSpec::function("freeze", 1, freeze),
    NativeSpec::function("getOwnPropertyDescriptor", 2, get_own_property_descriptor),
    NativeSpec::function("getOwnPropertyDescriptors", 1, get_own_property_descriptors),
    NativeSpec::function("getOwnPropertyNames", 1, get_own_property_names),
    NativeSpec::function("getOwnPropertySymbols", 1, get_own_property_symbols),
    NativeSpec::function("getPrototypeOf", 1, get_prototype_of),
    NativeSpec::function("hasOwn", 2, has_own),
    NativeSpec::function("is", 2, is),
    NativeSpec::function("isExtensible", 1, is_extensible),
    NativeSpec::function("isFrozen", 1, is_frozen),
    NativeSpec::function("isSealed", 1, is_sealed),
    NativeSpec::function("keys", 1, keys),
    NativeSpec::function("preventExtensions", 1, prevent_extensions),
    NativeSpec::function("seal", 1, seal),
    NativeSpec::function("setPrototypeOf", 2, set_prototype_of),
    NativeSpec::function("values", 1, values),
];

pub(super) fn init_prototype(cx: &mut Cx<'_>, proto: ObjRef) {
    let constructor = cx.lazy_intrinsic(Intrinsic::Object);
    cx.define_value(proto, "constructor", constructor, ATTR_HIDDEN);
    cx.define_functions(proto, PROTOTYPE);
    let key = PropKey::Key(cx.agent.names.proto);
    cx.define_accessor(proto, key, Some(&PROTO_GET), Some(&PROTO_SET));
}

pub(super) fn create_constructor(cx: &mut Cx<'_>) {
    let proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    let constructor = cx.native_function(&CONSTRUCTOR);
    cx.define_value(constructor, "prototype", Value::object(proto), 0);
    cx.define_functions(constructor, STATICS);
    cx.set_intrinsic(Intrinsic::Object, constructor);
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if args.is_construct() && args.new_target != Value::object(args.callee) {
        let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::ObjectPrototype)?;
        return Ok(Value::object(cx.new_object_with_proto(Value::object(proto))));
    }
    let value = args.get(cx, 0);
    if value.is_nullish() {
        return Ok(Value::object(cx.new_object()));
    }
    Ok(Value::object(cx.to_object(value)?))
}

// ----- Object.prototype -----

fn has_own_property(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let key = cx.to_property_key(args.get(cx, 0))?;
    let object = cx.to_object(this)?;
    Ok(Value::boolean(cx.has_own_property(object, key)?))
}

fn is_prototype_of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(mut value) = args.get(cx, 0).as_object() else {
        return Ok(Value::FALSE);
    };
    let object = cx.to_object(this)?;
    loop {
        match cx.get_prototype_of(value)?.as_object() {
            Some(proto) if proto == object => return Ok(Value::TRUE),
            Some(proto) => value = proto,
            None => return Ok(Value::FALSE),
        }
    }
}

fn property_is_enumerable(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let key = cx.to_property_key(args.get(cx, 0))?;
    let object = cx.to_object(this)?;
    Ok(Value::boolean(
        cx.get_own_property(object, key)
            .is_some_and(|p| p.enumerable()),
    ))
}

/// 20.1.3.6 Object.prototype.toString.
pub(super) fn to_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    if this.is_undefined() {
        return Ok(cx.string("[object Undefined]"));
    }
    if this.is_null() {
        return Ok(cx.string("[object Null]"));
    }
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let builtin = match cx.agent.heap.kind(object) {
        Kind::Array => "Array",
        Kind::Arguments => "Arguments",
        Kind::Closure | Kind::Native | Kind::Bound => "Function",
        Kind::Error => "Error",
        Kind::BooleanObj => "Boolean",
        Kind::NumberObj => "Number",
        Kind::StringObj => "String",
        _ => "Object",
    };
    let tag = cx.get(object, WellKnown::ToStringTag.key(), Value::object(object))?;
    let text = match tag.as_string() {
        Some(s) => {
            let mut units: Vec<u16> = "[object ".encode_utf16().collect();
            units.extend(cx.string_units(s));
            units.push(u16::from(b']'));
            return Ok(cx.string_from_units(&units));
        }
        None => format!("[object {builtin}]"),
    };
    Ok(cx.string(&text))
}

fn to_locale_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let key = PropKey::Key(cx.agent.names.to_string);
    cx.invoke(this, key, &[])
}

fn value_of(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::object(cx.to_object(this)?))
}

fn proto_get(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.get_prototype_of(object)
}

fn proto_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if this.is_nullish() {
        return Err(cx.type_error("Object.prototype.__proto__ called on null or undefined"));
    }
    let proto = args.get(cx, 0);
    if !proto.is_object() && !proto.is_null() {
        return Ok(Value::UNDEFINED);
    }
    let Some(object) = this.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    if !cx.set_prototype_of(object, proto)? {
        return Err(cx.type_error("Cannot set the prototype of this object"));
    }
    Ok(Value::UNDEFINED)
}

// ----- descriptors -----

/// 6.2.6.5 ToPropertyDescriptor.
pub(crate) fn to_property_descriptor(cx: &mut Cx<'_>, value: Value) -> JsResult<Descriptor> {
    let Some(object) = value.as_object() else {
        return Err(cx.type_error("Property description must be an object"));
    };
    let names = &cx.agent.names;
    let (enumerable, configurable, value_key, writable, get, set) = (
        PropKey::Key(names.enumerable),
        PropKey::Key(names.configurable),
        PropKey::Key(names.value),
        PropKey::Key(names.writable),
        PropKey::Key(names.get),
        PropKey::Key(names.set),
    );
    let mut desc = Descriptor::default();
    if cx.has_property(object, enumerable)? {
        let v = cx.get(object, enumerable, value)?;
        desc.enumerable = Some(cx.to_boolean(v));
    }
    if cx.has_property(object, configurable)? {
        let v = cx.get(object, configurable, value)?;
        desc.configurable = Some(cx.to_boolean(v));
    }
    if cx.has_property(object, value_key)? {
        let v = cx.get(object, value_key, value)?;
        // Later fields may run script: keep what was read alive.
        desc.value = Some(cx.root(v));
    }
    if cx.has_property(object, writable)? {
        let v = cx.get(object, writable, value)?;
        desc.writable = Some(cx.to_boolean(v));
    }
    if cx.has_property(object, get)? {
        let v = cx.get(object, get, value)?;
        if !v.is_undefined() && !cx.is_callable(v) {
            return Err(cx.type_error("Getter must be a function"));
        }
        desc.get = Some(cx.root(v));
    }
    if cx.has_property(object, set)? {
        let v = cx.get(object, set, value)?;
        if !v.is_undefined() && !cx.is_callable(v) {
            return Err(cx.type_error("Setter must be a function"));
        }
        desc.set = Some(cx.root(v));
    }
    if desc.is_accessor() && desc.is_data() {
        return Err(cx.type_error(
            "Invalid property descriptor. Cannot both specify accessors and a value or writable attribute",
        ));
    }
    Ok(desc)
}

/// 6.2.6.4 FromPropertyDescriptor.
pub(crate) fn from_property_descriptor(cx: &mut Cx<'_>, prop: Option<Prop>) -> Value {
    let Some(prop) = prop else {
        return Value::UNDEFINED;
    };
    let object = cx.new_object();
    let names = &cx.agent.names;
    let (enumerable, configurable, value_key, writable, get_key, set_key) = (
        PropKey::Key(names.enumerable),
        PropKey::Key(names.configurable),
        PropKey::Key(names.value),
        PropKey::Key(names.writable),
        PropKey::Key(names.get),
        PropKey::Key(names.set),
    );
    match prop {
        Prop::Data { value, attrs } => {
            cx.define_direct(object, value_key, value, ATTR_DEFAULT);
            let w = Value::boolean(attrs & ATTR_WRITABLE != 0);
            cx.define_direct(object, writable, w, ATTR_DEFAULT);
        }
        Prop::Accessor { get, set, .. } => {
            cx.define_direct(object, get_key, get, ATTR_DEFAULT);
            cx.define_direct(object, set_key, set, ATTR_DEFAULT);
        }
    }
    let e = Value::boolean(prop.enumerable());
    cx.define_direct(object, enumerable, e, ATTR_DEFAULT);
    let c = Value::boolean(prop.configurable());
    cx.define_direct(object, configurable, c, ATTR_DEFAULT);
    Value::object(object)
}

// ----- Object.* -----

fn define_property(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let Some(object) = target.as_object() else {
        return Err(cx.type_error("Object.defineProperty called on non-object"));
    };
    let key = cx.to_property_key(args.get(cx, 1))?;
    let key_value = cx.key_value(key);
    cx.root(key_value);
    let desc = to_property_descriptor(cx, args.get(cx, 2))?;
    cx.define_property_or_throw(object, key, &desc)?;
    Ok(target)
}

/// 20.1.2.3.1 ObjectDefineProperties.
fn object_define_properties(cx: &mut Cx<'_>, object: ObjRef, properties: Value) -> JsResult<()> {
    let props = cx.to_object(properties)?;
    cx.root(Value::object(props));
    let mut descriptors = Vec::new();
    for key in cx.own_keys(props)? {
        if let Some(prop) = cx.get_own_property(props, key)
            && prop.enumerable()
        {
            let value = cx.get(props, key, Value::object(props))?;
            cx.root(value);
            descriptors.push((key, to_property_descriptor(cx, value)?));
        }
    }
    for (key, desc) in descriptors {
        cx.define_property_or_throw(object, key, &desc)?;
    }
    Ok(())
}

fn define_properties(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let Some(object) = target.as_object() else {
        return Err(cx.type_error("Object.defineProperties called on non-object"));
    };
    object_define_properties(cx, object, args.get(cx, 1))?;
    Ok(target)
}

fn create(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let proto = args.get(cx, 0);
    if !proto.is_object() && !proto.is_null() {
        return Err(cx.type_error("Object prototype may only be an Object or null"));
    }
    let object = cx.new_object_with_proto(proto);
    let properties = args.get(cx, 1);
    if !properties.is_undefined() {
        cx.root(Value::object(object));
        object_define_properties(cx, object, properties)?;
    }
    Ok(Value::object(object))
}

fn get_own_property_descriptor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(args.get(cx, 0))?;
    cx.root(Value::object(object));
    let key = cx.to_property_key(args.get(cx, 1))?;
    let prop = cx.get_own_property(object, key);
    Ok(from_property_descriptor(cx, prop))
}

fn get_own_property_descriptors(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(args.get(cx, 0))?;
    let result = cx.new_object();
    for key in cx.own_keys(object)? {
        let prop = cx.get_own_property(object, key);
        let descriptor = from_property_descriptor(cx, prop);
        if !descriptor.is_undefined() {
            cx.create_data_property(result, key, descriptor)?;
        }
    }
    Ok(Value::object(result))
}

fn own_keys_array(cx: &mut Cx<'_>, value: Value, symbols: bool) -> JsResult<Value> {
    let object = cx.to_object(value)?;
    let mut values = Vec::new();
    for key in cx.own_keys(object)? {
        let is_symbol = matches!(key, PropKey::Key(k) if k.is_symbol());
        if is_symbol == symbols {
            values.push(if symbols {
                cx.key_value(key)
            } else {
                cx.key_string(key)
            });
        }
    }
    Ok(Value::object(cx.array_from(&values)))
}

fn get_own_property_names(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    own_keys_array(cx, args.get(cx, 0), false)
}

fn get_own_property_symbols(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    own_keys_array(cx, args.get(cx, 0), true)
}

/// 7.3.23 EnumerableOwnProperties. `what`: 0 keys, 1 values, 2 entries.
fn enumerable_own(cx: &mut Cx<'_>, value: Value, what: u8) -> JsResult<Value> {
    let object = cx.to_object(value)?;
    cx.root(Value::object(object));
    let result = cx.new_array(0);
    cx.root(Value::object(result));
    let mut count = 0;
    for key in cx.own_keys(object)? {
        if matches!(key, PropKey::Key(k) if k.is_symbol()) {
            continue;
        }
        let Some(prop) = cx.get_own_property(object, key) else {
            continue;
        };
        if !prop.enumerable() {
            continue;
        }
        let name = cx.key_string(key);
        let item = match what {
            0 => name,
            1 => cx.get(object, key, Value::object(object))?,
            _ => {
                let v = cx.get(object, key, Value::object(object))?;
                Value::object(cx.array_from(&[name, v]))
            }
        };
        cx.create_data_property(result, PropKey::Index(count), item)?;
        count += 1;
    }
    Ok(Value::object(result))
}

fn keys(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    enumerable_own(cx, args.get(cx, 0), 0)
}

fn values(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    enumerable_own(cx, args.get(cx, 0), 1)
}

fn entries(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    enumerable_own(cx, args.get(cx, 0), 2)
}

fn get_prototype_of(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(args.get(cx, 0))?;
    cx.get_prototype_of(object)
}

fn set_prototype_of(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    if target.is_nullish() {
        return Err(cx.type_error("Object.setPrototypeOf called on null or undefined"));
    }
    let proto = args.get(cx, 1);
    if !proto.is_object() && !proto.is_null() {
        return Err(cx.type_error("Object prototype may only be an Object or null"));
    }
    let Some(object) = target.as_object() else {
        return Ok(target);
    };
    if !cx.set_prototype_of(object, proto)? {
        return Err(cx.type_error("Cannot set the prototype of this object"));
    }
    Ok(target)
}

fn is_extensible(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    match args.get(cx, 0).as_object() {
        Some(object) => Ok(Value::boolean(cx.is_extensible(object)?)),
        None => Ok(Value::FALSE),
    }
}

fn prevent_extensions(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    if let Some(object) = target.as_object()
        && !cx.prevent_extensions(object)?
    {
        return Err(cx.type_error("Cannot prevent extensions"));
    }
    Ok(target)
}

/// 7.3.15 SetIntegrityLevel.
fn set_integrity(cx: &mut Cx<'_>, object: ObjRef, frozen: bool) -> JsResult<bool> {
    if !cx.prevent_extensions(object)? {
        return Ok(false);
    }
    for key in cx.own_keys(object)? {
        let desc = if frozen {
            match cx.get_own_property(object, key) {
                Some(Prop::Data { .. }) => Descriptor {
                    configurable: Some(false),
                    writable: Some(false),
                    ..Descriptor::default()
                },
                Some(Prop::Accessor { .. }) => Descriptor {
                    configurable: Some(false),
                    ..Descriptor::default()
                },
                None => continue,
            }
        } else {
            Descriptor {
                configurable: Some(false),
                ..Descriptor::default()
            }
        };
        cx.define_property_or_throw(object, key, &desc)?;
    }
    Ok(true)
}

/// 7.3.16 TestIntegrityLevel.
fn test_integrity(cx: &mut Cx<'_>, object: ObjRef, frozen: bool) -> JsResult<bool> {
    if cx.is_extensible(object)? {
        return Ok(false);
    }
    for key in cx.own_keys(object)? {
        if let Some(prop) = cx.get_own_property(object, key) {
            if prop.configurable() {
                return Ok(false);
            }
            if frozen && matches!(prop, Prop::Data { attrs, .. } if attrs & ATTR_WRITABLE != 0) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn freeze(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    if let Some(object) = target.as_object()
        && !set_integrity(cx, object, true)?
    {
        return Err(cx.type_error("Cannot freeze"));
    }
    Ok(target)
}

fn seal(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    if let Some(object) = target.as_object()
        && !set_integrity(cx, object, false)?
    {
        return Err(cx.type_error("Cannot seal"));
    }
    Ok(target)
}

fn is_frozen(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    match args.get(cx, 0).as_object() {
        Some(object) => Ok(Value::boolean(test_integrity(cx, object, true)?)),
        None => Ok(Value::TRUE),
    }
}

fn is_sealed(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    match args.get(cx, 0).as_object() {
        Some(object) => Ok(Value::boolean(test_integrity(cx, object, false)?)),
        None => Ok(Value::TRUE),
    }
}

fn is(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (a, b) = (args.get(cx, 0), args.get(cx, 1));
    Ok(Value::boolean(cx.same_value(a, b)))
}

fn has_own(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(args.get(cx, 0))?;
    cx.root(Value::object(object));
    let key = cx.to_property_key(args.get(cx, 1))?;
    Ok(Value::boolean(cx.has_own_property(object, key)?))
}

fn assign(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = cx.to_object(args.get(cx, 0))?;
    cx.root(Value::object(target));
    for index in 1..args.len() {
        let source = args.get(cx, index);
        if source.is_nullish() {
            continue;
        }
        let from = cx.to_object(source)?;
        cx.root(Value::object(from));
        for key in cx.own_keys(from)? {
            if let Some(prop) = cx.get_own_property(from, key)
                && prop.enumerable()
            {
                let value = cx.get(from, key, Value::object(from))?;
                cx.set_or_throw(target, key, value)?;
            }
        }
    }
    Ok(Value::object(target))
}

// Attribute sets used by other built-ins.
#[allow(dead_code)]
pub(crate) const READ_ONLY: u8 = 0;
#[allow(dead_code)]
pub(crate) const ENUMERABLE_ONLY: u8 = ATTR_ENUMERABLE;
#[allow(dead_code)]
pub(crate) const CONFIGURABLE_ONLY: u8 = ATTR_CONFIGURABLE;
