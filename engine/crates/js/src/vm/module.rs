//! ECMAScript modules (16.2): module records, loading through the host,
//! linking and evaluation of cyclic module records (with top-level
//! `await`), module namespace objects, `import.meta` and `import()`.
//!
//! A module is compiled like an async function body (`compile_module`)
//! whose environment record the machine makes when the module record is
//! created. Linking runs the first part of the body, up to
//! `op::ModuleInit`, which makes the module's functions
//! (InitializeEnvironment); evaluating resumes the saved frame, and the
//! promise of that async body tells how the evaluation ended.
//!
//! The host loads modules: [`Host::resolve_module`](super::Host) turns a
//! specifier into a key (the same key, the same module record, per realm)
//! and [`Host::fetch_module`](super::Host) gives the source text of a key.
//! Loading is synchronous; `import()` does it in a job of its own.
//!
//! An import binding lives in a slot of the importer's environment and
//! holds an internal list `[environment, slot]` naming the exporter's
//! binding (`op::ImportDeref` reads through it), or the namespace object
//! of a namespace import. A namespace object is a proxy, made here, of a
//! non-extensible object that has every export name as a non-configurable
//! property; native traps read the bindings live.
//!
//! The graph algorithms (Link, Evaluate, ResolveExport, the async module
//! steps) keep their stacks on the heap of the Rust program, never on its
//! call stack.

use super::native::{Args, NativeSpec};
use super::{Cx, Intrinsic, JsResult, Thrown};
use crate::builtins::promise::{FULFILLED, PENDING, REJECTED};
use crate::bytecode::{NONE_NAME, Script};
use crate::heap::{Key, Kind, PropKey, ResumeKind, WellKnown};
use crate::value::{ObjRef, Value};

/// `LinkedScript::module` of a script (not a module): ScriptOrModule is
/// the script.
pub(crate) const NO_MODULE: u32 = u32::MAX;
/// `LinkedScript::module` of indirect eval code: its ScriptOrModule is
/// null, the active one is found further down the stack.
pub(crate) const SKIP_MODULE: u32 = u32::MAX - 1;
const NONE: u32 = u32::MAX;

/// A module record of an agent, as the embedder names it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct ModuleId(pub(crate) u32);

/// `[[Status]]` of a cyclic module record.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Status {
    Unlinked,
    Linking,
    Linked,
    Evaluating,
    EvaluatingAsync,
    Evaluated,
}

