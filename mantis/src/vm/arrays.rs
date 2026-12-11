//! `Array` statics and the methods of `Array.prototype`.

use super::*;
use core::cmp::Ordering;

pub(super) fn install(vm: &mut Vm) {
    let ap = vm.realm.array_prototype;
    let array_name = vm.heap.intern("Array");
    let ctor = vm
        .heap
        .lookup(vm.realm.global, PropertyKey::String(array_name))
        .and_then(|p| match p {
            Property::Data { value, .. } => value.as_object(),
            _ => None,
        });
    if let Some(ctor) = ctor {
        vm.define_native(ctor, "from", array_from);
        vm.define_native(ctor, "of", |vm, _, a| Ok(new_array(vm, a.to_vec())));
    }
    let methods: [(&'static str, NativeFn); 31] = [
        ("shift", shift),
        ("unshift", unshift),
        ("slice", slice),
        ("splice", splice),
        ("concat", concat),
        ("reverse", reverse),
        ("indexOf", |vm, t, a| index_of(vm, t, a, false)),
        ("lastIndexOf", |vm, t, a| index_of(vm, t, a, true)),
        ("includes", includes),
        ("find", |vm, t, a| find(vm, t, a, false, false)),
        ("findIndex", |vm, t, a| find(vm, t, a, true, false)),
        ("findLast", |vm, t, a| find(vm, t, a, false, true)),
        ("findLastIndex", |vm, t, a| find(vm, t, a, true, true)),
        ("filter", filter),
        ("map", map),
        ("forEach", for_each),
        ("reduce", |vm, t, a| reduce(vm, t, a, false)),
        ("reduceRight", |vm, t, a| reduce(vm, t, a, true)),
        ("some", |vm, t, a| some_every(vm, t, a, true)),
        ("every", |vm, t, a| some_every(vm, t, a, false)),
        ("fill", fill),
        ("flat", flat),
        ("flatMap", flat_map),
        ("sort", sort),
        ("toSorted", to_sorted),
        ("toReversed", to_reversed),
        ("at", at),
        ("keys", keys),
        ("values", values),
        ("entries", entries),
        ("copyWithin", copy_within),
    ];
    for (name, func) in methods {
        vm.define_native(ap, name, func);
    }
}

fn new_array(vm: &mut Vm, items: Vec<Value>) -> Value {
    Value::object(vm.heap.alloc_array(Some(vm.realm.array_prototype), items))
}

fn items_of(vm: &mut Vm, this: Value) -> RResult<(Handle, usize)> {
    let h = this_array(vm, this)?;
    let len = vm.array_items_mut(h)?.len();
    Ok((h, len))
}

fn item_at(vm: &mut Vm, h: Handle, i: usize) -> Value {
    match &vm.heap.object(h).kind {
        ObjectKind::Array(items) => items.get(i).copied().unwrap_or(Value::UNDEFINED),
        _ => Value::UNDEFINED,
    }
}

fn integer_arg(vm: &mut Vm, v: Value) -> RResult<f64> {
    let n = vm.to_number(v)?;
    Ok(if n.is_nan() { 0.0 } else { number::trunc(n) })
}

fn relative(n: f64, len: usize) -> usize {
    if n < 0.0 {
        (len as f64 + n).max(0.0) as usize
    } else {
        n.min(len as f64) as usize
    }
}

fn callback(vm: &Vm, args: &[Value]) -> RResult<Value> {
    let f = arg(args, 0);
    if matches!(vm.callable(f), Callable::No) {
        return Err(RuntimeError::Type("callback is not a function"));
    }
    Ok(f)
}

fn check_len(len: usize) -> RResult<()> {
    if len > MAX_ARRAY_LEN {
        Err(RuntimeError::Range("invalid array length"))
    } else {
        Ok(())
    }
}

fn shift(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let h = mutable_array(vm, this)?;
    let items = vm.array_items_mut(h)?;
    Ok(if items.is_empty() {
        Value::UNDEFINED
    } else {
        items.remove(0)
    })
}

fn unshift(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = mutable_array(vm, this)?;
    let items = vm.array_items_mut(h)?;
    check_len(items.len() + args.len())?;
    items.splice(0..0, args.iter().copied());
    Ok(Value::number(items.len() as f64))
}

fn slice(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let start = relative(integer_arg(vm, arg(args, 0))?, len);
    let end = match args.get(1).copied().filter(|v| !v.is_undefined()) {
        Some(v) => relative(integer_arg(vm, v)?, len),
        None => len,
    };
    let part = if start < end {
        let items = vm.array_items_mut(h)?;
        let end = end.min(items.len());
        items
            .get(start..end)
            .map(<[Value]>::to_vec)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(new_array(vm, part))
}

fn splice(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    mutable_array(vm, this)?;
    let start = relative(integer_arg(vm, arg(args, 0))?, len);
    let delete = match args.len() {
        0 => 0,
        1 => len - start,
        _ => (integer_arg(vm, args[1])?.max(0.0) as usize).min(len - start),
    };
    let insert = args.get(2..).unwrap_or(&[]);
    check_len(len - delete + insert.len())?;
    let removed: Vec<Value> = vm
        .array_items_mut(h)?
        .splice(start..start + delete, insert.iter().copied())
        .collect();
    Ok(new_array(vm, removed))
}

fn concat(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, _) = items_of(vm, this)?;
    let mut out = vm.array_items_mut(h)?.clone();
    for a in args {
        let flag = match a.as_object() {
            Some(o) => {
                let key = Key::Symbol(vm.realm.well_known[10].heap_handle().expect("symbol"));
                vm.object_get(o, key, *a)?
            }
            None => Value::UNDEFINED,
        };
        let spread = if flag.is_undefined() {
            matches!(
                a.as_object().map(|o| &vm.heap.object(o).kind),
                Some(ObjectKind::Array(_))
            )
        } else {
            vm.to_boolean(flag)
        };
        match a.as_object().map(|o| &vm.heap.object(o).kind) {
            Some(ObjectKind::Array(items)) if spread => out.extend_from_slice(items),
            Some(_) if spread => {
                let len = vm.get_value(*a, Key::Name(vm.realm.length))?;
                let len = vm.to_number(len)?.max(0.0) as usize;
                check_len(len)?;
                for i in 0..len {
                    out.push(vm.get_value(*a, Key::Index(i as u32))?);
                }
            }
            _ => out.push(*a),
        }
        check_len(out.len())?;
    }
    Ok(new_array(vm, out))
}

fn reverse(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let h = mutable_array(vm, this)?;
    vm.array_items_mut(h)?.reverse();
    Ok(this)
}

fn to_reversed(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let h = this_array(vm, this)?;
    let mut items = vm.array_items_mut(h)?.clone();
    items.reverse();
    Ok(new_array(vm, items))
}

fn index_of(vm: &mut Vm, this: Value, args: &[Value], last: bool) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let target = arg(args, 0);
    let items = vm.array_items_mut(h)?.clone();
    let found = if last {
        let from = match args.get(1) {
            Some(v) => {
                let n = integer_arg(vm, *v)?;
                if n < 0.0 {
                    (len as f64 + n).max(-1.0)
                } else {
                    n.min(len as f64 - 1.0)
                }
            }
            None => len as f64 - 1.0,
        };
        if from < 0.0 {
            None
        } else {
            (0..=from as usize)
                .rev()
                .find(|&i| vm.strict_equals(items[i], target))
        }
    } else {
        let from = relative(integer_arg(vm, arg(args, 1))?, len);
        (from..len).find(|&i| vm.strict_equals(items[i], target))
    };
    Ok(Value::number(found.map_or(-1.0, |i| i as f64)))
}

