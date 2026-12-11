//! `Proxy` and `Proxy.revocable`.
//!
//! A proxy of an object is an object of the kind `Proxy`, and the engine asks
//! its handler before it reads, writes, tests or deletes a property and when
//! it lists the keys. A proxy of a function is a native function that carries
//! the target and the handler and answers calls with the `apply` trap.
//! Proxies of constructors are handled by the `construct` trap.

use super::*;
use crate::heap::ProxyData;

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    let ctor = vm.define_native(global, "Proxy", |vm, this, args| {
        if this.as_object().is_none() {
            return Err(RuntimeError::Type(
                "Proxy constructor cannot be invoked without new",
            ));
        }
        let proxy = make_proxy(vm, arg(args, 0), arg(args, 1))?;
        Ok(proxy)
    });
    vm.define_native(ctor, "revocable", |vm, _, args| {
        let proxy = make_proxy(vm, arg(args, 0), arg(args, 1))?;
        let revoke = vm.native_with_data(
            "revoke",
            |vm, _, _| {
                if let Some(p) = vm.native_data()[0].as_object() {
                    revoke(vm, p);
                }
                Ok(Value::UNDEFINED)
            },
            [proxy, Value::UNDEFINED, Value::UNDEFINED, Value::UNDEFINED],
        );
        let result = vm.heap.alloc_object(Some(vm.realm.object_prototype));
        vm.define_value(result, "proxy", proxy);
        vm.define_value(result, "revoke", revoke);
        Ok(Value::object(result))
    });
}

fn revoke(vm: &mut Vm, p: Handle) {
    match &mut vm.heap.object_mut(p).kind {
        ObjectKind::Proxy(data) => {
            data.target = None;
            data.handler = None;
        }
        ObjectKind::Native(n) => {
            n.data[0] = Value::UNDEFINED;
            n.data[1] = Value::UNDEFINED;
        }
        _ => {}
    }
}

fn make_proxy(vm: &mut Vm, target: Value, handler: Value) -> RResult<Value> {
    let (Some(t), Some(h)) = (target.as_object(), handler.as_object()) else {
        return Err(RuntimeError::Type(
            "Proxy needs a target and a handler that are objects",
        ));
    };
    if !matches!(vm.callable(target), Callable::No) {
        let function = vm.native_with_data(
            "proxy",
            proxy_call,
            [target, handler, Value::UNDEFINED, Value::UNDEFINED],
        );
        if let Some(f) = function.as_object() {
            vm.heap.object_mut(f).proto = vm.heap.object(t).proto;
            if let Ok(proto) = vm.object_get(t, Key::Name(vm.realm.prototype), target) {
                if !proto.is_undefined() {
                    vm.define_value(f, "prototype", proto);
                }
            }
        }
        return Ok(function);
    }
    let proto = vm.heap.object(t).proto;
    let object = vm.heap.alloc_object(proto);
    vm.heap.object_mut(object).kind = ObjectKind::Proxy(Box::new(ProxyData {
        target: Some(t),
        handler: Some(h),
    }));
    Ok(Value::object(object))
}

/// The target and handler of a proxy value, or an error when it was revoked.
fn parts(vm: &Vm, p: Handle) -> RResult<(Handle, Handle)> {
    match &vm.heap.object(p).kind {
        ObjectKind::Proxy(d) => match (d.target, d.handler) {
            (Some(t), Some(h)) => Ok((t, h)),
            _ => Err(RuntimeError::Type("the proxy was revoked")),
        },
        _ => Err(RuntimeError::Internal("not a proxy")),
    }
}

/// The trap called `name` of the handler, if it has one.
fn trap(vm: &mut Vm, handler: Handle, name: &str) -> RResult<Option<Value>> {
    let key = vm.heap.intern(name);
    let f = vm.object_get(handler, Key::Name(key), Value::object(handler))?;
    if f.is_undefined() || f.is_null() {
        return Ok(None);
    }
    if matches!(vm.callable(f), Callable::No) {
        return Err(RuntimeError::Type("a proxy trap is not a function"));
    }
    Ok(Some(f))
}

/// A property key as the value the traps receive.
fn key_value(vm: &mut Vm, key: Key) -> Value {
    match key {
        Key::Index(i) => vm.heap.alloc_string(&number::to_string(f64::from(i))),
        Key::Name(n) => Value::string(n),
        Key::Symbol(s) | Key::Private(s) => Value::symbol(s),
    }
}

