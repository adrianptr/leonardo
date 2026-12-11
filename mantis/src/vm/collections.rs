//! Map, Set, WeakMap and WeakSet, and the iterators over them.

use super::*;
use crate::heap::{CollectionData, CollectionIter, ListIter, MapKey};

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    let op = vm.realm.object_prototype;

    // The iterator prototype is shared by the Map and Set iterators. It is
    // reachable through the natives that create iterators, which carry it.
    let iter_proto = vm.realm.iterator_prototype;
    vm.define_native(iter_proto, "next", iterator_next);
    let self_fn = vm.native_with_data(
        "[Symbol.iterator]",
        |_, this, _| Ok(this),
        [Value::UNDEFINED; 4],
    );
    define_symbol_method(vm, iter_proto, self_fn);

    // Map
    let map_proto = vm.heap.alloc_object(Some(op));
    let map_ctor = vm.define_native(global, "Map", map_constructor);
    link(vm, map_ctor, map_proto);
    vm.define_native(map_proto, "get", map_get);
    vm.define_native(map_proto, "set", map_set);
    vm.define_native(map_proto, "has", collection_has);
    vm.define_native(map_proto, "delete", collection_delete);
    vm.define_native(map_proto, "clear", collection_clear);
    vm.define_native(map_proto, "forEach", collection_for_each);
    define_size(vm, map_proto);
    vm.define_native(map_proto, "keys", |vm, t, _| make_iterator(vm, t, 0));
    vm.define_native(map_proto, "values", |vm, t, _| make_iterator(vm, t, 1));
    let entries = vm.define_native(map_proto, "entries", |vm, t, _| make_iterator(vm, t, 2));
    define_symbol_method(vm, map_proto, Value::object(entries));

    // Set
    let set_proto = vm.heap.alloc_object(Some(op));
    let set_ctor = vm.define_native(global, "Set", set_constructor);
    link(vm, set_ctor, set_proto);
    vm.define_native(set_proto, "add", set_add);
    vm.define_native(set_proto, "has", collection_has);
    vm.define_native(set_proto, "delete", collection_delete);
    vm.define_native(set_proto, "clear", collection_clear);
    vm.define_native(set_proto, "forEach", collection_for_each);
    define_size(vm, set_proto);
    let values = vm.define_native(set_proto, "values", |vm, t, _| make_iterator(vm, t, 0));
    vm.define_native(set_proto, "entries", |vm, t, _| make_iterator(vm, t, 2));
    let keys = vm.heap.key("keys");
    vm.heap.define(
        set_proto,
        keys,
        Property::Data {
            value: Value::object(values),
            flags: WRITABLE | CONFIGURABLE,
        },
    );
    define_symbol_method(vm, set_proto, Value::object(values));

    // Arrays and strings
    let ap = vm.realm.array_prototype;
    let name = vm.heap.intern("values");
    if let Some(Property::Data { value, .. }) =
        vm.heap.lookup(ap, PropertyKey::String(name)).copied()
    {
        define_symbol_method(vm, ap, value);
    }
    let string_iter = vm.native_with_data(
        "[Symbol.iterator]",
        |vm, this, _| {
            if this.is_undefined() || this.is_null() {
                return Err(RuntimeError::Type(
                    "string method called on null or undefined",
                ));
            }
            let units = vm.string_of(this)?;
            let text = vm.heap.alloc_string_utf16(units);
            Ok(make_list_iterator(vm, text, 1))
        },
        [Value::UNDEFINED; 4],
    );
    let sp = vm.realm.string_prototype;
    define_symbol_method(vm, sp, string_iter);

    // WeakMap and WeakSet
    let wm_proto = vm.heap.alloc_object(Some(op));
    let wm_ctor = vm.define_native(global, "WeakMap", weak_map_constructor);
    link(vm, wm_ctor, wm_proto);
    vm.define_native(wm_proto, "get", map_get);
    vm.define_native(wm_proto, "set", map_set);
    vm.define_native(wm_proto, "has", collection_has);
    vm.define_native(wm_proto, "delete", collection_delete);
    let ws_proto = vm.heap.alloc_object(Some(op));
    let ws_ctor = vm.define_native(global, "WeakSet", weak_set_constructor);
    link(vm, ws_ctor, ws_proto);
    vm.define_native(ws_proto, "add", set_add);
    vm.define_native(ws_proto, "has", collection_has);
    vm.define_native(ws_proto, "delete", collection_delete);
}

