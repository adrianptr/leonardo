//! ArrayBuffer, the typed arrays and DataView.
//!
//! Typed arrays are windows of numbers over the bytes of an ArrayBuffer, which
//! is what drivers need to talk to hardware memory and what a renderer needs
//! for pixels. Elements are stored little endian.
//!
//! Most read only methods are shared with `Array.prototype`: they run on a
//! snapshot of the elements. The hot ones (element access, `fill`, `set`,
//! `subarray`, `slice`, `sort`) work on the bytes directly.

use super::*;
use crate::bigint::BigInt;
use crate::heap::{TypedData, TypedKind, ViewData};

/// The largest buffer a script can ask for, 1 GiB.
const MAX_BUFFER: f64 = 1_073_741_824.0;

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).copied().unwrap_or(Value::UNDEFINED)
}

/// Keeps `n` modulo 2 to the power of `bits`, the way integer typed arrays store numbers.
fn wrap(n: f64, bits: u32) -> u64 {
    if !n.is_finite() {
        return 0;
    }
    let modulus = (1u64 << bits) as f64;
    let mut r = number::trunc(n) % modulus;
    if r < 0.0 {
        r += modulus;
    }
    r as u64
}

/// Rounds half to even and limits to 0..=255, the rule of Uint8ClampedArray.
fn clamp_byte(n: f64) -> u8 {
    if n.is_nan() || n <= 0.0 {
        return 0;
    }
    if n >= 255.0 {
        return 255;
    }
    let floor = number::trunc(n);
    let diff = n - floor;
    let up = diff > 0.5 || (diff == 0.5 && (floor as u32) % 2 == 1);
    (if up { floor + 1.0 } else { floor }) as u8
}

fn encode(kind: TypedKind, n: f64, out: &mut [u8]) {
    match kind {
        TypedKind::Int8 | TypedKind::Uint8 => out[0] = wrap(n, 8) as u8,
        TypedKind::Uint8Clamped => out[0] = clamp_byte(n),
        TypedKind::Int16 | TypedKind::Uint16 => {
            out[..2].copy_from_slice(&(wrap(n, 16) as u16).to_le_bytes());
        }
        TypedKind::Int32 | TypedKind::Uint32 => {
            out[..4].copy_from_slice(&(wrap(n, 32) as u32).to_le_bytes());
        }
        TypedKind::Float32 => out[..4].copy_from_slice(&(n as f32).to_le_bytes()),
        TypedKind::Float64 => out[..8].copy_from_slice(&n.to_le_bytes()),
        // These take BigInt values, see `Vm::encode_value`.
        TypedKind::BigInt64 | TypedKind::BigUint64 => out[..8].fill(0),
    }
}

fn decode(kind: TypedKind, bytes: &[u8]) -> f64 {
    match kind {
        TypedKind::Int8 => f64::from(bytes[0] as i8),
        TypedKind::Uint8 | TypedKind::Uint8Clamped => f64::from(bytes[0]),
        TypedKind::Int16 => f64::from(i16::from_le_bytes([bytes[0], bytes[1]])),
        TypedKind::Uint16 => f64::from(u16::from_le_bytes([bytes[0], bytes[1]])),
        TypedKind::Int32 => f64::from(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        TypedKind::Uint32 => {
            f64::from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        }
        TypedKind::Float32 => {
            f64::from(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        }
        TypedKind::Float64 => f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]),
        TypedKind::BigInt64 | TypedKind::BigUint64 => 0.0,
    }
}

fn raw_u64(bytes: &[u8]) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&bytes[..8]);
    u64::from_le_bytes(raw)
}

impl Vm {
    /// The value an element of `kind` holds in `bytes`.
    fn decode_value(&mut self, kind: TypedKind, bytes: &[u8]) -> Value {
        match kind {
            TypedKind::BigInt64 => self
                .heap
                .alloc_bigint(BigInt::from_i64(raw_u64(bytes) as i64)),
            TypedKind::BigUint64 => self.heap.alloc_bigint(BigInt::from_u64(raw_u64(bytes))),
            _ => Value::number(decode(kind, bytes)),
        }
    }

    /// Turns a script value into the bytes of an element of `kind`.
    fn encode_value(&mut self, kind: TypedKind, value: Value, out: &mut [u8]) -> RResult<()> {
        if kind.is_big() {
            if value.is_number() {
                return Err(RuntimeError::Type("cannot convert a number to a BigInt"));
            }
            let big = self.coerce_bigint(value)?;
            let bits = big.as_int_n(64).to_i64().unwrap_or(0) as u64;
            out[..8].copy_from_slice(&bits.to_le_bytes());
        } else {
            let n = self.to_number(value)?;
            encode(kind, n, out);
        }
        Ok(())
    }

    fn buffer_bytes(&self, buffer: Handle) -> &[u8] {
        match &self.heap.object(buffer).kind {
            ObjectKind::Buffer(bytes) => bytes,
            _ => &[],
        }
    }

