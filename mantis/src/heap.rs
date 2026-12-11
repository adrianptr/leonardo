//! The garbage collected heap: strings, symbols and objects.
//!
//! Cells live in a slot vector and are addressed by [`Handle`]. A mark and
//! sweep collector frees every cell that cannot be reached from the roots
//! given by the caller. Marking uses an explicit work list, so deeply nested
//! object graphs never overflow the native stack.

use crate::bytecode::Proto;
use crate::value::{Handle, Value};
use crate::vm::{RuntimeError, Vm};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

/// A JavaScript string, stored as UTF-16 code units as the language requires.
pub type JsString = Vec<u16>;

/// A property key. Strings used as keys are interned, so keys compare by handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PropertyKey {
    String(Handle),
    Symbol(Handle),
}

pub const WRITABLE: u8 = 1;
pub const ENUMERABLE: u8 = 2;
pub const CONFIGURABLE: u8 = 4;
/// Flags of a property created by plain assignment.
pub const DEFAULT_FLAGS: u8 = WRITABLE | ENUMERABLE | CONFIGURABLE;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Property {
    Data { value: Value, flags: u8 },
    Accessor { get: Value, set: Value, flags: u8 },
}

/// The internal kind of an object.
/// The data of a function object.
#[derive(Debug, Clone)]
pub struct FunctionData {
    pub proto: Rc<Proto>,
    /// Handles of the boxes holding the captured variables.
    pub upvalues: Vec<Handle>,
    /// The `this` value fixed at creation, for arrow functions.
    pub this: Option<Value>,
    /// The object whose prototype `super` refers to, for methods.
    pub home: Option<Handle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeneratorState {
    SuspendedStart,
    SuspendedYield,
    Running,
    Done,
}

/// A suspended generator frame: its registers and where to continue.
#[derive(Debug, Clone)]
pub struct GeneratorData {
    pub closure: Handle,
    pub regs: Vec<Value>,
    pub pc: usize,
    /// Register that receives the value passed to `next`.
    pub resume_dst: u16,
    pub state: GeneratorState,
    /// The promise of an async function that this generator drives.
    pub promise: Option<Handle>,
    /// The request queue of an async generator.
    pub async_gen: Option<Box<AsyncGen>>,
}

/// A call to `next`, `return` or `throw` on an async generator that waits its turn.
#[derive(Debug, Clone, Copy)]
pub struct AsyncRequest {
    /// 0 for next, 1 for return, 2 for throw.
    pub mode: u8,
    pub value: Value,
    pub promise: Handle,
}

#[derive(Debug, Clone, Default)]
pub struct AsyncGen {
    pub queue: Vec<AsyncRequest>,
    /// The body is running or waiting for an awaited value.
    pub busy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

/// What to do when a promise settles.
#[derive(Debug, Clone, Copy)]
pub struct Reaction {
    pub on_fulfilled: Value,
    pub on_rejected: Value,
    /// The promise that `then` returned, settled with the outcome of the handler.
    pub derived: Option<Handle>,
}

#[derive(Debug, Clone)]
pub struct PromiseData {
    pub state: PromiseState,
    pub value: Value,
    pub reactions: Vec<Reaction>,
    /// A reaction was attached, so a rejection is not reported as unhandled.
    pub handled: bool,
}

/// A function implemented in Rust: `(machine, this, arguments)`.
pub type NativeFn = fn(&mut Vm, Value, &[Value]) -> Result<Value, RuntimeError>;

#[derive(Clone)]
pub struct NativeFunction {
    pub name: &'static str,
    pub func: NativeFn,
    /// Values that a native created at run time carries, such as the promise a
    /// resolving function belongs to. Read through `Vm::native_data`.
    pub data: [Value; 4],
}

impl NativeFunction {
    pub fn new(name: &'static str, func: NativeFn) -> NativeFunction {
        NativeFunction {
            name,
            func,
            data: [Value::UNDEFINED; 4],
        }
    }
}

impl core::fmt::Debug for NativeFunction {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "NativeFunction({})", self.name)
    }
}

