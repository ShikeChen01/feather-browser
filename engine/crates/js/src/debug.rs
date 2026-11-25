//! Debug printer for the syntax tree.
//!
//! One node per line, children indented under their parent. The printer is
//! iterative (an explicit work stack), so it handles trees of any depth: a
//! chain of ten thousand `+` operators is a ten-thousand-deep left spine,
//! which the parser builds in a loop and a recursive walker would overflow on.

use crate::ast::{FuncId, MethodKind, NodeId, NodeKind, NodeList, Program, PropKind, VarKind};
use crate::atom::Atom;
use std::fmt::Write;

/// What [`Program::dump`] prints.
#[derive(Clone, Copy, Debug)]
pub struct DumpOptions {
    /// Append `@start..end` to every node.
    pub spans: bool,
    /// Print `Paren` nodes. When false they are skipped and their content is
    /// printed in their place.
    pub parens: bool,
    /// Print a form in which programs that differ only in notation compare
    /// equal: non-computed property keys are shown by their property name
    /// (`a` and `"a"`, or `0x10` and `16`, are the same key), and a comma
    /// expression nested as the first operand of another is flattened.
    /// Meant to be used with `spans` and `parens` off.
    pub canonical: bool,
}

impl Default for DumpOptions {
    fn default() -> Self {
        DumpOptions {
            spans: true,
            parens: true,
            canonical: false,
        }
    }
}

impl DumpOptions {
    /// Options for comparing two programs for equivalence.
    pub fn canonical() -> DumpOptions {
        DumpOptions {
            spans: false,
            parens: false,
            canonical: true,
        }
    }
}

/// Indentation stops growing at this depth so that output stays linear in
/// the size of the tree.
const MAX_INDENT: u32 = 60;

#[derive(Clone, Copy)]
enum Item {
    Node(NodeId),
    Label(&'static str),
    /// A non-computed property key, printed by name in canonical mode.
    Key(NodeId),
}

/// Collects the children of the node being described.
struct Children<'a> {
    program: &'a Program,
    items: Vec<(Item, u32)>,
    /// Extra depth for children listed under a label.
    extra: u32,
    canonical: bool,
}

impl Children<'_> {
    fn node(&mut self, id: NodeId) {
        self.items.push((Item::Node(id), 1 + self.extra));
    }

    fn key(&mut self, id: NodeId, computed: bool) {
        if self.canonical && !computed {
            self.items.push((Item::Key(id), 1 + self.extra));
        } else {
            self.node(id);
        }
    }

    /// The operands of a comma expression; in canonical mode a comma
    /// expression in first position is expanded in place.
    fn sequence(&mut self, expressions: NodeList) {
        if !self.canonical {
            return self.list(expressions);
        }
        let program = self.program;
        // Walk down the left spine, then emit the tails innermost first.
        let mut spine = vec![expressions];
        loop {
            let Some(&first) = program.list(spine[spine.len() - 1]).first() else {
                break;
            };
            let mut inner = first;
            while let NodeKind::Paren { expr } = program.kind(inner) {
                inner = expr;
            }
            match program.kind(inner) {
                NodeKind::Sequence { expressions } => spine.push(expressions),
                _ => break,
            }
        }
        let innermost = spine.len() - 1;
        for (level, list) in spine.iter().enumerate().rev() {
            let items = program.list(*list);
            let skip = usize::from(level != innermost);
            for &id in items.iter().skip(skip) {
                self.node(id);
            }
        }
    }

    fn opt(&mut self, id: Option<NodeId>) {
        match id {
            Some(id) => self.node(id),
            None => self.items.push((Item::Label("<none>"), 1 + self.extra)),
        }
    }

    fn list(&mut self, list: NodeList) {
        for &id in self.program.list(list) {
            self.node(id);
        }
    }

    /// A labelled group; following children nest under it until `end_label`.
    fn label(&mut self, text: &'static str) {
        self.items.push((Item::Label(text), 1));
        self.extra = 1;
    }

    fn end_label(&mut self) {
        self.extra = 0;
    }
}

