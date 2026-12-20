//! Feather engine: JavaScript. A lexer and parser that give a compact
//! syntax tree, and an interpreter (register bytecode, a garbage-collected
//! heap, the start of the library) that runs it.
//!
//! ```
//! let program = feather_js::parse_script("let answer = 6 * 7;").unwrap();
//! assert_eq!(program.body().len(), 1);
//! assert!(feather_js::parse_script("let let = 1;").is_err());
//!
//! use feather_js::{Agent, Limits, NoHost};
//! let mut agent = Agent::new(Limits::default());
//! let mut host = NoHost;
//! let mut cx = agent.cx(&mut host);
//! let realm = cx.create_realm();
//! let value = cx.eval_script("var answer = 6 * 7; answer + '!'", realm).ok().unwrap();
//! assert_eq!(cx.to_rust_string(value).ok().unwrap(), "42!");
//! ```
//!
//! See the crate README for what runs, the conformance scores, the
//! interface built-in functions are written against (also `vm::native`)
//! and notes for consumers of the syntax tree; `DESIGN.md` for the design.

#![forbid(unsafe_code)]

pub mod ast;
pub mod atom;
mod builtins;
pub mod bytecode;
mod compile;
mod debug;
mod heap;
mod lexer;
mod numconv;
mod parser;
mod property_names;
mod regexp;
mod token;
mod unicode_norm;
mod value;
pub mod vm;

pub use bytecode::Script;
pub use compile::{CompileError, compile_module, compile_script};
pub use heap::shape::{
    ATTR_CONFIGURABLE, ATTR_DEFAULT, ATTR_ENUMERABLE, ATTR_HIDDEN, ATTR_WRITABLE,
};
pub use heap::{Key, PropKey, WellKnown};
pub use value::{ObjRef, StrRef, SymRef, Value};
pub use vm::convert::Hint;
pub use vm::native::{Args, NativeFn, NativeKind, NativeSpec};
pub use vm::object::{Descriptor, Prop};
pub use vm::host::{Liveness, MAX_HOST_DATA, WeakTracer};
pub use vm::module::ModuleId;
pub use vm::{
    Agent, Cx, ErrorKind, Failure, GcStats, GcTime, Host, Intrinsic, JsResult, Limits, NoHost, Persistent,
    RealmId, Termination, Thrown,
};
pub use builtins::timezone::{timezone_display_name, timezone_offset_ms, validate_timezone_id};

pub use ast::{
    AssignOp, BinaryOp, FuncId, FunctionData, FunctionFlags, LogicalOp, MethodKind, Node, NodeId,
    NodeKind, NodeList, Program, PropFlags, PropKind, SourceKind, Span, UnaryOp, UpdateOp, VarKind,
};
pub use atom::{Atom, Interner, atoms};
pub use debug::DumpOptions;
pub use parser::NestingStats;

use parser::{Goal, Limits as ParserLimits, Parser};

/// Where a direct `eval` call stands; decides what the eval code may contain
/// (ECMA-262 19.2.1.1 PerformEval; in earlier editions also the "Additional
/// Early Error Rules for Eval" that follow it).
///
/// The flags are those PerformEval derives from the running function:
/// `in_function` when the `this` environment is a function's (which looks
/// through arrow functions), and the other three from that function. They
/// are independent here; each one switches exactly one rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvalContext {
    /// The calling code is strict, so the eval code is strict too (a
    /// `"use strict"` directive inside the eval code also makes it strict,
    /// as for any script).
    pub strict: bool,
    /// Inside a non-arrow function (or an arrow nested in one):
    /// `new.target` is allowed.
    pub in_function: bool,
    /// Inside a method (the function has a home object): `super.x` and
    /// `super[x]` are allowed.
    pub in_method: bool,
    /// Inside the constructor of a derived class: `super(...)` is allowed.
    pub in_derived_constructor: bool,
    /// Inside a class field initializer: a reference to `arguments` is a
    /// SyntaxError (ContainsArguments). PerformEval sets this when the
    /// function has a `[[ClassFieldInitializerName]]`.
    pub in_class_field_initializer: bool,
}

/// The four kinds of function the `Function` constructors make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DynamicFunctionKind {
    /// `Function`
    Normal,
    /// `GeneratorFunction`
    Generator,
    /// `AsyncFunction`
    Async,
    /// `AsyncGeneratorFunction`
    AsyncGenerator,
}