/// What an export name stands for (ResolvedBinding Record).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Binding {
    /// Slot of the environment of a module.
    Slot(u32, u32),
    /// The namespace object of a module.
    Namespace(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Resolution {
    Null,
    Ambiguous,
    Found(Binding),
}

/// A module record (16.2.1.4 to 16.2.1.6).
pub(crate) struct ModuleRec {
    pub key: String,
    pub realm: u32,
    /// The linked script; `NONE` for a synthetic module (JSON).
    pub script: u32,
    /// Specifier and `type` attribute of each request.
    pub requests: Vec<(String, Option<String>)>,
    /// The module each request resolved to (`NONE` until loaded).
    pub requested: Vec<u32>,
    /// Import entries: request, import name (`None`: namespace), slot.
    pub imports: Vec<(u32, Option<Key>, u32)>,
    pub local_exports: Vec<(Key, u32)>,
    /// Export name, request, import name (`None`: `export * as`).
    pub indirect_exports: Vec<(Key, u32, Option<Key>)>,
    pub star_exports: Vec<u32>,
    pub has_tla: bool,
    pub env: Value,
    pub namespace: Value,
    /// The saved frame of the module body (an async frame record).
    pub record: Value,
    pub meta: Value,
    pub status: Status,
    pub error: Option<Value>,
    pub dfs_index: u32,
    pub dfs_ancestor: u32,
    pub cycle_root: u32,
    /// `[[AsyncEvaluation]]`: 0 for false, else the order it became true.
    pub async_evaluation: u64,
    pub pending_async: u32,
    pub async_parents: Vec<u32>,
    /// `[[TopLevelCapability]]`: its promise, or undefined.
    pub capability: Value,
    /// Namespace properties and their bindings, once the namespace exists.
    pub ns_bindings: Vec<(PropKey, Binding)>,
}

impl ModuleRec {
    /// The values the collector must keep.
    pub(crate) fn values(&self) -> [Value; 6] {
        [
            self.env,
            self.namespace,
            self.record,
            self.meta,
            self.capability,
            self.error.unwrap_or(Value::UNDEFINED),
        ]
    }
}

static ASYNC_FULFILLED: NativeSpec = NativeSpec::function("", 0, async_fulfilled);
static ASYNC_REJECTED: NativeSpec = NativeSpec::function("", 1, async_rejected);
static IMPORT_JOB: NativeSpec = NativeSpec::function("", 0, import_job);
static IMPORT_FULFILLED: NativeSpec = NativeSpec::function("", 0, import_fulfilled);
static IMPORT_REJECTED: NativeSpec = NativeSpec::function("", 1, import_rejected);

static NAMESPACE_TRAPS: &[NativeSpec] = &[
    NativeSpec::function("get", 3, ns_get),
    NativeSpec::function("getOwnPropertyDescriptor", 2, ns_get_own_property),
    NativeSpec::function("defineProperty", 3, ns_define_property),
    NativeSpec::function("set", 4, ns_set),
];

/// The handler of the namespace proxies of a realm.
pub(crate) fn create_namespace_handler(cx: &mut Cx<'_>) {
    let handler = cx.new_object_with_proto(Value::NULL);
    cx.define_functions(handler, NAMESPACE_TRAPS);
    cx.set_intrinsic(Intrinsic::ModuleNamespaceHandler, handler);
}

impl Cx<'_> {
    // ----- the embedder's interface -----

    /// Creates the module record of `script` (compiled with
    /// [`crate::compile_module`]) under `key` in `realm`, loads every
    /// module it imports (through the host, recursively) and links them.
    /// An exception here (a module that does not parse or load, an import
    /// that does not resolve) belongs to the resolution phase. A key
    /// already loaded gives its module again.
    pub fn load_module(
        &mut self,
        key: &str,
        script: &Script,
        realm: super::RealmId,
    ) -> Result<ModuleId, super::Failure> {
        let result = self.load_module_inner(key, script, realm.0);
        self.finish(result).map(ModuleId)
    }

    /// Evaluates a linked module (16.2.1.5.3 Evaluate) and returns the
    /// promise of its evaluation, which settles when the module and what
    /// it imports have run (at once, without top-level `await`).
    pub fn evaluate_module(&mut self, module: ModuleId) -> Result<Value, super::Failure> {
        let result = self.module_evaluate(module.0).map(Value::object);
        self.finish(result)
    }

    /// The namespace object of a module (GetModuleNamespace).
    pub fn module_namespace(&mut self, module: ModuleId) -> Result<Value, super::Failure> {
        let result = self.get_module_namespace(module.0);
        self.finish(result)
    }

    /// How the promise `value` settled: `Some(Ok(value))` fulfilled,
    /// `Some(Err(reason))` rejected, `None` pending or not a promise.
    pub fn promise_settled(&self, value: Value) -> Option<Result<Value, Value>> {
        let promise = self.as_promise(value)?;
        let result = self.promise_result(promise);
        match self.promise_state(promise) {
            FULFILLED => Some(Ok(result)),
            REJECTED => Some(Err(result)),
            _ => None,
        }
    }

    fn load_module_inner(&mut self, key: &str, script: &Script, realm: u32) -> JsResult<u32> {
        self.enter()?;
        let saved_realm = self.agent.realm;
        self.agent.realm = realm;
        let result = match self.agent.module_map.get(&(realm, key.to_string())) {
            Some(&m) => Ok(m),
            None => self.module_create(key.to_string(), script, realm),
        }
        .and_then(|m| {
            self.load_graph(m)?;
            self.link(m)?;
            Ok(m)
        });
        self.agent.realm = saved_realm;
        self.leave();
        result
    }

    // ----- records -----

    /// A new module record for `script`, with its environment.
    fn module_create(&mut self, key: String, script: &Script, realm: u32) -> JsResult<u32> {
        let index = self.agent.link(script, realm);
        let Some(Some(linked)) = self.agent.scripts.get(index as usize) else {
            return Err(self.internal("script was not linked"));
        };
        let code = std::sync::Arc::clone(&linked.code);
        let keys = std::sync::Arc::clone(&linked.keys);
        let Some(info) = code.module.as_deref() else {
            return Err(self.internal("a module was compiled as a script"));
        };
        let text = |name: u32| String::from_utf8_lossy(code.name(name)).into_owned();
        let key_of = |name: u32| (name != NONE_NAME).then(|| keys[name as usize]);
        let requests: Vec<(String, Option<String>)> = info
            .requests
            .iter()
            .map(|&(spec, kind)| (text(spec), (kind != NONE_NAME).then(|| text(kind))))
            .collect();
        let Some(desc) = code
            .functions
            .first()
            .and_then(|f| f.scopes.get(info.env_scope as usize))
        else {
            return Err(self.internal("module without its scope"));
        };
        let shape = self.env_shape(desc, &keys);
        let env = self.new_env(shape, desc, Value::UNDEFINED);
        let id = self.agent.modules.len() as u32;
        let count = requests.len();
        self.agent.modules.push(ModuleRec {
            key: key.clone(),
            realm,
            script: index,
            requests,
            requested: vec![NONE; count],
            imports: info
                .imports
                .iter()
                .map(|&(r, name, slot)| (r, key_of(name), slot))
                .collect(),
            local_exports: info
                .local_exports
                .iter()
                .map(|&(name, slot)| (keys[name as usize], slot))
                .collect(),
            indirect_exports: info
                .indirect_exports
                .iter()
                .map(|&(name, r, import)| (keys[name as usize], r, key_of(import)))
                .collect(),
            star_exports: info.star_exports.clone(),
            has_tla: info.has_tla,
            env: Value::object(env),
            namespace: Value::UNDEFINED,
            record: Value::UNDEFINED,
            meta: Value::UNDEFINED,
            status: Status::Unlinked,
            error: None,
            dfs_index: 0,
            dfs_ancestor: 0,
            cycle_root: id,
            async_evaluation: 0,
            pending_async: 0,
            async_parents: Vec::new(),
            capability: Value::UNDEFINED,
            ns_bindings: Vec::new(),
        });
        self.agent.module_map.insert((realm, key), id);
        if let Some(Some(linked)) = self.agent.scripts.get_mut(index as usize) {
            linked.module = id;
        }
        Ok(id)
    }

    /// A synthetic module whose `default` export is `value` (a JSON
    /// module, 16.2.1.8).
    fn synthetic_module(&mut self, key: String, value: Value, realm: u32) -> u32 {
        let default = self.agent.heap.intern_str("default");
        let desc = crate::bytecode::ScopeDesc {
            bindings: vec![(0, 0)],
            is_var_scope: false,
            is_param_scope: false,
            is_private_scope: false,
        };
        let shape = self.env_shape(&desc, &[default]);
        let env = self.new_env(shape, &desc, Value::UNDEFINED);
        self.agent.heap.set_slot(env, 1, value);
        let id = self.agent.modules.len() as u32;
        self.agent.modules.push(ModuleRec {
            key: key.clone(),
            realm,
            script: NONE,
            requests: Vec::new(),
            requested: Vec::new(),
            imports: Vec::new(),
            local_exports: vec![(default, 0)],
            indirect_exports: Vec::new(),
            star_exports: Vec::new(),
            has_tla: false,
            env: Value::object(env),
            namespace: Value::UNDEFINED,
            record: Value::UNDEFINED,
            meta: Value::UNDEFINED,
            status: Status::Linked,
            error: None,
            dfs_index: 0,
            dfs_ancestor: 0,
            cycle_root: id,
            async_evaluation: 0,
            pending_async: 0,
            async_parents: Vec::new(),
            capability: Value::UNDEFINED,
            ns_bindings: Vec::new(),
        });
        self.agent.module_names.push(default);
        self.agent.module_map.insert((realm, key), id);
        id
    }

    fn is_synthetic(&self, m: u32) -> bool {
        self.agent.modules[m as usize].script == NONE
    }

    // ----- loading -----

    /// HostLoadImportedModule for `specifier` from `referrer` (a module
    /// index, or `NONE` from a script): the module record, made and
    /// filled from the host's source if it is new.
    fn load_imported(
        &mut self,
        referrer: u32,
        specifier: &str,
        kind: Option<&str>,
        realm: u32,
    ) -> JsResult<u32> {
        let referrer_key = self.agent.modules.get(referrer as usize).map(|m| m.key.clone());
        let key = match self.host.resolve_module(referrer_key.as_deref(), specifier) {
            Ok(key) => key,
            Err(message) => return Err(self.type_error(&message)),
        };
        if let Some(&m) = self.agent.module_map.get(&(realm, key.clone())) {
            return Ok(m);
        }
        if let Some(kind) = kind
            && kind != "json"
        {
            return Err(self.type_error(&format!("Unsupported module type '{kind}'")));
        }
        let source = match self.host.fetch_module(&key) {
            Ok(source) => source,
            Err(message) => return Err(self.type_error(&message)),
        };
        if kind == Some("json") {
            let text = self.string(&source);
            let value = crate::builtins::json_parse(self, text)?;
            return Ok(self.synthetic_module(key, value, realm));
        }
        let script = match crate::compile::compile_module(&source) {
            Ok(script) => script,
            Err(error) => return Err(self.compile_error(&error)),
        };
        self.module_create(key, &script, realm)
    }

    /// Loads every module the graph of `root` needs (16.2.1.5.1
    /// LoadRequestedModules, synchronously).
    fn load_graph(&mut self, root: u32) -> JsResult<()> {
        let mut seen = vec![root];
        let mut work = vec![root];
        while let Some(m) = work.pop() {
            let count = self.agent.modules[m as usize].requests.len();
            for r in 0..count {
                let rec = &self.agent.modules[m as usize];
                let mut target = rec.requested[r];
                if target == NONE {
                    let (specifier, kind) = rec.requests[r].clone();
                    let realm = rec.realm;
                    target = self.load_imported(m, &specifier, kind.as_deref(), realm)?;
                    self.agent.modules[m as usize].requested[r] = target;
                }
                if !seen.contains(&target) {
                    seen.push(target);
                    work.push(target);
                }
            }
        }
        Ok(())
    }

    // ----- linking -----

    /// 16.2.1.5.1 Link.
    fn link(&mut self, root: u32) -> JsResult<()> {
        let mut stack = Vec::new();
        let result = self.inner_link(root, &mut stack);
        if result.is_err() {
            for m in stack {
                self.agent.modules[m as usize].status = Status::Unlinked;
            }
        }
        result
    }

    /// 16.2.1.5.1.1 InnerModuleLinking, with its recursion as a loop.
    fn inner_link(&mut self, root: u32, stack: &mut Vec<u32>) -> JsResult<()> {
        let mut index = 0;
        if !self.link_enter(root, stack, &mut index) {
            return Ok(());
        }
        let mut frames: Vec<(u32, usize)> = vec![(root, 0)];
        while let Some(&(m, i)) = frames.last() {
            let rec = &self.agent.modules[m as usize];
            if i < rec.requested.len() {
                let r = rec.requested[i];
                if let Some(top) = frames.last_mut() {
                    top.1 += 1;
                }
                if self.link_enter(r, stack, &mut index) {
                    frames.push((r, 0));
                } else {
                    self.link_after(m, r);
                }
                continue;
            }
            self.initialize_environment(m)?;
            let rec = &self.agent.modules[m as usize];
            if rec.dfs_ancestor == rec.dfs_index {
                while let Some(done) = stack.pop() {
                    self.agent.modules[done as usize].status = Status::Linked;
                    if done == m {
                        break;
                    }
                }
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                self.link_after(parent, m);
            }
        }
        Ok(())
    }

    /// The start of InnerModuleLinking: true if `m` is to be visited.
    fn link_enter(&mut self, m: u32, stack: &mut Vec<u32>, index: &mut u32) -> bool {
        let rec = &mut self.agent.modules[m as usize];
        if rec.status != Status::Unlinked || rec.script == NONE {
            return false;
        }
        rec.status = Status::Linking;
        rec.dfs_index = *index;
        rec.dfs_ancestor = *index;
        *index += 1;
        stack.push(m);
        true
    }

    fn link_after(&mut self, m: u32, required: u32) {
        let r = &self.agent.modules[required as usize];
        if r.status == Status::Linking {
            let ancestor = r.dfs_ancestor;
            let rec = &mut self.agent.modules[m as usize];
            rec.dfs_ancestor = rec.dfs_ancestor.min(ancestor);
        }
    }

    /// 16.2.1.6.4 InitializeEnvironment: the imports are bound, then the
    /// body runs up to its `op::ModuleInit` (the functions are made).
    fn initialize_environment(&mut self, m: u32) -> JsResult<()> {
        let count = self.agent.modules[m as usize].indirect_exports.len();
        for i in 0..count {
            let (name, request, _) = self.agent.modules[m as usize].indirect_exports[i];
            if let r @ (Resolution::Null | Resolution::Ambiguous) = self.resolve_export(m, name) {
                return Err(self.unresolvable(m, r, name, request));
            }
        }
        let env = self.agent.modules[m as usize].env;
        let count = self.agent.modules[m as usize].imports.len();
        for i in 0..count {
            let (r, name, slot) = self.agent.modules[m as usize].imports[i];
            let target = self.agent.modules[m as usize].requested[r as usize];
            let value = match name {
                None => self.get_module_namespace(target)?,
                Some(name) => match self.resolve_export(target, name) {
                    Resolution::Found(Binding::Namespace(t)) => self.get_module_namespace(t)?,
                    Resolution::Found(Binding::Slot(t, s)) => {
                        let target_env = self.agent.modules[t as usize].env;
                        Value::object(self.new_list(&[target_env, Value::int(s as i32)]))
                    }
                    other => return Err(self.unresolvable(m, other, name, r)),
                },
            };
            if let Some(env) = env.as_object() {
                self.agent.heap.set_slot(env, slot as usize + 1, value);
            }
        }
        self.module_instantiate(m)
    }

    /// The SyntaxError of an import or indirect export that does not
    /// resolve.
    fn unresolvable(&mut self, m: u32, r: Resolution, name: Key, request: u32) -> Thrown {
        let name = self.key_text(name);
        let specifier = self.agent.modules[m as usize]
            .requests
            .get(request as usize)
            .map(|r| r.0.clone())
            .unwrap_or_default();
        let message = if r == Resolution::Ambiguous {
            format!("The requested module '{specifier}' contains conflicting star exports for name '{name}'")
        } else {
            format!("The requested module '{specifier}' does not provide an export named '{name}'")
        };
        self.syntax_error(&message)
    }

    fn key_text(&mut self, key: Key) -> String {
        let value = self.agent.heap.key_value(key);
        self.to_rust_string(value).unwrap_or_default()
    }

    /// Runs the body of `m` up to `op::ModuleInit` and keeps its frame.
    fn module_instantiate(&mut self, m: u32) -> JsResult<()> {
        let (script, env, realm) = {
            let rec = &self.agent.modules[m as usize];
            (rec.script, rec.env, rec.realm)
        };
        let saved_realm = self.agent.realm;
        let saved_top = self.agent.top;
        self.agent.realm = realm;
        self.agent.module_record = Value::UNDEFINED;
        let result = self.run_top(script, env, Value::UNDEFINED, Value::UNDEFINED);
        self.agent.realm = saved_realm;
        self.agent.top = saved_top;
        result?;
        let record = std::mem::replace(&mut self.agent.module_record, Value::UNDEFINED);
        if record.as_object().is_none() {
            return Err(self.internal("module body did not reach its instantiation"));
        }
        self.agent.modules[m as usize].record = record;
        Ok(())
    }

    // ----- exports -----

    /// 16.2.1.6.3 ResolveExport, with the recursion over star exports as
    /// a loop (an indirect export is a tail call).
    fn resolve_export(&mut self, module: u32, name: Key) -> Resolution {
        struct Frame {
            module: u32,
            name: Key,
            next: usize,
            star: Option<Binding>,
        }
        let default = self.agent.heap.intern_str("default");
        let mut set: Vec<(u32, Key)> = Vec::new();
        let mut stack: Vec<Frame> = Vec::new();
        let mut result: Option<Resolution> = None;
        let mut pending = Some((module, name));
        loop {
            if let Some((mut m, mut name)) = pending.take() {
                let found = loop {
                    if set.contains(&(m, name)) {
                        break Some(Resolution::Null);
                    }
                    set.push((m, name));
                    let rec = &self.agent.modules[m as usize];
                    if let Some(&(_, slot)) = rec.local_exports.iter().find(|e| e.0 == name) {
                        break Some(Resolution::Found(Binding::Slot(m, slot)));
                    }
                    if let Some(&(_, r, import)) =
                        rec.indirect_exports.iter().find(|e| e.0 == name)
                    {
                        let imported = rec.requested.get(r as usize).copied().unwrap_or(NONE);
                        if imported == NONE {
                            break Some(Resolution::Null);
                        }
                        match import {
                            None => break Some(Resolution::Found(Binding::Namespace(imported))),
                            Some(import) => {
                                m = imported;
                                name = import;
                                continue;
                            }
                        }
                    }
                    if name == default {
                        break Some(Resolution::Null);
                    }
                    break None;
                };
                match found {
                    Some(r) => result = Some(r),
                    None => stack.push(Frame {
                        module: m,
                        name,
                        next: 0,
                        star: None,
                    }),
                }
            }
            let Some(frame) = stack.last_mut() else {
                return result.unwrap_or(Resolution::Null);
            };
            if let Some(r) = result.take() {
                match r {
                    Resolution::Ambiguous => {
                        stack.pop();
                        result = Some(Resolution::Ambiguous);
                        continue;
                    }
                    Resolution::Null => {}
                    Resolution::Found(b) => match frame.star {
                        None => frame.star = Some(b),
                        Some(star) if star != b => {
                            stack.pop();
                            result = Some(Resolution::Ambiguous);
                            continue;
                        }
                        Some(_) => {}
                    },
                }
            }
            let rec = &self.agent.modules[frame.module as usize];
            if frame.next < rec.star_exports.len() {
                let r = rec.star_exports[frame.next];
                frame.next += 1;
                let imported = rec.requested.get(r as usize).copied().unwrap_or(NONE);
                if imported != NONE {
                    pending = Some((imported, frame.name));
                }
                continue;
            }
            let star = frame.star;
            stack.pop();
            result = Some(match star {
                Some(b) => Resolution::Found(b),
                None => Resolution::Null,
            });
        }
    }

    /// 16.2.1.6.2 GetExportedNames (each module of the star graph once).
    fn exported_names(&mut self, module: u32) -> Vec<Key> {
        let default = self.agent.heap.intern_str("default");
        let mut names: Vec<Key> = Vec::new();
        let mut seen = vec![module];
        let mut work = vec![(module, true)];
        while let Some((m, is_root)) = work.pop() {
            let rec = &self.agent.modules[m as usize];
            for name in rec
                .local_exports
                .iter()
                .map(|e| e.0)
                .chain(rec.indirect_exports.iter().map(|e| e.0))
            {
                if (is_root || name != default) && !names.contains(&name) {
                    names.push(name);
                }
            }
            for &r in rec.star_exports.iter().rev() {
                let imported = rec.requested.get(r as usize).copied().unwrap_or(NONE);
                if imported != NONE && !seen.contains(&imported) {
                    seen.push(imported);
                    work.push((imported, false));
                }
            }
        }
        names
    }

    /// 10.4.6.12 GetModuleNamespace (with 10.4.6.12 ModuleNamespaceCreate).
    pub(crate) fn get_module_namespace(&mut self, m: u32) -> JsResult<Value> {
        let existing = self.agent.modules[m as usize].namespace;
        if existing.as_object().is_some() {
            return Ok(existing);
        }
        let names = self.exported_names(m);
        let mut entries: Vec<(String, Key, Binding)> = Vec::new();
        for name in names {
            if let Resolution::Found(binding) = self.resolve_export(m, name) {
                let text = self.key_text(name);
                entries.push((text, name, binding));
            }
        }
        entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
        let realm = self.agent.modules[m as usize].realm;
        let saved_realm = self.agent.realm;
        self.agent.realm = realm;
        let target = self.new_object_of(Kind::Namespace, Value::NULL, 1);
        let mark = self.roots_mark();
        self.root(Value::object(target));
        self.agent.heap.set_slot(target, 0, Value::int(m as i32));
        let mut bindings = Vec::with_capacity(entries.len());
        let result = (|| -> JsResult<Value> {
            for (_, name, binding) in &entries {
                let value = self.agent.heap.key_value(*name);
                let key = self.to_property_key(value)?;
                let desc = super::object::Descriptor::data(
                    Value::UNDEFINED,
                    crate::heap::shape::ATTR_WRITABLE | crate::heap::shape::ATTR_ENUMERABLE,
                );
                self.define_own_property(target, key, &desc)?;
                bindings.push((key, *binding));
            }
            let tag = self.string("Module");
            let desc = super::object::Descriptor::data(tag, 0);
            self.define_own_property(target, WellKnown::ToStringTag.key(), &desc)?;
            self.prevent_extensions(target)?;
            let handler = self.intrinsic(Intrinsic::ModuleNamespaceHandler);
            Ok(Value::object(self.new_proxy(target, handler)))
        })();
        self.reset_roots(mark);
        self.agent.realm = saved_realm;
        let namespace = result?;
        let rec = &mut self.agent.modules[m as usize];
        rec.namespace = namespace;
        rec.ns_bindings = bindings;
        Ok(namespace)
    }

    /// The value of an export binding; a ReferenceError while it is
    /// uninitialised.
    fn module_binding_value(&mut self, binding: Binding, key: PropKey) -> JsResult<Value> {
        match binding {
            Binding::Namespace(m) => self.get_module_namespace(m),
            Binding::Slot(m, slot) => {
                let env = self.agent.modules[m as usize].env;
                let value = match env.as_object() {
                    Some(env) => self.agent.heap.slot(env, slot as usize + 1),
                    None => Value::UNDEFINED,
                };
                if value.is_uninit() {
                    let name = self.key_value(key);
                    let name = self.to_rust_string(name).unwrap_or_default();
                    return Err(self.reference_error(&format!(
                        "Cannot access '{name}' before initialization"
                    )));
                }
                Ok(value)
            }
        }
    }

    /// `op::ImportDeref`.
    pub(crate) fn import_deref(&mut self, value: Value, name: Key) -> JsResult<Value> {
        let Some(cell) = value.as_object() else {
            return Ok(value);
        };
        if self.agent.heap.kind(cell) != Kind::List {
            return Ok(value);
        }
        let heap = &self.agent.heap;
        let (env, slot) = match heap.dense(heap.idx(cell)) {
            [env, slot, ..] => (*env, slot.as_int().unwrap_or(0)),
            _ => (Value::UNDEFINED, 0),
        };
        let value = match env.as_object() {
            Some(env) => self.agent.heap.slot(env, slot as usize + 1),
            None => Value::UNDEFINED,
        };
        if value.is_uninit() {
            let name = self.key_text(name);
            return Err(self.reference_error(&format!(
                "Cannot access '{name}' before initialization"
            )));
        }
        Ok(value)
    }

    // ----- evaluation -----

    /// 16.2.1.5.3 Evaluate: the promise of the evaluation of `module`.
    pub(crate) fn module_evaluate(&mut self, module: u32) -> JsResult<ObjRef> {
        let mut module = module;
        let status = self.agent.modules[module as usize].status;
        if matches!(status, Status::EvaluatingAsync | Status::Evaluated) {
            module = self.agent.modules[module as usize].cycle_root;
        }
        if let Some(promise) = self.agent.modules[module as usize].capability.as_object() {
            return Ok(promise);
        }
        let realm = self.agent.realm;
        let promise = self.new_promise_in(realm);
        self.agent.modules[module as usize].capability = Value::object(promise);
        let mut stack = Vec::new();
        self.enter()?;
        let result = self.inner_evaluate(module, &mut stack);
        self.leave();
        match result {
            Ok(()) => {
                if self.agent.modules[module as usize].async_evaluation == 0 {
                    self.resolve_promise(promise, Value::UNDEFINED)?;
                }
            }
            Err(Thrown::Exception) => {
                let error = self.take_exception();
                for m in stack {
                    let rec = &mut self.agent.modules[m as usize];
                    rec.status = Status::Evaluated;
                    rec.error = Some(error);
                }
                self.reject_promise(promise, error)?;
            }
            Err(Thrown::Terminate) => return Err(Thrown::Terminate),
        }
        Ok(promise)
    }

    /// 16.2.1.5.3.1 InnerModuleEvaluation, with its recursion as a loop.
    fn inner_evaluate(&mut self, root: u32, stack: &mut Vec<u32>) -> JsResult<()> {
        let mut index = 0;
        if !self.evaluate_enter(root, stack, &mut index)? {
            return Ok(());
        }
        let mut frames: Vec<(u32, usize)> = vec![(root, 0)];
        while let Some(&(m, i)) = frames.last() {
            let rec = &self.agent.modules[m as usize];
            if i < rec.requested.len() {
                let r = rec.requested[i];
                if let Some(top) = frames.last_mut() {
                    top.1 += 1;
                }
                if self.evaluate_enter(r, stack, &mut index)? {
                    frames.push((r, 0));
                } else {
                    self.evaluate_after(m, r)?;
                }
                continue;
            }
            let rec = &self.agent.modules[m as usize];
            if rec.pending_async > 0 || rec.has_tla {
                self.agent.async_order += 1;
                let order = self.agent.async_order;
                let rec = &mut self.agent.modules[m as usize];
                rec.async_evaluation = order;
                if rec.pending_async == 0 {
                    self.execute_async_module(m)?;
                }
            } else {
                self.execute_module(m)?;
            }
            let rec = &self.agent.modules[m as usize];
            if rec.dfs_ancestor == rec.dfs_index {
                while let Some(done) = stack.pop() {
                    let rec = &mut self.agent.modules[done as usize];
                    rec.status = if rec.async_evaluation == 0 {
                        Status::Evaluated
                    } else {
                        Status::EvaluatingAsync
                    };
                    rec.cycle_root = m;
                    if done == m {
                        break;
                    }
                }
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                self.evaluate_after(parent, m)?;
            }
        }
        Ok(())
    }

    /// The start of InnerModuleEvaluation: true if `m` is to be visited.
    fn evaluate_enter(&mut self, m: u32, stack: &mut Vec<u32>, index: &mut u32) -> JsResult<bool> {
        if self.is_synthetic(m) {
            self.agent.modules[m as usize].status = Status::Evaluated;
            return Ok(false);
        }
        let rec = &mut self.agent.modules[m as usize];
        match rec.status {
            Status::EvaluatingAsync | Status::Evaluated => match rec.error {
                Some(error) => Err(self.throw(error)),
                None => Ok(false),
            },
            Status::Evaluating => Ok(false),
            Status::Linked => {
                rec.status = Status::Evaluating;
                rec.dfs_index = *index;
                rec.dfs_ancestor = *index;
                rec.pending_async = 0;
                *index += 1;
                stack.push(m);
                Ok(true)
            }
            Status::Unlinked | Status::Linking => Err(self.internal("evaluating a module that is not linked")),
        }
    }

    /// InnerModuleEvaluation step 11.c, after a required module.
    fn evaluate_after(&mut self, m: u32, required: u32) -> JsResult<()> {
        if self.is_synthetic(required) {
            return Ok(());
        }
        let mut required = required;
        let r = &self.agent.modules[required as usize];
        if r.status == Status::Evaluating {
            let ancestor = r.dfs_ancestor;
            let rec = &mut self.agent.modules[m as usize];
            rec.dfs_ancestor = rec.dfs_ancestor.min(ancestor);
        } else {
            required = r.cycle_root;
            if let Some(error) = self.agent.modules[required as usize].error {
                return Err(self.throw(error));
            }
        }
        if self.agent.modules[required as usize].async_evaluation != 0 {
            self.agent.modules[m as usize].pending_async += 1;
            self.agent.modules[required as usize].async_parents.push(m);
        }
        Ok(())
    }

    /// The promise of the body of `m`.
    fn body_promise(&self, m: u32) -> Option<ObjRef> {
        let record = self.agent.modules[m as usize].record.as_object()?;
        self.agent.heap.slot(record, 1).as_object()
    }

    /// Resumes the saved body of `m`, to its end or its first `await`.
    fn resume_body(&mut self, m: u32) -> JsResult<()> {
        let Some(record) = self.agent.modules[m as usize].record.as_object() else {
            return Err(self.internal("module body without a frame"));
        };
        self.resume_async(record, ResumeKind::Next, Value::UNDEFINED)
    }

    /// ExecuteModule of a module without top-level `await`.
    fn execute_module(&mut self, m: u32) -> JsResult<()> {
        self.resume_body(m)?;
        let Some(promise) = self.body_promise(m) else {
            return Err(self.internal("module body without a promise"));
        };
        match self.promise_state(promise) {
            REJECTED => {
                let reason = self.promise_result(promise);
                // Handled here: the evaluation passes it on.
                self.mark_promise_handled(promise);
                Err(self.throw(reason))
            }
            PENDING => Err(self.internal("a module without await did not finish")),
            _ => Ok(()),
        }
    }

    /// 16.2.1.5.3.2 ExecuteAsyncModule.
    fn execute_async_module(&mut self, m: u32) -> JsResult<()> {
        self.resume_body(m)?;
        let Some(promise) = self.body_promise(m) else {
            return Err(self.internal("module body without a promise"));
        };
        let mark = self.roots_mark();
        let index = Value::int(m as i32);
        let on_fulfilled = self.native_function_with(&ASYNC_FULFILLED, "", &[index]);
        self.root(Value::object(on_fulfilled));
        let on_rejected = self.native_function_with(&ASYNC_REJECTED, "", &[index]);
        self.root(Value::object(on_rejected));
        let result = self.perform_promise_then(
            promise,
            Value::object(on_fulfilled),
            Value::object(on_rejected),
            None,
        );
        self.reset_roots(mark);
        result
    }

    /// 16.2.1.5.3.4 AsyncModuleExecutionFulfilled.
    fn async_module_fulfilled(&mut self, module: u32) -> JsResult<()> {
        if self.agent.modules[module as usize].status == Status::Evaluated {
            return Ok(());
        }
        let rec = &mut self.agent.modules[module as usize];
        rec.async_evaluation = 0;
        rec.status = Status::Evaluated;
        if let Some(promise) = rec.capability.as_object() {
            self.resolve_promise(promise, Value::UNDEFINED)?;
        }
        // GatherAvailableAncestors.
        let mut list: Vec<u32> = Vec::new();
        let mut work = vec![module];
        while let Some(m) = work.pop() {
            let parents = self.agent.modules[m as usize].async_parents.clone();
            for p in parents {
                let root = self.agent.modules[p as usize].cycle_root;
                if list.contains(&p) || self.agent.modules[root as usize].error.is_some() {
                    continue;
                }
                let rec = &mut self.agent.modules[p as usize];
                rec.pending_async = rec.pending_async.saturating_sub(1);
                if rec.pending_async == 0 {
                    list.push(p);
                    if !rec.has_tla {
                        work.push(p);
                    }
                }
            }
        }
        list.sort_by_key(|&m| self.agent.modules[m as usize].async_evaluation);
        for m in list {
            let rec = &self.agent.modules[m as usize];
            if rec.status == Status::Evaluated {
                continue;
            }
            if rec.has_tla {
                self.execute_async_module(m)?;
                continue;
            }
            match self.execute_module(m) {
                Ok(()) => {
                    let rec = &mut self.agent.modules[m as usize];
                    rec.async_evaluation = 0;
                    rec.status = Status::Evaluated;
                    if let Some(promise) = rec.capability.as_object() {
                        self.resolve_promise(promise, Value::UNDEFINED)?;
                    }
                }
                Err(Thrown::Exception) => {
                    let error = self.take_exception();
                    self.async_module_rejected(m, error)?;
                }
                Err(Thrown::Terminate) => return Err(Thrown::Terminate),
            }
        }
        Ok(())
    }

    /// 16.2.1.5.3.5 AsyncModuleExecutionRejected, over the parents as a
    /// loop. The capability of a module is rejected before its parents
    /// are (the order of the current specification).
    fn async_module_rejected(&mut self, module: u32, error: Value) -> JsResult<()> {
        let mark = self.roots_mark();
        self.root(error);
        let mut frames: Vec<(u32, usize)> = Vec::new();
        let mut result = self.reject_enter(module, error);
        if let Ok(true) = result {
            frames.push((module, 0));
        }
        while let Some(&(m, i)) = frames.last() {
            let parents = &self.agent.modules[m as usize].async_parents;
            if i >= parents.len() {
                frames.pop();
                continue;
            }
            let p = parents[i];
            if let Some(top) = frames.last_mut() {
                top.1 += 1;
            }
            result = self.reject_enter(p, error);
            match result {
                Ok(true) => frames.push((p, 0)),
                Ok(false) => {}
                Err(_) => break,
            }
        }
        self.reset_roots(mark);
        result.map(|_| ())
    }

    /// The steps of AsyncModuleExecutionRejected for `m` itself: false if
    /// it had already ended.
    fn reject_enter(&mut self, m: u32, error: Value) -> JsResult<bool> {
        let rec = &mut self.agent.modules[m as usize];
        if rec.status == Status::Evaluated {
            return Ok(false);
        }
        rec.error = Some(error);
        rec.status = Status::Evaluated;
        if let Some(promise) = rec.capability.as_object() {
            self.reject_promise(promise, error)?;
        }
        Ok(true)
    }

    // ----- import.meta and import() -----

    /// The module of the running code (GetActiveScriptOrModule), or
    /// `NONE` for a script.
    pub(crate) fn active_module(&self) -> u32 {
        for frame in self.agent.frames.iter().rev() {
            let module = match self.agent.scripts.get(frame.script as usize) {
                Some(Some(linked)) => linked.module,
                _ => NO_MODULE,
            };
            if module != SKIP_MODULE {
                return module;
            }
        }
        NO_MODULE
    }

    /// `op::ImportMeta`: the `import.meta` object of the running module
    /// (16.2.1.11 and 13.3.12.1).
    pub(crate) fn import_meta(&mut self, script: u32) -> JsResult<Value> {
        let m = match self.agent.scripts.get(script as usize) {
            Some(Some(linked)) => linked.module,
            _ => NO_MODULE,
        };
        let Some(rec) = self.agent.modules.get(m as usize) else {
            return Err(self.syntax_error("import.meta outside a module"));
        };
        if rec.meta.as_object().is_some() {
            return Ok(rec.meta);
        }
        let key = rec.key.clone();
        let object = self.new_object_with_proto(Value::NULL);
        let meta = Value::object(object);
        self.agent.modules[m as usize].meta = meta;
        for (name, value) in self.host.import_meta_properties(&key) {
            let value = self.string(&value);
            self.define_value(object, &name, value, crate::heap::shape::ATTR_DEFAULT);
        }
        Ok(meta)
    }

    /// `op::ImportCall` (13.3.10.1 EvaluateImportCall): a promise for the
    /// namespace; the loading happens in a job.
    pub(crate) fn import_call(&mut self, specifier: Value, options: Value) -> JsResult<Value> {
        let referrer = self.active_module();
        let realm = self.agent.realm;
        let promise = self.new_promise_in(realm);
        let mark = self.roots_mark();
        self.root(Value::object(promise));
        let result = match self.import_arguments(specifier, options) {
            Ok((specifier, kind)) => {
                self.root(specifier);
                let referrer = Value::int(referrer as i32);
                let job = self.native_function_with(
                    &IMPORT_JOB,
                    "",
                    &[Value::object(promise), specifier, referrer, kind],
                );
                self.enqueue_microtask(Value::object(job), &[])
            }
            Err(Thrown::Exception) => {
                let error = self.take_exception();
                self.reject_promise(promise, error)
            }
            Err(Thrown::Terminate) => Err(Thrown::Terminate),
        };
        self.reset_roots(mark);
        result?;
        Ok(Value::object(promise))
    }

    /// Steps 9 and 10 of EvaluateImportCall: the specifier string and the
    /// `type` attribute (or undefined).
    fn import_arguments(&mut self, specifier: Value, options: Value) -> JsResult<(Value, Value)> {
        let specifier = self.to_string(specifier)?;
        let specifier = Value::string(specifier);
        if options.is_undefined() {
            return Ok((specifier, Value::UNDEFINED));
        }
        let Some(options) = options.as_object() else {
            return Err(self.type_error("The second argument of import() must be an object"));
        };
        let mark = self.roots_mark();
        self.root(specifier);
        let result = (|| -> JsResult<Value> {
            let with = self.get_named(options, "with")?;
            if with.is_undefined() {
                return Ok(Value::UNDEFINED);
            }
            let Some(with) = with.as_object() else {
                return Err(self.type_error("The 'with' option of import() must be an object"));
            };
            let mut kind = Value::UNDEFINED;
            let keys = self.own_keys(with)?;
            for key in keys {
                if let PropKey::Key(k) = key
                    && k.is_symbol()
                {
                    continue;
                }
                let Some(prop) = self.get_own_property(with, key)? else {
                    continue;
                };
                if prop.attrs() & crate::heap::shape::ATTR_ENUMERABLE == 0 {
                    continue;
                }
                let value = self.get(with, key, Value::object(with))?;
                if !value.is_string() {
                    return Err(self.type_error("Import attribute values must be strings"));
                }
                let name = self.key_value(key);
                if self.to_rust_string(name)? == "type" {
                    kind = value;
                }
            }
            Ok(kind)
        })();
        self.reset_roots(mark);
        Ok((specifier, result?))
    }

    /// The loading, linking and evaluation of a dynamic import, settling
    /// `promise`.
    fn import_continue(&mut self, promise: ObjRef, specifier: Value, referrer: u32, kind: Value) -> JsResult<()> {
        let result = (|| -> JsResult<(u32, ObjRef)> {
            let specifier = self.to_rust_string(specifier)?;
            let kind = if kind.is_string() {
                Some(self.to_rust_string(kind)?)
            } else {
                None
            };
            let realm = self.agent.realm;
            let m = self.load_imported(referrer, &specifier, kind.as_deref(), realm)?;
            self.load_graph(m)?;
            self.link(m)?;
            let evaluation = self.module_evaluate(m)?;
            Ok((m, evaluation))
        })();
        match result {
            Ok((m, evaluation)) => {
                let mark = self.roots_mark();
                let on_fulfilled = self.native_function_with(
                    &IMPORT_FULFILLED,
                    "",
                    &[Value::object(promise), Value::int(m as i32)],
                );
                self.root(Value::object(on_fulfilled));
                let on_rejected =
                    self.native_function_with(&IMPORT_REJECTED, "", &[Value::object(promise)]);
                self.root(Value::object(on_rejected));
                let result = self.perform_promise_then(
                    evaluation,
                    Value::object(on_fulfilled),
                    Value::object(on_rejected),
                    None,
                );
                self.reset_roots(mark);
                result
            }
            Err(Thrown::Exception) => {
                let error = self.take_exception();
                self.reject_promise(promise, error)
            }
            Err(Thrown::Terminate) => Err(Thrown::Terminate),
        }
    }
}