impl Program {
    /// Renders the tree as indented text.
    pub fn dump(&self, options: DumpOptions) -> String {
        let mut out = String::new();
        let mut stack: Vec<(Item, u32)> = vec![(Item::Node(self.root), 0)];
        let mut children = Children {
            program: self,
            items: Vec::new(),
            extra: 0,
            canonical: options.canonical,
        };
        while let Some((item, depth)) = stack.pop() {
            let id = match item {
                Item::Label(text) => {
                    indent(&mut out, depth);
                    out.push_str(text);
                    out.push('\n');
                    continue;
                }
                Item::Key(id) => {
                    indent(&mut out, depth);
                    match self.kind(id) {
                        NodeKind::Name(name) | NodeKind::String(name) => {
                            out.push_str("Key");
                            self.quoted(&mut out, name);
                        }
                        NodeKind::Number(value) => {
                            let _ = write!(out, "Key {:?}", crate::number_to_string(value));
                        }
                        NodeKind::BigInt(digits) => {
                            out.push_str("Key bigint");
                            self.name(&mut out, digits);
                        }
                        NodeKind::PrivateName(name) => {
                            out.push_str("Key #");
                            out.push_str(&self.atoms.to_str_lossy(name));
                        }
                        _ => out.push_str("Key ?"),
                    }
                    out.push('\n');
                    continue;
                }
                Item::Node(id) => id,
            };
            let node = self.node(id);
            if let (NodeKind::Paren { expr }, false) = (node.kind, options.parens) {
                stack.push((Item::Node(expr), depth));
                continue;
            }
            indent(&mut out, depth);
            children.items.clear();
            children.extra = 0;
            self.describe(node.kind, &mut out, &mut children);
            if options.spans {
                let _ = write!(out, " @{}..{}", node.span.start, node.span.end);
            }
            out.push('\n');
            for &(child, relative) in children.items.iter().rev() {
                stack.push((child, depth + relative));
            }
        }
        out
    }

    /// The tree with spans and parentheses, for reading.
    pub fn debug_tree(&self) -> String {
        self.dump(DumpOptions::default())
    }

    fn name(&self, out: &mut String, atom: Atom) {
        let _ = write!(out, " {}", self.atoms.to_str_lossy(atom));
    }

    fn quoted(&self, out: &mut String, atom: Atom) {
        match self.atoms.as_str(atom) {
            Some(text) => {
                let _ = write!(out, " {text:?}");
            }
            None => {
                // Lone surrogates: show the exact UTF-16 code units.
                out.push_str(" utf16[");
                for (i, unit) in self.atoms.to_utf16(atom).iter().enumerate() {
                    let _ = write!(out, "{}{unit:04X}", if i == 0 { "" } else { " " });
                }
                out.push(']');
            }
        }
    }

    fn describe_function(&self, id: FuncId, label: &str, out: &mut String, c: &mut Children<'_>) {
        let data = self.function(id);
        out.push_str(label);
        if let Some(name) = data.name {
            self.name(out, name);
        }
        let _ = write!(out, " [{:?}]", data.flags);
        c.label("Params");
        c.list(data.params);
        c.end_label();
        c.node(data.body);
    }