fn same_value_zero(vm: &Vm, a: Value, b: Value) -> bool {
    match (a.as_number(), b.as_number()) {
        (Some(x), Some(y)) if x.is_nan() && y.is_nan() => true,
        _ => vm.strict_equals(a, b),
    }
}

fn includes(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let target = arg(args, 0);
    let from = relative(integer_arg(vm, arg(args, 1))?, len);
    let items = vm.array_items_mut(h)?.clone();
    Ok(Value::bool(
        items[from..]
            .iter()
            .any(|v| same_value_zero(vm, *v, target)),
    ))
}

fn call_back(
    vm: &mut Vm,
    f: Value,
    this_arg: Value,
    item: Value,
    i: usize,
    array: Value,
) -> RResult<Value> {
    vm.call_value(f, this_arg, &[item, Value::number(i as f64), array])
}

fn find(
    vm: &mut Vm,
    this: Value,
    args: &[Value],
    want_index: bool,
    from_end: bool,
) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let f = callback(vm, args)?;
    let this_arg = arg(args, 1);
    let order: Box<dyn Iterator<Item = usize>> = if from_end {
        Box::new((0..len).rev())
    } else {
        Box::new(0..len)
    };
    for i in order {
        let item = item_at(vm, h, i);
        let r = call_back(vm, f, this_arg, item, i, this)?;
        if vm.to_boolean(r) {
            return Ok(if want_index {
                Value::number(i as f64)
            } else {
                item
            });
        }
    }
    Ok(if want_index {
        Value::int(-1)
    } else {
        Value::UNDEFINED
    })
}