fn captured_module(cx: &Cx<'_>, args: &Args, index: usize) -> u32 {
    args.captured(cx, index).as_int().map_or(NONE, |m| m as u32)
}

fn async_fulfilled(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let m = captured_module(cx, &args, 0);
    if (m as usize) < cx.agent.modules.len() {
        cx.async_module_fulfilled(m)?;
    }
    Ok(Value::UNDEFINED)
}

fn async_rejected(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let m = captured_module(cx, &args, 0);
    let error = args.get(cx, 0);
    if (m as usize) < cx.agent.modules.len() {
        cx.async_module_rejected(m, error)?;
    }
    Ok(Value::UNDEFINED)
}

fn import_job(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let Some(promise) = args.captured(cx, 0).as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let specifier = args.captured(cx, 1);
    let referrer = captured_module(cx, &args, 2);
    let kind = args.captured(cx, 3);
    cx.import_continue(promise, specifier, referrer, kind)?;
    Ok(Value::UNDEFINED)
}

fn import_fulfilled(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let Some(promise) = args.captured(cx, 0).as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let m = captured_module(cx, &args, 1);
    match cx.get_module_namespace(m) {
        Ok(namespace) => cx.resolve_promise(promise, namespace)?,
        Err(Thrown::Exception) => {
            let error = cx.take_exception();
            cx.reject_promise(promise, error)?;
        }
        Err(Thrown::Terminate) => return Err(Thrown::Terminate),
    }
    Ok(Value::UNDEFINED)
}