    fn buffer_bytes_mut(&mut self, buffer: Handle) -> &mut [u8] {
        match &mut self.heap.object_mut(buffer).kind {
            ObjectKind::Buffer(bytes) => bytes,
            _ => &mut [],
        }
    }

    /// The bytes a typed array covers, for hosts that move data to devices.
    pub fn host_bytes_mut(&mut self, value: Value) -> Option<&mut [u8]> {
        let t = self.typed_data(value.as_object()?)?;
        let end = t.offset + t.length * t.kind.size();
        self.buffer_bytes_mut(t.buffer).get_mut(t.offset..end)
    }

    /// Makes a Uint8Array holding a copy of `bytes`.
    pub fn host_uint8_array(&mut self, bytes: &[u8]) -> Option<Value> {
        let global = Value::object(self.realm.global);
        let ctor = self.get_property(global, "Uint8Array").ok()?;
        let proto = self.get_property(ctor, "prototype").ok()?.as_object();
        let h = self.new_typed(proto, TypedKind::Uint8, bytes.len());
        let t = self.typed_data(h)?;
        self.buffer_bytes_mut(t.buffer).copy_from_slice(bytes);
        Some(Value::object(h))
    }

    fn typed_data(&self, h: Handle) -> Option<TypedData> {
        match &self.heap.object(h).kind {
            ObjectKind::Typed(t) => Some(**t),
            _ => None,
        }
    }

    /// The element at `i` of a typed array, or `None` past its end.
    pub(super) fn typed_element(&mut self, h: Handle, i: usize) -> Option<Value> {
        let t = self.typed_data(h)?;
        if i >= t.length {
            return None;
        }
        let at = t.offset + i * t.kind.size();
        let mut raw = [0u8; 8];
        let size = t.kind.size();
        raw[..size].copy_from_slice(self.buffer_bytes(t.buffer).get(at..at + size)?);
        Some(self.decode_value(t.kind, &raw))
    }

    /// Stores a value in a typed array. Writes past the end are ignored.
    pub(super) fn typed_store(&mut self, h: Handle, i: usize, value: Value) -> RResult<()> {
        let Some(t) = self.typed_data(h) else {
            return Ok(());
        };
        let mut raw = [0u8; 8];
        self.encode_value(t.kind, value, &mut raw)?;
        if i < t.length {
            let at = t.offset + i * t.kind.size();
            let size = t.kind.size();
            if let Some(slot) = self.buffer_bytes_mut(t.buffer).get_mut(at..at + size) {
                slot.copy_from_slice(&raw[..size]);
            }
        }
        Ok(())
    }

    /// The elements of a typed array as text, for `String(array)`.
    pub(super) fn typed_texts(&self, h: Handle) -> Vec<String> {
        let Some(t) = self.typed_data(h) else {
            return Vec::new();
        };
        let size = t.kind.size();
        let bytes = self.buffer_bytes(t.buffer);
        (0..t.length)
            .filter_map(|i| {
                let at = t.offset + i * size;
                let b = bytes.get(at..at + size)?;
                Some(match t.kind {
                    TypedKind::BigInt64 => BigInt::from_i64(raw_u64(b) as i64).to_decimal(),
                    TypedKind::BigUint64 => BigInt::from_u64(raw_u64(b)).to_decimal(),
                    kind => number::to_string(decode(kind, b)),
                })
            })
            .collect()
    }

    /// All the elements of a typed array, empty for other objects.
    pub(super) fn typed_values(&mut self, h: Handle) -> Vec<Value> {
        let Some(t) = self.typed_data(h) else {
            return Vec::new();
        };
        let size = t.kind.size();
        let mut out = Vec::with_capacity(t.length);
        for i in 0..t.length {
            let at = t.offset + i * size;
            let mut raw = [0u8; 8];
            let Some(b) = self.buffer_bytes(t.buffer).get(at..at + size) else {
                continue;
            };
            raw[..size].copy_from_slice(b);
            out.push(self.decode_value(t.kind, &raw));
        }
        out
    }

    /// The prototype of ArrayBuffer, found through the global constructor.
    fn buffer_prototype(&mut self) -> Option<Handle> {
        let global = Value::object(self.realm.global);
        let ctor = self.get_property(global, "ArrayBuffer").ok()?;
        self.get_property(ctor, "prototype").ok()?.as_object()
    }

    fn new_buffer(&mut self, bytes: Vec<u8>) -> Handle {
        let proto = self.buffer_prototype();
        let h = self.heap.alloc_object(proto);
        self.heap.object_mut(h).kind = ObjectKind::Buffer(bytes);
        h
    }

    /// A new typed array over a fresh zeroed buffer.
    fn new_typed(&mut self, proto: Option<Handle>, kind: TypedKind, length: usize) -> Handle {
        let buffer = self.new_buffer(alloc::vec![0; length * kind.size()]);
        let h = self.heap.alloc_object(proto);
        self.heap.object_mut(h).kind = ObjectKind::Typed(Box::new(TypedData {
            kind,
            buffer,
            offset: 0,
            length,
        }));
        h
    }