fn proxy_call(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let [target, handler, _, _] = vm.native_data();
    let (Some(_), Some(h)) = (target.as_object(), handler.as_object()) else {
        return Err(RuntimeError::Type("the proxy was revoked"));
    };
    match trap(vm, h, "apply")? {
        Some(f) => {
            let list = vm
                .heap
                .alloc_array(Some(vm.realm.array_prototype), args.to_vec());
            vm.call_value(f, handler, &[target, this, Value::object(list)])
        }
        None => vm.call_value(target, this, args),
    }
}

/// True when the value is a proxy of a function made here.
pub(super) fn is_function_proxy(vm: &Vm, callee: Value) -> bool {
    match callee.as_object().map(|h| &vm.heap.object(h).kind) {
        Some(ObjectKind::Native(n)) => n.func as *const () == proxy_call as *const (),
        _ => false,
    }
}

/// `new proxy(...)` for a proxy of a function: the `construct` trap, or the target.
pub(super) fn proxy_construct(vm: &mut Vm, callee: Value, args: &[Value]) -> RResult<Value> {
    let data = match callee.as_object().map(|h| &vm.heap.object(h).kind) {
        Some(ObjectKind::Native(n)) => n.data,
        _ => return Err(RuntimeError::Internal("not a proxy")),
    };
    let (target, handler) = (data[0], data[1]);
    let Some(h) = handler.as_object() else {
        return Err(RuntimeError::Type("the proxy was revoked"));
    };
    match trap(vm, h, "construct")? {
        Some(f) => {
            let list = vm
                .heap
                .alloc_array(Some(vm.realm.array_prototype), args.to_vec());
            let result = vm.call_value(f, handler, &[target, Value::object(list), callee])?;
            if result.as_object().is_none() {
                return Err(RuntimeError::Type(
                    "the construct trap must return an object",
                ));
            }
            Ok(result)
        }
        None => super::reflect::construct_value(vm, target, args),
    }
}

impl Vm {
    pub(super) fn is_proxy(&self, h: Handle) -> bool {
        matches!(self.heap.object(h).kind, ObjectKind::Proxy(_))
    }

    pub(super) fn proxy_get(&mut self, p: Handle, key: Key, receiver: Value) -> RResult<Value> {
        let (target, handler) = parts(self, p)?;
        let object_receiver = if receiver.as_object() == Some(p) {
            Value::object(target)
        } else {
            receiver
        };
        match trap(self, handler, "get")? {
            Some(f) => {
                let k = key_value(self, key);
                self.call_value(
                    f,
                    Value::object(handler),
                    &[Value::object(target), k, receiver],
                )
            }
            None => self.object_get(target, key, object_receiver),
        }
    }

    pub(super) fn proxy_set(
        &mut self,
        p: Handle,
        key: Key,
        value: Value,
        receiver: Value,
    ) -> RResult<()> {
        let (target, handler) = parts(self, p)?;
        match trap(self, handler, "set")? {
            Some(f) => {
                let k = key_value(self, key);
                let accepted = self.call_value(
                    f,
                    Value::object(handler),
                    &[Value::object(target), k, value, receiver],
                )?;
                if !self.to_boolean(accepted) {
                    return Err(RuntimeError::Type("the proxy refused to set the property"));
                }
                Ok(())
            }
            None => self.object_set(target, key, value, Value::object(target)),
        }
    }

    pub(super) fn proxy_has(&mut self, p: Handle, key: Key) -> RResult<bool> {
        let (target, handler) = parts(self, p)?;
        match trap(self, handler, "has")? {
            Some(f) => {
                let k = key_value(self, key);
                let v = self.call_value(f, Value::object(handler), &[Value::object(target), k])?;
                Ok(self.to_boolean(v))
            }
            None => self.has_property(target, key),
        }
    }

    /// `Object.getPrototypeOf` on a proxy, through its `getPrototypeOf` trap.
    pub(super) fn proxy_get_prototype_of(&mut self, p: Handle) -> RResult<Value> {
        let (target, handler) = parts(self, p)?;
        match trap(self, handler, "getPrototypeOf")? {
            Some(f) => {
                let v = self.call_value(f, Value::object(handler), &[Value::object(target)])?;
                if v.is_null() || v.as_object().is_some() {
                    Ok(v)
                } else {
                    Err(RuntimeError::Type(
                        "getPrototypeOf trap must return an object or null",
                    ))
                }
            }
            None => {
                super::objects::get_prototype_of(self, Value::UNDEFINED, &[Value::object(target)])
            }
        }
    }

