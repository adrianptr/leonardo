//! Mantis, the JavaScript engine of Leonardo.
//!
//! The core is `no_std` and depends only on `alloc`, so the same code runs
//! inside the bare metal kernel and inside a standalone runtime.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod ast;
pub mod bigint;
pub mod bytecode;
pub mod compiler;
pub mod heap;
pub mod lexer;
pub mod math;
pub mod number;
pub mod parser;
pub mod regex;
pub mod value;
pub mod vm;
