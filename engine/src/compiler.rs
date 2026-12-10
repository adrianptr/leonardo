//! Compiles the AST into register bytecode.
//!
//! Register 0 holds the completion value of the script, which is what
//! `eval` returns. Local variables live in registers above it.

use crate::ast::*;
use crate::bytecode::*;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct CompileError {
    pub message: &'static str,
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

type CResult<T> = Result<T, CompileError>;

fn fail<T>(message: &'static str) -> CResult<T> {
    Err(CompileError { message })
}

fn unsupported<T>() -> CResult<T> {
    fail("unsupported syntax")
}

/// Compiles a parsed script.
pub fn compile(program: &Program) -> CResult<Chunk> {
    let mut c = Compiler {
        code: Vec::new(),
        constants: Vec::new(),
        scopes: alloc::vec![Scope::default()],
        next_reg: 1,
        max_reg: 1,
        loops: Vec::new(),
        pending_labels: Vec::new(),
    };
    let mut names = Vec::new();
    collect_vars(&program.body, &mut names);
    for name in names {
        if c.lookup(&name).is_none() {
            let reg = c.alloc()?;
            c.scopes[0].vars.push(Var {
                name,
                reg,
                is_const: false,
            });
        }
    }
    for stmt in &program.body {
        c.stmt(stmt)?;
    }
    c.emit(Op::Return(0));
    Ok(Chunk {
        code: c.code,
        constants: c.constants,
        num_regs: c.max_reg as u16,
    })
}

struct Var {
    name: String,
    reg: Reg,
    is_const: bool,
}

#[derive(Default)]
struct Scope {
    vars: Vec<Var>,
}

struct LoopCtx {
    labels: Vec<String>,
    is_loop: bool,
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

struct Compiler {
    code: Vec<Op>,
    constants: Vec<Constant>,
    scopes: Vec<Scope>,
    next_reg: u32,
    max_reg: u32,
    loops: Vec<LoopCtx>,
    pending_labels: Vec<String>,
}

/// Collects the names declared with `var`, which are hoisted to the top.
fn collect_vars(stmts: &[Stmt], out: &mut Vec<String>) {
    for stmt in stmts {
        match stmt {
            Stmt::Var(VarKind::Var, decls) => collect_decl_names(decls, out),
            Stmt::Block(body) => collect_vars(body, out),
            Stmt::If(_, cons, alt) => {
                collect_vars(core::slice::from_ref(cons), out);
                if let Some(alt) = alt {
                    collect_vars(core::slice::from_ref(alt), out);
                }
            }
            Stmt::For { init, body, .. } => {
                if let Some(ForInit::Var(VarKind::Var, decls)) = init {
                    collect_decl_names(decls, out);
                }
                collect_vars(core::slice::from_ref(body), out);
            }
            Stmt::While(_, body) | Stmt::DoWhile(body, _) | Stmt::Labeled(_, body) => {
                collect_vars(core::slice::from_ref(body), out)
            }
            _ => {}
        }
    }
}

fn collect_decl_names(decls: &[Declarator], out: &mut Vec<String>) {
    for d in decls {
        if let Pattern::Identifier(name) = &d.target {
            out.push(name.clone());
        }
    }
}

/// True when evaluating the expression may change a variable.
fn has_side_effects(e: &Expr) -> bool {
    match e {
        Expr::Assign(..) | Expr::Update { .. } | Expr::Call { .. } | Expr::New(..) => true,
        Expr::Function(_) | Expr::Class(_) => true,
        Expr::Unary(_, a) | Expr::Spread(a) => has_side_effects(a),
        Expr::Binary(_, a, b) | Expr::Logical(_, a, b) => {
            has_side_effects(a) || has_side_effects(b)
        }
        Expr::Conditional(a, b, c) => {
            has_side_effects(a) || has_side_effects(b) || has_side_effects(c)
        }
        Expr::Sequence(list) => list.iter().any(has_side_effects),
        Expr::Array(items) => items.iter().flatten().any(has_side_effects),
        Expr::Object(_) | Expr::Member { .. } => true,
        _ => false,
    }
}

/// True when the expression writes its destination only as its very last step,
/// so the destination may also be read while the expression is evaluated.
fn writes_late(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Number(_)
            | Expr::String(_)
            | Expr::Bool(_)
            | Expr::Null
            | Expr::Ident(_)
            | Expr::Binary(..)
            | Expr::Unary(..)
    )
}

fn bin_op(op: &str) -> Option<BinOp> {
    Some(match op {
        "+" => BinOp::Add,
        "-" => BinOp::Sub,
        "*" => BinOp::Mul,
        "/" => BinOp::Div,
        "%" => BinOp::Mod,
        "**" => BinOp::Exp,
        "&" => BinOp::BitAnd,
        "|" => BinOp::BitOr,
        "^" => BinOp::BitXor,
        "<<" => BinOp::Shl,
        ">>" => BinOp::Shr,
        ">>>" => BinOp::UShr,
        "==" => BinOp::Eq,
        "!=" => BinOp::Ne,
        "===" => BinOp::StrictEq,
        "!==" => BinOp::StrictNe,
        "<" => BinOp::Lt,
        "<=" => BinOp::Le,
        ">" => BinOp::Gt,
        ">=" => BinOp::Ge,
        _ => return None,
    })
}

impl Compiler {
    fn emit(&mut self, op: Op) -> usize {
        self.code.push(op);
        self.code.len() - 1
    }

    fn here(&self) -> u32 {
        self.code.len() as u32
    }

    fn patch(&mut self, at: usize, target: u32) {
        self.code[at] = match self.code[at] {
            Op::Jump(_) => Op::Jump(target),
            Op::JumpIfFalse(r, _) => Op::JumpIfFalse(r, target),
            Op::JumpIfTrue(r, _) => Op::JumpIfTrue(r, target),
            Op::JumpIfNotNullish(r, _) => Op::JumpIfNotNullish(r, target),
            other => other,
        };
    }

    fn alloc(&mut self) -> CResult<Reg> {
        if self.next_reg > u16::MAX as u32 {
            return fail("too many registers");
        }
        let reg = self.next_reg as Reg;
        self.next_reg += 1;
        self.max_reg = self.max_reg.max(self.next_reg);
        Ok(reg)
    }

    fn constant(&mut self, c: Constant) -> u32 {
        let existing = self.constants.iter().position(|k| match (k, &c) {
            (Constant::Number(a), Constant::Number(b)) => a.to_bits() == b.to_bits(),
            (Constant::String(a), Constant::String(b)) => a == b,
            _ => false,
        });
        match existing {
            Some(i) => i as u32,
            None => {
                self.constants.push(c);
                (self.constants.len() - 1) as u32
            }
        }
    }

    fn lookup(&self, name: &str) -> Option<(Reg, bool)> {
        self.scopes
            .iter()
            .rev()
            .flat_map(|s| s.vars.iter().rev())
            .find(|v| v.name == name)
            .map(|v| (v.reg, v.is_const))
    }

    fn declare_lexical(&mut self, name: &str, reg: Reg, is_const: bool) -> CResult<()> {
        let scope = self.scopes.last_mut().unwrap();
        if scope.vars.iter().any(|v| v.name == name) {
            return fail("identifier already declared");
        }
        scope.vars.push(Var {
            name: name.into(),
            reg,
            is_const,
        });
        Ok(())
    }

    fn push_scope(&mut self) -> u32 {
        self.scopes.push(Scope::default());
        self.next_reg
    }

    fn pop_scope(&mut self, mark: u32) {
        self.scopes.pop();
        self.next_reg = mark;
    }

    // Statements

    fn stmt(&mut self, stmt: &Stmt) -> CResult<()> {
        let mark = self.next_reg;
        let result = self.stmt_inner(stmt);
        if !matches!(stmt, Stmt::Var(..)) {
            self.next_reg = mark;
        }
        result
    }

    fn stmt_inner(&mut self, stmt: &Stmt) -> CResult<()> {
        match stmt {
            Stmt::Empty => Ok(()),
            Stmt::Expr(e) => self.expr_to(e, 0),
            Stmt::Var(kind, decls) => self.var_decl(*kind, decls),
            Stmt::Block(body) => {
                let mark = self.push_scope();
                let result = body.iter().try_for_each(|s| self.stmt(s));
                self.pop_scope(mark);
                result
            }
            Stmt::If(test, cons, alt) => {
                let to_else = self.jump_if_false(test)?;
                self.stmt(cons)?;
                match alt {
                    Some(alt) => {
                        let to_end = self.emit(Op::Jump(0));
                        let here = self.here();
                        self.patch(to_else, here);
                        self.stmt(alt)?;
                        let here = self.here();
                        self.patch(to_end, here);
                    }
                    None => {
                        let here = self.here();
                        self.patch(to_else, here);
                    }
                }
                Ok(())
            }
            Stmt::While(test, body) => {
                self.begin_loop(true);
                let start = self.here();
                let exit = self.jump_if_false(test)?;
                self.stmt(body)?;
                self.emit(Op::Jump(start));
                let end = self.here();
                self.patch(exit, end);
                self.end_loop(start, end);
                Ok(())
            }
            Stmt::DoWhile(body, test) => {
                self.begin_loop(true);
                let start = self.here();
                self.stmt(body)?;
                let cont = self.here();
                let t = self.expr(test)?;
                self.emit(Op::JumpIfTrue(t, start));
                let end = self.here();
                self.end_loop(cont, end);
                Ok(())
            }
            Stmt::For {
                init,
                test,
                update,
                body,
            } => self.for_loop(init, test, update, body),
            Stmt::Break(label) => {
                let at = self.emit(Op::Jump(0));
                match self.find_ctx(label.as_deref(), false) {
                    Some(i) => {
                        self.loops[i].breaks.push(at);
                        Ok(())
                    }
                    None => fail("break outside of a loop or label"),
                }
            }
            Stmt::Continue(label) => {
                let at = self.emit(Op::Jump(0));
                match self.find_ctx(label.as_deref(), true) {
                    Some(i) => {
                        self.loops[i].continues.push(at);
                        Ok(())
                    }
                    None => fail("continue outside of a loop"),
                }
            }
            Stmt::Labeled(label, body) => {
                self.pending_labels.push(label.clone());
                if matches!(
                    **body,
                    Stmt::While(..)
                        | Stmt::DoWhile(..)
                        | Stmt::For { .. }
                        | Stmt::ForIn(..)
                        | Stmt::ForOf(..)
                        | Stmt::Labeled(..)
                ) {
                    self.stmt(body)
                } else {
                    self.begin_loop(false);
                    self.stmt(body)?;
                    let end = self.here();
                    self.end_loop(end, end);
                    Ok(())
                }
            }
            _ => unsupported(),
        }
    }

    fn begin_loop(&mut self, is_loop: bool) {
        let labels = core::mem::take(&mut self.pending_labels);
        self.loops.push(LoopCtx {
            labels,
            is_loop,
            breaks: Vec::new(),
            continues: Vec::new(),
        });
    }

    fn end_loop(&mut self, continue_target: u32, break_target: u32) {
        let ctx = self.loops.pop().expect("loop context");
        for at in ctx.breaks {
            self.patch(at, break_target);
        }
        for at in ctx.continues {
            self.patch(at, continue_target);
        }
    }

    fn find_ctx(&self, label: Option<&str>, need_loop: bool) -> Option<usize> {
        self.loops.iter().rposition(|ctx| match label {
            Some(l) => ctx.labels.iter().any(|x| x == l) && (!need_loop || ctx.is_loop),
            None => ctx.is_loop,
        })
    }

    fn jump_if_false(&mut self, test: &Expr) -> CResult<usize> {
        let mark = self.next_reg;
        let t = self.expr(test)?;
        self.next_reg = mark;
        Ok(self.emit(Op::JumpIfFalse(t, 0)))
    }

    fn for_loop(
        &mut self,
        init: &Option<ForInit>,
        test: &Option<Expr>,
        update: &Option<Expr>,
        body: &Stmt,
    ) -> CResult<()> {
        let outer = self.push_scope();
        let labels = core::mem::take(&mut self.pending_labels);
        let result = (|| {
            match init {
                Some(ForInit::Var(kind, decls)) => self.var_decl(*kind, decls)?,
                Some(ForInit::Expr(e)) => {
                    let mark = self.next_reg;
                    let t = self.alloc()?;
                    self.expr_to(e, t)?;
                    self.next_reg = mark;
                }
                None => {}
            }
            self.pending_labels = labels;
            self.begin_loop(true);
            let start = self.here();
            let exit = match test {
                Some(t) => Some(self.jump_if_false(t)?),
                None => None,
            };
            self.stmt(body)?;
            let cont = self.here();
            if let Some(u) = update {
                let mark = self.next_reg;
                let t = self.alloc()?;
                self.expr_to(u, t)?;
                self.next_reg = mark;
            }
            self.emit(Op::Jump(start));
            let end = self.here();
            if let Some(exit) = exit {
                self.patch(exit, end);
            }
            self.end_loop(cont, end);
            Ok(())
        })();
        self.pop_scope(outer);
        result
    }

    fn var_decl(&mut self, kind: VarKind, decls: &[Declarator]) -> CResult<()> {
        for d in decls {
            let Pattern::Identifier(name) = &d.target else {
                return unsupported();
            };
            match kind {
                VarKind::Var => {
                    if let Some(init) = &d.init {
                        let (reg, _) = self.lookup(name).expect("hoisted var");
                        let mark = self.next_reg;
                        self.assign_value(init, reg)?;
                        self.next_reg = mark;
                    }
                }
                VarKind::Let | VarKind::Const => {
                    if kind == VarKind::Const && d.init.is_none() {
                        return fail("const needs an initializer");
                    }
                    let reg = self.alloc()?;
                    let mark = self.next_reg;
                    match &d.init {
                        Some(init) => self.expr_to(init, reg)?,
                        None => {
                            self.emit(Op::LoadUndefined(reg));
                        }
                    }
                    self.next_reg = mark;
                    self.declare_lexical(name, reg, kind == VarKind::Const)?;
                }
            }
        }
        Ok(())
    }

    // Expressions

    /// Evaluates `value` into `target`, which may be a variable that `value` reads.
    fn assign_value(&mut self, value: &Expr, target: Reg) -> CResult<()> {
        if writes_late(value) {
            self.expr_to(value, target)
        } else {
            let t = self.alloc()?;
            self.expr_to(value, t)?;
            self.emit(Op::Move(target, t));
            Ok(())
        }
    }

    /// Evaluates into some register, reusing a variable's register when possible.
    fn expr(&mut self, e: &Expr) -> CResult<Reg> {
        if let Expr::Ident(name) = e {
            if let Some((reg, _)) = self.lookup(name) {
                return Ok(reg);
            }
        }
        let t = self.alloc()?;
        self.expr_to(e, t)?;
        Ok(t)
    }

    fn load_number(&mut self, dst: Reg, n: f64) {
        if n.fract_is_zero()
            && n >= i32::MIN as f64
            && n <= i32::MAX as f64
            && !(n == 0.0 && n.is_sign_negative())
        {
            self.emit(Op::LoadInt(dst, n as i32));
        } else {
            let k = self.constant(Constant::Number(n));
            self.emit(Op::LoadConst(dst, k));
        }
    }

    fn expr_to(&mut self, e: &Expr, dst: Reg) -> CResult<()> {
        let mark = self.next_reg;
        let result = self.expr_to_inner(e, dst);
        self.next_reg = mark;
        result
    }

    fn expr_to_inner(&mut self, e: &Expr, dst: Reg) -> CResult<()> {
        match e {
            Expr::Number(n) => self.load_number(dst, *n),
            Expr::String(s) => {
                let k = self.constant(Constant::String(s.clone()));
                self.emit(Op::LoadConst(dst, k));
            }
            Expr::Bool(b) => {
                self.emit(Op::LoadBool(dst, *b));
            }
            Expr::Null => {
                self.emit(Op::LoadNull(dst));
            }
            Expr::Ident(name) => match self.lookup(name) {
                Some((reg, _)) => {
                    if reg != dst {
                        self.emit(Op::Move(dst, reg));
                    }
                }
                None => match name.as_str() {
                    "undefined" => {
                        self.emit(Op::LoadUndefined(dst));
                    }
                    "NaN" => self.load_number(dst, f64::NAN),
                    "Infinity" => self.load_number(dst, f64::INFINITY),
                    _ => return fail("undeclared variable"),
                },
            },
            Expr::Unary(op, arg) => self.unary(op, arg, dst)?,
            Expr::Update { op, prefix, arg } => self.update(op, *prefix, arg, dst)?,
            Expr::Binary(op, left, right) => {
                let Some(bop) = bin_op(op) else {
                    return unsupported();
                };
                let l = self.operand(left, right)?;
                let r = self.expr(right)?;
                self.emit(Op::Binary(bop, dst, l, r));
            }
            Expr::Logical(op, left, right) => {
                self.expr_to(left, dst)?;
                let skip = match *op {
                    "&&" => self.emit(Op::JumpIfFalse(dst, 0)),
                    "||" => self.emit(Op::JumpIfTrue(dst, 0)),
                    _ => self.emit(Op::JumpIfNotNullish(dst, 0)),
                };
                self.expr_to(right, dst)?;
                let here = self.here();
                self.patch(skip, here);
            }
            Expr::Conditional(test, cons, alt) => {
                let to_else = self.jump_if_false(test)?;
                self.expr_to(cons, dst)?;
                let to_end = self.emit(Op::Jump(0));
                let here = self.here();
                self.patch(to_else, here);
                self.expr_to(alt, dst)?;
                let here = self.here();
                self.patch(to_end, here);
            }
            Expr::Assign(op, target, value) => self.assign(op, target, value, dst)?,
            Expr::Sequence(list) => {
                let (last, rest) = list.split_last().expect("non empty sequence");
                for item in rest {
                    let t = self.alloc()?;
                    self.expr_to(item, t)?;
                }
                self.expr_to(last, dst)?;
            }
            _ => return unsupported(),
        }
        Ok(())
    }

    /// Left operand of a binary operation. A variable is copied when the right
    /// side could change it before the operation runs.
    fn operand(&mut self, left: &Expr, right: &Expr) -> CResult<Reg> {
        if matches!(left, Expr::Ident(_)) && has_side_effects(right) {
            let t = self.alloc()?;
            self.expr_to(left, t)?;
            Ok(t)
        } else {
            self.expr(left)
        }
    }

    fn unary(&mut self, op: &'static str, arg: &Expr, dst: Reg) -> CResult<()> {
        let un = match op {
            "-" => UnOp::Neg,
            "+" => UnOp::ToNumber,
            "!" => UnOp::Not,
            "~" => UnOp::BitNot,
            "typeof" => {
                if let Expr::Ident(name) = arg {
                    if self.lookup(name).is_none()
                        && !matches!(name.as_str(), "undefined" | "NaN" | "Infinity")
                    {
                        let k = self.constant(Constant::String("undefined".into()));
                        self.emit(Op::LoadConst(dst, k));
                        return Ok(());
                    }
                }
                UnOp::Typeof
            }
            "void" => {
                let t = self.alloc()?;
                self.expr_to(arg, t)?;
                self.emit(Op::LoadUndefined(dst));
                return Ok(());
            }
            _ => return unsupported(),
        };
        let src = self.expr(arg)?;
        self.emit(Op::Unary(un, dst, src));
        Ok(())
    }

    fn local_target(&self, e: &Expr) -> CResult<Reg> {
        let Expr::Ident(name) = e else {
            return unsupported();
        };
        match self.lookup(name) {
            Some((_, true)) => fail("assignment to a constant"),
            Some((reg, false)) => Ok(reg),
            None => fail("undeclared variable"),
        }
    }

    fn update(&mut self, op: &str, prefix: bool, arg: &Expr, dst: Reg) -> CResult<()> {
        let var = self.local_target(arg)?;
        let bop = if op == "++" { BinOp::Add } else { BinOp::Sub };
        let one = self.alloc()?;
        self.emit(Op::LoadInt(one, 1));
        if prefix {
            self.emit(Op::Unary(UnOp::ToNumber, var, var));
            self.emit(Op::Binary(bop, var, var, one));
            if dst != var {
                self.emit(Op::Move(dst, var));
            }
        } else {
            let old = self.alloc()?;
            self.emit(Op::Unary(UnOp::ToNumber, old, var));
            self.emit(Op::Binary(bop, var, old, one));
            self.emit(Op::Move(dst, old));
        }
        Ok(())
    }

    fn assign(&mut self, op: &str, target: &Pattern, value: &Expr, dst: Reg) -> CResult<()> {
        let Pattern::Identifier(name) = target else {
            return unsupported();
        };
        let var = self.local_target(&Expr::Ident(name.clone()))?;
        match op {
            "=" => self.assign_value(value, var)?,
            "&&=" | "||=" | "??=" => {
                let skip = match op {
                    "&&=" => self.emit(Op::JumpIfFalse(var, 0)),
                    "||=" => self.emit(Op::JumpIfTrue(var, 0)),
                    _ => self.emit(Op::JumpIfNotNullish(var, 0)),
                };
                self.assign_value(value, var)?;
                let here = self.here();
                self.patch(skip, here);
            }
            _ => {
                let Some(bop) = bin_op(&op[..op.len() - 1]) else {
                    return unsupported();
                };
                let left = if has_side_effects(value) {
                    let t = self.alloc()?;
                    self.emit(Op::Move(t, var));
                    t
                } else {
                    var
                };
                let r = self.expr(value)?;
                self.emit(Op::Binary(bop, var, left, r));
            }
        }
        if dst != var {
            self.emit(Op::Move(dst, var));
        }
        Ok(())
    }
}

/// `f64::fract` and friends need a math library, so integrality is tested by hand.
trait IsIntegral {
    fn fract_is_zero(self) -> bool;
}

impl IsIntegral for f64 {
    fn fract_is_zero(self) -> bool {
        self.is_finite() && crate::number::trunc(self) == self
    }
}