fn link(vm: &mut Vm, ctor: Handle, proto: Handle) {
    vm.define_value(ctor, "prototype", Value::object(proto));
    vm.define_value(proto, "constructor", Value::object(ctor));
}

fn define_symbol_method(vm: &mut Vm, target: Handle, func: Value) {
    let sym = vm.realm.iterator_symbol.heap_handle().expect("symbol");
    vm.heap.define(
        target,
        PropertyKey::Symbol(sym),
        Property::Data {
            value: func,
            flags: WRITABLE | CONFIGURABLE,
        },
    );
}

fn define_size(vm: &mut Vm, proto: Handle) {
    let getter = vm.native_with_data("size", size_getter, [Value::UNDEFINED; 4]);
    let name = vm.heap.intern("size");
    vm.define_accessor(proto, Key::Name(name), getter, false);
}

fn map_key(vm: &Vm, v: Value) -> MapKey {
    if let Some(n) = v.as_number() {
        let n = if n == 0.0 { 0.0 } else { n };
        MapKey::Num(Value::number(n).bits())
    } else if let Some(b) = v.as_bigint() {
        MapKey::Big(vm.heap.bigint(b).to_decimal())
    } else if let Some(s) = v.as_string() {
        MapKey::Str(vm.heap.string(s).to_vec())
    } else {
        MapKey::Id(v.bits())
    }
}

fn data(vm: &mut Vm, h: Handle) -> &mut CollectionData {
    match &mut vm.heap.object_mut(h).kind {
        ObjectKind::Collection(c) => c,
        _ => unreachable!("checked by the caller"),
    }
}

fn this_collection(vm: &Vm, this: Value, what: &'static str) -> RResult<Handle> {
    this.as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Collection(_)))
        .ok_or(RuntimeError::Type(what))
}

fn strong(vm: &Vm, this: Value) -> RResult<Handle> {
    let h = this_collection(vm, this, "receiver is not a Map or Set")?;
    match &vm.heap.object(h).kind {
        ObjectKind::Collection(c) if !c.weak => Ok(h),
        _ => Err(RuntimeError::Type("receiver cannot be iterated")),
    }
}

fn is_weak(vm: &Vm, h: Handle) -> bool {
    matches!(&vm.heap.object(h).kind, ObjectKind::Collection(c) if c.weak)
}

fn weak_check(vm: &Vm, h: Handle, key: Value) -> RResult<()> {
    if is_weak(vm, h) && key.as_object().is_none() {
        return Err(RuntimeError::Type("invalid value used as a weak key"));
    }
    Ok(())
}

// Constructors

fn construct(
    vm: &mut Vm,
    this: Value,
    args: &[Value],
    weak: bool,
    is_set: bool,
    what: &'static str,
) -> RResult<Value> {
    let fresh = this
        .as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Ordinary))
        .ok_or(RuntimeError::Type(what))?;
    vm.heap.object_mut(fresh).kind =
        ObjectKind::Collection(Box::new(CollectionData::new(weak, is_set)));
    let source = arg(args, 0);
    if source.is_undefined() || source.is_null() {
        return Ok(this);
    }
    let items = vm.iterate(source)?;
    let base = vm.pinned.len();
    vm.pinned.extend(items.iter().copied());
    let result = fill(vm, fresh, &items, is_set);
    vm.pinned.truncate(base);
    result?;
    Ok(this)
}

