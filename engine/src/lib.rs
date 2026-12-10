//! Leonardo JavaScript engine core.
//!
//! The core is `no_std` and depends only on `alloc`, so the same code runs
//! inside the bare metal kernel and inside a standalone runtime.

#![no_std]

extern crate alloc;

pub mod ast;
pub mod heap;
pub mod lexer;
pub mod parser;
pub mod value;
