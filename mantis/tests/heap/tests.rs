use super::*;
use alloc::vec;

#[test]
fn strings_are_utf16() {
    let mut heap = Heap::new();
    let v = heap.alloc_string("a\u{1F600}");
    let h = v.as_string().unwrap();
    assert_eq!(heap.string(h).len(), 3);
    assert_eq!(heap.string_lossy(h), "a\u{1F600}");
}

#[test]
fn interning_gives_one_handle() {
    let mut heap = Heap::new();
    let a = heap.intern("name");
    let b = heap.intern("name");
    let c = heap.intern("other");
    assert_eq!(a, b);
    assert_ne!(a, c);
}

#[test]
fn properties_and_prototype_chain() {
    let mut heap = Heap::new();
    let proto = heap.alloc_object(None);
    let child = heap.alloc_object(Some(proto));
    let x = heap.key("x");
    let y = heap.key("y");
    assert!(heap.set(proto, x, Value::int(1)));
    assert_eq!(heap.get_data(child, x), Some(Value::int(1)));
    assert!(heap.set(child, x, Value::int(2)));
    assert_eq!(heap.get_data(child, x), Some(Value::int(2)));
    assert_eq!(heap.get_data(proto, x), Some(Value::int(1)));
    assert_eq!(heap.get_data(child, y), None);
}

#[test]
fn read_only_and_delete() {
    let mut heap = Heap::new();
    let o = heap.alloc_object(None);
    let k = heap.key("k");
    heap.define(
        o,
        k,
        Property::Data {
            value: Value::int(1),
            flags: ENUMERABLE,
        },
    );
    assert!(!heap.set(o, k, Value::int(2)));
    assert!(!heap.delete(o, k));
    let j = heap.key("j");
    heap.set(o, j, Value::int(3));
    assert!(heap.delete(o, j));
    assert_eq!(heap.get_data(o, j), None);
    heap.object_mut(o).extensible = false;
    assert!(!heap.set(o, j, Value::int(4)));
}

#[test]
fn many_properties_use_the_index_and_keep_order() {
    let mut heap = Heap::new();
    let o = heap.alloc_object(None);
    let mut keys = Vec::new();
    for i in 0..40 {
        let k = heap.key(&alloc::format!("p{i}"));
        heap.set(o, k, Value::int(i));
        keys.push(k);
    }
    for (i, k) in keys.iter().enumerate() {
        assert_eq!(heap.get_data(o, *k), Some(Value::int(i as i32)));
    }
    assert!(heap.delete(o, keys[5]));
    assert_eq!(heap.get_data(o, keys[6]), Some(Value::int(6)));
    let order: Vec<_> = heap.object(o).own_keys().collect();
    assert_eq!(order.len(), 39);
    assert_eq!(order[5], keys[6]);
}

#[test]
fn collector_frees_unreachable_and_keeps_roots() {
    let mut heap = Heap::new();
    let keep = heap.alloc_object(None);
    let child = heap.alloc_object(None);
    let key = heap.key("child");
    heap.set(keep, key, Value::object(child));
    let garbage = heap.alloc_object(None);
    heap.alloc_string("temporary");
    let _ = garbage;
    heap.collect(&[Value::object(keep)]);
    // keep, child and the interned key survive.
    assert_eq!(heap.live_cells(), 3);
    assert_eq!(heap.get_data(keep, key), Some(Value::object(child)));
}

#[test]
fn collector_handles_cycles_and_reuses_slots() {
    let mut heap = Heap::new();
    let a = heap.alloc_object(None);
    let b = heap.alloc_object(None);
    let k = heap.key("other");
    heap.set(a, k, Value::object(b));
    heap.set(b, k, Value::object(a));
    heap.collect(&[]);
    assert_eq!(heap.live_cells(), 0);
    let again = heap.alloc_object(None);
    assert!(again.0 <= 2, "freed slots are reused");
    // The interned key was collected too and is recreated on demand.
    let k2 = heap.key("other");
    assert_eq!(
        heap.string_lossy(match k2 {
            PropertyKey::String(h) => h,
            _ => unreachable!(),
        }),
        "other"
    );
}

#[test]
fn arrays_keep_their_items_alive() {
    let mut heap = Heap::new();
    let s = heap.alloc_string("kept");
    let array = heap.alloc_array(None, vec![s, Value::int(1)]);
    heap.collect(&[Value::object(array)]);
    assert_eq!(heap.live_cells(), 2);
    assert_eq!(heap.string_lossy(s.as_string().unwrap()), "kept");
}

#[test]
fn deep_chain_does_not_overflow_the_stack() {
    let mut heap = Heap::new();
    let mut head = heap.alloc_object(None);
    let root = head;
    for _ in 0..100_000 {
        let next = heap.alloc_object(Some(head));
        head = next;
    }
    heap.collect(&[Value::object(head)]);
    assert_eq!(heap.live_cells(), 100_001);
    let _ = root;
}