    /// A typed array of the same kind and prototype as `like`, holding the values.
    fn typed_like(&mut self, like: Handle, values: &[Value]) -> RResult<Value> {
        let t = self
            .typed_data(like)
            .ok_or(RuntimeError::Type("receiver is not a typed array"))?;
        let proto = self.heap.object(like).proto;
        let h = self.new_typed(proto, t.kind, values.len());
        self.stack.push(Value::object(h));
        for (i, v) in values.iter().enumerate() {
            if let Err(e) = self.typed_store(h, i, *v) {
                self.stack.pop();
                return Err(e);
            }
        }
        self.stack.pop();
        Ok(Value::object(h))
    }
}

fn this_typed(vm: &Vm, this: Value) -> RResult<(Handle, TypedData)> {
    let h = this
        .as_object()
        .ok_or(RuntimeError::Type("receiver is not a typed array"))?;
    let t = vm
        .typed_data(h)
        .ok_or(RuntimeError::Type("receiver is not a typed array"))?;
    Ok((h, t))
}

/// Turns a relative index argument into a position between 0 and `len`.
fn relative(vm: &mut Vm, v: Value, len: usize, default: usize) -> RResult<usize> {
    if v.is_undefined() {
        return Ok(default);
    }
    let n = vm.to_number(v)?;
    let n = if n.is_nan() { 0.0 } else { number::trunc(n) };
    Ok(if n < 0.0 {
        (len as f64 + n).max(0.0) as usize
    } else {
        n.min(len as f64) as usize
    })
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

fn getter(vm: &mut Vm, target: Handle, name: &'static str, func: NativeFn) {
    let f = vm.native_with_data(name, func, [Value::UNDEFINED; 4]);
    let key = vm.heap.intern(name);
    vm.define_accessor(target, Key::Name(key), f, false);
    // Built in accessors are not enumerable.
    let pk = PropertyKey::String(key);
    vm.heap.define(
        target,
        pk,
        Property::Accessor {
            get: f,
            set: Value::UNDEFINED,
            flags: CONFIGURABLE,
        },
    );
}

fn link(vm: &mut Vm, ctor: Handle, proto: Handle) {
    vm.define_value(ctor, "prototype", Value::object(proto));
    vm.define_value(proto, "constructor", Value::object(ctor));
}

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    let op = vm.realm.object_prototype;

    // ArrayBuffer
    let buffer_proto = vm.heap.alloc_object(Some(op));
    let buffer_ctor = vm.define_native(global, "ArrayBuffer", buffer_constructor);
    link(vm, buffer_ctor, buffer_proto);
    getter(vm, buffer_proto, "byteLength", |vm, this, _| {
        let h = this
            .as_object()
            .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Buffer(_)))
            .ok_or(RuntimeError::Type("receiver is not an ArrayBuffer"))?;
        Ok(Value::number(vm.buffer_bytes(h).len() as f64))
    });
    vm.define_native(buffer_proto, "slice", buffer_slice);
    vm.define_native(buffer_ctor, "isView", |vm, _, a| {
        Ok(Value::bool(arg(a, 0).as_object().is_some_and(|h| {
            matches!(
                vm.heap.object(h).kind,
                ObjectKind::Typed(_) | ObjectKind::DataView(_)
            )
        })))
    });

    // The shared parent of the typed arrays
    let typed_proto = vm.heap.alloc_object(Some(op));
    let typed_ctor = vm.define_native(global, "TypedArray", |_, _, _| {
        Err(RuntimeError::Type(
            "TypedArray cannot be constructed directly",
        ))
    });
    link(vm, typed_ctor, typed_proto);
    // It is a parent, not a global name.
    let name = vm.heap.key("TypedArray");
    vm.heap.delete(global, name);
    vm.define_native(typed_ctor, "from", typed_from);
    vm.define_native(typed_ctor, "of", typed_of);
    vm.define_native(typed_ctor, "fromBase64", typed_from_base64);
    install_prototype(vm, typed_proto);

    for (index, kind) in TypedKind::ALL.into_iter().enumerate() {
        let proto = vm.heap.alloc_object(Some(typed_proto));
        let ctor_fn = vm.native_with_data(
            kind.name(),
            typed_constructor,
            [
                Value::number(index as f64),
                Value::UNDEFINED,
                Value::UNDEFINED,
                Value::UNDEFINED,
            ],
        );
        let ctor = ctor_fn.as_object().expect("constructor");
        vm.heap.object_mut(ctor).proto = Some(typed_ctor);
        vm.define_value(global, kind.name(), ctor_fn);
        link(vm, ctor, proto);
        vm.define_value(ctor, "BYTES_PER_ELEMENT", Value::number(kind.size() as f64));
        vm.define_value(
            proto,
            "BYTES_PER_ELEMENT",
            Value::number(kind.size() as f64),
        );
    }

    // DataView
    let view_proto = vm.heap.alloc_object(Some(op));
    let view_ctor = vm.define_native(global, "DataView", view_constructor);
    link(vm, view_ctor, view_proto);
    getter(vm, view_proto, "buffer", |vm, this, _| {
        Ok(Value::object(this_view(vm, this)?.buffer))
    });
    getter(vm, view_proto, "byteLength", |vm, this, _| {
        Ok(Value::number(this_view(vm, this)?.length as f64))
    });
    getter(vm, view_proto, "byteOffset", |vm, this, _| {
        Ok(Value::number(this_view(vm, this)?.offset as f64))
    });
    let accessors: [(&'static str, &'static str, TypedKind); 10] = [
        ("getInt8", "setInt8", TypedKind::Int8),
        ("getUint8", "setUint8", TypedKind::Uint8),
        ("getInt16", "setInt16", TypedKind::Int16),
        ("getUint16", "setUint16", TypedKind::Uint16),
        ("getInt32", "setInt32", TypedKind::Int32),
        ("getUint32", "setUint32", TypedKind::Uint32),
        ("getFloat32", "setFloat32", TypedKind::Float32),
        ("getFloat64", "setFloat64", TypedKind::Float64),
        ("getBigInt64", "setBigInt64", TypedKind::BigInt64),
        ("getBigUint64", "setBigUint64", TypedKind::BigUint64),
    ];
    for (get_name, set_name, kind) in accessors {
        let index = TypedKind::ALL.iter().position(|k| *k == kind).unwrap_or(0) as f64;
        let data = [
            Value::number(index),
            Value::UNDEFINED,
            Value::UNDEFINED,
            Value::UNDEFINED,
        ];
        let get = vm.native_with_data(get_name, view_get, data);
        let set = vm.native_with_data(set_name, view_set, data);
        vm.define_value(view_proto, get_name, get);
        vm.define_value(view_proto, set_name, set);
    }
}