#[derive(Debug, Clone)]
pub enum ObjectKind {
    Ordinary,
    Array(Vec<Value>),
    Function(Box<FunctionData>),
    Native(Box<NativeFunction>),
    Generator(Box<GeneratorData>),
    Promise(Box<PromiseData>),
    /// A regular expression.
    RegExp(Box<RegExpData>),
    /// A Number, String or Boolean object holding its primitive value.
    Wrapper(Value),
    /// An iterator over an array or a string.
    ListIter(Box<ListIter>),
    /// A Date holding its time value in milliseconds.
    Date(f64),
    /// A Map, Set, WeakMap or WeakSet.
    Collection(Box<CollectionData>),
    /// An iterator over a collection.
    CollectionIter(Box<CollectionIter>),
    /// The bytes of an ArrayBuffer.
    Buffer(Vec<u8>),
    /// A typed array, a window of numbers over a buffer.
    Typed(Box<TypedData>),
    /// A DataView, a window of bytes over a buffer.
    DataView(Box<ViewData>),
    /// A Proxy of an object. Proxies of functions are native functions instead.
    Proxy(Box<ProxyData>),
}

/// The target and handler of a Proxy, both `None` once it was revoked.
#[derive(Debug, Clone, Copy)]
pub struct ProxyData {
    pub target: Option<Handle>,
    pub handler: Option<Handle>,
}

/// The element type of a typed array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypedKind {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

impl TypedKind {
    pub const ALL: [TypedKind; 11] = [
        TypedKind::Int8,
        TypedKind::Uint8,
        TypedKind::Uint8Clamped,
        TypedKind::Int16,
        TypedKind::Uint16,
        TypedKind::Int32,
        TypedKind::Uint32,
        TypedKind::Float32,
        TypedKind::Float64,
        TypedKind::BigInt64,
        TypedKind::BigUint64,
    ];

    /// Bytes per element.
    pub fn size(self) -> usize {
        match self {
            TypedKind::Int8 | TypedKind::Uint8 | TypedKind::Uint8Clamped => 1,
            TypedKind::Int16 | TypedKind::Uint16 => 2,
            TypedKind::Int32 | TypedKind::Uint32 | TypedKind::Float32 => 4,
            TypedKind::Float64 | TypedKind::BigInt64 | TypedKind::BigUint64 => 8,
        }
    }

    /// Elements are BigInt values instead of numbers.
    pub fn is_big(self) -> bool {
        matches!(self, TypedKind::BigInt64 | TypedKind::BigUint64)
    }

    pub fn name(self) -> &'static str {
        match self {
            TypedKind::Int8 => "Int8Array",
            TypedKind::Uint8 => "Uint8Array",
            TypedKind::Uint8Clamped => "Uint8ClampedArray",
            TypedKind::Int16 => "Int16Array",
            TypedKind::Uint16 => "Uint16Array",
            TypedKind::Int32 => "Int32Array",
            TypedKind::Uint32 => "Uint32Array",
            TypedKind::Float32 => "Float32Array",
            TypedKind::Float64 => "Float64Array",
            TypedKind::BigInt64 => "BigInt64Array",
            TypedKind::BigUint64 => "BigUint64Array",
        }
    }
}

/// A typed array. `offset` is in bytes and `length` in elements.
#[derive(Debug, Clone, Copy)]
pub struct TypedData {
    pub kind: TypedKind,
    pub buffer: Handle,
    pub offset: usize,
    pub length: usize,
}

/// A DataView, with `offset` and `length` in bytes.
#[derive(Debug, Clone, Copy)]
pub struct ViewData {
    pub buffer: Handle,
    pub offset: usize,
    pub length: usize,
}

/// The compiled form of a regular expression and the text it came from.
#[derive(Debug, Clone)]
pub struct RegExpData {
    pub regex: Rc<crate::regex::Regex>,
    pub source: JsString,
    pub flags: String,
}

/// How a collection compares keys (SameValueZero). Strings compare by content.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum MapKey {
    Num(u64),
    Str(JsString),
    Id(u64),
    Big(String),
}

/// Entries in insertion order. Deleted entries leave a hole so iterators keep
/// their position, holes are squeezed out when new keys are added.
#[derive(Debug, Clone)]
pub struct CollectionData {
    pub weak: bool,
    pub is_set: bool,
    pub entries: Vec<Option<(Value, Value)>>,
    pub index: BTreeMap<MapKey, usize>,
    /// Bumped whenever the holes are squeezed out, which ends live iterators.
    pub epoch: u32,
}

