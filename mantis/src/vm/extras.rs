//! `WeakRef`, `FinalizationRegistry` and `structuredClone`.
//!
//! A WeakRef here keeps its target alive and a FinalizationRegistry never
//! calls back, which the language allows, since neither promises when memory
//! is given back.

use super::reflect::construct_value;
use super::*;

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    let op = vm.realm.object_prototype;

    let weak_proto = vm.heap.alloc_object(Some(op));
    let weak = vm.define_native(global, "WeakRef", |vm, this, args| {
        let fresh = this
            .as_object()
            .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Ordinary))
            .ok_or(RuntimeError::Type(
                "WeakRef constructor cannot be invoked without new",
            ))?;
        let target = arg(args, 0);
        if target.as_object().is_none() {
            return Err(RuntimeError::Type("WeakRef target must be an object"));
        }
        vm.heap.object_mut(fresh).kind = ObjectKind::Wrapper(target);
        Ok(this)
    });
    vm.define_value(weak, "prototype", Value::object(weak_proto));
    vm.define_value(weak_proto, "constructor", Value::object(weak));
    vm.define_native(weak_proto, "deref", |vm, this, _| {
        match this.as_object().map(|h| &vm.heap.object(h).kind) {
            Some(ObjectKind::Wrapper(target)) if target.as_object().is_some() => Ok(*target),
            _ => Err(RuntimeError::Type("receiver is not a WeakRef")),
        }
    });

    let registry_proto = vm.heap.alloc_object(Some(op));
    let registry = vm.define_native(global, "FinalizationRegistry", |vm, this, args| {
        if this.as_object().is_none() {
            return Err(RuntimeError::Type(
                "FinalizationRegistry constructor cannot be invoked without new",
            ));
        }
        if matches!(vm.callable(arg(args, 0)), Callable::No) {
            return Err(RuntimeError::Type("cleanup callback must be a function"));
        }
        Ok(this)
    });
    vm.define_value(registry, "prototype", Value::object(registry_proto));
    vm.define_value(registry_proto, "constructor", Value::object(registry));
    vm.define_native(registry_proto, "register", |_, _, _| Ok(Value::UNDEFINED));
    vm.define_native(registry_proto, "unregister", |_, _, _| Ok(Value::FALSE));

    vm.define_native(global, "structuredClone", |vm, _, args| {
        let mut seen: Vec<(Handle, Value)> = Vec::new();
        let base = vm.pinned.len();
        let result = clone(vm, arg(args, 0), &mut seen, 0);
        vm.pinned.truncate(base);
        result
    });
}

fn clone_error(message: &'static str) -> RuntimeError {
    RuntimeError::Type(message)
}