fn kind_of_callee(vm: &Vm) -> TypedKind {
    let index = vm.native_data()[0].as_number().unwrap_or(1.0) as usize;
    TypedKind::ALL[index.min(TypedKind::ALL.len() - 1)]
}

fn size_argument(vm: &mut Vm, v: Value, what: &'static str) -> RResult<usize> {
    let n = vm.to_number(v)?;
    let n = if n.is_nan() { 0.0 } else { number::trunc(n) };
    if !(0.0..=MAX_BUFFER).contains(&n) {
        return Err(RuntimeError::Range(what));
    }
    Ok(n as usize)
}

fn buffer_constructor(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let fresh = this
        .as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Ordinary))
        .ok_or(RuntimeError::Type(
            "ArrayBuffer constructor cannot be invoked without new",
        ))?;
    let len = size_argument(vm, arg(args, 0), "invalid array buffer length")?;
    vm.heap.object_mut(fresh).kind = ObjectKind::Buffer(alloc::vec![0; len]);
    Ok(this)
}

fn buffer_slice(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = this
        .as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Buffer(_)))
        .ok_or(RuntimeError::Type("receiver is not an ArrayBuffer"))?;
    let len = vm.buffer_bytes(h).len();
    let start = relative(vm, arg(args, 0), len, 0)?;
    let end = relative(vm, arg(args, 1), len, len)?;
    let part = if start < end {
        vm.buffer_bytes(h)[start..end].to_vec()
    } else {
        Vec::new()
    };
    Ok(Value::object(vm.new_buffer(part)))
}

fn typed_constructor(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let kind = kind_of_callee(vm);
    let fresh = this
        .as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Ordinary))
        .ok_or(RuntimeError::Type(
            "typed array constructor cannot be invoked without new",
        ))?;
    let first = arg(args, 0);
    let data = if let Some(source) = first.as_object() {
        match &vm.heap.object(source).kind {
            ObjectKind::Buffer(bytes) => {
                let total = bytes.len();
                let offset = size_argument(vm, arg(args, 1), "invalid offset")?;
                if offset % kind.size() != 0 {
                    return Err(RuntimeError::Range(
                        "start offset must be a multiple of the element size",
                    ));
                }
                if offset > total {
                    return Err(RuntimeError::Range("offset is outside the buffer"));
                }
                let length = if arg(args, 2).is_undefined() {
                    if (total - offset) % kind.size() != 0 {
                        return Err(RuntimeError::Range(
                            "buffer length must be a multiple of the element size",
                        ));
                    }
                    (total - offset) / kind.size()
                } else {
                    size_argument(vm, arg(args, 2), "invalid typed array length")?
                };
                if offset + length * kind.size() > total {
                    return Err(RuntimeError::Range("typed array is outside the buffer"));
                }
                TypedData {
                    kind,
                    buffer: source,
                    offset,
                    length,
                }
            }
            _ => {
                let values = vm.iterate(first)?;
                vm.pinned.extend(values.iter().copied());
                let buffer = vm.new_buffer(alloc::vec![0; values.len() * kind.size()]);
                vm.heap.object_mut(fresh).kind = ObjectKind::Typed(Box::new(TypedData {
                    kind,
                    buffer,
                    offset: 0,
                    length: values.len(),
                }));
                let mut result = Ok(());
                for (i, v) in values.iter().enumerate() {
                    result = vm.typed_store(fresh, i, *v);
                    if result.is_err() {
                        break;
                    }
                }
                let keep = vm.pinned.len() - values.len();
                vm.pinned.truncate(keep);
                result?;
                return Ok(this);
            }
        }
    } else {
        let length = if first.is_undefined() {
            0
        } else {
            size_argument(vm, first, "invalid typed array length")?
        };
        let buffer = vm.new_buffer(alloc::vec![0; length * kind.size()]);
        TypedData {
            kind,
            buffer,
            offset: 0,
            length,
        }
    };
    vm.heap.object_mut(fresh).kind = ObjectKind::Typed(Box::new(data));
    Ok(this)
}

