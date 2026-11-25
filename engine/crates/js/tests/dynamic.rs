//! The entry points for code that arrives at run time: `parse_eval` for
//! `eval` (ECMA-262 19.2.1.1), `parse_function_parts` and
//! `dynamic_function_source` for the `Function` constructors (20.2.1.1.1),
//! and `Interner::lookup`.

use feather_js::{
    DumpOptions, DynamicFunctionKind, EvalContext, FunctionData, FunctionFlags, Interner,
    MAX_NESTING_DEPTH, MAX_SOURCE_BYTES, NodeKind, Program, SourceKind, Span, atoms,
    dynamic_function_source, parse_eval, parse_function_parts, parse_script,
};

use DynamicFunctionKind::{Async, AsyncGenerator, Generator, Normal};

const KINDS: [DynamicFunctionKind; 4] = [Normal, Generator, Async, AsyncGenerator];

/// Indirect eval: no flag set.
fn plain() -> EvalContext {
    EvalContext::default()
}

fn strict() -> EvalContext {
    EvalContext {
        strict: true,
        ..plain()
    }
}

fn in_function() -> EvalContext {
    EvalContext {
        in_function: true,
        ..plain()
    }
}

fn in_method() -> EvalContext {
    EvalContext {
        in_method: true,
        ..plain()
    }
}

fn in_derived_constructor() -> EvalContext {
    EvalContext {
        in_derived_constructor: true,
        ..plain()
    }
}

/// A class field initializer as the engine sees it: strict code inside a
/// function with a home object.
fn in_field_initializer() -> EvalContext {
    EvalContext {
        strict: true,
        in_function: true,
        in_method: true,
        in_derived_constructor: false,
        in_class_field_initializer: true,
    }
}

fn check_eval(context: EvalContext, sources: &[&str], expect_ok: bool) {
    let mut wrong = Vec::new();
    for source in sources {
        match (parse_eval(source, context), expect_ok) {
            (Ok(program), true) => {
                assert_eq!(program.kind, SourceKind::Script);
                assert!(!program.debug_tree().is_empty());
            }
            (Err(errors), false) => assert_eq!(errors.len(), 1),
            (Err(errors), true) => wrong.push(format!("rejected: {source}\n      {}", errors[0])),
            (Ok(_), false) => wrong.push(format!("accepted: {source}")),
        }
    }
    assert!(
        wrong.is_empty(),
        "eval with {context:?}: {} wrong\n  {}",
        wrong.len(),
        wrong.join("\n  ")
    );
}

fn accept_eval(context: EvalContext, sources: &[&str]) {
    check_eval(context, sources, true);
}

fn reject_eval(context: EvalContext, sources: &[&str]) {
    check_eval(context, sources, false);
}

