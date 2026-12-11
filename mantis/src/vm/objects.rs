//! The static functions of `Object` and the generic methods of `Object.prototype`.

use super::*;

pub(super) fn install(vm: &mut Vm) {
    let op = vm.realm.object_prototype;
    let object_name = vm.heap.intern("Object");
    let ctor = match vm
        .heap
        .lookup(vm.realm.global, PropertyKey::String(object_name))
        .copied()
    {
        Some(Property::Data { value, .. }) => value.as_object(),
        _ => None,
    };
    let Some(ctor) = ctor else { return };
    let statics: [(&'static str, NativeFn); 21] = [
        ("values", |vm, _, a| entries_of(vm, a, Part::Values)),
        ("entries", |vm, _, a| entries_of(vm, a, Part::Entries)),
        ("assign", assign),
        ("freeze", |vm, _, a| restrict(vm, a, Level::Freeze)),
        ("seal", |vm, _, a| restrict(vm, a, Level::Seal)),
        ("preventExtensions", |vm, _, a| {
            restrict(vm, a, Level::PreventExtensions)
        }),
        ("isFrozen", |vm, _, a| is_restricted(vm, a, Level::Freeze)),
        ("isSealed", |vm, _, a| is_restricted(vm, a, Level::Seal)),
        ("isExtensible", |vm, _, a| {
            Ok(Value::bool(match arg(a, 0).as_object() {
                Some(h) => vm.heap.object(h).extensible,
                None => false,
            }))
        }),
        ("getPrototypeOf", get_prototype_of),
        ("setPrototypeOf", set_prototype_of),
        ("create", create),
        ("defineProperty", define_property),
        ("defineProperties", define_properties),
        ("getOwnPropertyNames", get_own_property_names),
        ("getOwnPropertyDescriptor", get_own_property_descriptor),
        ("fromEntries", from_entries),
        ("is", |vm, _, a| {
            let (x, y) = (arg(a, 0), arg(a, 1));
            Ok(Value::bool(same_value(vm, x, y)))
        }),
        ("hasOwn", |vm, _, a| {
            let key = vm.key_of(arg(a, 1))?;
            Ok(Value::bool(has_own(vm, arg(a, 0), key)))
        }),
        ("getOwnPropertySymbols", own_symbols),
        ("groupBy", group_by),
    ];
    for (name, func) in statics {
        vm.define_native(ctor, name, func);
    }
    let methods: [(&'static str, NativeFn); 4] = [
        ("isPrototypeOf", is_prototype_of),
        ("propertyIsEnumerable", property_is_enumerable),
        ("valueOf", |_, this, _| Ok(this)),
        ("toLocaleString", |vm, this, _| {
            let units = vm.string_of(this)?;
            Ok(vm.heap.alloc_string_utf16(units))
        }),
    ];
    for (name, func) in methods {
        vm.define_native(op, name, func);
    }
}

fn same_value(vm: &Vm, x: Value, y: Value) -> bool {
    match (x.as_number(), y.as_number()) {
        (Some(a), Some(b)) => {
            (a.is_nan() && b.is_nan()) || (a == b && a.is_sign_negative() == b.is_sign_negative())
        }
        _ => vm.strict_equals(x, y),
    }
}

pub(super) fn require_object(v: Value, what: &'static str) -> RResult<Handle> {
    v.as_object().ok_or(RuntimeError::Type(what))
}

fn has_own(vm: &mut Vm, v: Value, key: Key) -> bool {
    let Some(h) = v.as_object() else {
        return false;
    };
    if let ObjectKind::Array(items) = &vm.heap.object(h).kind {
        match key {
            Key::Index(i) if (i as usize) < items.len() => return true,
            Key::Name(n) if n == vm.realm.length => return true,
            _ => {}
        }
    }
    let k = vm.pkey(key);
    vm.heap.object(h).get_own(k).is_some()
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Values,
    Entries,
}

fn entries_of(vm: &mut Vm, args: &[Value], part: Part) -> RResult<Value> {
    let h = require_object(arg(args, 0), "argument is not an object")?;
    let keys: Vec<PropertyKey> = vm.own_enumerable(h).into_iter().map(|(k, _)| k).collect();
    let out = vm
        .heap
        .alloc_array(Some(vm.realm.array_prototype), Vec::new());
    let at = vm.pinned.len();
    vm.pinned.push(Value::object(out));
    vm.pinned.push(arg(args, 0));
    for k in keys {
        let PropertyKey::String(name) = k else {
            continue;
        };
        let value = match vm.get_value(arg(args, 0), Key::Name(name)) {
            Ok(v) => v,
            Err(e) => {
                vm.pinned.truncate(at);
                return Err(e);
            }
        };
        let item = if part == Part::Values {
            value
        } else {
            Value::object(vm.heap.alloc_array(
                Some(vm.realm.array_prototype),
                alloc::vec![Value::string(name), value],
            ))
        };
        vm.array_items_mut(out)?.push(item);
    }
    vm.pinned.truncate(at);
    Ok(Value::object(out))
}

fn assign(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let target = arg(args, 0);
    if target.as_object().is_none() {
        return Err(RuntimeError::Type("Object.assign needs an object target"));
    }
    for source in args.iter().skip(1) {
        let Some(h) = source.as_object() else {
            continue;
        };
        let keys: Vec<PropertyKey> = vm.own_enumerable(h).into_iter().map(|(k, _)| k).collect();
        for k in keys {
            let key = match k {
                PropertyKey::String(name) => Key::Name(name),
                PropertyKey::Symbol(s) => Key::Symbol(s),
            };
            let value = vm.get_value(*source, key)?;
            vm.set_value(target, key, value)?;
        }
    }
    Ok(target)
}

#[derive(Clone, Copy, PartialEq)]
enum Level {
    PreventExtensions,
    Seal,
    Freeze,
}

fn restrict(vm: &mut Vm, args: &[Value], level: Level) -> RResult<Value> {
    let v = arg(args, 0);
    let Some(h) = v.as_object() else {
        return Ok(v);
    };
    let object = vm.heap.object_mut(h);
    object.extensible = false;
    if level == Level::Freeze {
        object.frozen = true;
    }
    if level != Level::PreventExtensions {
        let keys: Vec<PropertyKey> = object.own_keys().collect();
        for k in keys {
            // Private class fields stay as they are.
            if matches!(k, PropertyKey::Symbol(s) if vm.heap.is_private_name(s)) {
                continue;
            }
            let Some(p) = vm.heap.object(h).get_own(k).copied() else {
                continue;
            };
            let updated = match p {
                Property::Data { value, flags } => {
                    let mut f = flags & !CONFIGURABLE;
                    if level == Level::Freeze {
                        f &= !WRITABLE;
                    }
                    Property::Data { value, flags: f }
                }
                Property::Accessor { get, set, flags } => Property::Accessor {
                    get,
                    set,
                    flags: flags & !CONFIGURABLE,
                },
            };
            vm.heap.define(h, k, updated);
        }
    }
    Ok(v)
}

fn is_restricted(vm: &mut Vm, args: &[Value], level: Level) -> RResult<Value> {
    let Some(h) = arg(args, 0).as_object() else {
        return Ok(Value::TRUE);
    };
    let object = vm.heap.object(h);
    if object.extensible {
        return Ok(Value::FALSE);
    }
    if let ObjectKind::Array(items) = &object.kind {
        if !items.is_empty() && !object.frozen && level == Level::Freeze {
            return Ok(Value::FALSE);
        }
    }
    let restricted = object.own_keys().all(|k| match object.get_own(k) {
        _ if matches!(k, PropertyKey::Symbol(s) if vm.heap.is_private_name(s)) => true,
        Some(Property::Data { flags, .. }) => {
            flags & CONFIGURABLE == 0 && (level == Level::Seal || flags & WRITABLE == 0)
        }
        Some(Property::Accessor { flags, .. }) => flags & CONFIGURABLE == 0,
        None => true,
    });
    Ok(Value::bool(restricted))
}

pub(super) fn get_prototype_of(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let v = arg(args, 0);
    let proto = match v.kind() {
        Some(Kind::Object) if vm.is_proxy(v.as_object().unwrap()) => {
            return vm.proxy_get_prototype_of(v.as_object().unwrap());
        }
        Some(Kind::Object) => vm.heap.object(v.as_object().unwrap()).proto,
        Some(Kind::String) => Some(vm.realm.string_prototype),
        Some(Kind::Bool) => Some(vm.realm.boolean_prototype),
        None | Some(Kind::Int) => Some(vm.realm.number_prototype),
        _ => {
            return Err(RuntimeError::Type(
                "cannot convert undefined or null to object",
            ))
        }
    };
    Ok(proto.map_or(Value::NULL, Value::object))
}

fn proto_arg(v: Value) -> RResult<Option<Handle>> {
    if v.is_null() {
        Ok(None)
    } else {
        v.as_object()
            .map(Some)
            .ok_or(RuntimeError::Type("prototype must be an object or null"))
    }
}

pub(super) fn set_prototype_of(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let target = arg(args, 0);
    let proto = proto_arg(arg(args, 1))?;
    let Some(h) = target.as_object() else {
        return Ok(target);
    };
    let mut cursor = proto;
    while let Some(p) = cursor {
        if p == h {
            return Err(RuntimeError::Type("cyclic prototype chain"));
        }
        cursor = vm.heap.object(p).proto;
    }
    vm.heap.object_mut(h).proto = proto;
    Ok(target)
}

fn create(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let proto = proto_arg(arg(args, 0))?;
    let object = Value::object(vm.heap.alloc_object(proto));
    if !arg(args, 1).is_undefined() {
        let at = vm.pinned.len();
        vm.pinned.push(object);
        let result = define_properties(vm, Value::UNDEFINED, &[object, arg(args, 1)]);
        vm.pinned.truncate(at);
        result?;
    }
    Ok(object)
}

/// Reads a property descriptor object and defines the property.
pub(super) fn define_from_descriptor(vm: &mut Vm, h: Handle, key: Key, desc: Value) -> RResult<()> {
    let d = require_object(desc, "property descriptor must be an object")?;
    let field = |vm: &mut Vm, name: &str| -> RResult<Option<Value>> {
        let n = vm.heap.intern(name);
        if vm.has_property(d, Key::Name(n))? {
            vm.get_value(desc, Key::Name(n)).map(Some)
        } else {
            Ok(None)
        }
    };
    let value = field(vm, "value")?;
    let get = field(vm, "get")?;
    let set = field(vm, "set")?;
    let writable = field(vm, "writable")?;
    let enumerable = field(vm, "enumerable")?;
    let configurable = field(vm, "configurable")?;
    if (get.is_some() || set.is_some()) && (value.is_some() || writable.is_some()) {
        return Err(RuntimeError::Type(
            "a property cannot have both accessors and a value",
        ));
    }
    for f in [get, set].into_iter().flatten() {
        if !f.is_undefined() && matches!(vm.callable(f), Callable::No) {
            return Err(RuntimeError::Type("getter or setter is not a function"));
        }
    }
    // An array element or length is changed in place.
    if matches!(vm.heap.object(h).kind, ObjectKind::Array(_)) {
        if let (Key::Index(_), Some(v)) = (key, value) {
            return vm.set_value(Value::object(h), key, v);
        }
        if let (Key::Name(n), Some(v)) = (key, value) {
            if n == vm.realm.length {
                return vm.set_value(Value::object(h), key, v);
            }
        }
    }
    let k = vm.pkey(key);
    let existing = vm.heap.object(h).get_own(k).copied();
    let old_flags = match existing {
        Some(Property::Data { flags, .. }) | Some(Property::Accessor { flags, .. }) => flags,
        None => {
            if !vm.heap.object(h).extensible {
                return Err(RuntimeError::Type("object is not extensible"));
            }
            0
        }
    };
    if existing.is_some() && old_flags & CONFIGURABLE == 0 {
        let changes_shape = get.is_some()
            || set.is_some()
            || configurable.is_some_and(|c| vm.to_boolean(c))
            || enumerable.is_some_and(|e| vm.to_boolean(e) != (old_flags & ENUMERABLE != 0));
        let changes_value = matches!(existing, Some(Property::Data { flags, .. }) if flags & WRITABLE == 0)
            && (value.is_some() || writable.is_some_and(|w| vm.to_boolean(w)));
        if changes_shape || changes_value {
            return Err(RuntimeError::Type(
                "cannot redefine a non configurable property",
            ));
        }
    }
    let bit = |vm: &mut Vm, v: Option<Value>, flag: u8| match v {
        Some(v) => {
            if vm.to_boolean(v) {
                flag
            } else {
                0
            }
        }
        None => old_flags & flag,
    };
    let mut flags = bit(vm, enumerable, ENUMERABLE) | bit(vm, configurable, CONFIGURABLE);
    if get.is_some() || set.is_some() {
        let (old_get, old_set) = match existing {
            Some(Property::Accessor { get, set, .. }) => (get, set),
            _ => (Value::UNDEFINED, Value::UNDEFINED),
        };
        vm.heap.define(
            h,
            k,
            Property::Accessor {
                get: get.unwrap_or(old_get),
                set: set.unwrap_or(old_set),
                flags,
            },
        );
    } else {
        flags |= bit(vm, writable, WRITABLE);
        let old_value = match existing {
            Some(Property::Data { value, .. }) => value,
            _ => Value::UNDEFINED,
        };
        vm.heap.define(
            h,
            k,
            Property::Data {
                value: value.unwrap_or(old_value),
                flags,
            },
        );
    }
    Ok(())
}

fn define_property(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let target = arg(args, 0);
    let h = require_object(target, "Object.defineProperty called on a non object")?;
    let key = vm.key_of(arg(args, 1))?;
    if vm.is_proxy(h) {
        if !vm.proxy_define_property(h, key, arg(args, 2))? {
            return Err(RuntimeError::Type(
                "the proxy refused to define the property",
            ));
        }
        return Ok(target);
    }
    define_from_descriptor(vm, h, key, arg(args, 2))?;
    Ok(target)
}

fn define_properties(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let target = arg(args, 0);
    let h = require_object(target, "Object.defineProperties called on a non object")?;
    let props = arg(args, 1);
    let p = require_object(props, "properties must be an object")?;
    let keys: Vec<PropertyKey> = vm.own_enumerable(p).into_iter().map(|(k, _)| k).collect();
    for k in keys {
        let key = match k {
            PropertyKey::String(n) => Key::Name(n),
            PropertyKey::Symbol(s) => Key::Symbol(s),
        };
        let desc = vm.get_value(props, key)?;
        define_from_descriptor(vm, h, key, desc)?;
    }
    Ok(target)
}

/// `Object.getOwnPropertySymbols`, which leaves out private class names.
pub(super) fn own_symbols(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let h = require_object(arg(args, 0), "argument is not an object")?;
    let symbols: Vec<Value> = vm
        .heap
        .object(h)
        .own_keys()
        .filter_map(|k| match k {
            PropertyKey::Symbol(s) if !vm.heap.is_private_name(s) => Some(Value::symbol(s)),
            _ => None,
        })
        .collect();
    Ok(Value::object(
        vm.heap.alloc_array(Some(vm.realm.array_prototype), symbols),
    ))
}

pub(super) fn get_own_property_names(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let h = require_object(arg(args, 0), "argument is not an object")?;
    if vm.is_proxy(h) {
        let keys = vm.proxy_own_keys(h)?;
        return Ok(Value::object(
            vm.heap.alloc_array(Some(vm.realm.array_prototype), keys),
        ));
    }
    let mut names: Vec<Value> = Vec::new();
    if let ObjectKind::Array(items) = &vm.heap.object(h).kind {
        let len = items.len();
        for i in 0..len {
            let k = vm.heap.intern(&number::to_string(i as f64));
            names.push(Value::string(k));
        }
        names.push(Value::string(vm.realm.length));
    }
    let keys: Vec<PropertyKey> = vm.heap.object(h).own_keys().collect();
    for k in keys {
        if let PropertyKey::String(s) = k {
            names.push(Value::string(s));
        }
    }
    Ok(Value::object(
        vm.heap.alloc_array(Some(vm.realm.array_prototype), names),
    ))
}

pub(super) fn get_own_property_descriptor(
    vm: &mut Vm,
    _this: Value,
    args: &[Value],
) -> RResult<Value> {
    let h = require_object(arg(args, 0), "argument is not an object")?;
    let key = vm.key_of(arg(args, 1))?;
    if vm.is_proxy(h) {
        return vm.proxy_get_own_property_descriptor(h, key);
    }
    let property = match (&vm.heap.object(h).kind, key) {
        (ObjectKind::Array(items), Key::Index(i)) if (i as usize) < items.len() => {
            Some(Property::Data {
                value: items[i as usize],
                flags: DEFAULT_FLAGS,
            })
        }
        (ObjectKind::Array(items), Key::Name(n)) if n == vm.realm.length => Some(Property::Data {
            value: Value::number(items.len() as f64),
            flags: WRITABLE,
        }),
        _ => {
            let k = vm.pkey(key);
            vm.heap.object(h).get_own(k).copied()
        }
    };
    let Some(property) = property else {
        return Ok(Value::UNDEFINED);
    };
    let out = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    let set = |vm: &mut Vm, name: &str, v: Value| {
        let k = vm.heap.intern(name);
        vm.define_data(out, Key::Name(k), v);
    };
    match property {
        Property::Data { value, flags } => {
            set(vm, "value", value);
            set(vm, "writable", Value::bool(flags & WRITABLE != 0));
            set(vm, "enumerable", Value::bool(flags & ENUMERABLE != 0));
            set(vm, "configurable", Value::bool(flags & CONFIGURABLE != 0));
        }
        Property::Accessor {
            get,
            set: setter,
            flags,
        } => {
            set(vm, "get", get);
            set(vm, "set", setter);
            set(vm, "enumerable", Value::bool(flags & ENUMERABLE != 0));
            set(vm, "configurable", Value::bool(flags & CONFIGURABLE != 0));
        }
    }
    Ok(Value::object(out))
}

fn from_entries(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let items = vm.iterate(arg(args, 0))?;
    let out = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    let at = vm.pinned.len();
    vm.pinned.push(Value::object(out));
    vm.pinned.extend(items.iter().copied());
    let mut result = Ok(());
    for item in items {
        let step = (|| {
            let key = vm.get_value(item, Key::Index(0))?;
            let value = vm.get_value(item, Key::Index(1))?;
            let key = vm.key_of(key)?;
            vm.define_data(out, key, value);
            Ok(())
        })();
        if let Err(e) = step {
            result = Err(e);
            break;
        }
    }
    vm.pinned.truncate(at);
    result?;
    Ok(Value::object(out))
}

/// `Object.groupBy(items, callback)`
fn group_by(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let items = vm.iterate(arg(args, 0))?;
    let f = arg(args, 1);
    if matches!(vm.callable(f), Callable::No) {
        return Err(RuntimeError::Type("callback is not a function"));
    }
    let out = vm.heap.alloc_object(None);
    let at = vm.pinned.len();
    vm.pinned.push(Value::object(out));
    vm.pinned.extend(items.iter().copied());
    let mut result = Ok(());
    for (i, item) in items.into_iter().enumerate() {
        let step = (|| {
            let group = vm.call_value(f, Value::UNDEFINED, &[item, Value::number(i as f64)])?;
            let key = vm.key_of(group)?;
            let existing = vm.get_value(Value::object(out), key)?;
            match existing.as_object() {
                Some(list) => vm.array_items_mut(list)?.push(item),
                None => {
                    let list = vm
                        .heap
                        .alloc_array(Some(vm.realm.array_prototype), alloc::vec![item]);
                    vm.define_data(out, key, Value::object(list));
                }
            }
            Ok(())
        })();
        if let Err(e) = step {
            result = Err(e);
            break;
        }
    }
    vm.pinned.truncate(at);
    result?;
    Ok(Value::object(out))
}

fn is_prototype_of(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (Some(proto), Some(mut cursor)) = (this.as_object(), arg(args, 0).as_object()) else {
        return Ok(Value::FALSE);
    };
    while let Some(p) = vm.heap.object(cursor).proto {
        if p == proto {
            return Ok(Value::TRUE);
        }
        cursor = p;
    }
    Ok(Value::FALSE)
}

fn property_is_enumerable(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let key = vm.key_of(arg(args, 0))?;
    let Some(h) = this.as_object() else {
        return Ok(Value::FALSE);
    };
    if let (ObjectKind::Array(items), Key::Index(i)) = (&vm.heap.object(h).kind, key) {
        return Ok(Value::bool((i as usize) < items.len()));
    }
    let k = vm.pkey(key);
    Ok(Value::bool(matches!(
        vm.heap.object(h).get_own(k),
        Some(Property::Data { flags, .. } | Property::Accessor { flags, .. }) if flags & ENUMERABLE != 0
    )))
}