/// The kind of the built in constructor behind `ctor`, which may be a subclass.
fn kind_of_constructor(vm: &Vm, ctor: Value) -> Option<TypedKind> {
    let mut current = ctor.as_object();
    while let Some(h) = current {
        if let ObjectKind::Native(n) = &vm.heap.object(h).kind {
            if let Some(i) = n.data[0].as_number() {
                return TypedKind::ALL.get(i as usize).copied();
            }
        }
        current = vm.heap.object(h).proto;
    }
    None
}

fn build_from(vm: &mut Vm, ctor: Value, values: &[Value]) -> RResult<Value> {
    let kind = kind_of_constructor(vm, ctor).ok_or(RuntimeError::Type(
        "receiver is not a typed array constructor",
    ))?;
    let proto = vm
        .get_property(ctor, "prototype")
        .ok()
        .and_then(|p| p.as_object());
    let h = vm.new_typed(proto, kind, values.len());
    vm.stack.push(Value::object(h));
    let mut result = Ok(());
    for (i, v) in values.iter().enumerate() {
        result = vm.typed_store(h, i, *v);
        if result.is_err() {
            break;
        }
    }
    vm.stack.pop();
    result?;
    Ok(Value::object(h))
}

fn typed_from(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let mut values = vm.iterate(arg(args, 0))?;
    let map = arg(args, 1);
    if !map.is_undefined() {
        vm.pinned.extend(values.iter().copied());
        let base = vm.pinned.len() - values.len();
        let mut mapped = Vec::with_capacity(values.len());
        for (i, v) in values.iter().enumerate() {
            match vm.call_value(map, arg(args, 2), &[*v, Value::number(i as f64)]) {
                Ok(m) => {
                    vm.pinned.push(m);
                    mapped.push(m);
                }
                Err(e) => {
                    vm.pinned.truncate(base);
                    return Err(e);
                }
            }
        }
        let result = build_from(vm, this, &mapped);
        vm.pinned.truncate(base);
        return result;
    }
    vm.pinned.extend(values.iter().copied());
    let base = vm.pinned.len() - values.len();
    let result = build_from(vm, this, &values);
    vm.pinned.truncate(base);
    values.clear();
    result
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(char::from(BASE64[(n >> 18) as usize & 63]));
        out.push(char::from(BASE64[(n >> 12) as usize & 63]));
        out.push(if chunk.len() > 1 {
            char::from(BASE64[(n >> 6) as usize & 63])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(BASE64[n as usize & 63])
        } else {
            '='
        });
    }
    out
}

/// Reads standard base64 with or without the padding, spaces and line breaks are skipped.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut bits = 0u32;
    let mut count = 0;
    let mut padding = 0;
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                padding += 1;
                continue;
            }
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            _ => return None,
        };
        if padding > 0 {
            return None;
        }
        bits = (bits << 6) | u32::from(value);
        count += 1;
        if count == 4 {
            out.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
            bits = 0;
            count = 0;
        }
    }
    match count {
        0 => {}
        2 => out.push((bits >> 4) as u8),
        3 => out.extend_from_slice(&[(bits >> 10) as u8, (bits >> 2) as u8]),
        _ => return None,
    }
    Some(out)
}

fn typed_to_base64(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let t = this_typed(vm, this)?.1;
    if t.kind != TypedKind::Uint8 {
        return Err(RuntimeError::Type("toBase64 needs a Uint8Array"));
    }
    let end = t.offset + t.length;
    let text = base64_encode(&vm.buffer_bytes(t.buffer)[t.offset..end]);
    Ok(vm.heap.alloc_string(&text))
}

fn typed_from_base64(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let source = arg(args, 0);
    if source.as_string().is_none() {
        return Err(RuntimeError::Type("fromBase64 needs a string"));
    }
    let text = vm.display(source);
    let bytes = base64_decode(&text).ok_or(RuntimeError::Type("invalid base64 text"))?;
    vm.host_uint8_array(&bytes)
        .ok_or(RuntimeError::Internal("no Uint8Array"))
}

fn typed_of(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    build_from(vm, this, args)
}

/// An array holding the elements, for the methods shared with arrays.
fn snapshot(vm: &mut Vm, h: Handle) -> Value {
    let values = vm.typed_values(h);
    Value::object(vm.heap.alloc_array(Some(vm.realm.array_prototype), values))
}