impl CollectionData {
    pub fn new(weak: bool, is_set: bool) -> CollectionData {
        CollectionData {
            weak,
            is_set,
            entries: Vec::new(),
            index: BTreeMap::new(),
            epoch: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn get(&self, key: &MapKey) -> Option<(Value, Value)> {
        self.index.get(key).and_then(|i| self.entries[*i])
    }

    pub fn insert(&mut self, key: MapKey, k: Value, v: Value) {
        if let Some(i) = self.index.get(&key) {
            self.entries[*i] = Some((k, v));
            return;
        }
        if self.entries.len() > 16 && self.entries.len() > 2 * self.index.len() {
            self.squeeze();
        }
        self.index.insert(key, self.entries.len());
        self.entries.push(Some((k, v)));
    }

    pub fn remove(&mut self, key: &MapKey) -> bool {
        match self.index.remove(key) {
            Some(i) => {
                self.entries[i] = None;
                true
            }
            None => false,
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.index.clear();
        self.epoch = self.epoch.wrapping_add(1);
    }

    fn squeeze(&mut self) {
        let mut remap = alloc::vec![0usize; self.entries.len()];
        let mut next = 0;
        for i in 0..self.entries.len() {
            if self.entries[i].is_some() {
                self.entries.swap(next, i);
                remap[i] = next;
                next += 1;
            }
        }
        self.entries.truncate(next);
        for slot in self.index.values_mut() {
            *slot = remap[*slot];
        }
        self.epoch = self.epoch.wrapping_add(1);
    }
}

/// Iterates an array by index or a string by code point.
#[derive(Debug, Clone, Copy)]
pub struct ListIter {
    pub source: Value,
    pub pos: usize,
    /// 0 keys, 1 values, 2 entries.
    pub part: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct CollectionIter {
    pub collection: Handle,
    pub epoch: u32,
    pub pos: usize,
    /// 0 keys, 1 values, 2 entries.
    pub part: u8,
}

/// Objects with more own properties than this get a lookup index.
const INDEX_THRESHOLD: usize = 8;

#[derive(Debug, Clone)]
pub struct Object {
    pub proto: Option<Handle>,
    pub kind: ObjectKind,
    pub extensible: bool,
    /// Set by `Object.freeze`, which also covers the elements of an array.
    pub frozen: bool,
    entries: Vec<(PropertyKey, Property)>,
    // Boxed on purpose: most objects have no index, and this keeps every cell small.
    #[allow(clippy::box_collection)]
    index: Option<Box<BTreeMap<PropertyKey, usize>>>,
}

impl Object {
    fn new(proto: Option<Handle>, kind: ObjectKind) -> Object {
        Object {
            proto,
            kind,
            extensible: true,
            frozen: false,
            entries: Vec::new(),
            index: None,
        }
    }

    fn position(&self, key: PropertyKey) -> Option<usize> {
        match &self.index {
            Some(index) => index.get(&key).copied(),
            None => self.entries.iter().position(|(k, _)| *k == key),
        }
    }

    pub fn get_own(&self, key: PropertyKey) -> Option<&Property> {
        self.position(key).map(|i| &self.entries[i].1)
    }

    fn set_own(&mut self, key: PropertyKey, property: Property) {
        match self.position(key) {
            Some(i) => self.entries[i].1 = property,
            None => {
                self.entries.push((key, property));
                if let Some(index) = &mut self.index {
                    index.insert(key, self.entries.len() - 1);
                } else if self.entries.len() > INDEX_THRESHOLD {
                    self.rebuild_index();
                }
            }
        }
    }

    fn remove_own(&mut self, key: PropertyKey) -> bool {
        match self.position(key) {
            Some(i) => {
                self.entries.remove(i);
                if self.index.is_some() {
                    self.rebuild_index();
                }
                true
            }
            None => false,
        }
    }

    fn rebuild_index(&mut self) {
        let map = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, (k, _))| (*k, i))
            .collect();
        self.index = Some(Box::new(map));
    }

    /// Own property keys in insertion order.
    pub fn own_keys(&self) -> impl Iterator<Item = PropertyKey> + '_ {
        self.entries.iter().map(|(k, _)| *k)
    }
}

#[derive(Debug)]
enum Cell {
    Free(Option<u32>),
    String(JsString),
    /// A string that is the unique cell for its text, used for property names.
    Interned(JsString),
    /// A symbol with its description; the flag marks a private class name.
    Symbol(Option<Handle>, bool),
    /// An arbitrary precision integer.
    BigInt(crate::bigint::BigInt),
    Object(Object),
    /// A mutable variable shared between closures.
    Box(Value),
}

/// The heap with its collector state.
pub struct Heap {
    cells: Vec<Cell>,
    marks: Vec<bool>,
    free_head: Option<u32>,
    interned: BTreeMap<JsString, Handle>,
    live: usize,
    allocated_since_gc: usize,
    threshold: usize,
    /// Estimated bytes of the cells allocated since the last collection.
    bytes_since_gc: usize,
    /// Estimated bytes of the cells that survived the last collection.
    live_bytes: usize,
    /// Collections run so far.
    collections: u64,
    /// The most bytes the heap may use before `should_collect` asks for work.
    limit: Option<usize>,
}

/// A count of cells and their estimated size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub count: usize,
    pub bytes: usize,
}

