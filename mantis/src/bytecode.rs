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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    /// Converts to a number, as the unary plus does.
    ToNumber,
    Not,
    BitNot,
    Typeof,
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
    Jump(u32),
    JumpIfFalse(Reg, u32),
    JumpIfTrue(Reg, u32),
    JumpIfNotNullish(Reg, u32),
    JumpIfNotUndefined(Reg, u32),
    Return(Reg),
    ReturnUndefined,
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
    String(String),
}

/// A compiled unit of code.
#[derive(Debug, Clone, Default)]
pub struct Chunk {
    pub code: Vec<Op>,
    pub constants: Vec<Constant>,
    pub num_regs: u16,
    pub functions: Vec<Chunk>,
    pub upvalues: Vec<UpvalueDesc>,
    pub num_params: u16,
    pub has_rest: bool,
    pub is_arrow: bool,
    pub is_script: bool,
    pub name: Option<String>,
}

/// A loaded function: code with its constants converted to values.
#[derive(Debug)]
pub struct Proto {
    pub code: Vec<Op>,
    pub consts: Vec<Value>,
    pub num_regs: u16,
    pub functions: Vec<Rc<Proto>>,
    pub upvalues: Vec<UpvalueDesc>,
    pub num_params: u16,
    pub has_rest: bool,
    pub is_arrow: bool,
    pub is_script: bool,
    pub name: Option<String>,
}