/// Runs `Array.prototype[name]` on a snapshot of the typed array. `result`
/// says what to do with the outcome: return it as it is, return a typed array
/// built from the resulting array, or write the changed snapshot back.
#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    Plain,
    Typed,
    WriteBack,
}

fn delegate(
    vm: &mut Vm,
    name: &str,
    this: Value,
    args: &[Value],
    outcome: Outcome,
) -> RResult<Value> {
    let (h, _) = this_typed(vm, this)?;
    let array = snapshot(vm, h);
    let ap = Value::object(vm.realm.array_prototype);
    let function = vm
        .get_property(ap, name)
        .map_err(|_| RuntimeError::Internal("missing array method"))?;
    let base = vm.pinned.len();
    vm.pinned.push(array);
    vm.pinned.push(this);
    let result = vm.call_value(function, array, args);
    let result = result.and_then(|r| match outcome {
        Outcome::Plain => Ok(r),
        Outcome::Typed => {
            let items = vm.array_items_of(r)?;
            vm.typed_like(h, &items)
        }
        Outcome::WriteBack => {
            let items = vm.array_items_of(array)?;
            for (i, v) in items.iter().enumerate() {
                vm.typed_store(h, i, *v)?;
            }
            Ok(this)
        }
    });
    vm.pinned.truncate(base);
    result
}

fn install_prototype(vm: &mut Vm, proto: Handle) {
    getter(vm, proto, "buffer", |vm, this, _| {
        Ok(Value::object(this_typed(vm, this)?.1.buffer))
    });
    getter(vm, proto, "byteLength", |vm, this, _| {
        let t = this_typed(vm, this)?.1;
        Ok(Value::number((t.length * t.kind.size()) as f64))
    });
    getter(vm, proto, "byteOffset", |vm, this, _| {
        Ok(Value::number(this_typed(vm, this)?.1.offset as f64))
    });
    getter(vm, proto, "length", |vm, this, _| {
        Ok(Value::number(this_typed(vm, this)?.1.length as f64))
    });
    vm.define_native(proto, "toBase64", typed_to_base64);
    vm.define_native(proto, "set", typed_set);
    vm.define_native(proto, "subarray", typed_subarray);
    vm.define_native(proto, "slice", typed_slice);
    vm.define_native(proto, "fill", typed_fill);
    vm.define_native(proto, "sort", typed_sort);

    // Methods that only read, run on a snapshot.
    type Plain = (&'static str, NativeFn);
    let plain: [Plain; 15] = [
        ("indexOf", |vm, t, a| {
            delegate(vm, "indexOf", t, a, Outcome::Plain)
        }),
        ("lastIndexOf", |vm, t, a| {
            delegate(vm, "lastIndexOf", t, a, Outcome::Plain)
        }),
        ("includes", |vm, t, a| {
            delegate(vm, "includes", t, a, Outcome::Plain)
        }),
        ("find", |vm, t, a| {
            delegate(vm, "find", t, a, Outcome::Plain)
        }),
        ("findIndex", |vm, t, a| {
            delegate(vm, "findIndex", t, a, Outcome::Plain)
        }),
        ("findLast", |vm, t, a| {
            delegate(vm, "findLast", t, a, Outcome::Plain)
        }),
        ("findLastIndex", |vm, t, a| {
            delegate(vm, "findLastIndex", t, a, Outcome::Plain)
        }),
        ("forEach", |vm, t, a| {
            delegate(vm, "forEach", t, a, Outcome::Plain)
        }),
        ("reduce", |vm, t, a| {
            delegate(vm, "reduce", t, a, Outcome::Plain)
        }),
        ("reduceRight", |vm, t, a| {
            delegate(vm, "reduceRight", t, a, Outcome::Plain)
        }),
        ("some", |vm, t, a| {
            delegate(vm, "some", t, a, Outcome::Plain)
        }),
        ("every", |vm, t, a| {
            delegate(vm, "every", t, a, Outcome::Plain)
        }),
        ("at", |vm, t, a| delegate(vm, "at", t, a, Outcome::Plain)),
        ("join", |vm, t, a| {
            delegate(vm, "join", t, a, Outcome::Plain)
        }),
        ("toString", |vm, t, _| {
            delegate(vm, "join", t, &[], Outcome::Plain)
        }),
    ];
    for (name, func) in plain {
        vm.define_native(proto, name, func);
    }
    // Methods that give a new typed array.
    let typed: [Plain; 3] = [
        ("map", |vm, t, a| delegate(vm, "map", t, a, Outcome::Typed)),
        ("filter", |vm, t, a| {
            delegate(vm, "filter", t, a, Outcome::Typed)
        }),
        ("toReversed", |vm, t, a| {
            delegate(vm, "toReversed", t, a, Outcome::Typed)
        }),
    ];
    for (name, func) in typed {
        vm.define_native(proto, name, func);
    }
    // Methods that change the elements.
    let mutate: [Plain; 2] = [
        ("reverse", |vm, t, a| {
            delegate(vm, "reverse", t, a, Outcome::WriteBack)
        }),
        ("copyWithin", |vm, t, a| {
            delegate(vm, "copyWithin", t, a, Outcome::WriteBack)
        }),
    ];
    for (name, func) in mutate {
        vm.define_native(proto, name, func);
    }
    vm.define_native(proto, "toSorted", |vm, this, args| {
        let (h, t) = this_typed(vm, this)?;
        let copy = vm.new_typed(vm.heap.object(h).proto, t.kind, t.length);
        let bytes =
            vm.buffer_bytes(t.buffer)[t.offset..t.offset + t.length * t.kind.size()].to_vec();
        let target = vm.typed_data(copy).map(|d| d.buffer).expect("typed");
        vm.buffer_bytes_mut(target).copy_from_slice(&bytes);
        typed_sort(vm, Value::object(copy), args)
    });

    // Iteration works on a snapshot too.
    vm.define_native(proto, "keys", |vm, this, _| {
        let (h, _) = this_typed(vm, this)?;
        let array = snapshot(vm, h);
        Ok(super::collections::make_list_iterator(vm, array, 0))
    });
    vm.define_native(proto, "entries", |vm, this, _| {
        let (h, _) = this_typed(vm, this)?;
        let array = snapshot(vm, h);
        Ok(super::collections::make_list_iterator(vm, array, 2))
    });
    let values = vm.define_native(proto, "values", |vm, this, _| {
        let (h, _) = this_typed(vm, this)?;
        let array = snapshot(vm, h);
        Ok(super::collections::make_list_iterator(vm, array, 1))
    });
    define_symbol_method(vm, proto, Value::object(values));
}

fn typed_fill(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, t) = this_typed(vm, this)?;
    let mut cell = [0u8; 8];
    vm.encode_value(t.kind, arg(args, 0), &mut cell)?;
    let start = relative(vm, arg(args, 1), t.length, 0)?;
    let end = relative(vm, arg(args, 2), t.length, t.length)?;
    if start < end {
        let size = t.kind.size();
        let from = t.offset + start * size;
        let to = t.offset + end * size;
        let _ = h;
        if let Some(bytes) = vm.buffer_bytes_mut(t.buffer).get_mut(from..to) {
            if size == 1 {
                bytes.fill(cell[0]);
            } else {
                for chunk in bytes.chunks_exact_mut(size) {
                    chunk.copy_from_slice(&cell[..size]);
                }
            }
        }
    }
    Ok(this)
}