/// What the heap holds, by kind of cell.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeapStats {
    pub strings: Usage,
    pub symbols: Usage,
    pub objects: Usage,
    pub arrays: Usage,
    pub functions: Usage,
    pub collections: Usage,
    pub promises: Usage,
    pub generators: Usage,
    pub boxes: Usage,
    pub other: Usage,
    pub total: Usage,
    pub collections_run: u64,
}

/// A rough size of a cell, the cell itself plus what it owns on the Rust heap.
fn cell_bytes(cell: &Cell) -> usize {
    let base = core::mem::size_of::<Cell>();
    base + match cell {
        Cell::Free(_) | Cell::Symbol(..) | Cell::Box(_) => 0,
        Cell::BigInt(b) => b.limbs() * 4,
        Cell::String(s) | Cell::Interned(s) => s.capacity() * 2,
        Cell::Object(o) => {
            let entries = o.entries.capacity() * core::mem::size_of::<(PropertyKey, Property)>();
            let index = o.index.as_ref().map_or(0, |i| i.len() * 48);
            let kind = match &o.kind {
                ObjectKind::Array(items) => items.capacity() * 8,
                ObjectKind::Buffer(bytes) => bytes.capacity(),
                ObjectKind::Function(f) => {
                    core::mem::size_of::<FunctionData>() + f.upvalues.capacity() * 4
                }
                ObjectKind::Native(_) => core::mem::size_of::<NativeFunction>(),
                ObjectKind::Generator(g) => {
                    core::mem::size_of::<GeneratorData>() + g.regs.capacity() * 8
                }
                ObjectKind::Promise(p) => {
                    core::mem::size_of::<PromiseData>()
                        + p.reactions.capacity() * core::mem::size_of::<Reaction>()
                }
                ObjectKind::Collection(c) => {
                    core::mem::size_of::<CollectionData>()
                        + c.entries.capacity() * 24
                        + c.index.len() * 48
                }
                ObjectKind::RegExp(r) => core::mem::size_of::<RegExpData>() + r.source.len() * 2,
                ObjectKind::ListIter(_) => core::mem::size_of::<ListIter>(),
                ObjectKind::CollectionIter(_) => core::mem::size_of::<CollectionIter>(),
                _ => 0,
            };
            entries + index + kind
        }
    }
}

impl Default for Heap {
    fn default() -> Self {
        Heap::new()
    }
}

impl Heap {
    /// Allocations between collections before `should_collect` turns true.
    const INITIAL_THRESHOLD: usize = 4096;

    pub fn new() -> Heap {
        Heap {
            cells: Vec::new(),
            marks: Vec::new(),
            free_head: None,
            interned: BTreeMap::new(),
            live: 0,
            allocated_since_gc: 0,
            threshold: Self::INITIAL_THRESHOLD,
            bytes_since_gc: 0,
            live_bytes: 0,
            collections: 0,
            limit: None,
        }
    }

