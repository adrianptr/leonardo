//! `Symbol.for`, `Symbol.keyFor` and the methods of symbol values.

use super::*;

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    let name = vm.heap.intern("Symbol");
    let Some(Property::Data { value, .. }) =
        vm.heap.lookup(global, PropertyKey::String(name)).copied()
    else {
        return;
    };
    let Some(ctor) = value.as_object() else {
        return;
    };
    let proto = vm.realm.symbol_prototype;
    vm.define_value(ctor, "prototype", Value::object(proto));
    vm.define_value(proto, "constructor", value);
    let well_known = vm.realm.well_known;
    let (to_string_tag, species) = (well_known[1], well_known[8]);
    let names = [
        "toPrimitive",
        "toStringTag",
        "hasInstance",
        "match",
        "matchAll",
        "replace",
        "search",
        "split",
        "species",
        "unscopables",
        "isConcatSpreadable",
    ];
    for (name, symbol) in names.into_iter().zip(well_known) {
        vm.define_value(ctor, name, symbol);
    }
    // Constructors that make new objects of their own kind answer with themselves.
    for name in ["Array", "Map", "Set", "Promise", "RegExp", "ArrayBuffer"] {
        let key = vm.heap.intern(name);
        if let Some(Property::Data { value, .. }) =
            vm.heap.lookup(global, PropertyKey::String(key)).copied()
        {
            if let Some(class) = value.as_object() {
                let getter = vm.native_with_data(
                    "[Symbol.species]",
                    |_, this, _| Ok(this),
                    [Value::UNDEFINED; 4],
                );
                vm.define_accessor(
                    class,
                    Key::Symbol(species.heap_handle().unwrap()),
                    getter,
                    false,
                );
            }
        }
    }
    // The built in collections and promises report their kind through the tag.
    for name in ["Map", "Set", "WeakMap", "WeakSet", "Promise", "Symbol"] {
        let key = vm.heap.intern(name);
        let Some(Property::Data { value, .. }) =
            vm.heap.lookup(global, PropertyKey::String(key)).copied()
        else {
            continue;
        };
        let Some(class) = value.as_object() else {
            continue;
        };
        let proto_key = PropertyKey::String(vm.realm.prototype);
        if let Some(Property::Data { value, .. }) = vm.heap.lookup(class, proto_key).copied() {
            if let Some(p) = value.as_object() {
                let text = vm.heap.alloc_string(name);
                vm.heap.define(
                    p,
                    PropertyKey::Symbol(to_string_tag.heap_handle().unwrap()),
                    Property::Data {
                        value: text,
                        flags: CONFIGURABLE,
                    },
                );
            }
        }
    }
    vm.define_native(ctor, "for", symbol_for);
    vm.define_native(ctor, "keyFor", key_for);
    vm.define_native(proto, "toString", |vm, this, _| {
        let symbol = this_symbol(vm, this)?;
        let text = vm.display(symbol);
        Ok(vm.heap.alloc_string(&text))
    });
    vm.define_native(proto, "valueOf", |vm, this, _| this_symbol(vm, this));
    let getter = vm.native_with_data(
        "description",
        |vm, this, _| {
            let symbol = this_symbol(vm, this)?;
            let handle = symbol.heap_handle().expect("symbol");
            Ok(match vm.heap.symbol_description(handle) {
                Some(d) => Value::string(d),
                None => Value::UNDEFINED,
            })
        },
        [Value::UNDEFINED; 4],
    );
    let name = vm.heap.intern("description");
    vm.define_accessor(proto, Key::Name(name), getter, false);
}

fn this_symbol(_vm: &Vm, this: Value) -> RResult<Value> {
    if this.kind() == Some(Kind::Symbol) {
        Ok(this)
    } else {
        Err(RuntimeError::Type("receiver is not a symbol"))
    }
}

fn symbol_for(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let key = vm.string_of(arg(args, 0))?;
    if let Some(existing) = vm.symbol_registry.get(&key) {
        return Ok(*existing);
    }
    let description = vm.heap.alloc_string_utf16(key.clone()).as_string();
    let symbol = vm.heap.alloc_symbol(description);
    // Registered symbols live as long as the machine.
    vm.pinned.push(symbol);
    vm.symbol_registry.insert(key, symbol);
    Ok(symbol)
}

fn key_for(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let symbol = arg(args, 0);
    if symbol.kind() != Some(Kind::Symbol) {
        return Err(RuntimeError::Type("argument is not a symbol"));
    }
    let found = vm
        .symbol_registry
        .iter()
        .find(|(_, s)| **s == symbol)
        .map(|(k, _)| k.clone());
    Ok(match found {
        Some(k) => vm.heap.alloc_string_utf16(k),
        None => Value::UNDEFINED,
    })
}