fn typed_set(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, t) = this_typed(vm, this)?;
    let offset = size_argument(vm, arg(args, 1), "offset is out of bounds")?;
    let source = arg(args, 0);
    let values = vm.iterate(source)?;
    if offset + values.len() > t.length {
        return Err(RuntimeError::Range("source is too large"));
    }
    let base = vm.pinned.len();
    vm.pinned.extend(values.iter().copied());
    let mut result = Ok(());
    for (i, v) in values.iter().enumerate() {
        result = vm.typed_store(h, offset + i, *v);
        if result.is_err() {
            break;
        }
    }
    vm.pinned.truncate(base);
    result?;
    Ok(Value::UNDEFINED)
}

fn typed_subarray(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, t) = this_typed(vm, this)?;
    let start = relative(vm, arg(args, 0), t.length, 0)?;
    let end = relative(vm, arg(args, 1), t.length, t.length)?;
    let length = end.saturating_sub(start);
    let proto = vm.heap.object(h).proto;
    let view = vm.heap.alloc_object(proto);
    vm.heap.object_mut(view).kind = ObjectKind::Typed(Box::new(TypedData {
        kind: t.kind,
        buffer: t.buffer,
        offset: t.offset + start * t.kind.size(),
        length,
    }));
    Ok(Value::object(view))
}

fn typed_slice(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, t) = this_typed(vm, this)?;
    let start = relative(vm, arg(args, 0), t.length, 0)?;
    let end = relative(vm, arg(args, 1), t.length, t.length)?;
    let length = end.saturating_sub(start);
    let size = t.kind.size();
    let from = t.offset + start * size;
    let bytes = vm.buffer_bytes(t.buffer)[from..from + length * size].to_vec();
    let proto = vm.heap.object(h).proto;
    let buffer = vm.new_buffer(bytes);
    let copy = vm.heap.alloc_object(proto);
    vm.heap.object_mut(copy).kind = ObjectKind::Typed(Box::new(TypedData {
        kind: t.kind,
        buffer,
        offset: 0,
        length,
    }));
    Ok(Value::object(copy))
}