/// Copies a value and everything reachable from it. Copies are kept in
/// `vm.pinned` while the work goes on.
fn clone(vm: &mut Vm, v: Value, seen: &mut Vec<(Handle, Value)>, depth: usize) -> RResult<Value> {
    if depth > 256 {
        return Err(RuntimeError::Range("value is nested too deeply to clone"));
    }
    let Some(h) = v.as_object() else {
        if v.kind() == Some(Kind::Symbol) {
            return Err(clone_error("a symbol cannot be cloned"));
        }
        return Ok(v);
    };
    if let Some((_, copy)) = seen.iter().find(|(o, _)| *o == h) {
        return Ok(*copy);
    }
    let remember = |vm: &mut Vm, seen: &mut Vec<(Handle, Value)>, copy: Value| {
        vm.pinned.push(copy);
        seen.push((h, copy));
    };
    match &vm.heap.object(h).kind {
        ObjectKind::Function(_) | ObjectKind::Native(_) => {
            Err(clone_error("a function cannot be cloned"))
        }
        ObjectKind::Date(t) => {
            let t = *t;
            let copy = Value::object(vm.heap.alloc_object(vm.heap.object(h).proto));
            vm.heap.object_mut(copy.as_object().unwrap()).kind = ObjectKind::Date(t);
            remember(vm, seen, copy);
            Ok(copy)
        }
        ObjectKind::Buffer(bytes) => {
            let bytes = bytes.clone();
            let proto = vm.heap.object(h).proto;
            let copy = vm.heap.alloc_object(proto);
            vm.heap.object_mut(copy).kind = ObjectKind::Buffer(bytes);
            remember(vm, seen, Value::object(copy));
            Ok(Value::object(copy))
        }
        ObjectKind::Typed(t) => {
            let t = **t;
            let buffer = clone(vm, Value::object(t.buffer), seen, depth + 1)?;
            let proto = vm.heap.object(h).proto;
            let copy = vm.heap.alloc_object(proto);
            vm.heap.object_mut(copy).kind = ObjectKind::Typed(Box::new(crate::heap::TypedData {
                buffer: buffer.as_object().unwrap_or(t.buffer),
                ..t
            }));
            remember(vm, seen, Value::object(copy));
            Ok(Value::object(copy))
        }
        ObjectKind::Array(items) => {
            let items = items.clone();
            let copy = vm
                .heap
                .alloc_array(Some(vm.realm.array_prototype), Vec::new());
            remember(vm, seen, Value::object(copy));
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(clone(vm, item, seen, depth + 1)?);
                vm.pinned.push(*out.last().expect("item"));
            }
            *vm.array_items_mut(copy)? = out;
            Ok(Value::object(copy))
        }
        ObjectKind::Collection(c) if !c.weak => {
            let is_set = c.is_set;
            let global = Value::object(vm.realm.global);
            let ctor = vm
                .get_property(global, if is_set { "Set" } else { "Map" })
                .map_err(|_| RuntimeError::Internal("collection"))?;
            let copy = construct_value(vm, ctor, &[])?;
            remember(vm, seen, copy);
            let adder = vm
                .get_property(copy, if is_set { "add" } else { "set" })
                .map_err(|_| RuntimeError::Internal("collection"))?;
            for entry in vm.iterate(v)? {
                if is_set {
                    let item = clone(vm, entry, seen, depth + 1)?;
                    vm.call_value(adder, copy, &[item])?;
                } else {
                    let key = vm.get_value(entry, Key::Index(0))?;
                    let value = vm.get_value(entry, Key::Index(1))?;
                    let key = clone(vm, key, seen, depth + 1)?;
                    let value = clone(vm, value, seen, depth + 1)?;
                    vm.call_value(adder, copy, &[key, value])?;
                }
            }
            Ok(copy)
        }
        ObjectKind::Ordinary | ObjectKind::Wrapper(_) => {
            let is_error = vm.is_error_object(h);
            let proto = if is_error {
                vm.heap.object(h).proto
            } else {
                Some(vm.realm.object_prototype)
            };
            let copy = vm.heap.alloc_object(proto);
            remember(vm, seen, Value::object(copy));
            if is_error {
                for name in ["message", "stack"] {
                    let value = vm
                        .get_property(v, name)
                        .map_err(|_| RuntimeError::Internal("error"))?;
                    if !value.is_undefined() {
                        let value = clone(vm, value, seen, depth + 1)?;
                        vm.define_value(copy, name, value);
                    }
                }
                return Ok(Value::object(copy));
            }
            for (key, property) in vm.own_enumerable(h) {
                let PropertyKey::String(name) = key else {
                    continue;
                };
                let value = match property {
                    Property::Data { value, .. } => value,
                    Property::Accessor { get, .. } if !get.is_undefined() => {
                        vm.call_value(get, v, &[])?
                    }
                    Property::Accessor { .. } => Value::UNDEFINED,
                };
                let value = clone(vm, value, seen, depth + 1)?;
                let key = vm.key_of(Value::string(name))?;
                vm.define_data(copy, key, value);
            }
            Ok(Value::object(copy))
        }
        _ => Err(clone_error("this value cannot be cloned")),
    }
}