    fn alloc(&mut self, cell: Cell) -> Handle {
        self.live += 1;
        self.allocated_since_gc += 1;
        self.bytes_since_gc += cell_bytes(&cell);
        if let Some(slot) = self.free_head {
            let Cell::Free(next) = self.cells[slot as usize] else {
                unreachable!("free list points at a used cell")
            };
            self.free_head = next;
            self.cells[slot as usize] = cell;
            Handle(slot)
        } else {
            self.cells.push(cell);
            self.marks.push(false);
            Handle((self.cells.len() - 1) as u32)
        }
    }

    /// Number of live cells, including garbage not yet collected.
    pub fn live_cells(&self) -> usize {
        self.live
    }

    /// True when enough was allocated since the last collection.
    pub fn should_collect(&self) -> bool {
        self.allocated_since_gc >= self.threshold
            || self.limit.is_some_and(|l| {
                self.live_bytes + self.bytes_since_gc >= l && self.bytes_since_gc >= l / 8
            })
    }

    /// Sets the memory limit in bytes, or removes it.
    pub fn set_limit(&mut self, limit: Option<usize>) {
        self.limit = limit;
    }

    pub fn limit(&self) -> Option<usize> {
        self.limit
    }

    /// Estimated bytes of the cells that survived the last collection.
    pub fn live_bytes(&self) -> usize {
        self.live_bytes
    }

    /// Estimated bytes in use, counting what was allocated since the last collection.
    pub fn used_bytes(&self) -> usize {
        self.live_bytes + self.bytes_since_gc
    }

    /// Counts the cells by kind with their estimated sizes.
    pub fn stats(&self) -> HeapStats {
        let mut stats = HeapStats {
            collections_run: self.collections,
            ..HeapStats::default()
        };
        for cell in &self.cells {
            let bytes = cell_bytes(cell);
            let slot = match cell {
                Cell::Free(_) => continue,
                Cell::String(_) | Cell::Interned(_) => &mut stats.strings,
                Cell::Symbol(..) => &mut stats.symbols,
                Cell::BigInt(_) => &mut stats.other,
                Cell::Box(_) => &mut stats.boxes,
                Cell::Object(o) => match &o.kind {
                    ObjectKind::Array(_) => &mut stats.arrays,
                    ObjectKind::Function(_) | ObjectKind::Native(_) => &mut stats.functions,
                    ObjectKind::Collection(_) => &mut stats.collections,
                    ObjectKind::Promise(_) => &mut stats.promises,
                    ObjectKind::Generator(_) => &mut stats.generators,
                    ObjectKind::Ordinary => &mut stats.objects,
                    _ => &mut stats.other,
                },
            };
            slot.count += 1;
            slot.bytes += bytes;
            stats.total.count += 1;
            stats.total.bytes += bytes;
        }
        stats
    }

    // Strings and symbols

    pub fn alloc_string_utf16(&mut self, units: JsString) -> Value {
        Value::string(self.alloc(Cell::String(units)))
    }

    pub fn alloc_string(&mut self, text: &str) -> Value {
        self.alloc_string_utf16(text.encode_utf16().collect())
    }

    /// Returns the unique string cell for `text`, creating it if needed.
    pub fn intern(&mut self, text: &str) -> Handle {
        self.intern_utf16(text.encode_utf16().collect())
    }

    pub fn intern_utf16(&mut self, units: JsString) -> Handle {
        if let Some(handle) = self.interned.get(&units) {
            return *handle;
        }
        let handle = self.alloc(Cell::Interned(units.clone()));
        self.interned.insert(units, handle);
        handle
    }

    pub fn alloc_bigint(&mut self, value: crate::bigint::BigInt) -> Value {
        Value::bigint(self.alloc(Cell::BigInt(value)))
    }

    /// The number inside a BigInt cell.
    pub fn bigint(&self, handle: Handle) -> &crate::bigint::BigInt {
        match &self.cells[handle.0 as usize] {
            Cell::BigInt(b) => b,
            _ => panic!("handle {} is not a BigInt", handle.0),
        }
    }

    /// The code units of a string cell.
    pub fn string(&self, handle: Handle) -> &[u16] {
        match &self.cells[handle.0 as usize] {
            Cell::String(s) | Cell::Interned(s) => s,
            _ => panic!("handle {} is not a string", handle.0),
        }
    }

