//! Register based bytecode.
//!
//! Every instruction fits in 8 bytes. Operands are register numbers, constant
//! pool indices or absolute instruction indices for jumps.

use crate::value::Value;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

pub type Reg = u16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    InstanceOf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    /// Converts to a number, as the unary plus does.
    ToNumber,
    /// Converts to a number or a BigInt, as the operands of `++` and `--` are.
    ToNumeric,
    Not,
    BitNot,
    Typeof,
    /// Converts to a string with the string hint, as a template substitution does.
    ToStr,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    LoadConst(Reg, u32),
    LoadInt(Reg, i32),
    LoadUndefined(Reg),
    LoadNull(Reg),
    LoadBool(Reg, bool),
    /// `Move(dst, src)`
    Move(Reg, Reg),
    /// `Binary(op, dst, left, right)`
    Binary(BinOp, Reg, Reg, Reg),
    /// `Unary(op, dst, src)`
    Unary(UnOp, Reg, Reg),
    /// `AddImm(dst, src, n)`: the generic `+` with a small integer on the right.
    AddImm(Reg, Reg, i16),
    /// `Incr(dst, src, n)`: converts `src` to a number and adds `n`. Used for
    /// `++`, `--` and subtraction of a small integer.
    Incr(Reg, Reg, i16),
    /// `GetProto(dst, object)`: the prototype of an object, or null.
    GetProto(Reg, Reg),
    /// `SetProto(object, proto)`: the prototype is an object or null.
    SetProto(Reg, Reg),
    /// Loads the home object of the running function, the base of `super` lookups.
    LoadHome(Reg),
    /// `SetHome(function, home object)`
    SetHome(Reg, Reg),
    /// Like `InitProp` but not enumerable, used for class methods.
    InitMethod(Reg, u16, Reg),
    /// Like `InitElem` but not enumerable.
    InitMethodElem(Reg, Reg, Reg),
    /// `AdoptProps(this, result)`: after a `super` call, copies the own properties
    /// of a different object that a native parent constructor returned.
    AdoptProps(Reg, Reg),
    /// `ForInKeys(dst, src)`: an array of the enumerable string keys of a value.
    ForInKeys(Reg, Reg),
    /// Starts iterating the value in `it`. An iteration uses three registers:
    /// the source in `it`, the position in `it + 1` and the current item in `it + 2`.
    /// Placed after a generator's `yield`: jumps unless the generator was resumed
    /// by `return`, in which case the code that follows returns the sent value.
    JumpUnlessReturning(u32),
    /// `IterSend(it, io)` for `yield*`: passes the value in `io` to the iterator's `next`,
    /// loads the item (or the final value) into `it + 2` and stores whether it is done in `io`.
    IterSend(Reg, Reg),
    /// `IterThrow(it, io, exc)` for `yield*` when `throw` was called on the generator:
    /// passes the exception in `exc` to the iterator's `throw` method and handles the
    /// result like `IterSend`. An iterator without `throw` is closed and a TypeError follows.
    IterThrow(Reg, Reg, Reg),
    /// `AsyncIterNext(it, io)` for `yield*` in async generators: calls `next` with the
    /// value in `io` and leaves the result, a promise for a plain object, in `io`.
    AsyncIterNext(Reg, Reg),
    /// `AsyncIterThrow(it, io, exc)` for `yield*` in async generators when `throw` was
    /// called on the generator: calls the inner `throw` and leaves its result, a promise
    /// to await, in `io`.
    AsyncIterThrow(Reg, Reg, Reg),
    /// Like `GeneratorStart` for an async generator.
    AsyncGeneratorStart(Reg),
    /// `AsyncYield(value, dst)`: a real `yield` of an async generator, as opposed to `await`.
    AsyncYield(Reg, Reg),
    /// `AsyncIterStart(it)` for `for await`: opens `Symbol.asyncIterator`, or the plain iterator
    /// as a fallback, and records which one in `it + 3`.
    AsyncIterStart(Reg),
    /// `AsyncIterCall(it, dst)`: calls the iterator's `next` method.
    AsyncIterCall(Reg, Reg),
    /// `AsyncIterResult(it, io)`: reads a result object in `io`, stores its value in
    /// `it + 2` and whether it is done in `io`.
    AsyncIterResult(Reg, Reg),
    IterStart(Reg),
    /// `IterClose(it, quiet)`: calls the iterator's `return` method when the loop leaves
    /// early. A quiet close ignores any error, as after a throw.
    IterClose(Reg, bool),
    /// `IterNext(it, target)`: loads the next item into `it + 2`, or jumps to
    /// `target` when the source is exhausted.
    IterNext(Reg, u32),
    /// Like `IterNext` but loads `undefined` when the source is exhausted.
    IterStep(Reg),
    /// At the start of a generator function: wraps the frame in a generator
    /// object, stored in the register. The next instruction returns it.
    GeneratorStart(Reg),
    /// At the start of an async function: wraps the frame like `GeneratorStart`,
    /// runs it up to the first `await` and stores the result promise in the register.
    AsyncStart(Reg),
    /// `Yield(value, dst)`: suspends the generator. The value sent on resume goes to `dst`.
    Yield(Reg, Reg),
    Jump(u32),
    JumpIfFalse(Reg, u32),
    JumpIfTrue(Reg, u32),
    JumpIfNotNullish(Reg, u32),
    JumpIfNotUndefined(Reg, u32),
    JumpIfNullish(Reg, u32),
    NewObject(Reg),
    /// `NewRegExp(dst, pattern, flags)` with both operands strings in registers.
    NewRegExp(Reg, Reg, Reg),
    /// `NewPrivate(dst)` makes the key of a private class name.
    NewPrivate(Reg),
    NewArray(Reg),
    /// `ArrayPush(array, src)`
    ArrayPush(Reg, Reg),
    /// Appends every element of an iterable, for spread.
    ArraySpread(Reg, Reg),
    /// `GetProp(dst, object, name constant)`
    GetProp(Reg, Reg, u16),
    /// `SetProp(object, name constant, src)`
    SetProp(Reg, u16, Reg),
    /// `GetElem(dst, object, key)`
    GetElem(Reg, Reg, Reg),
    /// `SetElem(object, key, src)`
    SetElem(Reg, Reg, Reg),
    /// Defines an own property, used by object literals. `InitProp(object, name constant, src)`
    InitProp(Reg, u16, Reg),
    /// `InitElem(object, key, src)`
    InitElem(Reg, Reg, Reg),
    /// `DefineAccessor(object, key, function, is_setter)`
    DefineAccessor(Reg, Reg, Reg, bool),
    /// Copies the own enumerable properties of the second object, for spread.
    CopyProps(Reg, Reg),
    /// `Delete(dst, object, key)`
    Delete(Reg, Reg, Reg),
    GetGlobal(Reg, u16),
    SetGlobal(u16, Reg),
    /// `typeof` of a global that may not exist.
    TypeofGlobal(Reg, u16),
    /// `New(dst, first, argc)`, laid out like `Call`.
    New(Reg, Reg, u16),
    Return(Reg),
    ReturnUndefined,
    /// Throws the value in the register.
    Throw(Reg),
    /// Replaces the plain value in a register with a heap box holding it.
    BoxWrap(Reg),
    /// `BoxGet(dst, box)`
    BoxGet(Reg, Reg),
    /// `BoxSet(box, src)`
    BoxSet(Reg, Reg),
    /// Replaces the box in a register with a fresh copy, for per iteration bindings.
    RefreshBox(Reg),
    /// `Closure(dst, index into the function table)`
    Closure(Reg, u32),
    /// `GetUpvalue(dst, upvalue index)`
    GetUpvalue(Reg, u16),
    /// `SetUpvalue(upvalue index, src)`
    SetUpvalue(u16, Reg),
    /// Loads the function object that is running.
    LoadCallee(Reg),
    /// `Call(dst, first, argc)`. The callee is in `first`, `this` in `first + 1`
    /// and the arguments follow.
    Call(Reg, Reg, u16),
    /// `SuperCall(dst, first, argc)`: calls the parent constructor on `this`, laid
    /// out like `Call`. With `argc` equal to `u16::MAX` the arguments are the items
    /// of the array in `first + 2`.
    SuperCall(Reg, Reg, u16),
}