impl DynamicFunctionKind {
    /// The text before ` anonymous(` (20.2.1.1.1, table of prefixes).
    fn prefix(self) -> &'static str {
        match self {
            DynamicFunctionKind::Normal => "function",
            DynamicFunctionKind::Generator => "function*",
            DynamicFunctionKind::Async => "async function",
            DynamicFunctionKind::AsyncGenerator => "async function*",
        }
    }

    pub(crate) fn is_async(self) -> bool {
        matches!(
            self,
            DynamicFunctionKind::Async | DynamicFunctionKind::AsyncGenerator
        )
    }

    pub(crate) fn is_generator(self) -> bool {
        matches!(
            self,
            DynamicFunctionKind::Generator | DynamicFunctionKind::AsyncGenerator
        )
    }
}

/// A syntax error: where and what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    /// Byte range in the source text.
    pub span: Span,
    pub message: String,
}

impl std::fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "SyntaxError: {} at {}..{}",
            self.message, self.span.start, self.span.end
        )
    }
}

impl std::error::Error for SyntaxError {}

/// Greatest nesting depth of a program, counted in recursive productions
/// entered: a statement, an assignment expression, a unary expression, a
/// left-hand-side expression and a binding pattern each count one. One level
/// of parentheses is three such steps, one level of block is one, so the
/// limit allows roughly 800 nested parentheses or array literals and 2,500
/// nested blocks. Anything deeper is a `SyntaxError`.
///
/// Operator chains are not nesting: `a + b + c + ...`, `a.b.c...` and
/// `f()()()...` are parsed in a loop and may be of any length.
pub const MAX_NESTING_DEPTH: u32 = 2500;

/// Largest accepted source text, in bytes. Keeps every offset, node id and
/// atom index within `u32`.
pub const MAX_SOURCE_BYTES: usize = (u32::MAX / 4) as usize;

/// Call-stack bytes the parser may use on the caller's thread before it
/// moves the work to a thread of its own.
const INLINE_STACK_BYTES: usize = 160 * 1024;

/// Stack size of the thread that parses deeply nested programs. Sized so
/// that `MAX_NESTING_DEPTH` is reached well before the stack is used up in
/// both optimised and unoptimised builds. The operating system commits the
/// pages only as they are touched.
const DEEP_STACK_BYTES: usize = 32 * 1024 * 1024;

/// Parses `source` as a Script.
pub fn parse_script(source: &str) -> Result<Program, Vec<SyntaxError>> {
    parse(source, SourceKind::Script)
}

/// Parses `source` as a Module.
pub fn parse_module(source: &str) -> Result<Program, Vec<SyntaxError>> {
    parse(source, SourceKind::Module)
}

/// Parses `source` as the given kind of program.
///
/// On failure the vector holds the errors found, first in source order; the
/// parser currently stops at the first one. The call never panics and never
/// overflows the stack: nesting is limited to [`MAX_NESTING_DEPTH`], and a
/// program too deep for a modest share of the caller's stack is parsed on a
/// separate thread with a large one.
pub fn parse(source: &str, kind: SourceKind) -> Result<Program, Vec<SyntaxError>> {
    run(source, Goal::Program(kind))
}

/// Parses the source of an `eval` call as a Script with the given context.
/// `EvalContext::default()` is indirect eval: the rules of a plain sloppy
/// script.
///
/// The result is an ordinary [`Program`] of kind Script; `strict` is true
/// when the context is strict or a directive says so. With the matching
/// flag of the context, `new.target`, `super.x` and `super(...)` are allowed
/// at the top level of the eval code and in arrow functions there; without
/// it they are errors, as in a script. `in_class_field_initializer` forbids
/// `arguments` in the same places. Ordinary functions, methods and class
/// elements inside the eval code follow their own rules either way.
/// `return` at the top level stays an error, `await` and `yield` are the
/// identifiers they are in a script, and declarations follow the rules of
/// a script. Clashes with the bindings of the calling code are found at
/// run time (EvalDeclarationInstantiation), not here.
///
/// Private names of the classes around the call are not known here: `#x`
/// in eval code is an error unless a class in the eval code declares it.
///
/// Errors, limits and stack use are those of [`parse`].
pub fn parse_eval(source: &str, context: EvalContext) -> Result<Program, Vec<SyntaxError>> {
    run(source, Goal::Eval(context))
}

