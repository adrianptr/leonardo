//! The register virtual machine.

use crate::bytecode::*;
use crate::compiler::{compile, CompileError};
use crate::heap::{
    AsyncRequest, FunctionData, GeneratorData, GeneratorState, Heap, JsString, NativeFn,
    NativeFunction, ObjectKind, PromiseData, PromiseState, Property, PropertyKey, Reaction,
    CONFIGURABLE, DEFAULT_FLAGS, ENUMERABLE, WRITABLE,
};
use crate::number;
use crate::parser::{parse, ParseError};
use crate::value::Handle;
use crate::value::{Kind, Value};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

mod arrays;
mod bigints;
mod collections;
mod console;
mod date;
mod debug;
mod esmodules;
mod extras;
mod json;
mod memory;
mod modules;
mod numbers;
mod objects;
mod proxy;
mod reflect;
mod regexp;
mod strings;
mod symbols;
mod timers;
mod typed;

#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeError {
    Type(&'static str),
    Range(&'static str),
    Reference(String),
    Unsupported(&'static str),
    StackOverflow,
    /// A broken internal invariant. It is reported to the script as an error, never as a panic.
    Internal(&'static str),
    /// A thrown script value on its way to the nearest handler.
    Thrown(Value),
    /// The instruction budget ran out. Scripts cannot catch this.
    Terminated,
    /// A preemptible machine used up its slice. The state is kept and `resume` goes on.
    Paused,
}

/// Any error produced while evaluating source text.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Parse(ParseError),
    Compile(CompileError),
    /// A script threw a value that nothing caught, already turned into text.
    Uncaught(String),
    /// The script ran out of its instruction budget.
    Terminated,
    /// A preemptible machine used up its slice, see `Vm::set_preemptible`.
    Paused,
    Runtime(RuntimeError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Parse(e) => write!(f, "SyntaxError {e}"),
            Error::Compile(e) => write!(f, "SyntaxError {e}"),
            Error::Uncaught(text) => write!(f, "Uncaught {text}"),
            Error::Terminated => write!(f, "Terminated, the instruction budget is exhausted"),
            Error::Paused => write!(f, "Paused, the slice is used up"),
            Error::Runtime(e) => write!(f, "{e:?}"),
        }
    }
}

impl From<ParseError> for Error {
    fn from(e: ParseError) -> Self {
        Error::Parse(e)
    }
}

impl From<CompileError> for Error {
    fn from(e: CompileError) -> Self {
        Error::Compile(e)
    }
}

impl From<RuntimeError> for Error {
    fn from(e: RuntimeError) -> Self {
        Error::Runtime(e)
    }
}

pub type RResult<T> = Result<T, RuntimeError>;

/// Slices that a call which cannot be paused may borrow before the script ends.
const MAX_OVERDRAFT: u32 = 8;

/// A call that ran out of slice and waits for `Vm::resume`.
#[derive(Debug, Clone, Copy)]
struct Paused {
    /// Frames below this belong to the host.
    stop: usize,
    /// Where the arguments of a host call start on the register stack.
    args_at: usize,
    /// The `native_depth` while the call runs.
    floor: usize,
    /// The `native_depth` of the host.
    outside: usize,
    /// A whole script, whose frames are cleared when it ends.
    script: bool,
}

/// Maximum depth of nested calls.
const MAX_FRAMES: usize = 10_000;
/// Maximum depth of native code calling back into scripts.
const MAX_NATIVE_DEPTH: usize = 100;
/// Largest array length the machine accepts.
const MAX_ARRAY_LEN: usize = 1 << 22;
/// Longest string in UTF-16 units.
const MAX_STRING_LEN: usize = 1 << 24;

struct Frame {
    proto: Rc<Proto>,
    closure: Option<Handle>,
    /// Saved program counter while another frame runs.
    pc: usize,
    base: usize,
    /// Register of the caller that receives the return value.
    ret_dst: Reg,
    /// True for a call made by `new`.
    construct: bool,
    /// The generator object whose body this frame runs.
    generator: Option<Handle>,
}

/// A property key as the machine sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    /// A canonical array index.
    Index(u32),
    /// An interned string.
    Name(Handle),
    Symbol(Handle),
    /// A private class name, only reachable through its own accessors.
    Private(Handle),
}

/// The built in objects and the names the machine needs often.
struct Realm {
    object_prototype: Handle,
    function_prototype: Handle,
    array_prototype: Handle,
    string_prototype: Handle,
    number_prototype: Handle,
    boolean_prototype: Handle,
    global: Handle,
    length: Handle,
    prototype: Handle,
    constructor: Handle,
    to_string: Handle,
    value_of: Handle,
    name: Handle,
    message: Handle,
    next: Handle,
    done: Handle,
    value: Handle,
    /// The well known symbol `Symbol.iterator`.
    iterator_symbol: Value,
    generator_prototype: Handle,
    async_generator_prototype: Handle,
    /// The well known symbol `Symbol.asyncIterator`.
    async_iterator_symbol: Value,
    /// `Symbol.toPrimitive`, `Symbol.toStringTag` and `Symbol.hasInstance`.
    /// toPrimitive, toStringTag, hasInstance, match, matchAll, replace, search,
    /// split, species, unscopables and isConcatSpreadable.
    well_known: [Value; 11],
    promise_prototype: Handle,
    regexp_prototype: Handle,
    /// Shared by the iterators of arrays, strings, maps and sets.
    iterator_prototype: Handle,
    symbol_prototype: Handle,
    bigint_prototype: Handle,
    /// Prototypes of the error types, indexed by `ErrorKind`.
    errors: [Handle; 5],
}

/// A unit of promise work that runs between scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hint {
    Default,
    Number,
    String,
}

#[derive(Debug, Clone, Copy)]
enum Job {
    /// Calls a handler with a value and settles the derived promise with the outcome.
    Reaction {
        handler: Value,
        arg: Value,
        derived: Option<Handle>,
        reject: bool,
    },
    /// Calls `then` of a thenable with resolving functions for the promise.
    Thenable {
        promise: Handle,
        thenable: Value,
        then: Value,
    },
}

/// Whether the heap is over its limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutOfMemory {
    None,
    /// The next fuel check raises a catchable error.
    Pending,
    /// Far over the limit, the script is ended.
    Fatal,
}

