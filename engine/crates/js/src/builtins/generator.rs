//! `GeneratorFunction`, `%GeneratorFunction.prototype%` and `%GeneratorPrototype%`
//! (ECMA-262 27.3 and 27.5).

use super::{define_tag, iter_result};
use crate::heap::shape::ATTR_CONFIGURABLE;
use crate::heap::{GenState, PropKey, ResumeKind};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("GeneratorFunction", 1, construct);

static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("next", 1, next),
    NativeSpec::function("return", 1, return_),
    NativeSpec::function("throw", 1, throw),
];

pub(super) fn create(cx: &mut Cx<'_>) {
    let function_ctor = cx.intrinsic(Intrinsic::Function);
    let function_proto = cx.intrinsic(Intrinsic::FunctionPrototype);
    let iterator_proto = cx.intrinsic(Intrinsic::IteratorPrototype);

    // 27.5.1 %GeneratorPrototype%: [[Prototype]] is %IteratorPrototype%.
    let gen_proto = cx.new_object_with_proto(Value::object(iterator_proto));
    cx.set_intrinsic(Intrinsic::GeneratorPrototype, gen_proto);

    // 27.3.3 %GeneratorFunction.prototype%: ordinary object, [[Prototype]] is %Function.prototype%.
    let gen_fn_proto = cx.new_object_with_proto(Value::object(function_proto));
    cx.set_intrinsic(Intrinsic::GeneratorFunctionPrototype, gen_fn_proto);

    // 27.3.1 %GeneratorFunction%: constructor, [[Prototype]] is %Function%.
    let gen_fn = cx.native_function(&CONSTRUCTOR);
    let heap = &mut cx.agent.heap;
    let i = heap.idx(gen_fn);
    heap.set_prototype(i, Value::object(function_ctor));
    cx.set_intrinsic(Intrinsic::GeneratorFunction, gen_fn);

    let proto_key = PropKey::Key(cx.agent.names.prototype);
    let ctor_key = PropKey::Key(cx.agent.names.constructor);

    // 27.3.2.2 GeneratorFunction.prototype: { W: false, E: false, C: false }.
    cx.define_direct(gen_fn, proto_key, Value::object(gen_fn_proto), 0);

    // 27.3.3.1 / 27.3.3.2 / 27.3.3.3
    cx.define_direct(
        gen_fn_proto,
        ctor_key,
        Value::object(gen_fn),
        ATTR_CONFIGURABLE,
    );
    cx.define_direct(
        gen_fn_proto,
        proto_key,
        Value::object(gen_proto),
        ATTR_CONFIGURABLE,
    );
    define_tag(cx, gen_fn_proto, "GeneratorFunction");

    // 27.5.1.1 .. 27.5.1.5
    cx.define_direct(
        gen_proto,
        ctor_key,
        Value::object(gen_fn_proto),
        ATTR_CONFIGURABLE,
    );
    cx.define_functions(gen_proto, PROTOTYPE);
    define_tag(cx, gen_proto, "Generator");
}

/// 27.3.1.1 GeneratorFunction ( ...parameterArgs, bodyArg ).
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    super::function::create_dynamic_function(
        cx,
        args,
        crate::DynamicFunctionKind::Generator,
        Intrinsic::GeneratorFunctionPrototype,
    )
}

/// 27.5.3.2 GeneratorValidate ( generator, empty ).
fn validate_generator(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(ObjRef, GenState)> {
    let Some(obj) = this.as_object() else {
        return Err(cx.type_error(&format!(
            "Method Generator.prototype.{method} called on incompatible receiver"
        )));
    };
    let Some(id) = cx.agent.heap.generator_id(obj) else {
        return Err(cx.type_error(&format!(
            "Method Generator.prototype.{method} called on incompatible receiver"
        )));
    };
    let Some((state, async_gen)) = cx.agent.heap.generator(id).map(|g| (g.state, g.async_gen))
    else {
        return Err(cx.internal("generator without state"));
    };
    if async_gen {
        return Err(cx.type_error(&format!(
            "Method Generator.prototype.{method} called on incompatible receiver"
        )));
    }
    if state == GenState::Executing {
        return Err(cx.type_error("Generator is already running"));
    }
    Ok((obj, state))
}

/// 27.5.1.2 %GeneratorPrototype%.next ( value ).
fn next(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (generator, state) = validate_generator(cx, this, "next")?;
    if state == GenState::Completed {
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    }
    let value = args.get(cx, 0);
    cx.resume_generator(generator, ResumeKind::Next, value)
}

/// 27.5.1.3 %GeneratorPrototype%.return ( value ).
fn return_(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (generator, state) = validate_generator(cx, this, "return")?;
    let value = args.get(cx, 0);
    if state == GenState::SuspendedStart {
        cx.agent.heap.complete_generator(generator);
        return Ok(iter_result(cx, value, true));
    }
    if state == GenState::Completed {
        return Ok(iter_result(cx, value, true));
    }
    cx.resume_generator(generator, ResumeKind::Return, value)
}

/// 27.5.1.4 %GeneratorPrototype%.throw ( exception ).
fn throw(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (generator, state) = validate_generator(cx, this, "throw")?;
    let exception = args.get(cx, 0);
    if state == GenState::SuspendedStart {
        cx.agent.heap.complete_generator(generator);
        return Err(cx.throw(exception));
    }
    if state == GenState::Completed {
        return Err(cx.throw(exception));
    }
    cx.resume_generator(generator, ResumeKind::Throw, exception)
}
