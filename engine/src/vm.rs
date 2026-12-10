//! The register virtual machine.

use crate::bytecode::*;
use crate::compiler::{compile, CompileError};
use crate::heap::{Heap, JsString, ObjectKind};
use crate::number;
use crate::parser::{parse, ParseError};
use crate::value::{Kind, Value};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeError {
    Type(&'static str),
    Unsupported(&'static str),
}

/// Any error produced while evaluating source text.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Parse(ParseError),
    Compile(CompileError),
    Runtime(RuntimeError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Parse(e) => write!(f, "SyntaxError {e}"),
            Error::Compile(e) => write!(f, "SyntaxError {e}"),
            Error::Runtime(RuntimeError::Type(m)) => write!(f, "TypeError {m}"),
            Error::Runtime(RuntimeError::Unsupported(m)) => write!(f, "Unsupported {m}"),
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

type RResult<T> = Result<T, RuntimeError>;

/// A virtual machine instance with its own heap.
#[derive(Default)]
pub struct Vm {
    pub heap: Heap,
}

impl Vm {
    pub fn new() -> Vm {
        Vm { heap: Heap::new() }
    }

    /// Parses, compiles and runs a script, returning its completion value.
    /// The value is only valid until the next collection, so callers that keep
    /// it must root it.
    pub fn eval(&mut self, source: &str) -> Result<Value, Error> {
        let program = parse(source)?;
        let chunk = compile(&program)?;
        Ok(self.run(&chunk)?)
    }

    /// Runs a compiled chunk.
    pub fn run(&mut self, chunk: &Chunk) -> RResult<Value> {
        let consts: Vec<Value> = chunk
            .constants
            .iter()
            .map(|c| match c {
                Constant::Number(n) => Value::number(*n),
                Constant::String(s) => self.heap.alloc_string(s),
            })
            .collect();
        let mut regs = alloc::vec![Value::UNDEFINED; chunk.num_regs as usize];
        let code = &chunk.code[..];
        let mut pc = 0usize;
        loop {
            let op = code[pc];
            pc += 1;
            match op {
                Op::LoadConst(d, i) => regs[d as usize] = consts[i as usize],
                Op::LoadInt(d, n) => regs[d as usize] = Value::int(n),
                Op::LoadUndefined(d) => regs[d as usize] = Value::UNDEFINED,
                Op::LoadNull(d) => regs[d as usize] = Value::NULL,
                Op::LoadBool(d, b) => regs[d as usize] = Value::bool(b),
                Op::Move(d, s) => regs[d as usize] = regs[s as usize],
                Op::Binary(bop, d, a, b) => {
                    let (x, y) = (regs[a as usize], regs[b as usize]);
                    // Fast path for two numbers, the common case in loops.
                    let fast = match (x.as_number(), y.as_number()) {
                        (Some(p), Some(q)) => number_op(bop, p, q),
                        _ => None,
                    };
                    regs[d as usize] = match fast {
                        Some(v) => v,
                        None => self.binary(bop, x, y, &regs, &consts)?,
                    };
                }
                Op::Unary(uop, d, s) => {
                    let v = regs[s as usize];
                    regs[d as usize] = self.unary(uop, v, &regs, &consts)?;
                }
                Op::Jump(t) => pc = t as usize,
                Op::JumpIfFalse(r, t) => {
                    if !self.to_boolean(regs[r as usize]) {
                        pc = t as usize;
                    }
                }
                Op::JumpIfTrue(r, t) => {
                    if self.to_boolean(regs[r as usize]) {
                        pc = t as usize;
                    }
                }
                Op::JumpIfNotNullish(r, t) => {
                    let v = regs[r as usize];
                    if !v.is_undefined() && !v.is_null() {
                        pc = t as usize;
                    }
                }
                Op::Return(r) => return Ok(regs[r as usize]),
            }
        }
    }

    fn maybe_collect(&mut self, regs: &[Value], consts: &[Value]) {
        if self.heap.should_collect() {
            let roots: Vec<Value> = regs.iter().chain(consts).copied().collect();
            self.heap.collect(&roots);
        }
    }

    fn binary(
        &mut self,
        op: BinOp,
        x: Value,
        y: Value,
        regs: &[Value],
        consts: &[Value],
    ) -> RResult<Value> {
        use BinOp::*;
        match op {
            Add => {
                let (a, b) = (self.primitive_of(x)?, self.primitive_of(y)?);
                if a.kind() == Some(Kind::String) || b.kind() == Some(Kind::String) {
                    let mut units = self.to_string_units(a)?;
                    units.extend(self.to_string_units(b)?);
                    self.maybe_collect(regs, consts);
                    return Ok(self.heap.alloc_string_utf16(units));
                }
                Ok(Value::number(self.to_number(a)? + self.to_number(b)?))
            }
            StrictEq => Ok(Value::bool(self.strict_equals(x, y))),
            StrictNe => Ok(Value::bool(!self.strict_equals(x, y))),
            Eq => Ok(Value::bool(self.loose_equals(x, y)?)),
            Ne => Ok(Value::bool(!self.loose_equals(x, y)?)),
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

    fn unary(&mut self, op: UnOp, v: Value, regs: &[Value], consts: &[Value]) -> RResult<Value> {
        Ok(match op {
            UnOp::Neg => Value::number(-self.to_number(v)?),
            UnOp::ToNumber => Value::number(self.to_number(v)?),
            UnOp::Not => Value::bool(!self.to_boolean(v)),
            UnOp::BitNot => Value::int(!number::to_int32(self.to_number(v)?)),
            UnOp::Typeof => {
                let name = self.type_of(v);
                self.maybe_collect(regs, consts);
                self.heap.alloc_string(name)
            }
        })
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
            Some(Kind::Object) => "object",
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
        }
    }

    /// Objects become strings, the only primitive form they have so far.
    fn primitive_of(&mut self, v: Value) -> RResult<Value> {
        match v.as_object() {
            Some(_) => {
                let units = self.to_string_units(v)?;
                Ok(self.heap.alloc_string_utf16(units))
            }
            None => Ok(v),
        }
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
            Some(Kind::Object) => {
                let p = self.primitive_of(v)?;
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
                }
            }
        }
    }

    /// Text of any value for display, never failing.
    pub fn display(&self, v: Value) -> String {
        match self.to_string_units(v) {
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
        assert_eq!(run("2 ** 0.5"), "error: Unsupported non integer exponent");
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
        assert_eq!(
            run("let a = 1, b = 2; [a, b]"),
            "error: SyntaxError unsupported syntax"
        );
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
        assert_eq!(run("missing + 1"), "error: SyntaxError undeclared variable");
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
    fn errors_come_from_every_stage() {
        assert!(run("let = ;").starts_with("error: SyntaxError"));
        assert!(run("@").starts_with("error: SyntaxError"));
    }
}