/// How many unhandled rejections are remembered for the host.
const MAX_REJECTIONS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resume {
    Next,
    Return,
    Throw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorKind {
    Error,
    Type,
    Reference,
    Range,
    Syntax,
}

const ERROR_NAMES: [&str; 5] = [
    "Error",
    "TypeError",
    "ReferenceError",
    "RangeError",
    "SyntaxError",
];

/// A virtual machine instance with its own heap.
pub struct Vm {
    pub heap: Heap,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    /// Constants of every loaded function, kept alive for the life of the machine.
    pinned: Vec<Value>,
    realm: Realm,
    native_depth: usize,
    /// Running out of fuel pauses the machine instead of ending the script.
    preemptible: bool,
    /// The `native_depth` at which a pause is possible, `usize::MAX` outside resumable calls.
    pause_floor: usize,
    /// The fuel of the last `set_fuel`, also the size of an overdraft.
    slice: u64,
    /// Slices lent so far to a native call that cannot be paused.
    overdraft: u32,
    paused: Option<Paused>,
    /// Program counter of the instruction being executed, kept for exception handling.
    cur_pc: usize,
    /// Remaining budget of backward jumps and calls.
    fuel: u64,
    /// Fuel to give back after an out of memory error was raised.
    /// Name given to the code of the next scripts, shown in stack traces.
    script_name: Rc<str>,
    /// Errors get a `stack` property while this is on (the `debug` module turns it on).
    trace_errors: bool,
    stack_limit: usize,
    saved_fuel: u64,
    oom: OutOfMemory,
    /// Optional modules that scripts asked for, by name.
    modules: Vec<(&'static str, Value)>,
    /// The ES modules the host added, by name, and the ones being run.
    es_modules: BTreeMap<String, esmodules::EsModule>,
    module_stack: Vec<String>,
    /// The modules scripts may ask for, or all of them when `None`.
    allowed_modules: Option<Vec<String>>,
    /// Set when a generator frame suspended instead of returning.
    yielded: bool,
    /// Set by `AsyncYield` so the driver can tell a `yield` from an `await`.
    async_yielded: bool,
    /// Set when a generator is resumed by `return`, read by `JumpUnlessReturning`.
    returning: bool,
    /// The native function being called, for natives that carry data.
    callee: Value,
    /// State of `Math.random`.
    rng: u64,
    /// Promise jobs waiting to run, see `run_jobs`.
    jobs: VecDeque<Job>,
    /// Promises rejected while nothing was waiting for them, for the host to report.
    rejections: Vec<Handle>,
    /// Where `console` writes, installed by the host.
    output: Option<fn(&str)>,
    /// Milliseconds since the epoch, supplied by the host for `Date`.
    clock: fn() -> f64,
    /// The time that timers follow, in milliseconds.
    monotonic: fn() -> f64,
    timers: Vec<timers::Timer>,
    next_timer: u32,
    /// Compiled patterns by source and flags, so loops do not compile again.
    regex_cache: BTreeMap<(JsString, String), Rc<crate::regex::Regex>>,
    /// Symbols made by `Symbol.for`.
    symbol_registry: BTreeMap<JsString, Value>,
}

impl Default for Vm {
    fn default() -> Self {
        Vm::new()
    }
}

fn parse_index(units: &[u16]) -> Option<u32> {
    if units.is_empty() || units.len() > 10 || (units.len() > 1 && units[0] == b'0' as u16) {
        return None;
    }
    let mut n: u64 = 0;
    for &u in units {
        if !(b'0' as u16..=b'9' as u16).contains(&u) {
            return None;
        }
        n = n * 10 + (u - b'0' as u16) as u64;
    }
    (n < u32::MAX as u64).then_some(n as u32)
}

impl Vm {
    pub fn new() -> Vm {
        let mut heap = Heap::new();
        let object_prototype = heap.alloc_object(None);
        let plain = |heap: &mut Heap| heap.alloc_object(Some(object_prototype));
        let function_prototype = plain(&mut heap);
        let array_prototype = plain(&mut heap);
        let string_prototype = plain(&mut heap);
        let number_prototype = plain(&mut heap);
        let boolean_prototype = plain(&mut heap);
        let global = plain(&mut heap);
        let error_proto = plain(&mut heap);
        let generator_prototype = plain(&mut heap);
        let async_generator_prototype = plain(&mut heap);
        let promise_prototype = plain(&mut heap);
        let regexp_prototype = plain(&mut heap);
        let iterator_prototype = plain(&mut heap);
        let symbol_prototype = plain(&mut heap);
        let bigint_prototype = plain(&mut heap);
        let errors = [
            error_proto,
            heap.alloc_object(Some(error_proto)),
            heap.alloc_object(Some(error_proto)),
            heap.alloc_object(Some(error_proto)),
            heap.alloc_object(Some(error_proto)),
        ];
        let iterator_description = heap.intern("Symbol.iterator");
        let iterator_symbol = heap.alloc_symbol(Some(iterator_description));
        let async_description = heap.intern("Symbol.asyncIterator");
        let async_iterator_symbol = heap.alloc_symbol(Some(async_description));
        let well_known = [
            "Symbol.toPrimitive",
            "Symbol.toStringTag",
            "Symbol.hasInstance",
            "Symbol.match",
            "Symbol.matchAll",
            "Symbol.replace",
            "Symbol.search",
            "Symbol.split",
            "Symbol.species",
            "Symbol.unscopables",
            "Symbol.isConcatSpreadable",
        ]
        .map(|name| {
            let description = heap.intern(name);
            heap.alloc_symbol(Some(description))
        });
        let realm = Realm {
            object_prototype,
            function_prototype,
            array_prototype,
            string_prototype,
            number_prototype,
            boolean_prototype,
            global,
            length: heap.intern("length"),
            prototype: heap.intern("prototype"),
            constructor: heap.intern("constructor"),
            to_string: heap.intern("toString"),
            value_of: heap.intern("valueOf"),
            name: heap.intern("name"),
            message: heap.intern("message"),
            next: heap.intern("next"),
            done: heap.intern("done"),
            value: heap.intern("value"),
            iterator_symbol,
            generator_prototype,
            async_generator_prototype,
            async_iterator_symbol,
            well_known,
            promise_prototype,
            regexp_prototype,
            iterator_prototype,
            symbol_prototype,
            bigint_prototype,
            errors,
        };
        let mut vm = Vm {
            heap,
            stack: Vec::new(),
            frames: Vec::new(),
            pinned: [iterator_symbol, async_iterator_symbol]
                .into_iter()
                .chain(well_known)
                .collect(),
            realm,
            native_depth: 0,
            preemptible: false,
            pause_floor: usize::MAX,
            slice: 0,
            overdraft: 0,
            paused: None,
            cur_pc: 0,
            fuel: u64::MAX,
            script_name: Rc::from("script"),
            trace_errors: false,
            stack_limit: Vm::default_stack_limit(),
            saved_fuel: 0,
            oom: OutOfMemory::None,
            modules: Vec::new(),
            es_modules: BTreeMap::new(),
            module_stack: Vec::new(),
            allowed_modules: None,
            yielded: false,
            async_yielded: false,
            returning: false,
            callee: Value::UNDEFINED,
            rng: 0x9E37_79B9_7F4A_7C15,
            jobs: VecDeque::new(),
            rejections: Vec::new(),
            output: None,
            clock: || 0.0,
            monotonic: || 0.0,
            timers: Vec::new(),
            next_timer: 0,
            regex_cache: BTreeMap::new(),
            symbol_registry: BTreeMap::new(),
        };
        vm.install_builtins();
        vm
    }

    /// Parses, compiles and runs a script, returning its completion value.
    /// The value is only valid until the next collection, so callers that keep
    /// it must root it.
    ///
    /// A script error never stops the machine. An exception that nothing
    /// caught comes back as `Error::Uncaught`, and the machine can run more code.
    pub fn eval(&mut self, source: &str) -> Result<Value, Error> {
        let program = parse(source)?;
        let chunk = compile(&program)?;
        match self.run(&chunk) {
            Ok(v) => Ok(v),
            Err(RuntimeError::Thrown(v)) => Err(Error::Uncaught(self.describe_thrown(v))),
            Err(e) => Err(self.host_error(e)),
        }
    }

    /// Turns what a call ended with into the error a host sees.
    fn host_error(&mut self, e: RuntimeError) -> Error {
        match e {
            RuntimeError::Thrown(v) => Error::Uncaught(self.describe_thrown(v)),
            RuntimeError::Terminated => Error::Terminated,
            RuntimeError::Paused => Error::Paused,
            other => Error::Runtime(other),
        }
    }

    /// Makes running out of fuel pause the machine instead of ending the script.
    /// `eval`, `call_resumable` and the timers then return `Error::Paused` and
    /// `resume` goes on. Only code that no native function is in the middle of
    /// can pause. A native call such as `array.map(callback)` borrows a few
    /// more slices and then ends the script if it is still running.
    pub fn set_preemptible(&mut self, on: bool) {
        self.preemptible = on;
    }

    /// True when a call is paused and waits for `resume`.
    pub fn is_paused(&self) -> bool {
        self.paused.is_some()
    }

    /// Continues a paused call with the fuel given by `set_fuel`. Returns the
    /// value of the call when it ends and `Error::Paused` when it pauses again.
    pub fn resume(&mut self) -> Result<Value, Error> {
        let Some(p) = self.paused.take() else {
            return Err(Error::Runtime(RuntimeError::Internal("nothing is paused")));
        };
        self.overdraft = 0;
        self.native_depth = p.floor;
        self.pause_floor = p.floor;
        let result = self.dispatch(p.stop);
        self.finish_resumable(result, p)
            .map_err(|e| self.host_error(e))
    }

    /// Calls a function like `call_value`, but a preemptible machine can pause
    /// in the middle of it, see `set_preemptible`.
    pub fn call_resumable(
        &mut self,
        f: Value,
        this: Value,
        args: &[Value],
    ) -> Result<Value, Error> {
        self.call_resumable_raw(f, this, args)
            .map_err(|e| self.host_error(e))
    }

    pub(crate) fn call_resumable_raw(
        &mut self,
        f: Value,
        this: Value,
        args: &[Value],
    ) -> RResult<Value> {
        if self.paused.is_some() {
            return Err(RuntimeError::Internal("a call is already paused"));
        }
        let Callable::Closure(handle) = self.callable(f) else {
            return self.call_value(f, this, args);
        };
        if self.native_depth >= MAX_NATIVE_DEPTH {
            return Err(RuntimeError::StackOverflow);
        }
        let args_at = self.stack.len();
        self.stack.extend_from_slice(args);
        let stop = self.frames.len();
        if let Some(frame) = self.frames.last_mut() {
            frame.pc = self.cur_pc;
        }
        if let Err(e) = self.enter_closure(handle, this, args_at, args.len(), 0, false) {
            self.stack.truncate(args_at);
            return Err(e);
        }
        let outside = self.native_depth;
        self.native_depth += 1;
        self.pause_floor = self.native_depth;
        let p = Paused {
            stop,
            args_at,
            floor: self.native_depth,
            outside,
            script: false,
        };
        let result = self.dispatch(stop);
        self.finish_resumable(result, p)
    }

    fn finish_resumable(&mut self, result: RResult<Value>, p: Paused) -> RResult<Value> {
        self.native_depth = p.outside;
        if matches!(result, Err(RuntimeError::Paused)) {
            self.paused = Some(p);
            return result;
        }
        self.pause_floor = usize::MAX;
        if p.script {
            self.stack.clear();
            self.frames.clear();
        } else {
            self.stack.truncate(p.args_at);
        }
        result
    }

    /// Limits the work of the next scripts. Every backward jump and call spends
    /// one unit, and when none is left the script ends with `Error::Terminated`,
    /// which the script cannot catch. The default is practically unlimited.
    pub fn set_fuel(&mut self, fuel: u64) {
        self.slice = fuel;
        self.overdraft = 0;
        // A new budget from the host also clears a pending out of memory state,
        // the next collection looks at the heap again.
        self.oom = OutOfMemory::None;
        self.fuel = fuel;
    }

    /// Sets the source of the current time, in milliseconds since the epoch.
    pub fn set_clock(&mut self, clock: fn() -> f64) {
        self.clock = clock;
        self.monotonic = clock;
    }

    /// Seeds `Math.random`. The kernel can feed it from a hardware source.
    pub fn seed_random(&mut self, seed: u64) {
        self.rng = seed | 1;
    }

    pub fn fuel(&self) -> u64 {
        self.fuel
    }

    /// Text for a value that was thrown and never caught.
    fn describe_thrown(&mut self, v: Value) -> String {
        // Keep the value alive while its text is produced, because that may run scripts.
        self.stack.push(v);
        let text = self.display(v);
        self.stack.clear();
        text
    }

    /// Loads a compiled chunk: converts its constants to values, recursively.
    pub fn load(&mut self, chunk: &Chunk) -> Rc<Proto> {
        let consts: Vec<Value> = chunk
            .constants
            .iter()
            .map(|c| match c {
                Constant::Number(n) => Value::number(*n),
                Constant::BigInt(text) => {
                    let value = crate::bigint::BigInt::parse_text(text).unwrap_or_default();
                    self.heap.alloc_bigint(value)
                }
                Constant::String(s) => self.heap.alloc_string(s),
                Constant::Name(s) => Value::string(self.heap.intern(s)),
            })
            .collect();
        let functions = chunk.functions.iter().map(|f| self.load(f)).collect();
        Rc::new(Proto {
            code: chunk.code.clone(),
            consts,
            num_regs: chunk.num_regs,
            handlers: chunk.handlers.clone(),
            lines: chunk.lines.clone(),
            file: self.script_name.clone(),
            functions,
            upvalues: chunk.upvalues.clone(),
            num_params: chunk.num_params,
            has_rest: chunk.has_rest,
            is_arrow: chunk.is_arrow,
            is_class: chunk.is_class,
            is_generator: chunk.is_generator,
            is_async: chunk.is_async,
            uses_arguments: chunk.uses_arguments,
            is_script: chunk.is_script,
            name: chunk.name.clone(),
        })
    }

    /// Runs a compiled script chunk.
    pub fn run(&mut self, chunk: &Chunk) -> RResult<Value> {
        let proto = self.load(chunk);
        self.execute(proto)
    }

    fn execute(&mut self, script: Rc<Proto>) -> RResult<Value> {
        if self.paused.is_some() {
            return Err(RuntimeError::Internal("a call is paused, resume it first"));
        }
        self.stack.clear();
        self.frames.clear();
        self.native_depth = 0;
        self.stack
            .resize(script.num_regs as usize, Value::UNDEFINED);
        self.frames.push(Frame {
            proto: script,
            closure: None,
            pc: 0,
            base: 0,
            ret_dst: 0,
            construct: false,
            generator: None,
        });
        self.pause_floor = 0;
        let result = self.dispatch(0);
        if matches!(result, Err(RuntimeError::Paused)) {
            self.paused = Some(Paused {
                stop: 0,
                args_at: 0,
                floor: 0,
                outside: 0,
                script: true,
            });
            return result;
        }
        self.pause_floor = usize::MAX;
        self.stack.clear();
        self.frames.clear();
        result
    }

    /// Runs frames until the frame count drops to `stop`, turning every error
    /// into an exception that the nearest handler can catch.
    fn dispatch(&mut self, stop: usize) -> RResult<Value> {
        loop {
            match self.run_frames(stop) {
                Ok(v) => return Ok(v),
                // The frames stay as they are, `resume` goes on from here.
                Err(RuntimeError::Paused) => return Err(RuntimeError::Paused),
                Err(RuntimeError::Terminated) => {
                    // Not catchable, so drop the frames this call owns.
                    self.unwind_all(stop);
                    return Err(RuntimeError::Terminated);
                }
                Err(e) => {
                    let exc = self.error_to_value(e);
                    if let Some(frame) = self.frames.last_mut() {
                        frame.pc = self.cur_pc;
                    }
                    if !self.unwind(exc, stop) {
                        return Err(RuntimeError::Thrown(exc));
                    }
                }
            }
        }
    }

    /// Finds a handler for `exc`, dropping frames until one is found.
    /// Returns false when no frame above `stop` can handle it.
    fn unwind(&mut self, exc: Value, stop: usize) -> bool {
        while self.frames.len() > stop {
            let frame = self.frames.last().expect("frame");
            let at = frame.pc.saturating_sub(1) as u32;
            let found = frame
                .proto
                .handlers
                .iter()
                .find(|h| h.start <= at && at < h.end)
                .copied();
            let (base, regs) = (frame.base, frame.proto.num_regs as usize);
            if let Some(h) = found {
                self.stack.truncate(base + regs);
                if h.reg != NO_REG {
                    self.stack[base + h.reg as usize] = exc;
                }
                if let Some(f) = self.frames.last_mut() {
                    f.pc = h.target as usize;
                }
                return true;
            }
            self.frames.pop();
            self.stack.truncate(base);
        }
        false
    }

    fn unwind_all(&mut self, stop: usize) {
        while self.frames.len() > stop {
            if let Some(f) = self.frames.pop() {
                self.stack.truncate(f.base);
            }
        }
    }

    /// Converts a machine error into the script value that is thrown.
    fn error_to_value(&mut self, e: RuntimeError) -> Value {
        use alloc::string::ToString;
        let (kind, message) = match e {
            RuntimeError::Thrown(v) => return v,
            RuntimeError::Type(m) => (ErrorKind::Type, m.to_string()),
            RuntimeError::Range(m) => (ErrorKind::Range, m.to_string()),
            RuntimeError::Reference(m) => (ErrorKind::Reference, m),
            RuntimeError::StackOverflow => (
                ErrorKind::Range,
                "Maximum call stack size exceeded".to_string(),
            ),
            RuntimeError::Unsupported(m) => (ErrorKind::Error, alloc::format!("unsupported: {m}")),
            RuntimeError::Internal(m) => (ErrorKind::Error, alloc::format!("internal error: {m}")),
            RuntimeError::Terminated => (ErrorKind::Error, "terminated".to_string()),
            RuntimeError::Paused => (ErrorKind::Error, "paused".to_string()),
        };
        self.new_error(kind, &message)
    }

    fn new_error(&mut self, kind: ErrorKind, message: &str) -> Value {
        let object = self
            .heap
            .alloc_object(Some(self.realm.errors[kind as usize]));
        let text = self.heap.alloc_string(message);
        self.heap.define(
            object,
            PropertyKey::String(self.realm.message),
            Property::Data {
                value: text,
                flags: WRITABLE | CONFIGURABLE,
            },
        );
        self.attach_stack(object);
        Value::object(object)
    }

    /// Runs the top frame until the frame count drops to `stop`.
    fn run_frames(&mut self, stop: usize) -> RResult<Value> {
        let top = self.frames.last().expect("frame to run");
        let mut proto = top.proto.clone();
        let mut base = top.base;
        let mut pc = top.pc;
        let mut closure = top.closure;
        macro_rules! reg {
            ($r:expr) => {
                self.stack[base + $r as usize]
            };
        }
        macro_rules! name {
            ($k:expr) => {
                proto.consts[$k as usize]
                    .as_string()
                    .ok_or(RuntimeError::Internal("name constant"))?
            };
        }
        macro_rules! burn {
            () => {
                if self.fuel == 0 {
                    self.out_of_fuel(pc)?;
                }
                self.fuel -= 1;
            };
        }
        loop {
            let op = proto.code[pc];
            pc += 1;
            self.cur_pc = pc;
            match op {
                Op::LoadConst(d, i) => reg!(d) = proto.consts[i as usize],
                Op::LoadInt(d, n) => reg!(d) = Value::int(n),
                Op::LoadUndefined(d) => reg!(d) = Value::UNDEFINED,
                Op::LoadNull(d) => reg!(d) = Value::NULL,
                Op::LoadBool(d, b) => reg!(d) = Value::bool(b),
                Op::Move(d, s) => reg!(d) = reg!(s),
                Op::Binary(bop, d, a, b) => {
                    let (x, y) = (reg!(a), reg!(b));
                    // Fast path for two numbers, the common case in loops.
                    let fast = match (x.as_number(), y.as_number()) {
                        (Some(p), Some(q)) => number_op(bop, p, q),
                        _ => None,
                    };
                    let result = match fast {
                        Some(v) => v,
                        None => self.binary(bop, x, y)?,
                    };
                    reg!(d) = result;
                    // A comparison followed by a branch on its result is decided here,
                    // which saves one dispatch per loop iteration.
                    if let (Some(b), Some(Op::JumpIfFalse(r, t))) =
                        (result.as_bool(), proto.code.get(pc).copied())
                    {
                        if r == d && matches!(bop, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
                            pc = if b { pc + 1 } else { t as usize };
                        }
                    }
                }
                Op::AddImm(d, a, n) => {
                    let x = reg!(a);
                    reg!(d) = match x.as_number() {
                        Some(p) => Value::number(p + f64::from(n)),
                        None => self.binary(BinOp::Add, x, Value::int(i32::from(n)))?,
                    };
                }
                Op::Incr(d, a, n) => {
                    let x = reg!(a);
                    reg!(d) = match x.as_number() {
                        Some(p) => Value::number(p + f64::from(n)),
                        None => match self.bigint_step(x, n)? {
                            Some(v) => v,
                            None => {
                                let num = self.unary(UnOp::ToNumeric, x)?;
                                self.binary(BinOp::Add, num, Value::int(i32::from(n)))?
                            }
                        },
                    };
                }
                Op::GetProto(d, s) => {
                    reg!(d) = match reg!(s).as_object().and_then(|h| self.heap.object(h).proto) {
                        Some(p) => Value::object(p),
                        None => Value::NULL,
                    };
                }
                Op::SetProto(o, s) => {
                    let h = reg!(o)
                        .as_object()
                        .ok_or(RuntimeError::Internal("object register"))?;
                    let v = reg!(s);
                    let proto = if v.is_null() {
                        None
                    } else {
                        Some(v.as_object().ok_or(RuntimeError::Type(
                            "class extends value is not a constructor or null",
                        ))?)
                    };
                    self.heap.object_mut(h).proto = proto;
                }
                Op::LoadHome(d) => {
                    reg!(d) = match closure.and_then(|h| self.function_data(h).home) {
                        Some(h) => Value::object(h),
                        None => Value::UNDEFINED,
                    };
                }
                Op::SetHome(f, o) => {
                    let (fh, oh) = (reg!(f).as_object(), reg!(o).as_object());
                    if let (Some(fh), Some(oh)) = (fh, oh) {
                        if let ObjectKind::Function(data) = &mut self.heap.object_mut(fh).kind {
                            data.home = Some(oh);
                        }
                    }
                }
                Op::InitMethod(o, k, s) => {
                    let h = reg!(o)
                        .as_object()
                        .ok_or(RuntimeError::Internal("object register"))?;
                    let v = reg!(s);
                    self.define_method(h, Key::Name(name!(k)), v);
                }
                Op::InitMethodElem(o, kr, s) => {
                    let h = reg!(o)
                        .as_object()
                        .ok_or(RuntimeError::Internal("object register"))?;
                    let v = reg!(s);
                    let key = self.key_of(reg!(kr))?;
                    self.define_method(h, key, v);
                }
                Op::AdoptProps(t, r) => {
                    let (this, result) = (reg!(t), reg!(r));
                    if let (Some(a), Some(b)) = (this.as_object(), result.as_object()) {
                        if a != b {
                            // A native parent that builds its own object, like Array,
                            // gives the new object its contents.
                            if matches!(self.heap.object(a).kind, ObjectKind::Ordinary) {
                                if let ObjectKind::Array(items) = &self.heap.object(b).kind {
                                    let items = items.clone();
                                    self.heap.object_mut(a).kind = ObjectKind::Array(items);
                                }
                            }
                            let all: Vec<(PropertyKey, Property)> = {
                                let from = self.heap.object(b);
                                from.own_keys()
                                    .filter_map(|k| from.get_own(k).map(|p| (k, *p)))
                                    .collect()
                            };
                            for (k, p) in all {
                                self.heap.define(a, k, p);
                            }
                        }
                    }
                }
                Op::ForInKeys(d, src) => {
                    self.maybe_collect();
                    let keys = self.for_in_keys(reg!(src));
                    let array = self
                        .heap
                        .alloc_array(Some(self.realm.array_prototype), keys);
                    reg!(d) = Value::object(array);
                }
                Op::IterStart(r) => {
                    let v = reg!(r);
                    let simple = v.as_string().is_some()
                        || v.as_object().is_some_and(|h| {
                            matches!(self.heap.object(h).kind, ObjectKind::Array(_))
                        });
                    if simple {
                        reg!(r + 1) = Value::int(0);
                    } else {
                        let (it, next) = self.open_iterator(v)?;
                        reg!(r) = it;
                        reg!(r + 1) = next;
                    }
                }
                Op::IterNext(r, target) => match self.iter_advance(reg!(r), reg!(r + 1))? {
                    Some((item, next)) => {
                        reg!(r + 2) = item;
                        if let Some(n) = next {
                            reg!(r + 1) = n;
                        }
                    }
                    None => {
                        // An exhausted iterator needs no closing.
                        if reg!(r + 1).as_object().is_some() {
                            reg!(r + 1) = Value::UNDEFINED;
                        }
                        pc = target as usize;
                    }
                },
                Op::IterSend(r, io) => {
                    let (src, state, sent) = (reg!(r), reg!(r + 1), reg!(io));
                    if state.as_object().is_none() {
                        match self.iter_advance(src, state)? {
                            Some((item, next)) => {
                                reg!(r + 2) = item;
                                if let Some(n) = next {
                                    reg!(r + 1) = n;
                                }
                                reg!(io) = Value::FALSE;
                            }
                            None => {
                                reg!(r + 2) = Value::UNDEFINED;
                                reg!(io) = Value::TRUE;
                            }
                        }
                    } else {
                        let result = self.call_value(state, src, &[sent])?;
                        if result.as_object().is_none() {
                            return Err(RuntimeError::Type("iterator result is not an object"));
                        }
                        let done = self.get_value(result, Key::Name(self.realm.done))?;
                        let done = self.to_boolean(done);
                        reg!(r + 2) = self.get_value(result, Key::Name(self.realm.value))?;
                        reg!(io) = Value::bool(done);
                        if done {
                            reg!(r + 1) = Value::UNDEFINED;
                        }
                    }
                }
                Op::IterThrow(r, io, exc) => {
                    let (src, state, thrown) = (reg!(r), reg!(r + 1), reg!(exc));
                    let method = if state.as_object().is_some() {
                        let key = self.heap.intern("throw");
                        self.get_value(src, Key::Name(key))?
                    } else {
                        Value::UNDEFINED
                    };
                    if matches!(self.callable(method), Callable::No) {
                        if state.as_object().is_some() {
                            reg!(r + 1) = Value::UNDEFINED;
                            let _ = self.close_iterator(src);
                        }
                        return Err(RuntimeError::Type(
                            "the iterator does not provide a throw method",
                        ));
                    }
                    let result = self.call_value(method, src, &[thrown])?;
                    if result.as_object().is_none() {
                        return Err(RuntimeError::Type("iterator result is not an object"));
                    }
                    let done = self.get_value(result, Key::Name(self.realm.done))?;
                    let done = self.to_boolean(done);
                    reg!(r + 2) = self.get_value(result, Key::Name(self.realm.value))?;
                    reg!(io) = Value::bool(done);
                    if done {
                        reg!(r + 1) = Value::UNDEFINED;
                    }
                }
                Op::AsyncIterThrow(r, io, exc) => {
                    let (src, thrown) = (reg!(r), reg!(exc));
                    let key = self.heap.intern("throw");
                    let method = self.get_value(src, Key::Name(key))?;
                    if matches!(self.callable(method), Callable::No) {
                        return Err(RuntimeError::Type(
                            "the iterator does not provide a throw method",
                        ));
                    }
                    reg!(io) = self.call_value(method, src, &[thrown])?;
                }
                Op::AsyncIterNext(r, io) => {
                    let (it, next, sent) = (reg!(r), reg!(r + 1), reg!(io));
                    reg!(io) = self.call_value(next, it, &[sent])?;
                }
                Op::JumpUnlessReturning(t) => {
                    if core::mem::take(&mut self.returning) {
                        // Falls through to the code that returns the value.
                    } else {
                        pc = t as usize;
                    }
                }
                Op::IterClose(r, quiet) => {
                    if reg!(r + 1).as_object().is_some() {
                        let it = reg!(r);
                        reg!(r + 1) = Value::UNDEFINED;
                        let closed = self.close_iterator(it);
                        if !quiet {
                            closed?;
                        }
                    }
                }
                Op::IterStep(r) => match self.iter_advance(reg!(r), reg!(r + 1))? {
                    Some((item, next)) => {
                        reg!(r + 2) = item;
                        if let Some(n) = next {
                            reg!(r + 1) = n;
                        }
                    }
                    None => {
                        reg!(r + 2) = Value::UNDEFINED;
                        if reg!(r + 1).as_object().is_some() {
                            reg!(r + 1) = Value::UNDEFINED;
                        }
                    }
                },
                Op::GeneratorStart(r) => {
                    let h = closure.ok_or(RuntimeError::Internal("closure"))?;
                    let regs = self.stack[base..base + proto.num_regs as usize].to_vec();
                    let protov =
                        self.object_get(h, Key::Name(self.realm.prototype), Value::object(h))?;
                    let gproto = protov.as_object().unwrap_or(self.realm.generator_prototype);
                    self.maybe_collect();
                    let g = self.heap.alloc_generator(
                        Some(gproto),
                        GeneratorData {
                            closure: h,
                            regs,
                            // Execution resumes after the `Return` that follows this op.
                            pc: pc + 1,
                            resume_dst: 0,
                            state: GeneratorState::SuspendedStart,
                            promise: None,
                            async_gen: None,
                        },
                    );
                    reg!(r) = Value::object(g);
                }
                Op::AsyncGeneratorStart(r) => {
                    let h = closure.ok_or(RuntimeError::Internal("closure"))?;
                    let regs = self.stack[base..base + proto.num_regs as usize].to_vec();
                    let protov =
                        self.object_get(h, Key::Name(self.realm.prototype), Value::object(h))?;
                    let gproto = protov
                        .as_object()
                        .unwrap_or(self.realm.async_generator_prototype);
                    self.maybe_collect();
                    let g = self.heap.alloc_generator(
                        Some(gproto),
                        GeneratorData {
                            closure: h,
                            regs,
                            pc: pc + 1,
                            resume_dst: 0,
                            state: GeneratorState::SuspendedStart,
                            promise: None,
                            async_gen: Some(Box::default()),
                        },
                    );
                    reg!(r) = Value::object(g);
                }
                Op::AsyncYield(v, d) => {
                    self.async_yielded = true;
                    let value = reg!(v);
                    let g = self
                        .frames
                        .last()
                        .and_then(|f| f.generator)
                        .ok_or(RuntimeError::Internal("yield outside of a generator"))?;
                    let regs = self.stack[base..base + proto.num_regs as usize].to_vec();
                    if let ObjectKind::Generator(data) = &mut self.heap.object_mut(g).kind {
                        data.regs = regs;
                        data.pc = pc;
                        data.resume_dst = d;
                        data.state = GeneratorState::SuspendedYield;
                    }
                    self.yielded = true;
                    if let Some(result) =
                        self.leave_frame(value, stop, &mut proto, &mut base, &mut pc, &mut closure)
                    {
                        return Ok(result);
                    }
                }
                Op::AsyncIterStart(r) => {
                    let v = reg!(r);
                    let method = if v.as_object().is_some() {
                        let key =
                            Key::Symbol(self.realm.async_iterator_symbol.heap_handle().unwrap());
                        self.get_value(v, key)?
                    } else {
                        Value::UNDEFINED
                    };
                    let is_async = !method.is_undefined() && !method.is_null();
                    let (it, next) = if is_async {
                        if matches!(self.callable(method), Callable::No) {
                            return Err(RuntimeError::Type("value is not async iterable"));
                        }
                        let it = self.call_value(method, v, &[])?;
                        if it.as_object().is_none() {
                            return Err(RuntimeError::Type("iterator is not an object"));
                        }
                        (it, self.get_value(it, Key::Name(self.realm.next))?)
                    } else {
                        self.open_any_iterator(v)?
                    };
                    reg!(r) = it;
                    reg!(r + 1) = next;
                    reg!(r + 3) = Value::bool(is_async);
                }
                Op::AsyncIterCall(r, d) => {
                    let (it, next) = (reg!(r), reg!(r + 1));
                    reg!(d) = self.call_value(next, it, &[])?;
                }
                Op::AsyncIterResult(r, io) => {
                    let result = reg!(io);
                    if result.as_object().is_none() {
                        return Err(RuntimeError::Type("iterator result is not an object"));
                    }
                    let done = self.get_value(result, Key::Name(self.realm.done))?;
                    let done = self.to_boolean(done);
                    reg!(r + 2) = self.get_value(result, Key::Name(self.realm.value))?;
                    reg!(io) = Value::bool(done);
                    if done {
                        reg!(r + 1) = Value::UNDEFINED;
                    }
                }
                Op::AsyncStart(r) => {
                    let h = closure.ok_or(RuntimeError::Internal("closure"))?;
                    let regs = self.stack[base..base + proto.num_regs as usize].to_vec();
                    self.maybe_collect();
                    let promise = self.heap.alloc_promise(Some(self.realm.promise_prototype));
                    let g = self.heap.alloc_generator(
                        None,
                        GeneratorData {
                            closure: h,
                            regs,
                            pc: pc + 1,
                            resume_dst: 0,
                            state: GeneratorState::SuspendedStart,
                            promise: Some(promise),
                            async_gen: None,
                        },
                    );
                    // Both objects stay reachable through the register while the body runs.
                    reg!(r) = Value::object(promise);
                    let pinned_at = self.pinned.len();
                    self.pinned.push(Value::object(g));
                    let step = self.async_step(g, Resume::Next, Value::UNDEFINED);
                    self.pinned.truncate(pinned_at);
                    step?;
                }
                Op::Yield(v, d) => {
                    let value = reg!(v);
                    let g = self
                        .frames
                        .last()
                        .and_then(|f| f.generator)
                        .ok_or(RuntimeError::Internal("yield outside of a generator"))?;
                    let regs = self.stack[base..base + proto.num_regs as usize].to_vec();
                    if let ObjectKind::Generator(data) = &mut self.heap.object_mut(g).kind {
                        data.regs = regs;
                        data.pc = pc;
                        data.resume_dst = d;
                        data.state = GeneratorState::SuspendedYield;
                    }
                    self.yielded = true;
                    if let Some(result) =
                        self.leave_frame(value, stop, &mut proto, &mut base, &mut pc, &mut closure)
                    {
                        return Ok(result);
                    }
                }
                Op::Unary(uop, d, s) => {
                    let v = reg!(s);
                    reg!(d) = self.unary(uop, v)?;
                }
                Op::Jump(t) => {
                    if (t as usize) < pc {
                        burn!();
                    }
                    pc = t as usize;
                }
                Op::JumpIfFalse(r, t) => {
                    if !self.to_boolean(reg!(r)) {
                        pc = t as usize;
                    }
                }
                Op::JumpIfTrue(r, t) => {
                    if self.to_boolean(reg!(r)) {
                        if (t as usize) < pc {
                            burn!();
                        }
                        pc = t as usize;
                    }
                }
                Op::JumpIfNotNullish(r, t) => {
                    let v = reg!(r);
                    if !v.is_undefined() && !v.is_null() {
                        pc = t as usize;
                    }
                }
                Op::JumpIfNullish(r, t) => {
                    let v = reg!(r);
                    if v.is_undefined() || v.is_null() {
                        pc = t as usize;
                    }
                }
                Op::JumpIfNotUndefined(r, t) => {
                    if !reg!(r).is_undefined() {
                        pc = t as usize;
                    }
                }
                Op::BoxWrap(r) => {
                    self.maybe_collect();
                    let handle = self.heap.alloc_box(reg!(r));
                    reg!(r) = Value::object(handle);
                }
                Op::BoxGet(d, b) => {
                    let handle = reg!(b)
                        .as_object()
                        .ok_or(RuntimeError::Internal("box register"))?;
                    reg!(d) = self.heap.box_get(handle);
                }
                Op::BoxSet(b, s) => {
                    let handle = reg!(b)
                        .as_object()
                        .ok_or(RuntimeError::Internal("box register"))?;
                    let v = reg!(s);
                    self.heap.box_set(handle, v);
                }
                Op::RefreshBox(r) => {
                    self.maybe_collect();
                    let handle = reg!(r)
                        .as_object()
                        .ok_or(RuntimeError::Internal("box register"))?;
                    let copy = self.heap.alloc_box(self.heap.box_get(handle));
                    reg!(r) = Value::object(copy);
                }
                Op::Closure(d, i) => {
                    self.maybe_collect();
                    let child = proto.functions[i as usize].clone();
                    let mut upvalues = Vec::with_capacity(child.upvalues.len());
                    for desc in &child.upvalues {
                        upvalues.push(match *desc {
                            UpvalueDesc::Local(r) => reg!(r)
                                .as_object()
                                .ok_or(RuntimeError::Internal("box register"))?,
                            UpvalueDesc::Upvalue(u) => {
                                let h = closure.ok_or(RuntimeError::Internal("closure"))?;
                                self.function_data(h).upvalues[u as usize]
                            }
                        });
                    }
                    let this = if child.is_arrow {
                        Some(if proto.is_script {
                            Value::UNDEFINED
                        } else {
                            reg!(0)
                        })
                    } else {
                        None
                    };
                    // Arrow functions use the `super` base of the function around them.
                    let home = match (child.is_arrow, closure) {
                        (true, Some(h)) => self.function_data(h).home,
                        _ => None,
                    };
                    let handle = self.heap.alloc_function(
                        Some(self.realm.function_prototype),
                        FunctionData {
                            proto: child,
                            upvalues,
                            this,
                            home,
                        },
                    );
                    reg!(d) = Value::object(handle);
                }
                Op::GetUpvalue(d, u) => {
                    let h = closure.ok_or(RuntimeError::Internal("closure"))?;
                    let boxed = self.function_data(h).upvalues[u as usize];
                    reg!(d) = self.heap.box_get(boxed);
                }
                Op::SetUpvalue(u, s) => {
                    let h = closure.ok_or(RuntimeError::Internal("closure"))?;
                    let boxed = self.function_data(h).upvalues[u as usize];
                    let v = reg!(s);
                    self.heap.box_set(boxed, v);
                }
                Op::LoadCallee(d) => {
                    reg!(d) = Value::object(closure.ok_or(RuntimeError::Internal("closure"))?);
                }
                Op::NewRegExp(d, p, f) => {
                    let pattern = self
                        .heap
                        .string(reg!(p).as_string().expect("string"))
                        .to_vec();
                    let flags = self.heap.string_lossy(reg!(f).as_string().expect("string"));
                    self.maybe_collect();
                    let v = regexp::create(self, &pattern, &flags)?;
                    reg!(d) = v;
                }
                Op::NewObject(d) => {
                    self.maybe_collect();
                    let h = self.heap.alloc_object(Some(self.realm.object_prototype));
                    reg!(d) = Value::object(h);
                }
                Op::NewArray(d) => {
                    self.maybe_collect();
                    let h = self
                        .heap
                        .alloc_array(Some(self.realm.array_prototype), Vec::new());
                    reg!(d) = Value::object(h);
                }
                Op::ArrayPush(a, s) => {
                    let v = reg!(s);
                    let h = reg!(a)
                        .as_object()
                        .ok_or(RuntimeError::Internal("array register"))?;
                    let items = self.array_items_mut(h)?;
                    if items.len() >= MAX_ARRAY_LEN {
                        return Err(RuntimeError::Range("invalid array length"));
                    }
                    items.push(v);
                }
                Op::ArraySpread(a, s) => {
                    let items = self.iterate(reg!(s))?;
                    let h = reg!(a)
                        .as_object()
                        .ok_or(RuntimeError::Internal("array register"))?;
                    let target = self.array_items_mut(h)?;
                    if target.len() + items.len() > MAX_ARRAY_LEN {
                        return Err(RuntimeError::Range("invalid array length"));
                    }
                    target.extend(items);
                }
                Op::GetProp(d, o, k) => {
                    let (obj, key) = (reg!(o), Key::Name(name!(k)));
                    reg!(d) = self.get_value(obj, key)?;
                }
                Op::SetProp(o, k, s) => {
                    let (obj, key, v) = (reg!(o), Key::Name(name!(k)), reg!(s));
                    self.set_value(obj, key, v)?;
                }
                Op::GetElem(d, o, kr) => {
                    let obj = reg!(o);
                    let key = self.key_of(reg!(kr))?;
                    reg!(d) = match key {
                        Key::Private(h) => self.private_get(obj, h)?,
                        _ => self.get_value(obj, key)?,
                    };
                }
                Op::SetElem(o, kr, s) => {
                    let (obj, v) = (reg!(o), reg!(s));
                    let key = self.key_of(reg!(kr))?;
                    match key {
                        Key::Private(h) => self.private_set(obj, h, v)?,
                        _ => self.set_value(obj, key, v)?,
                    }
                }
                Op::NewPrivate(d) => {
                    reg!(d) = self.heap.alloc_private_name();
                }
                Op::InitProp(o, k, s) => {
                    let h = reg!(o)
                        .as_object()
                        .ok_or(RuntimeError::Internal("object register"))?;
                    let v = reg!(s);
                    self.define_data(h, Key::Name(name!(k)), v);
                }
                Op::InitElem(o, kr, s) => {
                    let h = reg!(o)
                        .as_object()
                        .ok_or(RuntimeError::Internal("object register"))?;
                    let v = reg!(s);
                    let key = self.key_of(reg!(kr))?;
                    self.define_data(h, key, v);
                }
                Op::DefineAccessor(o, kr, f, is_setter) => {
                    let h = reg!(o)
                        .as_object()
                        .ok_or(RuntimeError::Internal("object register"))?;
                    let func = reg!(f);
                    let key = self.key_of(reg!(kr))?;
                    self.define_accessor(h, key, func, is_setter);
                }
                Op::CopyProps(o, s) => {
                    let h = reg!(o)
                        .as_object()
                        .ok_or(RuntimeError::Internal("object register"))?;
                    let src = reg!(s);
                    self.copy_props(h, src)?;
                }
                Op::Delete(d, o, kr) => {
                    let obj = reg!(o);
                    let key = self.key_of(reg!(kr))?;
                    reg!(d) = Value::bool(self.delete_value(obj, key)?);
                }
                Op::GetGlobal(d, k) => {
                    let name = name!(k);
                    reg!(d) = match self.global_get(name)? {
                        Some(v) => v,
                        None => {
                            return Err(RuntimeError::Reference(alloc::format!(
                                "{} is not defined",
                                self.heap.string_lossy(name)
                            )))
                        }
                    };
                }
                Op::SetGlobal(k, s) => {
                    let (key, v) = (PropertyKey::String(name!(k)), reg!(s));
                    self.heap.set(self.realm.global, key, v);
                }
                Op::TypeofGlobal(d, k) => {
                    let name = match self.global_get(name!(k))? {
                        Some(v) => self.type_of(v),
                        None => "undefined",
                    };
                    self.maybe_collect();
                    reg!(d) = self.heap.alloc_string(name);
                }
                Op::Call(d, first, argc) => {
                    burn!();
                    let callee = reg!(first);
                    let this = reg!(first + 1);
                    let args_at = base + first as usize + 2;
                    match self.callable(callee) {
                        Callable::Closure(handle) => {
                            self.frames.last_mut().expect("frame").pc = pc;
                            let (p, b) =
                                self.enter_closure(handle, this, args_at, argc as usize, d, false)?;
                            proto = p;
                            base = b;
                            pc = 0;
                            closure = Some(handle);
                        }
                        Callable::Native(func) => {
                            let args = self.stack[args_at..args_at + argc as usize].to_vec();
                            self.callee = callee;
                            let v = func(self, this, &args)?;
                            reg!(d) = v;
                        }
                        Callable::No => return Err(RuntimeError::Type("value is not a function")),
                    }
                }
                Op::SuperCall(d, first, argc) => {
                    burn!();
                    let callee = reg!(first);
                    let this = reg!(first + 1);
                    if argc == u16::MAX {
                        let items = self.array_items_of(reg!(first + 2))?;
                        reg!(d) = self.call_value_with(callee, this, &items, true)?;
                        continue;
                    }
                    let args_at = base + first as usize + 2;
                    match self.callable(callee) {
                        Callable::Closure(handle) => {
                            self.frames.last_mut().expect("frame").pc = pc;
                            let (p, b) =
                                self.enter_closure(handle, this, args_at, argc as usize, d, true)?;
                            proto = p;
                            base = b;
                            pc = 0;
                            closure = Some(handle);
                        }
                        Callable::Native(func) => {
                            let args = self.stack[args_at..args_at + argc as usize].to_vec();
                            self.callee = callee;
                            let v = func(self, this, &args)?;
                            reg!(d) = v;
                        }
                        Callable::No => {
                            return Err(RuntimeError::Type("super constructor is not a function"))
                        }
                    }
                }
                Op::New(d, first, argc) => {
                    burn!();
                    let callee = reg!(first);
                    let args_at = base + first as usize + 2;
                    match self.callable(callee) {
                        Callable::Closure(handle) => {
                            if self.function_data(handle).proto.is_arrow {
                                return Err(RuntimeError::Type("value is not a constructor"));
                            }
                            let protov =
                                self.object_get(handle, Key::Name(self.realm.prototype), callee)?;
                            let proto_obj =
                                protov.as_object().unwrap_or(self.realm.object_prototype);
                            self.maybe_collect();
                            let object = self.heap.alloc_object(Some(proto_obj));
                            self.frames.last_mut().expect("frame").pc = pc;
                            let (p, b) = self.enter_closure(
                                handle,
                                Value::object(object),
                                args_at,
                                argc as usize,
                                d,
                                true,
                            )?;
                            proto = p;
                            base = b;
                            pc = 0;
                            closure = Some(handle);
                        }
                        Callable::Native(func) => {
                            if proxy::is_function_proxy(self, callee) {
                                let args = self.stack[args_at..args_at + argc as usize].to_vec();
                                reg!(d) = proxy::proxy_construct(self, callee, &args)?;
                                continue;
                            }
                            let Some(callee_obj) = callee.as_object() else {
                                return Err(RuntimeError::Type("value is not a constructor"));
                            };
                            let protov = self.object_get(
                                callee_obj,
                                Key::Name(self.realm.prototype),
                                callee,
                            )?;
                            let proto_obj =
                                protov.as_object().unwrap_or(self.realm.object_prototype);
                            self.maybe_collect();
                            let object = Value::object(self.heap.alloc_object(Some(proto_obj)));
                            // The new object lives in the result register while the native runs.
                            reg!(d) = object;
                            let args = self.stack[args_at..args_at + argc as usize].to_vec();
                            self.callee = callee;
                            let result = func(self, object, &args)?;
                            if result.as_object().is_some() {
                                reg!(d) = result;
                            }
                        }
                        Callable::No => {
                            return Err(RuntimeError::Type("value is not a constructor"))
                        }
                    }
                }
                Op::Throw(r) => return Err(RuntimeError::Thrown(reg!(r))),
                Op::Return(r) => {
                    let v = reg!(r);
                    if let Some(result) =
                        self.leave_frame(v, stop, &mut proto, &mut base, &mut pc, &mut closure)
                    {
                        return Ok(result);
                    }
                }
                Op::ReturnUndefined => {
                    if let Some(result) = self.leave_frame(
                        Value::UNDEFINED,
                        stop,
                        &mut proto,
                        &mut base,
                        &mut pc,
                        &mut closure,
                    ) {
                        return Ok(result);
                    }
                }
            }
        }
    }

    /// Pops the running frame. Returns the result when the frame count reaches `stop`.
    fn leave_frame(
        &mut self,
        value: Value,
        stop: usize,
        proto: &mut Rc<Proto>,
        base: &mut usize,
        pc: &mut usize,
        closure: &mut Option<Handle>,
    ) -> Option<Value> {
        let finished = self.frames.pop().expect("frame");
        let value = if finished.construct && value.as_object().is_none() {
            self.stack[finished.base]
        } else {
            value
        };
        self.stack.truncate(finished.base);
        if self.frames.len() <= stop {
            return Some(value);
        }
        let caller = self.frames.last().expect("caller frame");
        *proto = caller.proto.clone();
        *base = caller.base;
        *pc = caller.pc;
        *closure = caller.closure;
        self.stack[*base + finished.ret_dst as usize] = value;
        None
    }

    fn function_data(&self, handle: Handle) -> &FunctionData {
        match &self.heap.object(handle).kind {
            ObjectKind::Function(data) => data,
            _ => unreachable!("handle is not a function"),
        }
    }

    fn callable(&self, v: Value) -> Callable {
        let Some(h) = v.as_object() else {
            return Callable::No;
        };
        match &self.heap.object(h).kind {
            ObjectKind::Function(_) => Callable::Closure(h),
            ObjectKind::Native(n) => Callable::Native(n.func),
            _ => Callable::No,
        }
    }

    /// Pushes a frame for a script function. Arguments are read from the stack at `args_at`.
    fn enter_closure(
        &mut self,
        handle: Handle,
        this: Value,
        args_at: usize,
        argc: usize,
        ret_dst: Reg,
        construct: bool,
    ) -> RResult<(Rc<Proto>, usize)> {
        if self.frames.len() >= MAX_FRAMES {
            return Err(RuntimeError::StackOverflow);
        }
        let data = self.function_data(handle);
        if data.proto.is_class && !construct {
            return Err(RuntimeError::Type(
                "class constructor cannot be invoked without new",
            ));
        }
        let callee_proto = data.proto.clone();
        let this = data.this.unwrap_or(this);
        let new_base = self.stack.len();
        self.stack
            .resize(new_base + callee_proto.num_regs as usize, Value::UNDEFINED);
        self.stack[new_base] = this;
        let params = callee_proto.num_params as usize;
        for i in 0..params.min(argc) {
            self.stack[new_base + 1 + i] = self.stack[args_at + i];
        }
        if callee_proto.has_rest {
            let extra: Vec<Value> = if argc > params {
                self.stack[args_at + params..args_at + argc].to_vec()
            } else {
                Vec::new()
            };
            self.maybe_collect();
            let array = self
                .heap
                .alloc_array(Some(self.realm.array_prototype), extra);
            self.stack[new_base + 1 + params] = Value::object(array);
        }
        if callee_proto.uses_arguments {
            let all = self.stack[args_at..args_at + argc].to_vec();
            self.maybe_collect();
            let array = self.heap.alloc_array(Some(self.realm.array_prototype), all);
            let slot = new_base + 1 + params + usize::from(callee_proto.has_rest);
            self.stack[slot] = Value::object(array);
        }
        self.frames.push(Frame {
            proto: callee_proto.clone(),
            closure: Some(handle),
            pc: 0,
            base: new_base,
            ret_dst,
            construct,
            generator: None,
        });
        Ok((callee_proto, new_base))
    }

    /// Calls any function value from native code.
    ///
    /// Native code must not hold unrooted heap values in Rust locals across
    /// this call, because the script may trigger a collection.
    pub fn call_value(&mut self, f: Value, this: Value, args: &[Value]) -> RResult<Value> {
        self.call_value_with(f, this, args, false)
    }

    /// Like `call_value`. With `construct` set, a class constructor may run on the
    /// given `this`, as a `super` call does.
    fn call_value_with(
        &mut self,
        f: Value,
        this: Value,
        args: &[Value],
        construct: bool,
    ) -> RResult<Value> {
        match self.callable(f) {
            Callable::No => Err(RuntimeError::Type("value is not a function")),
            Callable::Native(func) => {
                self.callee = f;
                func(self, this, args)
            }
            Callable::Closure(handle) => {
                if self.native_depth >= MAX_NATIVE_DEPTH {
                    return Err(RuntimeError::StackOverflow);
                }
                let args_at = self.stack.len();
                self.stack.extend_from_slice(args);
                let stop = self.frames.len();
                // The running frame stays where the native call was made, for stack traces.
                if let Some(frame) = self.frames.last_mut() {
                    frame.pc = self.cur_pc;
                }
                if let Err(e) = self.enter_closure(handle, this, args_at, args.len(), 0, construct)
                {
                    self.stack.truncate(args_at);
                    return Err(e);
                }
                let saved_pc = self.cur_pc;
                self.native_depth += 1;
                let result = self.dispatch(stop);
                self.native_depth -= 1;
                self.cur_pc = saved_pc;
                self.stack.truncate(args_at);
                result
            }
        }
    }

    /// Runs the collector when enough was allocated. All live values are in
    /// the register stack, the call frames, the pinned constants or the realm.
    fn maybe_collect(&mut self) {
        if self.heap.should_collect() {
            self.collect_now();
        }
    }

    /// Runs a collection and, when a memory limit is set and the live data is
    /// still over it, arranges for the script to fail with an out of memory error.
    pub(crate) fn collect_now(&mut self) {
        {
            let mut roots: Vec<Value> = self.stack.clone();
            roots.extend(self.pinned.iter().copied());
            roots.push(self.callee);
            roots.extend(self.es_modules.values().filter_map(|m| m.namespace));
            roots.extend(self.rejections.iter().map(|h| Value::object(*h)));
            for timer in &self.timers {
                roots.extend(timer.roots());
            }
            for job in &self.jobs {
                match *job {
                    Job::Reaction {
                        handler,
                        arg,
                        derived,
                        ..
                    } => {
                        roots.push(handler);
                        roots.push(arg);
                        roots.extend(derived.map(Value::object));
                    }
                    Job::Thenable {
                        promise,
                        thenable,
                        then,
                    } => {
                        roots.push(Value::object(promise));
                        roots.push(thenable);
                        roots.push(then);
                    }
                }
            }
            roots.extend(
                self.frames
                    .iter()
                    .filter_map(|f| f.closure.map(Value::object)),
            );
            // Running code keeps its constants, scripts that are no longer
            // running let theirs go.
            for frame in &self.frames {
                frame.proto.all_constants(&mut roots);
            }
            let r = &self.realm;
            for h in [
                r.object_prototype,
                r.function_prototype,
                r.array_prototype,
                r.string_prototype,
                r.number_prototype,
                r.boolean_prototype,
                r.generator_prototype,
                r.async_generator_prototype,
                r.promise_prototype,
                r.regexp_prototype,
                r.iterator_prototype,
                r.symbol_prototype,
                r.bigint_prototype,
                r.global,
            ] {
                roots.push(Value::object(h));
            }
            roots.extend(
                [
                    r.length,
                    r.prototype,
                    r.constructor,
                    r.to_string,
                    r.name,
                    r.message,
                    r.next,
                    r.done,
                    r.value,
                    r.value_of,
                ]
                .map(Value::string),
            );
            roots.extend(r.errors.map(Value::object));
            roots.extend(self.modules.iter().map(|(_, v)| *v));
            self.heap.collect(&roots);
        }
        let Some(limit) = self.heap.limit() else {
            return;
        };
        let live = self.heap.live_bytes();
        if live > limit {
            // The error is raised at the next call or backward jump, through the
            // fuel check, so the instructions stay as cheap as before.
            if self.oom == OutOfMemory::None {
                self.saved_fuel = self.fuel;
                self.fuel = 0;
                self.oom = OutOfMemory::Pending;
            }
            if live > limit + limit / 4 {
                self.oom = OutOfMemory::Fatal;
            }
        } else if self.oom == OutOfMemory::Pending {
            self.fuel = self.saved_fuel;
            self.oom = OutOfMemory::None;
        }
    }

    /// A fuel check found no fuel. A preemptible machine pauses so that the
    /// instruction runs again on `resume`, or lends one more slice to a native
    /// call that cannot be paused, up to a limit. Anything else ends the script.
    #[cold]
    fn out_of_fuel(&mut self, pc: usize) -> RResult<()> {
        if self.preemptible && self.oom == OutOfMemory::None {
            if self.native_depth == self.pause_floor {
                if let Some(frame) = self.frames.last_mut() {
                    frame.pc = pc - 1;
                }
                return Err(RuntimeError::Paused);
            }
            if self.overdraft < MAX_OVERDRAFT && self.slice > 0 {
                self.overdraft += 1;
                self.fuel = self.slice;
                return Ok(());
            }
        }
        Err(self.fuel_exhausted())
    }

    /// The error for a fuel check that found no fuel: the script ran out of
    /// instructions, or the heap is over its limit.
    #[cold]
    fn fuel_exhausted(&mut self) -> RuntimeError {
        match self.oom {
            OutOfMemory::None | OutOfMemory::Fatal => RuntimeError::Terminated,
            OutOfMemory::Pending => {
                // Raised once, the script may catch it and free memory.
                self.fuel = self.saved_fuel;
                self.oom = OutOfMemory::None;
                RuntimeError::Range("out of memory")
            }
        }
    }

    // Primitive wrapper objects

    /// The primitive inside a Number, String or Boolean object, other values unchanged.
    fn unwrap_primitive(&self, v: Value) -> Value {
        match v.as_object().map(|h| &self.heap.object(h).kind) {
            Some(ObjectKind::Wrapper(inner)) => *inner,
            _ => v,
        }
    }

    /// Turns the fresh object of `new Number(..)` and friends into a wrapper.
    fn wrap_new(&mut self, this: Value, primitive: Value, proto: Handle) -> Option<Value> {
        let h = this.as_object()?;
        let object = self.heap.object(h);
        if !matches!(object.kind, ObjectKind::Ordinary) || object.proto != Some(proto) {
            return None;
        }
        self.heap.object_mut(h).kind = ObjectKind::Wrapper(primitive);
        if let Some(s) = primitive.as_string() {
            let len = Value::number(self.heap.string(s).len() as f64);
            let key = self.heap.key("length");
            self.heap.define(
                h,
                key,
                Property::Data {
                    value: len,
                    flags: 0,
                },
            );
        }
        Some(this)
    }

    // Property access

    fn array_items_of(&self, v: Value) -> RResult<Vec<Value>> {
        match v.as_object().map(|h| &self.heap.object(h).kind) {
            Some(ObjectKind::Array(items)) => Ok(items.clone()),
            _ => Err(RuntimeError::Internal("not an array")),
        }
    }

    fn array_items_mut(&mut self, h: Handle) -> RResult<&mut Vec<Value>> {
        match &mut self.heap.object_mut(h).kind {
            ObjectKind::Array(items) => Ok(items),
            _ => Err(RuntimeError::Internal("not an array")),
        }
    }

    fn pkey(&mut self, key: Key) -> PropertyKey {
        match key {
            Key::Name(h) => PropertyKey::String(h),
            Key::Symbol(h) | Key::Private(h) => PropertyKey::Symbol(h),
            Key::Index(i) => PropertyKey::String(self.heap.intern(&number::to_string(i as f64))),
        }
    }

    fn key_of(&mut self, v: Value) -> RResult<Key> {
        match v.kind() {
            None | Some(Kind::Int) => {
                let n = v.as_number().unwrap();
                if n >= 0.0 && n < u32::MAX as f64 && number::trunc(n) == n {
                    Ok(Key::Index(n as u32))
                } else {
                    Ok(Key::Name(self.heap.intern(&number::to_string(n))))
                }
            }
            Some(Kind::String) => {
                let h = v.as_string().unwrap();
                Ok(match parse_index(self.heap.string(h)) {
                    Some(i) => Key::Index(i),
                    None => Key::Name(self.heap.intern_cell(h)),
                })
            }
            Some(Kind::Symbol) => {
                let h = v.heap_handle().unwrap();
                Ok(if self.heap.is_private_name(h) {
                    Key::Private(h)
                } else {
                    Key::Symbol(h)
                })
            }
            _ => {
                let units = self.to_string_units(v)?;
                Ok(match parse_index(&units) {
                    Some(i) => Key::Index(i),
                    None => Key::Name(self.heap.intern_utf16(units)),
                })
            }
        }
    }

    fn get_value(&mut self, obj: Value, key: Key) -> RResult<Value> {
        match obj.kind() {
            Some(Kind::Object) => self.object_get(obj.as_object().unwrap(), key, obj),
            Some(Kind::String) => {
                let h = obj.as_string().unwrap();
                match key {
                    Key::Index(i) => match self.heap.string(h).get(i as usize).copied() {
                        Some(unit) => Ok(self.heap.alloc_string_utf16(alloc::vec![unit])),
                        None => Ok(Value::UNDEFINED),
                    },
                    Key::Name(n) if n == self.realm.length => {
                        Ok(Value::number(self.heap.string(h).len() as f64))
                    }
                    _ => self.object_get(self.realm.string_prototype, key, obj),
                }
            }
            Some(Kind::Undefined | Kind::Null) => Err(RuntimeError::Type(
                "cannot read properties of null or undefined",
            )),
            Some(Kind::Bool) => self.object_get(self.realm.boolean_prototype, key, obj),
            Some(Kind::Symbol) => self.object_get(self.realm.symbol_prototype, key, obj),
            Some(Kind::BigInt) => self.object_get(self.realm.bigint_prototype, key, obj),
            None | Some(Kind::Int) => self.object_get(self.realm.number_prototype, key, obj),
        }
    }

    fn object_get(&mut self, start: Handle, key: Key, receiver: Value) -> RResult<Value> {
        let mut pk: Option<PropertyKey> = None;
        let mut current = Some(start);
        while let Some(o) = current {
            match (&self.heap.object(o).kind, key) {
                (ObjectKind::Proxy(_), _) => return self.proxy_get(o, key, receiver),
                (ObjectKind::Typed(_), Key::Index(i)) => {
                    return Ok(self
                        .typed_element(o, i as usize)
                        .unwrap_or(Value::UNDEFINED));
                }
                _ => {}
            }
            if let ObjectKind::Array(items) = &self.heap.object(o).kind {
                match key {
                    Key::Index(i) => {
                        if let Some(v) = items.get(i as usize) {
                            return Ok(*v);
                        }
                    }
                    Key::Name(n) if n == self.realm.length => {
                        return Ok(Value::number(items.len() as f64));
                    }
                    _ => {}
                }
            }
            let k = match pk {
                Some(k) => k,
                None => {
                    let k = self.pkey(key);
                    pk = Some(k);
                    k
                }
            };
            match self.heap.object(o).get_own(k).copied() {
                Some(Property::Data { value, .. }) => return Ok(value),
                Some(Property::Accessor { get, .. }) => {
                    return if get.is_undefined() {
                        Ok(Value::UNDEFINED)
                    } else {
                        self.call_value(get, receiver, &[])
                    };
                }
                None => {}
            }
            if o == start {
                if let (ObjectKind::Native(f), Key::Name(n)) = (&self.heap.object(o).kind, key) {
                    if n == self.realm.name {
                        let name = f.name;
                        return Ok(self.heap.alloc_string(name));
                    }
                    if n == self.realm.length {
                        return Ok(Value::number(0.0));
                    }
                }
                if let (ObjectKind::Function(f), Key::Name(n)) = (&self.heap.object(o).kind, key) {
                    if n == self.realm.name {
                        let name = f.proto.name.clone().unwrap_or_default();
                        return Ok(self.heap.alloc_string(&name));
                    }
                    if n == self.realm.length {
                        return Ok(Value::number(f64::from(f.proto.num_params)));
                    }
                }
            }
            if key == Key::Name(self.realm.prototype) {
                if let ObjectKind::Function(f) = &self.heap.object(o).kind {
                    if !f.proto.is_arrow {
                        return Ok(self.create_prototype_property(o));
                    }
                }
            }
            current = self.heap.object(o).proto;
        }
        Ok(Value::UNDEFINED)
    }

    /// Creates the `prototype` object of a function the first time it is read.
    fn create_prototype_property(&mut self, function: Handle) -> Value {
        if matches!(&self.heap.object(function).kind, ObjectKind::Function(f) if f.proto.is_generator)
        {
            // Generator functions have a prototype that inherits from the generator prototype.
            let parent = if matches!(&self.heap.object(function).kind, ObjectKind::Function(f) if f.proto.is_async)
            {
                self.realm.async_generator_prototype
            } else {
                self.realm.generator_prototype
            };
            let proto = self.heap.alloc_object(Some(parent));
            self.heap.define(
                function,
                PropertyKey::String(self.realm.prototype),
                Property::Data {
                    value: Value::object(proto),
                    flags: WRITABLE,
                },
            );
            return Value::object(proto);
        }
        let proto = self.heap.alloc_object(Some(self.realm.object_prototype));
        self.heap.define(
            proto,
            PropertyKey::String(self.realm.constructor),
            Property::Data {
                value: Value::object(function),
                flags: WRITABLE | CONFIGURABLE,
            },
        );
        self.heap.define(
            function,
            PropertyKey::String(self.realm.prototype),
            Property::Data {
                value: Value::object(proto),
                flags: WRITABLE,
            },
        );
        Value::object(proto)
    }

    fn set_value(&mut self, obj: Value, key: Key, value: Value) -> RResult<()> {
        match obj.kind() {
            Some(Kind::Object) => self.object_set(obj.as_object().unwrap(), key, value, obj),
            Some(Kind::Undefined | Kind::Null) => Err(RuntimeError::Type(
                "cannot set properties of null or undefined",
            )),
            // Setting a property of a primitive has no effect.
            _ => Ok(()),
        }
    }

    fn object_set(&mut self, h: Handle, key: Key, value: Value, receiver: Value) -> RResult<()> {
        match (&self.heap.object(h).kind, key) {
            (ObjectKind::Proxy(_), _) => return self.proxy_set(h, key, value, receiver),
            (ObjectKind::Typed(_), Key::Index(i)) => {
                return self.typed_store(h, i as usize, value);
            }
            _ => {}
        }
        if let ObjectKind::Array(_) = self.heap.object(h).kind {
            match key {
                Key::Index(i) => return self.set_array_index(h, i, value),
                Key::Name(n) if n == self.realm.length => return self.set_array_length(h, value),
                _ => {}
            }
        }
        let k = self.pkey(key);
        // Find the property along the chain to see whether a setter or a read only flag applies.
        let mut current = Some(h);
        while let Some(o) = current {
            match self.heap.object(o).get_own(k).copied() {
                Some(Property::Accessor { set, .. }) => {
                    if !set.is_undefined() {
                        self.call_value(set, receiver, &[value])?;
                    }
                    return Ok(());
                }
                Some(Property::Data { flags, .. }) => {
                    if flags & WRITABLE == 0 {
                        return Ok(());
                    }
                    if o == h {
                        self.heap.define(h, k, Property::Data { value, flags });
                        return Ok(());
                    }
                    break;
                }
                None => {}
            }
            current = self.heap.object(o).proto;
        }
        if self.heap.object(h).extensible {
            self.heap.define(
                h,
                k,
                Property::Data {
                    value,
                    flags: DEFAULT_FLAGS,
                },
            );
        }
        Ok(())
    }

    fn set_array_index(&mut self, h: Handle, i: u32, value: Value) -> RResult<()> {
        if self.heap.object(h).frozen {
            return Ok(());
        }
        let i = i as usize;
        let items = self.array_items_mut(h)?;
        if i < items.len() {
            items[i] = value;
        } else if i < MAX_ARRAY_LEN {
            items.resize(i, Value::UNDEFINED);
            items.push(value);
        } else {
            return Err(RuntimeError::Range("invalid array length"));
        }
        Ok(())
    }

    fn set_array_length(&mut self, h: Handle, value: Value) -> RResult<()> {
        if self.heap.object(h).frozen {
            return Ok(());
        }
        let n = self.to_number(value)?;
        if !(n >= 0.0 && number::trunc(n) == n && n < u32::MAX as f64) {
            return Err(RuntimeError::Range("invalid array length"));
        }
        if n as usize > MAX_ARRAY_LEN {
            return Err(RuntimeError::Range("invalid array length"));
        }
        self.array_items_mut(h)?
            .resize(n as usize, Value::UNDEFINED);
        Ok(())
    }

    /// Defines an own enumerable data property, as object literals do.
    fn define_data(&mut self, h: Handle, key: Key, value: Value) {
        let k = self.pkey(key);
        // A private field is writable but never listed.
        let flags = if matches!(key, Key::Private(_)) {
            WRITABLE
        } else {
            DEFAULT_FLAGS
        };
        self.heap.define(h, k, Property::Data { value, flags });
    }

    fn define_method(&mut self, h: Handle, key: Key, value: Value) {
        let k = self.pkey(key);
        // A private method cannot be assigned.
        let flags = if matches!(key, Key::Private(_)) {
            0
        } else {
            WRITABLE | CONFIGURABLE
        };
        self.heap.define(h, k, Property::Data { value, flags });
    }

    /// Reads a private member from the object or its prototype chain, where
    /// private methods and accessors live.
    fn private_get(&mut self, obj: Value, name: Handle) -> RResult<Value> {
        let Some(h) = obj.as_object() else {
            return Err(RuntimeError::Type(
                "cannot read a private member of a non object",
            ));
        };
        let k = PropertyKey::Symbol(name);
        let mut current = Some(h);
        while let Some(o) = current {
            match self.heap.object(o).get_own(k).copied() {
                Some(Property::Data { value, .. }) => return Ok(value),
                Some(Property::Accessor { get, .. }) => {
                    if get.is_undefined() {
                        return Err(RuntimeError::Type("private accessor has no getter"));
                    }
                    return self.call_value(get, obj, &[]);
                }
                None => {}
            }
            current = self.heap.object(o).proto;
        }
        Err(RuntimeError::Type(
            "object does not have the private member",
        ))
    }

    fn private_set(&mut self, obj: Value, name: Handle, value: Value) -> RResult<()> {
        let Some(h) = obj.as_object() else {
            return Err(RuntimeError::Type(
                "cannot write a private member of a non object",
            ));
        };
        let k = PropertyKey::Symbol(name);
        let mut current = Some(h);
        while let Some(o) = current {
            match self.heap.object(o).get_own(k).copied() {
                Some(Property::Data { flags, .. }) => {
                    if o != h || flags & WRITABLE == 0 {
                        return Err(RuntimeError::Type("private method is not writable"));
                    }
                    self.heap.define(h, k, Property::Data { value, flags });
                    return Ok(());
                }
                Some(Property::Accessor { set, .. }) => {
                    if set.is_undefined() {
                        return Err(RuntimeError::Type("private accessor has no setter"));
                    }
                    self.call_value(set, obj, &[value])?;
                    return Ok(());
                }
                None => {}
            }
            current = self.heap.object(o).proto;
        }
        Err(RuntimeError::Type(
            "object does not have the private member",
        ))
    }

    fn define_accessor(&mut self, h: Handle, key: Key, func: Value, is_setter: bool) {
        let k = self.pkey(key);
        let (mut get, mut set) = (Value::UNDEFINED, Value::UNDEFINED);
        if let Some(Property::Accessor { get: g, set: s, .. }) =
            self.heap.object(h).get_own(k).copied()
        {
            (get, set) = (g, s);
        }
        if is_setter {
            set = func;
        } else {
            get = func;
        }
        self.heap.define(
            h,
            k,
            Property::Accessor {
                get,
                set,
                flags: if matches!(key, Key::Private(_)) {
                    0
                } else {
                    ENUMERABLE | CONFIGURABLE
                },
            },
        );
    }

    fn delete_value(&mut self, obj: Value, key: Key) -> RResult<bool> {
        let Some(h) = obj.as_object() else {
            if obj.is_undefined() || obj.is_null() {
                return Err(RuntimeError::Type(
                    "cannot delete properties of null or undefined",
                ));
            }
            return Ok(true);
        };
        if self.is_proxy(h) {
            return self.proxy_delete(h, key);
        }
        if let (ObjectKind::Array(items), Key::Index(i)) = (&mut self.heap.object_mut(h).kind, key)
        {
            if let Some(slot) = items.get_mut(i as usize) {
                *slot = Value::UNDEFINED;
            }
            return Ok(true);
        }
        let k = self.pkey(key);
        Ok(self.heap.delete(h, k))
    }

    fn has_property(&mut self, h: Handle, key: Key) -> RResult<bool> {
        let mut pk: Option<PropertyKey> = None;
        let mut current = Some(h);
        while let Some(o) = current {
            match (&self.heap.object(o).kind, key) {
                (ObjectKind::Proxy(_), _) => return self.proxy_has(o, key),
                (ObjectKind::Typed(t), Key::Index(i)) => return Ok((i as usize) < t.length),
                _ => {}
            }
            if let ObjectKind::Array(items) = &self.heap.object(o).kind {
                match key {
                    Key::Index(i) if (i as usize) < items.len() => return Ok(true),
                    Key::Name(n) if n == self.realm.length => return Ok(true),
                    _ => {}
                }
            }
            let k = match pk {
                Some(k) => k,
                None => {
                    let k = self.pkey(key);
                    pk = Some(k);
                    k
                }
            };
            if self.heap.object(o).get_own(k).is_some() {
                return Ok(true);
            }
            current = self.heap.object(o).proto;
        }
        Ok(false)
    }

    /// The own enumerable properties of an object as (key, value or getter) pairs.
    fn own_enumerable(&mut self, h: Handle) -> Vec<(PropertyKey, Property)> {
        if self.is_proxy(h) {
            return self.proxy_enumerable(h);
        }
        let mut out = Vec::new();
        let typed = self.typed_values(h);
        let array_items = match &self.heap.object(h).kind {
            ObjectKind::Array(items) => Some(items.clone()),
            _ if !typed.is_empty() => Some(typed),
            _ => None,
        };
        if let Some(values) = array_items {
            for (i, v) in values.into_iter().enumerate() {
                let k = PropertyKey::String(self.heap.intern(&number::to_string(i as f64)));
                out.push((
                    k,
                    Property::Data {
                        value: v,
                        flags: DEFAULT_FLAGS,
                    },
                ));
            }
        }
        let object = self.heap.object(h);
        for k in object.own_keys() {
            if let Some(p) = object.get_own(k).copied() {
                let flags = match p {
                    Property::Data { flags, .. } | Property::Accessor { flags, .. } => flags,
                };
                if flags & ENUMERABLE != 0 {
                    out.push((k, p));
                }
            }
        }
        out
    }

    fn copy_props(&mut self, target: Handle, src: Value) -> RResult<()> {
        let Some(from) = src.as_object() else {
            return Ok(());
        };
        for (k, p) in self.own_enumerable(from) {
            if matches!(k, PropertyKey::Symbol(_)) && false {
                continue;
            }
            let value = match p {
                Property::Data { value, .. } => value,
                Property::Accessor { get, .. } => {
                    if get.is_undefined() {
                        Value::UNDEFINED
                    } else {
                        self.call_value(get, src, &[])?
                    }
                }
            };
            self.heap.define(
                target,
                k,
                Property::Data {
                    value,
                    flags: DEFAULT_FLAGS,
                },
            );
        }
        Ok(())
    }

    /// The elements of an iterable value, for spread. Arrays and strings so far.
    /// Resumes a generator for `next`, `return` or `throw`.
    fn generator_resume(&mut self, this: Value, mode: Resume, arg: Value) -> RResult<Value> {
        let (value, done) = self.generator_resume_raw(this, mode, arg)?;
        Ok(self.iter_result(value, done))
    }

    /// Resumes a generator and returns the value and whether it finished.
    fn generator_resume_raw(
        &mut self,
        this: Value,
        mode: Resume,
        arg: Value,
    ) -> RResult<(Value, bool)> {
        let g = this
            .as_object()
            .filter(|h| matches!(self.heap.object(*h).kind, ObjectKind::Generator(_)))
            .ok_or(RuntimeError::Type("receiver is not a generator"))?;
        let ObjectKind::Generator(data) = &mut self.heap.object_mut(g).kind else {
            unreachable!("checked above");
        };
        let (state, closure) = (data.state, data.closure);
        match (state, mode) {
            (GeneratorState::Running, _) => {
                return Err(RuntimeError::Type("generator is already running"))
            }
            (GeneratorState::Done, Resume::Next) => return Ok((Value::UNDEFINED, true)),
            (GeneratorState::Done, Resume::Return) => return Ok((arg, true)),
            (GeneratorState::Done, Resume::Throw) => return Err(RuntimeError::Thrown(arg)),
            (GeneratorState::SuspendedStart, Resume::Return) => {
                data.state = GeneratorState::Done;
                data.regs = Vec::new();
                return Ok((arg, true));
            }
            (GeneratorState::SuspendedStart, Resume::Throw) => {
                data.state = GeneratorState::Done;
                data.regs = Vec::new();
                return Err(RuntimeError::Thrown(arg));
            }
            _ => {}
        }
        if self.native_depth >= MAX_NATIVE_DEPTH || self.frames.len() >= MAX_FRAMES {
            return Err(RuntimeError::StackOverflow);
        }
        if state == GeneratorState::SuspendedYield && mode != Resume::Throw {
            // The value lands where the yield expression's result goes. After a
            // return the code that follows the yield returns it.
            let dst = data.resume_dst as usize;
            data.regs[dst] = arg;
            self.returning = mode == Resume::Return;
        }
        data.state = GeneratorState::Running;
        let regs = core::mem::take(&mut data.regs);
        let pc = data.pc;
        let proto = self.function_data(closure).proto.clone();
        let base = self.stack.len();
        self.stack.extend_from_slice(&regs);
        self.frames.push(Frame {
            proto,
            closure: Some(closure),
            pc,
            base,
            ret_dst: 0,
            construct: false,
            generator: Some(g),
        });
        let stop = self.frames.len() - 1;
        let saved_pc = self.cur_pc;
        self.native_depth += 1;
        self.yielded = false;
        self.async_yielded = false;
        let result = if mode == Resume::Throw && !self.unwind(arg, stop) {
            Err(RuntimeError::Thrown(arg))
        } else {
            self.dispatch(stop)
        };
        self.native_depth -= 1;
        self.cur_pc = saved_pc;
        self.stack.truncate(base);
        self.returning = false;
        let yielded = core::mem::take(&mut self.yielded);
        match result {
            Ok(v) => {
                if !yielded {
                    if let ObjectKind::Generator(data) = &mut self.heap.object_mut(g).kind {
                        data.state = GeneratorState::Done;
                        data.regs = Vec::new();
                    }
                }
                Ok((v, !yielded))
            }
            Err(e) => {
                if let ObjectKind::Generator(data) = &mut self.heap.object_mut(g).kind {
                    data.state = GeneratorState::Done;
                    data.regs = Vec::new();
                }
                Err(e)
            }
        }
    }

    /// Makes the `{value, done}` object that iterators return.
    fn iter_result(&mut self, value: Value, done: bool) -> Value {
        let object = self.heap.alloc_object(Some(self.realm.object_prototype));
        let (vk, dk) = (self.realm.value, self.realm.done);
        self.define_data(object, Key::Name(vk), value);
        self.define_data(object, Key::Name(dk), Value::bool(done));
        Value::object(object)
    }

    /// Like `open_iterator` but also accepts strings, for `for await`.
    fn open_any_iterator(&mut self, value: Value) -> RResult<(Value, Value)> {
        if value.as_string().is_none() {
            return self.open_iterator(value);
        }
        let key = Key::Symbol(self.realm.iterator_symbol.heap_handle().unwrap());
        let method = self.get_value(value, key)?;
        let it = self.call_value(method, value, &[])?;
        let next = self.get_value(it, Key::Name(self.realm.next))?;
        Ok((it, next))
    }

    /// Gets an iterator from `value[Symbol.iterator]()`, with its `next` method.
    fn open_iterator(&mut self, value: Value) -> RResult<(Value, Value)> {
        let not_iterable = RuntimeError::Type("value is not iterable");
        if value.as_object().is_none() {
            return Err(not_iterable);
        }
        let method = self.get_value(
            value,
            Key::Symbol(self.realm.iterator_symbol.heap_handle().unwrap()),
        )?;
        if !matches!(
            self.callable(method),
            Callable::Closure(_) | Callable::Native(_)
        ) {
            return Err(not_iterable);
        }
        let it = self.call_value(method, value, &[])?;
        if it.as_object().is_none() {
            return Err(RuntimeError::Type("iterator is not an object"));
        }
        let next = self.get_value(it, Key::Name(self.realm.next))?;
        Ok((it, next))
    }

    /// Calls the `return` method of an iterator that a loop leaves early.
    fn close_iterator(&mut self, it: Value) -> RResult<()> {
        let name = self.heap.intern("return");
        let method = self.get_value(it, Key::Name(name))?;
        if method.is_undefined() || method.is_null() {
            return Ok(());
        }
        let result = self.call_value(method, it, &[])?;
        if result.as_object().is_none() {
            return Err(RuntimeError::Type(
                "iterator return result is not an object",
            ));
        }
        Ok(())
    }

    /// Advances an iteration started by `IterStart`. For arrays and strings the
    /// second register is the position, for other iterators it is the `next`
    /// method. Returns the item and the new value of the second register.
    fn iter_advance(
        &mut self,
        src: Value,
        state: Value,
    ) -> RResult<Option<(Value, Option<Value>)>> {
        if state.as_object().is_none() {
            let pos = state.as_number().unwrap_or(0.0) as usize;
            return Ok(self
                .iter_step(src, pos)
                .map(|(item, next)| (item, Some(Value::int(next as i32)))));
        }
        let result = self.call_value(state, src, &[])?;
        if result.as_object().is_none() {
            return Err(RuntimeError::Type("iterator result is not an object"));
        }
        let done = self.get_value(result, Key::Name(self.realm.done))?;
        if self.to_boolean(done) {
            return Ok(None);
        }
        let item = self.get_value(result, Key::Name(self.realm.value))?;
        Ok(Some((item, None)))
    }

    /// The item at `pos` of an array or string and the position after it.
    fn iter_step(&mut self, src: Value, pos: usize) -> Option<(Value, usize)> {
        if let Some(h) = src.as_object() {
            if let ObjectKind::Array(items) = &self.heap.object(h).kind {
                return items.get(pos).map(|v| (*v, pos + 1));
            }
            return None;
        }
        let h = src.as_string()?;
        let units = self.heap.string(h);
        let first = *units.get(pos)?;
        let width = match units.get(pos + 1) {
            Some(low) if (0xD800..0xDC00).contains(&first) && (0xDC00..0xE000).contains(low) => 2,
            _ => 1,
        };
        let piece = units[pos..pos + width].to_vec();
        Some((self.heap.alloc_string_utf16(piece), pos + width))
    }

    /// The enumerable string keys that `for in` visits: own keys first, then inherited ones.
    fn for_in_keys(&mut self, v: Value) -> Vec<Value> {
        let mut keys: Vec<Value> = Vec::new();
        if let Some(h) = v.as_string() {
            for i in 0..self.heap.string(h).len() {
                let k = self.heap.intern(&number::to_string(i as f64));
                keys.push(Value::string(k));
            }
            return keys;
        }
        let mut current = v.as_object();
        while let Some(o) = current {
            for (k, p) in self.own_enumerable(o) {
                let PropertyKey::String(name) = k else {
                    continue;
                };
                let _ = p;
                let value = Value::string(name);
                if !keys.contains(&value) {
                    keys.push(value);
                }
            }
            current = self.heap.object(o).proto;
        }
        keys
    }

    fn iterate(&mut self, v: Value) -> RResult<Vec<Value>> {
        if let Some(h) = v.as_object() {
            if let ObjectKind::Array(items) = &self.heap.object(h).kind {
                return Ok(items.clone());
            }
            if let ObjectKind::Typed(_) = &self.heap.object(h).kind {
                return Ok(self.typed_values(h));
            }
        }
        if let Some(h) = v.as_string() {
            let units = self.heap.string(h).to_vec();
            let mut out = Vec::new();
            for ch in char::decode_utf16(units) {
                let mut buf = [0u16; 2];
                let encoded: Vec<u16> = match ch {
                    Ok(c) => c.encode_utf16(&mut buf).to_vec(),
                    Err(e) => alloc::vec![e.unpaired_surrogate()],
                };
                out.push(self.heap.alloc_string_utf16(encoded));
            }
            return Ok(out);
        }
        let (it, next) = self.open_iterator(v)?;
        // The items are kept in the pinned list so a collection cannot free them.
        let base = self.pinned.len();
        self.pinned.push(it);
        self.pinned.push(next);
        let result = loop {
            match self.iter_advance(it, next) {
                Ok(Some((item, _))) => {
                    if self.pinned.len() - base > MAX_ARRAY_LEN {
                        break Err(RuntimeError::Range("iterator produced too many items"));
                    }
                    self.pinned.push(item);
                }
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        let items = self.pinned.split_off(base + 2);
        self.pinned.truncate(base);
        result.map(|()| items)
    }

    fn global_get(&mut self, name: Handle) -> RResult<Option<Value>> {
        let key = PropertyKey::String(name);
        let global = self.realm.global;
        match self.heap.lookup(global, key).copied() {
            Some(Property::Data { value, .. }) => Ok(Some(value)),
            Some(Property::Accessor { get, .. }) => {
                if get.is_undefined() {
                    Ok(Some(Value::UNDEFINED))
                } else {
                    self.call_value(get, Value::object(global), &[]).map(Some)
                }
            }
            None => Ok(None),
        }
    }

    // Operators

    fn binary(&mut self, op: BinOp, x: Value, y: Value) -> RResult<Value> {
        use BinOp::*;
        if x.kind() == Some(Kind::BigInt) || y.kind() == Some(Kind::BigInt) {
            if let Some(v) = self.bigint_binary(op, x, y)? {
                return Ok(v);
            }
        }
        match op {
            Add => {
                let (a, b) = (self.primitive_of(x)?, self.primitive_of(y)?);
                if a.kind() == Some(Kind::String) || b.kind() == Some(Kind::String) {
                    let mut units = self.to_string_units(a)?;
                    units.extend(self.to_string_units(b)?);
                    if units.len() > MAX_STRING_LEN {
                        return Err(RuntimeError::Range("invalid string length"));
                    }
                    self.maybe_collect();
                    return Ok(self.heap.alloc_string_utf16(units));
                }
                Ok(Value::number(self.to_number(a)? + self.to_number(b)?))
            }
            StrictEq => Ok(Value::bool(self.strict_equals(x, y))),
            StrictNe => Ok(Value::bool(!self.strict_equals(x, y))),
            Eq => Ok(Value::bool(self.loose_equals(x, y)?)),
            Ne => Ok(Value::bool(!self.loose_equals(x, y)?)),
            In => {
                let Some(h) = y.as_object() else {
                    return Err(RuntimeError::Type("right side of in is not an object"));
                };
                let key = self.key_of(x)?;
                Ok(Value::bool(self.has_property(h, key)?))
            }
            InstanceOf => {
                if let Some(h) = y.as_object() {
                    let key = Key::Symbol(self.realm.well_known[2].heap_handle().unwrap());
                    let method = self.object_get(h, key, y)?;
                    if !method.is_undefined() && !method.is_null() {
                        let result = self.call_value(method, y, &[x])?;
                        return Ok(Value::bool(self.to_boolean(result)));
                    }
                }
                let Some(ctor) = y.as_object().filter(|h| {
                    !matches!(
                        self.heap.object(*h).kind,
                        ObjectKind::Ordinary | ObjectKind::Array(_)
                    )
                }) else {
                    return Err(RuntimeError::Type(
                        "right side of instanceof is not callable",
                    ));
                };
                let proto = self.object_get(ctor, Key::Name(self.realm.prototype), y)?;
                let Some(target) = proto.as_object() else {
                    return Err(RuntimeError::Type("prototype is not an object"));
                };
                let mut current = x.as_object().and_then(|h| self.heap.object(h).proto);
                while let Some(o) = current {
                    if o == target {
                        return Ok(Value::TRUE);
                    }
                    current = self.heap.object(o).proto;
                }
                Ok(Value::FALSE)
            }
            Lt | Le | Gt | Ge => {
                let (a, b) = (self.primitive_of(x)?, self.primitive_of(y)?);
                if let (Some(p), Some(q)) = (a.as_string(), b.as_string()) {
                    let ord = self.heap.string(p).cmp(self.heap.string(q));
                    return Ok(Value::bool(match op {
                        Lt => ord.is_lt(),
                        Le => ord.is_le(),
                        Gt => ord.is_gt(),
                        _ => ord.is_ge(),
                    }));
                }
                let (p, q) = (self.to_number(a)?, self.to_number(b)?);
                Ok(number_op(op, p, q).unwrap_or(Value::FALSE))
            }
            Exp => {
                let (p, q) = (self.to_number(x)?, self.to_number(y)?);
                number_op(op, p, q).ok_or(RuntimeError::Unsupported("non integer exponent"))
            }
            _ => {
                let (p, q) = (self.to_number(x)?, self.to_number(y)?);
                Ok(number_op(op, p, q).expect("numeric operator"))
            }
        }
    }

    fn unary(&mut self, op: UnOp, v: Value) -> RResult<Value> {
        if v.kind() == Some(Kind::BigInt) {
            if let Some(r) = self.bigint_unary(op, v)? {
                return Ok(r);
            }
        }
        Ok(match op {
            UnOp::Neg => Value::number(-self.to_number(v)?),
            UnOp::ToNumber => Value::number(self.to_number(v)?),
            UnOp::ToNumeric => {
                let p = self.primitive_with(v, Hint::Number)?;
                if p.kind() == Some(Kind::BigInt) {
                    p
                } else {
                    Value::number(self.to_number(p)?)
                }
            }
            UnOp::Not => Value::bool(!self.to_boolean(v)),
            UnOp::BitNot => Value::int(!number::to_int32(self.to_number(v)?)),
            UnOp::ToStr => {
                if v.as_string().is_some() {
                    return Ok(v);
                }
                let p = self.primitive_with(v, Hint::String)?;
                let units = self.to_string_units(p)?;
                self.heap.alloc_string_utf16(units)
            }
            UnOp::Typeof => {
                let name = self.type_of(v);
                self.maybe_collect();
                self.heap.alloc_string(name)
            }
        })
    }

    // Built in objects

    fn define_native(&mut self, target: Handle, name: &'static str, func: NativeFn) -> Handle {
        let f = self.heap.alloc_native(
            Some(self.realm.function_prototype),
            NativeFunction::new(name, func),
        );
        let key = self.heap.key(name);
        self.heap.define(
            target,
            key,
            Property::Data {
                value: Value::object(f),
                flags: WRITABLE | CONFIGURABLE,
            },
        );
        f
    }

    fn define_value(&mut self, target: Handle, name: &str, value: Value) {
        let key = self.heap.key(name);
        self.heap.define(
            target,
            key,
            Property::Data {
                value,
                flags: WRITABLE | CONFIGURABLE,
            },
        );
    }

    fn install_builtins(&mut self) {
        let r = &self.realm;
        let (op, fp, ap, global) = (
            r.object_prototype,
            r.function_prototype,
            r.array_prototype,
            r.global,
        );
        self.define_native(op, "hasOwnProperty", builtin_has_own_property);
        self.define_native(fp, "call", builtin_call);
        self.define_native(fp, "apply", builtin_apply);
        self.define_native(ap, "push", builtin_push);
        self.define_native(ap, "pop", builtin_pop);
        self.define_native(ap, "join", builtin_join);
        self.define_native(ap, "toString", builtin_join);
        self.define_native(op, "toString", builtin_object_to_string);
        self.define_native(fp, "toString", builtin_function_to_string);

        let error_proto = self.realm.errors[0];
        self.define_native(error_proto, "toString", builtin_error_to_string);
        let ctors: [NativeFn; 5] = [
            builtin_error,
            builtin_type_error,
            builtin_reference_error,
            builtin_range_error,
            builtin_syntax_error,
        ];
        for (i, ctor) in ctors.into_iter().enumerate() {
            let proto = self.realm.errors[i];
            let f = self.define_native(global, ERROR_NAMES[i], ctor);
            self.define_value(f, "prototype", Value::object(proto));
            self.define_value(proto, "constructor", Value::object(f));
            let name = self.heap.alloc_string(ERROR_NAMES[i]);
            self.define_value(proto, "name", name);
            let empty = self.heap.alloc_string("");
            self.define_value(proto, "message", empty);
        }

        let object_ctor = self.define_native(global, "Object", builtin_object);
        self.define_native(object_ctor, "keys", builtin_object_keys);
        self.define_value(object_ctor, "prototype", Value::object(op));
        self.define_value(op, "constructor", Value::object(object_ctor));

        let array_ctor = self.define_native(global, "Array", builtin_array);
        self.define_native(array_ctor, "isArray", builtin_is_array);
        self.define_value(array_ctor, "prototype", Value::object(ap));
        self.define_value(ap, "constructor", Value::object(array_ctor));

        let gp = self.realm.generator_prototype;
        self.define_native(gp, "next", generator_next);
        self.define_native(gp, "return", generator_return);
        self.define_native(gp, "throw", generator_throw);
        let iter_fn = self.heap.alloc_native(
            Some(self.realm.function_prototype),
            NativeFunction::new("[Symbol.iterator]", return_this),
        );
        let sym = self.realm.iterator_symbol.heap_handle().unwrap();
        self.heap.define(
            gp,
            PropertyKey::Symbol(sym),
            Property::Data {
                value: Value::object(iter_fn),
                flags: WRITABLE | CONFIGURABLE,
            },
        );

        let agp = self.realm.async_generator_prototype;
        self.define_native(agp, "next", async_generator_next);
        self.define_native(agp, "return", async_generator_return);
        self.define_native(agp, "throw", async_generator_throw);
        let async_iter_fn = self.heap.alloc_native(
            Some(self.realm.function_prototype),
            NativeFunction::new("[Symbol.asyncIterator]", return_this),
        );
        let async_sym = self.realm.async_iterator_symbol.heap_handle().unwrap();
        self.heap.define(
            agp,
            PropertyKey::Symbol(async_sym),
            Property::Data {
                value: Value::object(async_iter_fn),
                flags: WRITABLE | CONFIGURABLE,
            },
        );

        let pp = self.realm.promise_prototype;
        let promise_ctor = self.define_native(global, "Promise", promise_constructor);
        self.define_native(pp, "then", promise_then);
        self.define_native(pp, "catch", promise_catch);
        self.define_native(pp, "finally", promise_finally);
        self.define_native(promise_ctor, "resolve", promise_resolve_static);
        self.define_native(promise_ctor, "reject", promise_reject_static);
        self.define_native(promise_ctor, "all", promise_all);
        self.define_native(promise_ctor, "allSettled", promise_all_settled);
        self.define_native(promise_ctor, "race", promise_race);
        self.define_native(promise_ctor, "any", promise_any);
        self.define_value(promise_ctor, "prototype", Value::object(pp));
        self.define_value(pp, "constructor", Value::object(promise_ctor));
        self.define_native(global, "queueMicrotask", queue_microtask);

        let symbol_ctor = self.define_native(global, "Symbol", builtin_symbol);
        let iterator = self.realm.iterator_symbol;
        self.define_value(symbol_ctor, "iterator", iterator);
        let async_iterator = self.realm.async_iterator_symbol;
        self.define_value(symbol_ctor, "asyncIterator", async_iterator);

        self.define_value(global, "globalThis", Value::object(global));
        numbers::install(self);
        strings::install(self);
        arrays::install(self);
        objects::install(self);
        json::install(self);
        collections::install(self);
        date::install(self);
        regexp::install(self);
        symbols::install(self);
        console::install(self);
        timers::install(self);
        modules::install(self);
        esmodules::install(self);
        typed::install(self);
        reflect::install(self);
        extras::install(self);
        proxy::install(self);
        bigints::install(self);
    }

    // Conversions

    pub fn type_of(&self, v: Value) -> &'static str {
        match v.kind() {
            None | Some(Kind::Int) => "number",
            Some(Kind::Undefined) => "undefined",
            Some(Kind::Null) => "object",
            Some(Kind::Bool) => "boolean",
            Some(Kind::String) => "string",
            Some(Kind::Symbol) => "symbol",
            Some(Kind::BigInt) => "bigint",
            Some(Kind::Object) => match self.heap.object(v.as_object().unwrap()).kind {
                ObjectKind::Function(_) | ObjectKind::Native(_) => "function",
                _ => "object",
            },
        }
    }

    pub fn to_boolean(&self, v: Value) -> bool {
        match v.kind() {
            None | Some(Kind::Int) => {
                let n = v.as_number().unwrap();
                !(n == 0.0 || n.is_nan())
            }
            Some(Kind::Undefined | Kind::Null) => false,
            Some(Kind::Bool) => v.as_bool().unwrap(),
            Some(Kind::String) => !self.heap.string(v.as_string().unwrap()).is_empty(),
            Some(Kind::Object | Kind::Symbol) => true,
            Some(Kind::BigInt) => !self.heap.bigint(v.as_bigint().unwrap()).is_zero(),
        }
    }

    /// Objects become strings, the only primitive form they have so far.
    fn primitive_of(&mut self, v: Value) -> RResult<Value> {
        self.primitive_with(v, Hint::Default)
    }

    /// ToPrimitive. Dates prefer their text form unless a number is asked for.
    fn primitive_with(&mut self, v: Value, hint: Hint) -> RResult<Value> {
        let Some(h) = v.as_object() else {
            return Ok(v);
        };
        let exotic = Key::Symbol(self.realm.well_known[0].heap_handle().unwrap());
        let method = self.object_get(h, exotic, v)?;
        if !method.is_undefined() && !method.is_null() {
            if matches!(self.callable(method), Callable::No) {
                return Err(RuntimeError::Type("Symbol.toPrimitive is not a function"));
            }
            let hint_text = match hint {
                Hint::Default => "default",
                Hint::Number => "number",
                Hint::String => "string",
            };
            let hint_value = self.heap.alloc_string(hint_text);
            let result = self.call_value(method, v, &[hint_value])?;
            if result.as_object().is_some() {
                return Err(RuntimeError::Type(
                    "cannot convert object to primitive value",
                ));
            }
            return Ok(result);
        }
        let is_date = matches!(self.heap.object(h).kind, ObjectKind::Date(_));
        let string_first = hint == Hint::String || (hint == Hint::Default && is_date);
        let names = if string_first {
            [self.realm.to_string, self.realm.value_of]
        } else {
            [self.realm.value_of, self.realm.to_string]
        };
        for name in names {
            let method = self.object_get(h, Key::Name(name), v)?;
            if !matches!(
                self.callable(method),
                Callable::Closure(_) | Callable::Native(_)
            ) {
                continue;
            }
            let result = self.call_value(method, v, &[])?;
            if result.as_object().is_none() {
                return Ok(result);
            }
        }
        Err(RuntimeError::Type(
            "cannot convert object to primitive value",
        ))
    }

    /// ToString that runs a `toString` method when the object has one.
    pub fn string_of(&mut self, v: Value) -> RResult<JsString> {
        if let Some(h) = v.as_object() {
            let method = self.object_get(h, Key::Name(self.realm.to_string), v)?;
            if matches!(
                self.callable(method),
                Callable::Closure(_) | Callable::Native(_)
            ) {
                let result = self.call_value(method, v, &[])?;
                if result.as_object().is_none() {
                    return self.to_string_units(result);
                }
            }
        }
        self.to_string_units(v)
    }

    pub fn to_number(&mut self, v: Value) -> RResult<f64> {
        match v.kind() {
            None | Some(Kind::Int) => Ok(v.as_number().unwrap()),
            Some(Kind::Undefined) => Ok(f64::NAN),
            Some(Kind::Null) => Ok(0.0),
            Some(Kind::Bool) => Ok(if v.as_bool().unwrap() { 1.0 } else { 0.0 }),
            Some(Kind::String) => {
                let text = self.heap.string_lossy(v.as_string().unwrap());
                Ok(number::parse(&text))
            }
            Some(Kind::Symbol) => Err(RuntimeError::Type("cannot convert a symbol to a number")),
            Some(Kind::BigInt) => Err(RuntimeError::Type("cannot convert a BigInt to a number")),
            Some(Kind::Object) => {
                let p = self.primitive_with(v, Hint::Number)?;
                self.to_number(p)
            }
        }
    }

    pub fn to_string_units(&self, v: Value) -> RResult<JsString> {
        self.to_string_depth(v, 0)
    }

    fn to_string_depth(&self, v: Value, depth: u32) -> RResult<JsString> {
        let text = |s: &str| Ok(s.encode_utf16().collect());
        match v.kind() {
            None | Some(Kind::Int) => text(&number::to_string(v.as_number().unwrap())),
            Some(Kind::Undefined) => text("undefined"),
            Some(Kind::Null) => text("null"),
            Some(Kind::Bool) => text(if v.as_bool().unwrap() {
                "true"
            } else {
                "false"
            }),
            Some(Kind::String) => Ok(self.heap.string(v.as_string().unwrap()).to_vec()),
            Some(Kind::Symbol) => Err(RuntimeError::Type("cannot convert a symbol to a string")),
            Some(Kind::BigInt) => text(&self.heap.bigint(v.as_bigint().unwrap()).to_decimal()),
            Some(Kind::Object) => {
                let handle = v.as_object().unwrap();
                match &self.heap.object(handle).kind {
                    ObjectKind::Array(items) if depth < 16 => {
                        let mut out = JsString::new();
                        for (i, item) in items.iter().enumerate() {
                            if i > 0 {
                                out.push(b',' as u16);
                            }
                            if !item.is_undefined() && !item.is_null() {
                                out.extend(self.to_string_depth(*item, depth + 1)?);
                            }
                        }
                        Ok(out)
                    }
                    ObjectKind::Array(_) => Ok(JsString::new()),
                    ObjectKind::Ordinary => text("[object Object]"),
                    ObjectKind::Typed(_) => {
                        let mut out = JsString::new();
                        for (i, item) in self.typed_texts(handle).iter().enumerate() {
                            if i > 0 {
                                out.push(b',' as u16);
                            }
                            out.extend(item.encode_utf16());
                        }
                        Ok(out)
                    }
                    ObjectKind::Proxy(_) => text("[object Object]"),
                    ObjectKind::Buffer(_) => text("[object ArrayBuffer]"),
                    ObjectKind::DataView(_) => text("[object DataView]"),
                    ObjectKind::Generator(_) => text("[object Generator]"),
                    ObjectKind::Promise(_) => text("[object Promise]"),
                    ObjectKind::Date(t) => text(&date::full(*t)),
                    ObjectKind::RegExp(r) => {
                        let mut out: JsString = "/".encode_utf16().collect();
                        out.extend_from_slice(&r.source);
                        out.extend(alloc::format!("/{}", r.flags).encode_utf16());
                        Ok(out)
                    }
                    ObjectKind::Collection(c) => text(match (c.weak, c.is_set) {
                        (false, false) => "[object Map]",
                        (false, true) => "[object Set]",
                        (true, false) => "[object WeakMap]",
                        (true, true) => "[object WeakSet]",
                    }),
                    ObjectKind::CollectionIter(_) | ObjectKind::ListIter(_) => {
                        text("[object Iterator]")
                    }
                    ObjectKind::Wrapper(inner) => self.to_string_depth(*inner, depth + 1),
                    ObjectKind::Native(n) => {
                        text(&alloc::format!("function {}() {{ [native code] }}", n.name))
                    }
                    ObjectKind::Function(f) => {
                        let name = f.proto.name.as_deref().unwrap_or("");
                        text(&alloc::format!("function {name}() {{ [code] }}"))
                    }
                }
            }
        }
    }

    /// Text of any value for display, never failing.
    pub fn display(&mut self, v: Value) -> String {
        if v.kind() == Some(Kind::Symbol) {
            let description = v
                .heap_handle()
                .and_then(|h| self.heap.symbol_description(h))
                .map(|d| self.heap.string_lossy(d))
                .unwrap_or_default();
            return alloc::format!("Symbol({description})");
        }
        let units = self.string_of(v).or_else(|_| self.to_string_units(v));
        match units {
            Ok(units) => String::from_utf16_lossy(&units),
            Err(_) => String::from("Symbol()"),
        }
    }

    pub fn strict_equals(&self, x: Value, y: Value) -> bool {
        if let (Some(a), Some(b)) = (x.as_number(), y.as_number()) {
            return a == b;
        }
        if let (Some(a), Some(b)) = (x.as_string(), y.as_string()) {
            return self.heap.string(a) == self.heap.string(b);
        }
        if let (Some(a), Some(b)) = (x.as_bigint(), y.as_bigint()) {
            return self.heap.bigint(a) == self.heap.bigint(b);
        }
        x == y
    }

    fn loose_equals(&mut self, x: Value, y: Value) -> RResult<bool> {
        let nullish = |v: Value| v.is_undefined() || v.is_null();
        if nullish(x) || nullish(y) {
            return Ok(nullish(x) && nullish(y));
        }
        if x.kind() == y.kind() || (x.is_number() && y.is_number()) {
            return Ok(self.strict_equals(x, y));
        }
        if x.kind() == Some(Kind::BigInt) || y.kind() == Some(Kind::BigInt) {
            return Ok(self
                .bigint_binary(BinOp::Eq, x, y)?
                .is_some_and(|v| v == Value::TRUE));
        }
        let is_str = |v: Value| v.kind() == Some(Kind::String);
        if (x.is_number() && is_str(y))
            || (is_str(x) && y.is_number())
            || x.kind() == Some(Kind::Bool)
            || y.kind() == Some(Kind::Bool)
        {
            return Ok(self.to_number(x)? == self.to_number(y)?);
        }
        if x.as_object().is_some() && y.as_object().is_none() {
            let p = self.primitive_of(x)?;
            return self.loose_equals(p, y);
        }
        if y.as_object().is_some() && x.as_object().is_none() {
            let p = self.primitive_of(y)?;
            return self.loose_equals(x, p);
        }
        Ok(false)
    }
}

enum Callable {
    Closure(Handle),
    Native(NativeFn),
    No,
}

// Built in functions

fn builtin_has_own_property(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let key = vm.key_of(args.first().copied().unwrap_or(Value::UNDEFINED))?;
    let Some(h) = this.as_object() else {
        return Ok(Value::FALSE);
    };
    if let ObjectKind::Array(items) = &vm.heap.object(h).kind {
        match key {
            Key::Index(i) if (i as usize) < items.len() => return Ok(Value::TRUE),
            Key::Name(n) if n == vm.realm.length => return Ok(Value::TRUE),
            _ => {}
        }
    }
    let k = vm.pkey(key);
    Ok(Value::bool(vm.heap.object(h).get_own(k).is_some()))
}

fn builtin_call(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let new_this = args.first().copied().unwrap_or(Value::UNDEFINED);
    let rest = args.get(1..).unwrap_or(&[]);
    vm.call_value(this, new_this, rest)
}

fn builtin_apply(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let new_this = args.first().copied().unwrap_or(Value::UNDEFINED);
    let list = match args.get(1).copied() {
        None => Vec::new(),
        Some(v) if v.is_undefined() || v.is_null() => Vec::new(),
        Some(v) => match v.as_object().map(|h| &vm.heap.object(h).kind) {
            Some(ObjectKind::Array(items)) => items.clone(),
            _ => return Err(RuntimeError::Type("apply needs an array of arguments")),
        },
    };
    vm.call_value(this, new_this, &list)
}

fn this_array(vm: &mut Vm, this: Value) -> RResult<Handle> {
    // The methods work on the array behind a proxy.
    let this = match this.as_object().map(|h| &vm.heap.object(h).kind) {
        Some(ObjectKind::Proxy(p)) => p.target.map_or(this, Value::object),
        _ => this,
    };
    this.as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Array(_)))
        .ok_or(RuntimeError::Type("this is not an array"))
}

/// The receiver of a method that changes the array, which a frozen array refuses.
fn mutable_array(vm: &mut Vm, this: Value) -> RResult<Handle> {
    let h = this_array(vm, this)?;
    if vm.heap.object(h).frozen {
        return Err(RuntimeError::Type("cannot modify a frozen array"));
    }
    Ok(h)
}

fn builtin_push(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = mutable_array(vm, this)?;
    let items = vm.array_items_mut(h)?;
    if items.len() + args.len() > MAX_ARRAY_LEN {
        return Err(RuntimeError::Range("invalid array length"));
    }
    items.extend_from_slice(args);
    Ok(Value::number(items.len() as f64))
}

fn builtin_pop(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let h = mutable_array(vm, this)?;
    Ok(vm.array_items_mut(h)?.pop().unwrap_or(Value::UNDEFINED))
}

fn builtin_join(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let h = this_array(vm, this)?;
    let separator: JsString = match args.first().copied() {
        None => alloc::vec![b',' as u16],
        Some(v) if v.is_undefined() => alloc::vec![b',' as u16],
        Some(v) => vm.to_string_units(v)?,
    };
    let items = vm.array_items_mut(h)?.clone();
    let mut out = JsString::new();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(&separator);
        }
        if !item.is_undefined() && !item.is_null() {
            out.extend(vm.to_string_units(*item)?);
        }
    }
    Ok(vm.heap.alloc_string_utf16(out))
}