/// Runs `body` with a pinned output array so a collection cannot free it.
fn with_output<F>(vm: &mut Vm, body: F) -> RResult<Value>
where
    F: FnOnce(&mut Vm, Handle) -> RResult<()>,
{
    let out = vm
        .heap
        .alloc_array(Some(vm.realm.array_prototype), Vec::new());
    let at = vm.pinned.len();
    vm.pinned.push(Value::object(out));
    let result = body(vm, out);
    vm.pinned.truncate(at);
    result.map(|()| Value::object(out))
}

fn push_out(vm: &mut Vm, out: Handle, v: Value) -> RResult<()> {
    let items = vm.array_items_mut(out)?;
    check_len(items.len() + 1)?;
    items.push(v);
    Ok(())
}

fn filter(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let f = callback(vm, args)?;
    let this_arg = arg(args, 1);
    with_output(vm, |vm, out| {
        for i in 0..len {
            let item = item_at(vm, h, i);
            let r = call_back(vm, f, this_arg, item, i, this)?;
            if vm.to_boolean(r) {
                push_out(vm, out, item)?;
            }
        }
        Ok(())
    })
}

fn map(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let f = callback(vm, args)?;
    let this_arg = arg(args, 1);
    with_output(vm, |vm, out| {
        for i in 0..len {
            let item = item_at(vm, h, i);
            let r = call_back(vm, f, this_arg, item, i, this)?;
            push_out(vm, out, r)?;
        }
        Ok(())
    })
}

fn for_each(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let f = callback(vm, args)?;
    let this_arg = arg(args, 1);
    for i in 0..len {
        let item = item_at(vm, h, i);
        call_back(vm, f, this_arg, item, i, this)?;
    }
    Ok(Value::UNDEFINED)
}

fn reduce(vm: &mut Vm, this: Value, args: &[Value], right: bool) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let f = callback(vm, args)?;
    let mut order: Vec<usize> = (0..len).collect();
    if right {
        order.reverse();
    }
    let mut it = order.into_iter();
    let mut acc = match args.get(1) {
        Some(v) => *v,
        None => match it.next() {
            Some(i) => item_at(vm, h, i),
            None => {
                return Err(RuntimeError::Type(
                    "reduce of empty array with no initial value",
                ))
            }
        },
    };
    let at = vm.pinned.len();
    for i in it {
        let item = item_at(vm, h, i);
        vm.pinned.push(acc);
        let r = vm.call_value(
            f,
            Value::UNDEFINED,
            &[acc, item, Value::number(i as f64), this],
        );
        vm.pinned.truncate(at);
        acc = r?;
    }
    Ok(acc)
}

/// `some` when `want` is true, `every` when it is false.
fn some_every(vm: &mut Vm, this: Value, args: &[Value], want: bool) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let f = callback(vm, args)?;
    let this_arg = arg(args, 1);
    for i in 0..len {
        let item = item_at(vm, h, i);
        let r = call_back(vm, f, this_arg, item, i, this)?;
        if vm.to_boolean(r) == want {
            return Ok(Value::bool(want));
        }
    }
    Ok(Value::bool(!want))
}