fn fill(vm: &mut Vm, target: Handle, items: &[Value], is_set: bool) -> RResult<()> {
    for item in items {
        if is_set {
            insert(vm, target, *item, *item)?;
        } else {
            if item.as_object().is_none() {
                return Err(RuntimeError::Type("iterator value is not an entry object"));
            }
            let k = vm.get_value(*item, Key::Index(0))?;
            let v = vm.get_value(*item, Key::Index(1))?;
            insert(vm, target, k, v)?;
        }
    }
    Ok(())
}

fn map_constructor(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    construct(
        vm,
        this,
        args,
        false,
        false,
        "Map constructor cannot be invoked without new",
    )
}

fn set_constructor(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    construct(
        vm,
        this,
        args,
        false,
        true,
        "Set constructor cannot be invoked without new",
    )
}

fn weak_map_constructor(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    construct(
        vm,
        this,
        args,
        true,
        false,
        "WeakMap constructor cannot be invoked without new",
    )
}

fn weak_set_constructor(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    construct(
        vm,
        this,
        args,
        true,
        true,
        "WeakSet constructor cannot be invoked without new",
    )
}

// Methods

fn insert(vm: &mut Vm, h: Handle, key: Value, value: Value) -> RResult<()> {
    weak_check(vm, h, key)?;
    let key = if key.as_number() == Some(0.0) {
        Value::number(0.0)
    } else {
        key
    };
    let mk = map_key(vm, key);
    data(vm, h).insert(mk, key, value);
    Ok(())
}

fn map_get(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = this_collection(vm, this, "receiver is not a Map")?;
    let mk = map_key(vm, arg(args, 0));
    Ok(data(vm, h).get(&mk).map_or(Value::UNDEFINED, |(_, v)| v))
}

fn map_set(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = this_collection(vm, this, "receiver is not a Map")?;
    insert(vm, h, arg(args, 0), arg(args, 1))?;
    Ok(this)
}

fn set_add(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = this_collection(vm, this, "receiver is not a Set")?;
    insert(vm, h, arg(args, 0), arg(args, 0))?;
    Ok(this)
}

fn collection_has(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = this_collection(vm, this, "receiver is not a collection")?;
    let mk = map_key(vm, arg(args, 0));
    Ok(Value::bool(data(vm, h).get(&mk).is_some()))
}

fn collection_delete(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = this_collection(vm, this, "receiver is not a collection")?;
    let mk = map_key(vm, arg(args, 0));
    Ok(Value::bool(data(vm, h).remove(&mk)))
}

fn collection_clear(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let h = strong(vm, this)?;
    data(vm, h).clear();
    Ok(Value::UNDEFINED)
}

fn size_getter(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let h = strong(vm, this)?;
    Ok(Value::number(data(vm, h).len() as f64))
}

fn collection_for_each(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = strong(vm, this)?;
    let callback = arg(args, 0);
    if matches!(vm.callable(callback), Callable::No) {
        return Err(RuntimeError::Type("callback is not a function"));
    }
    let this_arg = arg(args, 1);
    let epoch = data(vm, h).epoch;
    let mut i = 0;
    loop {
        let c = data(vm, h);
        if c.epoch != epoch || i >= c.entries.len() {
            break;
        }
        let entry = c.entries[i];
        i += 1;
        if let Some((k, v)) = entry {
            vm.call_value(callback, this_arg, &[v, k, this])?;
        }
    }
    Ok(Value::UNDEFINED)
}

// Iterators

fn make_iterator(vm: &mut Vm, this: Value, part: u8) -> RResult<Value> {
    let h = strong(vm, this)?;
    let proto = Some(vm.realm.iterator_prototype);
    let epoch = data(vm, h).epoch;
    let it = vm.heap.alloc_object(proto);
    vm.heap.object_mut(it).kind = ObjectKind::CollectionIter(Box::new(CollectionIter {
        collection: h,
        epoch,
        pos: 0,
        part,
    }));
    Ok(Value::object(it))
}