    /// Converts a string cell to a Rust string, replacing lone surrogates.
    pub fn string_lossy(&self, handle: Handle) -> String {
        char::decode_utf16(self.string(handle).iter().copied())
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    }

    pub fn symbol_description(&self, symbol: Handle) -> Option<Handle> {
        match &self.cells[symbol.0 as usize] {
            Cell::Symbol(d, _) => *d,
            _ => None,
        }
    }

    pub fn alloc_symbol(&mut self, description: Option<Handle>) -> Value {
        Value::symbol(self.alloc(Cell::Symbol(description, false)))
    }

    /// A fresh private name, the key behind a `#name` of a class.
    pub fn alloc_private_name(&mut self) -> Value {
        Value::symbol(self.alloc(Cell::Symbol(None, true)))
    }

    /// True when the symbol is a private class name and not a user visible symbol.
    pub fn is_private_name(&self, symbol: Handle) -> bool {
        matches!(self.cells[symbol.0 as usize], Cell::Symbol(_, true))
    }

    /// True when the string cell is the unique cell for its text.
    pub fn is_interned(&self, handle: Handle) -> bool {
        matches!(self.cells[handle.0 as usize], Cell::Interned(_))
    }

    /// The interned cell with the same text as `handle`.
    pub fn intern_cell(&mut self, handle: Handle) -> Handle {
        if self.is_interned(handle) {
            handle
        } else {
            let units = self.string(handle).to_vec();
            self.intern_utf16(units)
        }
    }

    pub fn alloc_native(&mut self, proto: Option<Handle>, native: NativeFunction) -> Handle {
        self.alloc(Cell::Object(Object::new(
            proto,
            ObjectKind::Native(Box::new(native)),
        )))
    }

    /// A property key for `name`, interning the string.
    pub fn key(&mut self, name: &str) -> PropertyKey {
        PropertyKey::String(self.intern(name))
    }

    // Objects

    pub fn alloc_object(&mut self, proto: Option<Handle>) -> Handle {
        self.alloc(Cell::Object(Object::new(proto, ObjectKind::Ordinary)))
    }

    pub fn alloc_generator(&mut self, proto: Option<Handle>, data: GeneratorData) -> Handle {
        self.alloc(Cell::Object(Object::new(
            proto,
            ObjectKind::Generator(Box::new(data)),
        )))
    }

    pub fn alloc_promise(&mut self, proto: Option<Handle>) -> Handle {
        self.alloc(Cell::Object(Object::new(
            proto,
            ObjectKind::Promise(Box::new(PromiseData {
                state: PromiseState::Pending,
                value: Value::UNDEFINED,
                reactions: Vec::new(),
                handled: false,
            })),
        )))
    }

    pub fn alloc_function(&mut self, proto: Option<Handle>, data: FunctionData) -> Handle {
        self.alloc(Cell::Object(Object::new(
            proto,
            ObjectKind::Function(Box::new(data)),
        )))
    }

    /// Allocates a box for a captured variable. The handle is never exposed to scripts.
    pub fn alloc_box(&mut self, value: Value) -> Handle {
        self.alloc(Cell::Box(value))
    }

    pub fn box_get(&self, handle: Handle) -> Value {
        match &self.cells[handle.0 as usize] {
            Cell::Box(v) => *v,
            _ => panic!("handle {} is not a box", handle.0),
        }
    }

    pub fn box_set(&mut self, handle: Handle, value: Value) {
        match &mut self.cells[handle.0 as usize] {
            Cell::Box(v) => *v = value,
            _ => panic!("handle {} is not a box", handle.0),
        }
    }

    pub fn alloc_array(&mut self, proto: Option<Handle>, items: Vec<Value>) -> Handle {
        self.alloc(Cell::Object(Object::new(proto, ObjectKind::Array(items))))
    }

    pub fn object(&self, handle: Handle) -> &Object {
        match &self.cells[handle.0 as usize] {
            Cell::Object(o) => o,
            _ => panic!("handle {} is not an object", handle.0),
        }
    }

    pub fn object_mut(&mut self, handle: Handle) -> &mut Object {
        match &mut self.cells[handle.0 as usize] {
            Cell::Object(o) => o,
            _ => panic!("handle {} is not an object", handle.0),
        }
    }