    fn describe(&self, kind: NodeKind, out: &mut String, c: &mut Children<'_>) {
        use NodeKind::*;
        match kind {
            Invalid => out.push_str("Invalid"),
            Script { body } => {
                out.push_str("Script");
                c.list(body);
            }
            Module { body } => {
                out.push_str("Module");
                c.list(body);
            }
            Ident(name) => {
                out.push_str("Ident");
                self.name(out, name);
            }
            This => out.push_str("This"),
            Super => out.push_str("Super"),
            NewTarget => out.push_str("NewTarget"),
            ImportMeta => out.push_str("ImportMeta"),
            Null => out.push_str("Null"),
            Bool(value) => {
                let _ = write!(out, "Bool {value}");
            }
            Number(value) => {
                let _ = write!(out, "Number {value:?}");
            }
            BigInt(digits) => {
                out.push_str("BigInt");
                self.name(out, digits);
            }
            String(value) => {
                out.push_str("String");
                self.quoted(out, value);
            }
            RegExp { pattern, flags } => {
                out.push_str("RegExp");
                self.quoted(out, pattern);
                self.quoted(out, flags);
            }
            Template { parts } => {
                out.push_str("Template");
                c.list(parts);
            }
            TemplateElement { cooked, raw } => {
                out.push_str("TemplateElement");
                match cooked {
                    Some(cooked) => self.quoted(out, cooked),
                    None => out.push_str(" <invalid>"),
                }
                out.push_str(" raw");
                self.quoted(out, raw);
            }
            TaggedTemplate { tag, quasi } => {
                out.push_str("TaggedTemplate");
                c.node(tag);
                c.node(quasi);
            }
            Array { elements, .. } => {
                out.push_str("Array");
                c.list(elements);
            }
            Elision => out.push_str("Elision"),
            Object { properties, .. } => {
                out.push_str("Object");
                c.list(properties);
            }
            Property { key, value, flags } => {
                out.push_str("Property");
                match flags.kind {
                    PropKind::Init => {}
                    PropKind::Get => out.push_str(" get"),
                    PropKind::Set => out.push_str(" set"),
                }
                if flags.computed {
                    out.push_str(" computed");
                }
                if flags.shorthand {
                    out.push_str(" shorthand");
                }
                if flags.method {
                    out.push_str(" method");
                }
                c.key(key, flags.computed);
                c.node(value);
            }
            Name(name) => {
                out.push_str("Name");
                self.name(out, name);
            }
            PrivateName(name) => {
                out.push_str("PrivateName #");
                out.push_str(&self.atoms.to_str_lossy(name));
            }
            Function(id) => self.describe_function(id, "Function", out, c),
            Arrow(id) => self.describe_function(id, "Arrow", out, c),
            Class {
                name,
                superclass,
                body,
            } => {
                out.push_str("Class");
                c.opt(name);
                c.opt(superclass);
                c.node(body);
            }
            Unary { op, argument } => {
                let _ = write!(out, "Unary {op:?}");
                c.node(argument);
            }
            Update {
                op,
                prefix,
                argument,
            } => {
                let _ = write!(
                    out,
                    "Update {op:?} {}",
                    if prefix { "prefix" } else { "postfix" }
                );
                c.node(argument);
            }
            Binary { op, left, right } => {
                let _ = write!(out, "Binary {op:?}");
                c.node(left);
                c.node(right);
            }
            Logical { op, left, right } => {
                let _ = write!(out, "Logical {op:?}");
                c.node(left);
                c.node(right);
            }
            Assign { op, target, value } => {
                let _ = write!(out, "Assign {op:?}");
                c.node(target);
                c.node(value);
            }
            Conditional {
                test,
                consequent,
                alternate,
            } => {
                out.push_str("Conditional");
                c.node(test);
                c.node(consequent);
                c.node(alternate);
            }
            Call {
                callee,
                arguments,
                optional,
            } => {
                out.push_str(if optional { "Call optional" } else { "Call" });
                c.node(callee);
                c.list(arguments);
            }
            New { callee, arguments } => {
                out.push_str("New");
                c.node(callee);
                c.list(arguments);
            }
            Member {
                object,
                property,
                optional,
            } => {
                out.push_str(if optional {
                    "Member optional"
                } else {
                    "Member"
                });
                self.name(out, property);
                c.node(object);
            }
            Index {
                object,
                index,
                optional,
            } => {
                out.push_str(if optional { "Index optional" } else { "Index" });
                c.node(object);
                c.node(index);
            }
            PrivateMember {
                object,
                name,
                optional,
            } => {
                out.push_str(if optional {
                    "PrivateMember optional #"
                } else {
                    "PrivateMember #"
                });
                out.push_str(&self.atoms.to_str_lossy(name));
                c.node(object);
            }
            PrivateIn { name, object } => {
                out.push_str("PrivateIn #");
                out.push_str(&self.atoms.to_str_lossy(name));
                c.node(object);
            }
            OptionalChain { expr } => {
                out.push_str("OptionalChain");
                c.node(expr);
            }
            Sequence { expressions } => {
                out.push_str("Sequence");
                c.sequence(expressions);
            }
            Spread { argument } => {
                out.push_str("Spread");
                c.node(argument);
            }
            Yield { argument, delegate } => {
                out.push_str(if delegate { "Yield delegate" } else { "Yield" });
                if let Some(argument) = argument {
                    c.node(argument);
                }
            }
            Await { argument } => {
                out.push_str("Await");
                c.node(argument);
            }
            ImportCall { source, options } => {
                out.push_str("ImportCall");
                c.node(source);
                if let Some(options) = options {
                    c.node(options);
                }
            }
            Paren { expr } => {
                out.push_str("Paren");
                c.node(expr);
            }
            BindingIdent(name) => {
                out.push_str("BindingIdent");
                self.name(out, name);
            }
            ArrayPattern { elements } => {
                out.push_str("ArrayPattern");
                c.list(elements);
            }
            ObjectPattern { properties } => {
                out.push_str("ObjectPattern");
                c.list(properties);
            }
            WithDefault { target, default } => {
                out.push_str("WithDefault");
                c.node(target);
                c.node(default);
            }
            Rest { argument } => {
                out.push_str("Rest");
                c.node(argument);
            }
            VarDecl { kind, declarations } => {
                out.push_str(match kind {
                    VarKind::Var => "VarDecl var",
                    VarKind::Let => "VarDecl let",
                    VarKind::Const => "VarDecl const",
                    VarKind::Using => "VarDecl using",
                    VarKind::AwaitUsing => "VarDecl await using",
                });
                c.list(declarations);
            }
            Declarator { target, init } => {
                out.push_str("Declarator");
                c.node(target);
                if let Some(init) = init {
                    c.node(init);
                }
            }
            FunctionDecl(id) => self.describe_function(id, "FunctionDecl", out, c),
            ClassDecl {
                name,
                superclass,
                body,
            } => {
                out.push_str("ClassDecl");
                c.opt(name);
                c.opt(superclass);
                c.node(body);
            }
            ClassBody { members } => {
                out.push_str("ClassBody");
                c.list(members);
            }
            ClassMethod {
                key,
                value,
                kind,
                is_static,
                computed,
            } => {
                out.push_str("ClassMethod");
                out.push_str(match kind {
                    MethodKind::Method => "",
                    MethodKind::Get => " get",
                    MethodKind::Set => " set",
                    MethodKind::Constructor => " constructor",
                });
                if is_static {
                    out.push_str(" static");
                }
                if computed {
                    out.push_str(" computed");
                }
                c.key(key, computed);
                c.node(value);
            }
            ClassField {
                key,
                value,
                is_static,
                computed,
            } => {
                out.push_str("ClassField");
                if is_static {
                    out.push_str(" static");
                }
                if computed {
                    out.push_str(" computed");
                }
                c.key(key, computed);
                if let Some(value) = value {
                    c.node(value);
                }
            }
            StaticBlock { body } => {
                out.push_str("StaticBlock");
                c.list(body);
            }
            Empty => out.push_str("Empty"),
            Block { body } => {
                out.push_str("Block");
                c.list(body);
            }
            FunctionBody { body } => {
                out.push_str("FunctionBody");
                c.list(body);
            }
            ExprStmt { expr, directive } => {
                out.push_str(if directive {
                    "ExprStmt directive"
                } else {
                    "ExprStmt"
                });
                c.node(expr);
            }
            If {
                test,
                consequent,
                alternate,
            } => {
                out.push_str("If");
                c.node(test);
                c.node(consequent);
                if let Some(alternate) = alternate {
                    c.node(alternate);
                }
            }
            For { head, body } => {
                out.push_str("For");
                c.node(head);
                c.node(body);
            }
            ForHead { init, test, update } => {
                out.push_str("ForHead");
                c.opt(init);
                c.opt(test);
                c.opt(update);
            }
            ForIn { left, right, body } => {
                out.push_str("ForIn");
                c.node(left);
                c.node(right);
                c.node(body);
            }
            ForOf {
                left,
                right,
                body,
                is_await,
            } => {
                out.push_str(if is_await { "ForOf await" } else { "ForOf" });
                c.node(left);
                c.node(right);
                c.node(body);
            }
            While { test, body } => {
                out.push_str("While");
                c.node(test);
                c.node(body);
            }
            DoWhile { body, test } => {
                out.push_str("DoWhile");
                c.node(body);
                c.node(test);
            }
            Return { argument } => {
                out.push_str("Return");
                if let Some(argument) = argument {
                    c.node(argument);
                }
            }
            Break { label } => {
                out.push_str("Break");
                if let Some(label) = label {
                    self.name(out, label);
                }
            }
            Continue { label } => {
                out.push_str("Continue");
                if let Some(label) = label {
                    self.name(out, label);
                }
            }
            Throw { argument } => {
                out.push_str("Throw");
                c.node(argument);
            }
            Try {
                block,
                handler,
                finalizer,
            } => {
                out.push_str("Try");
                c.node(block);
                c.opt(handler);
                c.opt(finalizer);
            }
            Catch { param, body } => {
                out.push_str("Catch");
                c.opt(param);
                c.node(body);
            }
            Switch {
                discriminant,
                cases,
            } => {
                out.push_str("Switch");
                c.node(discriminant);
                c.list(cases);
            }
            Case { test, body } => {
                out.push_str("Case");
                c.opt(test);
                c.list(body);
            }
            Labeled { label, body } => {
                out.push_str("Labeled");
                self.name(out, label);
                c.node(body);
            }
            With { object, body } => {
                out.push_str("With");
                c.node(object);
                c.node(body);
            }
            Debugger => out.push_str("Debugger"),
            ImportDecl {
                specifiers,
                request,
            } => {
                out.push_str("ImportDecl");
                c.node(request);
                c.list(specifiers);
            }
            ModuleRequest { source, attributes } => {
                out.push_str("ModuleRequest");
                self.quoted(out, source);
                c.list(attributes);
            }
            ImportAttribute { key, value } => {
                out.push_str("ImportAttribute");
                self.quoted(out, key);
                self.quoted(out, value);
            }
            ImportDefault { local } => {
                out.push_str("ImportDefault");
                self.name(out, local);
            }
            ImportNamespace { local } => {
                out.push_str("ImportNamespace");
                self.name(out, local);
            }
            ImportNamed { imported, local } => {
                out.push_str("ImportNamed");
                self.quoted(out, imported);
                self.name(out, local);
            }
            ExportNamed {
                specifiers,
                request,
            } => {
                out.push_str("ExportNamed");
                if let Some(request) = request {
                    c.node(request);
                }
                c.list(specifiers);
            }
            ExportSpecifier { local, exported } => {
                out.push_str("ExportSpecifier");
                self.quoted(out, local);
                self.quoted(out, exported);
            }
            ExportAll { exported, request } => {
                out.push_str("ExportAll");
                if let Some(exported) = exported {
                    self.quoted(out, exported);
                }
                c.node(request);
            }
            ExportDecl { declaration } => {
                out.push_str("ExportDecl");
                c.node(declaration);
            }
            ExportDefault { declaration } => {
                out.push_str("ExportDefault");
                c.node(declaration);
            }
        }
    }
}

fn indent(out: &mut String, depth: u32) {
    for _ in 0..depth.min(MAX_INDENT) {
        out.push_str("  ");
    }
}