fn import_rejected(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if let Some(promise) = args.captured(cx, 0).as_object() {
        let error = args.get(cx, 0);
        cx.reject_promise(promise, error)?;
    }
    Ok(Value::UNDEFINED)
}

// ----- the namespace object's traps -----

/// The module and binding a namespace trap is asked about: `None` for a
/// key that is not an export name (a symbol, say).
fn ns_lookup(cx: &mut Cx<'_>, target: Value, key: Value) -> JsResult<(ObjRef, PropKey, Option<Binding>)> {
    let Some(target) = target.as_object() else {
        return Err(cx.type_error("namespace trap without its target"));
    };
    let key = cx.to_property_key(key)?;
    let m = cx.agent.heap.slot(target, 0).as_int().map_or(NONE, |m| m as u32);
    let binding = cx
        .agent
        .modules
        .get(m as usize)
        .and_then(|rec| rec.ns_bindings.iter().find(|e| e.0 == key).map(|e| e.1));
    Ok((target, key, binding))
}

/// 10.4.6.8 [[Get]].
fn ns_get(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (target, key, binding) = ns_lookup(cx, args.get(cx, 0), args.get(cx, 1))?;
    match binding {
        Some(binding) => cx.module_binding_value(binding, key),
        None => {
            let receiver = args.get(cx, 2);
            cx.get(target, key, receiver)
        }
    }
}