fn check_parts(kinds: &[DynamicFunctionKind], cases: &[(&str, &str)], expect_ok: bool) {
    let mut wrong = Vec::new();
    for &kind in kinds {
        for &(params, body) in cases {
            match (parse_function_parts(params, body, kind), expect_ok) {
                (Ok(program), true) => {
                    function_of(&program, params, body, kind);
                }
                (Err(errors), false) => assert_eq!(errors.len(), 1),
                (Err(errors), true) => wrong.push(format!(
                    "rejected: {kind:?} ({params:?}, {body:?})\n      {}",
                    errors[0]
                )),
                (Ok(_), false) => wrong.push(format!("accepted: {kind:?} ({params:?}, {body:?})")),
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong\n  {}",
        wrong.len(),
        wrong.join("\n  ")
    );
}

fn accept_parts(kinds: &[DynamicFunctionKind], cases: &[(&str, &str)]) {
    check_parts(kinds, cases, true);
}

fn reject_parts(kinds: &[DynamicFunctionKind], cases: &[(&str, &str)]) {
    check_parts(kinds, cases, false);
}

/// Checks the shape every successful `parse_function_parts` promises and
/// returns the function's record.
fn function_of(
    program: &Program,
    params: &str,
    body: &str,
    kind: DynamicFunctionKind,
) -> FunctionData {
    let text = dynamic_function_source(params, body, kind);
    let whole = Span::new(0, text.len() as u32);
    assert_eq!(program.kind, SourceKind::Script);
    assert!(!program.strict, "the script around the function is sloppy");
    assert_eq!(program.span(program.root), whole);
    assert!(matches!(
        program.kind(program.root),
        NodeKind::Script { .. }
    ));
    let statements = program.body();
    assert_eq!(statements.len(), 1, "{text}");
    assert_eq!(program.span(statements[0]), whole);
    let NodeKind::ExprStmt { expr, directive } = program.kind(statements[0]) else {
        panic!("not an expression statement: {text}");
    };
    assert!(!directive);
    assert_eq!(program.span(expr), whole, "{text}");
    let NodeKind::Function(id) = program.kind(expr) else {
        panic!("not a function expression: {text}");
    };
    let function = *program.function(id);
    assert_eq!(function.name, None, "{text}");
    let flags = function.flags;
    let is_async = matches!(kind, Async | AsyncGenerator);
    let is_generator = matches!(kind, Generator | AsyncGenerator);
    assert_eq!(flags.contains(FunctionFlags::ASYNC), is_async, "{text}");
    assert_eq!(
        flags.contains(FunctionFlags::GENERATOR),
        is_generator,
        "{text}"
    );
    for never in [
        FunctionFlags::ARROW,
        FunctionFlags::EXPRESSION_BODY,
        FunctionFlags::METHOD,
        FunctionFlags::GETTER,
        FunctionFlags::SETTER,
        FunctionFlags::CLASS_CONSTRUCTOR,
        FunctionFlags::DERIVED_CONSTRUCTOR,
    ] {
        assert!(!flags.contains(never), "{flags:?}: {text}");
    }
    // The body node is the braces of the text and what is between them.
    let open = kind_prefix(kind).len() + " anonymous(".len() + params.len() + "\n) ".len();
    assert_eq!(
        program.span(function.body),
        Span::new(open as u32, text.len() as u32)
    );
    assert!(matches!(
        program.kind(function.body),
        NodeKind::FunctionBody { .. }
    ));
    // The printer walks all of it.
    assert!(program.dump(DumpOptions::canonical()).contains("Function"));
    function
}

fn kind_prefix(kind: DynamicFunctionKind) -> &'static str {
    match kind {
        Normal => "function",
        Generator => "function*",
        Async => "async function",
        AsyncGenerator => "async function*",
    }
}

fn slice(text: &str, span: Span) -> &str {
    &text[span.start as usize..span.end as usize]
}

// ----- eval -----

#[test]
fn eval_without_context_follows_the_rules_of_a_script() {
    accept_eval(
        plain(),
        &[
            "",
            "1",
            "var x = 1; x",
            "let x = 1; const y = 2; class C {}",
            "function f() { return 1 } f()",
            "function f() {} function f() {}",
            "var a; var a",
            "await",
            "var await = 1",
            "yield",
            "var yield = 1; yield",
            "with (a) b",
            "arguments",
            "this",
            "x = function () { return new.target }",
            "({ m() { return super.x } })",
            "class A extends B { constructor() { super() } }",
            "async function f() { await 1 }",
            "function* g() { yield 1 }",
            "() => { return }",
            "#!hashbang\n1",
            "<!-- comment\n1",
            "1\n--> comment",
            "--> comment at the start",
            "import('x')",
            "a: for (;;) break a",
            "var eval, arguments",
            "delete x",
            "010",
            "function f(a, a) {}",
            "class A { #x; m() { return this.#x } }",
        ],
    );
    reject_eval(
        plain(),
        &[
            "new.target",
            "() => new.target",
            "super.x",
            "super[x]",
            "super()",
            "() => super.x",
            "() => super()",
            "return",
            "return 1",
            "{ return }",
            "if (a) return",
            "await 1",
            "yield 1",
            "let a; let a",
            "let a; var a",
            "var a; let a",
            "{ let a; var a }",
            "class A {} class A {}",
            "let a; function a() {}",
            "import x from 'y'",
            "export var x",
            "import.meta",
            "using x = y",
            "break",
            "continue",
            "a: a: ;",
            "this.#x",
            "#x in y",
            "let let",
            "(",
            "1 +",
            "'unterminated",
            "/*",
        ],
    );
    let program = parse_eval("var a = 1;", plain()).unwrap();
    assert_eq!(program.kind, SourceKind::Script);
    assert!(!program.strict);
    assert_eq!(program.body().len(), 1);
    // Exactly the tree of the same script.
    for source in ["var a = 1;", "f(() => this, function () {}, class {})"] {
        assert_eq!(
            parse_eval(source, plain()).unwrap().debug_tree(),
            parse_script(source).unwrap().debug_tree()
        );
    }
}

#[test]
fn eval_new_target_needs_a_function_around_the_call() {
    let anywhere = [
        "function f() { return new.target }",
        "(function () { return new.target })",
        "function f() { return () => new.target }",
        "class A { x = new.target }",
        "class A { x = () => new.target }",
        "class A { static { new.target } }",
        "class A { constructor() { new.target } }",
        "({ m() { new.target } })",
        "({ get a() { return new.target } })",
    ];
    let only_inside = [
        "new.target",
        "new . target",
        "x = new.target",
        "typeof new.target",
        "if (a) { new.target }",
        "() => new.target",
        "() => () => new.target",
        "async () => new.target",
        "(a = new.target) => a",
        "() => { return new.target }",
        "class A { [new.target]() {} }",
        "class A extends new.target {}",
        "({ [new.target]: 1 })",
    ];
    accept_eval(in_function(), &anywhere);
    accept_eval(in_function(), &only_inside);
    accept_eval(plain(), &anywhere);
    reject_eval(plain(), &only_inside);
    // The flag allows nothing else.
    reject_eval(
        in_function(),
        &[
            "super.x",
            "super()",
            "return",
            "return new.target",
            "new.target = 1",
            "new.targe",
            "new.target.",
        ],
    );
    // The other flags do not allow it.
    let others = EvalContext {
        strict: true,
        in_function: false,
        in_method: true,
        in_derived_constructor: true,
        in_class_field_initializer: true,
    };
    reject_eval(others, &["new.target", "() => new.target"]);
}

#[test]
fn eval_super_property_needs_a_method_around_the_call() {
    let anywhere = [
        "({ m() { super.x } })",
        "({ m() { return () => super.x } })",
        "({ get a() { return super.a } })",
        "({ set a(v) { super.a = v } })",
        "class A { m() { super.x } }",
        "class A { static m() { super[x] } }",
        "class A { x = super.x }",
        "class A { static { super.x } }",
        "class A extends B { constructor() { super(); super.x } }",
    ];
    let only_inside = [
        "super.x",
        "super[x]",
        "super.x = 1",
        "super.x()",
        "super['x'](1)",
        "super.x.y[z]",
        "new super.x",
        "new super.x()",
        "() => super.x",
        "() => () => super[x]",
        "async () => super.x",
        "(a = super.x) => a",
        "() => { return super.x }",
        "class A { [super.x]() {} }",
        "class A extends super.x {}",
        "({ [super.x]: 1 })",
    ];
    let never = [
        "function f() { super.x }",
        "(function () { super.x })",
        "function f() { return () => super.x }",
        "function* g() { super.x }",
        "async function f() { super.x }",
        "super",
        "super.#x",
        "super?.x",
        "new super()",
        "super.",
    ];
    accept_eval(in_method(), &anywhere);
    accept_eval(in_method(), &only_inside);
    reject_eval(in_method(), &never);
    accept_eval(plain(), &anywhere);
    reject_eval(plain(), &only_inside);
    reject_eval(plain(), &never);
    // A method is not a constructor.
    reject_eval(in_method(), &["super()", "() => super()"]);
    // The other flags do not allow it.
    let others = EvalContext {
        strict: true,
        in_function: true,
        in_method: false,
        in_derived_constructor: true,
        in_class_field_initializer: true,
    };
    reject_eval(others, &["super.x", "() => super[x]"]);
}

#[test]
fn eval_super_call_needs_a_derived_constructor_around_the_call() {
    let anywhere = [
        "class A extends B { constructor() { super() } }",
        "class A extends B { constructor() { return () => super() } }",
        "class A extends B { constructor(a = super()) {} }",
    ];
    let only_inside = [
        "super()",
        "super(1, 2)",
        "super(...a)",
        "super().x",
        "x = super()",
        "() => super()",
        "() => () => super()",
        "async () => super()",
        "(a = super()) => a",
        "() => { super() }",
        "class A { [super()]() {} }",
        "({ [super()]: 1 })",
    ];
    let never = [
        "function f() { super() }",
        "(function () { super() })",
        "function f() { return () => super() }",
        "({ m() { super() } })",
        "class A { constructor() { super() } }",
        "class A extends B { m() { super() } }",
        "class A extends B { x = super() }",
        "class A extends B { static { super() } }",
        "class A extends B { static constructor() { super() } }",
        "new super()",
        "super?.()",
        "super``",
    ];
    accept_eval(in_derived_constructor(), &anywhere);
    accept_eval(in_derived_constructor(), &only_inside);
    reject_eval(in_derived_constructor(), &never);
    accept_eval(plain(), &anywhere);
    reject_eval(plain(), &only_inside);
    reject_eval(plain(), &never);
    // A constructor's home object is a separate flag.
    reject_eval(in_derived_constructor(), &["super.x", "() => super.x"]);
    // The other flags do not allow it.
    let others = EvalContext {
        strict: true,
        in_function: true,
        in_method: true,
        in_derived_constructor: false,
        in_class_field_initializer: true,
    };
    reject_eval(others, &["super()", "() => super()"]);
}

#[test]
fn eval_in_a_class_field_initializer_may_not_use_arguments() {
    // Valid in strict code, and so with the flag off.
    let references = [
        "arguments",
        "arguments.length",
        "arguments[0]",
        "x = arguments",
        "typeof arguments",
        "f(arguments)",
        "new arguments",
        "[arguments]",
        "[...arguments]",
        "`${arguments}`",
        "({ arguments })",
        "({ x: arguments })",
        "({ [arguments]: 1 })",
        "({ [arguments]() {} })",
        "if (a) { arguments }",
        "for (const a of arguments);",
        "() => arguments",
        "() => () => arguments",
        "async () => arguments",
        "(a = arguments) => a",
        "() => { return arguments }",
        "class A { [arguments]() {} }",
        "class A { [arguments] = 1 }",
        "class A extends arguments {}",
    ];
    // Ordinary functions have an `arguments` of their own, and a name that
    // is not a reference is not a use.
    let harmless = [
        "function f() { return arguments }",
        "(function () { return arguments.length })",
        "function f() { return () => arguments }",
        "function* g() { yield arguments }",
        "async function f() { arguments }",
        "({ m() { return arguments } })",
        "({ get a() { return arguments } })",
        "({ set a(v) { arguments } })",
        "class A { m() { arguments } }",
        "class A { constructor() { arguments } }",
        "class A { static m() { return () => arguments } }",
        "({ arguments: 1 })",
        "({ arguments() {} })",
        "class A { arguments() {} }",
        "class A { arguments = 1 }",
        "a.arguments",
        "a?.arguments",
        "'arguments'",
        "x = { arguments: 1 }.arguments",
        "arguments: for (;;) break arguments",
    ];
    // Errors of the nested class itself, whatever the context.
    let own_rule = [
        "class A { x = arguments }",
        "class A { x = () => arguments }",
        "class A { static { arguments } }",
    ];
    reject_eval(in_field_initializer(), &references);
    accept_eval(in_field_initializer(), &harmless);
    reject_eval(in_field_initializer(), &own_rule);
    for context in [plain(), strict(), in_function(), in_method()] {
        accept_eval(context, &references);
        accept_eval(context, &harmless);
        reject_eval(context, &own_rule);
    }
    // The flag alone decides, with or without the others.
    let alone = EvalContext {
        in_class_field_initializer: true,
        ..plain()
    };
    reject_eval(alone, &references);
    accept_eval(alone, &harmless);
    // It is the flag that forbids, not the others that allow.
    let all_but = EvalContext {
        strict: true,
        in_function: true,
        in_method: true,
        in_derived_constructor: true,
        in_class_field_initializer: false,
    };
    accept_eval(all_but, &references);
}

#[test]
fn eval_inherits_strictness() {
    let sloppy_only = [
        "with (a) b",
        "var eval",
        "var arguments",
        "eval = 1",
        "arguments = 1",
        "arguments++",
        "delete x",
        "010",
        "'\\01'",
        "var yield",
        "yield = 1",
        "let = 1",
        "var let",
        "implements",
        "var static",
        "function f(a, a) {}",
        "function eval() {}",
        "(eval) => 1",
        "if (a) function f() {}",
        "l: function f() {}",
        "function f() { with (a) b }",
        "() => { with (a) b }",
        "f() = 1",
        "try {} catch (eval) {}",
        "{ function f() {} function f() {} }",
        "for (var i = 0 in {});",
    ];
    let both = [
        "var x = 1",
        "await",
        "var await",
        "function f() {} function f() {}",
        "var f; function f() {}",
        "#!hashbang\nvar x",
        "function f(a, b) { return a + b }",
        "'use strict'; 1",
        "class A {}",
        "arguments",
        "eval('1')",
        "x = function () { return this }",
        "delete x.y",
        "let x; { let x }",
    ];
    accept_eval(plain(), &sloppy_only);
    reject_eval(strict(), &sloppy_only);
    accept_eval(plain(), &both);
    accept_eval(strict(), &both);
    // Still no operators at the top level, strict or not.
    reject_eval(strict(), &["await 1", "yield 1", "yield", "return"]);

    assert!(parse_eval("1", strict()).unwrap().strict);
    assert!(parse_eval("", strict()).unwrap().strict);
    assert!(!parse_eval("1", plain()).unwrap().strict);
    // A directive in the eval code works as in any script.
    assert!(parse_eval("'use strict'; 1", plain()).unwrap().strict);
    assert!(parse_eval("'use strict'; 1", strict()).unwrap().strict);
    assert!(!parse_eval("1; 'use strict'", plain()).unwrap().strict);
    reject_eval(
        plain(),
        &[
            "'use strict'; with (a) b",
            "\"use strict\"; var eval",
            "'\\01'; 'use strict'",
        ],
    );
    accept_eval(plain(), &["1; 'use strict'; with (a) b"]);

    // Functions in the eval code inherit it.
    for (context, expected) in [(plain(), false), (strict(), true)] {
        let program = parse_eval("function f() {} var g = () => 1;", context).unwrap();
        assert_eq!(program.functions().len(), 2);
        for function in program.functions() {
            assert_eq!(function.flags.contains(FunctionFlags::STRICT), expected);
        }
    }
}

/// Each flag switches one rule and no other: all 32 contexts.
#[test]
fn eval_flags_are_independent() {
    for bits in 0..32u32 {
        let context = EvalContext {
            strict: bits & 1 != 0,
            in_function: bits & 2 != 0,
            in_method: bits & 4 != 0,
            in_derived_constructor: bits & 8 != 0,
            in_class_field_initializer: bits & 16 != 0,
        };
        let ok = |source: &str| parse_eval(source, context).is_ok();
        // At the top level and through arrow functions.
        for wrap in [
            "@",
            "() => @",
            "() => { @ }",
            "() => () => @",
            "async () => (@)",
            "(a = @) => a",
            "if (x) { @ }",
            "x = [@, y]",
        ] {
            let put = |inner: &str| wrap.replace('@', inner);
            let at = format!("{context:?} {wrap:?}");
            assert_eq!(ok(&put("new.target")), context.in_function, "{at}");
            assert_eq!(ok(&put("super.x")), context.in_method, "{at}");
            assert_eq!(ok(&put("super[x]")), context.in_method, "{at}");
            assert_eq!(ok(&put("super()")), context.in_derived_constructor, "{at}");
            assert_eq!(
                ok(&put("arguments")),
                !context.in_class_field_initializer,
                "{at}"
            );
            assert_eq!(ok(&put("delete x")), !context.strict, "{at}");
            assert!(ok(&put("this")), "{at}");
        }
        // An ordinary function is a context of its own, except for
        // strictness.
        for wrap in [
            "function f() { @ }",
            "(function () { @ })",
            "function f() { return () => { @ } }",
            "() => function () { @ }",
        ] {
            let put = |inner: &str| wrap.replace('@', inner);
            let at = format!("{context:?} {wrap:?}");
            assert!(ok(&put("new.target")), "{at}");
            assert!(!ok(&put("super.x")), "{at}");
            assert!(!ok(&put("super()")), "{at}");
            assert!(ok(&put("arguments")), "{at}");
            assert_eq!(ok(&put("with (a) b")), !context.strict, "{at}");
            assert!(ok(&put("return")), "{at}");
        }
        // Never, whatever the flags.
        for source in ["return", "return 1", "if (a) return", "await 1", "yield 1"] {
            assert!(!ok(source), "{context:?} {source:?}");
        }
        assert!(ok("var await = 1"), "{context:?}");
        assert_eq!(ok("var yield = 1"), !context.strict, "{context:?}");
        assert_eq!(ok("with (a) b"), !context.strict, "{context:?}");
        assert_eq!(
            parse_eval("x", context).unwrap().strict,
            context.strict,
            "{context:?}"
        );
    }
}

#[test]
fn eval_computes_function_flags_as_usual() {
    let context = EvalContext {
        strict: false,
        in_function: true,
        in_method: true,
        in_derived_constructor: true,
        in_class_field_initializer: false,
    };
    let program = parse_eval(
        "var a = () => this;\n\
         var b = () => arguments;\n\
         function c() { return eval('1') }\n\
         var d = () => new.target;\n\
         var e = () => super.x;\n\
         var f = () => super();\n\
         var g = () => eval('2');\n\
         var h = (p, ...q) => p;\n\
         function i(x) { 'use strict'; return () => arguments[0] + this.y }",
        context,
    )
    .unwrap();
    assert!(!program.strict);
    // Functions are listed in the order their bodies end.
    let flags: Vec<FunctionFlags> = program.functions().iter().map(|f| f.flags).collect();
    assert_eq!(flags.len(), 10);
    let has = |index: usize, flag: FunctionFlags| flags[index].contains(flag);
    let arrow = FunctionFlags::ARROW;
    let this = FunctionFlags::USES_THIS;
    let arguments = FunctionFlags::USES_ARGUMENTS;
    let direct_eval = FunctionFlags::DIRECT_EVAL;
    assert!(has(0, arrow | this) && !has(0, arguments) && !has(0, direct_eval));
    assert!(has(1, arrow | arguments) && !has(1, this));
    assert!(has(2, direct_eval) && !has(2, arrow) && !has(2, this));
    assert!(has(3, arrow | this), "new.target counts as this");
    assert!(has(4, arrow | this), "super.x counts as this");
    assert!(has(5, arrow | this), "super() counts as this");
    assert!(has(6, arrow | direct_eval) && !has(6, this));
    assert!(has(7, arrow) && !has(7, FunctionFlags::SIMPLE_PARAMS));
    // The arrow inside `i`, then `i`.
    assert!(has(8, arrow | this | arguments | FunctionFlags::STRICT));
    assert!(has(
        9,
        this | arguments | FunctionFlags::STRICT | FunctionFlags::SIMPLE_PARAMS
    ));
    assert!(!has(9, arrow) && !has(9, direct_eval));
    for index in 0..8 {
        assert!(!has(index, FunctionFlags::STRICT));
    }
    let names: Vec<Option<String>> = program
        .functions()
        .iter()
        .map(|function| function.name.map(|name| program.text(name).into_owned()))
        .collect();
    assert_eq!(names[2].as_deref(), Some("c"));
    assert_eq!(names[9].as_deref(), Some("i"));
    assert!(names.iter().filter(|name| name.is_none()).count() == 8);
}

// ----- the Function constructors -----

#[test]
fn dynamic_function_source_is_the_text_of_the_specification() {
    assert_eq!(
        dynamic_function_source("a, b", "return a + b", Normal),
        "function anonymous(a, b\n) {\nreturn a + b\n}"
    );
    assert_eq!(
        dynamic_function_source("a, b", "yield a", Generator),
        "function* anonymous(a, b\n) {\nyield a\n}"
    );
    assert_eq!(
        dynamic_function_source("a", "await a", Async),
        "async function anonymous(a\n) {\nawait a\n}"
    );
    assert_eq!(
        dynamic_function_source("a", "yield await a", AsyncGenerator),
        "async function* anonymous(a\n) {\nyield await a\n}"
    );
    assert_eq!(
        dynamic_function_source("", "", Normal),
        "function anonymous(\n) {\n\n}"
    );
    // Nothing is checked or changed.
    assert_eq!(
        dynamic_function_source("/*", "*/){\u{2028}é", AsyncGenerator),
        "async function* anonymous(/*\n) {\n*/){\u{2028}é\n}"
    );
}

#[test]
fn function_parts_accepted_for_every_kind() {
    accept_parts(
        &KINDS,
        &[
            ("", ""),
            ("a", "return a"),
            ("a, b", "return a + b"),
            ("a,b", ""),
            ("a /* c */, b", "return b"),
            ("a //", "return a"),
            ("a // c\n, b", ""),
            ("//", ""),
            ("/* only a comment */", ""),
            ("a,", ""),
            ("...rest", "return rest"),
            ("a, ...rest", ""),
            ("a = 1, {b, c} = {}, [d] = []", "return d"),
            ("a = function () { return 1 }", ""),
            ("a = () => { }", ""),
            ("a = (1, 2)", ""),
            ("a = ')'", ""),
            ("a = /\\)/", ""),
            ("a = `)${1}{`", ""),
            ("a = new.target", ""),
            ("", "return new.target"),
            ("", "return () => new.target"),
            ("", "// comment"),
            ("", "/* c */"),
            ("\n", "\n"),
            ("a\n", "\nreturn a\n"),
            ("", "'use strict'; return this"),
            ("a, b", "'use strict'; return a"),
            ("", "-->"),
            ("", "--> x"),
            ("\n-->", ""),
            ("<!--", ""),
            ("", "<!--"),
            ("", "<!-- x\nreturn 1"),
            ("", "return 1 //"),
            ("", "function g() {} return g"),
            ("a", "var a"),
            ("a", "function a() {}"),
            ("a", "{ let a }"),
            ("a, a", ""),
            ("", "let x; { let x }"),
            ("", "return `${1}`"),
            ("", "return /x/.test('x')"),
            ("", "/x/.test('x')"),
            ("", "return function () { return arguments }"),
            ("", "return arguments.length + this.x"),
            ("", "a: for (;;) break a"),
            ("", "return"),
            ("", "return\n1"),
            ("", "if (a) return 1; else return 2"),
            ("", "x = 1\n++y"),
            ("", "do ; while (0)"),
            (
                "",
                "class A extends B { constructor() { super() } m() { super.x } }",
            ),
            ("", "({ m() { super.x } })"),
            ("", "return eval('1')"),
            ("", "anonymous"),
            ("anonymous", "return anonymous"),
            ("", "var anonymous; let b"),
            ("", "using x = y"),
            ("", "return function* () { yield 1 }"),
            ("", "return async () => await 1"),
            ("eval, arguments", ""),
            ("", "with (a) b"),
            ("", "010"),
        ],
    );
}

#[test]
fn function_parts_rejected_for_every_kind() {
    reject_parts(
        &KINDS,
        &[
            // Texts that only parse when joined.
            ("/*", "*/){"),
            ("a = 1) { /*", "*/ }"),
            ("", "}; x = function(){"),
            ("", "}); (function(){"),
            ("a) { return 1; } function g(", ""),
            ("a", "} function g() {"),
            ("a) {", ""),
            ("a\n) {\n", ""),
            ("", "}"),
            ("", "{"),
            ("", "} //"),
            ("", "\n}\n{"),
            ("", "return 1; //\n}"),
            ("(", ")"),
            (")", ""),
            ("a = {", "}"),
            ("a = [", "]"),
            ("a = (", ")"),
            ("a = function () {", "}"),
            ("a = `", "`"),
            ("a = '", "'"),
            ("a = \"", "\""),
            ("a = /", "/"),
            ("a = ", "1"),
            ("a =", ""),
            ("/*", ""),
            ("", "/*"),
            ("//", "*/"),
            ("", "return 1; */"),
            ("", "function g() {"),
            ("", "`"),
            ("", "'"),
            // Not parameters.
            ("a,,b", ""),
            (",", ""),
            ("a b", ""),
            ("...a, b", ""),
            ("...a,", ""),
            ("a.b", ""),
            ("a()", ""),
            ("1", ""),
            ("'a'", ""),
            ("this", ""),
            ("a;", ""),
            ("-->", ""),
            ("#!", ""),
            ("#!\n_", ""),
            ("", "#!"),
            ("", "#!\n_"),
            // Early errors of the function as a whole.
            ("a, a", "'use strict'"),
            ("a = 1", "'use strict'"),
            ("...a", "'use strict'"),
            ("{a}", "'use strict'"),
            ("eval", "'use strict'"),
            ("arguments", "'use strict'"),
            ("a", "'use strict'; with (a) {}"),
            ("", "'use strict'; 010"),
            ("", "'use strict'; var public"),
            ("a, a = 1", ""),
            ("a, ...a", ""),
            ("{a, a}", ""),
            ("a", "let a"),
            ("a", "const a = 1"),
            ("a", "class a {}"),
            ("{a}", "let a"),
            ("[a = 1]", "let a"),
            ("...a", "let a"),
            ("", "let a; var a"),
            ("", "let a; let a"),
            // `super` has nothing to refer to.
            ("", "super.x"),
            ("", "super[x]"),
            ("", "super()"),
            ("a = super.x", ""),
            ("a = super()", ""),
            ("", "return () => super.x"),
            ("", "return () => super()"),
            // Not a function body.
            ("", "import x from 'y'"),
            ("", "export var x"),
            ("", "import.meta"),
            ("", "break"),
            ("", "continue"),
            ("", "this.#x"),
            ("", "a: a: ;"),
        ],
    );
}

#[test]
fn function_parts_know_yield_and_await_by_kind() {
    // (parameters, body, accepted as Normal, Generator, Async, AsyncGenerator)
    let cases: &[(&str, &str, [bool; 4])] = &[
        ("", "yield 1", [false, true, false, true]),
        ("", "yield", [true, true, true, true]),
        ("", "yield* x", [true, true, true, true]),
        ("", "yield yield 1", [false, true, false, true]),
        ("", "var yield", [true, false, true, false]),
        ("", "yield: 1", [true, false, true, false]),
        ("", "function yield() {}", [true, false, true, false]),
        ("yield", "", [true, false, true, false]),
        ("a = yield", "", [true, false, true, false]),
        ("a = yield 1", "", [false, false, false, false]),
        ("{ yield }", "", [true, false, true, false]),
        ("", "await 1", [false, false, true, true]),
        ("", "await", [true, true, false, false]),
        ("", "var await", [true, true, false, false]),
        ("", "await: 1", [true, true, false, false]),
        ("", "function await() {}", [true, true, false, false]),
        ("await", "", [true, true, false, false]),
        ("a = await", "", [true, true, false, false]),
        ("a = await 1", "", [false, false, false, false]),
        ("", "for await (x of y);", [false, false, true, true]),
        ("", "await using x = y", [false, false, true, true]),
        ("", "yield await 1", [false, false, false, true]),
        // In a generator that is not async, `await(...)` is a call.
        ("", "await (yield 1)", [false, true, false, true]),
        ("yield", "'use strict'", [false, false, false, false]),
        ("", "'use strict'; yield", [false, true, false, true]),
        ("", "'use strict'; await", [true, true, false, false]),
        // Functions inside start over.
        ("", "return function* () { yield 1 }", [true; 4]),
        ("", "return async function () { await 1 }", [true; 4]),
        ("a = function* () { yield 1 }", "", [true; 4]),
        ("a = async () => await 1", "", [true; 4]),
        ("", "return function () { var yield, await }", [true; 4]),
    ];
    let mut wrong = Vec::new();
    for &(params, body, expected) in cases {
        for (kind, expected) in KINDS.into_iter().zip(expected) {
            let result = parse_function_parts(params, body, kind);
            if result.is_ok() != expected {
                wrong.push(format!(
                    "{kind:?} ({params:?}, {body:?}): expected {}, got {}",
                    if expected { "a function" } else { "an error" },
                    match &result {
                        Ok(_) => "a function".to_string(),
                        Err(errors) => errors[0].to_string(),
                    }
                ));
            }
            if let Ok(program) = result {
                function_of(&program, params, body, kind);
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn function_parts_give_one_function_expression() {
    for kind in KINDS {
        let (params, body) = ("a, b", "return a + b");
        let text = dynamic_function_source(params, body, kind);
        let program = parse_function_parts(params, body, kind).unwrap();
        let function = function_of(&program, params, body, kind);
        assert_eq!(program.functions().len(), 1);
        assert!(function.flags.contains(FunctionFlags::SIMPLE_PARAMS));
        for unset in [
            FunctionFlags::STRICT,
            FunctionFlags::USES_ARGUMENTS,
            FunctionFlags::USES_THIS,
            FunctionFlags::DIRECT_EVAL,
        ] {
            assert!(!function.flags.contains(unset), "{:?}", function.flags);
        }
        // Spans are offsets into the text of `dynamic_function_source`.
        let parameters = program.list(function.params);
        assert_eq!(parameters.len(), 2);
        for (parameter, name) in parameters.iter().zip(["a", "b"]) {
            let NodeKind::BindingIdent(atom) = program.kind(*parameter) else {
                panic!("not a plain parameter");
            };
            assert_eq!(program.text(atom), name);
            assert_eq!(slice(&text, program.span(*parameter)), name);
        }
        let NodeKind::FunctionBody { body: statements } = program.kind(function.body) else {
            panic!("no body");
        };
        let statements = program.list(statements);
        assert_eq!(statements.len(), 1);
        assert!(matches!(
            program.kind(statements[0]),
            NodeKind::Return { argument: Some(_) }
        ));
        assert_eq!(slice(&text, program.span(statements[0])), "return a + b");
        assert_eq!(
            slice(&text, program.span(function.body)),
            "{\nreturn a + b\n}"
        );
        // The name of the text is not a binding: not in the record, and the
        // only identifiers named so are those the texts themselves hold.
        assert_eq!(function.name, None);
        assert!(
            !program
                .nodes()
                .iter()
                .any(|node| matches!(node.kind, NodeKind::BindingIdent(atom) | NodeKind::Ident(atom) if program.text(atom) == "anonymous"))
        );
    }
}

#[test]
fn function_parts_set_the_function_flags() {
    for kind in KINDS {
        let flags = |params: &str, body: &str| {
            let program = parse_function_parts(params, body, kind)
                .unwrap_or_else(|errors| panic!("{kind:?} ({params:?}, {body:?}): {}", errors[0]));
            let function = function_of(&program, params, body, kind);
            (function.flags, program.list(function.params).len())
        };
        let (empty, count) = flags("", "");
        assert!(empty.contains(FunctionFlags::SIMPLE_PARAMS));
        assert_eq!(count, 0);

        let (strict, count) = flags("a, b, c", "'use strict'; return a");
        assert!(strict.contains(FunctionFlags::STRICT | FunctionFlags::SIMPLE_PARAMS));
        assert_eq!(count, 3);
        // A directive must come first to be one.
        let (late, _) = flags("", "0; 'use strict'");
        assert!(!late.contains(FunctionFlags::STRICT));
        let (commented, _) = flags("", "// first\n'use strict'");
        assert!(commented.contains(FunctionFlags::STRICT));

        for (params, expected) in [
            ("a = 1", 1),
            ("...a", 1),
            ("{a}, b", 2),
            ("[a], b, c", 3),
            ("a, b = a, ...c", 3),
        ] {
            let (flags, count) = flags(params, "");
            assert!(!flags.contains(FunctionFlags::SIMPLE_PARAMS), "{params}");
            assert_eq!(count, expected, "{params}");
        }
        let (trailing, count) = flags("a, b,", "");
        assert!(trailing.contains(FunctionFlags::SIMPLE_PARAMS));
        assert_eq!(count, 2);
        let (commented, count) = flags("a /* b */, c // d", "");
        assert!(commented.contains(FunctionFlags::SIMPLE_PARAMS));
        assert_eq!(count, 2);

        let (uses, _) = flags("", "return arguments[0] + this.x");
        assert!(uses.contains(FunctionFlags::USES_ARGUMENTS | FunctionFlags::USES_THIS));
        assert!(!uses.contains(FunctionFlags::DIRECT_EVAL));
        let (through_arrow, _) = flags("", "return () => arguments");
        assert!(through_arrow.contains(FunctionFlags::USES_ARGUMENTS));
        assert!(!through_arrow.contains(FunctionFlags::USES_THIS));
        let (in_parameters, _) = flags("a = arguments, b = this", "");
        assert!(in_parameters.contains(FunctionFlags::USES_ARGUMENTS | FunctionFlags::USES_THIS));
        let (hidden, _) = flags("", "return function () { return arguments + this }");
        assert!(!hidden.contains(FunctionFlags::USES_ARGUMENTS));
        assert!(!hidden.contains(FunctionFlags::USES_THIS));
        let (new_target, _) = flags("", "return new.target");
        assert!(new_target.contains(FunctionFlags::USES_THIS));
        let (direct, _) = flags("", "return eval('1')");
        assert!(direct.contains(FunctionFlags::DIRECT_EVAL));
        let (nested, _) = flags("", "return function () { eval('1') }");
        assert!(nested.contains(FunctionFlags::DIRECT_EVAL));
        let (indirect, _) = flags("", "return (0, eval)('1')");
        assert!(!indirect.contains(FunctionFlags::DIRECT_EVAL));
    }
}

#[test]
fn function_parts_errors_point_into_the_whole_text() {
    for kind in KINDS {
        let prefix = kind_prefix(kind).len() + " anonymous(".len();
        // In the parameters alone.
        let (params, body) = ("a b", "");
        let text = dynamic_function_source(params, body, kind);
        let errors = parse_function_parts(params, body, kind).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].span.start as usize, prefix + 2, "{}", errors[0]);
        assert_eq!(slice(&text, errors[0].span), "b");

        let (params, body) = ("a, /* b", "*/ c");
        let text = dynamic_function_source(params, body, kind);
        let errors = parse_function_parts(params, body, kind).unwrap_err();
        assert_eq!(slice(&text, errors[0].span), "/*");
        assert!(
            errors[0].message.contains("Unterminated comment"),
            "{}",
            errors[0]
        );

        // In the body alone.
        let (params, body) = ("a, b", "x = ;");
        let text = dynamic_function_source(params, body, kind);
        let errors = parse_function_parts(params, body, kind).unwrap_err();
        assert_eq!(slice(&text, errors[0].span), ";");
        assert_eq!(
            errors[0].span.start as usize,
            prefix + params.len() + "\n) {\n".len() + 4
        );

        let (params, body) = ("a", "}; x = function () {");
        let text = dynamic_function_source(params, body, kind);
        let errors = parse_function_parts(params, body, kind).unwrap_err();
        assert_eq!(slice(&text, errors[0].span), "}");
        assert_eq!(
            errors[0].span.start as usize,
            prefix + params.len() + "\n) {\n".len()
        );

        // In the function as a whole.
        let (params, body) = ("first, second", "let second");
        let text = dynamic_function_source(params, body, kind);
        let errors = parse_function_parts(params, body, kind).unwrap_err();
        assert_eq!(slice(&text, errors[0].span), "second");
        assert_eq!(
            errors[0].span.start as usize,
            text.rfind("second").unwrap(),
            "{}",
            errors[0]
        );
        assert!(
            errors[0].message.contains("already been declared"),
            "{}",
            errors[0]
        );

        let (params, body) = ("a, a", "'use strict'");
        let errors = parse_function_parts(params, body, kind).unwrap_err();
        assert!(
            errors[0].message.contains("Duplicate parameter"),
            "{}",
            errors[0]
        );
        assert_eq!(errors[0].span.start as usize, prefix + 3);
    }
}

// ----- the string table -----

#[test]
fn interner_lookup_finds_without_adding() {
    let mut interner = Interner::new();
    let initial = interner.len();
    assert!(!interner.is_empty());

    // The well-known atoms are there from the start.
    assert_eq!(interner.lookup("eval"), Some(atoms::EVAL));
    assert_eq!(interner.lookup("arguments"), Some(atoms::ARGUMENTS));
    assert_eq!(interner.lookup("break"), Some(atoms::BREAK));
    assert_eq!(interner.lookup("constructor"), Some(atoms::CONSTRUCTOR));
    assert_eq!(interner.lookup("__proto__"), Some(atoms::PROTO));
    assert_eq!(interner.lookup("*default*"), Some(atoms::STAR_DEFAULT));
    assert_eq!(interner.lookup(""), Some(atoms::EMPTY));

    // Absent names stay absent.
    for name in [
        "nope",
        "Eval",
        "eval ",
        "eva",
        "anonymous",
        "π",
        "\u{1F600}",
    ] {
        assert_eq!(interner.lookup(name), None, "{name}");
        assert_eq!(interner.lookup(name), None, "{name}");
    }
    assert_eq!(interner.len(), initial);

    // Present once interned, with the same atom.
    let nope = interner.intern("nope");
    assert_eq!(interner.len(), initial + 1);
    assert_eq!(interner.lookup("nope"), Some(nope));
    assert_eq!(interner.lookup("nop"), None);
    assert_eq!(interner.lookup("nope "), None);
    let pi = interner.intern("π");
    assert_eq!(interner.lookup("π"), Some(pi));
    assert_eq!(interner.len(), initial + 2);

    // Across growth of the table.
    let made: Vec<_> = (0..5000)
        .map(|i| interner.intern(&format!("name{i}")))
        .collect();
    let full = interner.len();
    assert_eq!(full, initial + 2 + 5000);
    for (i, atom) in made.iter().enumerate() {
        assert_eq!(interner.lookup(&format!("name{i}")), Some(*atom));
        assert_eq!(interner.lookup(&format!("other{i}")), None);
    }
    assert_eq!(interner.lookup("eval"), Some(atoms::EVAL));
    assert_eq!(interner.lookup("nope"), Some(nope));
    assert_eq!(interner.len(), full);
}

#[test]
fn interner_lookup_on_a_program() {
    let program = parse_script("var foo = bar.baz; 'text'; `chunk`; ({ key: 1n });").unwrap();
    let atoms_before = program.atoms().len();
    for name in ["foo", "bar", "baz", "text", "chunk", "key", "1"] {
        let atom = program
            .atoms()
            .lookup(name)
            .unwrap_or_else(|| panic!("{name} is not interned"));
        assert_eq!(program.text(atom), name);
        assert_eq!(program.atoms().as_str(atom), Some(name));
    }
    for name in ["qux", "Foo", "fo", "foo ", "var foo"] {
        assert_eq!(program.atoms().lookup(name), None, "{name}");
    }
    assert_eq!(program.atoms().lookup("var"), Some(atoms::VAR));
    assert_eq!(program.atoms().len(), atoms_before);

    // The name of a dynamic function's text is only skipped, the names of
    // its parts are there.
    let program = parse_function_parts("left, right", "return left", Normal).unwrap();
    assert!(program.atoms().lookup("left").is_some());
    assert!(program.atoms().lookup("right").is_some());
    assert_eq!(program.atoms().lookup("middle"), None);
}

// ----- robustness -----

/// `open` repeated `n` times, `middle`, then `close` repeated `n` times.
fn nested(open: &str, middle: &str, close: &str, n: usize) -> String {
    let mut source = String::with_capacity((open.len() + close.len()) * n + middle.len());
    for _ in 0..n {
        source.push_str(open);
    }
    source.push_str(middle);
    for _ in 0..n {
        source.push_str(close);
    }
    source
}

fn all_contexts() -> impl Iterator<Item = EvalContext> {
    (0..32u32).map(|bits| EvalContext {
        strict: bits & 1 != 0,
        in_function: bits & 2 != 0,
        in_method: bits & 4 != 0,
        in_derived_constructor: bits & 8 != 0,
        in_class_field_initializer: bits & 16 != 0,
    })
}

const TOO_DEEP: &str = "Program is nested too deeply";

/// Holds a text of 1 GiB, so it runs on request only:
/// `cargo test -p feather-js --release --test dynamic -- --ignored`.
#[test]
#[ignore = "allocates 1 GiB"]
fn texts_over_the_size_limit_are_refused() {
    let too_large = |result: Result<Program, Vec<feather_js::SyntaxError>>| {
        let errors = result.unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].message, "Source text is too large");
        assert_eq!(errors[0].span, Span::default());
    };
    let huge = " ".repeat(MAX_SOURCE_BYTES + 1);
    too_large(parse_eval(&huge, plain()));
    too_large(parse_function_parts(&huge, "", Normal));
    too_large(parse_function_parts("", &huge, Normal));
    // The limit is on the whole text of the function: neither part is over
    // it here, their sum is, and with the text around them a sum just
    // under it is too.
    let half = &huge[..MAX_SOURCE_BYTES / 2 + 1];
    too_large(parse_function_parts(half, half, AsyncGenerator));
    let (left, right) = huge[..MAX_SOURCE_BYTES - 4].split_at(1000);
    too_large(parse_function_parts(left, right, Normal));
}

#[test]
fn deep_nesting_is_an_error_not_a_stack_overflow() {
    let levels = 10_000;
    let shapes = [
        ("(", "1", ")"),
        ("[", "1", "]"),
        ("{", "", "}"),
        ("x={a:", "1", "}"),
        ("f(", "1", ")"),
        ("a=>", "a", ""),
        ("!", "x", ""),
        ("function f(){", "", "}"),
        ("(function(a=", "1", "){})"),
        ("`${", "1", "}`"),
        ("if(a)", ";", ""),
    ];
    for (open, middle, close) in shapes {
        let deep = nested(open, middle, close, levels);
        let unclosed = open.repeat(levels);
        for context in [plain(), strict(), in_field_initializer()] {
            let errors = parse_eval(&deep, context).unwrap_err();
            assert_eq!(errors[0].message, TOO_DEEP, "{open:?}");
            assert!(parse_eval(&unclosed, context).is_err(), "{open:?} unclosed");
        }
        for kind in KINDS {
            // In the body.
            let errors = parse_function_parts("a", &deep, kind).unwrap_err();
            assert_eq!(errors[0].message, TOO_DEEP, "{open:?} in a body");
            let errors = parse_function_parts("a", &format!("return {deep}"), kind);
            assert!(errors.is_err(), "{open:?} after return");
            assert!(parse_function_parts("", &unclosed, kind).is_err());
        }
    }
    // In the parameters: as a default value and as a pattern.
    let parens = nested("(", "1", ")", levels);
    for kind in KINDS {
        for params in [
            format!("a = {parens}"),
            format!("a, b = {}", nested("[", "1", "]", levels)),
            nested("[", "a", "]", levels),
            nested("{a:", "a", "}", levels),
            format!("a = {}", nested("function(b=", "1", "){}", levels)),
            "(".repeat(levels),
            "[".repeat(levels),
            "a = ".repeat(levels),
        ] {
            let result = parse_function_parts(&params, "", kind);
            assert!(result.is_err(), "{kind:?} {:.20}", params);
        }
        let errors = parse_function_parts(&format!("a = {parens}"), "", kind).unwrap_err();
        assert_eq!(errors[0].message, TOO_DEEP);
        // Both at once, and one hundred thousand.
        assert!(parse_function_parts(&format!("a = {parens}"), &parens, kind).is_err());
        let deeper = nested("(", "1", ")", 100_000);
        assert!(parse_function_parts(&format!("a = {deeper}"), "", kind).is_err());
        assert!(parse_function_parts("", &deeper, kind).is_err());
    }
    for context in all_contexts() {
        let errors = parse_eval(&parens, context).unwrap_err();
        assert_eq!(errors[0].message, TOO_DEEP);
    }
    assert!(parse_eval(&nested("(", "1", ")", 100_000), plain()).is_err());
}

#[test]
fn nesting_within_the_limit_is_accepted_on_any_stack() {
    // 700 levels of parentheses need the deep stack; the answer is the same
    // from a thread with a small one, for every entry point.
    assert!(u32::try_from(700 * 3).unwrap() < MAX_NESTING_DEPTH);
    let parens = nested("(", "1", ")", 700);
    let blocks = nested("{", "", "}", 2_000);
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            for context in [plain(), in_field_initializer()] {
                for source in [&parens, &blocks] {
                    let program = parse_eval(source, context)
                        .unwrap_or_else(|errors| panic!("{}", errors[0]));
                    assert!(program.node_count() > 700);
                    assert_eq!(program.strict, context.strict);
                }
            }
            for kind in KINDS {
                let params = format!("a = {parens}, b");
                let body = format!("return {parens}; {blocks}");
                let program = parse_function_parts(&params, &body, kind)
                    .unwrap_or_else(|errors| panic!("{}", errors[0]));
                let function = function_of(&program, &params, &body, kind);
                assert_eq!(program.list(function.params).len(), 2);
                assert!(program.node_count() > 3 * 700);
                // Too deep and too deep for the inline stack are different
                // things: an error in a deep text is still found.
                let errors =
                    parse_function_parts(&params, &format!("{body} }}"), kind).unwrap_err();
                assert_ne!(errors[0].message, TOO_DEEP);
                let errors = parse_function_parts(&format!("{params} c"), &body, kind).unwrap_err();
                assert_ne!(errors[0].message, TOO_DEEP);
            }
        })
        .unwrap();
    handle.join().unwrap();
}