fn builtin_object_keys(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let Some(h) = args.first().and_then(|v| v.as_object()) else {
        return Err(RuntimeError::Type("Object.keys needs an object"));
    };
    let mut names = Vec::new();
    for (k, _) in vm.own_enumerable(h) {
        if let PropertyKey::String(s) = k {
            names.push(Value::string(s));
        }
    }
    let array = vm.heap.alloc_array(Some(vm.realm.array_prototype), names);
    Ok(Value::object(array))
}

fn builtin_is_array(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let is_array = args
        .first()
        .and_then(|v| v.as_object())
        .is_some_and(|h| matches!(vm.heap.object(h).kind, ObjectKind::Array(_)));
    Ok(Value::bool(is_array))
}

fn builtin_object_to_string(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let mut tag: String = if this.is_undefined() {
        "Undefined"
    } else if this.is_null() {
        "Null"
    } else if this.is_number() {
        "Number"
    } else if this.as_bool().is_some() {
        "Boolean"
    } else if this.as_string().is_some() {
        "String"
    } else if this.as_bigint().is_some() {
        "BigInt"
    } else if this.kind() == Some(Kind::Symbol) {
        "Symbol"
    } else {
        "Object"
    }
    .into();
    if let Some(h) = this.as_object() {
        let builtin = match &vm.heap.object(h).kind {
            ObjectKind::Array(_) => "Array",
            ObjectKind::Function(_) | ObjectKind::Native(_) => "Function",
            ObjectKind::Date(_) => "Date",
            ObjectKind::RegExp(_) => "RegExp",
            ObjectKind::Typed(t) => t.kind.name(),
            ObjectKind::Buffer(_) => "ArrayBuffer",
            ObjectKind::DataView(_) => "DataView",
            _ => "Object",
        };
        tag = builtin.into();
        let key = Key::Symbol(vm.realm.well_known[1].heap_handle().unwrap());
        let custom = vm.object_get(h, key, this)?;
        if custom.as_string().is_some() {
            tag = vm.display(custom);
        }
    }
    Ok(vm.heap.alloc_string(&format!("[object {tag}]")))
}