/// Marks a handler that does not store the exception.
pub const NO_REG: Reg = Reg::MAX;

/// A protected range of instructions. When an exception is thrown with the
/// program counter inside `start..end`, execution continues at `target` and the
/// exception is stored in `reg`. Inner ranges come before the ranges around them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handler {
    pub start: u32,
    pub end: u32,
    pub target: u32,
    pub reg: Reg,
}

/// Where a closure finds a captured variable when it is created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpvalueDesc {
    /// A box held in a register of the enclosing function.
    Local(Reg),
    /// An upvalue of the enclosing function.
    Upvalue(u16),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Constant {
    Number(f64),
    /// A BigInt literal.
    BigInt(String),
    String(String),
    /// A property or global name, stored as an interned string.
    Name(String),
}

/// Source position of an instruction, kept for stack traces. Entries are
/// ordered by `pc` and an entry covers the instructions up to the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineEntry {
    pub pc: u32,
    pub line: u32,
    pub column: u32,
}

/// A compiled unit of code.
#[derive(Debug, Clone, Default)]
pub struct Chunk {
    pub code: Vec<Op>,
    pub constants: Vec<Constant>,
    pub num_regs: u16,
    pub handlers: Vec<Handler>,
    pub lines: Vec<LineEntry>,
    pub functions: Vec<Chunk>,
    pub upvalues: Vec<UpvalueDesc>,
    pub num_params: u16,
    pub has_rest: bool,
    pub is_arrow: bool,
    /// A class constructor, which cannot be called without `new`.
    pub is_class: bool,
    pub is_generator: bool,
    pub is_async: bool,
    /// The function reads `arguments`: the register after the parameters holds them.
    pub uses_arguments: bool,
    pub is_script: bool,
    pub name: Option<String>,
}

impl Proto {
    /// The constants of this function and of every function nested in it. A
    /// closure made later from a nested function needs them, so they live as
    /// long as the outer function does.
    pub fn all_constants(&self, out: &mut Vec<Value>) {
        out.extend(self.consts.iter().copied());
        for child in &self.functions {
            child.all_constants(out);
        }
    }
}

/// A loaded function: code with its constants converted to values.
#[derive(Debug)]
pub struct Proto {
    pub code: Vec<Op>,
    pub consts: Vec<Value>,
    pub num_regs: u16,
    pub handlers: Vec<Handler>,
    pub lines: Vec<LineEntry>,
    /// Name of the script the function came from.
    pub file: Rc<str>,
    pub functions: Vec<Rc<Proto>>,
    pub upvalues: Vec<UpvalueDesc>,
    pub num_params: u16,
    pub has_rest: bool,
    pub is_arrow: bool,
    /// A class constructor, which cannot be called without `new`.
    pub is_class: bool,
    pub is_generator: bool,
    pub is_async: bool,
    /// The function reads `arguments`: the register after the parameters holds them.
    pub uses_arguments: bool,
    pub is_script: bool,
    pub name: Option<String>,
}
