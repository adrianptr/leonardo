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
    module_run: esmodules::Running,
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
            module_run: esmodules::Running::default(),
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
        let result = self.finish_resumable(result, p);
        if self.module_run.current.is_some() {
            return self.module_resumed(result);
        }
        result.map_err(|e| self.host_error(e))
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
            roots.extend(self.module_run.roots());
            roots.extend(self.es_modules.values().filter_map(|m| m.awaiting_root()));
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
        loop {
            while let Some(job) = self.jobs.pop_front() {
                match self.run_job(job) {
                    Ok(()) => {}
                    Err(RuntimeError::Terminated) => return Err(Error::Terminated),
                    // Anything else was turned into a rejection or is not worth stopping for.
                    Err(_) => {}
                }
            }
            // Between jobs, with no script running, the modules can go on.
            let idle = self.frames.is_empty() && self.paused.is_none();
            if !(self.module_run.wanted && idle && self.module_run.current.is_none()) {
                return Ok(());
            }
            self.pump_modules()?;
        }
    }

    /// True while promise jobs are waiting.
    pub fn has_jobs(&self) -> bool {
        !self.jobs.is_empty() || self.module_run.wanted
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
#[path = "../tests/vm/tests.rs"]
mod tests;
