//! Proxy exotic object internal methods (ECMA-262 10.5).
//!
//! A `Kind::Proxy` object holds `[[ProxyTarget]]` in slot 0 and
//! `[[ProxyHandler]]` in slot 1 (both `Value::NULL` once revoked).
//! `F_K1` marks `[[Call]]` and `F_K2` marks `[[Construct]]`; both flags are
//! captured at creation and remain set after revocation, as required by
//! `typeof`, `IsCallable`, `IsConstructor`, and `ProxyCreate`.

use super::object::{Descriptor, Prop};
use super::{Cx, JsResult};
use crate::builtins::object::{from_descriptor, to_property_descriptor};
use crate::heap::shape::{ATTR_CONFIGURABLE, ATTR_ENUMERABLE, ATTR_WRITABLE};
use crate::heap::{Key, PropKey};
use crate::value::{ObjRef, Value};
use std::collections::HashSet;

impl Cx<'_> {
    #[inline]
    fn proxy_parts(&mut self, proxy: ObjRef, op: &str) -> JsResult<(ObjRef, Value, Value)> {
        self.check_stack()?;
        self.tick()?;
        let handler = self.agent.heap.slot(proxy, 1);
        if handler.is_null() {
            return Err(self.type_error(&format!(
                "Cannot perform '{op}' on a proxy that has been revoked"
            )));
        }
        let target = self.agent.heap.slot(proxy, 0);
        let Some(target_obj) = target.as_object() else {
            return Err(self.type_error(&format!(
                "Cannot perform '{op}' on a proxy that has been revoked"
            )));
        };
        if !handler.is_object() {
            return Err(self.type_error(&format!(
                "Cannot perform '{op}' on a proxy that has been revoked"
            )));
        }
        Ok((target_obj, target, handler))
    }

    fn root_prop(&mut self, prop: Option<Prop>) {
        match prop {
            Some(Prop::Data { value, .. }) => {
                self.root(value);
            }
            Some(Prop::Accessor { get, set, .. }) => {
                self.root(get);
                self.root(set);
            }
            None => {}
        }
    }

    fn root_desc(&mut self, desc: &Descriptor) {
        if let Some(v) = desc.value {
            self.root(v);
        }
        if let Some(g) = desc.get {
            self.root(g);
        }
        if let Some(s) = desc.set {
            self.root(s);
        }
    }

    // ----- 10.5.1 [[GetPrototypeOf]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_get_prototype_of(&mut self, proxy: ObjRef) -> JsResult<Value> {
        let mark = self.roots_mark();
        let res = self.proxy_get_prototype_of_inner(proxy);
        self.reset_roots(mark);
        res
    }

    fn proxy_get_prototype_of_inner(&mut self, proxy: ObjRef) -> JsResult<Value> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "getPrototypeOf")?;
        self.root(target);
        self.root(handler);
        let trap_key = PropKey::Key(self.agent.names.get_prototype_of);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.get_prototype_of(target_obj);
        }
        let handler_proto = self.call(trap, handler, &[target])?;
        if !handler_proto.is_object() && !handler_proto.is_null() {
            return Err(self.type_error(
                "'getPrototypeOf' on proxy: trap returned neither object nor null",
            ));
        }
        self.root(handler_proto);
        if self.is_extensible(target_obj)? {
            return Ok(handler_proto);
        }
        let target_proto = self.get_prototype_of(target_obj)?;
        if !self.same_value(handler_proto, target_proto) {
            return Err(self.type_error(
                "'getPrototypeOf' on proxy: proxy target is non-extensible but the trap did not return its actual prototype",
            ));
        }
        Ok(handler_proto)
    }

    // ----- 10.5.2 [[SetPrototypeOf]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_set_prototype_of(&mut self, proxy: ObjRef, proto: Value) -> JsResult<bool> {
        let mark = self.roots_mark();
        let res = self.proxy_set_prototype_of_inner(proxy, proto);
        self.reset_roots(mark);
        res
    }

    fn proxy_set_prototype_of_inner(&mut self, proxy: ObjRef, proto: Value) -> JsResult<bool> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "setPrototypeOf")?;
        self.root(target);
        self.root(handler);
        self.root(proto);
        let trap_key = PropKey::Key(self.agent.names.set_prototype_of);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.set_prototype_of(target_obj, proto);
        }
        let trap_result = self.call(trap, handler, &[target, proto])?;
        if !self.to_boolean(trap_result) {
            return Ok(false);
        }
        if self.is_extensible(target_obj)? {
            return Ok(true);
        }
        let target_proto = self.get_prototype_of(target_obj)?;
        if !self.same_value(proto, target_proto) {
            return Err(self.type_error(
                "'setPrototypeOf' on proxy: trap returned truish for setting a new prototype on the non-extensible proxy target",
            ));
        }
        Ok(true)
    }

    // ----- 10.5.3 [[IsExtensible]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_is_extensible(&mut self, proxy: ObjRef) -> JsResult<bool> {
        let mark = self.roots_mark();
        let res = self.proxy_is_extensible_inner(proxy);
        self.reset_roots(mark);
        res
    }

    fn proxy_is_extensible_inner(&mut self, proxy: ObjRef) -> JsResult<bool> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "isExtensible")?;
        self.root(target);
        self.root(handler);
        let trap_key = PropKey::Key(self.agent.names.is_extensible);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.is_extensible(target_obj);
        }
        let trap_result = self.call(trap, handler, &[target])?;
        let bool_result = self.to_boolean(trap_result);
        let target_result = self.is_extensible(target_obj)?;
        if bool_result != target_result {
            return Err(self.type_error(
                "'isExtensible' on proxy: trap result does not reflect extensibility of proxy target",
            ));
        }
        Ok(bool_result)
    }

    // ----- 10.5.4 [[PreventExtensions]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_prevent_extensions(&mut self, proxy: ObjRef) -> JsResult<bool> {
        let mark = self.roots_mark();
        let res = self.proxy_prevent_extensions_inner(proxy);
        self.reset_roots(mark);
        res
    }

    fn proxy_prevent_extensions_inner(&mut self, proxy: ObjRef) -> JsResult<bool> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "preventExtensions")?;
        self.root(target);
        self.root(handler);
        let trap_key = PropKey::Key(self.agent.names.prevent_extensions);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.prevent_extensions(target_obj);
        }
        let trap_result = self.call(trap, handler, &[target])?;
        let bool_result = self.to_boolean(trap_result);
        if bool_result && self.is_extensible(target_obj)? {
            return Err(self.type_error(
                "'preventExtensions' on proxy: trap returned truish but the proxy target is extensible",
            ));
        }
        Ok(bool_result)
    }

    // ----- 10.5.5 [[GetOwnProperty]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_get_own_property(
        &mut self,
        proxy: ObjRef,
        key: PropKey,
    ) -> JsResult<Option<Prop>> {
        let mark = self.roots_mark();
        let res = self.proxy_get_own_property_inner(proxy, key);
        self.reset_roots(mark);
        res
    }

    fn proxy_get_own_property_inner(
        &mut self,
        proxy: ObjRef,
        key: PropKey,
    ) -> JsResult<Option<Prop>> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "getOwnPropertyDescriptor")?;
        let prop_val = self.key_string(key);
        self.root(target);
        self.root(handler);
        self.root(prop_val);
        let trap_key = PropKey::Key(self.agent.names.get_own_property_descriptor);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.get_own_property(target_obj, key);
        }
        let trap_result_obj = self.call(trap, handler, &[target, prop_val])?;
        if !trap_result_obj.is_object() && !trap_result_obj.is_undefined() {
            return Err(self.type_error(
                "'getOwnPropertyDescriptor' on proxy: trap returned neither object nor undefined",
            ));
        }
        self.root(trap_result_obj);
        let target_desc = self.get_own_property(target_obj, key)?;
        self.root_prop(target_desc);
        if trap_result_obj.is_undefined() {
            let Some(td) = target_desc else {
                return Ok(None);
            };
            if !td.configurable() {
                return Err(self.type_error(
                    "'getOwnPropertyDescriptor' on proxy: trap returned undefined for property which is non-configurable in the proxy target",
                ));
            }
            if !self.is_extensible(target_obj)? {
                return Err(self.type_error(
                    "'getOwnPropertyDescriptor' on proxy: trap returned undefined for property which exists in the non-extensible proxy target",
                ));
            }
            return Ok(None);
        }
        let extensible_target = self.is_extensible(target_obj)?;
        let result_desc = to_property_descriptor(self, trap_result_obj)?;
        // 6.2.6.6 CompletePropertyDescriptor
        let (result_prop, complete_desc) = if result_desc.is_accessor() {
            let get = result_desc.get.unwrap_or(Value::UNDEFINED);
            let set = result_desc.set.unwrap_or(Value::UNDEFINED);
            let enumerable = result_desc.enumerable.unwrap_or(false);
            let configurable = result_desc.configurable.unwrap_or(false);
            let attrs = (if enumerable { ATTR_ENUMERABLE } else { 0 })
                | (if configurable { ATTR_CONFIGURABLE } else { 0 });
            (
                Prop::Accessor { get, set, attrs },
                Descriptor {
                    value: None,
                    writable: None,
                    get: Some(get),
                    set: Some(set),
                    enumerable: Some(enumerable),
                    configurable: Some(configurable),
                },
            )
        } else {
            let value = result_desc.value.unwrap_or(Value::UNDEFINED);
            let writable = result_desc.writable.unwrap_or(false);
            let enumerable = result_desc.enumerable.unwrap_or(false);
            let configurable = result_desc.configurable.unwrap_or(false);
            let attrs = (if writable { ATTR_WRITABLE } else { 0 })
                | (if enumerable { ATTR_ENUMERABLE } else { 0 })
                | (if configurable { ATTR_CONFIGURABLE } else { 0 });
            (
                Prop::Data { value, attrs },
                Descriptor {
                    value: Some(value),
                    writable: Some(writable),
                    get: None,
                    set: None,
                    enumerable: Some(enumerable),
                    configurable: Some(configurable),
                },
            )
        };
        if self
            .validate(target_desc, &complete_desc, extensible_target)
            .is_none()
        {
            return Err(self.type_error(
                "'getOwnPropertyDescriptor' on proxy: trap returned descriptor for property that is incompatible with the existing property in the proxy target",
            ));
        }
        if !result_prop.configurable() {
            if target_desc.is_none_or(|td| td.configurable()) {
                return Err(self.type_error(
                    "'getOwnPropertyDescriptor' on proxy: trap reported non-configurability for property which is either non-existent or configurable in the proxy target",
                ));
            }
            if matches!(result_prop, Prop::Data { attrs, .. } if attrs & ATTR_WRITABLE == 0)
                && matches!(target_desc, Some(Prop::Data { attrs, .. }) if attrs & ATTR_WRITABLE != 0)
            {
                return Err(self.type_error(
                    "'getOwnPropertyDescriptor' on proxy: trap reported non-configurable and non-writable for property which is non-configurable and writable in the proxy target",
                ));
            }
        }
        Ok(Some(result_prop))
    }

    // ----- 10.5.6 [[DefineOwnProperty]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_define_own_property(
        &mut self,
        proxy: ObjRef,
        key: PropKey,
        desc: &Descriptor,
    ) -> JsResult<bool> {
        let mark = self.roots_mark();
        let res = self.proxy_define_own_property_inner(proxy, key, desc);
        self.reset_roots(mark);
        res
    }

    fn proxy_define_own_property_inner(
        &mut self,
        proxy: ObjRef,
        key: PropKey,
        desc: &Descriptor,
    ) -> JsResult<bool> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "defineProperty")?;
        let prop_val = self.key_string(key);
        self.root(target);
        self.root(handler);
        self.root(prop_val);
        self.root_desc(desc);
        let trap_key = PropKey::Key(self.agent.names.define_property);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.define_own_property(target_obj, key, desc);
        }
        let desc_obj = from_descriptor(self, desc);
        let trap_result = self.call(trap, handler, &[target, prop_val, desc_obj])?;
        if !self.to_boolean(trap_result) {
            return Ok(false);
        }
        let target_desc = self.get_own_property(target_obj, key)?;
        self.root_prop(target_desc);
        let extensible_target = self.is_extensible(target_obj)?;
        let setting_config_false = desc.configurable == Some(false);
        match target_desc {
            None => {
                if !extensible_target {
                    return Err(self.type_error(
                        "'defineProperty' on proxy: trap returned truish for defining non-existent property on non-extensible proxy target",
                    ));
                }
                if setting_config_false {
                    return Err(self.type_error(
                        "'defineProperty' on proxy: trap returned truish for defining non-configurable property which is non-existent in the proxy target",
                    ));
                }
            }
            Some(td) => {
                if self.validate(Some(td), desc, extensible_target).is_none() {
                    return Err(self.type_error(
                        "'defineProperty' on proxy: trap returned truish for adding property that is incompatible with the existing property in the proxy target",
                    ));
                }
                if setting_config_false && td.configurable() {
                    return Err(self.type_error(
                        "'defineProperty' on proxy: trap returned truish for defining non-configurable property which is configurable in the proxy target",
                    ));
                }
                if matches!(td, Prop::Data { attrs, .. } if attrs & (ATTR_CONFIGURABLE | ATTR_WRITABLE) == ATTR_WRITABLE)
                    && desc.writable == Some(false)
                {
                    return Err(self.type_error(
                        "'defineProperty' on proxy: trap returned truish for defining non-writable property which is non-configurable and writable in the proxy target",
                    ));
                }
            }
        }
        Ok(true)
    }

    // ----- 10.5.7 [[HasProperty]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_has(&mut self, proxy: ObjRef, key: PropKey) -> JsResult<bool> {
        let mark = self.roots_mark();
        let res = self.proxy_has_inner(proxy, key);
        self.reset_roots(mark);
        res
    }

    fn proxy_has_inner(&mut self, proxy: ObjRef, key: PropKey) -> JsResult<bool> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "has")?;
        let prop_val = self.key_string(key);
        self.root(target);
        self.root(handler);
        self.root(prop_val);
        let trap_key = PropKey::Key(self.agent.names.has);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.has_property(target_obj, key);
        }
        let trap_result = self.call(trap, handler, &[target, prop_val])?;
        let bool_result = self.to_boolean(trap_result);
        if !bool_result
            && let Some(td) = self.get_own_property(target_obj, key)?
        {
            if !td.configurable() {
                return Err(self.type_error(
                    "'has' on proxy: trap returned falsish for property which exists in the proxy target as non-configurable",
                ));
            }
            if !self.is_extensible(target_obj)? {
                return Err(self.type_error(
                    "'has' on proxy: trap returned falsish for property which exists in the non-extensible proxy target",
                ));
            }
        }
        Ok(bool_result)
    }

    // ----- 10.5.8 [[Get]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_get(
        &mut self,
        proxy: ObjRef,
        key: PropKey,
        receiver: Value,
    ) -> JsResult<Value> {
        let mark = self.roots_mark();
        let res = self.proxy_get_inner(proxy, key, receiver);
        self.reset_roots(mark);
        res
    }

    fn proxy_get_inner(
        &mut self,
        proxy: ObjRef,
        key: PropKey,
        receiver: Value,
    ) -> JsResult<Value> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "get")?;
        let prop_val = self.key_string(key);
        self.root(target);
        self.root(handler);
        self.root(prop_val);
        self.root(receiver);
        let trap_key = PropKey::Key(self.agent.names.get);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.get(target_obj, key, receiver);
        }
        let trap_result = self.call(trap, handler, &[target, prop_val, receiver])?;
        self.root(trap_result);
        if let Some(td) = self.get_own_property(target_obj, key)?
            && !td.configurable()
        {
            match td {
                Prop::Data { value, attrs } if attrs & ATTR_WRITABLE == 0 => {
                    if !self.same_value(trap_result, value) {
                        return Err(self.type_error(
                            "'get' on proxy: property is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value",
                        ));
                    }
                }
                Prop::Accessor { get, .. } if get.is_undefined() => {
                    if !trap_result.is_undefined() {
                        return Err(self.type_error(
                            "'get' on proxy: property is a non-configurable accessor property without a getter on the proxy target but the proxy did not return undefined",
                        ));
                    }
                }
                _ => {}
            }
        }
        Ok(trap_result)
    }

    // ----- 10.5.9 [[Set]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_set(
        &mut self,
        proxy: ObjRef,
        key: PropKey,
        value: Value,
        receiver: Value,
    ) -> JsResult<bool> {
        let mark = self.roots_mark();
        let res = self.proxy_set_inner(proxy, key, value, receiver);
        self.reset_roots(mark);
        res
    }

    fn proxy_set_inner(
        &mut self,
        proxy: ObjRef,
        key: PropKey,
        value: Value,
        receiver: Value,
    ) -> JsResult<bool> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "set")?;
        let prop_val = self.key_string(key);
        self.root(target);
        self.root(handler);
        self.root(prop_val);
        self.root(value);
        self.root(receiver);
        let trap_key = PropKey::Key(self.agent.names.set);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.set(target_obj, key, value, receiver);
        }
        let trap_result = self.call(trap, handler, &[target, prop_val, value, receiver])?;
        if !self.to_boolean(trap_result) {
            return Ok(false);
        }
        if let Some(td) = self.get_own_property(target_obj, key)?
            && !td.configurable()
        {
            match td {
                Prop::Data {
                    value: target_val,
                    attrs,
                } if attrs & ATTR_WRITABLE == 0 => {
                    if !self.same_value(value, target_val) {
                        return Err(self.type_error(
                            "'set' on proxy: trap returned truish for property which exists in the proxy target as a non-configurable and non-writable data property with a different value",
                        ));
                    }
                }
                Prop::Accessor { set, .. } if set.is_undefined() => {
                    return Err(self.type_error(
                        "'set' on proxy: trap returned truish for property which exists in the proxy target as a non-configurable accessor property without a setter",
                    ));
                }
                _ => {}
            }
        }
        Ok(true)
    }

    // ----- 10.5.10 [[Delete]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_delete(&mut self, proxy: ObjRef, key: PropKey) -> JsResult<bool> {
        let mark = self.roots_mark();
        let res = self.proxy_delete_inner(proxy, key);
        self.reset_roots(mark);
        res
    }

    fn proxy_delete_inner(&mut self, proxy: ObjRef, key: PropKey) -> JsResult<bool> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "deleteProperty")?;
        let prop_val = self.key_string(key);
        self.root(target);
        self.root(handler);
        self.root(prop_val);
        let trap_key = PropKey::Key(self.agent.names.delete_property);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.delete(target_obj, key);
        }
        let trap_result = self.call(trap, handler, &[target, prop_val])?;
        if !self.to_boolean(trap_result) {
            return Ok(false);
        }
        let Some(td) = self.get_own_property(target_obj, key)? else {
            return Ok(true);
        };
        if !td.configurable() {
            return Err(self.type_error(
                "'deleteProperty' on proxy: trap returned truish for property which is non-configurable in the proxy target",
            ));
        }
        if !self.is_extensible(target_obj)? {
            return Err(self.type_error(
                "'deleteProperty' on proxy: trap returned truish for property which exists in the non-extensible proxy target",
            ));
        }
        Ok(true)
    }

    // ----- 10.5.11 [[OwnPropertyKeys]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_own_keys(&mut self, proxy: ObjRef) -> JsResult<Vec<PropKey>> {
        let mark = self.roots_mark();
        let res = self.proxy_own_keys_inner(proxy);
        self.reset_roots(mark);
        let keys = res?;
        // Uphold Cx::own_keys contract: returned keys are rooted.
        for &key in &keys {
            if let PropKey::Key(k) = key {
                let value = self.agent.heap.key_value(k);
                self.agent.roots.push(value);
            }
        }
        Ok(keys)
    }

    fn proxy_own_keys_inner(&mut self, proxy: ObjRef) -> JsResult<Vec<PropKey>> {
        let (target_obj, target, handler) = self.proxy_parts(proxy, "ownKeys")?;
        self.root(target);
        self.root(handler);
        let trap_key = PropKey::Key(self.agent.names.own_keys);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.own_keys(target_obj);
        }
        let trap_result_array = self.call(trap, handler, &[target])?;
        let Some(arr_obj) = trap_result_array.as_object() else {
            return Err(self.type_error("'ownKeys' on proxy: trap returned non-object"));
        };
        self.root(trap_result_array);
        // 7.3.18 CreateListFromArrayLike(trapResultArray, « String, Symbol »)
        let len = self.length_of(arr_obj)?;
        let mut trap_result = Vec::with_capacity((len as usize).min(64));
        for index in 0..len {
            self.tick()?;
            let idx_key = self.index_key(index);
            let next = self.get(arr_obj, idx_key, trap_result_array)?;
            let pk = if let Some(s) = next.as_string() {
                self.root(next);
                self.agent.heap.string_key(s)
            } else if let Some(sym) = next.as_symbol() {
                self.root(next);
                PropKey::Key(Key::symbol(sym.index()))
            } else {
                return Err(self.type_error(
                    "'ownKeys' on proxy: trap result must contain only strings and symbols",
                ));
            };
            if trap_result.len() * std::mem::size_of::<PropKey>() > self.agent.limits.heap_bytes
                || trap_result.try_reserve(1).is_err()
            {
                return Err(self.terminate(crate::Termination::OutOfMemory));
            }
            trap_result.push(pk);
        }
        // Step 8: reject duplicate keys.
        let mut unchecked = HashSet::new();
        if unchecked.try_reserve(trap_result.len()).is_err() {
            return Err(self.terminate(crate::Termination::OutOfMemory));
        }
        for &k in &trap_result {
            if !unchecked.insert(k) {
                return Err(self.type_error(
                    "'ownKeys' on proxy: trap returned duplicate entries",
                ));
            }
        }
        let extensible_target = self.is_extensible(target_obj)?;
        let target_keys = self.own_keys(target_obj)?;
        let mut target_configurable = Vec::new();
        let mut target_nonconfigurable = Vec::new();
        for key in target_keys {
            self.tick()?;
            let desc = self.get_own_property(target_obj, key)?;
            if desc.is_some_and(|p| !p.configurable()) {
                target_nonconfigurable.push(key);
            } else {
                target_configurable.push(key);
            }
        }
        if extensible_target && target_nonconfigurable.is_empty() {
            return Ok(trap_result);
        }
        for key in target_nonconfigurable {
            if !unchecked.remove(&key) {
                return Err(self.type_error(
                    "'ownKeys' on proxy: trap result did not include non-configurable property",
                ));
            }
        }
        if extensible_target {
            return Ok(trap_result);
        }
        for key in target_configurable {
            if !unchecked.remove(&key) {
                return Err(self.type_error(
                    "'ownKeys' on proxy: trap result did not include property of non-extensible target",
                ));
            }
        }
        if !unchecked.is_empty() {
            return Err(self.type_error(
                "'ownKeys' on proxy: trap returned extra keys but proxy target is non-extensible",
            ));
        }
        Ok(trap_result)
    }

    // ----- 10.5.12 [[Call]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_call(
        &mut self,
        proxy: ObjRef,
        this_arg: Value,
        args: &[Value],
    ) -> JsResult<Value> {
        let mark = self.roots_mark();
        let res = self.proxy_call_inner(proxy, this_arg, args);
        self.reset_roots(mark);
        res
    }

    fn proxy_call_inner(
        &mut self,
        proxy: ObjRef,
        this_arg: Value,
        args: &[Value],
    ) -> JsResult<Value> {
        let (_, target, handler) = self.proxy_parts(proxy, "apply")?;
        self.root(target);
        self.root(handler);
        self.root(this_arg);
        let trap_key = PropKey::Key(self.agent.names.apply);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.call(target, this_arg, args);
        }
        let arg_array = Value::object(self.array_from(args));
        self.call(trap, handler, &[target, this_arg, arg_array])
    }

    // ----- 10.5.13 [[Construct]] -----

    #[cold]
    #[inline(never)]
    pub(crate) fn proxy_construct(
        &mut self,
        proxy: ObjRef,
        args: &[Value],
        new_target: Value,
    ) -> JsResult<Value> {
        let mark = self.roots_mark();
        let res = self.proxy_construct_inner(proxy, args, new_target);
        self.reset_roots(mark);
        res
    }

    fn proxy_construct_inner(
        &mut self,
        proxy: ObjRef,
        args: &[Value],
        new_target: Value,
    ) -> JsResult<Value> {
        let (_, target, handler) = self.proxy_parts(proxy, "construct")?;
        self.root(target);
        self.root(handler);
        self.root(new_target);
        let trap_key = PropKey::Key(self.agent.names.construct);
        let trap = self.get_method(handler, trap_key)?;
        if trap.is_undefined() {
            return self.construct(target, args, new_target);
        }
        let arg_array = Value::object(self.array_from(args));
        let new_obj = self.call(trap, handler, &[target, arg_array, new_target])?;
        if !new_obj.is_object() {
            return Err(self.type_error("'construct' on proxy: trap returned non-object"));
        }
        Ok(new_obj)
    }
}
