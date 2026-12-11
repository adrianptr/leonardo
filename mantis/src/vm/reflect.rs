//! The `Reflect` object: the operations of the language as plain functions.

use super::objects;
use super::*;

pub(super) fn install(vm: &mut Vm) {
    let reflect = vm.host_object("Reflect");
    let Some(r) = reflect.as_object() else { return };
    let methods: [(&'static str, NativeFn); 13] = [
        ("apply", apply),
        ("construct", construct),
        ("defineProperty", |vm, _, a| {
            let h = objects::require_object(arg(a, 0), "target is not an object")?;
            let key = vm.key_of(arg(a, 1))?;
            if vm.is_proxy(h) {
                return Ok(Value::bool(vm.proxy_define_property(h, key, arg(a, 2))?));
            }
            Ok(Value::bool(
                objects::define_from_descriptor(vm, h, key, arg(a, 2)).is_ok(),
            ))
        }),
        ("deleteProperty", |vm, _, a| {
            objects::require_object(arg(a, 0), "target is not an object")?;
            let key = vm.key_of(arg(a, 1))?;
            Ok(Value::bool(vm.delete_value(arg(a, 0), key)?))
        }),
        ("get", |vm, _, a| {
            let h = objects::require_object(arg(a, 0), "target is not an object")?;
            let key = vm.key_of(arg(a, 1))?;
            let receiver = if a.len() > 2 { a[2] } else { arg(a, 0) };
            vm.object_get(h, key, receiver)
        }),
        ("set", |vm, _, a| {
            let h = objects::require_object(arg(a, 0), "target is not an object")?;
            let key = vm.key_of(arg(a, 1))?;
            let receiver = if a.len() > 3 { a[3] } else { arg(a, 0) };
            // Plain assignment ignores a refused write, Reflect reports it.
            let pk = vm.pkey(key);
            let blocked = match vm.heap.object(h).get_own(pk) {
                Some(Property::Data { flags, .. }) => flags & WRITABLE == 0,
                Some(Property::Accessor { set, .. }) => set.is_undefined(),
                None => !vm.heap.object(h).extensible && !vm.has_property(h, key)?,
            };
            if blocked {
                return Ok(Value::FALSE);
            }
            Ok(Value::bool(
                vm.object_set(h, key, arg(a, 2), receiver).is_ok(),
            ))
        }),
        ("has", |vm, _, a| {
            let h = objects::require_object(arg(a, 0), "target is not an object")?;
            let key = vm.key_of(arg(a, 1))?;
            Ok(Value::bool(vm.has_property(h, key)?))
        }),
        ("getPrototypeOf", |vm, t, a| {
            objects::require_object(arg(a, 0), "target is not an object")?;
            objects::get_prototype_of(vm, t, a)
        }),
        ("setPrototypeOf", |vm, t, a| {
            objects::require_object(arg(a, 0), "target is not an object")?;
            Ok(Value::bool(objects::set_prototype_of(vm, t, a).is_ok()))
        }),
        (
            "getOwnPropertyDescriptor",
            objects::get_own_property_descriptor,
        ),
        ("isExtensible", |vm, _, a| {
            let h = objects::require_object(arg(a, 0), "target is not an object")?;
            Ok(Value::bool(vm.heap.object(h).extensible))
        }),
        ("preventExtensions", |vm, _, a| {
            let h = objects::require_object(arg(a, 0), "target is not an object")?;
            vm.heap.object_mut(h).extensible = false;
            Ok(Value::TRUE)
        }),
        ("ownKeys", own_keys),
    ];
    for (name, func) in methods {
        vm.define_native(r, name, func);
    }
}

fn apply(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let items = vm.array_items_of(arg(args, 2))?;
    vm.call_value(arg(args, 0), arg(args, 1), &items)
}

/// Calls `callee` as a constructor with a fresh object that has its prototype.
pub(super) fn construct_value(vm: &mut Vm, callee: Value, args: &[Value]) -> RResult<Value> {
    let Some(handle) = callee.as_object() else {
        return Err(RuntimeError::Type("value is not a constructor"));
    };
    match vm.callable(callee) {
        Callable::No => Err(RuntimeError::Type("value is not a constructor")),
        Callable::Closure(f) => {
            if vm.function_data(f).proto.is_arrow {
                return Err(RuntimeError::Type("value is not a constructor"));
            }
            let protov = vm.object_get(f, Key::Name(vm.realm.prototype), callee)?;
            let proto = protov.as_object().unwrap_or(vm.realm.object_prototype);
            let object = vm.heap.alloc_object(Some(proto));
            vm.call_value_with(callee, Value::object(object), args, true)
        }
        Callable::Native(_) => {
            if super::proxy::is_function_proxy(vm, callee) {
                return super::proxy::proxy_construct(vm, callee, args);
            }
            let protov = vm.object_get(handle, Key::Name(vm.realm.prototype), callee)?;
            let proto = protov.as_object().unwrap_or(vm.realm.object_prototype);
            let object = Value::object(vm.heap.alloc_object(Some(proto)));
            let base = vm.pinned.len();
            vm.pinned.push(object);
            let result = vm.call_value_with(callee, object, args, true);
            vm.pinned.truncate(base);
            let result = result?;
            Ok(if result.as_object().is_some() {
                result
            } else {
                object
            })
        }
    }
}

fn construct(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let items = vm.array_items_of(arg(args, 1))?;
    construct_value(vm, arg(args, 0), &items)
}

fn own_keys(vm: &mut Vm, t: Value, args: &[Value]) -> RResult<Value> {
    let names = objects::get_own_property_names(vm, t, args)?;
    let symbols = objects::own_symbols(vm, t, args)?;
    let mut all = vm.array_items_of(names)?;
    all.extend(vm.array_items_of(symbols)?);
    Ok(Value::object(
        vm.heap.alloc_array(Some(vm.realm.array_prototype), all),
    ))
}