/// Parses direct `eval` code with enclosing class private names in scope.
pub(crate) fn parse_eval_with_private(
    source: &str,
    context: EvalContext,
    private_names: &[String],
) -> Result<Program, Vec<SyntaxError>> {
    if private_names.is_empty() {
        return run(source, Goal::Eval(context));
    }
    run_with_private(source, Goal::Eval(context), private_names)
}

const DYNAMIC_NAME: &str = " anonymous(";
const DYNAMIC_MIDDLE: &str = "\n) {\n";
const DYNAMIC_END: &str = "\n}";

/// The source text CreateDynamicFunction (20.2.1.1.1) assigns to the
/// function: the prefix of the kind (`function`, `function*`,
/// `async function`, `async function*`), then ` anonymous(`, the parameters,
/// a line feed, `) {`, a line feed, the body, a line feed and `}`.
pub fn dynamic_function_source(params: &str, body: &str, kind: DynamicFunctionKind) -> String {
    let prefix = kind.prefix();
    let mut text = String::with_capacity(
        prefix.len()
            + DYNAMIC_NAME.len()
            + params.len()
            + DYNAMIC_MIDDLE.len()
            + body.len()
            + DYNAMIC_END.len(),
    );
    text.push_str(prefix);
    text.push_str(DYNAMIC_NAME);
    text.push_str(params);
    text.push_str(DYNAMIC_MIDDLE);
    text.push_str(body);
    text.push_str(DYNAMIC_END);
    text
}

/// The parsing of CreateDynamicFunction (20.2.1.1.1), for the `Function`
/// constructors. `params` is the parameter texts joined with commas.
///
/// Three parses, as the specification prescribes. `params` must be
/// FormalParameters on its own and `body`, between two line feeds, a
/// FunctionBody on its own, each for the `yield` and `await` of the kind:
/// that is what refuses `"/*"` with `"*/){"`, or a body that closes the
/// function and opens another. Then the text of
/// [`dynamic_function_source`] is parsed as a function expression with all
/// its early errors: duplicate parameters with a strict body,
/// `"use strict"` with non-simple parameters, parameters that clash with
/// lexical declarations of the body, `yield` and `await` expressions in
/// parameters, `super` anywhere. `new.target` is allowed.
///
/// On success the [`Program`] is the parse of that text: a sloppy Script
/// whose body is one `ExprStmt` holding a `NodeKind::Function` directly (no
/// `Paren`), with spans relative to that text; the span of the function
/// node is the whole text. The function's `name` is `None`: the function
/// object is named "anonymous" by its creator and has no binding of itself.
///
/// The spans of all errors are relative to that text too, also when it was
/// a part alone that failed. Limits and stack use are those of [`parse`],
/// with the size limit applying to the whole text.
pub fn parse_function_parts(
    params: &str,
    body: &str,
    kind: DynamicFunctionKind,
) -> Result<Program, Vec<SyntaxError>> {
    // Refuse a text over the limit before building it.
    let wrapper =
        kind.prefix().len() + DYNAMIC_NAME.len() + DYNAMIC_MIDDLE.len() + DYNAMIC_END.len();
    let fits = params
        .len()
        .checked_add(body.len())
        .is_some_and(|sum| sum <= MAX_SOURCE_BYTES - wrapper);
    if !fits {
        return Err(too_large());
    }
    let text = dynamic_function_source(params, body, kind);
    let params_start = kind.prefix().len() + DYNAMIC_NAME.len();
    let params_end = params_start + params.len();
    // The body is parsed with the line feeds around it, which is what makes
    // `-->` at its start a comment and `#!` there an error. The parameters
    // have nothing before them, and the lexer takes `#!` and `-->` at the
    // very start of a text for comments; the parse of the whole text, where
    // they follow `(`, is what refuses those.
    let body_start = params_end + DYNAMIC_MIDDLE.len() - 1;
    let body_end = text.len() - DYNAMIC_END.len() + 1;
    check_part(
        &text[params_start..params_end],
        Goal::DynamicParams(kind),
        params_start,
    )?;
    check_part(
        &text[body_start..body_end],
        Goal::DynamicBody(kind),
        body_start,
    )?;
    run(&text, Goal::DynamicFunction(kind))
}

/// Parses one part of a dynamic function on its own and moves the span of
/// an error to where the part lies in the whole text.
fn check_part(part: &str, goal: Goal, offset: usize) -> Result<(), Vec<SyntaxError>> {
    match run(part, goal) {
        Ok(_) => Ok(()),
        Err(mut errors) => {
            for error in &mut errors {
                error.span.start += offset as u32;
                error.span.end += offset as u32;
            }
            Err(errors)
        }
    }
}