/// 10.4.6.5 [[GetOwnProperty]].
fn ns_get_own_property(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (target, key, binding) = ns_lookup(cx, args.get(cx, 0), args.get(cx, 1))?;
    let prop = match binding {
        Some(binding) => {
            let value = cx.module_binding_value(binding, key)?;
            Some(super::object::Prop::Data {
                value,
                attrs: crate::heap::shape::ATTR_WRITABLE | crate::heap::shape::ATTR_ENUMERABLE,
            })
        }
        None => cx.get_own_property(target, key)?,
    };
    Ok(crate::builtins::from_property_descriptor(cx, prop))
}

/// 10.4.6.6 [[DefineOwnProperty]].
fn ns_define_property(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (target, key, binding) = ns_lookup(cx, args.get(cx, 0), args.get(cx, 1))?;
    let attributes = args.get(cx, 2);
    let desc = crate::builtins::to_property_descriptor(cx, attributes)?;
    let Some(binding) = binding else {
        if let PropKey::Key(k) = key
            && k.is_symbol()
        {
            return Ok(Value::boolean(cx.define_own_property(target, key, &desc)?));
        }
        return Ok(Value::FALSE);
    };
    let current = cx.module_binding_value(binding, key)?;
    if desc.configurable == Some(true)
        || desc.enumerable == Some(false)
        || desc.get.is_some()
        || desc.set.is_some()
        || desc.writable == Some(false)
    {
        return Ok(Value::FALSE);
    }
    Ok(Value::boolean(match desc.value {
        Some(value) => cx.same_value(value, current),
        None => true,
    }))
}

/// 10.4.6.9 [[Set]].
fn ns_set(_cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::FALSE)
}