    /// Looks a property up along the prototype chain.
    pub fn lookup(&self, object: Handle, key: PropertyKey) -> Option<&Property> {
        let mut current = Some(object);
        // The chain length is bounded by the cell count, which stops cycles in corrupt heaps.
        let mut steps = self.cells.len();
        while let Some(handle) = current {
            let obj = self.object(handle);
            if let Some(property) = obj.get_own(key) {
                return Some(property);
            }
            current = obj.proto;
            if steps == 0 {
                return None;
            }
            steps -= 1;
        }
        None
    }

    /// Reads a data property along the prototype chain. Accessors return `None`
    /// because calling them is the job of the virtual machine.
    pub fn get_data(&self, object: Handle, key: PropertyKey) -> Option<Value> {
        match self.lookup(object, key)? {
            Property::Data { value, .. } => Some(*value),
            Property::Accessor { .. } => None,
        }
    }

    /// Defines or replaces an own property.
    pub fn define(&mut self, object: Handle, key: PropertyKey, property: Property) {
        self.object_mut(object).set_own(key, property);
    }

    /// Assigns a value like the `=` operator on an ordinary data property.
    /// Returns false when the property is read only or the object is not extensible.
    pub fn set(&mut self, object: Handle, key: PropertyKey, value: Value) -> bool {
        if let Some(Property::Data { flags, .. }) = self.lookup(object, key).copied() {
            if flags & WRITABLE == 0 {
                return false;
            }
            if let Some(Property::Data { flags, .. }) = self.object(object).get_own(key).copied() {
                self.define(object, key, Property::Data { value, flags });
                return true;
            }
        } else if let Some(Property::Accessor { .. }) = self.lookup(object, key) {
            return false;
        }
        if !self.object(object).extensible {
            return false;
        }
        self.define(
            object,
            key,
            Property::Data {
                value,
                flags: DEFAULT_FLAGS,
            },
        );
        true
    }

    /// Removes an own property if it is configurable.
    pub fn delete(&mut self, object: Handle, key: PropertyKey) -> bool {
        match self.object(object).get_own(key) {
            None => true,
            Some(Property::Data { flags, .. }) | Some(Property::Accessor { flags, .. }) => {
                if flags & CONFIGURABLE == 0 {
                    return false;
                }
                self.object_mut(object).remove_own(key)
            }
        }
    }

    // Collection