fn fill(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    mutable_array(vm, this)?;
    let start = relative(integer_arg(vm, arg(args, 1))?, len);
    let end = match args.get(2).copied().filter(|v| !v.is_undefined()) {
        Some(v) => relative(integer_arg(vm, v)?, len),
        None => len,
    };
    let value = arg(args, 0);
    let items = vm.array_items_mut(h)?;
    for slot in items.iter_mut().take(end).skip(start) {
        *slot = value;
    }
    Ok(this)
}

fn copy_within(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    mutable_array(vm, this)?;
    let target = relative(integer_arg(vm, arg(args, 0))?, len);
    let start = relative(integer_arg(vm, arg(args, 1))?, len);
    let end = match args.get(2).copied().filter(|v| !v.is_undefined()) {
        Some(v) => relative(integer_arg(vm, v)?, len),
        None => len,
    };
    let items = vm.array_items_mut(h)?;
    if start < end {
        let chunk: Vec<Value> = items[start..end].to_vec();
        for (k, v) in chunk.into_iter().enumerate() {
            if target + k < len {
                items[target + k] = v;
            }
        }
    }
    Ok(this)
}

fn flatten_into(vm: &mut Vm, out: Handle, source: Handle, depth: f64, level: u32) -> RResult<()> {
    if level > 200 {
        return Err(RuntimeError::Range("array nested too deeply"));
    }
    let len = vm.array_items_mut(source)?.len();
    for i in 0..len {
        let item = item_at(vm, source, i);
        let inner = item
            .as_object()
            .filter(|o| matches!(vm.heap.object(*o).kind, ObjectKind::Array(_)));
        match inner {
            Some(o) if depth >= 1.0 => flatten_into(vm, out, o, depth - 1.0, level + 1)?,
            _ => push_out(vm, out, item)?,
        }
    }
    Ok(())
}

fn flat(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = this_array(vm, this)?;
    let depth = match args.first().copied().filter(|v| !v.is_undefined()) {
        Some(v) => integer_arg(vm, v)?,
        None => 1.0,
    };
    with_output(vm, |vm, out| flatten_into(vm, out, h, depth, 0))
}

fn flat_map(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let f = callback(vm, args)?;
    let this_arg = arg(args, 1);
    with_output(vm, |vm, out| {
        for i in 0..len {
            let item = item_at(vm, h, i);
            let r = call_back(vm, f, this_arg, item, i, this)?;
            match r
                .as_object()
                .filter(|o| matches!(vm.heap.object(*o).kind, ObjectKind::Array(_)))
            {
                Some(inner) => {
                    let n = vm.array_items_mut(inner)?.len();
                    for k in 0..n {
                        let v = item_at(vm, inner, k);
                        push_out(vm, out, v)?;
                    }
                }
                None => push_out(vm, out, r)?,
            }
        }
        Ok(())
    })
}

fn compare(vm: &mut Vm, cmp: Value, a: Value, b: Value) -> RResult<Ordering> {
    match (a.is_undefined(), b.is_undefined()) {
        (true, true) => return Ok(Ordering::Equal),
        (true, false) => return Ok(Ordering::Greater),
        (false, true) => return Ok(Ordering::Less),
        _ => {}
    }
    if cmp.is_undefined() {
        let (x, y) = (vm.string_of(a)?, vm.string_of(b)?);
        return Ok(x.cmp(&y));
    }
    let r = vm.call_value(cmp, Value::UNDEFINED, &[a, b])?;
    let n = vm.to_number(r)?;
    Ok(if n < 0.0 {
        Ordering::Less
    } else if n > 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    })
}