/// Small deterministic generator (xorshift), so failures reproduce.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }

    fn soup(&mut self, fragments: &[&str], most: usize) -> String {
        let pieces = self.below(most + 1);
        let mut source = String::new();
        for _ in 0..pieces {
            source.push_str(self.pick(fragments));
        }
        source
    }
}

/// The fragments of `tests/robustness.rs`.
const FRAGMENTS: &[&str] = &[
    "a",
    "b",
    "x1",
    "0",
    "1.5",
    "0x1f",
    "1n",
    "08",
    "1e3",
    "'s'",
    "\"t\"",
    "`",
    "${",
    "}",
    "{",
    "(",
    ")",
    "[",
    "]",
    ";",
    ",",
    ".",
    "?.",
    "...",
    ":",
    "?",
    "=",
    "=>",
    "==",
    "===",
    "+",
    "-",
    "*",
    "**",
    "/",
    "%",
    "++",
    "--",
    "<",
    ">",
    "<<",
    ">>>",
    "&",
    "|",
    "^",
    "!",
    "~",
    "&&",
    "||",
    "??",
    "+=",
    "**=",
    "??=",
    "&&=",
    "||=",
    "/=",
    "\n",
    " ",
    "\t",
    "\r\n",
    "\u{2028}",
    "\u{FEFF}",
    "var ",
    "let ",
    "const ",
    "function ",
    "function* ",
    "async ",
    "await ",
    "yield ",
    "class ",
    "extends ",
    "super",
    "static ",
    "new ",
    "new.target",
    "delete ",
    "typeof ",
    "void ",
    " in ",
    " of ",
    " instanceof ",
    "if ",
    "else ",
    "for ",
    "while ",
    "do ",
    "break ",
    "continue ",
    "return ",
    "throw ",
    "try ",
    "catch ",
    "finally ",
    "switch ",
    "case ",
    "default ",
    "with ",
    "this",
    "null",
    "true",
    "false",
    "import ",
    "export ",
    "from ",
    " as ",
    "get ",
    "set ",
    "#p",
    "eval",
    "arguments",
    "enum",
    "debugger",
    "'use strict';",
    "\\u0061",
    "\\u{62}",
    "\\",
    "\\u",
    "\\x",
    "'",
    "\"",
    "/*",
    "*/",
    "//",
    "<!--",
    "-->",
    "#!",
    "@",
    "#",
    "\u{0}",
    "\u{7f}",
    "\u{a0}",
    "\u{2029}",
    "\u{1F600}",
    "\u{D7FF}",
    "\u{FFFD}",
    "é",
    "π",
    "\u{200D}",
    "/[/]/",
    "/(?<n>a)\\k<n>/u",
    "/a/gimsuyd",
    "/[\\p{L}--[a-z]]/v",
    "__proto__",
    "constructor",
    "prototype",
    "import.meta",
    "import(",
    "for await (",
    "static {",
    "async () => ",
    "label: ",
    "`a${",
    "}b`",
    // What matters to these entry points in particular.
    "super.x",
    "super()",
    "() => ",
    "anonymous",
    "\n) {\n",
    "\n}",
    ") {",
    "function anonymous(",
];