    /// `Object.defineProperty` on a proxy. Returns what the trap reports.
    pub(super) fn proxy_define_property(
        &mut self,
        p: Handle,
        key: Key,
        descriptor: Value,
    ) -> RResult<bool> {
        let (target, handler) = parts(self, p)?;
        match trap(self, handler, "defineProperty")? {
            Some(f) => {
                let k = key_value(self, key);
                let v = self.call_value(
                    f,
                    Value::object(handler),
                    &[Value::object(target), k, descriptor],
                )?;
                Ok(self.to_boolean(v))
            }
            None => {
                if self.is_proxy(target) {
                    return self.proxy_define_property(target, key, descriptor);
                }
                super::objects::define_from_descriptor(self, target, key, descriptor)?;
                Ok(true)
            }
        }
    }

    /// `Object.getOwnPropertyDescriptor` on a proxy.
    pub(super) fn proxy_get_own_property_descriptor(
        &mut self,
        p: Handle,
        key: Key,
    ) -> RResult<Value> {
        let (target, handler) = parts(self, p)?;
        match trap(self, handler, "getOwnPropertyDescriptor")? {
            Some(f) => {
                let k = key_value(self, key);
                let v = self.call_value(f, Value::object(handler), &[Value::object(target), k])?;
                if v.is_undefined() || v.as_object().is_some() {
                    Ok(v)
                } else {
                    Err(RuntimeError::Type(
                        "getOwnPropertyDescriptor trap must return an object or undefined",
                    ))
                }
            }
            None => {
                let k = key_value(self, key);
                super::objects::get_own_property_descriptor(
                    self,
                    Value::UNDEFINED,
                    &[Value::object(target), k],
                )
            }
        }
    }

    pub(super) fn proxy_delete(&mut self, p: Handle, key: Key) -> RResult<bool> {
        let (target, handler) = parts(self, p)?;
        match trap(self, handler, "deleteProperty")? {
            Some(f) => {
                let k = key_value(self, key);
                let ok = self.call_value(f, Value::object(handler), &[Value::object(target), k])?;
                Ok(self.to_boolean(ok))
            }
            None => self.delete_value(Value::object(target), key),
        }
    }

    /// The keys a proxy lists, from its `ownKeys` trap or from the target.
    pub(super) fn proxy_own_keys(&mut self, p: Handle) -> RResult<Vec<Value>> {
        let (target, handler) = parts(self, p)?;
        match trap(self, handler, "ownKeys")? {
            Some(f) => {
                let list = self.call_value(f, Value::object(handler), &[Value::object(target)])?;
                self.iterate(list)
            }
            None => {
                let target_value = Value::object(target);
                let names = super::objects::get_own_property_names(
                    self,
                    Value::UNDEFINED,
                    &[target_value],
                )?;
                self.iterate(names)
            }
        }
    }

    /// Own enumerable properties of a proxy, with the values the `get` trap gives.
    pub(super) fn proxy_enumerable(&mut self, p: Handle) -> Vec<(PropertyKey, Property)> {
        let Ok(keys) = self.proxy_own_keys(p) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for k in keys {
            let Some(name) = k.as_string() else { continue };
            let Ok(key) = self.key_of(k) else { continue };
            let Ok((target, handler)) = parts(self, p) else {
                break;
            };
            // Keys the target lacks only count when the handler can describe them.
            let enumerable = match self.pkey_if_own(target, key) {
                Some(flags) => flags & ENUMERABLE != 0,
                None => trap(self, handler, "ownKeys").ok().flatten().is_some(),
            };
            if !enumerable {
                continue;
            }
            let Ok(value) = self.proxy_get(p, key, Value::object(p)) else {
                continue;
            };
            out.push((
                PropertyKey::String(name),
                Property::Data {
                    value,
                    flags: DEFAULT_FLAGS,
                },
            ));
        }
        out
    }

    /// The flags of an own property of an ordinary object or of a proxy chain.
    fn pkey_if_own(&mut self, h: Handle, key: Key) -> Option<u8> {
        if self.is_proxy(h) {
            return Some(ENUMERABLE);
        }
        if let (ObjectKind::Array(items), Key::Index(i)) = (&self.heap.object(h).kind, key) {
            return ((i as usize) < items.len()).then_some(ENUMERABLE);
        }
        let k = self.pkey(key);
        match self.heap.object(h).get_own(k) {
            Some(Property::Data { flags, .. }) | Some(Property::Accessor { flags, .. }) => {
                Some(*flags)
            }
            None => None,
        }
    }
}