/// Sorts numerically unless a comparison function is given.
fn typed_sort(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (h, t) = this_typed(vm, this)?;
    let compare = arg(args, 0);
    if !compare.is_undefined() {
        return delegate(vm, "sort", this, args, Outcome::WriteBack);
    }
    if t.kind.is_big() {
        let size = t.kind.size();
        let signed = t.kind == TypedKind::BigInt64;
        let bytes = vm.buffer_bytes_mut(t.buffer);
        let mut words: Vec<u64> = (0..t.length)
            .map(|i| raw_u64(&bytes[t.offset + i * size..]))
            .collect();
        if signed {
            words.sort_by_key(|w| *w as i64);
        } else {
            words.sort_unstable();
        }
        for (i, w) in words.iter().enumerate() {
            let at = t.offset + i * size;
            bytes[at..at + size].copy_from_slice(&w.to_le_bytes());
        }
        return Ok(this);
    }
    let mut numbers: Vec<f64> = vm
        .typed_values(h)
        .iter()
        .map(|v| v.as_number().unwrap_or(0.0))
        .collect();
    numbers.sort_by(|a, b| match (a.is_nan(), b.is_nan()) {
        (true, true) => core::cmp::Ordering::Equal,
        (true, false) => core::cmp::Ordering::Greater,
        (false, true) => core::cmp::Ordering::Less,
        _ => a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal),
    });
    let size = t.kind.size();
    let bytes = vm.buffer_bytes_mut(t.buffer);
    for (i, n) in numbers.iter().enumerate() {
        let at = t.offset + i * size;
        encode(t.kind, *n, &mut bytes[at..at + size]);
    }
    Ok(this)
}

// DataView

fn this_view(vm: &Vm, this: Value) -> RResult<ViewData> {
    match this.as_object().map(|h| &vm.heap.object(h).kind) {
        Some(ObjectKind::DataView(v)) => Ok(**v),
        _ => Err(RuntimeError::Type("receiver is not a DataView")),
    }
}

fn view_constructor(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let fresh = this
        .as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Ordinary))
        .ok_or(RuntimeError::Type(
            "DataView constructor cannot be invoked without new",
        ))?;
    let buffer = arg(args, 0)
        .as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Buffer(_)))
        .ok_or(RuntimeError::Type("DataView needs an ArrayBuffer"))?;
    let total = vm.buffer_bytes(buffer).len();
    let offset = size_argument(vm, arg(args, 1), "invalid offset")?;
    if offset > total {
        return Err(RuntimeError::Range("offset is outside the buffer"));
    }
    let length = if arg(args, 2).is_undefined() {
        total - offset
    } else {
        size_argument(vm, arg(args, 2), "invalid length")?
    };
    if offset + length > total {
        return Err(RuntimeError::Range("view is outside the buffer"));
    }
    vm.heap.object_mut(fresh).kind = ObjectKind::DataView(Box::new(ViewData {
        buffer,
        offset,
        length,
    }));
    Ok(this)
}

fn view_get(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let kind = kind_of_callee(vm);
    let view = this_view(vm, this)?;
    let at = size_argument(vm, arg(args, 0), "offset is outside the view")?;
    let size = kind.size();
    if at + size > view.length {
        return Err(RuntimeError::Range("offset is outside the view"));
    }
    let little = vm.to_boolean(arg(args, 1));
    let from = view.offset + at;
    let mut raw = [0u8; 8];
    raw[..size].copy_from_slice(&vm.buffer_bytes(view.buffer)[from..from + size]);
    if !little {
        raw[..size].reverse();
    }
    Ok(vm.decode_value(kind, &raw))
}

fn view_set(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let kind = kind_of_callee(vm);
    let view = this_view(vm, this)?;
    let at = size_argument(vm, arg(args, 0), "offset is outside the view")?;
    let mut raw = [0u8; 8];
    vm.encode_value(kind, arg(args, 1), &mut raw)?;
    let size = kind.size();
    if at + size > view.length {
        return Err(RuntimeError::Range("offset is outside the view"));
    }
    let little = vm.to_boolean(arg(args, 2));
    if !little {
        raw[..size].reverse();
    }
    let from = view.offset + at;
    vm.buffer_bytes_mut(view.buffer)[from..from + size].copy_from_slice(&raw[..size]);
    Ok(Value::UNDEFINED)
}

#[cfg(test)]
mod base64_tests {
    use super::*;

    #[test]
    fn base64_round_trip() {
        for text in ["", "f", "fo", "foo", "foob", "fooba", "foobar"] {
            let encoded = base64_encode(text.as_bytes());
            assert_eq!(base64_decode(&encoded).as_deref(), Some(text.as_bytes()));
        }
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_decode("Zm8").as_deref(), Some(&b"fo"[..]));
        assert_eq!(base64_decode("Zm 9v\nYg==").as_deref(), Some(&b"foob"[..]));
        assert_eq!(base64_decode("Zm9v!"), None);
        assert_eq!(base64_decode("Z"), None);
    }

    #[test]
    fn base64_from_scripts() {
        let mut vm = Vm::new();
        let v = vm
            .eval(
                "const a = new Uint8Array([1, 2, 3, 250]); const t = a.toBase64();\
                 t + ',' + Uint8Array.fromBase64(t).join() + ',' + a.subarray(1, 3).toBase64()",
            )
            .expect("script runs");
        assert_eq!(vm.display(v), "AQID+g==,1,2,3,250,AgM=");
        assert!(vm.eval("Uint8Array.fromBase64('***')").is_err());
        assert!(vm.eval("new Int8Array(2).toBase64()").is_err());
    }
}
