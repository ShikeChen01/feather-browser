//! Names looked up at run time: globals, the bindings behind `with` and
//! direct `eval`, and the instantiation of top-level declarations
//! (16.1.7 GlobalDeclarationInstantiation, 19.2.1.3
//! EvalDeclarationInstantiation).
//!
//! An environment record is a heap record of kind `Env` whose shape names
//! its bindings (slot 0 is the parent), or of kind `WithEnv` (slots:
//! parent, object). The end of the chain is the realm's global
//! environment: a declarative record for `let` and `const`, then the
//! global object.
//!
//! The attribute bits of a binding reuse the property bits under other
//! names, below.

use super::object::{Descriptor, Prop};
use super::{Cx, GLOBAL_IN_ENV, GLOBAL_SLOT, GLOBAL_WRITABLE, JsResult, Thrown};
use crate::bytecode::{
    BIND_LEXICAL, BIND_MUTABLE, BIND_STRICT, BIND_VAR, ScopeDesc, TopDeclarations,
};
use crate::heap::shape::{ATTR_ACCESSOR, ATTR_DEFAULT, ATTR_ENUMERABLE, ATTR_WRITABLE};
use crate::heap::{F_K1, F_K2, Key, Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;

/// The binding can be assigned to.
pub(crate) const ENV_MUTABLE: u8 = 1;
/// Assignment to the (immutable) binding throws even in sloppy code.
pub(crate) const ENV_STRICT: u8 = 2;
/// A `var`-like binding: no clash with a `var` of the same name in eval
/// code.
pub(crate) const ENV_VARLIKE: u8 = 4;
/// Made by `eval`: can be deleted.
pub(crate) const ENV_DELETABLE: u8 = 8;

/// Where a name was found.
#[derive(Clone, Copy)]
pub(crate) enum Binding {
    /// In a declarative record.
    Slot {
        env: ObjRef,
        slot: u32,
        attrs: u8,
    },
    /// A property of the object of a `with`, or of the global object.
    Object {
        object: ObjRef,
        with: bool,
    },
    None,
}

impl Cx<'_> {
    /// The shape of the environment record of a scope.
    pub(crate) fn env_shape(&mut self, desc: &ScopeDesc, keys: &[Key]) -> u32 {
        let heap = &mut self.agent.heap;
        let mut shape = heap.shapes.root(Value::NULL, 1);
        for &(name, bits) in &desc.bindings {
            let key = keys.get(name as usize).copied().unwrap_or(Key(0));
            let mut attrs = 0;
            if !desc.is_private_scope {
                if bits & BIND_MUTABLE != 0 {
                    attrs |= ENV_MUTABLE;
                }
                if bits & BIND_STRICT != 0 {
                    attrs |= ENV_STRICT;
                }
                if bits & BIND_VAR != 0 {
                    attrs |= ENV_VARLIKE;
                }
            }
            shape = heap.shapes.add(shape, key, attrs);
        }
        shape
    }

    /// A new environment record for scope `desc`, child of `parent`.
    pub(crate) fn new_env(&mut self, shape: u32, desc: &ScopeDesc, parent: Value) -> ObjRef {
        let heap = &mut self.agent.heap;
        let env = heap.alloc_object(Kind::Env, shape, desc.bindings.len() + 1);
        let i = heap.idx(env);
        heap.set_slot_at(i, 0, parent);
        for (index, &(_, bits)) in desc.bindings.iter().enumerate() {
            if bits & BIND_LEXICAL != 0 {
                heap.set_slot_at(i, index + 1, Value::UNINIT);
            }
        }
        if desc.is_var_scope {
            heap.objects[i].set_flag(F_K1);
        }
        if desc.is_param_scope {
            heap.objects[i].set_flag(F_K2);
        }
        env
    }

    /// A new private environment record (`Kind::PrivateEnv`) with fresh
    /// unique `Kind::PrivateName` identities for each declared private name.
    pub(crate) fn new_private_env(
        &mut self,
        shape: u32,
        desc: &ScopeDesc,
        keys: &[Key],
        parent: Value,
    ) -> ObjRef {
        let count = desc.bindings.len();
        let env = self
            .agent
            .heap
            .alloc_object(Kind::PrivateEnv, shape, count + 1);
        self.agent.heap.set_slot(env, 0, parent);
        for (index, &(name_id, priv_kind)) in desc.bindings.iter().enumerate() {
            let key = keys.get(name_id as usize).copied().unwrap_or(Key(0));
            let s = self.agent.heap.strings.atom_ref(key.index());
            let mut units = Vec::with_capacity(1 + self.agent.heap.str_len(s) as usize);
            units.push(u16::from(b'#'));
            units.extend_from_slice(&self.agent.heap.str_units(s));
            let desc_val = self.string_from_units(&units);
            let pn = self.new_object_of(Kind::PrivateName, Value::NULL, 4);
            let heap = &mut self.agent.heap;
            heap.set_slot(pn, 0, Value::int(i32::from(priv_kind)));
            heap.set_slot(pn, 1, desc_val);
            heap.set_slot(pn, 2, Value::UNDEFINED);
            heap.set_slot(pn, 3, Value::UNDEFINED);
            heap.set_slot(env, index + 1, Value::object(pn));
        }
        env
    }

    /// Resolves a private name dynamically through enclosing `Kind::PrivateEnv`
    /// records (used by direct `eval`).
    pub(crate) fn resolve_private_name_dynamic(&mut self, env: Value, key: Key) -> JsResult<Value> {
        let mut current = env;
        while let Some(e) = current.as_object() {
            let heap = &self.agent.heap;
            let i = heap.idx(e);
            if heap.objects[i].kind() == Kind::PrivateEnv
                && let Some((slot, _)) = heap.lookup(i, key)
            {
                return Ok(heap.slots.get(heap.objects[i].slots, slot as usize));
            }
            current = heap.slot(e, 0);
        }
        let name = self.key_display(PropKey::Key(key));
        Err(self.syntax_error(&format!(
            "Private field '#{name}' must be declared in an enclosing class"
        )))
    }

    /// Collects all private identifier names (without `#`) visible from `env`
    /// so direct `eval` can seed the parser's private-name table.
    pub(crate) fn collect_private_names_in_env(&mut self, env: Value) -> Vec<String> {
        let mut names = Vec::new();
        let mut props = Vec::new();
        let mut current = env;
        while let Some(e) = current.as_object() {
            let i = self.agent.heap.idx(e);
            if self.agent.heap.objects[i].kind() == Kind::PrivateEnv {
                props.clear();
                self.agent.heap.own_properties(i, &mut props);
                for &(k, _, _) in &props {
                    let s = self.agent.heap.strings.atom_ref(k.index());
                    names.push(self.agent.heap.str_lossy(s));
                }
            }
            current = self.agent.heap.slot(e, 0);
        }
        names
    }

    /// 9.1.2.1 GetIdentifierReference, from `env` outwards.
    pub(crate) fn resolve_binding(&mut self, env: Value, key: Key) -> JsResult<Binding> {
        let mut env = env;
        while let Some(e) = env.as_object() {
            let heap = &self.agent.heap;
            let i = heap.idx(e);
            match heap.objects[i].kind() {
                Kind::Env => {
                    if let Some((slot, attrs)) = heap.lookup(i, key) {
                        return Ok(Binding::Slot {
                            env: e,
                            slot,
                            attrs,
                        });
                    }
                }
                Kind::WithEnv => {
                    if let Some(object) = heap.slot(e, 1).as_object()
                        && self.has_property(object, PropKey::Key(key))?
                    {
                        let unscopables =
                            self.get(object, WellKnown::Unscopables.key(), Value::object(object))?;
                        let blocked = match unscopables.as_object() {
                            Some(u) => {
                                let mark = self.roots_mark();
                                self.root(unscopables);
                                let flag = self.get(u, PropKey::Key(key), unscopables);
                                self.reset_roots(mark);
                                self.to_boolean(flag?)
                            }
                            None => false,
                        };
                        if !blocked {
                            return Ok(Binding::Object { object, with: true });
                        }
                    }
                }
                Kind::PrivateEnv => {}
                _ => break,
            }
            env = self.agent.heap.slot(e, 0);
        }
        let realm = self.realm();
        let (global_env, global) = (realm.global_env, realm.global);
        let heap = &self.agent.heap;
        if let Some((slot, attrs)) = heap.lookup(heap.idx(global_env), key) {
            return Ok(Binding::Slot {
                env: global_env,
                slot,
                attrs,
            });
        }
        if self.has_property(global, PropKey::Key(key))? {
            return Ok(Binding::Object {
                object: global,
                with: false,
            });
        }
        Ok(Binding::None)
    }

    #[cold]
    pub(crate) fn not_defined(&mut self, key: Key) -> Thrown {
        let name = self.key_display(PropKey::Key(key));
        self.reference_error(&format!("{name} is not defined"))
    }

    #[cold]
    pub(crate) fn uninitialized(&mut self, key: Key) -> Thrown {
        let name = self.key_display(PropKey::Key(key));
        self.reference_error(&format!("Cannot access '{name}' before initialization"))
    }

    #[cold]
    pub(crate) fn constant_assignment(&mut self, key: Key) -> Thrown {
        let name = self.key_display(PropKey::Key(key));
        self.type_error(&format!("Assignment to constant variable '{name}'"))
    }

    /// GetValue of a resolved binding. `this` receives the object of a
    /// `with` (the `this` of a call of the name).
    fn binding_value(
        &mut self,
        binding: Binding,
        key: Key,
        typeof_: bool,
        strict: bool,
    ) -> JsResult<(Value, Value)> {
        match binding {
            Binding::Slot { env, slot, .. } => {
                let value = self.agent.heap.slot(env, slot as usize);
                if value.is_uninit() {
                    return Err(self.uninitialized(key));
                }
                // An import binding of a module, found by name (direct eval).
                if let Some(o) = value.as_object()
                    && self.agent.heap.kind(o) == Kind::List
                {
                    return Ok((self.import_deref(value, key)?, Value::UNDEFINED));
                }
                Ok((value, Value::UNDEFINED))
            }
            Binding::Object { object, with } => {
                let receiver = Value::object(object);
                // 9.1.1.2.6 GetBindingValue: HasProperty is checked even in
                // sloppy code (observable on Proxy binding objects and when
                // `@@unscopables` deleted the property in between).
                if with && !self.has_property(object, PropKey::Key(key))? {
                    if strict {
                        return Err(self.not_defined(key));
                    }
                    return Ok((Value::UNDEFINED, receiver));
                }
                let value = self.get(object, PropKey::Key(key), receiver)?;
                Ok((value, if with { receiver } else { Value::UNDEFINED }))
            }
            Binding::None => {
                if typeof_ {
                    Ok((Value::UNDEFINED, Value::UNDEFINED))
                } else {
                    Err(self.not_defined(key))
                }
            }
        }
    }

    /// The value of the name `key` seen from `env`, and the `this` a call
    /// of it gets.
    #[inline(never)]
    pub(crate) fn get_name(
        &mut self,
        env: Value,
        key: Key,
        typeof_: bool,
        strict: bool,
    ) -> JsResult<(Value, Value)> {
        let binding = self.resolve_binding(env, key)?;
        self.binding_value(binding, key, typeof_, strict)
    }

    /// PutValue to a resolved binding.
    fn binding_assign(
        &mut self,
        binding: Binding,
        key: Key,
        value: Value,
        strict: bool,
    ) -> JsResult<()> {
        match binding {
            Binding::Slot { env, slot, attrs } => {
                let heap = &mut self.agent.heap;
                if heap.slot(env, slot as usize).is_uninit() {
                    return Err(self.uninitialized(key));
                }
                if attrs & ENV_MUTABLE == 0 {
                    if strict || attrs & ENV_STRICT != 0 {
                        return Err(self.constant_assignment(key));
                    }
                    return Ok(());
                }
                heap.set_slot(env, slot as usize, value);
                Ok(())
            }
            Binding::Object { object, with } => {
                let pk = PropKey::Key(key);
                if with || strict {
                    let still = self.has_property(object, pk)?;
                    if !still && strict {
                        return Err(self.not_defined(key));
                    }
                }
                let ok = self.set(object, pk, value, Value::object(object))?;
                if !ok && strict {
                    return Err(self.cannot_assign(pk));
                }
                Ok(())
            }
            Binding::None => {
                if strict {
                    return Err(self.not_defined(key));
                }
                let global = self.global_object();
                self.set(global, PropKey::Key(key), value, Value::object(global))?;
                Ok(())
            }
        }
    }

    /// Assigns to the name `key` seen from `env`.
    #[inline(never)]
    pub(crate) fn set_name(
        &mut self,
        env: Value,
        key: Key,
        value: Value,
        strict: bool,
    ) -> JsResult<()> {
        let binding = self.resolve_binding(env, key)?;
        self.binding_assign(binding, key, value, strict)
    }

    /// The base of the reference to `key`: the environment record that has
    /// the binding, the global object, or undefined if nothing has it.
    pub(crate) fn resolve_name(&mut self, env: Value, key: Key) -> JsResult<Value> {
        Ok(match self.resolve_binding(env, key)? {
            Binding::Slot { env, .. } => Value::object(env),
            Binding::Object { object, with } => {
                if with {
                    // Find the record again: the base is the `with` record.
                    self.with_record(env, object)
                } else {
                    Value::object(object)
                }
            }
            Binding::None => Value::UNDEFINED,
        })
    }

    fn with_record(&self, env: Value, object: ObjRef) -> Value {
        let heap = &self.agent.heap;
        let mut env = env;
        while let Some(e) = env.as_object() {
            if heap.kind(e) == Kind::WithEnv && heap.slot(e, 1) == Value::object(object) {
                return env;
            }
            env = heap.slot(e, 0);
        }
        Value::object(object)
    }

    /// The binding `key` of a base that `resolve_name` returned.
    fn binding_in_base(&mut self, base: Value, key: Key) -> Binding {
        let Some(b) = base.as_object() else {
            return Binding::None;
        };
        let heap = &self.agent.heap;
        match heap.kind(b) {
            Kind::Env => match heap.lookup(heap.idx(b), key) {
                Some((slot, attrs)) => Binding::Slot {
                    env: b,
                    slot,
                    attrs,
                },
                None => Binding::None,
            },
            Kind::WithEnv => match heap.slot(b, 1).as_object() {
                Some(object) => Binding::Object { object, with: true },
                None => Binding::None,
            },
            _ => Binding::Object {
                object: b,
                with: false,
            },
        }
    }

    /// PutValue: assigns to `key` in the base found earlier.
    pub(crate) fn put_name(
        &mut self,
        base: Value,
        key: Key,
        value: Value,
        strict: bool,
    ) -> JsResult<()> {
        let binding = self.binding_in_base(base, key);
        if let Binding::Object { object, with: true } = binding {
            // 9.1.1.2.5 SetMutableBinding of an object record.
            let pk = PropKey::Key(key);
            let still = self.has_property(object, pk)?;
            if !still && strict {
                return Err(self.not_defined(key));
            }
            let ok = self.set(object, pk, value, Value::object(object))?;
            if !ok && strict {
                return Err(self.cannot_assign(pk));
            }
            return Ok(());
        }
        self.binding_assign(binding, key, value, strict)
    }

    /// GetValue of `key` in the base found earlier.
    pub(crate) fn get_name_from(&mut self, base: Value, key: Key, strict: bool) -> JsResult<Value> {
        let binding = self.binding_in_base(base, key);
        if let (Binding::None, Some(b)) = (binding, base.as_object())
            && self.agent.heap.kind(b) == Kind::Env
        {
            // The binding was deleted in between.
            return Err(self.not_defined(key));
        }
        Ok(self.binding_value(binding, key, false, strict)?.0)
    }

    /// `delete name`.
    pub(crate) fn delete_name(&mut self, env: Value, key: Key) -> JsResult<bool> {
        match self.resolve_binding(env, key)? {
            Binding::Slot { env, attrs, .. } => {
                if attrs & ENV_DELETABLE == 0 {
                    return Ok(false);
                }
                let heap = &mut self.agent.heap;
                let i = heap.idx(env);
                heap.remove_property(i, key);
                Ok(true)
            }
            Binding::Object { object, with } => {
                let _ = with;
                self.delete(object, PropKey::Key(key))
            }
            Binding::None => Ok(true),
        }
    }

    // ----- globals, fast -----

    /// The value of the global name `key`.
    #[inline(never)]
    pub(crate) fn get_global(
        &mut self,
        key: Key,
        typeof_: bool,
        cache: Option<&AtomicU64>,
    ) -> JsResult<Value> {
        let realm = &self.agent.realms[self.agent.realm as usize];
        let heap = &self.agent.heap;
        let ei = heap.idx(realm.global_env);
        if let Some((slot, attrs)) = heap.lookup(ei, key) {
            let value = heap.slots.get(heap.objects[ei].slots, slot as usize);
            if !value.is_internal() {
                let writable = attrs & ENV_MUTABLE != 0;
                remember(heap.epoch, cache, slot, GLOBAL_IN_ENV, writable);
                return Ok(value);
            }
        } else {
            let gi = heap.idx(realm.global);
            if let Some((slot, attrs)) = heap.lookup(gi, key)
                && attrs & ATTR_ACCESSOR == 0
            {
                let value = heap.slots.get(heap.objects[gi].slots, slot as usize);
                if !value.is_internal() {
                    remember(heap.epoch, cache, slot, 0, attrs & ATTR_WRITABLE != 0);
                    return Ok(value);
                }
            }
        }
        Ok(self.get_name(Value::UNDEFINED, key, typeof_, false)?.0)
    }

    /// Assigns to the global name `key`.
    #[inline(never)]
    pub(crate) fn set_global(
        &mut self,
        key: Key,
        value: Value,
        strict: bool,
        cache: Option<&AtomicU64>,
    ) -> JsResult<()> {
        let realm = &self.agent.realms[self.agent.realm as usize];
        let heap = &mut self.agent.heap;
        let ei = heap.idx(realm.global_env);
        if let Some((slot, attrs)) = heap.lookup(ei, key) {
            let old = heap.slots.get(heap.objects[ei].slots, slot as usize);
            if attrs & ENV_MUTABLE != 0 && !old.is_internal() {
                remember(heap.epoch, cache, slot, GLOBAL_IN_ENV, true);
                heap.set_slot_at(ei, slot as usize, value);
                return Ok(());
            }
        } else {
            let gi = heap.idx(realm.global);
            if let Some((slot, attrs)) = heap.lookup(gi, key)
                && attrs & (ATTR_ACCESSOR | ATTR_WRITABLE) == ATTR_WRITABLE
            {
                let old = heap.slots.get(heap.objects[gi].slots, slot as usize);
                if !old.is_internal() {
                    remember(heap.epoch, cache, slot, 0, true);
                    heap.set_slot_at(gi, slot as usize, value);
                    return Ok(());
                }
            }
        }
        self.set_name(Value::UNDEFINED, key, value, strict)
    }

    /// Initialises the global lexical binding `key`.
    pub(crate) fn init_global(&mut self, key: Key, value: Value) {
        let global_env = self.realm().global_env;
        let heap = &mut self.agent.heap;
        let i = heap.idx(global_env);
        if let Some((slot, _)) = heap.lookup(i, key) {
            heap.set_slot_at(i, slot as usize, value);
        }
    }

    // ----- declarations -----

    fn has_lexical_declaration(&self, key: Key) -> bool {
        let heap = &self.agent.heap;
        heap.lookup(heap.idx(self.realm().global_env), key)
            .is_some()
    }

    /// 9.1.1.4.14 HasRestrictedGlobalProperty.
    fn has_restricted_global_property(&mut self, key: Key) -> JsResult<bool> {
        let global = self.global_object();
        Ok(match self.get_own_property(global, PropKey::Key(key))? {
            Some(prop) => !prop.configurable(),
            None => false,
        })
    }

    /// 9.1.1.4.15 CanDeclareGlobalVar.
    fn can_declare_global_var(&mut self, key: Key) -> JsResult<bool> {
        let global = self.global_object();
        if self.get_own_property(global, PropKey::Key(key))?.is_some() {
            return Ok(true);
        }
        self.is_extensible(global)
    }

    /// 9.1.1.4.16 CanDeclareGlobalFunction.
    fn can_declare_global_function(&mut self, key: Key) -> JsResult<bool> {
        let global = self.global_object();
        Ok(match self.get_own_property(global, PropKey::Key(key))? {
            None => self.is_extensible(global)?,
            Some(prop) => {
                if prop.configurable() {
                    return Ok(true);
                }
                matches!(prop, Prop::Data { attrs, .. }
                    if attrs & (ATTR_WRITABLE | ATTR_ENUMERABLE) == ATTR_WRITABLE | ATTR_ENUMERABLE)
            }
        })
    }

    /// 9.1.1.4.17 CreateGlobalVarBinding.
    fn create_global_var_binding(&mut self, key: Key, deletable: bool) -> JsResult<()> {
        let global = self.global_object();
        let pk = PropKey::Key(key);
        if self.get_own_property(global, pk)?.is_none() && self.is_extensible(global)? {
            let attrs = if deletable {
                ATTR_DEFAULT
            } else {
                ATTR_WRITABLE | ATTR_ENUMERABLE
            };
            self.define_property_or_throw(global, pk, &Descriptor::data(Value::UNDEFINED, attrs))?;
        }
        Ok(())
    }

    /// 9.1.1.4.18 CreateGlobalFunctionBinding.
    fn create_global_function_binding(
        &mut self,
        key: Key,
        value: Value,
        deletable: bool,
    ) -> JsResult<()> {
        let global = self.global_object();
        let pk = PropKey::Key(key);
        let existing = self.get_own_property(global, pk)?;
        let desc = match existing {
            Some(prop) if !prop.configurable() => Descriptor::value_only(value),
            _ => Descriptor::data(
                value,
                if deletable {
                    ATTR_DEFAULT
                } else {
                    ATTR_WRITABLE | ATTR_ENUMERABLE
                },
            ),
        };
        self.define_property_or_throw(global, pk, &desc)?;
        self.set(global, pk, value, Value::object(global))?;
        Ok(())
    }

    #[cold]
    fn redeclaration(&mut self, key: Key) -> Thrown {
        let name = self.key_display(PropKey::Key(key));
        self.syntax_error(&format!("Identifier '{name}' has already been declared"))
    }

    #[cold]
    fn cannot_declare(&mut self, key: Key) -> Thrown {
        let name = self.key_display(PropKey::Key(key));
        self.type_error(&format!("Cannot declare global '{name}'"))
    }

    /// 16.1.7 GlobalDeclarationInstantiation, the part before any binding
    /// is made: the checks, and the lexical bindings. The code of the
    /// script then declares its functions and variables itself
    /// (`declare_var`).
    pub(crate) fn global_declaration_instantiation(
        &mut self,
        decls: &TopDeclarations,
        keys: &[Key],
    ) -> JsResult<()> {
        let key_of = |name: u32| keys.get(name as usize).copied().unwrap_or(Key(0));
        for &(name, _) in &decls.lexical {
            let key = key_of(name);
            if self.has_lexical_declaration(key) || self.has_restricted_global_property(key)? {
                return Err(self.redeclaration(key));
            }
        }
        for &name in decls
            .vars
            .iter()
            .chain(decls.functions.iter().map(|(n, _)| n))
        {
            let key = key_of(name);
            if self.has_lexical_declaration(key) {
                return Err(self.redeclaration(key));
            }
        }
        for &(name, _) in &decls.functions {
            let key = key_of(name);
            if !self.can_declare_global_function(key)? {
                return Err(self.cannot_declare(key));
            }
        }
        for &name in &decls.vars {
            let key = key_of(name);
            if !self.can_declare_global_var(key)? {
                return Err(self.cannot_declare(key));
            }
        }
        let global_env = self.realm().global_env;
        for &(name, is_const) in &decls.lexical {
            let key = key_of(name);
            let attrs = if is_const { ENV_STRICT } else { ENV_MUTABLE };
            let heap = &mut self.agent.heap;
            let i = heap.idx(global_env);
            heap.add_property(i, key, attrs, Value::UNINIT);
        }
        Ok(())
    }

    /// The variable environment seen from `env`: the nearest function (or
    /// strict eval) record, or undefined for the global one.
    fn variable_environment(&self, env: Value) -> Value {
        let heap = &self.agent.heap;
        let mut env = env;
        while let Some(e) = env.as_object() {
            let rec = heap.rec(e);
            if rec.kind() == Kind::Env && rec.has(F_K1) {
                return env;
            }
            env = heap.slot(e, 0);
        }
        Value::UNDEFINED
    }

    /// 19.2.1.3 EvalDeclarationInstantiation, the checks: a `var` of the
    /// eval code must not hop over a lexical declaration of the same name.
    pub(crate) fn eval_declaration_checks(
        &mut self,
        decls: &TopDeclarations,
        keys: &[Key],
        env: Value,
    ) -> JsResult<()> {
        let key_of = |name: u32| keys.get(name as usize).copied().unwrap_or(Key(0));
        let var_env = self.variable_environment(env);
        let names: Vec<Key> = decls
            .vars
            .iter()
            .chain(decls.functions.iter().map(|(n, _)| n))
            .map(|&n| key_of(n))
            .collect();
        if var_env.is_undefined() {
            for &key in &names {
                if self.has_lexical_declaration(key) {
                    return Err(self.redeclaration(key));
                }
            }
        }
        // The top-level lexical declarations of a function live in its
        // variable environment here (the specification gives sloppy
        // functions a separate record for them, for exactly this check), so
        // that record is looked at as well.
        let mut current = env;
        while let Some(e) = current.as_object() {
            let heap = &self.agent.heap;
            let i = heap.idx(e);
            if heap.objects[i].kind() == Kind::Env {
                for &key in &names {
                    if let Some((_, attrs)) = heap.lookup(i, key)
                        && attrs & ENV_VARLIKE == 0
                    {
                        return Err(self.redeclaration(key));
                    }
                }
            }
            if current == var_env {
                break;
            }
            current = heap.slot(e, 0);
        }
        if let Some(e) = var_env.as_object() {
            let heap = &self.agent.heap;
            let i = heap.idx(e);
            if heap.objects[i].has(F_K2) {
                // Eval code in a parameter initialiser: its variable
                // environment is outside the parameters', so a `var` with
                // the name of a parameter hops over it.
                for &key in &names {
                    if let Some((_, attrs)) = heap.lookup(i, key)
                        && attrs & ENV_DELETABLE == 0
                    {
                        return Err(self.redeclaration(key));
                    }
                }
            }
        }
        if var_env.is_undefined() {
            for &(name, _) in &decls.functions {
                let key = key_of(name);
                if !self.can_declare_global_function(key)? {
                    return Err(self.cannot_declare(key));
                }
            }
            for &name in &decls.vars {
                let key = key_of(name);
                if !self.can_declare_global_var(key)? {
                    return Err(self.cannot_declare(key));
                }
            }
        }
        Ok(())
    }

    /// Declares `key` in the variable environment seen from `env`.
    /// `mode`: 0 a `var`, 1 a function with `value`, 2 the name of an
    /// Annex B.3.3 function, 3 the Annex B assignment of `value`.
    pub(crate) fn declare_var(
        &mut self,
        env: Value,
        key: Key,
        mode: usize,
        value: Value,
        is_eval: bool,
    ) -> JsResult<()> {
        let var_env = self.variable_environment(env);
        if mode == 2 {
            // B.3.3.2 / B.3.3.3: only if a `var` of this name would be
            // allowed here.
            if is_eval {
                let heap = &self.agent.heap;
                let mut current = env;
                while let Some(e) = current.as_object() {
                    if current == var_env {
                        break;
                    }
                    let i = heap.idx(e);
                    if heap.objects[i].kind() == Kind::Env
                        && let Some((_, attrs)) = heap.lookup(i, key)
                        && attrs & ENV_VARLIKE == 0
                    {
                        return Ok(());
                    }
                    current = heap.slot(e, 0);
                }
            }
            if var_env.is_undefined()
                && (self.has_lexical_declaration(key) || !self.can_declare_global_function(key)?)
            {
                return Ok(());
            }
            if let Some(e) = var_env.as_object() {
                let heap = &self.agent.heap;
                let i = heap.idx(e);
                if heap.objects[i].has(F_K2)
                    && let Some((_, attrs)) = heap.lookup(i, key)
                    && attrs & ENV_DELETABLE == 0
                {
                    return Ok(());
                }
            }
        }
        if mode == 3 {
            // Assign only if the binding step above made (or found) a
            // `var` of this name.
            return match var_env.as_object() {
                Some(e) => {
                    let heap = &mut self.agent.heap;
                    let i = heap.idx(e);
                    if let Some((slot, attrs)) = heap.lookup(i, key)
                        && attrs & ENV_VARLIKE != 0
                    {
                        heap.set_slot_at(i, slot as usize, value);
                    }
                    Ok(())
                }
                None => {
                    if self.has_lexical_declaration(key) {
                        return Ok(());
                    }
                    let global = self.global_object();
                    let pk = PropKey::Key(key);
                    if self.get_own_property(global, pk)?.is_some() {
                        self.set(global, pk, value, Value::object(global))?;
                    }
                    Ok(())
                }
            };
        }
        match var_env.as_object() {
            Some(e) => {
                let heap = &mut self.agent.heap;
                let i = heap.idx(e);
                match heap.lookup(i, key) {
                    Some((slot, _)) => {
                        if mode == 1 {
                            heap.set_slot_at(i, slot as usize, value);
                        }
                    }
                    None => {
                        let attrs =
                            ENV_MUTABLE | ENV_VARLIKE | if is_eval { ENV_DELETABLE } else { 0 };
                        let initial = if mode == 1 { value } else { Value::UNDEFINED };
                        heap.add_property(i, key, attrs, initial);
                    }
                }
                Ok(())
            }
            None => {
                if mode == 1 {
                    self.create_global_function_binding(key, value, is_eval)
                } else {
                    self.create_global_var_binding(key, is_eval)
                }
            }
        }
    }
}

/// Records where a global name was found (`vm::GlobalCache`).
#[inline]
fn remember(epoch: u32, cache: Option<&AtomicU64>, slot: u32, place: u64, writable: bool) {
    if let Some(cache) = cache
        && epoch != 0
        && u64::from(slot) <= GLOBAL_SLOT
    {
        let flags = place | if writable { GLOBAL_WRITABLE } else { 0 };
        cache.store(u64::from(epoch) << 32 | flags | u64::from(slot), Relaxed);
    }
}