    /// Frees every cell that is not reachable from `roots`.
    pub fn collect(&mut self, roots: &[Value]) {
        for m in self.marks.iter_mut() {
            *m = false;
        }
        let mut work: Vec<Handle> = roots.iter().filter_map(|v| v.heap_handle()).collect();
        let mut weak: Vec<Handle> = Vec::new();
        loop {
            while let Some(handle) = work.pop() {
                let slot = handle.0 as usize;
                if self.marks[slot] {
                    continue;
                }
                self.marks[slot] = true;
                match &self.cells[slot] {
                    Cell::Free(_) | Cell::String(_) | Cell::Interned(_) => {}
                    Cell::Symbol(description, _) => work.extend(*description),
                    Cell::BigInt(_) => {}
                    Cell::Box(value) => work.extend(value.heap_handle()),
                    Cell::Object(object) => {
                        work.extend(object.proto);
                        match &object.kind {
                            ObjectKind::Ordinary
                            | ObjectKind::Date(_)
                            | ObjectKind::RegExp(_)
                            | ObjectKind::Buffer(_) => {}
                            ObjectKind::Collection(c) => {
                                if c.weak {
                                    weak.push(handle);
                                } else {
                                    for (k, v) in c.entries.iter().flatten() {
                                        work.extend(k.heap_handle());
                                        work.extend(v.heap_handle());
                                    }
                                }
                            }
                            ObjectKind::CollectionIter(i) => work.push(i.collection),
                            ObjectKind::Typed(t) => work.push(t.buffer),
                            ObjectKind::Proxy(p) => {
                                work.extend(p.target);
                                work.extend(p.handler);
                            }
                            ObjectKind::DataView(d) => work.push(d.buffer),
                            ObjectKind::Wrapper(v) => work.extend(v.heap_handle()),
                            ObjectKind::ListIter(i) => work.extend(i.source.heap_handle()),
                            ObjectKind::Native(n) => {
                                work.extend(n.data.iter().filter_map(|v| v.heap_handle()));
                            }
                            ObjectKind::Promise(p) => {
                                work.extend(p.value.heap_handle());
                                for r in &p.reactions {
                                    work.extend(r.on_fulfilled.heap_handle());
                                    work.extend(r.on_rejected.heap_handle());
                                    work.extend(r.derived);
                                }
                            }
                            ObjectKind::Generator(g) => {
                                work.push(g.closure);
                                work.extend(g.promise);
                                if let Some(a) = &g.async_gen {
                                    for r in &a.queue {
                                        work.extend(r.value.heap_handle());
                                        work.push(r.promise);
                                    }
                                }
                                work.extend(g.regs.iter().filter_map(|v| v.heap_handle()));
                            }
                            ObjectKind::Array(items) => {
                                work.extend(items.iter().filter_map(|v| v.heap_handle()));
                            }
                            ObjectKind::Function(f) => {
                                // The constants of a function live as long as it does.
                                let mut consts = Vec::new();
                                f.proto.all_constants(&mut consts);
                                work.extend(consts.iter().filter_map(|v| v.heap_handle()));
                                work.extend(f.upvalues.iter().copied());
                                work.extend(f.this.and_then(|v| v.heap_handle()));
                                work.extend(f.home);
                            }
                        }
                        for (key, property) in &object.entries {
                            match key {
                                PropertyKey::String(h) | PropertyKey::Symbol(h) => work.push(*h),
                            }
                            match property {
                                Property::Data { value, .. } => work.extend(value.heap_handle()),
                                Property::Accessor { get, set, .. } => {
                                    work.extend(get.heap_handle());
                                    work.extend(set.heap_handle());
                                }
                            }
                        }
                    }
                }
            }
            // Values of weak collections stay alive while their key does.
            for w in &weak {
                if let Cell::Object(o) = &self.cells[w.0 as usize] {
                    if let ObjectKind::Collection(c) = &o.kind {
                        for (k, v) in c.entries.iter().flatten() {
                            let key_alive =
                                k.heap_handle().is_none_or(|h| self.marks[h.0 as usize]);
                            if let (true, Some(h)) = (key_alive, v.heap_handle()) {
                                if !self.marks[h.0 as usize] {
                                    work.push(h);
                                }
                            }
                        }
                    }
                }
            }
            if work.is_empty() {
                break;
            }
        }
        // Weak collections forget the entries whose key died.
        for w in &weak {
            if let Cell::Object(o) = &mut self.cells[w.0 as usize] {
                if let ObjectKind::Collection(c) = &mut o.kind {
                    let dead: Vec<Value> = c
                        .entries
                        .iter()
                        .flatten()
                        .filter(|(k, _)| k.heap_handle().is_some_and(|h| !self.marks[h.0 as usize]))
                        .map(|(k, _)| *k)
                        .collect();
                    for k in dead {
                        c.remove(&MapKey::Id(k.bits()));
                    }
                }
            }
        }
        // Interned strings are weak, so drop the entries whose cell died.
        let marks = &self.marks;
        self.interned.retain(|_, h| marks[h.0 as usize]);
        let mut live_bytes = 0;
        for slot in 0..self.cells.len() {
            if self.marks[slot] {
                live_bytes += cell_bytes(&self.cells[slot]);
            } else if !matches!(self.cells[slot], Cell::Free(_)) {
                self.cells[slot] = Cell::Free(self.free_head);
                self.free_head = Some(slot as u32);
                self.live -= 1;
            }
        }
        self.live_bytes = live_bytes;
        self.bytes_since_gc = 0;
        self.collections += 1;
        self.allocated_since_gc = 0;
        // Grow the threshold with the live set so collections stay amortized.
        self.threshold = (self.live * 2).max(Self::INITIAL_THRESHOLD);
    }
}

#[cfg(test)]
mod tests {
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
}

#[cfg(test)]
mod size_tests {
    extern crate std;
    use super::*;

    #[test]
    fn heap_cells_stay_small() {
        let cell = core::mem::size_of::<Cell>();
        let object = core::mem::size_of::<Object>();
        std::println!("size_of Cell = {cell}, Object = {object}");
        assert!(cell <= 96, "Cell grew to {cell} bytes");
    }
}