fn builtin_function_to_string(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let units = vm.to_string_units(this)?;
    Ok(vm.heap.alloc_string_utf16(units))
}

/// `Error.prototype.toString`: the name and the message separated by a colon.
fn builtin_error_to_string(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let Some(h) = this.as_object() else {
        return Err(RuntimeError::Type("this is not an object"));
    };
    let name = vm.object_get(h, Key::Name(vm.realm.name), this)?;
    let message = vm.object_get(h, Key::Name(vm.realm.message), this)?;
    let mut name = if name.is_undefined() {
        "Error".encode_utf16().collect()
    } else {
        vm.string_of(name)?
    };
    let message = if message.is_undefined() {
        JsString::new()
    } else {
        vm.string_of(message)?
    };
    if !message.is_empty() {
        if !name.is_empty() {
            name.extend(": ".encode_utf16());
        }
        name.extend(message);
    }
    Ok(vm.heap.alloc_string_utf16(name))
}

fn make_error(vm: &mut Vm, this: Value, args: &[Value], kind: ErrorKind) -> RResult<Value> {
    let proto = vm.realm.errors[kind as usize];
    let object = match this.as_object() {
        Some(h) if vm.heap.object(h).proto == Some(proto) => h,
        _ => vm.heap.alloc_object(Some(proto)),
    };
    if let Some(m) = args.first().copied().filter(|m| !m.is_undefined()) {
        let units = vm.string_of(m)?;
        let text = vm.heap.alloc_string_utf16(units);
        vm.heap.define(
            object,
            PropertyKey::String(vm.realm.message),
            Property::Data {
                value: text,
                flags: WRITABLE | CONFIGURABLE,
            },
        );
    }
    vm.attach_stack(object);
    Ok(Value::object(object))
}

macro_rules! error_constructor {
    ($name:ident, $kind:expr) => {
        fn $name(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
            make_error(vm, this, args, $kind)
        }
    };
}

error_constructor!(builtin_error, ErrorKind::Error);
error_constructor!(builtin_type_error, ErrorKind::Type);
error_constructor!(builtin_reference_error, ErrorKind::Reference);
error_constructor!(builtin_range_error, ErrorKind::Range);
error_constructor!(builtin_syntax_error, ErrorKind::Syntax);

// Promises and async functions
impl Vm {
    /// The reasons of promises that were rejected and still have no handler, as
    /// text. The host calls this after `run_jobs` and reports them; each rejection
    /// is reported once.
    pub fn take_unhandled_rejections(&mut self) -> Vec<String> {
        let list = core::mem::take(&mut self.rejections);
        let mut out = Vec::new();
        for p in list {
            let reason = match &self.heap.object(p).kind {
                ObjectKind::Promise(d) if !d.handled => d.value,
                _ => continue,
            };
            out.push(self.display(reason));
        }
        out
    }

    /// Runs the queued promise jobs until none is left. The host calls this after
    /// a script ran, and whenever it wants pending callbacks to continue.
    /// Only a terminated script (see `set_fuel`) stops it early, leaving the
    /// remaining jobs queued.
    pub fn run_jobs(&mut self) -> Result<(), Error> {
        while let Some(job) = self.jobs.pop_front() {
            match self.run_job(job) {
                Ok(()) => {}
                Err(RuntimeError::Terminated) => return Err(Error::Terminated),
                // Anything else was turned into a rejection or is not worth stopping for.
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// True while promise jobs are waiting.
    pub fn has_jobs(&self) -> bool {
        !self.jobs.is_empty()
    }

    fn run_job(&mut self, job: Job) -> RResult<()> {
        let at = self.pinned.len();
        let result = self.run_job_inner(job);
        self.pinned.truncate(at);
        result
    }

    fn run_job_inner(&mut self, job: Job) -> RResult<()> {
        match job {
            Job::Reaction {
                handler,
                arg,
                derived,
                reject,
            } => {
                self.pinned.extend([handler, arg]);
                self.pinned.extend(derived.map(Value::object));
                let outcome: Result<Value, Value> =
                    if matches!(self.callable(handler), Callable::No) {
                        if reject {
                            Err(arg)
                        } else {
                            Ok(arg)
                        }
                    } else {
                        match self.call_value(handler, Value::UNDEFINED, &[arg]) {
                            Ok(v) => Ok(v),
                            Err(RuntimeError::Terminated) => return Err(RuntimeError::Terminated),
                            Err(e) => Err(self.error_to_value(e)),
                        }
                    };
                if let Some(d) = derived {
                    match outcome {
                        Ok(v) => self.resolve_promise(d, v)?,
                        Err(e) => self.reject_promise(d, e),
                    }
                }
                Ok(())
            }
            Job::Thenable {
                promise,
                thenable,
                then,
            } => {
                self.pinned.extend([Value::object(promise), thenable, then]);
                let (resolve, reject) = self.make_resolvers(promise);
                self.pinned.extend([resolve, reject]);
                match self.call_value(then, thenable, &[resolve, reject]) {
                    Ok(_) => Ok(()),
                    Err(RuntimeError::Terminated) => Err(RuntimeError::Terminated),
                    Err(e) => {
                        let v = self.error_to_value(e);
                        self.call_value(reject, Value::UNDEFINED, &[v]).map(|_| ())
                    }
                }
            }
        }
    }

    fn new_promise(&mut self) -> Handle {
        self.heap.alloc_promise(Some(self.realm.promise_prototype))
    }

    fn promise_data(&self, h: Handle) -> Option<&PromiseData> {
        match &self.heap.object(h).kind {
            ObjectKind::Promise(p) => Some(p),
            _ => None,
        }
    }

    fn as_promise(&self, v: Value) -> Option<Handle> {
        v.as_object().filter(|h| self.promise_data(*h).is_some())
    }

    /// Settles a pending promise and queues the jobs of its reactions.
    fn settle(&mut self, p: Handle, state: PromiseState, value: Value) {
        let ObjectKind::Promise(data) = &mut self.heap.object_mut(p).kind else {
            return;
        };
        if data.state != PromiseState::Pending {
            return;
        }
        data.state = state;
        data.value = value;
        let reactions = core::mem::take(&mut data.reactions);
        if state == PromiseState::Rejected && reactions.is_empty() && !data.handled {
            // Keep a bounded list; the oldest entries are dropped first.
            if self.rejections.len() >= MAX_REJECTIONS {
                self.rejections.remove(0);
            }
            self.rejections.push(p);
        }
        for r in reactions {
            let (handler, reject) = match state {
                PromiseState::Fulfilled => (r.on_fulfilled, false),
                _ => (r.on_rejected, true),
            };
            self.jobs.push_back(Job::Reaction {
                handler,
                arg: value,
                derived: r.derived,
                reject,
            });
        }
    }

    fn reject_promise(&mut self, p: Handle, reason: Value) {
        self.settle(p, PromiseState::Rejected, reason);
    }

    /// The promise resolution procedure: adopts thenables, fulfills with anything else.
    fn resolve_promise(&mut self, p: Handle, value: Value) -> RResult<()> {
        let pending = self
            .promise_data(p)
            .is_some_and(|d| d.state == PromiseState::Pending);
        if !pending {
            return Ok(());
        }
        if value.as_object() == Some(p) {
            let e = self.new_error(ErrorKind::Type, "a promise cannot be resolved with itself");
            self.reject_promise(p, e);
            return Ok(());
        }
        if value.as_object().is_none() {
            self.settle(p, PromiseState::Fulfilled, value);
            return Ok(());
        }
        let at = self.pinned.len();
        self.pinned.extend([Value::object(p), value]);
        let then_key = self.heap.intern("then");
        let then = self.get_value(value, Key::Name(then_key));
        self.pinned.truncate(at);
        match then {
            Err(RuntimeError::Terminated) => return Err(RuntimeError::Terminated),
            Err(e) => {
                let v = self.error_to_value(e);
                self.reject_promise(p, v);
            }
            Ok(then) if !matches!(self.callable(then), Callable::No) => {
                self.jobs.push_back(Job::Thenable {
                    promise: p,
                    thenable: value,
                    then,
                });
            }
            Ok(_) => self.settle(p, PromiseState::Fulfilled, value),
        }
        Ok(())
    }

    /// Registers handlers on a promise. `derived` is settled with what they return.
    fn perform_then(
        &mut self,
        p: Handle,
        on_fulfilled: Value,
        on_rejected: Value,
        derived: Option<Handle>,
    ) {
        let ObjectKind::Promise(data) = &mut self.heap.object_mut(p).kind else {
            return;
        };
        data.handled = true;
        match data.state {
            PromiseState::Pending => data.reactions.push(Reaction {
                on_fulfilled,
                on_rejected,
                derived,
            }),
            state => {
                let value = data.value;
                let (handler, reject) = if state == PromiseState::Fulfilled {
                    (on_fulfilled, false)
                } else {
                    (on_rejected, true)
                };
                self.jobs.push_back(Job::Reaction {
                    handler,
                    arg: value,
                    derived,
                    reject,
                });
            }
        }
    }

    /// `Promise.resolve(value)`: the value itself when it is a promise.
    fn coerce_promise(&mut self, value: Value) -> RResult<Handle> {
        if let Some(p) = self.as_promise(value) {
            return Ok(p);
        }
        let at = self.pinned.len();
        self.pinned.push(value);
        let p = self.new_promise();
        self.pinned.push(Value::object(p));
        let result = self.resolve_promise(p, value);
        self.pinned.truncate(at);
        result.map(|()| p)
    }

    /// A native function that carries up to four values.
    fn native_with_data(&mut self, name: &'static str, func: NativeFn, data: [Value; 4]) -> Value {
        let mut native = NativeFunction::new(name, func);
        native.data = data;
        Value::object(
            self.heap
                .alloc_native(Some(self.realm.function_prototype), native),
        )
    }

    /// The values the running native function carries.
    fn native_data(&self) -> [Value; 4] {
        match self.callee.as_object().map(|h| &self.heap.object(h).kind) {
            Some(ObjectKind::Native(n)) => n.data,
            _ => [Value::UNDEFINED; 4],
        }
    }

    /// Resolving functions for a promise. Only the first call of either has an effect.
    fn make_resolvers(&mut self, p: Handle) -> (Value, Value) {
        let flag = Value::object(self.heap.alloc_box(Value::bool(false)));
        let promise = Value::object(p);
        let data = [promise, flag, Value::UNDEFINED, Value::UNDEFINED];
        let resolve = self.native_with_data("resolve", resolving_function, data);
        let reject = self.native_with_data("reject", rejecting_function, data);
        (resolve, reject)
    }

    /// Takes the one-shot flag of a resolving function pair.
    fn take_resolving_flag(&mut self, flag: Value) -> bool {
        let Some(b) = flag.as_object() else {
            return false;
        };
        if self.heap.box_get(b).as_bool() == Some(true) {
            return false;
        }
        self.heap.box_set(b, Value::bool(true));
        true
    }

    /// Runs an async function body up to its next `await` or its end.
    fn async_step(&mut self, g: Handle, mode: Resume, arg: Value) -> RResult<()> {
        if matches!(&self.heap.object(g).kind, ObjectKind::Generator(d) if d.async_gen.is_some()) {
            let at = self.pinned.len();
            self.pinned.extend([Value::object(g), arg]);
            let result = self.async_generator_step(g, mode, arg);
            self.pinned.truncate(at);
            return result;
        }
        let promise = match &self.heap.object(g).kind {
            ObjectKind::Generator(d) => d.promise,
            _ => None,
        }
        .ok_or(RuntimeError::Internal("async step without promise"))?;
        let at = self.pinned.len();
        self.pinned
            .extend([Value::object(g), Value::object(promise), arg]);
        let result = self.async_step_inner(g, promise, mode, arg);
        self.pinned.truncate(at);
        result
    }

    /// Handles a call to `next`, `return` or `throw` on an async generator: the
    /// request is queued and answered with a promise.
    fn async_generator_request(&mut self, this: Value, mode: u8, arg: Value) -> RResult<Value> {
        let g = this
            .as_object()
            .filter(|h| matches!(&self.heap.object(*h).kind, ObjectKind::Generator(d) if d.async_gen.is_some()))
            .ok_or(RuntimeError::Type("receiver is not an async generator"))?;
        let promise = self.new_promise();
        let at = self.pinned.len();
        self.pinned
            .extend([Value::object(g), Value::object(promise), arg]);
        if let ObjectKind::Generator(d) = &mut self.heap.object_mut(g).kind {
            if let Some(a) = &mut d.async_gen {
                a.queue.push(AsyncRequest {
                    mode,
                    value: arg,
                    promise,
                });
            }
        }
        let result = self.async_generator_drain(g);
        self.pinned.truncate(at);
        result?;
        Ok(Value::object(promise))
    }

    /// Answers queued requests until the generator has to run or the queue is empty.
    fn async_generator_drain(&mut self, g: Handle) -> RResult<()> {
        loop {
            let (state, request) = match &self.heap.object(g).kind {
                ObjectKind::Generator(d) => match &d.async_gen {
                    Some(a) if !a.busy && !a.queue.is_empty() => (d.state, a.queue[0]),
                    _ => return Ok(()),
                },
                _ => return Ok(()),
            };
            let finished = state == GeneratorState::Done
                || (state == GeneratorState::SuspendedStart && request.mode != 0);
            if !finished {
                if let ObjectKind::Generator(d) = &mut self.heap.object_mut(g).kind {
                    if let Some(a) = &mut d.async_gen {
                        a.busy = true;
                    }
                }
                let mode = match request.mode {
                    0 => Resume::Next,
                    1 => Resume::Return,
                    _ => Resume::Throw,
                };
                return self.async_generator_step(g, mode, request.value);
            }
            if let ObjectKind::Generator(d) = &mut self.heap.object_mut(g).kind {
                d.state = GeneratorState::Done;
                d.regs = Vec::new();
            }
            self.async_generator_settle(g, request.mode, request.value);
        }
    }

    /// Removes the first request of the queue and answers it.
    fn async_generator_pop(&mut self, g: Handle) -> Option<AsyncRequest> {
        match &mut self.heap.object_mut(g).kind {
            ObjectKind::Generator(d) => d.async_gen.as_mut().and_then(|a| {
                a.busy = false;
                (!a.queue.is_empty()).then(|| a.queue.remove(0))
            }),
            _ => None,
        }
    }

    /// Answers a request that a finished generator receives.
    fn async_generator_settle(&mut self, g: Handle, mode: u8, value: Value) {
        let Some(request) = self.async_generator_pop(g) else {
            return;
        };
        match mode {
            2 => self.reject_promise(request.promise, value),
            0 => {
                let r = self.iter_result(Value::UNDEFINED, true);
                let _ = self.resolve_promise(request.promise, r);
            }
            _ => {
                let r = self.iter_result(value, true);
                let _ = self.resolve_promise(request.promise, r);
            }
        }
    }

    /// Runs an async generator until its next `yield`, `await` or the end.
    fn async_generator_step(&mut self, g: Handle, mode: Resume, arg: Value) -> RResult<()> {
        match self.generator_resume_raw(Value::object(g), mode, arg) {
            Ok((value, finished)) => {
                let yielded = core::mem::take(&mut self.async_yielded);
                if finished || yielded {
                    if let Some(request) = self.async_generator_pop(g) {
                        let r = self.iter_result(value, finished);
                        self.resolve_promise(request.promise, r)?;
                    }
                    return self.async_generator_drain(g);
                }
                // `await value`: continue when the value settles.
                let awaited = self.coerce_promise(value)?;
                self.pinned.push(Value::object(awaited));
                let data = [
                    Value::object(g),
                    Value::UNDEFINED,
                    Value::UNDEFINED,
                    Value::UNDEFINED,
                ];
                let on_fulfilled = self.native_with_data("await", async_fulfilled, data);
                self.pinned.push(on_fulfilled);
                let on_rejected = self.native_with_data("await", async_rejected, data);
                self.perform_then(awaited, on_fulfilled, on_rejected, None);
                Ok(())
            }
            Err(RuntimeError::Terminated) => Err(RuntimeError::Terminated),
            Err(e) => {
                let v = self.error_to_value(e);
                if let Some(request) = self.async_generator_pop(g) {
                    self.reject_promise(request.promise, v);
                }
                self.async_generator_drain(g)
            }
        }
    }

    fn async_step_inner(
        &mut self,
        g: Handle,
        promise: Handle,
        mode: Resume,
        arg: Value,
    ) -> RResult<()> {
        match self.generator_resume_raw(Value::object(g), mode, arg) {
            Ok((value, true)) => self.resolve_promise(promise, value),
            Ok((value, false)) => {
                // `await value`: continue when the value, as a promise, settles.
                let awaited = self.coerce_promise(value)?;
                self.pinned.push(Value::object(awaited));
                let data = [
                    Value::object(g),
                    Value::UNDEFINED,
                    Value::UNDEFINED,
                    Value::UNDEFINED,
                ];
                let on_fulfilled = self.native_with_data("await", async_fulfilled, data);
                self.pinned.push(on_fulfilled);
                let on_rejected = self.native_with_data("await", async_rejected, data);
                self.perform_then(awaited, on_fulfilled, on_rejected, None);
                Ok(())
            }
            Err(RuntimeError::Terminated) => Err(RuntimeError::Terminated),
            Err(e) => {
                let v = self.error_to_value(e);
                self.reject_promise(promise, v);
                Ok(())
            }
        }
    }
}

fn resolving_function(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let data = vm.native_data();
    if let (Some(p), true) = (data[0].as_object(), vm.take_resolving_flag(data[1])) {
        vm.resolve_promise(p, args.first().copied().unwrap_or(Value::UNDEFINED))?;
    }
    Ok(Value::UNDEFINED)
}

fn rejecting_function(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let data = vm.native_data();
    if let (Some(p), true) = (data[0].as_object(), vm.take_resolving_flag(data[1])) {
        vm.reject_promise(p, args.first().copied().unwrap_or(Value::UNDEFINED));
    }
    Ok(Value::UNDEFINED)
}

fn async_fulfilled(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let data = vm.native_data();
    if let Some(g) = data[0].as_object() {
        vm.async_step(
            g,
            Resume::Next,
            args.first().copied().unwrap_or(Value::UNDEFINED),
        )?;
    }
    Ok(Value::UNDEFINED)
}

fn async_rejected(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let data = vm.native_data();
    if let Some(g) = data[0].as_object() {
        vm.async_step(
            g,
            Resume::Throw,
            args.first().copied().unwrap_or(Value::UNDEFINED),
        )?;
    }
    Ok(Value::UNDEFINED)
}

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).copied().unwrap_or(Value::UNDEFINED)
}

/// `new Promise(executor)`
fn promise_constructor(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let fresh = this
        .as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Ordinary))
        .ok_or(RuntimeError::Type(
            "Promise constructor cannot be invoked without new",
        ))?;
    let executor = arg(args, 0);
    if matches!(vm.callable(executor), Callable::No) {
        return Err(RuntimeError::Type("Promise resolver is not a function"));
    }
    vm.heap.object_mut(fresh).kind = ObjectKind::Promise(Box::new(PromiseData {
        state: PromiseState::Pending,
        value: Value::UNDEFINED,
        reactions: Vec::new(),
        handled: false,
    }));
    let (resolve, reject) = vm.make_resolvers(fresh);
    match vm.call_value(executor, Value::UNDEFINED, &[resolve, reject]) {
        Ok(_) => {}
        Err(RuntimeError::Terminated) => return Err(RuntimeError::Terminated),
        Err(e) => {
            let v = vm.error_to_value(e);
            vm.call_value(reject, Value::UNDEFINED, &[v])?;
        }
    }
    Ok(this)
}

fn this_promise(vm: &Vm, this: Value) -> RResult<Handle> {
    vm.as_promise(this)
        .ok_or(RuntimeError::Type("receiver is not a promise"))
}

fn promise_then(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let p = this_promise(vm, this)?;
    let derived = vm.new_promise();
    // A subclass gets promises of its own kind back from then.
    vm.heap.object_mut(derived).proto = vm.heap.object(p).proto;
    vm.perform_then(p, arg(args, 0), arg(args, 1), Some(derived));
    Ok(Value::object(derived))
}

fn promise_catch(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    promise_then(vm, this, &[Value::UNDEFINED, arg(args, 0)])
}

fn promise_finally(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let f = arg(args, 0);
    if matches!(vm.callable(f), Callable::No) {
        return promise_then(vm, this, &[f, f]);
    }
    let data = [f, Value::UNDEFINED, Value::UNDEFINED, Value::UNDEFINED];
    let on_fulfilled = vm.native_with_data("finally", finally_fulfilled, data);
    vm.pinned.push(on_fulfilled);
    let on_rejected = vm.native_with_data("finally", finally_rejected, data);
    vm.pinned.pop();
    promise_then(vm, this, &[on_fulfilled, on_rejected])
}

fn finally_fulfilled(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let f = vm.native_data()[0];
    vm.call_value(f, Value::UNDEFINED, &[])?;
    Ok(arg(args, 0))
}

fn finally_rejected(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let f = vm.native_data()[0];
    vm.call_value(f, Value::UNDEFINED, &[])?;
    Err(RuntimeError::Thrown(arg(args, 0)))
}

/// The prototype for promises made by a static method called on `ctor`, which
/// is `Promise` itself or a subclass.
fn promise_proto_of(vm: &mut Vm, ctor: Value) -> Handle {
    let from_ctor = ctor
        .as_object()
        .and_then(|h| vm.object_get(h, Key::Name(vm.realm.prototype), ctor).ok())
        .and_then(|p| p.as_object());
    from_ctor.unwrap_or(vm.realm.promise_prototype)
}

fn promise_resolve_static(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let proto = promise_proto_of(vm, this);
    let x = arg(args, 0);
    if let Some(existing) = vm.as_promise(x) {
        if vm.heap.object(existing).proto == Some(proto) {
            return Ok(x);
        }
    }
    let p = vm.coerce_promise(x)?;
    if vm.heap.object(p).proto != Some(proto) {
        if vm.as_promise(x) == Some(p) {
            // The input is a promise of another kind, wrap it.
            let wrapper = vm.new_promise();
            vm.heap.object_mut(wrapper).proto = Some(proto);
            vm.pinned.push(Value::object(wrapper));
            let result = vm.resolve_promise(wrapper, x);
            vm.pinned.pop();
            result?;
            return Ok(Value::object(wrapper));
        }
        vm.heap.object_mut(p).proto = Some(proto);
    }
    Ok(Value::object(p))
}

fn promise_reject_static(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let proto = promise_proto_of(vm, this);
    let p = vm.new_promise();
    vm.heap.object_mut(p).proto = Some(proto);
    vm.reject_promise(p, arg(args, 0));
    Ok(Value::object(p))
}

/// Gives the promise a combinator returned the prototype of the subclass it was called on.
fn retype(vm: &mut Vm, this: Value, result: RResult<Value>) -> RResult<Value> {
    let result = result?;
    if let Some(h) = result.as_object() {
        let proto = promise_proto_of(vm, this);
        vm.heap.object_mut(h).proto = Some(proto);
    }
    Ok(result)
}

/// Shared start of `all` and `allSettled`: the items, or a rejected promise.
fn combinator_items(vm: &mut Vm, iterable: Value) -> Result<Vec<Value>, Value> {
    match vm.iterate(iterable) {
        Ok(items) => Ok(items),
        Err(RuntimeError::Thrown(e)) => {
            let p = vm.new_promise();
            vm.reject_promise(p, e);
            Err(Value::object(p))
        }
        Err(e) => {
            let v = vm.error_to_value(e);
            let p = vm.new_promise();
            vm.reject_promise(p, v);
            Err(Value::object(p))
        }
    }
}

fn promise_combinator(
    vm: &mut Vm,
    args: &[Value],
    on_fulfilled: NativeFn,
    on_rejected: Option<NativeFn>,
    any: bool,
) -> RResult<Value> {
    let items = match combinator_items(vm, arg(args, 0)) {
        Ok(items) => items,
        Err(rejected) => return Ok(rejected),
    };
    let result = vm.new_promise();
    let at = vm.pinned.len();
    vm.pinned.push(Value::object(result));
    vm.pinned.extend(items.iter().copied());
    let outcome = promise_combinator_inner(vm, &items, result, on_fulfilled, on_rejected, any);
    vm.pinned.truncate(at);
    outcome?;
    Ok(Value::object(result))
}