/// Statements and expressions that parse more often than the soup does.
const LIKELY: &[&str] = &[
    "a",
    "b = 1",
    "{c}",
    "[d]",
    "...e",
    "yield",
    "await",
    "a = yield",
    "b = await 1",
    "arguments",
    "eval",
    "/* c */",
    "// c\n",
    "a = super.x",
    "f = () => new.target",
    "g = function () { return this }",
    "a = `${b}`",
    "a = /)/",
    "\n",
    "-->",
    "<!--",
    "{ a, b: [c] = [] }",
    "a = arguments",
];

const LIKELY_STATEMENTS: &[&str] = &[
    "return a;",
    "return",
    "var a = 1;",
    "let b;",
    "const c = 2;",
    "'use strict';",
    "yield a;",
    "await a;",
    "yield",
    "await",
    "new.target;",
    "super.x;",
    "super();",
    "arguments;",
    "this;",
    "eval('1');",
    "() => arguments;",
    "() => new.target;",
    "() => super.x;",
    "function g() { return arguments }",
    "class A extends B { constructor() { super() } }",
    "with (a) b;",
    "{ }",
    "}",
    "{",
    "/* c */",
    "// c\n",
    "-->",
    "\n",
    "if (a) return; else b;",
    "for (const x of y) ;",
    "for await (const x of y) ;",
    "a: while (1) break a;",
    "delete a;",
    "var yield, await;",
];

