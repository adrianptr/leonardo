//! Register based bytecode.
//!
//! Every instruction fits in 8 bytes. Operands are register numbers, constant
//! pool indices or absolute instruction indices for jumps.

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
    Return(Reg),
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
}