fn promise_combinator_inner(
    vm: &mut Vm,
    items: &[Value],
    result: Handle,
    on_fulfilled: NativeFn,
    on_rejected: Option<NativeFn>,
    any: bool,
) -> RResult<()> {
    let values = vm.heap.alloc_array(
        Some(vm.realm.array_prototype),
        alloc::vec![Value::UNDEFINED; items.len()],
    );
    let remaining = vm.heap.alloc_box(Value::int(items.len() as i32));
    vm.pinned.push(Value::object(values));
    vm.pinned.push(Value::object(remaining));
    if items.is_empty() {
        if any {
            let error = aggregate_error(vm, Value::object(values));
            vm.reject_promise(result, error);
            return Ok(());
        }
        return vm.resolve_promise(result, Value::object(values));
    }
    let (_, reject_all) = vm.make_resolvers(result);
    vm.pinned.push(reject_all);
    for (i, item) in items.iter().enumerate() {
        let p = vm.coerce_promise(*item)?;
        vm.pinned.push(Value::object(p));
        let data = [
            Value::object(values),
            Value::int(i as i32),
            Value::object(remaining),
            Value::object(result),
        ];
        let fulfilled = vm.native_with_data("element", on_fulfilled, data);
        vm.pinned.push(fulfilled);
        let rejected = match on_rejected {
            Some(f) => {
                let r = vm.native_with_data("element", f, data);
                vm.pinned.push(r);
                r
            }
            None => reject_all,
        };
        vm.perform_then(p, fulfilled, rejected, None);
    }
    Ok(())
}

/// Stores one result of `all` or `allSettled` and resolves when the last one is in.
fn store_element(vm: &mut Vm, value: Value, rejecting: bool) -> RResult<Value> {
    let [values, index, remaining, result] = vm.native_data();
    let (Some(values_h), Some(remaining_h), Some(result_h)) = (
        values.as_object(),
        remaining.as_object(),
        result.as_object(),
    ) else {
        return Ok(Value::UNDEFINED);
    };
    let i = index.as_number().unwrap_or(0.0) as usize;
    if let Ok(items) = vm.array_items_mut(values_h) {
        if let Some(slot) = items.get_mut(i) {
            *slot = value;
        }
    }
    let left = vm.heap.box_get(remaining_h).as_number().unwrap_or(1.0) - 1.0;
    vm.heap.box_set(remaining_h, Value::int(left as i32));
    if left <= 0.0 {
        if rejecting {
            let error = aggregate_error(vm, values);
            vm.reject_promise(result_h, error);
        } else {
            vm.resolve_promise(result_h, values)?;
        }
    }
    Ok(Value::UNDEFINED)
}

/// The error `Promise.any` rejects with when every input rejected.
fn aggregate_error(vm: &mut Vm, errors: Value) -> Value {
    let error = vm.new_error(ErrorKind::Error, "All promises were rejected");
    if let Some(h) = error.as_object() {
        let name = vm.heap.alloc_string("AggregateError");
        let key = vm.heap.intern("name");
        vm.define_method(h, Key::Name(key), name);
        let key = vm.heap.intern("errors");
        vm.define_method(h, Key::Name(key), errors);
    }
    error
}

fn any_fulfilled(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let result = vm.native_data()[3];
    if let Some(h) = result.as_object() {
        if matches!(&vm.heap.object(h).kind, ObjectKind::Promise(p) if p.state == PromiseState::Pending)
        {
            vm.resolve_promise(h, arg(args, 0))?;
        }
    }
    Ok(Value::UNDEFINED)
}

fn any_rejected(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    store_element(vm, arg(args, 0), true)
}

fn promise_any(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let r = promise_combinator(vm, args, any_fulfilled, Some(any_rejected), true);
    retype(vm, this, r)
}

fn all_fulfilled(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    store_element(vm, arg(args, 0), false)
}

fn settled_record(vm: &mut Vm, status: &str, key: &str, value: Value) -> Value {
    let object = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    let status_key = vm.heap.intern("status");
    let status_value = vm.heap.alloc_string(status);
    vm.define_data(object, Key::Name(status_key), status_value);
    let value_key = vm.heap.intern(key);
    vm.define_data(object, Key::Name(value_key), value);
    Value::object(object)
}

fn settled_fulfilled(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let record = settled_record(vm, "fulfilled", "value", arg(args, 0));
    store_element(vm, record, false)
}

fn settled_rejected(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let record = settled_record(vm, "rejected", "reason", arg(args, 0));
    store_element(vm, record, false)
}

fn promise_all(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let r = promise_combinator(vm, args, all_fulfilled, None, false);
    retype(vm, this, r)
}

fn promise_all_settled(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let r = promise_combinator(vm, args, settled_fulfilled, Some(settled_rejected), false);
    retype(vm, this, r)
}

fn promise_race(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let r = promise_race_inner(vm, args);
    retype(vm, this, r)
}

fn promise_race_inner(vm: &mut Vm, args: &[Value]) -> RResult<Value> {
    let items = match combinator_items(vm, arg(args, 0)) {
        Ok(items) => items,
        Err(rejected) => return Ok(rejected),
    };
    let result = vm.new_promise();
    let at = vm.pinned.len();
    vm.pinned.push(Value::object(result));
    vm.pinned.extend(items.iter().copied());
    let (resolve, reject) = vm.make_resolvers(result);
    vm.pinned.extend([resolve, reject]);
    let mut outcome = Ok(());
    for item in items {
        match vm.coerce_promise(item) {
            Ok(p) => vm.perform_then(p, resolve, reject, None),
            Err(e) => {
                outcome = Err(e);
                break;
            }
        }
    }
    vm.pinned.truncate(at);
    outcome?;
    Ok(Value::object(result))
}

/// `queueMicrotask(callback)`
fn queue_microtask(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let callback = arg(args, 0);
    if matches!(vm.callable(callback), Callable::No) {
        return Err(RuntimeError::Type("callback is not a function"));
    }
    vm.jobs.push_back(Job::Reaction {
        handler: callback,
        arg: Value::UNDEFINED,
        derived: None,
        reject: false,
    });
    Ok(Value::UNDEFINED)
}

fn generator_next(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    vm.generator_resume(
        this,
        Resume::Next,
        args.first().copied().unwrap_or(Value::UNDEFINED),
    )
}

fn generator_return(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    vm.generator_resume(
        this,
        Resume::Return,
        args.first().copied().unwrap_or(Value::UNDEFINED),
    )
}

fn generator_throw(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    vm.generator_resume(
        this,
        Resume::Throw,
        args.first().copied().unwrap_or(Value::UNDEFINED),
    )
}

fn async_generator_next(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    vm.async_generator_request(this, 0, arg(args, 0))
}

fn async_generator_return(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    vm.async_generator_request(this, 1, arg(args, 0))
}

fn async_generator_throw(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    vm.async_generator_request(this, 2, arg(args, 0))
}

fn return_this(_vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    Ok(this)
}

/// `Symbol(description)` makes a new unique symbol.
fn builtin_symbol(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let description = match args.first().copied().filter(|d| !d.is_undefined()) {
        Some(d) => {
            let units = vm.string_of(d)?;
            vm.heap.alloc_string_utf16(units).as_string()
        }
        None => None,
    };
    Ok(vm.heap.alloc_symbol(description))
}

/// `Object(value)` returns objects unchanged and makes an empty object otherwise.
fn builtin_object(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    match args.first() {
        Some(v) if v.as_object().is_some() => Ok(*v),
        Some(v) if v.is_number() || v.as_bool().is_some() || v.as_string().is_some() => {
            let proto = if v.is_number() {
                vm.realm.number_prototype
            } else if v.as_bool().is_some() {
                vm.realm.boolean_prototype
            } else {
                vm.realm.string_prototype
            };
            let object = Value::object(vm.heap.alloc_object(Some(proto)));
            Ok(vm.wrap_new(object, *v, proto).unwrap_or(object))
        }
        _ => Ok(Value::object(
            vm.heap.alloc_object(Some(vm.realm.object_prototype)),
        )),
    }
}

/// `Array(...items)` makes an array of its arguments, or an array of the given length.
fn builtin_array(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let items = match args {
        [n] if n.is_number() => {
            let len = n.as_number().unwrap();
            if !(len >= 0.0 && number::trunc(len) == len && len <= MAX_ARRAY_LEN as f64) {
                return Err(RuntimeError::Range("invalid array length"));
            }
            alloc::vec![Value::UNDEFINED; len as usize]
        }
        _ => args.to_vec(),
    };
    Ok(Value::object(
        vm.heap.alloc_array(Some(vm.realm.array_prototype), items),
    ))
}