fn shown(program: &Program) -> String {
    let dump = program.dump(DumpOptions::default());
    assert!(!dump.is_empty());
    dump
}

#[test]
fn token_soup_into_eval() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let contexts: Vec<EvalContext> = all_contexts().collect();
    let mut accepted = 0usize;
    for round in 0..30_000 {
        let source = if round % 3 == 0 {
            let mut source = String::new();
            for _ in 0..rng.below(6) {
                source.push_str(rng.pick(LIKELY_STATEMENTS));
                source.push(' ');
            }
            source
        } else {
            rng.soup(FRAGMENTS, 24)
        };
        // Without a context, eval code is the script it looks like.
        let as_script = parse_script(&source);
        let as_eval = parse_eval(&source, plain());
        match (&as_script, &as_eval) {
            (Ok(script), Ok(eval)) => assert_eq!(shown(script), shown(eval), "{source:?}"),
            (Err(script), Err(eval)) => assert_eq!(script, eval, "{source:?}"),
            _ => panic!("script and plain eval disagree on {source:?}"),
        }
        // A strict context is a directive in front, except that a hashbang
        // must come first.
        if !source.starts_with("#!") {
            let with_directive = parse_script(&format!("'use strict';\n{source}"));
            let strict_eval = parse_eval(&source, strict());
            assert_eq!(
                with_directive.is_ok(),
                strict_eval.is_ok(),
                "strict eval of {source:?}"
            );
            if let Ok(program) = strict_eval {
                assert!(program.strict);
            }
        }
        // Any context: no panic, a tree that prints, and flags that only
        // ever allow more.
        let context = contexts[rng.below(contexts.len())];
        if let Ok(program) = parse_eval(&source, context) {
            accepted += 1;
            shown(&program);
            assert_eq!(program.kind, SourceKind::Script);
            assert!(program.strict || !context.strict);
            let generous = EvalContext {
                strict: context.strict,
                in_function: true,
                in_method: true,
                in_derived_constructor: true,
                in_class_field_initializer: false,
            };
            assert!(
                parse_eval(&source, generous).is_ok(),
                "{context:?} accepts {source:?}, the most generous context does not"
            );
        } else if as_script.is_ok() && !context.strict && !context.in_class_field_initializer {
            panic!("{context:?} refuses the valid script {source:?}");
        }
    }
    println!("{accepted} of 30000 eval texts accepted in a random context");
    assert!(accepted > 3_000, "only {accepted} accepted");
    // Arbitrary code points, including controls and unassigned ones.
    for _ in 0..10_000 {
        let length = rng.below(40);
        let source: String = (0..length)
            .map(|_| {
                let range = [0x80u32, 0x80, 0x800, 0x3000, 0x11_0000][rng.below(5)];
                char::from_u32(rng.below(range as usize) as u32).unwrap_or('\u{FFFD}')
            })
            .collect();
        let context = contexts[rng.below(contexts.len())];
        if let Ok(program) = parse_eval(&source, context) {
            shown(&program);
        }
    }
}