fn too_large() -> Vec<SyntaxError> {
    vec![SyntaxError {
        span: Span::default(),
        message: "Source text is too large".to_string(),
    }]
}

/// The driver all entry points share: the size limit, then the parse on the
/// caller's stack within a budget, and once more on a thread with a large
/// stack if the budget was not enough.
fn run(source: &str, goal: Goal) -> Result<Program, Vec<SyntaxError>> {
    run_with_private(source, goal, &[])
}

fn run_with_private(
    source: &str,
    goal: Goal,
    private_names: &[String],
) -> Result<Program, Vec<SyntaxError>> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(too_large());
    }
    let inline = ParserLimits {
        max_depth: MAX_NESTING_DEPTH,
        max_stack_bytes: INLINE_STACK_BYTES,
    };
    let mut parser = Parser::new(source, goal, inline);
    parser.seed_private_names(private_names);
    match parser.parse_program().0 {
        Ok(program) => Ok(program),
        Err((error, false)) => Err(vec![error]),
        Err((error, true)) => match parse_on_deep_stack_with_private(source, goal, private_names) {
            Some((result, _)) => result.map_err(|(error, _)| vec![error]),
            // The thread could not be started: report the nesting error.
            None => Err(vec![error]),
        },
    }
}

type Outcome = (Result<Program, (SyntaxError, bool)>, NestingStats);

fn parse_on_deep_stack(source: &str, goal: Goal) -> Option<Outcome> {
    parse_on_deep_stack_with_private(source, goal, &[])
}

fn parse_on_deep_stack_with_private(
    source: &str,
    goal: Goal,
    private_names: &[String],
) -> Option<Outcome> {
    // Leave a margin for the frames below the first `enter` and above the last.
    let limits = ParserLimits {
        max_depth: MAX_NESTING_DEPTH,
        max_stack_bytes: DEEP_STACK_BYTES - DEEP_STACK_BYTES / 8,
    };
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("feather-js-parser".to_string())
            .stack_size(DEEP_STACK_BYTES)
            .spawn_scoped(scope, move || {
                let mut parser = Parser::new(source, goal, limits);
                parser.seed_private_names(private_names);
                parser.parse_program()
            })
            .ok()?;
        handle.join().ok()
    })
}

/// Parses `source` on the deep stack and reports how deep the parse went and
/// how much call stack it used. For calibrating the limits; not part of the
/// stable interface.
#[doc(hidden)]
pub fn nesting_stats(source: &str, kind: SourceKind) -> Option<(bool, NestingStats)> {
    parse_on_deep_stack(source, Goal::Program(kind)).map(|(result, stats)| (result.is_ok(), stats))
}

/// `Number::toString` with radix 10 (ECMA-262 6.1.6.1.20): the property name
/// that a numeric property key denotes.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value < 0.0 {
        return format!("-{}", number_to_string(-value));
    }
    // Shortest digits that round-trip, as `d.ddd` and a decimal exponent.
    // (Of two digit strings equally near, the even one: `shortest_digits`.)
    let (digits, exponent) = numconv::shortest_digits(value);
    let digits: String = digits.iter().map(|&d| char::from(b'0' + d)).collect();
    let k = digits.len() as i32;
    let n = exponent + 1;
    let mut out = String::new();
    if k <= n && n <= 21 {
        out.push_str(&digits);
        out.extend(std::iter::repeat_n('0', (n - k) as usize));
    } else if 0 < n && n <= 21 {
        out.push_str(&digits[..n as usize]);
        out.push('.');
        out.push_str(&digits[n as usize..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-n) as usize));
        out.push_str(&digits);
    } else {
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if n > 0 { '+' } else { '-' });
        out.push_str(&(n - 1).abs().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::number_to_string;

    #[test]
    fn number_to_string_follows_the_specification() {
        for (value, text) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (-1.5, "-1.5"),
            (123456789.0, "123456789"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (123e-20, "1.23e-18"),
            (0.000001, "0.000001"),
            (0.0000001, "1e-7"),
            (1.5e300, "1.5e+300"),
            (f64::INFINITY, "Infinity"),
            (0.1, "0.1"),
            (5e-324, "5e-324"),
            (4294967296.0, "4294967296"),
        ] {
            assert_eq!(number_to_string(value), text);
        }
        assert_eq!(number_to_string(f64::NAN), "NaN");
    }
}