/// Operators on two numbers. Returns `None` when the operator is not numeric
/// or cannot be computed without a math library.
fn number_op(op: BinOp, p: f64, q: f64) -> Option<Value> {
    use BinOp::*;
    Some(match op {
        Add => Value::number(p + q),
        Sub => Value::number(p - q),
        Mul => Value::number(p * q),
        Div => Value::number(p / q),
        Mod => Value::number(p % q),
        Exp => Value::number(number::pow(p, q)?),
        BitAnd => Value::int(number::to_int32(p) & number::to_int32(q)),
        BitOr => Value::int(number::to_int32(p) | number::to_int32(q)),
        BitXor => Value::int(number::to_int32(p) ^ number::to_int32(q)),
        Shl => Value::int(number::to_int32(p).wrapping_shl(number::to_uint32(q) & 31)),
        Shr => Value::int(number::to_int32(p) >> (number::to_uint32(q) & 31)),
        UShr => Value::number((number::to_uint32(p) >> (number::to_uint32(q) & 31)) as f64),
        Lt => Value::bool(p < q),
        Le => Value::bool(p <= q),
        Gt => Value::bool(p > q),
        Ge => Value::bool(p >= q),
        In | InstanceOf => return None,
        StrictEq | Eq => Value::bool(p == q),
        StrictNe | Ne => Value::bool(p != q),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    fn run(source: &str) -> String {
        let mut vm = Vm::new();
        match vm.eval(source) {
            Ok(v) => vm.display(v),
            Err(e) => format!("error: {e}"),
        }
    }

    #[test]
    fn instruction_size() {
        assert_eq!(core::mem::size_of::<Op>(), 8);
    }

    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(run("1 + 2 * 3"), "7");
        assert_eq!(run("(1 + 2) * 3"), "9");
        assert_eq!(run("2 ** 3 ** 2"), "512");
        assert_eq!(run("7 % 3 + -7 % 3"), "0");
        assert_eq!(run("0.1 + 0.2"), "0.30000000000000004");
        assert_eq!(run("1 / 0"), "Infinity");
        assert_eq!(run("0 / 0"), "NaN");
        assert_eq!(run("-0"), "0");
        assert_eq!(run("10 / 4"), "2.5");
    }

    #[test]
    fn bitwise() {
        assert_eq!(run("5 & 3"), "1");
        assert_eq!(run("5 | 3"), "7");
        assert_eq!(run("5 ^ 3"), "6");
        assert_eq!(run("~5"), "-6");
        assert_eq!(run("1 << 31"), "-2147483648");
        assert_eq!(run("-1 >> 1"), "-1");
        assert_eq!(run("-1 >>> 0"), "4294967295");
        assert_eq!(run("2 ** 0.5 === Math.SQRT2"), "true");
    }

    #[test]
    fn strings_and_coercion() {
        assert_eq!(run("'a' + 'b'"), "ab");
        assert_eq!(run("'a' + 1 + 2"), "a12");
        assert_eq!(run("1 + 2 + 'a'"), "3a");
        assert_eq!(run("'5' * '2'"), "10");
        assert_eq!(run("'5' - 2"), "3");
        assert_eq!(run("+'  42  '"), "42");
        assert_eq!(run("+'abc'"), "NaN");
        assert_eq!(run("1 + null"), "1");
        assert_eq!(run("1 + undefined"), "NaN");
        assert_eq!(run("true + true"), "2");
        assert_eq!(run("'x' + null"), "xnull");
    }

    #[test]
    fn comparison_and_equality() {
        assert_eq!(run("1 < 2"), "true");
        assert_eq!(run("'a' < 'b'"), "true");
        assert_eq!(run("'10' < '9'"), "true");
        assert_eq!(run("'10' < 9"), "false");
        assert_eq!(run("NaN == NaN"), "false");
        assert_eq!(run("1 == '1'"), "true");
        assert_eq!(run("1 === '1'"), "false");
        assert_eq!(run("null == undefined"), "true");
        assert_eq!(run("null === undefined"), "false");
        assert_eq!(run("0 == false"), "true");
        assert_eq!(run("null == 0"), "false");
        assert_eq!(run("'a' === 'a'"), "true");
        assert_eq!(run("1 !== 2"), "true");
    }

    #[test]
    fn typeof_and_logic() {
        assert_eq!(run("typeof 1"), "number");
        assert_eq!(run("typeof 'x'"), "string");
        assert_eq!(run("typeof null"), "object");
        assert_eq!(run("typeof undefined"), "undefined");
        assert_eq!(run("typeof nothingDeclared"), "undefined");
        assert_eq!(run("!0"), "true");
        assert_eq!(run("0 || 'a'"), "a");
        assert_eq!(run("1 && 'b'"), "b");
        assert_eq!(run("0 && 'b'"), "0");
        assert_eq!(run("null ?? 'd'"), "d");
        assert_eq!(run("0 ?? 'd'"), "0");
        assert_eq!(run("1 ? 'y' : 'n'"), "y");
        assert_eq!(run("void 0"), "undefined");
        assert_eq!(run("(1, 2, 3)"), "3");
    }

    #[test]
    fn variables_and_assignment() {
        assert_eq!(run("let a = 1; let b = a + 1; a = b * 10; a"), "20");
        assert_eq!(run("var x = 5; x += 3; x *= 2; x"), "16");
        assert_eq!(run("let s = 'a'; s += 'b'; s += 1; s"), "ab1");
        assert_eq!(run("let i = 5; i++ + i"), "11");
        assert_eq!(run("let i = 5; ++i + i"), "12");
        assert_eq!(run("let i = 5; i--; --i; i"), "3");
        assert_eq!(run("let a = 1; a + (a = 5)"), "6");
        assert_eq!(run("let x = 1; x = x && 2; x"), "2");
        assert_eq!(run("let x = null; x ??= 7; x"), "7");
        assert_eq!(run("let x = 1; x &&= 9; x"), "9");
        assert_eq!(run("let x = 0; x ||= 4; x"), "4");
        assert_eq!(run("let a = 1, b = 2; [a, b]"), "1,2");
    }

    #[test]
    fn scoping() {
        assert_eq!(run("let x = 1; { let x = 2; } x"), "1");
        assert_eq!(run("var x = 1; { var x = 2; } x"), "2");
        assert_eq!(run("x = 1; var x; x"), "1");
        assert_eq!(
            run("var before = typeof hoisted; var hoisted = 1; before"),
            "undefined"
        );
        assert_eq!(
            run("let a = 1; let a = 2;"),
            "error: SyntaxError identifier already declared"
        );
        assert_eq!(
            run("const c = 1; c = 2;"),
            "error: SyntaxError assignment to a constant"
        );
        assert_eq!(
            run("missing + 1"),
            "error: Uncaught ReferenceError: missing is not defined"
        );
    }

    #[test]
    fn control_flow() {
        assert_eq!(run("let r; if (1 < 2) r = 'a'; else r = 'b'; r"), "a");
        assert_eq!(
            run("let s = 0; for (let i = 1; i <= 100; i++) s += i; s"),
            "5050"
        );
        assert_eq!(
            run("let s = 0, i = 0; while (i < 10) { i++; if (i % 2) continue; s += i; } s"),
            "30"
        );
        assert_eq!(run("let i = 0; do { i++ } while (i < 5); i"), "5");
        assert_eq!(run("let n = 0; for (;;) { if (++n > 7) break; } n"), "8");
        assert_eq!(
            run("let c = 0; outer: for (let i = 0; i < 5; i++) { for (let j = 0; j < 5; j++) { if (j == 2) continue outer; if (i == 3) break outer; c++; } } c"),
            "6"
        );
        assert_eq!(run("let r = 0; blk: { r = 1; break blk; r = 2; } r"), "1");
        assert_eq!(
            run("break;"),
            "error: SyntaxError break outside of a loop or label"
        );
    }

    #[test]
    fn fibonacci_loop() {
        assert_eq!(
            run(
                "let a = 0, b = 1; for (let i = 0; i < 50; i++) { let t = a + b; a = b; b = t; } a"
            ),
            "12586269025"
        );
    }

    #[test]
    fn string_churn_is_collected() {
        let mut vm = Vm::new();
        let v = vm
            .eval("let s = ''; for (let i = 0; i < 20000; i++) { s = 'x' + i; } s")
            .unwrap();
        assert_eq!(vm.display(v), "x19999");
        assert!(
            vm.heap.live_cells() < 10_000,
            "live cells: {}",
            vm.heap.live_cells()
        );
    }

    #[test]
    fn functions_and_calls() {
        assert_eq!(run("function add(a, b) { return a + b; } add(2, 3)"), "5");
        assert_eq!(run("add(1, 2); function add(a, b) { return a + b; }"), "3");
        assert_eq!(run("function f() {} f()"), "undefined");
        assert_eq!(run("function f(a, b) { return b; } f(1)"), "undefined");
        assert_eq!(run("function f(a) { return a; } f(1, 2, 3)"), "1");
        assert_eq!(run("let sq = x => x * x; sq(7)"), "49");
        assert_eq!(
            run("let f = (a, b) => { let c = a * b; return c + 1; }; f(3, 4)"),
            "13"
        );
        assert_eq!(run("(function () { return 42; })()"), "42");
        assert_eq!(run("(x => x + 1)(1)"), "2");
        assert_eq!(run("typeof function () {}"), "function");
        assert_eq!(run("function f() { return; } f()"), "undefined");
        assert_eq!(
            run("function f(a = 5, b = a + 1) { return a + b; } f() + f(1) + f(1, 1)"),
            "16"
        );
        assert_eq!(run("function f(a, ...r) { return r; } f(1, 2, 3)"), "2,3");
        assert_eq!(run("function f(...r) { return r; } f()"), "");
        assert_eq!(run("function f() { return this; } f()"), "undefined");
    }

    #[test]
    fn recursion() {
        assert_eq!(
            run("function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); } fib(20)"),
            "6765"
        );
        assert_eq!(
            run("function fact(n) { if (n <= 1) return 1; return n * fact(n - 1); } fact(10)"),
            "3628800"
        );
        assert_eq!(
            run("function even(n) { return n == 0 ? true : odd(n - 1); } function odd(n) { return n == 0 ? false : even(n - 1); } even(10)"),
            "true"
        );
        assert_eq!(
            run("let f = function g(n) { return n ? n + g(n - 1) : 0; }; f(10)"),
            "55"
        );
        // Deep recursion uses the explicit frame stack, not the native one.
        assert_eq!(
            run("function d(n) { return n ? 1 + d(n - 1) : 0; } d(5000)"),
            "5000"
        );
        assert_eq!(
            run("function d(n) { return d(n + 1); } d(0)"),
            "error: Uncaught RangeError: Maximum call stack size exceeded"
        );
    }

    #[test]
    fn closures() {
        assert_eq!(
            run("function counter() { let n = 0; return () => ++n; } let c = counter(); c(); c(); c()"),
            "3"
        );
        assert_eq!(
            run("function counter() { let n = 0; return () => ++n; } let a = counter(), b = counter(); a(); a(); b()"),
            "1"
        );
        assert_eq!(
            run("function mk() { let v = 1; let get = () => v; let set = x => { v = x; }; set(9); return get(); } mk()"),
            "9"
        );
        assert_eq!(
            run("function adder(a) { return b => c => a + b + c; } adder(1)(2)(3)"),
            "6"
        );
        assert_eq!(
            run("let x = 10; function f() { return x; } x = 20; f()"),
            "20"
        );
        assert_eq!(
            run("let t = 0; function inc() { t += 5; t++; } inc(); inc(); t"),
            "12"
        );
        assert_eq!(run("function f(a) { return () => a; } f(5)()"), "5");
        assert_eq!(
            run("function f(a) { return () => { a += 1; return a; }; } let g = f(1); g(); g()"),
            "3"
        );
        assert_eq!(
            run("function twice(f, x) { return f(f(x)); } twice(n => n * 3, 2)"),
            "18"
        );
        assert_eq!(
            run("let n; function f() { n ??= 4; n ||= 9; n &&= n + 1; return n; } f()"),
            "5"
        );
        assert_eq!(run("let s = 0; function f() { return s++ + s; } f()"), "1");
    }

    #[test]
    fn loop_variables_are_per_iteration() {
        assert_eq!(
            run("let f0, f1, f2; for (let i = 0; i < 3; i++) { if (i == 0) f0 = () => i; else if (i == 1) f1 = () => i; else f2 = () => i; } f0() * 100 + f1() * 10 + f2()"),
            "12"
        );
        assert_eq!(
            run("let fs = 0; for (var i = 0; i < 3; i++) { fs = () => i; } fs()"),
            "3"
        );
        assert_eq!(
            run("let f; for (let i = 0; i < 2; i++) { let j = i * 10; f = () => j; } f()"),
            "10"
        );
    }

    #[test]
    fn functions_see_later_declarations() {
        assert_eq!(run("function f() { return x; } let x = 5; f()"), "5");
        assert_eq!(
            run("function f() { return k * 2; } const k = 21; f()"),
            "42"
        );
        assert_eq!(run("function f() { x = 8; } let x = 1; f(); x"), "8");
        assert_eq!(
            run(
                "function f() { let r = 0; function g() { return r + 1; } r = 4; return g(); } f()"
            ),
            "5"
        );
    }

    #[test]
    fn arrow_this_is_lexical() {
        assert_eq!(run("let f = () => this; f()"), "undefined");
        assert_eq!(
            run("function g() { return (() => this)(); } g()"),
            "undefined"
        );
    }

    #[test]
    fn call_errors() {
        assert_eq!(
            run("let x = 1; x()"),
            "error: Uncaught TypeError: value is not a function"
        );
        assert_eq!(
            run("return 1;"),
            "error: SyntaxError return outside of a function"
        );
        assert_eq!(
            run("function f() { return missing; } f()"),
            "error: Uncaught ReferenceError: missing is not defined"
        );
        assert_eq!(run("undefined?.()"), "undefined");
        assert_eq!(run("function f() { return 1; } f?.()"), "1");
        assert_eq!(
            run("const f = () => 1; f = 2;"),
            "error: SyntaxError assignment to a constant"
        );
        assert_eq!(
            run("const c = 1; function f() { c = 2; } f()"),
            "error: SyntaxError assignment to a constant"
        );
    }

    #[test]
    fn constants_of_nested_functions_survive_collection() {
        let mut vm = Vm::new();
        let v = vm
            .eval(
                "let n = 0;
                 for (let i = 0; i < 100000; i++) {
                   n += [{ s: 'a' + i }].filter((p) => p.s === 'a5').length;
                 }
                 n",
            )
            .unwrap();
        assert_eq!(vm.display(v), "1");
    }

    #[test]
    fn closures_survive_collection() {
        let mut vm = Vm::new();
        let v = vm
            .eval(
                "function make(n) { let v = n; return () => v; }
                 let keep = make(7);
                 let sum = 0;
                 for (let i = 0; i < 30000; i++) { let f = make(i); sum += f() - i; }
                 keep() + sum",
            )
            .unwrap();
        assert_eq!(vm.display(v), "7");
        assert!(
            vm.heap.live_cells() < 20_000,
            "live cells: {}",
            vm.heap.live_cells()
        );
    }

    /// Rough speed check, run with `cargo test --release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn benchmark() {
        extern crate std;
        for (name, code) in [
            (
                "fib(30)",
                "function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); } fib(30)",
            ),
            ("empty loop 10M", "for (let i = 0; i < 10000000; i++) ;"),
            ("while 10M", "let i = 0; while (i < 10000000) i = i + 1; i"),
            (
                "loop 10M",
                "let s = 0; for (let i = 0; i < 10000000; i++) s += i; s",
            ),
        ] {
            let mut vm = Vm::new();
            let start = std::time::Instant::now();
            let v = vm.eval(code).unwrap();
            std::println!("{name}: {} in {:?}", vm.display(v), start.elapsed());
        }
    }

    /// Measures the Array methods written in JavaScript (system/prelude/array.js)
    /// against the native ones, to decide what can move out of the engine.
    #[test]
    #[ignore]
    fn benchmark_prelude() {
        extern crate std;
        let prelude = include_str!("../../system/prelude/array.js");
        let cases = [
            ("map", "a.map(f)", "P.map.call(a, f)"),
            ("filter", "a.filter(g)", "P.filter.call(a, g)"),
            ("forEach", "a.forEach(h)", "P.forEach.call(a, h)"),
            ("reduce", "a.reduce(r, 0)", "P.reduce.call(a, r, 0)"),
            ("find", "a.find(n)", "P.find.call(a, n)"),
        ];
        for (name, native, js) in cases {
            let mut times = [0.0f64; 2];
            for (slot, call) in [native, js].into_iter().enumerate() {
                let mut vm = Vm::new();
                let source = std::format!(
                    "const P = (() => {{ {prelude}
 return methods; }})();
                     const a = []; for (let i = 0; i < 1000; i++) a.push(i);
                     const f = (x) => x + 1; const g = (x) => x % 2 === 0;
                     let sum = 0; const h = (x) => {{ sum += x; }};
                     const r = (acc, x) => acc + x; const n = (x) => x === 999;
                     for (let k = 0; k < 2000; k++) {call};"
                );
                let start = std::time::Instant::now();
                vm.eval(&source).unwrap();
                times[slot] = start.elapsed().as_secs_f64() * 1000.0;
            }
            std::println!(
                "{name}: native {:.1} ms, javascript {:.1} ms, {:.1}x",
                times[0],
                times[1],
                times[1] / times[0]
            );
        }
        let mut vm = Vm::new();
        let before = vm.heap.stats().total.bytes;
        vm.eval(&std::format!(
            "const P = (() => {{ {prelude}\n return methods; }})();"
        ))
        .unwrap();
        let after = vm.heap.stats().total.bytes;
        std::println!(
            "heap cost of the prelude: {} bytes, source {} bytes",
            after - before,
            prelude.len()
        );
    }

    #[test]
    fn a_preemptible_machine_pauses_and_resumes() {
        let mut vm = Vm::new();
        vm.set_preemptible(true);
        vm.set_fuel(1_000);
        let mut pauses = 0;
        let mut result = vm.eval("let s = 0; for (let i = 0; i < 20000; i++) { s += i; } s");
        while matches!(result, Err(Error::Paused)) {
            pauses += 1;
            assert!(vm.is_paused());
            vm.set_fuel(1_000);
            result = vm.resume();
        }
        assert!(pauses >= 15, "{pauses}");
        assert_eq!(vm.display(result.unwrap()), "199990000");
        assert!(!vm.is_paused());
        // The machine runs the next script as usual.
        vm.set_fuel(1_000_000);
        assert_eq!(vm.eval("1 + 1").map(|v| vm.display(v)), Ok("2".into()));
    }

    #[test]
    fn a_paused_call_keeps_its_state_and_other_calls_wait() {
        let mut vm = Vm::new();
        vm.set_preemptible(true);
        vm.set_fuel(100_000);
        vm.eval(
            "globalThis.f = (n) => { let s = 0; for (let i = 0; i < n; i++) s += i; return s; }",
        )
        .unwrap();
        let f = vm.eval("f").unwrap();
        vm.set_fuel(500);
        let mut result = vm.call_resumable(f, Value::UNDEFINED, &[Value::number(10_000.0)]);
        assert_eq!(result, Err(Error::Paused));
        // Another call cannot start until this one ends.
        assert!(matches!(
            vm.call_resumable(f, Value::UNDEFINED, &[Value::number(1.0)]),
            Err(Error::Runtime(_))
        ));
        while result == Err(Error::Paused) {
            vm.set_fuel(500);
            result = vm.resume();
        }
        assert_eq!(vm.display(result.unwrap()), "49995000");
    }

    #[test]
    fn natives_cannot_pause_but_runaway_callbacks_still_end() {
        let mut vm = Vm::new();
        vm.set_preemptible(true);
        vm.set_fuel(1_000);
        // Fits in the borrowed slices, so the native call finishes.
        let ok = vm.eval("[1, 2, 3].map((x) => { let s = 0; for (let i = 0; i < 2000; i++) s += i; return s + x; }).length");
        assert_eq!(ok.map(|v| vm.display(v)), Ok("3".into()));
        // A callback that never ends is stopped for good.
        vm.set_fuel(1_000);
        let spin = vm.eval("[1].map(() => { while (true) {} })");
        assert_eq!(spin, Err(Error::Terminated));
        assert!(!vm.is_paused());
    }

    #[test]
    fn immediate_operands_keep_js_semantics() {
        assert_eq!(run("let s = '5'; s + 1"), "51");
        assert_eq!(run("let s = '5'; s - 1"), "4");
        assert_eq!(run("let s = '5'; s++; s"), "6");
        assert_eq!(run("let s = '5'; let t = s++; t + '|' + s"), "5|6");
        assert_eq!(run("let s = '5'; let t = ++s; t + '|' + s"), "6|6");
        assert_eq!(run("let o = {n: '1'}; o.n++; o.n"), "2");
        assert_eq!(run("let o = {n: 1}; let a = o.n--; a + '|' + o.n"), "1|0");
        assert_eq!(
            run("function f(){ let i = 0; i++; ++i; i--; return i; } f()"),
            "1"
        );
        assert_eq!(run("let x = 2.5; x + 1 + (x - 2)"), "4");
        assert_eq!(run("let x; x + 1"), "NaN");
        assert_eq!(run("let x = 40000; x + 40000"), "80000");
        assert_eq!(run("let x = 1; x - -3"), "4");
    }

    #[test]
    fn spread_in_calls() {
        assert_eq!(
            run("function f(a, b, c) { return a + b + c; } f(...[1, 2, 3])"),
            "6"
        );
        assert_eq!(
            run("function f(a, b, c) { return a + b + c; } f(1, ...[2], 3)"),
            "6"
        );
        assert_eq!(
            run("let o = {k: 10, m(a, b) { return this.k + a + b; }}; o.m(...[1, 2])"),
            "13"
        );
        assert_eq!(
            run("function f(...r) { return r.length; } f(...[1,2], ...[3,4,5])"),
            "5"
        );
    }

    #[test]
    fn classes() {
        assert_eq!(
            run("class A { constructor(x) { this.x = x; } get2() { return this.x * 2; } } new A(4).get2()"),
            "8"
        );
        assert_eq!(run("class A {} typeof A"), "function");
        assert_eq!(
            run("class A { m() { return 1; } } let a = new A(); a instanceof A"),
            "true"
        );
        assert_eq!(
            run("class A { static make() { return new A(); } v() { return 7; } } A.make().v()"),
            "7"
        );
        assert_eq!(
            run("class A { get n() { return 5; } set n(v) { this._n = v; } } let a = new A(); a.n = 3; a.n + a._n"),
            "8"
        );
        assert_eq!(
            run("class A { f = 3; g = this.f + 1; } let a = new A(); a.f + a.g"),
            "7"
        );
        assert_eq!(run("class A { static s = 9; } A.s"), "9");
        assert_eq!(
            run("class A { m() {} } let a = new A(); Object.keys(a).length + Object.keys(A.prototype).length"),
            "0"
        );
        assert_eq!(
            run("let foo = 1; class A { foo() { return foo; } } new A().foo()"),
            "1"
        );
        assert_eq!(
            run("class A { ['a' + 'b']() { return 2; } } new A().ab()"),
            "2"
        );
        assert_eq!(run("let C = class { m() { return 6; } }; new C().m()"), "6");
    }

    #[test]
    fn class_inheritance() {
        let base = "class A { constructor(n) { this.n = n; } who() { return 'A' + this.n; } static s() { return 's'; } } ";
        assert_eq!(
            run(&format!("{base} class B extends A {{ who() {{ return 'B' + super.who(); }} }} new B(1).who()")),
            "BA1"
        );
        assert_eq!(
            run(&format!("{base} class B extends A {{ constructor() {{ super(5); this.m = 1; }} }} let b = new B(); b.n + b.m")),
            "6"
        );
        assert_eq!(run(&format!("{base} class B extends A {{}} B.s()")), "s");
        assert_eq!(
            run(&format!(
                "{base} class B extends A {{ static s() {{ return super.s() + 't'; }} }} B.s()"
            )),
            "st"
        );
        assert_eq!(
            run(&format!("{base} class B extends A {{ f = 2; constructor() {{ super(1); this.g = this.f; }} }} new B().g")),
            "2"
        );
        assert_eq!(
            run(&format!(
                "{base} class B extends A {{ constructor(...a) {{ super(...a); }} }} new B(3).n"
            )),
            "3"
        );
        assert_eq!(
            run(&format!("{base} class B extends A {{ w() {{ return (() => super.who())(); }} }} new B(2).w()")),
            "A2"
        );
        assert_eq!(
            run("class E extends Error { constructor(m) { super(m); this.k = 1; } } let e = new E('boom'); e.message + e.k + (e instanceof Error)"),
            "boom1true"
        );
    }

    #[test]
    #[ignore]
    fn scratch() {
        extern crate std;
        let src = std::env::var("MANTIS_SRC").unwrap();
        let mut vm = Vm::new();
        vm.set_fuel(1_000_000);
        match vm.eval(&src) {
            Ok(v) => std::println!("=> {}", vm.display(v)),
            Err(e) => std::println!("!! {e:?}"),
        }
        let _ = vm.run_jobs();
        if let Ok(v) = vm.eval("globalThis.out ? out.join() : ''") {
            std::println!("=> jobs {}", vm.display(v));
        }
    }

    /// Runs `source`, then the promise jobs, then reads `globalThis.out.join()`.
    fn run_async(source: &str) -> String {
        let mut vm = Vm::new();
        if let Err(e) = vm.eval(&format!("globalThis.out = []; {source}")) {
            return format!("error: {e}");
        }
        if let Err(e) = vm.run_jobs() {
            return format!("error: {e:?}");
        }
        match vm.eval("out.join()") {
            Ok(v) => vm.display(v),
            Err(e) => format!("error: {e}"),
        }
    }

    #[test]
    fn iterators_wrappers_and_symbols() {
        assert_eq!(run("let it = [5, 6].values(); let a = it.next(); let b = it.next(); let c = it.next(); a.value + ',' + b.value + ',' + c.done + ',' + (it[Symbol.iterator]() === it)"), "5,6,true,true");
        assert_eq!(
            run("let r = []; for (let [i, v] of ['a', 'b'].entries()) r.push(i + v); r.join()"),
            "0a,1b"
        );
        assert_eq!(
            run("let a = [1, 2, 3]; let it = a.keys(); a.push(4); [...it].join()"),
            "0,1,2,3"
        );
        assert_eq!(run("let it = 'a\u{1F600}b'[Symbol.iterator](); [it.next().value.length, it.next().value.length, it.next().value].join()"), "1,2,b");
        assert_eq!(run("[...'hi'].join() + Array.from('ok').join()"), "h,io,k");
        assert_eq!(run("let it = 'a1b2'.matchAll(/\\d/g); it.next().value[0] + it.next().value.index + it.next().done"), "13true");
        assert_eq!(run("let n = new Number(5); typeof n + (n + 1) + n.toFixed(1) + (n instanceof Number) + (n == 5) + (n === 5)"), "object65.0truetruefalse");
        assert_eq!(run("let s = new String('abc'); typeof s + s.length + s.toUpperCase() + (s + 'd') + s.slice(1)"), "object3ABCabcdbc");
        assert_eq!(run("let b = new Boolean(false); typeof b + (b ? 'y' : 'n') + b.valueOf() + (b == false)"), "objectyfalsetrue");
        assert_eq!(run("typeof Object(1) + typeof Object('a') + (Object(true) instanceof Boolean) + typeof Number('3') + typeof String(4)"), "objectobjecttruenumberstring");
        assert_eq!(
            run("Symbol.for('k') === Symbol.for('k') && Symbol.for('k') !== Symbol('k')"),
            "true"
        );
        assert_eq!(
            run("Symbol.keyFor(Symbol.for('x')) + Symbol.keyFor(Symbol('y'))"),
            "xundefined"
        );
        assert_eq!(
            run("let s = Symbol('desc'); s.description + s.toString() + Symbol().description"),
            "descSymbol(desc)undefined"
        );
        assert_eq!(
            run_async("Promise.any([Promise.reject(1), Promise.resolve(2), Promise.resolve(3)]).then(v => out.push('v' + v)); Promise.any([Promise.reject(1), Promise.reject(2)]).catch(e => out.push(e.name + e.errors.join())); Promise.any([]).catch(e => out.push(e.errors.length));"),
            "0,v2,AggregateError1,2"
        );
    }

    #[test]
    fn regular_expressions() {
        assert_eq!(
            run("/b+/.test('abbbc') + ',' + /x/.test('abc')"),
            "true,false"
        );
        assert_eq!(run("let m = /(\\d+)-(\\d+)/.exec('tel 12-34 end'); m[0] + '|' + m[1] + '|' + m[2] + '|' + m.index + '|' + m.input.length"), "12-34|12|34|4|13");
        assert_eq!(
            run(
                "let m = /(?<y>\\d{4})-(?<mo>\\d\\d)/.exec('on 2024-05'); m.groups.y + m.groups.mo"
            ),
            "202405"
        );
        assert_eq!(run("/a/.exec('b')"), "null");
        assert_eq!(run("let r = /a/g; r.test('aa') + ',' + r.lastIndex + ',' + r.test('aa') + ',' + r.lastIndex + ',' + r.test('aa') + ',' + r.lastIndex"), "true,1,true,2,false,0");
        assert_eq!(
            run("let r = /a/y; r.test('ba') + ',' + (r.lastIndex = 1, r.test('ba'))"),
            "false,true"
        );
        assert_eq!(run("let x = 8; let y = 2; x / y / 2"), "2");
        assert_eq!(
            run("[1, 2].map(n => n / 2).join() + 'a/b'.split('/').length"),
            "0.5,12"
        );
        assert_eq!(
            run("new RegExp('a+', 'gi').flags + new RegExp(/x/g).global + RegExp('a/b').source"),
            "gitruea/b"
        );
        assert_eq!(
            run("String(/a\\/b/gi) + new RegExp('').source"),
            "/a\\/b/gi(?:)"
        );
        assert_eq!(run("'a1b22c333'.match(/\\d+/g).join()"), "1,22,333");
        assert_eq!(run("'abc'.match(/z/g)"), "null");
        assert_eq!(run("let m = 'abc'.match(/b/); m[0] + m.index"), "b1");
        assert_eq!(run("'a1b2'.replace(/\\d/g, d => d * 2)"), "a2b4");
        assert_eq!(
            run("'john smith'.replace(/(\\w+) (\\w+)/, '$2, $1')"),
            "smith, john"
        );
        assert_eq!(run("'aaa'.replace(/a/, 'b') + 'aaa'.replace(/a/g, 'b') + 'xay'.replace(/a/, '[$&|$`|$\\'|$$]')"), "baabbbx[a|x|y|$]y");
        assert_eq!(
            run("'2024-05'.replace(/(?<y>\\d+)-(?<m>\\d+)/, '$<m>/$<y>')"),
            "05/2024"
        );
        assert_eq!(run("'abc'.replace(/(?:)/g, '-')"), "-a-b-c-");
        assert_eq!(run("'a, b;c'.split(/[,;]\\s*/).join('|')"), "a|b|c");
        assert_eq!(run("'abc'.split(/(b)/).join('|') + 'abc'.split(/(?:)/).join('|') + 'ab'.split(/x/).length"), "a|b|ca|b|c1");
        assert_eq!(run("'a1b2c3'.split(/\\d/, 2).join()"), "a,b");
        assert_eq!(
            run("'hello world'.search(/o/) + ',' + 'abc'.search(/z/)"),
            "4,-1"
        );
        assert_eq!(
            run("[...'a1b2'.matchAll(/[a-z](\\d)/g)].map(m => m[1] + m.index).join()"),
            "10,22"
        );
        assert_eq!(
            run("'x'.replaceAll(/x/g, 'y') + 'xx'.replaceAll('x', 'z')"),
            "yzz"
        );
        assert_eq!(run("let r; try { 'x'.replaceAll(/x/, 'y'); } catch (e) { r = e instanceof TypeError; } r"), "true");
        assert_eq!(
            run("let r; try { new RegExp('('); } catch (e) { r = e instanceof SyntaxError; } r"),
            "true"
        );
        assert_eq!(run("let r; try { /(a+)+$/.test('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab'); } catch (e) { r = e instanceof RangeError; } r"), "true");
        assert_eq!(
            run("/^[\\w.+-]+@\\w+\\.\\w+$/.test('a.b+c@site.org')"),
            "true"
        );
        assert_eq!(
            run("let n = 0; for (let i = 0; i < 100; i++) { if (/a(b)c/.test('xabcx')) n++; } n"),
            "100"
        );
        assert_eq!(
            run("JSON.stringify('a-b_c'.split(/[-_]/))"),
            r#"["a","b","c"]"#
        );
    }

    #[test]
    fn dates() {
        assert_eq!(run("new Date(0).toISOString()"), "1970-01-01T00:00:00.000Z");
        assert_eq!(run("Date.UTC(2000, 0, 1)"), "946684800000");
        assert_eq!(
            run("let d = new Date('2024-02-29T12:34:56.789Z'); [d.getTime(), d.getFullYear(), d.getMonth(), d.getDate(), d.getDay(), d.getHours(), d.getMinutes(), d.getSeconds(), d.getMilliseconds()].join()"),
            "1709210096789,2024,1,29,4,12,34,56,789"
        );
        assert_eq!(
            run("new Date(2024, 0, 31, 10).toISOString()"),
            "2024-01-31T10:00:00.000Z"
        );
        assert_eq!(run("let d = new Date(Date.UTC(2023, 0, 31)); d.setMonth(1); d.toISOString().slice(0, 10)"), "2023-03-03");
        assert_eq!(run("let d = new Date(0); d.setDate(d.getDate() + 40); d.setHours(25, 61); d.toISOString()"), "1970-02-11T02:01:00.000Z");
        assert_eq!(
            run("let a = new Date(1000), b = new Date(4500); b - a"),
            "3500"
        );
        assert_eq!(
            run("new Date(0) + 1"),
            "Thu Jan 01 1970 00:00:00 GMT+0000 (UTC)1"
        );
        assert_eq!(run("new Date(1000) < new Date(2000)"), "true");
        assert_eq!(
            run("JSON.stringify({d: new Date(0)})"),
            r#"{"d":"1970-01-01T00:00:00.000Z"}"#
        );
        assert_eq!(
            run("let d = new Date('nope'); d.getTime() + ',' + d + ',' + JSON.stringify(d)"),
            "NaN,Invalid Date,null"
        );
        assert_eq!(run("let r; try { new Date(NaN).toISOString(); } catch (e) { r = e instanceof RangeError; } r"), "true");
        assert_eq!(run("Date.parse('Thu, 01 Jan 1970 00:00:01 GMT') + ',' + Date.parse(new Date(1e12).toString()) + ',' + Date.parse('2000-01-01')"), "1000,1000000000000,946684800000");
        assert_eq!(
            run("Date.parse('2000-01-01T00:00:00+02:00')"),
            "946677600000"
        );
        assert_eq!(
            run("new Date(-1).toISOString() + new Date(Date.UTC(-1, 0)).getUTCFullYear()"),
            "1969-12-31T23:59:59.999Z-1"
        );
        assert_eq!(
            run("new Date(1e12).toUTCString()"),
            "Sun, 09 Sep 2001 01:46:40 GMT"
        );
        assert_eq!(
            run("let c = new Date(new Date(5)); c.getTime() + typeof Date()"),
            "5string"
        );
        assert_eq!(run("new Date(8.64e15 + 1).getTime()"), "NaN");
        let mut vm = Vm::new();
        vm.set_clock(|| 1234.7);
        let v = vm.eval("Date.now() + ',' + new Date().getTime()").unwrap();
        assert_eq!(vm.display(v), "1234,1234");
    }

    #[test]
    fn map_and_set() {
        assert_eq!(
            run("let m = new Map([[1, 'a'], ['1', 'b']]); m.set(NaN, 'n').set(-0, 'z'); m.get(1) + m.get('1') + m.get(NaN) + m.get(0) + m.size"),
            "abnz4"
        );
        assert_eq!(run("let m = new Map(); let k = {}; m.set(k, 1); m.has(k) + ',' + m.has({}) + ',' + m.delete(k) + ',' + m.delete(k) + ',' + m.size"), "true,false,true,false,0");
        assert_eq!(run("let m = new Map([['a', 1], ['b', 2], ['c', 3]]); let r = []; for (let [k, v] of m) r.push(k + v); r.join()"), "a1,b2,c3");
        assert_eq!(run("let m = new Map([['a', 1], ['b', 2]]); [...m.keys()].join() + [...m.values()].join() + [...m.entries()].join(';')"), "a,b1,2a,1;b,2");
        assert_eq!(run("let m = new Map([['a', 1], ['b', 2], ['c', 3]]); let r = []; for (let [k] of m) { r.push(k); if (k === 'a') { m.delete('b'); m.set('d', 4); } } r.join()"), "a,c,d");
        assert_eq!(run("let s = new Set([1, 2, 2, 3, 1]); s.size + ':' + [...s].join() + s.has(2) + s.add(9).size + s.delete(1) + s.size"), "3:1,2,3true4true3");
        assert_eq!(run("let r = []; new Set(['x', 'y']).forEach((v, k, s) => r.push(v + k + s.size)); r.join()"), "xx2,yy2");
        assert_eq!(
            run("let s = new Set('hello'); [...s].join('') + [...s.entries()][0].join()"),
            "heloh,h"
        );
        assert_eq!(
            run("let m = new Map([[1, 2]]); m.clear(); m.size + ',' + [...m].length"),
            "0,0"
        );
        assert_eq!(run("let m = new Map(); for (let i = 0; i < 200; i++) m.set(i, i); for (let i = 0; i < 195; i++) m.delete(i); m.set('x', 1); [...m.keys()].join()"), "195,196,197,198,199,x");
        assert_eq!(
            run("let r; try { Map(); } catch (e) { r = e instanceof TypeError; } r"),
            "true"
        );
        assert_eq!(
            run("let r; try { new Map([1]); } catch (e) { r = e instanceof TypeError; } r"),
            "true"
        );
    }

    #[test]
    fn weak_collections() {
        assert_eq!(run("let k = {}; let w = new WeakMap([[k, 5]]); w.get(k) + ',' + w.has(k) + ',' + w.has({}) + ',' + w.delete(k) + ',' + w.has(k)"), "5,true,false,true,false");
        assert_eq!(run("let r; try { new WeakMap().set(1, 2); } catch (e) { r = e instanceof TypeError; } r"), "true");
        assert_eq!(
            run("let k = {}; let s = new WeakSet(); s.add(k); s.has(k) + ',' + s.has({})"),
            "true,false"
        );
        // Entries whose key died are dropped, values stay alive while the key does.
        assert_eq!(
            run("let w = new WeakMap(); let keep = {}; w.set(keep, {n: 7}); for (let i = 0; i < 20000; i++) w.set({i}, {i}); let junk = []; for (let i = 0; i < 20000; i++) junk.push({i}); w.get(keep).n"),
            "7"
        );
    }

    #[test]
    fn json_parse_and_stringify() {
        assert_eq!(
            run(
                r#"let o = JSON.parse('{"a": [1, 2.5, -3e2, true, null], "b": {"c": "x\\ny\\u0041"}}'); o.a.join() + '|' + o.b.c"#
            ),
            "1,2.5,-300,true,|x\nyA"
        );
        assert_eq!(
            run(
                r#"JSON.stringify({a: [1, 'x', null, undefined, () => 1], b: undefined, c: {d: true}})"#
            ),
            r#"{"a":[1,"x",null,null,null],"c":{"d":true}}"#
        );
        assert_eq!(
            run("JSON.stringify({a: [1, 2], b: {}}, null, 2)"),
            "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": {}\n}"
        );
        assert_eq!(
            run(r#"JSON.stringify("a\"b\n\u0001")"#),
            r#""a\"b\n\u0001""#
        );
        assert_eq!(
            run("JSON.stringify(NaN) + JSON.stringify(undefined) + JSON.stringify(1/0)"),
            "nullundefinednull"
        );
        assert_eq!(
            run("JSON.stringify({a: 1, b: 2, c: 3}, ['a', 'c'])"),
            r#"{"a":1,"c":3}"#
        );
        assert_eq!(
            run("JSON.stringify({a: 1, b: 2}, (k, v) => typeof v === 'number' ? v * 2 : v)"),
            r#"{"a":2,"b":4}"#
        );
        assert_eq!(
            run("JSON.stringify({d: {toJSON() { return 7; }}})"),
            r#"{"d":7}"#
        );
        assert_eq!(
            run(
                "JSON.parse('[1,2,{\"a\":3}]', (k, v) => typeof v === 'number' ? v + 1 : v).join()"
            )
            .replace("[object Object]", "o"),
            "2,3,o"
        );
        assert_eq!(run("let o = {}; o.self = o; let r; try { JSON.stringify(o); } catch (e) { r = e instanceof TypeError; } r"), "true");
        for bad in ["{", "[1,]", "{'a':1}", "01", "1 2", "\"x", "tru", ""] {
            let src = alloc::format!("let r; try {{ JSON.parse({bad:?}); r = 'ok'; }} catch (e) {{ r = e instanceof SyntaxError; }} r");
            assert_eq!(run(&src), "true", "{bad}");
        }
    }

    #[test]
    fn object_statics() {
        assert_eq!(
            run(
                "let o = {a: 1, b: 2}; Object.values(o).join() + '|' + Object.entries(o).join(';')"
            ),
            "1,2|a,1;b,2"
        );
        assert_eq!(run("Object.assign({a: 1}, {b: 2}, null, {a: 3}).a + Object.keys(Object.assign({}, {x: 1}, {y: 2})).join()"), "3x,y");
        assert_eq!(run("let o = Object.freeze({a: 1}); o.a = 2; o.b = 3; delete o.a; o.a + ',' + o.b + ',' + Object.isFrozen(o)"), "1,undefined,true");
        assert_eq!(run("let a = Object.freeze([1, 2]); a[0] = 9; a.length = 0; a.join() + Object.isFrozen(a)"), "1,2true");
        assert_eq!(run("let a = Object.freeze([1]); let r; try { a.push(2); } catch (e) { r = e instanceof TypeError; } r"), "true");
        assert_eq!(run("let o = Object.seal({a: 1}); o.a = 5; o.b = 1; delete o.a; o.a + ',' + o.b + ',' + Object.isSealed(o) + Object.isFrozen(o)"), "5,undefined,truefalse");
        assert_eq!(
            run("let o = Object.preventExtensions({}); o.x = 1; Object.isExtensible(o) + '' + o.x"),
            "falseundefined"
        );
        assert_eq!(run("let p = {hi() { return 'hi'; }}; let o = Object.create(p); o.hi() + (Object.getPrototypeOf(o) === p)"), "hitrue");
        assert_eq!(run("Object.create(null).toString === undefined"), "true");
        assert_eq!(
            run("let o = Object.create({}, {x: {value: 5, enumerable: true}}); o.x"),
            "5"
        );
        assert_eq!(run("let o = {}; Object.defineProperty(o, 'x', {value: 1}); o.x = 2; o.x + ',' + Object.keys(o).length + ',' + o.propertyIsEnumerable('x')"), "1,0,false");
        assert_eq!(run("let o = {}; Object.defineProperty(o, 'g', {get() { return 7; }, enumerable: true}); o.g + Object.keys(o).join()"), "7g");
        assert_eq!(run("let o = {}; Object.defineProperty(o, 'x', {value: 1}); let r; try { Object.defineProperty(o, 'x', {value: 2}); } catch (e) { r = e instanceof TypeError; } r"), "true");
        assert_eq!(run("Object.defineProperties({}, {a: {value: 1, enumerable: true}, b: {value: 2, enumerable: true}}).b"), "2");
        assert_eq!(run("Object.getOwnPropertyNames({a: 1, b: 2}).join() + Object.getOwnPropertyNames([5]).join()"), "a,b0,length");
        assert_eq!(run("let d = Object.getOwnPropertyDescriptor({a: 1}, 'a'); d.value + '' + d.writable + d.enumerable + d.configurable"), "1truetruetrue");
        assert_eq!(run("Object.getOwnPropertyDescriptor({}, 'a')"), "undefined");
        assert_eq!(run("Object.fromEntries([['a', 1], ['b', 2]]).b + Object.fromEntries(Object.entries({x: 5})).x"), "7");
        assert_eq!(
            run("Object.is(NaN, NaN) + '' + Object.is(0, -0) + Object.is('a', 'a')"),
            "truefalsetrue"
        );
        assert_eq!(
            run("Object.hasOwn({a: 1}, 'a') + '' + Object.hasOwn({}, 'toString')"),
            "truefalse"
        );
        assert_eq!(run("let a = {}; let b = Object.setPrototypeOf({}, a); a.isPrototypeOf(b) + '' + b.isPrototypeOf(a)"), "truefalse");
        assert_eq!(run("let r; try { Object.setPrototypeOf(Object.prototype, {}); } catch (e) { r = e instanceof TypeError; } r"), "true");
        assert_eq!(run("let g = Object.groupBy([1, 2, 3, 4], x => x % 2 ? 'odd' : 'even'); g.odd.join() + '|' + g.even.join()"), "1,3|2,4");
        assert_eq!(
            run("Object.getPrototypeOf('s') === String.prototype"),
            "true"
        );
        assert_eq!(
            run("Object.keys('ab').length"),
            "error: Uncaught TypeError: Object.keys needs an object"
        );
    }

    #[test]
    fn array_methods() {
        assert_eq!(
            run("let a = [1, 2, 3]; a.shift() + ',' + a.unshift(9, 8) + ',' + a.join('')"),
            "1,4,9823"
        );
        assert_eq!(run("[1, 2, 3, 4].slice(1, 3).join() + '|' + [1, 2, 3].slice(-2).join() + '|' + [1, 2].slice(5).length"), "2,3|2,3|0");
        assert_eq!(run("let a = [1, 2, 3, 4, 5]; let r = a.splice(1, 2, 'x', 'y', 'z'); r.join() + '|' + a.join()"), "2,3|1,x,y,z,4,5");
        assert_eq!(run("let a = [1, 2, 3]; a.splice(1); a.join()"), "1");
        assert_eq!(run("[1].concat([2, 3], 4, [[5]]).length"), "5");
        assert_eq!(
            run("[1, 2, 3].reverse().join() + [3, 1, 2].toReversed().join()"),
            "3,2,12,1,3"
        );
        assert_eq!(
            run("[1, 2, 3, 2].indexOf(2) + [1, 2, 3, 2].lastIndexOf(2) + [1].indexOf(5)"),
            "3"
        );
        assert_eq!(
            run("[1, NaN].includes(NaN) + '' + [1, 2].includes(3) + [1, 2, 3].includes(1, 1)"),
            "truefalsefalse"
        );
        assert_eq!(run("[5, 8, 12].find(x => x > 6) + ',' + [5, 8, 12].findIndex(x => x > 6) + ',' + [5, 8, 12].findLast(x => x < 12) + ',' + [1].find(x => x > 3)"), "8,1,8,undefined");
        assert_eq!(
            run("[1, 2, 3, 4].filter(x => x % 2 == 0).join() + [1, 2, 3].map(x => x * x).join()"),
            "2,41,4,9"
        );
        assert_eq!(
            run("let s = 0; [1, 2, 3].forEach((x, i) => s += x * i); s"),
            "8"
        );
        assert_eq!(run("[1, 2, 3, 4].reduce((a, b) => a + b) + ',' + [1, 2, 3].reduce((a, b) => a + b, 10) + ',' + [[1], [2]].reduceRight((a, b) => a.concat(b)).join()"), "10,16,2,1");
        assert_eq!(
            run("[].reduce((a, b) => a)"),
            "error: Uncaught TypeError: reduce of empty array with no initial value"
        );
        assert_eq!(run("[1, 2, 3].some(x => x > 2) + '' + [1, 2, 3].every(x => x > 2) + [].every(x => false)"), "truefalsetrue");
        assert_eq!(
            run("[1, 2, 3, 4].fill(0, 1, 3).join() + new Array(3).fill(7).join()"),
            "1,0,0,47,7,7"
        );
        assert_eq!(run("[1, [2, [3, [4]]]].flat().length + ',' + [1, [2, [3, [4]]]].flat(Infinity).join() + ',' + [1, 2].flatMap(x => [x, x * 10]).join()"), "3,1,2,3,4,1,10,2,20");
        assert_eq!(run("[3, 1, 2].sort().join() + [10, 9, 1].sort().join() + [10, 9, 1].sort((a, b) => a - b).join()"), "1,2,31,10,91,9,10");
        assert_eq!(run("let r = [{k: 1, v: 'a'}, {k: 0, v: 'b'}, {k: 1, v: 'c'}, {k: 0, v: 'd'}].sort((x, y) => x.k - y.k).map(o => o.v).join(''); r"), "bdac");
        assert_eq!(run("[3, undefined, 1].sort().join()"), "1,3,");
        assert_eq!(
            run("let a = [3, 1, 2]; let b = a.toSorted(); a.join() + '|' + b.join()"),
            "3,1,2|1,2,3"
        );
        assert_eq!(run("[1, 2, 3].at(-1) + [1, 2, 3].at(5)"), "NaN");
        assert_eq!(
            run("[...[7, 8].keys()].join() + [...[7, 8].values()].join() + [...[7, 8].entries()].join(';')"),
            "0,17,80,7;1,8"
        );
        assert_eq!(run("Array.from('abc').join() + Array.from({length: 3}, (v, i) => i * 2).join() + Array.from([1, 2], x => x + 1).join()"), "a,b,c0,2,42,3");
        assert_eq!(run("Array.from(new Set([1, 1, 2])).join()"), "1,2");
        assert_eq!(run("Array.of(7, 8).length + Array.of(3)[0]"), "5");
        assert_eq!(
            run("Array.from((function*() { yield 1; yield 2; })()).join()"),
            "1,2"
        );
        assert_eq!(run("[1, 2, 3].copyWithin(0, 1).join()"), "2,3,3");
        assert_eq!(
            run("[1, 2, 3].map(x => { throw 'e'; })"),
            "error: Uncaught e"
        );
        assert_eq!(
            run("[1,2,3].filter(1)"),
            "error: Uncaught TypeError: callback is not a function"
        );
    }

    #[test]
    fn string_methods() {
        assert_eq!(
            run("'hello'.charAt(1) + 'hello'.charCodeAt(0) + 'hello'.at(-1)"),
            "e104o"
        );
        assert_eq!(
            run("'hello'.indexOf('l') + 'hello'.lastIndexOf('l') + 'hello'.indexOf('z')"),
            "4"
        );
        assert_eq!(run("'hello'.includes('ell') + '' + 'hello'.startsWith('he') + 'hello'.endsWith('lo') + 'hello'.startsWith('x')"), "truetruetruefalse");
        assert_eq!(
            run("'hello world'.slice(3, 8) + '|' + 'hello'.slice(-3) + '|' + 'hello'.slice(2, -1)"),
            "lo wo|llo|ll"
        );
        assert_eq!(
            run("'hello'.substring(3, 1) + '|' + 'hello'.substr(1, 3) + '|' + 'hello'.substr(-2)"),
            "el|ell|lo"
        );
        assert_eq!(
            run("'Hello'.toUpperCase() + 'Hello'.toLowerCase() + 'stra\\u00dfe'.toUpperCase()"),
            "HELLOhelloSTRASSE"
        );
        assert_eq!(
            run("'  x y  '.trim() + '|' + '  x'.trimStart() + '|' + 'x  '.trimEnd() + '|'"),
            "x y|x|x|"
        );
        assert_eq!(
            run("'5'.padStart(3, '0') + '5'.padEnd(3, 'ab') + 'abc'.padStart(2)"),
            "0055ababc"
        );
        assert_eq!(run("'ab'.repeat(3) + 'x'.repeat(0)"), "ababab");
        assert_eq!(run("'a,b,c'.split(',').length + 'abc'.split('').join('-') + 'a,b,c'.split(',', 2).join('')"), "3a-b-cab");
        assert_eq!(
            run("'abc'.split().length + 'a--b'.split('--').join('+')"),
            "1a+b"
        );
        assert_eq!(run("'a'.concat('b', 1, null)"), "ab1null");
        assert_eq!(
            run("'aXbXc'.replace('X', '-') + 'aXbXc'.replaceAll('X', '-')"),
            "a-bXca-b-c"
        );
        assert_eq!(
            run("'abc'.replace('b', m => m.toUpperCase() + '!')"),
            "aB!c"
        );
        assert_eq!(run("'abc'.replace('b', '[$&|$`|$\\'|$$]')"), "a[b|a|c|$]c");
        assert_eq!(
            run("'a'.localeCompare('b') + 'b'.localeCompare('a') + 'a'.localeCompare('a')"),
            "0"
        );
        assert_eq!(
            run("String(12) + String(null) + String(undefined) + String([1, 2]) + String()"),
            "12nullundefined1,2"
        );
        assert_eq!(
            run("String.fromCharCode(72, 105) + String.fromCodePoint(128512).length"),
            "Hi2"
        );
        assert_eq!(run("'\u{1F600}'.codePointAt(0)"), "128512");
        assert_eq!(run("'abc'.length + 'abc'[1]"), "3b");
        assert_eq!(run("(5).toString().padStart(3, '0')"), "005");
        assert_eq!(
            run("''.padStart(1e9)"),
            "error: Uncaught RangeError: string too long"
        );
        assert_eq!(
            run("'x'.repeat(-1)"),
            "error: Uncaught RangeError: invalid repeat count"
        );
    }

    #[test]
    fn math_object() {
        assert_eq!(
            run("Math.floor(2.7) + Math.ceil(2.1) + Math.round(2.5) + Math.trunc(-2.7)"),
            "6"
        );
        assert_eq!(run("Math.max(1, 5, 3) + Math.min(4, 2)"), "7");
        assert_eq!(run("Math.max()"), "-Infinity");
        assert_eq!(run("Math.max(1, NaN)"), "NaN");
        assert_eq!(run("Math.sqrt(144) + Math.abs(-3) + Math.pow(2, 8)"), "271");
        assert_eq!(run("Math.pow(2, 0.5) === Math.SQRT2"), "true");
        assert_eq!(run("2 ** 0.5 === Math.SQRT2"), "true");
        assert_eq!(run("Math.hypot(3, 4)"), "5");
        assert_eq!(run("Math.sign(-5) + Math.sign(0) + Math.sign(9)"), "0");
        assert_eq!(run("Math.log2(1024) + Math.log10(1000)"), "13");
        assert_eq!(run("Math.sin(0) + Math.cos(0)"), "1");
        assert_eq!(run("Math.atan2(1, 1) === Math.PI / 4"), "true");
        assert_eq!(run("let r = Math.random(); r >= 0 && r < 1"), "true");
        assert_eq!(run("Math.imul(65536, 65536) + Math.clz32(1)"), "31");
        assert_eq!(run("typeof Math.PI"), "number");
    }

    #[test]
    fn number_functions() {
        assert_eq!(run("Number('42') + Number('') + Number(true)"), "43");
        assert_eq!(run("Number()"), "0");
        assert_eq!(
            run("Number.isInteger(5) + '' + Number.isInteger(5.5) + Number.isInteger('5')"),
            "truefalsefalse"
        );
        assert_eq!(
            run("Number.isNaN(NaN) + '' + Number.isNaN('x') + isNaN('x')"),
            "truefalsetrue"
        );
        assert_eq!(run("Number.MAX_SAFE_INTEGER"), "9007199254740991");
        assert_eq!(run("Number.EPSILON > 0"), "true");
        assert_eq!(
            run("parseInt('42px') + parseInt('0x1f') + parseInt('101', 2)"),
            "78"
        );
        assert_eq!(run("parseInt('abc')"), "NaN");
        assert_eq!(run("parseInt('  -7 ')"), "-7");
        assert_eq!(
            run("parseFloat('3.14abc') + parseFloat('.5') + parseFloat('1e3x')"),
            "1003.64"
        );
        assert_eq!(run("parseFloat('x')"), "NaN");
        assert_eq!(
            run("(255).toString(16) + (255).toString(2) + (0.5).toString(2)"),
            "ff111111110.1"
        );
        assert_eq!(run("(-255).toString(36)"), "-73");
        assert_eq!(run("(1.005).toFixed(2) + ',' + (1.45).toFixed(1) + ',' + (2.5).toFixed(0) + ',' + (-2.5).toFixed(0)"), "1.00,1.4,3,-3");
        assert_eq!(run("(0).toFixed(2) + ',' + (123.456).toFixed(1) + ',' + (0.000001).toFixed(7) + ',' + (-0.0001).toFixed(2)"), "0.00,123.5,0.0000010,0.00");
        assert_eq!(run("(1e21).toFixed(2)"), "1e+21");
        assert_eq!(run("(123.456).toPrecision(4) + ',' + (0.00001234).toPrecision(2) + ',' + (123456).toPrecision(2)"), "123.5,0.000012,1.2e+5");
        assert_eq!(
            run("(12345).toExponential(2) + ',' + (0.5).toExponential()"),
            "1.23e+4,5e-1"
        );
        assert_eq!(run("(5).toString() + true.toString()"), "5true");
        assert_eq!(
            run("Boolean(0) + '' + Boolean('x') + Boolean([])"),
            "falsetruetrue"
        );
        assert_eq!(run("isFinite('12') + '' + isFinite(Infinity)"), "truefalse");
    }

    #[test]
    fn promises() {
        assert_eq!(
            run_async("out.push(1); Promise.resolve(2).then(v => out.push(v)); out.push(3);"),
            "1,3,2"
        );
        assert_eq!(
            run_async("new Promise((res) => res(5)).then(v => v + 1).then(v => out.push(v));"),
            "6"
        );
        assert_eq!(
            run_async("Promise.reject('e').catch(e => out.push('c' + e));"),
            "ce"
        );
        assert_eq!(
            run_async("new Promise(() => { throw 'x'; }).catch(e => out.push(e));"),
            "x"
        );
        assert_eq!(run_async("Promise.resolve(1).then(v => { throw 'bad'; }).then(() => out.push('no'), e => out.push(e));"), "bad");
        assert_eq!(
            run_async("Promise.resolve(1).finally(() => out.push('f')).then(v => out.push(v));"),
            "f,1"
        );
        assert_eq!(
            run_async("Promise.resolve(1).then(() => Promise.resolve(7)).then(v => out.push(v));"),
            "7"
        );
        assert_eq!(run_async("let t = { then(res) { res('thenable'); } }; Promise.resolve(t).then(v => out.push(v));"), "thenable");
        assert_eq!(run_async("Promise.all([1, Promise.resolve(2), new Promise(r => r(3))]).then(v => out.push(v.join('+')));"), "1+2+3");
        assert_eq!(
            run_async("Promise.all([1, Promise.reject('no')]).catch(e => out.push(e));"),
            "no"
        );
        assert_eq!(
            run_async("Promise.all([]).then(v => out.push(v.length));"),
            "0"
        );
        assert_eq!(run_async("Promise.race([new Promise(() => {}), Promise.resolve('first')]).then(v => out.push(v));"), "first");
        assert_eq!(run_async("Promise.allSettled([1, Promise.reject('r')]).then(v => out.push(v[0].status + v[1].reason));"), "fulfilledr");
        assert_eq!(
            run_async("queueMicrotask(() => out.push('m')); out.push('s');"),
            "s,m"
        );
        assert_eq!(run_async("let p = new Promise(r => r(1)); p.then(v => out.push('a' + v)); p.then(v => out.push('b' + v));"), "a1,b1");
        assert_eq!(
            run_async(
                "let r; new Promise((a, b) => { a(1); a(2); b(3); }).then(v => out.push(v));"
            ),
            "1"
        );
        assert_eq!(run_async("let p = new Promise(r => r()); let d = p.then(() => d); d.catch(e => out.push(e instanceof TypeError));"), "true");
        assert_eq!(
            run("Promise(function () {})"),
            "error: Uncaught TypeError: Promise constructor cannot be invoked without new"
        );
    }

    #[test]
    fn promises_survive_collection() {
        let mut vm = Vm::new();
        vm.eval(
            "globalThis.total = 0; async function f(i) { let s = 'x' + i; let o = {a: [i, s]}; await null; await new Promise(r => r(o)); return s + 'y'; } \
             for (let i = 0; i < 20000; i++) { f(i).then(v => { total += v.length; }); } \
             Promise.all([1, 2, 3].map ? [] : []).then(() => {});",
        )
        .unwrap();
        vm.run_jobs().unwrap();
        let v = vm.eval("total").unwrap();
        assert_eq!(vm.display(v), "128890");
    }

    #[test]
    fn async_functions() {
        assert_eq!(
            run_async("async function f() { return 4; } f().then(v => out.push(v));"),
            "4"
        );
        assert_eq!(run_async("async function f() { out.push('in'); await null; out.push('after'); } f(); out.push('out');"), "in,out,after");
        assert_eq!(run_async("async function f() { let a = await Promise.resolve(1); let b = await 2; return a + b; } f().then(v => out.push(v));"), "3");
        assert_eq!(
            run_async("async function f() { throw 'oops'; } f().catch(e => out.push(e));"),
            "oops"
        );
        assert_eq!(run_async("async function f() { try { await Promise.reject('r'); } catch (e) { return 'caught ' + e; } } f().then(v => out.push(v));"), "caught r");
        assert_eq!(run_async("async function g() { return 1; } async function f() { return (await g()) + (await g()); } f().then(v => out.push(v));"), "2");
        assert_eq!(
            run_async("let f = async (x) => x * 2; f(4).then(v => out.push(v));"),
            "8"
        );
        assert_eq!(
            run_async("let f = async x => await x + 1; f(1).then(v => out.push(v));"),
            "2"
        );
        assert_eq!(run_async("let o = { async m(a) { return this.k + a; }, k: 10 }; o.m(1).then(v => out.push(v));"), "11");
        assert_eq!(run_async("class C { async m() { return 'c'; } static async s() { return 's'; } } new C().m().then(v => out.push(v)); C.s().then(v => out.push(v));"), "c,s");
        assert_eq!(
            run_async(
                "async function f() { for (const p of [1, 2, 3]) { out.push(await p); } } f();"
            ),
            "1,2,3"
        );
        assert_eq!(run_async("async function f(n) { if (n == 0) return 0; return n + await f(n - 1); } f(5).then(v => out.push(v));"), "15");
        assert_eq!(run_async("let async = 5; out.push(async);"), "5");
        assert_eq!(
            run_async("function f() { let await = 3; return await; } out.push(f());"),
            "3"
        );
        assert!(run("function f() { await 1; }").starts_with("error"));
        assert_eq!(run_async("async function f() { await new Promise(() => {}); out.push('never'); } f(); out.push('done');"), "done");
    }

    #[test]
    fn generators() {
        assert_eq!(run("function* g() { yield 1; yield 2; return 3; } let it = g(); let a = it.next(); let b = it.next(); let c = it.next(); let d = it.next(); a.value + '' + b.value + c.value + c.done + d.done"), "123truetrue");
        assert_eq!(
            run("function* g() { yield 1; yield 2; yield 3; } [...g()].join()"),
            "1,2,3"
        );
        assert_eq!(
            run("function* g() { yield 1; yield 2; } let s = 0; for (const v of g()) s += v; s"),
            "3"
        );
        assert_eq!(run("function* g() { let x = yield 1; let y = yield x + 1; return x + y; } let it = g(); it.next(); let a = it.next(10).value; let r = it.next(5); a + ':' + r.value + r.done"), "11:15true");
        assert_eq!(run("function* nat() { let i = 0; while (true) yield i++; } let t = 0; for (const n of nat()) { if (n > 4) break; t += n; } t"), "10");
        assert_eq!(run("function* a() { yield 1; yield 2; } function* b() { yield 0; yield* a(); yield 3; } [...b()].join()"), "0,1,2,3");
        assert_eq!(
            run("function* g() { yield* [7, 8]; } [...g()].join()"),
            "7,8"
        );
        assert_eq!(
            run("function* g(a, b = 2) { yield a + b; yield arguments.length; } [...g(1)].join()"),
            "3,1"
        );
        assert_eq!(run("function* g() { try { yield 1; yield 2; } catch (e) { yield 'caught ' + e; } } let it = g(); it.next(); it.throw('x').value"), "caught x");
        assert_eq!(run("function* g() { try { yield 1; } finally { } } let it = g(); it.next(); let r = it.return(9); r.value + '' + r.done + it.next().done"), "9truetrue");
        assert_eq!(
            run("let o = { *g() { yield this.k; }, k: 5 }; [...o.g()].join()"),
            "5"
        );
        assert_eq!(
            run("class C { *[Symbol.iterator]() { yield 1; yield 2; } } [...new C()].join()"),
            "1,2"
        );
        assert_eq!(
            run("function* g() { yield 1; } let it = g(); it === it[Symbol.iterator]()"),
            "true"
        );
        assert_eq!(run("function* g() { throw new Error('boom'); } let r; try { g().next(); } catch (e) { r = e.message; } r"), "boom");
        assert_eq!(run("function* g() { let it = g2; yield it.next().value; } let g2 = g(); let r; try { g2.next(); } catch (e) { r = e instanceof TypeError; } r"), "true");
        assert_eq!(run("function* fibs() { let [a, b] = [0, 1]; for (;;) { yield a; [a, b] = [b, a + b]; } } let out = []; for (const f of fibs()) { if (out.length == 8) break; out.push(f); } out.join()"), "0,1,1,2,3,5,8,13");
        assert_eq!(
            run("function f() { yield 1; }"),
            "error: SyntaxError yield outside of a generator"
        );
    }

    #[test]
    fn arguments_object() {
        assert_eq!(
            run("function f() { return arguments.length; } f(1, 2, 3)"),
            "3"
        );
        assert_eq!(
            run("function f(a) { return arguments[1] + a; } f(1, 2)"),
            "3"
        );
        assert_eq!(
            run("function f(a, ...r) { return arguments.length + r.length; } f(1, 2, 3)"),
            "5"
        );
        assert_eq!(run("function f() { let s = 0; for (const v of arguments) s += v; return s; } f(1, 2, 3)"), "6");
        assert_eq!(
            run("function f() { return (() => arguments.length)(); } f(4, 5)"),
            "2"
        );
        assert_eq!(
            run("function f({a}, b) { return arguments.length + a + b; } f({a: 1}, 2)"),
            "5"
        );
        assert_eq!(
            run("function f() { return typeof arguments; } f()"),
            "object"
        );
    }

    #[test]
    fn symbols_and_iterators() {
        assert_eq!(run("typeof Symbol()"), "symbol");
        assert_eq!(
            run("let a = Symbol('x'), b = Symbol('x'); a === b"),
            "false"
        );
        assert_eq!(run("let s = Symbol(); let o = {[s]: 5}; o[s]"), "5");
        assert_eq!(
            run("let it = { [Symbol.iterator]() { let i = 0; return { next() { i++; return i > 3 ? {done: true} : {value: i * 10, done: false}; } }; } }; let s = 0; for (const v of it) s += v; s"),
            "60"
        );
        assert_eq!(
            run("let it = { [Symbol.iterator]() { let i = 0; return { next() { i++; return {value: i, done: i > 3}; } }; } }; [...it].join()"),
            "1,2,3"
        );
        assert_eq!(
            run("let it = { [Symbol.iterator]() { let i = 0; return { next() { i++; return {value: i, done: i > 5}; } }; } }; let [a, b, ...r] = it; a + b + r.length"),
            "6"
        );
        assert_eq!(
            run("class R { constructor(n) { this.n = n; } [Symbol.iterator]() { let i = 0, n = this.n; return { next: () => ({ value: i, done: i++ >= n }) }; } } let t = 0; for (const v of new R(4)) t += v; t"),
            "6"
        );
        assert_eq!(
            run("for (const v of {}) ;"),
            "error: Uncaught TypeError: value is not iterable"
        );
        assert_eq!(
            run("let it = { [Symbol.iterator]() { return { next() { throw new Error('stop'); } }; } }; let r; try { for (const v of it) ; } catch (e) { r = e.message; } r"),
            "stop"
        );
    }

    #[test]
    fn destructuring() {
        assert_eq!(run("let [a, b] = [1, 2]; a + b"), "3");
        assert_eq!(
            run("let [a, , c = 9, ...r] = [1, 2, undefined, 4, 5]; a + c + r.length"),
            "12"
        );
        assert_eq!(run("const {x, y: z = 5, ...rest} = {x: 1, p: 2, q: 3}; x + z + Object.keys(rest).length"), "8");
        assert_eq!(run("let a = 1, b = 2; [a, b] = [b, a]; a * 10 + b"), "21");
        assert_eq!(
            run("let o = {}; ({a: o.p, b: o['q']} = {a: 1, b: 2}); o.p + o.q"),
            "3"
        );
        assert_eq!(
            run("function f({a, b = 2}, [c]) { return a + b + c; } f({a: 1}, [10])"),
            "13"
        );
        assert_eq!(run("var {k} = {k: 4}; k"), "4");
        assert_eq!(run("let {a: {b}} = {a: {b: 7}}; b"), "7");
        assert_eq!(run("let [x, y] = 'hi'; x + y"), "hi");
        assert_eq!(run("let fs = []; for (const [i, v] of [[0, 'a'], [1, 'b']]) fs.push(() => i + v); fs[0]() + fs[1]()"), "0a1b");
        assert_eq!(
            run(
                "let r = 'ok'; try { let {a} = null; } catch (e) { r = e instanceof TypeError; } r"
            ),
            "true"
        );
        assert_eq!(
            run("let [a] = 5"),
            "error: Uncaught TypeError: value is not iterable"
        );
    }

    #[test]
    fn for_of_and_for_in() {
        assert_eq!(run("let s = 0; for (const v of [1, 2, 3]) s += v; s"), "6");
        assert_eq!(run("let s = ''; for (let c of 'abc') s = c + s; s"), "cba");
        assert_eq!(
            run("let s = ''; for (const c of 'a\u{1F600}b') s += '|'; s.length"),
            "3"
        );
        assert_eq!(
            run("let k = []; for (const i in {a: 1, b: 2}) k.push(i); k.join()"),
            "a,b"
        );
        assert_eq!(
            run("let k = []; for (const i in [5, 6]) k.push(i); k.join()"),
            "0,1"
        );
        assert_eq!(run("function P() { this.own = 1; } P.prototype.inh = 2; let k = []; for (const i in new P()) k.push(i); k.join()"), "own,inh");
        assert_eq!(run("let n = 0; for (const v of [1, 2, 3, 4]) { if (v == 2) continue; if (v == 4) break; n += v; } n"), "4");
        assert_eq!(run("let x; for (x of [7, 8]); x"), "8");
        assert_eq!(run("var t = 0; for (var v of [1, 2]) t += v; t + v"), "5");
        assert_eq!(
            run("let a = [1, 2]; let n = 0; for (const v of a) { if (n < 3) a.push(v); n++; } n"),
            "5"
        );
        assert_eq!(
            run("for (const v of 5) ;"),
            "error: Uncaught TypeError: value is not iterable"
        );
        assert_eq!(run("let n = 0; outer: for (const a of [1, 2]) { for (const b of [1, 2]) { if (b == 2) continue outer; n++; } } n"), "2");
    }

    #[test]
    fn template_literals() {
        assert_eq!(run("`abc`"), "abc");
        assert_eq!(run("let a = 2; `a=${a} b=${a + 1}!`"), "a=2 b=3!");
        assert_eq!(run("`${1}${2}${3}`"), "123");
        assert_eq!(run("`x${`y${1 + 1}z`}w`"), "xy2zw");
        assert_eq!(run("let o = {a: 'q'}; `${o.a}${{}.x}`"), "qundefined");
        assert_eq!(run("let s = 'a'; s = `${s}${s}`; s"), "aa");
        assert_eq!(run("`line1\nline2`.length"), "11");
        assert_eq!(run("`${'}'}`"), "}");
        assert_eq!(run("function f() { return `n${[1,2].length}`; } f()"), "n2");
    }

    #[test]
    fn deeply_nested_templates_are_an_error() {
        let source = format!("{}1{}", "`${".repeat(5000), "}`".repeat(5000));
        assert!(run(&source).starts_with("error"));
        let unterminated = "`${".repeat(5000);
        assert!(run(&unterminated).starts_with("error"));
    }

    #[test]
    fn switch_statements() {
        let f = "function f(x) { let r = ''; switch (x) { case 1: r += 'a'; case 2: r += 'b'; break; case 3: { r += 'c'; break; } default: r += 'd'; case 9: r += 'e'; } return r; } ";
        assert_eq!(run(&format!("{f} f(1)")), "ab");
        assert_eq!(run(&format!("{f} f(2)")), "b");
        assert_eq!(run(&format!("{f} f(3)")), "c");
        assert_eq!(run(&format!("{f} f(4)")), "de");
        assert_eq!(run(&format!("{f} f(9)")), "e");
        assert_eq!(
            run("switch ('1') { case 1: 'num'; break; default: 'dflt' }"),
            "dflt"
        );
        assert_eq!(
            run("let n = 0; for (let i = 0; i < 5; i++) { switch (i) { case 1: continue; case 3: break; default: n += 10; } n += 1; } n"),
            "34"
        );
        assert_eq!(
            run("let r = 0; out: for (;;) { switch (1) { case 1: break out; } r = 1; } r"),
            "0"
        );
        assert_eq!(run("function g(x) { switch (x) { case 1: let y = 5; return y; } return 0; } g(1) + g(2)"), "5");
        assert_eq!(run("switch (3) {}  7"), "7");
    }

    #[test]
    fn private_class_members() {
        assert_eq!(
            run("class C { #n = 5; get() { return this.#n; } inc() { this.#n++; this.#n += 2; return this.#n; } } let c = new C(); c.inc() + ',' + c.get()"),
            "8,8"
        );
        // Private names are invisible from the outside.
        assert_eq!(
            run("class C { #n = 1; pub = 2; } let c = new C(); Object.keys(c).join() + JSON.stringify(c) + Object.getOwnPropertyNames(c).join()"),
            "pub{\"pub\":2}pub"
        );
        // Private methods, accessors and static members.
        assert_eq!(
            run("class C { #m() { return 3; } get #v() { return 4; } set #v(x) { this.w = x; } static #s = 6; static #sm() { return C.#s; } t() { this.#v = 9; return this.#m() + this.#v + C.#sm() + this.w; } } new C().t()"),
            "22"
        );
        // Fields see each other and the constructor arguments are not required.
        assert_eq!(
            run("class C { #a = 1; #b = this.#a + 1; r() { return this.#b; } } new C().r()"),
            "2"
        );
        // Brand checks.
        assert_eq!(
            run("class C { #n = 1; static read(o) { return o.#n; } static has(o) { return #n in o; } } let r = []; r.push(C.has(new C()), C.has({})); try { C.read({}); } catch (e) { r.push(e instanceof TypeError); } r.join()"),
            "true,false,true"
        );
        // A method cannot be assigned and each class evaluation has its own names.
        assert_eq!(
            run("class C { #m() {} f() { this.#m = 1; } } let r; try { new C().f(); } catch (e) { r = e instanceof TypeError; } r"),
            "true"
        );
        assert_eq!(
            run("function make() { return class { #x = 1; static get(o) { return o.#x; } }; } let A = make(), B = make(); let r; try { A.get(new B()); } catch (e) { r = 'no'; } r"),
            "no"
        );
        // Inheritance and nested closures.
        assert_eq!(
            run("class A { #p = 1; getP() { return (() => this.#p)(); } } class B extends A { #q = 2; sum() { return this.getP() + this.#q; } } new B().sum()"),
            "3"
        );
        assert_eq!(
            run("class C { #n = 1; } let c = Object.freeze(new C()); 'ok'"),
            "ok"
        );
    }

    #[test]
    fn class_static_blocks_and_inner_name() {
        assert_eq!(
            run("let log = []; class C { static a = log.push('a'); static { log.push('b'); C.x = 7; } static c = log.push('c'); } log.join() + C.x"),
            "a,b,c7"
        );
        assert_eq!(
            run("let o = class Inner { who() { return Inner.name + typeof Inner; } }; new o().who() + typeof Inner"),
            "Innerfunctionundefined"
        );
        assert_eq!(
            run("class A { static make() { return new A(); } } let B = A; A = null; B.make() instanceof B"),
            "true"
        );
    }

    #[test]
    fn class_native_parents_and_scoping() {
        assert_eq!(
            run("class L extends Array { sum() { return this.reduce((a, b) => a + b, 0); } } let l = new L(); l.push(1, 2, 3); l.sum() + ',' + l.length + ',' + Array.isArray(l) + ',' + (l instanceof L)"),
            "6,3,true,true"
        );
        assert_eq!(
            run("class M extends Map { n() { return this.size; } } let m = new M(); m.set(1, 2); m.n() + ',' + (m instanceof Map)"),
            "1,true"
        );
        // Field initializers do not see the constructor parameters.
        assert_eq!(
            run("let x = 5; class A { f = x; constructor(x) { this.g = x; } } new A(9).f + ',' + new A(9).g"),
            "5,9"
        );
        assert_eq!(
            run("function f(a, b) {} f.name + f.length + (class K {}).name"),
            "f2K"
        );
    }

    #[test]
    fn iterators_are_closed_on_early_exit() {
        let setup = "let log = []; function mk(n) { let i = 0; return { [Symbol.iterator]() { return this; }, next() { return i < n ? { value: i++, done: false } : { value: undefined, done: true }; }, return() { log.push('closed'); return {}; } }; } ";
        let run_log = |body: &str| run(&format!("{setup}{body} log.join()"));
        // Break, return, throw and an outer continue close the iterator.
        assert_eq!(
            run_log("for (let x of mk(5)) { if (x == 1) break; }"),
            "closed"
        );
        assert_eq!(
            run_log("function f() { for (let x of mk(5)) { return x; } } f();"),
            "closed"
        );
        assert_eq!(
            run_log("try { for (let x of mk(5)) { throw 1; } } catch (e) {}"),
            "closed"
        );
        assert_eq!(
            run_log("outer: for (let a of [1, 2]) { for (let x of mk(5)) { continue outer; } }"),
            "closed,closed"
        );
        // Normal completion and continue do not close.
        assert_eq!(
            run_log("for (let x of mk(3)) { if (x == 1) continue; }"),
            ""
        );
        // An error from return replaces a break but not a throw.
        assert_eq!(
            run("let it = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, return() { throw 'late'; } }; let r; try { for (let x of it) { break; } } catch (e) { r = e; } try { for (let x of it) { throw 'first'; } } catch (e) { r += e; } r"),
            "latefirst"
        );
        // Destructuring closes an iterator it did not exhaust.
        assert_eq!(run_log("let [a, b] = mk(5);"), "closed");
        assert_eq!(run_log("let [a, ...rest] = mk(3);"), "");
        assert_eq!(run_log("let [a, b, c, d] = mk(2);"), "");
        // Generators run their finally blocks when closed by a loop.
        assert_eq!(
            run("let log = []; function* g() { try { yield 1; yield 2; } finally { log.push('fin'); } } for (let x of g()) { break; } log.join()"),
            "fin"
        );
    }

    #[test]
    fn generator_return_and_delegation() {
        assert_eq!(
            run("let log = []; function* g() { try { yield 1; yield 2; } finally { log.push('f'); } } let i = g(); i.next(); let r = i.return(9); log.join() + JSON.stringify(r) + JSON.stringify(i.next())"),
            "f{\"value\":9,\"done\":true}{\"done\":true}"
        );
        // A finally block can override the return value.
        assert_eq!(
            run("function* g() { try { yield 1; } finally { return 7; } } let i = g(); i.next(); i.return(5).value"),
            "7"
        );
        // Returning from an outer generator closes the inner one first.
        assert_eq!(
            run("let log = []; function* a() { try { yield 1; } finally { log.push('a'); } } function* b() { try { yield* a(); } finally { log.push('b'); } } let i = b(); i.next(); i.return(0); log.join()"),
            "a,b"
        );
        // Sent values reach the inner generator and its return value is the result.
        assert_eq!(
            run("function* a() { let s = yield 1; return s + '!'; } function* b() { let r = yield* a(); yield r; } let i = b(); i.next(); i.next('x').value"),
            "x!"
        );
        assert_eq!(
            run("function* o2() { yield 9; return 'R'; } function* o() { yield* [1, 2]; yield* 'ab'; let r = yield* o2(); yield r; } [...o()].join()"),
            "1,2,a,b,9,R"
        );
    }

    #[test]
    fn catch_parameter_patterns() {
        assert_eq!(
            run("let r; try { throw { a: 1, b: [2, 3] }; } catch ({ a, b: [x, y] }) { r = a + x + y; } r"),
            "6"
        );
        assert_eq!(
            run("let r; try { throw [5, 6]; } catch ([p, q = 1]) { r = p + q; } r"),
            "11"
        );
    }

    #[test]
    fn async_generators_and_for_await() {
        assert_eq!(
            run_async("async function* g() { yield 1; let x = await Promise.resolve(2); yield x; return 3; } (async () => { for await (const v of g()) out.push(v); out.push('end'); })();"),
            "1,2,end"
        );
        // Manual driving: results are promises of iterator results.
        assert_eq!(
            run_async("async function* g() { let a = yield 1; out.push('got' + a); return 'r'; } let it = g(); it.next().then(r => out.push(r.value + ':' + r.done)); it.next('A').then(r => out.push(r.value + ':' + r.done)); it.next().then(r => out.push(String(r.value) + ':' + r.done));"),
            "gotA,1:false,r:true,undefined:true"
        );
        // for await over sync iterables awaits each value.
        assert_eq!(
            run_async("(async () => { for await (const v of [Promise.resolve('a'), 'b']) out.push(v); for await (const c of 'xy') out.push(c); })();"),
            "a,b,x,y"
        );
        // Errors, return and early exit.
        assert_eq!(
            run_async("async function* g() { try { yield 1; yield 2; } finally { out.push('fin'); } } (async () => { for await (const v of g()) { out.push(v); break; } })();"),
            "1,fin"
        );
        assert_eq!(
            run_async("async function* g() { yield 1; throw new Error('boom'); } (async () => { try { for await (const v of g()) out.push(v); } catch (e) { out.push(e.message); } })();"),
            "1,boom"
        );
        assert_eq!(
            run_async("let o = { async *items() { yield 'a'; yield 'b'; } }; class C { static async *s() { yield 'c'; } } (async () => { for await (const v of o.items()) out.push(v); for await (const v of C.s()) out.push(v); })();"),
            "a,b,c"
        );
        // A custom async iterator.
        assert_eq!(
            run_async("let it = { [Symbol.asyncIterator]() { let i = 0; return { next() { return Promise.resolve({ value: i, done: i++ >= 2 }); } }; } }; (async () => { for await (const v of it) out.push(v); })();"),
            "0,1"
        );
        // Requests are queued while the generator is busy.
        assert_eq!(
            run_async("async function* g() { out.push('s'); await null; yield 1; await null; yield 2; } let it = g(); Promise.all([it.next(), it.next(), it.next()]).then(rs => out.push(rs.map(r => r.done).join('')));"),
            "s,falsefalsetrue"
        );
    }

    #[test]
    fn unhandled_rejections_are_reported() {
        let mut vm = Vm::new();
        vm.eval("async function f() { throw 'lost'; } f(); Promise.reject('also'); let ok = Promise.reject('fine'); ok.catch(() => {}); (async () => { try { await Promise.reject('caught'); } catch (e) {} })();")
            .unwrap();
        vm.run_jobs().unwrap();
        assert_eq!(vm.take_unhandled_rejections(), ["lost", "also"]);
        // Reported once, and a handler attached later clears a rejection.
        assert!(vm.take_unhandled_rejections().is_empty());
        vm.eval("globalThis.p = Promise.reject('late');").unwrap();
        vm.run_jobs().unwrap();
        vm.eval("p.catch(() => {});").unwrap();
        vm.run_jobs().unwrap();
        assert!(vm.take_unhandled_rejections().is_empty());
    }

    #[test]
    fn async_generators_survive_collection() {
        assert_eq!(
            run_async("async function* g() { for (let i = 0; i < 300; i++) { let junk = []; for (let j = 0; j < 50; j++) junk.push({ a: 'x' + j }); await null; yield junk.length + i; } } (async () => { let sum = 0; for await (const v of g()) sum += v; out.push(sum); })(); let it = g(); let ps = []; for (let i = 0; i < 5; i++) ps.push(it.next()); Promise.all(ps).then(rs => out.push(rs.map(r => r.value).join('/')));"),
            "50/51/52/53/54,59850"
        );
    }

    #[test]
    fn tagged_templates() {
        assert_eq!(
            run("function tag(s, ...v) { return s.length + ':' + s.join('|') + ':' + s.raw.join('|') + ':' + v.join(','); } tag`a${1}b\\n${2}c`"),
            "3:a|b\n|c:a|b\\n|c:1,2"
        );
        assert_eq!(
            run("let o = { k: 'K', t(s, x) { return this.k + s[0] + x; } }; o.t`p${5}`"),
            "Kp5"
        );
        assert_eq!(run("String.raw`a\\nb${1}c`"), "a\\nb1c");
        assert_eq!(run("let f = x => x; f`z`.length + f`y`[0]"), "1y");
        assert_eq!(run("(s => s.raw[0])`\\u0041`"), "\\u0041");
        assert_eq!(run("`line1\nline2`.length"), "11");
    }

    #[test]
    fn well_known_symbols() {
        assert_eq!(
            run("let o = { [Symbol.toPrimitive](hint) { return hint === 'number' ? 42 : hint; } }; (+o) + ',' + `${o}` + ',' + (o + '')"),
            "42,string,default"
        );
        assert_eq!(
            run("class Even { static [Symbol.hasInstance](n) { return n % 2 === 0; } } (4 instanceof Even) + ',' + (3 instanceof Even)"),
            "true,false"
        );
        assert_eq!(
            run("class T { get [Symbol.toStringTag]() { return 'Tagged'; } } [String(new T()), Object.prototype.toString.call(new Map()), Object.prototype.toString.call([]), Object.prototype.toString.call(null), Object.prototype.toString.call(() => 1), Object.prototype.toString.call(new T())].join()"),
            "[object Tagged],[object Map],[object Array],[object Null],[object Function],[object Tagged]"
        );
        assert_eq!(
            run("typeof Symbol.toPrimitive + String(Symbol.hasInstance)"),
            "symbolSymbol(Symbol.hasInstance)"
        );
    }

    #[test]
    fn console_writes_to_the_host() {
        use std::sync::Mutex;
        static LINES: Mutex<String> = Mutex::new(String::new());
        fn sink(text: &str) {
            LINES.lock().unwrap().push_str(text);
        }
        let mut vm = Vm::new();
        vm.set_output(sink);
        vm.eval("console.log('a', 1, true, null, undefined); console.log([1, 'x', [2, [3, [4]]]], { a: 1, b: { c: 'd' }, f() {} }); console.log(new Map([[1, 'a']]), new Set([1, 2]), new Error('bad'), class K {}, () => 1); let o = { n: 1 }; o.self = o; console.error(o, Symbol('s'));").unwrap();
        let got = LINES.lock().unwrap().clone();
        assert_eq!(
            got,
            "a 1 true null undefined\n\
             [ 1, 'x', [ 2, [ 3, [Array] ] ] ] { a: 1, b: { c: 'd' }, f: [Function: f] }\n\
             Map(1) { 1 => 'a' } Set(2) { 1, 2 } Error: bad [class K] [Function (anonymous)]\n\
             { n: 1, self: [Circular] } Symbol(s)\n"
        );
    }

    #[test]
    fn timers_run_when_the_host_asks() {
        use core::sync::atomic::{AtomicU64, Ordering};
        static NOW: AtomicU64 = AtomicU64::new(0);
        fn now() -> f64 {
            NOW.load(Ordering::Relaxed) as f64
        }
        let mut vm = Vm::new();
        vm.set_monotonic(now);
        vm.eval("globalThis.out = []; setTimeout((a, b) => out.push('t' + a + b), 10, 1, 2); let n = 0; globalThis.iv = setInterval(() => { out.push('i'); if (++n == 3) clearInterval(iv); }, 5); let gone = setTimeout(() => out.push('never'), 7); clearTimeout(gone); setTimeout(() => Promise.resolve().then(() => out.push('micro')), 1);").unwrap();
        assert_eq!(vm.run_timers().unwrap(), Some(1.0));
        let mut steps = 0;
        while let Some(wait) = vm.run_timers().unwrap() {
            NOW.fetch_add(wait.max(1.0) as u64, Ordering::Relaxed);
            steps += 1;
            assert!(steps < 20);
        }
        let out = vm.eval("out.join()").unwrap();
        assert_eq!(vm.display(out), "micro,i,t12,i,i");
        assert!(!vm.has_timers());
        // A throwing callback is reported and the machine goes on.
        vm.eval("setTimeout(() => { throw new Error('late'); }, 1);")
            .unwrap();
        NOW.fetch_add(5, Ordering::Relaxed);
        assert_eq!(vm.run_timers().unwrap(), None);
    }

    #[test]
    fn constants_of_finished_scripts_are_collected() {
        let mut vm = Vm::new();
        vm.eval("1").unwrap();
        vm.collect_now();
        let before = vm.memory_stats().strings.count;
        for i in 0..300 {
            vm.eval(&alloc::format!(
                "'constant number {i} that is long enough'.length"
            ))
            .unwrap();
        }
        vm.collect_now();
        let after = vm.memory_stats().strings.count;
        assert!(after < before + 20, "{before} -> {after}");
        // Functions keep what they need.
        vm.eval("globalThis.keep = function () { return 'kept constant'; };")
            .unwrap();
        vm.collect_now();
        let kept = vm.eval("keep()").unwrap();
        assert_eq!(vm.describe(kept), "kept constant");
    }

    #[test]
    fn throw_is_forwarded_by_yield_star() {
        assert_eq!(
            run("function* inner() { try { yield 1; yield 2; } catch (e) { yield 'caught ' + e; } return 'end'; } function* outer() { const r = yield* inner(); yield 'r=' + r; } const g = outer(); const out = [g.next().value, g.throw('boom').value, g.next().value, g.next().done]; out + ''"),
            "1,caught boom,r=end,true"
        );
        assert_eq!(
            run("function* outer() { try { yield* [1, 2]; } catch (e) { yield 'outer ' + e.constructor.name; } } const g = outer(); g.next(); g.throw(new Error('x')).value"),
            "outer TypeError"
        );
        assert_eq!(
            run("let closed = false; const it = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, return() { closed = true; return {}; } }; function* g() { yield* it; } const x = g(); x.next(); let m; try { x.throw(new Error('z')); } catch (e) { m = e.constructor.name; } m + closed"),
            "TypeErrortrue"
        );
    }

    #[test]
    fn yield_star_in_async_generators() {
        assert_eq!(
            run_async("async function* inner() { yield 1; yield await Promise.resolve(2); return 'done'; } async function* outer() { const r = yield* inner(); yield r; yield* [7, Promise.resolve(8)]; } (async () => { for await (const v of outer()) out.push(v); })();"),
            "1,2,done,7,8"
        );
        assert_eq!(
            run_async("async function* inner() { const a = yield 'q1'; out.push('got ' + a); const b = yield 'q2'; out.push('got ' + b); } async function* outer() { yield* inner(); } (async () => { const g = outer(); await g.next(); await g.next('A'); await g.next('B'); })();"),
            "got A,got B"
        );
    }

    #[test]
    fn bigint_values_and_operators() {
        assert_eq!(run("typeof 10n + ',' + (2n ** 100n) + ',' + (7n / 2n) + ',' + (-7n % 3n) + ',' + (5n - 8n) + ',' + 0x1fn + ',' + 0b11n + ',' + 1_000n"), "bigint,1267650600228229401496703205376,3,-1,-3,31,3,1000");
        assert_eq!(run("[1n < 2, 2n > 1.5, 1n == 1, 1n === 1, 1n == '1', 10n > '9', 3n === 3n, 2n <= 2n, 1n < 0.5, 1n == true].join()"), "true,true,true,false,true,true,true,true,false,true");
        assert_eq!(
            run("[6n & 3n, 6n | 3n, 6n ^ 3n, ~6n, 1n << 70n, -9n >> 1n, -(-5n)].join()"),
            "2,7,5,-7,1180591620717411303424,-5,5"
        );
        assert_eq!(run("let e = []; for (const f of [() => 1n + 1, () => 1n * 2.5, () => +1n, () => 1n >>> 1n, () => 1n / 0n, () => 2n ** -1n, () => BigInt(1.5), () => BigInt('x'), () => JSON.stringify({ a: 1n })]) { try { f(); } catch (x) { e.push(x.constructor.name); } } e.join()"), "TypeError,TypeError,TypeError,TypeError,RangeError,RangeError,RangeError,TypeError,TypeError");
        assert_eq!(run("[BigInt(42), BigInt('0x10'), BigInt(true), BigInt('  12  '), BigInt(2 ** 60), Number(2n ** 53n + 1n), String(5n), `${6n}`, 5n + 'x', (255n).toString(16), BigInt.asUintN(8, -1n), BigInt.asIntN(8, 255n)].join()"), "42,16,1,12,1152921504606846976,9007199254740992,5,6,5x,ff,255,-1");
        assert_eq!(run("let i = 0n; i++; i++; --i; const m = new Map([[1n, 'a']]); [i, m.get(1n), m.has(1), new Set([1n, 1n, 2n]).size, [3n, 1n, 2n].includes(2n), [10n, 9n, 100n].sort() + ''].join()"), "1,a,false,2,true,10,100,9");
        assert_eq!(run("let f = 1n; for (let n = 2n; n <= 25n; n++) f *= n; f + ',' + (f > 2n ** 80n) + ',' + (!0n) + ',' + (!!1n) + ',' + Object.prototype.toString.call(1n) + ',' + (1n ? 'y' : 'n')"), "15511210043330985984000000,true,true,true,[object BigInt],y");
    }

    #[test]
    fn proxies_intercept_operations() {
        assert_eq!(
            run("const log = []; const p = new Proxy({ a: 1 }, { get(t, k, r) { log.push('get ' + String(k)); return k in t ? t[k] : 'none'; }, set(t, k, v) { log.push('set ' + k); t[k] = v * 2; return true; }, has(t, k) { return k === 'magic' || k in t; }, deleteProperty(t, k) { log.push('del ' + k); return delete t[k]; } }); p.b = 5; [p.a, p.b, p.zzz, 'magic' in p, 'a' in p, 'q' in p, delete p.a, p.a, log.length] + ''"),
            "1,10,none,true,true,false,true,none,6"
        );
        assert_eq!(run("const p = new Proxy({ x: 1, y: 2 }, {}); p.z = 3; Object.keys(p) + '|' + JSON.stringify(p) + '|' + p.x"), "x,y,z|{\"x\":1,\"y\":2,\"z\":3}|1");
        assert_eq!(run("const p = new Proxy({}, { ownKeys() { return ['a', 'b']; }, get(t, k) { return k.toUpperCase(); } }); Object.keys(p) + ',' + Reflect.ownKeys(p) + ',' + p.a"), "a,b,a,b,A");
        assert_eq!(run("const f = new Proxy(function (a, b) { return a + b; }, { apply(t, th, args) { return t(...args) * 10; } }); f(1, 2) + ',' + typeof f"), "30,function");
        assert_eq!(run("class A { constructor(x) { this.x = x; } } const P = new Proxy(A, { construct(t, args) { return new t(args[0] + 1); } }); new P(1).x"), "2");
        assert_eq!(run("const { proxy, revoke } = Proxy.revocable({ a: 1 }, {}); const before = proxy.a; revoke(); let e; try { proxy.a; } catch (x) { e = x instanceof TypeError; } before + ',' + e"), "1,true");
        assert_eq!(run("const t = []; const p = new Proxy(t, {}); p.push(1); p.push(2); p.length + ',' + t.length + ',' + p[1]"), "2,2,2");
    }

    #[test]
    fn weak_refs_and_structured_clone() {
        assert_eq!(run("const o = {a: 1}; const w = new WeakRef(o); (w.deref() === o) + ',' + typeof new FinalizationRegistry(() => {}).register"), "true,function");
        assert_eq!(
            run("const src = { n: 1, d: new Date(5), list: [1, { x: 2 }], m: new Map([[1, { y: 3 }]]), s: new Set([4]), t: new Uint8Array([1, 2]) }; src.self = src; const c = structuredClone(src); [c !== src, c.self === c, c.list[1] !== src.list[1], c.list[1].x, c.d.getTime(), c.m.get(1).y, c.s.has(4), c.t + '', c.t.buffer !== src.t.buffer] + ''"),
            "true,true,true,2,5,3,true,1,2,true"
        );
        assert_eq!(run("let e = []; for (const bad of [() => 1, Symbol('s')]) { try { structuredClone(bad); } catch (x) { e.push(x.constructor.name); } } e + ''"), "TypeError,TypeError");
        assert_eq!(
            run("const c = structuredClone(new Error('m')); (c instanceof Error) + c.message"),
            "truem"
        );
    }

    #[test]
    fn top_level_await() {
        assert_eq!(
            run_async("const v = await Promise.resolve(4); out.push(v); const w = await new Promise(r => queueMicrotask(() => r(6))); out.push(w); for await (const x of [1, 2]) out.push(x);"),
            "4,6,1,2"
        );
        assert_eq!(run("let await = 3; await + 1"), "4");
        assert_eq!(
            run_async(
                "try { await Promise.reject(new Error('no')); } catch (e) { out.push(e.message); }"
            ),
            "no"
        );
    }

    #[test]
    fn string_protocol_symbols() {
        assert_eq!(
            run("'a-b'.split({ [Symbol.split](s, n) { return ['z', s, n]; } }, 3) + ''"),
            "z,a-b,3"
        );
        assert_eq!(
            run("'abc'.replace({ [Symbol.replace](s, r) { return s + '|' + r; } }, 'X')"),
            "abc|X"
        );
        assert_eq!(run("'abc'.search({ [Symbol.search](s) { return 42; } }) + ',' + 'abc'.match({ [Symbol.match](s) { return 'm' + s; } })"), "42,mabc");
        assert_eq!(
            run("'a1b'.replace(/\\d/, '-') + ',' + 'a,b'.split(',')"),
            "a-b,a,b"
        );
        assert_eq!(run("typeof Symbol.species + typeof Symbol.unscopables + (Array[Symbol.species] === Array) + (Map[Symbol.species] === Map)"), "symbolsymboltruetrue");
        assert_eq!(run("const o = { length: 2, 0: 'a', 1: 'b', [Symbol.isConcatSpreadable]: true }; const q = [3]; q[Symbol.isConcatSpreadable] = false; [1].concat(o, q).length"), "4");
    }

    #[test]
    fn promise_subclasses() {
        assert_eq!(
            run_async("class P extends Promise { tag() { return 'p'; } } const a = P.resolve(1); out.push(a instanceof P); out.push(a.then(x => x).tag()); out.push(P.all([1]) instanceof P); out.push(P.reject(1).catch(() => 0) instanceof P); out.push(new P(r => r(5)).tag()); out.push(Promise.resolve(1) instanceof P); P.resolve(7).then(v => out.push(v));"),
            "true,p,true,true,p,false,7"
        );
    }

    #[test]
    fn reflect_operations() {
        assert_eq!(run("Reflect.apply(Math.max, null, [1, 5, 2])"), "5");
        assert_eq!(run("class A { constructor(x) { this.x = x; } } Reflect.construct(A, [7]).x + ',' + (Reflect.construct(Map, []) instanceof Map)"), "7,true");
        assert_eq!(run("const o = {a: 1}; [Reflect.get(o, 'a'), Reflect.set(o, 'b', 2), o.b, Reflect.has(o, 'b'), Reflect.deleteProperty(o, 'a'), 'a' in o] + ''"), "1,true,2,true,true,false");
        assert_eq!(run("const o = {}; [Reflect.defineProperty(o, 'x', {value: 1}), Reflect.defineProperty(Object.freeze({}), 'y', {value: 1})] + ''"), "true,false");
        assert_eq!(run("const s = Symbol('k'); const o = {a: 1, [s]: 2}; Reflect.ownKeys(o).length + ',' + Object.getOwnPropertySymbols(o).length + ',' + (Object.getOwnPropertySymbols(o)[0] === s)"), "2,1,true");
        assert_eq!(run("const o = Object.freeze({a: 1}); [Reflect.set(o, 'a', 2), Reflect.isExtensible(o), Reflect.getPrototypeOf([]) === Array.prototype] + ''"), "false,false,true");
    }

    #[test]
    fn typed_arrays_store_numbers_in_a_buffer() {
        assert_eq!(run("const a = new Uint8Array(3); a[0] = 257; a[1] = -1; a[5] = 9; [a[0], a[1], a[5], a.length] + ''"), "1,255,,3");
        assert_eq!(
            run("const a = new Int8Array([127, 128, -129]); a + ''"),
            "127,-128,127"
        );
        assert_eq!(
            run("const a = new Uint8ClampedArray([300, -5, 1.5, 2.5, 0.4]); a + ''"),
            "255,0,2,2,0"
        );
        assert_eq!(
            run("const a = new Float32Array([0.5, 1.1]); (a[0] + ',' + (a[1] === 1.1))"),
            "0.5,false"
        );
        assert_eq!(run("const a = new Int16Array([40000]); a[0]"), "-25536");
        assert_eq!(run("const a = new Uint32Array([-1]); a[0]"), "4294967295");
        assert_eq!(
            run("new Float64Array(2).byteLength + ',' + Float64Array.BYTES_PER_ELEMENT"),
            "16,8"
        );
    }

    #[test]
    fn bigint_typed_arrays_wrap_to_64_bits() {
        assert_eq!(
            run("const a = new BigInt64Array(3); a[0] = -5n; a[1] = 2n ** 63n; a[2] = 2n ** 64n - 1n;
                 String(a) + '|' + String(new BigUint64Array(a.buffer))"),
            "-5,-9223372036854775808,-1|18446744073709551611,9223372036854775808,18446744073709551615"
        );
        assert_eq!(
            run("try { new BigInt64Array(1)[0] = 1; 'no' } catch (e) { e.constructor.name }"),
            "TypeError"
        );
        assert_eq!(
            run("String(BigInt64Array.from([5n, -1n, 3n]).sort()) + new BigUint64Array(2).fill(7n).join('-')"),
            "-1,3,57-7"
        );
        assert_eq!(
            run(
                "const d = new DataView(new ArrayBuffer(16)); d.setBigInt64(0, -2n);
                 d.setBigUint64(8, 2n ** 64n - 1n, true);
                 [d.getBigInt64(0), d.getBigUint64(0), d.getBigUint64(8, true)].join()"
            ),
            "-2,18446744073709551614,18446744073709551615"
        );
    }

    #[test]
    fn proxy_traps_for_prototype_and_descriptors() {
        assert_eq!(
            run("const log = []; const P = {};
                 const p = new Proxy({ x: 1 }, {
                   getPrototypeOf() { log.push('gp'); return P; },
                   defineProperty(t, k, d) { log.push('dp:' + k + ':' + d.value); return true; },
                   getOwnPropertyDescriptor(t, k) { log.push('gd:' + k); return { value: 42, configurable: true }; },
                   has(t, k) { throw new Error('boom ' + String(k)); },
                 });
                 Object.defineProperty(p, 'y', { value: 7 });
                 const d = Object.getOwnPropertyDescriptor(p, 'q');
                 let e; try { 'z' in p; } catch (x) { e = x.message; }
                 [Object.getPrototypeOf(p) === P, Reflect.getPrototypeOf(p) === P, d.value, e, log.join()].join('|')"),
            "true|true|42|boom z|dp:y:7,gd:q,gp,gp"
        );
        assert_eq!(
            run("const t = { k: 1 }; const p = new Proxy(t, {});
                 Object.defineProperty(p, 'w', { value: 3 });
                 [t.w, Object.getOwnPropertyDescriptor(p, 'k').value].join()"),
            "3,1"
        );
    }

    #[test]
    fn destructuring_closes_the_iterator_when_a_default_throws() {
        assert_eq!(
            run("const log = [];
                 const source = { [Symbol.iterator]() { return {
                   next() { return { value: undefined, done: false }; },
                   return() { log.push('closed'); return {}; },
                 }; } };
                 try { const [a = (() => { throw new Error('x'); })()] = source; } catch (e) { log.push(e.message); }
                 log.join()"),
            "closed,x"
        );
    }

    #[test]
    fn async_generators_forward_throw_and_await_returned_values() {
        assert_eq!(
            run_async(
                "async function* inner() { try { yield 1; yield 2; } catch (e) { out.push('caught ' + e); yield 99; } }
                 async function* outer() { yield* inner(); }
                 (async () => { const g = outer(); await g.next(); out.push((await g.throw('E')).value); })();"
            ),
            "caught E,99"
        );
        assert_eq!(
            run_async(
                "async function* g() { yield 1; return Promise.resolve(5); }
                 (async () => { const it = g(); await it.next(); const r = await it.next(); out.push(r.value, r.done); })();
                 async function* h() { try { yield 1; } finally { out.push('fin'); } }
                 (async () => { const it = h(); await it.next(); const r = await it.return(Promise.resolve(8)); out.push(r.value); })();"
            ),
            "fin,5,true,8"
        );
    }

    #[test]
    fn typed_arrays_share_buffers() {
        assert_eq!(
            run("const b = new ArrayBuffer(8); const w = new Uint32Array(b); const v = new Uint8Array(b, 4, 2); w[1] = 0x0102; [v[0], v[1], v.length, v.byteOffset, b.byteLength] + ''"),
            "2,1,2,4,8"
        );
        assert_eq!(
            run("const a = new Uint8Array([1,2,3,4,5]); const s = a.subarray(1, 4); s[0] = 9; const c = a.slice(1, 3); c[0] = 7; [a + '', s + '', c + ''].join('|')"),
            "1,9,3,4,5|9,3,4|7,3"
        );
        assert_eq!(run("new ArrayBuffer(10).slice(2, 6).byteLength"), "4");
        assert_eq!(
            run("ArrayBuffer.isView(new Uint8Array(1)) + ',' + ArrayBuffer.isView({})"),
            "true,false"
        );
        assert_eq!(run("let e; try { new Uint32Array(new ArrayBuffer(6)); } catch (x) { e = x instanceof RangeError; } e"), "true");
    }

    #[test]
    fn typed_array_methods() {
        assert_eq!(
            run("const a = new Uint8Array(5); a.fill(7, 1, 4); a + ''"),
            "0,7,7,7,0"
        );
        assert_eq!(
            run("const a = new Int32Array(4); a.set([1, 2], 1); a + ''"),
            "0,1,2,0"
        );
        assert_eq!(
            run("new Float32Array([3, 1, 2, -1, 10]).sort() + ''"),
            "-1,1,2,3,10"
        );
        assert_eq!(
            run("new Uint8Array([3, 1, 2]).sort((a, b) => b - a) + ''"),
            "3,2,1"
        );
        assert_eq!(
            run("new Uint8Array([1, 2, 3]).map(x => x * 100) + ''"),
            "100,200,44"
        );
        assert_eq!(
            run("new Uint8Array([1, 2, 3, 4]).filter(x => x % 2 === 0) + ''"),
            "2,4"
        );
        assert_eq!(run("new Uint8Array([1, 2, 3]).reverse() + ''"), "3,2,1");
        assert_eq!(run("const a = new Uint16Array([5, 6, 7]); [a.indexOf(6), a.includes(9), a.join('-'), a.reduce((s, x) => s + x, 0), a.at(-1)] + ''"), "1,false,5-6-7,18,7");
        assert_eq!(run("[...new Uint8Array([1, 2])].length + ',' + Array.from(new Uint8Array([4, 5])) + ',' + Object.keys(new Uint8Array(2))"), "2,4,5,0,1");
        assert_eq!(run("let s = 0; for (const x of new Uint8Array([1, 2, 3])) s += x; for (const i in new Uint8Array(2)) s += 10; s"), "26");
        assert_eq!(
            run("Uint8Array.from([1, 2], x => x * 2) + ',' + Uint16Array.of(1, 2, 3).length"),
            "2,4,3"
        );
        assert_eq!(
            run("Object.prototype.toString.call(new Float64Array(1)) + new Uint8Array([1, 2])"),
            "[object Float64Array]1,2"
        );
        assert_eq!(run("class P extends Uint8Array { sum() { return this.reduce((a, b) => a + b, 0); } } new P([1, 2, 3]).sum()"), "6");
    }

    #[test]
    fn data_views_read_and_write_with_byte_order() {
        assert_eq!(
            run("const v = new DataView(new ArrayBuffer(8)); v.setUint16(0, 0x1234); v.setUint16(2, 0x1234, true); v.setFloat32(4, 1.5, true); [v.getUint8(0), v.getUint8(1), v.getUint8(2), v.getUint16(0), v.getUint16(2, true), v.getFloat32(4, true), v.getInt8(2)] + ''"),
            "18,52,52,4660,4660,1.5,52"
        );
        assert_eq!(run("let e; try { new DataView(new ArrayBuffer(2)).getUint32(0); } catch (x) { e = x instanceof RangeError; } e"), "true");
        assert_eq!(run("const v = new DataView(new ArrayBuffer(8), 2, 4); v.byteOffset + ',' + v.byteLength"), "2,4");
    }

    #[test]
    fn errors_have_no_trace_until_the_debug_module_is_loaded() {
        assert_eq!(run("typeof new Error('x').stack"), "undefined");
        assert_eq!(
            run("Mantis.require('debug'); typeof new Error('x').stack"),
            "string"
        );
    }

    #[test]
    fn stack_traces_name_functions_and_positions() {
        let text = run(
            "Mantis.require('debug');\nfunction inner() {\n  return new Error('boom');\n}\nfunction outer() {\n  return inner();\n}\nouter().stack",
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "Error: boom");
        assert_eq!(lines[1], "    at inner (script:3:10)");
        assert_eq!(lines[2], "    at outer (script:6:10)");
        assert_eq!(lines[3], "    at script:8:1");
    }

    #[test]
    fn runtime_errors_and_thrown_errors_carry_traces() {
        let text = run(
            "Mantis.require('debug');\nfunction f() { null.x; }\nlet s; try { f(); } catch (e) { s = e.stack; } s",
        );
        assert!(text.starts_with("TypeError"), "{text}");
        assert!(text.contains("at f (script:"), "{text}");
        let text = run(
            "Mantis.require('debug');\nclass E extends Error {}\nfunction g() { throw new E('bad'); }\nlet s; try { g(); } catch (e) { s = e.stack; } s",
        );
        assert!(text.contains("at g (script:3:"), "{text}");
    }

    #[test]
    fn traces_cross_native_callbacks_and_respect_the_limit() {
        let text = run(
            "Mantis.require('debug');\nfunction cb() { return new Error('x').stack; }\n[1].map(cb)[0]",
        );
        assert!(text.contains("at cb (script:2:"), "{text}");
        assert!(text.contains("at script:3:"), "{text}");
        let text = run(
            "const d = Mantis.require('debug'); d.setStackLimit(2);\nfunction a(n) { return n ? a(n - 1) : new Error('x').stack; }\na(10)",
        );
        assert_eq!(text.lines().count(), 3, "{text}");
        let text = run("const d = Mantis.require('debug'); function f() { return d.stack(); } JSON.stringify(f().map(x => x.function))");
        assert_eq!(text, "[\"f\",\"\"]");
    }

    #[test]
    fn memory_module() {
        // Nothing exists until a script asks for it.
        assert_eq!(
            run("typeof Mantis + typeof Mantis.require + Mantis.modules().join()"),
            "objectfunctionmemory,debug"
        );
        assert_eq!(
            run("let m = Mantis.require('memory'); let a = []; for (let i = 0; i < 100; i++) a.push('s' + i); let s = m.stats(); (s.cells > 100) + ',' + (s.byKind.strings.count >= 100) + ',' + (s.bytes > 1000) + ',' + (m.stats === Mantis.require('memory').stats) + ',' + typeof m.gc().freedCells"),
            "true,true,true,true,number"
        );
        assert_eq!(
            run("try { Mantis.require('nope'); } catch (e) { e instanceof RangeError }"),
            "true"
        );
        // A host can hide modules.
        let mut vm = Vm::new();
        vm.allow_modules(&[]);
        assert!(
            vm.eval("try { Mantis.require('memory'); 'open' } catch (e) { 'closed' }")
                .map(|v| vm.display(v))
                .unwrap()
                == "closed"
        );
    }

    #[test]
    fn memory_limit_raises_a_catchable_error() {
        let mut vm = Vm::new();
        vm.set_memory_limit(Some(2_000_000));
        let v = vm
            .eval("let kept = []; let r = 'none'; try { for (let i = 0; i < 100000; i++) kept.push({ a: i, b: 'x' + i }); } catch (e) { r = e instanceof RangeError ? e.message : 'other'; } kept = null; r")
            .unwrap();
        assert_eq!(vm.display(v), "out of memory");
        // After the data is gone the machine works again.
        vm.collect_now();
        let v = vm
            .eval("let t = 0; for (let i = 0; i < 1000; i++) t += i; t")
            .unwrap();
        assert_eq!(vm.display(v), "499500");
    }

    #[test]
    fn memory_limit_far_exceeded_ends_the_script() {
        let mut vm = Vm::new();
        vm.set_memory_limit(Some(500_000));
        let e = vm
            .eval("let big = []; while (true) { try { big.push(new Array(1000).fill('x'.repeat(100))); } catch (e) {} }")
            .unwrap_err();
        assert!(matches!(e, Error::Terminated), "{e:?}");
    }

    #[test]
    fn class_constructor_needs_new() {
        assert_eq!(
            run("class A {} let r; try { A(); } catch (e) { r = e instanceof TypeError; } r"),
            "true"
        );
    }

    #[test]
    fn object_literals_and_members() {
        assert_eq!(run("let o = {a: 1, b: 2}; o.a + o.b"), "3");
        assert_eq!(
            run("let a = 5; let o = {a, ['k' + 1]: 7}; o.a + o.k1"),
            "12"
        );
        assert_eq!(run("let o = {x: 1}; o.x = 9; o.y = 2; o.x + o.y"), "11");
        assert_eq!(run("let o = {n: 1}; o.n += 4; o.n++; ++o.n; o.n"), "7");
        assert_eq!(
            run("let o = {'a b': 3, 5: 'five'}; o['a b'] + o[5]"),
            "3five"
        );
        assert_eq!(run("let o = {}; o.missing"), "undefined");
        assert_eq!(run("let o = {a: {b: {c: 42}}}; o.a.b.c"), "42");
        assert_eq!(run("let o = {a: 1}; delete o.a; o.a"), "undefined");
        assert_eq!(run("let o = {a: 1}; 'a' in o"), "true");
        assert_eq!(run("let o = {a: 1}; 'b' in o"), "false");
        assert_eq!(
            run("let o = {a: 1}; o.hasOwnProperty('a') && !o.hasOwnProperty('zz')"),
            "true"
        );
        assert_eq!(
            run("let a = {x: 1, y: 2}; let b = {...a, y: 3, z: 4}; b.x + b.y + b.z"),
            "8"
        );
        assert_eq!(run("typeof {}"), "object");
        assert_eq!(run("String({})"), "[object Object]");
        assert_eq!(run("({}) + ''"), "[object Object]");
        assert_eq!(run("let o = {a: 1}; o.a ??= 5; o.b ??= 6; o.a + o.b"), "7");
        assert_eq!(
            run("let n = null; n.x"),
            "error: Uncaught TypeError: cannot read properties of null or undefined"
        );
        assert_eq!(
            run("let u; u.x = 1"),
            "error: Uncaught TypeError: cannot set properties of null or undefined"
        );
    }

    #[test]
    fn accessors() {
        assert_eq!(
            run("let o = {_v: 1, get v() { return this._v * 10; }, set v(x) { this._v = x; }}; o.v = 4; o.v"),
            "40"
        );
        assert_eq!(run("let o = {get a() { return 5; }}; o.a = 9; o.a"), "5");
    }

    #[test]
    fn arrays() {
        assert_eq!(run("[1, 2, 3].length"), "3");
        assert_eq!(run("let a = [10, 20, 30]; a[1]"), "20");
        assert_eq!(run("let a = [1]; a[3] = 4; a.length + ':' + a"), "4:1,,,4");
        assert_eq!(run("let a = []; a.push(1, 2); a.push(3); a.length"), "3");
        assert_eq!(run("let a = [1, 2, 3]; a.pop() + a.length"), "5");
        assert_eq!(run("[1, 2, 3].join('-')"), "1-2-3");
        assert_eq!(run("let a = [1, 2, 3]; a.length = 1; a.join()"), "1");
        assert_eq!(run("let a = [1, [2, [3]]]; a[1][1][0]"), "3");
        assert_eq!(
            run("let x = [1, 2]; let y = [0, ...x, 3]; y.join()"),
            "0,1,2,3"
        );
        assert_eq!(run("[...'abc'].join('|')"), "a|b|c");
        assert_eq!(run("Array.isArray([]) && !Array.isArray({})"), "true");
        assert_eq!(run("let a = [5, 6]; a[0] += 10; a[1]++; a.join()"), "15,7");
        assert_eq!(
            run("let i = 0; let a = [1, 2, 3]; let s = 0; while (i < a.length) s += a[i++]; s"),
            "6"
        );
        assert_eq!(run("typeof []"), "object");
        assert_eq!(run("let a = [1, 2]; 1 in a"), "true");
        assert_eq!(run("let a = [1, 2]; 5 in a"), "false");
        assert_eq!(run("Object.keys([7, 8]).join()"), "0,1");
        assert_eq!(run("Object.keys({a: 1, b: 2}).join()"), "a,b");
        assert_eq!(run("'abc'.length + 'abc'[1]"), "3b");
        assert_eq!(
            run("let a = [3]; a.nope()"),
            "error: Uncaught TypeError: value is not a function"
        );
    }

    #[test]
    fn methods_and_this() {
        assert_eq!(
            run("let o = {n: 3, get() { return this.n; }}; o.get()"),
            "3"
        );
        assert_eq!(
            run("let o = {n: 0, inc() { this.n++; return this; }}; o.inc().inc().inc().n"),
            "3"
        );
        assert_eq!(
            run("let o = {f() { return () => this.v; }, v: 8}; o.f()()"),
            "8"
        );
        assert_eq!(
            run("let o = {f() { return this; }}; let g = o.f; g()"),
            "undefined"
        );
        assert_eq!(
            run("function f(a, b) { return this.x + a + b; } f.call({x: 1}, 2, 3)"),
            "6"
        );
        assert_eq!(
            run("function f(a, b) { return this.x + a + b; } f.apply({x: 1}, [2, 3])"),
            "6"
        );
        assert_eq!(run("let o = {a: {b() { return 7; }}}; o.a.b()"), "7");
        assert_eq!(run("let o = {k: 'm', m() { return 1; }}; o[o.k]()"), "1");
        assert_eq!(run("typeof Object.keys"), "function");
        assert_eq!(run("function f() { return 1; } typeof f.call"), "function");
    }

    #[test]
    fn optional_chaining() {
        assert_eq!(run("let o = null; o?.a"), "undefined");
        assert_eq!(run("let o = null; o?.a.b.c"), "undefined");
        assert_eq!(run("let o = {a: {b: 2}}; o?.a?.b"), "2");
        assert_eq!(run("let o = {}; o.a?.b"), "undefined");
        assert_eq!(run("let o = {}; o.f?.()"), "undefined");
        assert_eq!(run("let o = {f() { return 4; }}; o.f?.()"), "4");
        assert_eq!(run("let o = null; o?.[0]"), "undefined");
        assert_eq!(run("let o = null; o?.a.b()"), "undefined");
        assert_eq!(run("let n = 0; let o = null; o?.a(n++); n"), "0");
    }

    #[test]
    fn constructors_and_prototypes() {
        assert_eq!(
            run("function P(x) { this.x = x; } let p = new P(5); p.x"),
            "5"
        );
        assert_eq!(
            run("function P(x) { this.x = x; } P.prototype.double = function () { return this.x * 2; }; new P(4).double()"),
            "8"
        );
        assert_eq!(
            run("function P() {} let p = new P(); p instanceof P"),
            "true"
        );
        assert_eq!(
            run("function P() {} function Q() {} new P() instanceof Q"),
            "false"
        );
        assert_eq!(run("function P() {} [] instanceof P"), "false");
        assert_eq!(run("[] instanceof Array"), "true");
        assert_eq!(run("({}) instanceof Object"), "true");
        assert_eq!(run("function P() { return {z: 1}; } new P().z"), "1");
        assert_eq!(run("function P() { return 5; } typeof new P()"), "object");
        assert_eq!(
            run("let f = () => 1; new f()"),
            "error: Uncaught TypeError: value is not a constructor"
        );
        assert_eq!(
            run("new 5"),
            "error: Uncaught TypeError: value is not a constructor"
        );
        assert_eq!(
            run("function A() {} A.prototype.k = 1; function B() {} B.prototype = new A(); new B().k"),
            "1"
        );
        assert_eq!(run("function P() {} P.prototype.constructor === P"), "true");
    }

    #[test]
    fn globals() {
        assert_eq!(run("typeof undefinedThing"), "undefined");
        assert_eq!(run("typeof Object"), "function");
        assert_eq!(run("g = 5; g + 1"), "6");
        assert_eq!(run("g = 5; function f() { return g; } f()"), "5");
        assert_eq!(run("g = 1; g += 2; g++; g"), "4");
        assert_eq!(run("globalThis.q = 3; q"), "3");
        assert_eq!(
            run("nope"),
            "error: Uncaught ReferenceError: nope is not defined"
        );
    }

    #[test]
    fn objects_survive_collection() {
        let mut vm = Vm::new();
        let v = vm
            .eval(
                "let keep = {list: [1, 2, 3], name: 'kept'};
                 let sum = 0;
                 for (let i = 0; i < 30000; i++) { let t = {a: [i], b: {c: 'x' + i}}; sum += t.a[0] - i; }
                 keep.list.join() + keep.name + sum",
            )
            .unwrap();
        assert_eq!(vm.display(v), "1,2,3kept0");
        assert!(
            vm.heap.live_cells() < 20_000,
            "live cells: {}",
            vm.heap.live_cells()
        );
    }

    #[test]
    fn script_getters_can_be_called_while_collecting() {
        let mut vm = Vm::new();
        let v = vm
            .eval(
                "let o = {n: 0, get v() { let t = []; for (let i = 0; i < 2000; i++) t.push({i}); return ++this.n; }};
                 let s = 0;
                 for (let k = 0; k < 20; k++) s += o.v;
                 s",
            )
            .unwrap();
        assert_eq!(vm.display(v), "210");
    }

    #[test]
    fn throw_and_catch() {
        assert_eq!(run("try { throw 5; } catch (e) { e + 1 }"), "6");
        assert_eq!(run("let r = 0; try { r = 1; } catch (e) { r = 2; } r"), "1");
        assert_eq!(
            run("let r = ''; try { r += 'a'; throw 1; r += 'b'; } catch { r += 'c'; } r"),
            "ac"
        );
        assert_eq!(
            run("function f() { throw 'boom'; } try { f(); } catch (e) { e }"),
            "boom"
        );
        assert_eq!(
            run("function a() { b(); } function b() { c(); } function c() { throw 7; } try { a(); } catch (e) { e }"),
            "7"
        );
        assert_eq!(
            run("try { try { throw 1; } catch (e) { throw e + 1; } } catch (e) { e }"),
            "2"
        );
        assert_eq!(
            run("let x = 0; try { x = 1; throw 0; } catch (e) {} x"),
            "1"
        );
        assert_eq!(
            run("throw 'nobody catches this'"),
            "error: Uncaught nobody catches this"
        );
        assert_eq!(run("throw 42"), "error: Uncaught 42");
    }

    #[test]
    fn error_objects() {
        assert_eq!(
            run("try { null.x } catch (e) { e.name + '|' + e.message }"),
            "TypeError|cannot read properties of null or undefined"
        );
        assert_eq!(
            run("try { nope } catch (e) { e.name + '|' + e.message }"),
            "ReferenceError|nope is not defined"
        );
        assert_eq!(
            run("try { (1)() } catch (e) { e instanceof TypeError }"),
            "true"
        );
        assert_eq!(
            run("try { nope } catch (e) { e instanceof ReferenceError && e instanceof Error }"),
            "true"
        );
        assert_eq!(run("let e = new Error('x'); e.message + e.name"), "xError");
        assert_eq!(run("String(new RangeError('r'))"), "RangeError: r");
        assert_eq!(run("'' + new TypeError('bad')"), "TypeError: bad");
        assert_eq!(run("new Error('plain') + ''"), "Error: plain");
        assert_eq!(run("Error('no new').message"), "no new");
        assert_eq!(
            run("throw new Error('oops')"),
            "error: Uncaught Error: oops"
        );
        assert_eq!(
            run("throw new TypeError('t')"),
            "error: Uncaught TypeError: t"
        );
        assert_eq!(
            run("function f() { return f(); } try { f(); } catch (e) { e instanceof RangeError }"),
            "true"
        );
        assert_eq!(
            run("class_ = 1; try { new Array(-1) } catch (e) { e.name }"),
            "RangeError"
        );
        assert_eq!(
            run("let e = new Error('m'); e.name = 'Custom'; e + ''"),
            "Custom: m"
        );
        assert_eq!(
            run("let o = {toString() { return 'custom'; }}; o + '!'"),
            "custom!"
        );
        assert_eq!(run("[1, [2, 3]] + ''"), "1,2,3");
    }

    #[test]
    fn finally_blocks() {
        assert_eq!(
            run("let r = ''; try { r += 'a'; } finally { r += 'f'; } r"),
            "af"
        );
        assert_eq!(
            run("let r = ''; try { try { throw 1; } finally { r += 'f'; } } catch (e) { r += 'c'; } r"),
            "fc"
        );
        assert_eq!(
            run("let r = ''; try { throw 1; } catch (e) { r += 'c'; } finally { r += 'f'; } r"),
            "cf"
        );
        assert_eq!(
            run("function f() { try { return 'try'; } finally { sink = 'ran'; } } f() + sink"),
            "tryran"
        );
        assert_eq!(
            run("function f() { try { return 'try'; } finally { return 'finally'; } } f()"),
            "finally"
        );
        assert_eq!(
            run("function f() { try { throw 1; } finally { return 'swallowed'; } } f()"),
            "swallowed"
        );
        assert_eq!(
            run("let r = ''; for (let i = 0; i < 4; i++) { try { if (i == 1) continue; if (i == 3) break; r += i; } finally { r += 'f'; } } r"),
            "0ff2ff"
        );
        assert_eq!(
            run("function f() { try { try { return 1; } finally { n = 'inner'; } } finally { n += 'outer'; } } f() + n"),
            "1innerouter"
        );
        assert_eq!(
            run("let r = ''; try { try { throw 'a'; } finally { r += '1'; } } catch (e) { r += e; } finally { r += '2'; } r"),
            "1a2"
        );
        assert_eq!(
            run("try { try { throw 1; } finally { } } catch (e) { 'outer ' + e }"),
            "outer 1"
        );
        assert_eq!(run("try { throw 1; } finally { }"), "error: Uncaught 1");
    }

    #[test]
    fn exceptions_cross_native_calls() {
        assert_eq!(
            run("function f() { throw 'inner'; } try { f.call(null); } catch (e) { e }"),
            "inner"
        );
        assert_eq!(
            run("let o = {get v() { throw 'from getter'; }}; try { o.v; } catch (e) { e }"),
            "from getter"
        );
        assert_eq!(
            run("let o = {set v(x) { throw 'from setter'; }}; try { o.v = 1; } catch (e) { e }"),
            "from setter"
        );
        assert_eq!(
            run("let n = 0; let o = {get v() { n++; throw 1; }}; for (let i = 0; i < 5; i++) { try { o.v; } catch (e) {} } n"),
            "5"
        );
    }

    #[test]
    fn the_engine_survives_script_errors() {
        let mut vm = Vm::new();
        for bad in [
            "throw 'x'",
            "null.x",
            "undefinedName",
            "function f() { return f(); } f()",
            "let a = []; a.length = -5",
            "(1)()",
            "new 3",
            "x = ; ;",
            "[].nope()",
        ] {
            assert!(vm.eval(bad).is_err(), "{bad} should fail");
            // The machine keeps working after every failure.
            let v = vm.eval("1 + 1").unwrap();
            assert_eq!(vm.display(v), "2");
        }
        // Even an uncaught error deep inside nested calls leaves no state behind.
        assert!(vm
            .eval("function a() { b(); } function b() { throw new Error('deep'); } a()")
            .is_err());
        let v = vm.eval("let x = {a: [1, 2]}; x.a.length").unwrap();
        assert_eq!(vm.display(v), "2");
    }

    #[test]
    fn runaway_scripts_can_be_stopped() {
        let mut vm = Vm::new();
        vm.set_fuel(10_000);
        assert_eq!(vm.eval("while (true) {}"), Err(Error::Terminated));
        // The script cannot swallow the termination.
        vm.set_fuel(10_000);
        assert_eq!(
            vm.eval("try { while (true) {} } catch (e) { 'caught' } finally { 'finally' }"),
            Err(Error::Terminated)
        );
        vm.set_fuel(5_000);
        assert_eq!(
            vm.eval("function f() { f(); f(); } f()"),
            Err(Error::Terminated)
        );
        // With a fresh budget the machine runs normally again.
        vm.set_fuel(1_000_000);
        let v = vm
            .eval("let s = 0; for (let i = 0; i < 1000; i++) s += i; s")
            .unwrap();
        assert_eq!(vm.display(v), "499500");
        assert!(vm.fuel() < 1_000_000);
    }

    #[test]
    fn memory_hungry_scripts_get_an_error() {
        let mut vm = Vm::new();
        let v = vm
            .eval("let s = 'x'; try { for (let i = 0; i < 40; i++) s += s; 'no error' } catch (e) { e.name }")
            .unwrap();
        assert_eq!(vm.display(v), "RangeError");
        let v = vm
            .eval("let a = [0]; try { for (let i = 0; i < 40; i++) a = [...a, ...a]; 'no error' } catch (e) { e.name }")
            .unwrap();
        assert_eq!(vm.display(v), "RangeError");
    }

    #[test]
    fn random_programs_never_panic() {
        random_programs(4000);
    }

    /// A much longer run, with `cargo test --release -- --ignored`.
    #[test]
    #[ignore]
    fn random_programs_never_panic_long() {
        random_programs(400_000);
    }

    /// Random token soup must never make the engine panic, whatever it does.
    fn random_programs(rounds: u32) {
        const PIECES: &[&str] = &[
            "let ",
            "const ",
            "var ",
            "function ",
            "return ",
            "if ",
            "else ",
            "while ",
            "for ",
            "do ",
            "break ",
            "continue ",
            "try ",
            "catch ",
            "finally ",
            "throw ",
            "new ",
            "typeof ",
            "delete ",
            "in ",
            "instanceof ",
            "this ",
            "null ",
            "undefined ",
            "true ",
            "x ",
            "y ",
            "f ",
            "o ",
            "a ",
            "length ",
            "push ",
            "Object ",
            "Array ",
            "Error ",
            "1 ",
            "0 ",
            "-1 ",
            "2.5 ",
            "'s' ",
            "\"t\" ",
            "( ",
            ") ",
            "{ ",
            "} ",
            "[ ",
            "] ",
            "; ",
            ", ",
            ". ",
            "?. ",
            ": ",
            "? ",
            "= ",
            "+= ",
            "++ ",
            "-- ",
            "+ ",
            "- ",
            "* ",
            "/ ",
            "% ",
            "** ",
            "== ",
            "=== ",
            "!= ",
            "< ",
            "> ",
            "&& ",
            "|| ",
            "?? ",
            "! ",
            "~ ",
            "=> ",
            "... ",
            "& ",
            "| ",
            "^ ",
            "<< ",
            ">>> ",
        ];
        let mut seed: u64 = 0x2545F4914F6CDD1D;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut vm = Vm::new();
        let mut ran = 0;
        for _ in 0..rounds {
            let mut src = String::new();
            for _ in 0..(next() % 24 + 1) {
                src.push_str(PIECES[(next() % PIECES.len() as u64) as usize]);
            }
            vm.set_fuel(20_000);
            if vm.eval(&src).is_ok() {
                ran += 1;
            }
        }
        // The soup is mostly invalid, but some programs do run to completion.
        assert!(ran > 0);
        vm.set_fuel(u64::MAX);
        let v = vm.eval("1 + 2").unwrap();
        assert_eq!(vm.display(v), "3");
    }

    #[test]
    fn errors_come_from_every_stage() {
        assert!(run("let = ;").starts_with("error: SyntaxError"));
        assert!(run("@").starts_with("error: SyntaxError"));
    }
}