/// Parses the parts, checks what holds for every outcome and returns whether
/// they were accepted.
fn exercise_parts(params: &str, body: &str, kind: DynamicFunctionKind) -> bool {
    let text = dynamic_function_source(params, body, kind);
    match parse_function_parts(params, body, kind) {
        Ok(program) => {
            function_of(&program, params, body, kind);
            shown(&program);
            // What the three parses accept is a function expression.
            assert!(
                parse_script(&format!("({text})")).is_ok(),
                "{kind:?} ({params:?}, {body:?}) is not an expression"
            );
            true
        }
        Err(errors) => {
            assert_eq!(errors.len(), 1);
            let span = errors[0].span;
            assert!(
                span.start <= span.end && span.end as usize <= text.len(),
                "{span:?} outside {text:?}"
            );
            false
        }
    }
}

#[test]
fn token_soup_into_function_parts() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let mut accepted = 0usize;
    let mut check = |params: &str, body: &str, kind: DynamicFunctionKind| {
        accepted += usize::from(exercise_parts(params, body, kind));
    };
    for round in 0..30_000 {
        let kind = KINDS[rng.below(4)];
        let params = match round % 3 {
            0 => rng.soup(FRAGMENTS, 8),
            _ => {
                let mut params = String::new();
                for index in 0..rng.below(4) {
                    if index > 0 {
                        params.push(',');
                    }
                    params.push_str(rng.pick(LIKELY));
                }
                params
            }
        };
        let body = match round % 4 {
            0 | 1 => rng.soup(FRAGMENTS, 16),
            _ => {
                let mut body = String::new();
                for _ in 0..rng.below(5) {
                    body.push_str(rng.pick(LIKELY_STATEMENTS));
                    body.push(' ');
                }
                body
            }
        };
        check(&params, &body, kind);
        // One text cut in two at every kind of place.
        let whole = format!("{params}{body}");
        let cuts: Vec<usize> = whole.char_indices().map(|(i, _)| i).collect();
        if let Some(&cut) = cuts.get(rng.below(cuts.len().max(1))) {
            check(&whole[..cut], &whole[cut..], kind);
        }
    }
    println!("{accepted} of 60000 pairs of parts accepted");
    assert!(accepted > 3_000, "only {accepted} accepted");
    // A text that would be a function if the parts were only joined is not
    // one: every way of cutting a valid text in two, moved off its seam.
    for kind in KINDS {
        let params = "a, b = (1, 2), {c}";
        let body = "if (a) { return b } return function () { return c }";
        assert!(exercise_parts(params, body, kind));
        let seam = format!("{params}\n) {{\n{body}");
        for (cut, _) in seam.char_indices() {
            let (left, right) = (&seam[..cut], &seam[cut..]);
            let ok = parse_function_parts(left, right, kind).is_ok();
            assert!(!ok, "{kind:?} accepts {left:?} with {right:?}");
        }
    }
    // Arbitrary code points.
    for _ in 0..10_000 {
        let mut text = || -> String {
            let length = rng.below(20);
            (0..length)
                .map(|_| {
                    let range = [0x80u32, 0x80, 0x800, 0x3000, 0x11_0000][rng.below(5)];
                    char::from_u32(rng.below(range as usize) as u32).unwrap_or('\u{FFFD}')
                })
                .collect()
        };
        let (params, body) = (text(), text());
        let kind = KINDS[params.len() % 4];
        if let Ok(program) = parse_function_parts(&params, &body, kind) {
            function_of(&program, &params, &body, kind);
        }
    }
}

