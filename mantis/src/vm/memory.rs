//! The `memory` module, for looking at and limiting what a machine uses.
//!
//! ```js
//! const memory = Mantis.require("memory");
//! memory.stats();        // cells and bytes by kind
//! memory.setLimit(8e6);  // out of memory errors beyond this many bytes
//! memory.gc();           // collect now
//! ```
//!
//! Sizes are estimates of the engine's own data, not of the host process.

use super::*;
use crate::heap::{HeapStats, Usage};

pub(super) fn build(vm: &mut Vm) -> Value {
    let module = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    vm.define_native(module, "stats", |vm, _, _| Ok(stats_object(vm)));
    vm.define_native(module, "usage", |vm, _, _| {
        let object = vm.heap.alloc_object(Some(vm.realm.object_prototype));
        let used = vm.heap.used_bytes();
        set_number(vm, object, "used", used as f64);
        let limit = vm
            .heap
            .limit()
            .map_or(Value::NULL, |l| Value::number(l as f64));
        set_value(vm, object, "limit", limit);
        Ok(Value::object(object))
    });
    vm.define_native(module, "getLimit", |vm, _, _| {
        Ok(vm
            .heap
            .limit()
            .map_or(Value::NULL, |l| Value::number(l as f64)))
    });
    vm.define_native(module, "setLimit", |vm, _, a| {
        let limit = match a.first() {
            Some(v) if !v.is_undefined() && !v.is_null() => {
                let n = vm.to_number(*v)?;
                if n.is_nan() || n < 0.0 {
                    return Err(RuntimeError::Range("limit must be a positive number"));
                }
                (n > 0.0).then_some(n as usize)
            }
            _ => None,
        };
        vm.set_memory_limit(limit);
        Ok(Value::UNDEFINED)
    });
    vm.define_native(module, "gc", |vm, _, _| {
        let before = vm.heap.stats().total;
        vm.collect_now();
        let after = vm.heap.stats().total;
        let object = vm.heap.alloc_object(Some(vm.realm.object_prototype));
        set_number(
            vm,
            object,
            "freedCells",
            before.count.saturating_sub(after.count) as f64,
        );
        set_number(
            vm,
            object,
            "freedBytes",
            before.bytes.saturating_sub(after.bytes) as f64,
        );
        Ok(Value::object(object))
    });
    Value::object(module)
}

fn set_value(vm: &mut Vm, object: Handle, name: &str, value: Value) {
    let key = vm.heap.intern(name);
    vm.define_data(object, Key::Name(key), value);
}

fn set_number(vm: &mut Vm, object: Handle, name: &str, n: f64) {
    set_value(vm, object, name, Value::number(n));
}

fn usage_object(vm: &mut Vm, usage: Usage) -> Value {
    let object = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    set_number(vm, object, "count", usage.count as f64);
    set_number(vm, object, "bytes", usage.bytes as f64);
    Value::object(object)
}

fn stats_object(vm: &mut Vm) -> Value {
    let stats: HeapStats = vm.heap.stats();
    let object = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    set_number(vm, object, "cells", stats.total.count as f64);
    set_number(vm, object, "bytes", stats.total.bytes as f64);
    set_number(vm, object, "collections", stats.collections_run as f64);
    let limit = vm
        .heap
        .limit()
        .map_or(Value::NULL, |l| Value::number(l as f64));
    set_value(vm, object, "limit", limit);
    let kinds = [
        ("strings", stats.strings),
        ("symbols", stats.symbols),
        ("objects", stats.objects),
        ("arrays", stats.arrays),
        ("functions", stats.functions),
        ("collections", stats.collections),
        ("promises", stats.promises),
        ("generators", stats.generators),
        ("boxes", stats.boxes),
        ("other", stats.other),
    ];
    let by_kind = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    for (name, usage) in kinds {
        let value = usage_object(vm, usage);
        set_value(vm, by_kind, name, value);
    }
    set_value(vm, object, "byKind", Value::object(by_kind));
    Value::object(object)
}

impl Vm {
    /// Sets how many bytes the heap may use, or removes the limit. A script
    /// that stays over it gets a catchable RangeError, and one far over it is ended.
    pub fn set_memory_limit(&mut self, limit: Option<usize>) {
        self.heap.set_limit(limit);
        if limit.is_none() && self.oom == OutOfMemory::Pending {
            self.fuel = self.saved_fuel;
            self.oom = OutOfMemory::None;
        }
    }

    /// Cells and estimated bytes in the heap, by kind.
    pub fn memory_stats(&self) -> HeapStats {
        self.heap.stats()
    }
}