/// Stable merge sort that can fail, because comparators run scripts.
fn merge_sort(vm: &mut Vm, cmp: Value, items: &mut [Value], buf: &mut Vec<Value>) -> RResult<()> {
    let n = items.len();
    if n < 2 {
        return Ok(());
    }
    let mid = n / 2;
    merge_sort(vm, cmp, &mut items[..mid], buf)?;
    merge_sort(vm, cmp, &mut items[mid..], buf)?;
    buf.clear();
    let (mut i, mut j) = (0, mid);
    while i < mid && j < n {
        if compare(vm, cmp, items[j], items[i])? == Ordering::Less {
            buf.push(items[j]);
            j += 1;
        } else {
            buf.push(items[i]);
            i += 1;
        }
    }
    buf.extend_from_slice(&items[i..mid]);
    buf.extend_from_slice(&items[j..]);
    items.copy_from_slice(buf);
    Ok(())
}

fn sorted_items(vm: &mut Vm, h: Handle, args: &[Value]) -> RResult<Vec<Value>> {
    let cmp = arg(args, 0);
    if !cmp.is_undefined() && matches!(vm.callable(cmp), Callable::No) {
        return Err(RuntimeError::Type("comparator is not a function"));
    }
    let mut items = vm.array_items_mut(h)?.clone();
    // The original array keeps every value reachable while comparators run.
    let mut buf = Vec::with_capacity(items.len());
    merge_sort(vm, cmp, &mut items, &mut buf)?;
    Ok(items)
}

fn sort(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = mutable_array(vm, this)?;
    let items = sorted_items(vm, h, args)?;
    let target = vm.array_items_mut(h)?;
    if target.len() == items.len() {
        target.copy_from_slice(&items);
    }
    Ok(this)
}

fn to_sorted(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = this_array(vm, this)?;
    let items = sorted_items(vm, h, args)?;
    Ok(new_array(vm, items))
}

fn at(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, len) = items_of(vm, this)?;
    let mut i = integer_arg(vm, arg(args, 0))?;
    if i < 0.0 {
        i += len as f64;
    }
    if i < 0.0 || i >= len as f64 {
        return Ok(Value::UNDEFINED);
    }
    Ok(item_at(vm, h, i as usize))
}

fn keys(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    items_of(vm, this)?;
    Ok(super::collections::make_list_iterator(vm, this, 0))
}

fn values(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    items_of(vm, this)?;
    Ok(super::collections::make_list_iterator(vm, this, 1))
}

fn entries(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    items_of(vm, this)?;
    Ok(super::collections::make_list_iterator(vm, this, 2))
}

/// `Array.from(source, mapFn)` for iterables and array-like objects.
fn array_from(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let source = arg(args, 0);
    let map_fn = arg(args, 1);
    if !map_fn.is_undefined() && matches!(vm.callable(map_fn), Callable::No) {
        return Err(RuntimeError::Type("map function is not a function"));
    }
    if source.is_undefined() || source.is_null() {
        return Err(RuntimeError::Type("source is not iterable"));
    }
    let iterator_key = Key::Symbol(vm.realm.iterator_symbol.heap_handle().unwrap());
    let is_iterable = source.as_string().is_some()
        || source.as_object().is_some() && !vm.get_value(source, iterator_key)?.is_undefined();
    let items: Vec<Value> = if is_iterable {
        vm.iterate(source)?
    } else if source.as_object().is_some() {
        let len = vm.get_value(source, Key::Name(vm.realm.length))?;
        let len = vm.to_number(len)?;
        let len = if len.is_nan() {
            0.0
        } else {
            number::trunc(len).max(0.0)
        };
        check_len(len as usize)?;
        let mut out = Vec::with_capacity(len as usize);
        for i in 0..len as usize {
            out.push(vm.get_value(source, Key::Index(i as u32))?);
        }
        out
    } else {
        Vec::new()
    };
    let out = new_array(vm, items);
    if map_fn.is_undefined() {
        return Ok(out);
    }
    let h = out.as_object().unwrap();
    let at = vm.pinned.len();
    vm.pinned.push(out);
    let len = vm.array_items_mut(h)?.len();
    let mut result = Ok(());
    for i in 0..len {
        let item = item_at(vm, h, i);
        match vm.call_value(map_fn, Value::UNDEFINED, &[item, Value::number(i as f64)]) {
            Ok(v) => {
                if let Ok(items) = vm.array_items_mut(h) {
                    items[i] = v;
                }
            }
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    vm.pinned.truncate(at);
    result?;
    Ok(out)
}