#[test]
fn odd_inputs() {
    let odd = [
        "",
        " ",
        "\u{FEFF}",
        "\0",
        "#!",
        "#!\n",
        "\\",
        "\\u{",
        "'\\uD800'",
        "/",
        "/=",
        "/[",
        "`${",
        "`${`${`${",
        "0x",
        "...",
        "?.",
        "#",
        "#a",
        "@",
        "<!--",
        "-->",
        "/*",
        "/**/-->",
        "'",
        "\"\\",
        "'\\\r\n",
        "\u{2028}",
        "\r",
        "\n) {\n",
        "\n}",
        "}",
        "{",
        ")",
        "(",
        "anonymous",
        "function anonymous(",
    ];
    for first in odd {
        for context in all_contexts() {
            if let Ok(program) = parse_eval(first, context) {
                shown(&program);
            }
        }
        for second in odd {
            for kind in KINDS {
                if let Ok(program) = parse_function_parts(first, second, kind) {
                    function_of(&program, first, second, kind);
                }
            }
        }
    }
    // Long runs of one character.
    for piece in ["a", " ", "\n", ";", "'", "\\", "/", "-", "!", "`", "#", ","] {
        let run = piece.repeat(20_000);
        let _ = parse_eval(&run, in_field_initializer());
        for kind in KINDS {
            let _ = parse_function_parts(&run, &run, kind);
        }
    }
}