fn iterator_next(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    if let Some(h) = this.as_object() {
        if matches!(vm.heap.object(h).kind, ObjectKind::ListIter(_)) {
            return list_next(vm, h);
        }
    }
    collection_next(vm, this, args)
}

/// An iterator over the elements of an array or the characters of a string.
pub(super) fn make_list_iterator(vm: &mut Vm, source: Value, part: u8) -> Value {
    let it = vm.heap.alloc_object(Some(vm.realm.iterator_prototype));
    vm.heap.object_mut(it).kind = ObjectKind::ListIter(Box::new(ListIter {
        source,
        pos: 0,
        part,
    }));
    Value::object(it)
}

fn list_next(vm: &mut Vm, it: Handle) -> RResult<Value> {
    let ObjectKind::ListIter(state) = &vm.heap.object(it).kind else {
        unreachable!()
    };
    let state = **state;
    let mut next = state.pos;
    let item = if let Some(h) = state.source.as_string() {
        let units = vm.heap.string(h);
        match units.get(state.pos).copied() {
            None => None,
            Some(hi) => {
                let pair = (0xD800..0xDC00).contains(&hi)
                    && units
                        .get(state.pos + 1)
                        .is_some_and(|lo| (0xDC00..0xE000).contains(lo));
                let end = state.pos + if pair { 2 } else { 1 };
                let part = units[state.pos..end].to_vec();
                next = end;
                Some(vm.heap.alloc_string_utf16(part))
            }
        }
    } else {
        let value = state
            .source
            .as_object()
            .and_then(|o| match &vm.heap.object(o).kind {
                ObjectKind::Array(items) => items.get(state.pos).copied(),
                _ => None,
            });
        next = state.pos + 1;
        value.map(|v| match state.part {
            0 => Value::number(state.pos as f64),
            1 => v,
            _ => {
                let pair = alloc::vec![Value::number(state.pos as f64), v];
                Value::object(vm.heap.alloc_array(Some(vm.realm.array_prototype), pair))
            }
        })
    };
    let Some(value) = item else {
        if let ObjectKind::ListIter(s) = &mut vm.heap.object_mut(it).kind {
            s.pos = usize::MAX;
        }
        return Ok(vm.iter_result(Value::UNDEFINED, true));
    };
    if let ObjectKind::ListIter(s) = &mut vm.heap.object_mut(it).kind {
        s.pos = next;
    }
    Ok(vm.iter_result(value, false))
}

fn collection_next(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let it = this
        .as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::CollectionIter(_)))
        .ok_or(RuntimeError::Type("receiver is not a collection iterator"))?;
    let ObjectKind::CollectionIter(state) = &vm.heap.object(it).kind else {
        unreachable!()
    };
    let state = **state;
    let c = data(vm, state.collection);
    let mut pos = state.pos;
    let mut found = None;
    if c.epoch == state.epoch {
        while pos < c.entries.len() {
            let entry = c.entries[pos];
            pos += 1;
            if entry.is_some() {
                found = entry;
                break;
            }
        }
    }
    let Some((k, v)) = found else {
        if let ObjectKind::CollectionIter(s) = &mut vm.heap.object_mut(it).kind {
            s.pos = usize::MAX;
        }
        return Ok(vm.iter_result(Value::UNDEFINED, true));
    };
    if let ObjectKind::CollectionIter(s) = &mut vm.heap.object_mut(it).kind {
        s.pos = pos;
    }
    let value = match state.part {
        0 => k,
        1 => v,
        _ => {
            let pair = vm
                .heap
                .alloc_array(Some(vm.realm.array_prototype), alloc::vec![k, v]);
            Value::object(pair)
        }
    };
    let at = vm.pinned.len();
    vm.pinned.push(value);
    let result = vm.iter_result(value, false);
    vm.pinned.truncate(at);
    Ok(result)
}
