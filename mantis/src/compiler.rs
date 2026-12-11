//! Compiles the AST into register bytecode.
//!
//! In a script, register 0 holds the completion value, which is what `eval`
//! returns. In a function, register 0 holds `this`, followed by the parameters.
//! Local variables live in registers. A variable that a nested function may
//! use is kept in a heap box instead, so that closures can share it.

use crate::ast::*;
use crate::bytecode::*;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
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
        fns: Vec::new(),
        pending_name: None,
        imports: program
            .import_bindings
            .iter()
            .map(|(local, module, imported)| (local.clone(), (module.clone(), imported.clone())))
            .collect(),
    };
    // The hidden variables that hold the exports of other modules are read by
    // the functions of the module, so they must be boxed.
    let mut captured = captured_names(&program.body, &[]);
    for (_, module, _) in &program.import_bindings {
        captured.insert(module.clone());
    }
    c.fns.push(FnState::new(true, false, None, captured));
    c.hoist_vars(&program.body)?;
    c.stmt_list(&program.body)?;
    c.emit(Op::Return(0));
    Ok(c.fns.pop().expect("script state").finish(0, false))
}

#[derive(Clone, Copy)]
struct Var {
    reg: Reg,
    boxed: bool,
    is_const: bool,
    /// Declared ahead of its statement so earlier functions can capture it.
    pending: bool,
}

#[derive(Default)]
struct Scope {
    vars: Vec<(String, Var)>,
}

struct LoopCtx {
    labels: Vec<String>,
    is_loop: bool,
    /// A switch statement, which `break` leaves but `continue` skips.
    is_switch: bool,
    /// How many `finally` blocks were active when the loop began.
    finally_depth: usize,
    /// The same for `continue`, which stays inside a loop that closes its iterator.
    continue_depth: usize,
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

/// How a name resolves from the function being compiled.
#[derive(Clone, Copy)]
enum Binding {
    Local(Var),
    Upvalue {
        idx: u16,
        is_const: bool,
    },
    /// A property of the global object, by name constant.
    Global {
        k: u16,
    },
}

struct FnState {
    code: Vec<Op>,
    constants: Vec<Constant>,
    scopes: Vec<Scope>,
    next_reg: u32,
    max_reg: u32,
    loops: Vec<LoopCtx>,
    pending_labels: Vec<String>,
    upvalues: Vec<(String, UpvalueDesc, bool)>,
    functions: Vec<Chunk>,
    /// Names that nested functions mention, so their variables must be boxed.
    captured: BTreeSet<String>,
    is_script: bool,
    is_arrow: bool,
    name: Option<String>,
    /// Jumps taken when an optional chain short circuits, while one is being compiled.
    chain: Option<Vec<usize>>,
    handlers: Vec<Handler>,
    lines: Vec<LineEntry>,
    /// The `finally` blocks that are active around the code being compiled, innermost last.
    finallys: Vec<FinallyCtx>,
    /// Set while compiling a class constructor.
    class_ctx: Option<Rc<ClassCtx>>,
    uses_arguments: bool,
    is_generator: bool,
    is_async: bool,
    /// Set while compiling field initializers, which cannot see the constructor's variables.
    hide_locals: bool,
}

/// What a constructor needs to know about its class.
struct ClassCtx {
    derived: bool,
    fields: Vec<(PropKey, Option<Expr>)>,
}

impl FnState {
    fn new(
        is_script: bool,
        is_arrow: bool,
        name: Option<String>,
        captured: BTreeSet<String>,
    ) -> FnState {
        FnState {
            code: Vec::new(),
            constants: Vec::new(),
            scopes: alloc::vec![Scope::default()],
            next_reg: 1,
            max_reg: 1,
            loops: Vec::new(),
            pending_labels: Vec::new(),
            upvalues: Vec::new(),
            functions: Vec::new(),
            captured,
            is_script,
            is_arrow,
            name,
            chain: None,
            handlers: Vec::new(),
            lines: Vec::new(),
            finallys: Vec::new(),
            class_ctx: None,
            uses_arguments: false,
            is_generator: false,
            is_async: false,
            hide_locals: false,
        }
    }

    fn finish(self, num_params: u16, has_rest: bool) -> Chunk {
        Chunk {
            code: self.code,
            constants: self.constants,
            num_regs: self.max_reg as u16,
            handlers: self.handlers,
            lines: self.lines,
            functions: self.functions,
            upvalues: self.upvalues.into_iter().map(|(_, d, _)| d).collect(),
            num_params,
            has_rest,
            is_arrow: self.is_arrow,
            is_class: self.class_ctx.is_some(),
            uses_arguments: self.uses_arguments,
            is_generator: self.is_generator,
            is_async: self.is_async,
            is_script: self.is_script,
            name: self.name,
        }
    }
}

struct Compiler {
    fns: Vec<FnState>,
    /// The name an anonymous function gets from where it is written, taken by `function_in`.
    pending_name: Option<String>,
    /// Imported names of a module, by local name: the variable that holds the
    /// exports and the exported name.
    imports: BTreeMap<String, (String, String)>,
}

// Name analysis

/// Names mentioned inside function literals nested in `body` or in the parameters.
fn captured_names(body: &[Stmt], params: &[&Pattern]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for s in body {
        walk_stmt(s, &mut out, false);
    }
    for p in params {
        walk_pattern(p, &mut out, false);
    }
    out
}

fn walk_stmts(list: &[Stmt], out: &mut BTreeSet<String>, inside: bool) {
    for s in list {
        walk_stmt(s, out, inside);
    }
}

fn walk_stmt(s: &Stmt, out: &mut BTreeSet<String>, inside: bool) {
    match s {
        Stmt::Empty | Stmt::Break(_) | Stmt::Continue(_) => {}
        Stmt::Expr(e) | Stmt::Throw(e, _) => walk_expr(e, out, inside),
        Stmt::Var(_, decls) => walk_decls(decls, out, inside),
        Stmt::Function(f) => walk_function(f, out),
        Stmt::Class(c) => walk_class(c, out),
        Stmt::Return(e) => {
            if let Some(e) = e {
                walk_expr(e, out, inside)
            }
        }
        Stmt::If(t, c, a) => {
            walk_expr(t, out, inside);
            walk_stmt(c, out, inside);
            if let Some(a) = a {
                walk_stmt(a, out, inside);
            }
        }
        Stmt::Block(b) => walk_stmts(b, out, inside),
        Stmt::For {
            init,
            test,
            update,
            body,
        } => {
            match init {
                Some(ForInit::Var(_, d)) => walk_decls(d, out, inside),
                Some(ForInit::Expr(e)) => walk_expr(e, out, inside),
                None => {}
            }
            if let Some(t) = test {
                walk_expr(t, out, inside);
            }
            if let Some(u) = update {
                walk_expr(u, out, inside);
            }
            walk_stmt(body, out, inside);
        }
        Stmt::ForIn(h, e, b) | Stmt::ForOf(h, e, b) => {
            walk_pattern(&h.target, out, inside);
            walk_expr(e, out, inside);
            walk_stmt(b, out, inside);
        }
        Stmt::While(e, b) => {
            walk_expr(e, out, inside);
            walk_stmt(b, out, inside);
        }
        Stmt::DoWhile(b, e) => {
            walk_stmt(b, out, inside);
            walk_expr(e, out, inside);
        }
        Stmt::Try {
            block,
            param,
            handler,
            finalizer,
        } => {
            walk_stmts(block, out, inside);
            if let Some(p) = param {
                walk_pattern(p, out, inside);
            }
            if let Some(h) = handler {
                walk_stmts(h, out, inside);
            }
            if let Some(f) = finalizer {
                walk_stmts(f, out, inside);
            }
        }
        Stmt::Switch(e, cases) => {
            walk_expr(e, out, inside);
            for c in cases {
                if let Some(t) = &c.test {
                    walk_expr(t, out, inside);
                }
                walk_stmts(&c.body, out, inside);
            }
        }
        Stmt::Labeled(_, b) => walk_stmt(b, out, inside),
    }
}

fn walk_decls(decls: &[Declarator], out: &mut BTreeSet<String>, inside: bool) {
    for d in decls {
        walk_pattern(&d.target, out, inside);
        if let Some(i) = &d.init {
            walk_expr(i, out, inside);
        }
    }
}

fn walk_pattern(p: &Pattern, out: &mut BTreeSet<String>, inside: bool) {
    match p {
        Pattern::Identifier(n) => {
            if inside {
                out.insert(n.clone());
            }
        }
        Pattern::Array { elements, rest } => {
            for e in elements.iter().flatten() {
                walk_pattern(e, out, inside);
            }
            if let Some(r) = rest {
                walk_pattern(r, out, inside);
            }
        }
        Pattern::Object { props, rest } => {
            for (k, v) in props {
                walk_key(k, out, inside);
                walk_pattern(v, out, inside);
            }
            if let Some(r) = rest {
                walk_pattern(r, out, inside);
            }
        }
        Pattern::Default(t, d) => {
            walk_pattern(t, out, inside);
            walk_expr(d, out, inside);
        }
        Pattern::Expr(e) => walk_expr(e, out, inside),
    }
}

fn walk_key(k: &PropKey, out: &mut BTreeSet<String>, inside: bool) {
    if let PropKey::Computed(e) = k {
        walk_expr(e, out, inside);
    }
}

fn walk_function(f: &Function, out: &mut BTreeSet<String>) {
    for p in &f.params {
        walk_pattern(p, out, true);
    }
    if let Some(r) = &f.rest {
        walk_pattern(r, out, true);
    }
    walk_stmts(&f.body, out, true);
}

fn walk_class(c: &Class, out: &mut BTreeSet<String>) {
    if let Some(s) = &c.superclass {
        walk_expr(s, out, true);
    }
    for m in &c.members {
        walk_key(&m.key, out, true);
        if let Some(v) = &m.value {
            walk_expr(v, out, true);
        }
    }
}

fn walk_expr(e: &Expr, out: &mut BTreeSet<String>, inside: bool) {
    match e {
        Expr::Number(_)
        | Expr::BigInt(_)
        | Expr::String(_)
        | Expr::RegExp(..)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::This
        | Expr::Super => {}
        Expr::Ident(n) => {
            if inside {
                out.insert(n.clone());
            }
        }
        Expr::Array(items) => {
            for i in items.iter().flatten() {
                walk_expr(i, out, inside);
            }
        }
        Expr::Object(props) => {
            for p in props {
                walk_key(&p.key, out, inside);
                walk_expr(&p.value, out, inside);
            }
        }
        Expr::Function(f) => walk_function(f, out),
        Expr::Class(c) => walk_class(c, out),
        Expr::Yield(value, _) => {
            if let Some(v) = value {
                walk_expr(v, out, inside);
            }
        }
        Expr::Await(v) => walk_expr(v, out, inside),
        Expr::TemplateObject(..) => {}
        Expr::Template(_, exprs) => {
            for e in exprs {
                walk_expr(e, out, inside);
            }
        }
        Expr::Spread(a) | Expr::Unary(_, a) => walk_expr(a, out, inside),
        Expr::Update { arg, .. } => walk_expr(arg, out, inside),
        Expr::Binary(_, a, b) | Expr::Logical(_, a, b) => {
            walk_expr(a, out, inside);
            walk_expr(b, out, inside);
        }
        Expr::Assign(_, t, v) => {
            walk_pattern(t, out, inside);
            walk_expr(v, out, inside);
        }
        Expr::Conditional(a, b, c) => {
            walk_expr(a, out, inside);
            walk_expr(b, out, inside);
            walk_expr(c, out, inside);
        }
        Expr::Call { callee, args, .. } => {
            walk_expr(callee, out, inside);
            for a in args {
                walk_expr(a, out, inside);
            }
        }
        Expr::New(c, args, _) => {
            walk_expr(c, out, inside);
            for a in args {
                walk_expr(a, out, inside);
            }
        }
        Expr::Member { object, prop, .. } => {
            walk_expr(object, out, inside);
            if let MemberProp::Computed(p) = prop {
                walk_expr(p, out, inside);
            }
        }
        Expr::Sequence(list) => {
            for i in list {
                walk_expr(i, out, inside);
            }
        }
    }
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
            Stmt::ForIn(head, _, body) | Stmt::ForOf(head, _, body) => {
                if head.kind == Some(VarKind::Var) {
                    pattern_names(&head.target, out);
                }
                collect_vars(core::slice::from_ref(body), out);
            }
            Stmt::Switch(_, cases) => {
                for c in cases {
                    collect_vars(&c.body, out);
                }
            }
            Stmt::Try {
                block,
                handler,
                finalizer,
                ..
            } => {
                collect_vars(block, out);
                if let Some(h) = handler {
                    collect_vars(h, out);
                }
                if let Some(f) = finalizer {
                    collect_vars(f, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_decl_names(decls: &[Declarator], out: &mut Vec<String>) {
    for d in decls {
        pattern_names(&d.target, out);
    }
}

/// The names that a binding pattern declares.
fn pattern_names(p: &Pattern, out: &mut Vec<String>) {
    match p {
        Pattern::Identifier(name) => out.push(name.clone()),
        Pattern::Array { elements, rest } => {
            for e in elements.iter().flatten() {
                pattern_names(e, out);
            }
            if let Some(r) = rest {
                pattern_names(r, out);
            }
        }
        Pattern::Object { props, rest } => {
            for (_, p) in props {
                pattern_names(p, out);
            }
            if let Some(r) = rest {
                pattern_names(r, out);
            }
        }
        Pattern::Default(inner, _) => pattern_names(inner, out),
        Pattern::Expr(_) => {}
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
        Expr::Object(_)
        | Expr::Member { .. }
        | Expr::Template(..)
        | Expr::TemplateObject(..)
        | Expr::Yield(..)
        | Expr::Await(..) => true,
        _ => false,
    }
}

/// True when the expression writes its destination only as its very last step,
/// so the destination may also be read while the expression is evaluated.
fn writes_late(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Number(_)
            | Expr::BigInt(_)
            | Expr::String(_)
            | Expr::Bool(_)
            | Expr::Null
            | Expr::Ident(_)
            | Expr::This
            | Expr::Binary(..)
            | Expr::Unary(..)
    )
}

/// A number literal that fits an immediate operand.
fn small_int(e: &Expr) -> Option<i16> {
    match e {
        Expr::Number(n) if is_integral(*n) && n.abs() <= f64::from(i16::MAX) => Some(*n as i16),
        _ => None,
    }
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
        "in" => BinOp::In,
        "instanceof" => BinOp::InstanceOf,
        ">" => BinOp::Gt,
        ">=" => BinOp::Ge,
        _ => return None,
    })
}

/// `f64::fract` and friends need a math library, so integrality is tested by hand.
fn is_integral(n: f64) -> bool {
    n.is_finite() && crate::number::trunc(n) == n
}

impl Compiler {
    fn f(&mut self) -> &mut FnState {
        self.fns.last_mut().expect("function state")
    }

    fn emit(&mut self, op: Op) -> usize {
        let f = self.f();
        f.code.push(op);
        f.code.len() - 1
    }

    /// Notes that the next instruction belongs to the given place in the source.
    fn mark(&mut self, pos: Pos) {
        if pos.line == 0 {
            return;
        }
        let f = self.f();
        let pc = f.code.len() as u32;
        f.lines.push(LineEntry {
            pc,
            line: pos.line,
            column: pos.column,
        });
    }

    fn here(&mut self) -> u32 {
        self.f().code.len() as u32
    }

    fn patch(&mut self, at: usize, target: u32) {
        let f = self.f();
        f.code[at] = match f.code[at] {
            Op::Jump(_) => Op::Jump(target),
            Op::JumpIfFalse(r, _) => Op::JumpIfFalse(r, target),
            Op::JumpIfTrue(r, _) => Op::JumpIfTrue(r, target),
            Op::JumpIfNotNullish(r, _) => Op::JumpIfNotNullish(r, target),
            Op::JumpIfNullish(r, _) => Op::JumpIfNullish(r, target),
            Op::JumpIfNotUndefined(r, _) => Op::JumpIfNotUndefined(r, target),
            Op::IterNext(r, _) => Op::IterNext(r, target),
            Op::JumpUnlessReturning(_) => Op::JumpUnlessReturning(target),
            other => other,
        };
    }

    fn patch_here(&mut self, at: usize) {
        let here = self.here();
        self.patch(at, here);
    }

    fn alloc(&mut self) -> CResult<Reg> {
        let f = self.f();
        if f.next_reg > u16::MAX as u32 {
            return fail("too many registers");
        }
        let reg = f.next_reg as Reg;
        f.next_reg += 1;
        f.max_reg = f.max_reg.max(f.next_reg);
        Ok(reg)
    }

    fn constant(&mut self, c: Constant) -> u32 {
        let f = self.f();
        let existing = f.constants.iter().position(|k| match (k, &c) {
            (Constant::Number(a), Constant::Number(b)) => a.to_bits() == b.to_bits(),
            (Constant::BigInt(a), Constant::BigInt(b)) => a == b,
            (Constant::String(a), Constant::String(b)) | (Constant::Name(a), Constant::Name(b)) => {
                a == b
            }
            _ => false,
        });
        match existing {
            Some(i) => i as u32,
            None => {
                f.constants.push(c);
                (f.constants.len() - 1) as u32
            }
        }
    }

    // Names and bindings

    fn name_const(&mut self, name: &str) -> CResult<u16> {
        let k = self.constant(Constant::Name(name.into()));
        u16::try_from(k).or_else(|_| fail("too many constants"))
    }

    fn is_captured(&mut self, name: &str) -> bool {
        self.f().captured.contains(name)
    }

    /// Declares a variable in the current scope, boxing it when needed.
    /// The value must already be in `reg` when `wrap` is true.
    fn declare(&mut self, name: &str, reg: Reg, is_const: bool, wrap: bool) -> CResult<()> {
        let boxed = self.is_captured(name);
        let scope = self.f().scopes.last_mut().expect("scope");
        if scope.vars.iter().any(|(n, _)| n == name) {
            return fail("identifier already declared");
        }
        scope.vars.push((
            name.into(),
            Var {
                reg,
                boxed,
                is_const,
                pending: false,
            },
        ));
        if boxed && wrap {
            self.emit(Op::BoxWrap(reg));
        }
        Ok(())
    }

    /// Overrides the boxed flag of a variable of the outermost scope.
    fn set_boxed(&mut self, name: &str, boxed: bool) {
        if let Some((_, v)) = self.f().scopes[0].vars.iter_mut().find(|(n, _)| n == name) {
            v.boxed = boxed;
        }
    }

    fn resolve(&mut self, name: &str) -> CResult<Option<Binding>> {
        let top = self.fns.len() - 1;
        self.resolve_at(top, name)
    }

    fn resolve_at(&mut self, level: usize, name: &str) -> CResult<Option<Binding>> {
        let f = &self.fns[level];
        if !f.hide_locals {
            if let Some((_, v)) = f
                .scopes
                .iter()
                .rev()
                .flat_map(|s| s.vars.iter().rev())
                .find(|(n, _)| n == name)
            {
                return Ok(Some(Binding::Local(*v)));
            }
        }
        if let Some(i) = f.upvalues.iter().position(|(n, _, _)| n == name) {
            return Ok(Some(Binding::Upvalue {
                idx: i as u16,
                is_const: f.upvalues[i].2,
            }));
        }
        if level == 0 {
            return Ok(None);
        }
        let (desc, is_const) = match self.resolve_at(level - 1, name)? {
            None => return Ok(None),
            Some(Binding::Local(v)) => {
                if !v.boxed {
                    return fail("captured variable is not boxed");
                }
                (UpvalueDesc::Local(v.reg), v.is_const)
            }
            Some(Binding::Upvalue { idx, is_const }) => (UpvalueDesc::Upvalue(idx), is_const),
            Some(Binding::Global { .. }) => return Ok(None),
        };
        let f = &mut self.fns[level];
        f.upvalues.push((name.into(), desc, is_const));
        Ok(Some(Binding::Upvalue {
            idx: (f.upvalues.len() - 1) as u16,
            is_const,
        }))
    }

    fn read_binding(&mut self, b: Binding, dst: Reg) {
        match b {
            Binding::Local(v) if !v.boxed => {
                if v.reg != dst {
                    self.emit(Op::Move(dst, v.reg));
                }
            }
            Binding::Local(v) => {
                self.emit(Op::BoxGet(dst, v.reg));
            }
            Binding::Upvalue { idx, .. } => {
                self.emit(Op::GetUpvalue(dst, idx));
            }
            Binding::Global { k } => {
                self.emit(Op::GetGlobal(dst, k));
            }
        }
    }

    fn write_binding(&mut self, b: Binding, src: Reg) {
        match b {
            Binding::Local(v) if !v.boxed => {
                if v.reg != src {
                    self.emit(Op::Move(v.reg, src));
                }
            }
            Binding::Local(v) => {
                self.emit(Op::BoxSet(v.reg, src));
            }
            Binding::Upvalue { idx, .. } => {
                self.emit(Op::SetUpvalue(idx, src));
            }
            Binding::Global { k } => {
                self.emit(Op::SetGlobal(k, src));
            }
        }
    }

    /// Resolves an assignment target, rejecting constants and unknown names.
    fn write_target(&mut self, name: &str) -> CResult<Binding> {
        match self.resolve(name)? {
            None if self.imports.contains_key(name) => fail("assignment to an imported binding"),
            None => Ok(Binding::Global {
                k: self.name_const(name)?,
            }),
            Some(b @ Binding::Local(Var { is_const, .. }))
            | Some(b @ Binding::Upvalue { is_const, .. }) => {
                if is_const {
                    fail("assignment to a constant")
                } else {
                    Ok(b)
                }
            }
            Some(b) => Ok(b),
        }
    }

    fn push_scope(&mut self) -> u32 {
        let f = self.f();
        f.scopes.push(Scope::default());
        f.next_reg
    }

    fn pop_scope(&mut self, mark: u32) {
        let f = self.f();
        f.scopes.pop();
        f.next_reg = mark;
    }

    // Statements

    /// Declares the hoisted `var` names of a function or script body.
    fn hoist_vars(&mut self, body: &[Stmt]) -> CResult<()> {
        let mut names = Vec::new();
        collect_vars(body, &mut names);
        for name in names {
            let exists = self.f().scopes[0].vars.iter().any(|(n, _)| *n == name);
            if !exists {
                let reg = self.alloc()?;
                self.declare(&name, reg, false, true)?;
            }
        }
        Ok(())
    }

    /// Compiles a statement list, creating its function declarations first.
    fn stmt_list(&mut self, body: &[Stmt]) -> CResult<()> {
        // A class declaration is a `let` binding holding a class expression.
        if body
            .iter()
            .any(|s| matches!(s, Stmt::Class(c) if c.name.is_some()))
        {
            let converted: Vec<Stmt> = body
                .iter()
                .map(|s| match s {
                    Stmt::Class(c) if c.name.is_some() => Stmt::Var(
                        VarKind::Let,
                        alloc::vec![Declarator {
                            target: Pattern::Identifier(c.name.clone().unwrap_or_default()),
                            init: Some(Expr::Class(c.clone())),
                        }],
                    ),
                    other => other.clone(),
                })
                .collect();
            return self.stmt_list(&converted);
        }
        // Declare let and const names first, so functions compiled below can capture them.
        for s in body {
            let Stmt::Var(kind @ (VarKind::Let | VarKind::Const), decls) = s else {
                continue;
            };
            for d in decls {
                let mut names = Vec::new();
                pattern_names(&d.target, &mut names);
                for name in &names {
                    let reg = self.alloc()?;
                    self.declare(name, reg, *kind == VarKind::Const, true)?;
                    if let Some((_, v)) =
                        self.f().scopes.last_mut().and_then(|sc| sc.vars.last_mut())
                    {
                        v.pending = true;
                    }
                }
            }
        }
        let mut pending = Vec::new();
        for s in body {
            let Stmt::Function(func) = s else { continue };
            let Some(name) = &func.name else {
                return fail("function name expected");
            };
            let existing = self
                .f()
                .scopes
                .last()
                .and_then(|sc| sc.vars.iter().find(|(n, _)| n == name))
                .map(|(_, v)| *v);
            let var = match existing {
                Some(v) => v,
                None => {
                    let reg = self.alloc()?;
                    self.declare(name, reg, false, true)?;
                    self.f().scopes.last().unwrap().vars.last().unwrap().1
                }
            };
            pending.push((func, var));
        }
        for (func, var) in pending {
            let index = self.function(func, false)?;
            let mark = self.f().next_reg;
            let t = self.alloc()?;
            self.emit(Op::Closure(t, index));
            self.write_binding(Binding::Local(var), t);
            self.f().next_reg = mark;
        }
        for s in body {
            if !matches!(s, Stmt::Function(_)) {
                self.stmt(s)?;
            }
        }
        Ok(())
    }

    fn stmt(&mut self, stmt: &Stmt) -> CResult<()> {
        let mark = self.f().next_reg;
        let result = self.stmt_inner(stmt);
        if !matches!(stmt, Stmt::Var(..)) {
            self.f().next_reg = mark;
        }
        result
    }

    fn stmt_inner(&mut self, stmt: &Stmt) -> CResult<()> {
        match stmt {
            Stmt::Empty | Stmt::Function(_) => Ok(()),
            Stmt::Expr(e) => {
                // Only a script keeps the value of its last expression, in register 0.
                // In a function register 0 holds `this`.
                if self.f().is_script {
                    self.expr_to(e, 0)
                } else {
                    let t = self.alloc()?;
                    self.expr_discard(e, t)
                }
            }
            Stmt::Var(kind, decls) => self.var_decl(*kind, decls),
            Stmt::Block(body) => {
                let mark = self.push_scope();
                let result = self.stmt_list(body);
                self.pop_scope(mark);
                result
            }
            Stmt::Return(value) => {
                if self.f().is_script {
                    return fail("return outside of a function");
                }
                match value {
                    Some(e) => {
                        let r = self.expr(e)?;
                        if self.f().is_async && self.f().is_generator {
                            // An async generator awaits the value it returns.
                            let at = self.alloc()?;
                            self.emit(Op::Move(at, r));
                            self.emit(Op::Yield(at, at));
                            self.jump_out(JumpAction::Return(at));
                        } else {
                            self.jump_out(JumpAction::Return(r));
                        }
                    }
                    None => self.jump_out(JumpAction::ReturnUndefined),
                }
                Ok(())
            }
            Stmt::If(test, cons, alt) => {
                let to_else = self.jump_if_false(test)?;
                self.stmt(cons)?;
                match alt {
                    Some(alt) => {
                        let to_end = self.emit(Op::Jump(0));
                        self.patch_here(to_else);
                        self.stmt(alt)?;
                        self.patch_here(to_end);
                    }
                    None => self.patch_here(to_else),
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
            Stmt::Break(label) => match self.find_ctx(label.as_deref(), false) {
                Some(i) => {
                    self.jump_out(JumpAction::Break(i));
                    Ok(())
                }
                None => fail("break outside of a loop or label"),
            },
            Stmt::Continue(label) => match self.find_ctx(label.as_deref(), true) {
                Some(i) => {
                    self.jump_out(JumpAction::Continue(i));
                    Ok(())
                }
                None => fail("continue outside of a loop"),
            },
            Stmt::Throw(e, pos) => {
                let r = self.expr(e)?;
                self.mark(*pos);
                self.emit(Op::Throw(r));
                Ok(())
            }
            Stmt::Try {
                block,
                param,
                handler,
                finalizer,
            } => self.try_statement(block, param, handler, finalizer),
            Stmt::Switch(disc, cases) => self.switch(disc, cases),
            Stmt::ForOf(head, right, body) => self.for_each(head, right, body, false),
            Stmt::ForIn(head, right, body) => self.for_each(head, right, body, true),
            Stmt::Labeled(label, body) => {
                self.f().pending_labels.push(label.clone());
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

    /// Leaves the current code for a return, break or continue, running every
    /// `finally` block in between.
    fn jump_out(&mut self, action: JumpAction) {
        let limit = match action {
            JumpAction::Break(i) => self.f().loops[i].finally_depth,
            JumpAction::Continue(i) => self.f().loops[i].continue_depth,
            _ => 0,
        };
        let depth = self.f().finallys.len();
        if depth > limit {
            let ctx = &mut self.fns.last_mut().expect("function state").finallys[depth - 1];
            let code = ctx.actions.len() as i32 + 2;
            let (kind_reg, value_reg) = (ctx.kind_reg, ctx.value_reg);
            ctx.actions.push((code, action));
            match action {
                JumpAction::Return(r) => {
                    self.emit(Op::Move(value_reg, r));
                }
                JumpAction::ReturnUndefined => {
                    self.emit(Op::LoadUndefined(value_reg));
                }
                _ => {}
            }
            self.emit(Op::LoadInt(kind_reg, code));
            let at = self.emit(Op::Jump(0));
            self.fns.last_mut().expect("function state").finallys[depth - 1]
                .entries
                .push(at);
            return;
        }
        match action {
            JumpAction::Return(r) => {
                self.emit(Op::Return(r));
            }
            JumpAction::ReturnUndefined => {
                self.emit(Op::ReturnUndefined);
            }
            JumpAction::Break(i) => {
                let at = self.emit(Op::Jump(0));
                self.f().loops[i].breaks.push(at);
            }
            JumpAction::Continue(i) => {
                let at = self.emit(Op::Jump(0));
                self.f().loops[i].continues.push(at);
            }
        }
    }

    fn block_scope(&mut self, body: &[Stmt]) -> CResult<()> {
        let mark = self.push_scope();
        let result = self.stmt_list(body);
        self.pop_scope(mark);
        result
    }

    /// Binds the parts of a caught exception held in `reg` to a catch parameter pattern.
    fn pending_catch_pattern(&mut self, pattern: &Pattern, reg: Reg) -> CResult<()> {
        self.bind_pattern(pattern, reg, Some(VarKind::Let))
    }

    fn try_statement(
        &mut self,
        block: &[Stmt],
        param: &Option<Pattern>,
        handler: &Option<Vec<Stmt>>,
        finalizer: &Option<Vec<Stmt>>,
    ) -> CResult<()> {
        let has_finally = finalizer.is_some();
        // Registers for the pending completion of a finally block.
        let (kind_reg, value_reg) = if has_finally {
            let k = self.alloc()?;
            let v = self.alloc()?;
            self.emit(Op::LoadInt(k, 0));
            (k, v)
        } else {
            (0, 0)
        };
        if has_finally {
            self.f().finallys.push(FinallyCtx {
                kind_reg,
                value_reg,
                entries: Vec::new(),
                actions: Vec::new(),
            });
        }
        let try_start = self.here();
        self.block_scope(block)?;
        let try_end = self.here();
        let mut to_after = alloc::vec![self.emit(Op::Jump(0))];
        if let Some(body) = handler {
            let target = self.here();
            let mark = self.push_scope();
            let reg = match param {
                Some(Pattern::Identifier(name)) => {
                    let reg = self.alloc()?;
                    self.declare(name, reg, false, true)?;
                    reg
                }
                Some(pattern) => {
                    let reg = self.alloc()?;
                    // The handler stores the exception in `reg` before the pattern runs.
                    self.pending_catch_pattern(pattern, reg)?;
                    reg
                }
                None => NO_REG,
            };
            let result = self.stmt_list(body);
            self.pop_scope(mark);
            result?;
            to_after.push(self.emit(Op::Jump(0)));
            self.f().handlers.push(Handler {
                start: try_start,
                end: try_end,
                target,
                reg,
            });
        }
        let covered_end = self.here();
        let Some(finalizer) = finalizer else {
            for at in to_after {
                self.patch_here(at);
            }
            return Ok(());
        };
        // An exception that nothing caught parks itself and runs the finally block.
        let entry = self.here();
        self.f().handlers.push(Handler {
            start: try_start,
            end: covered_end,
            target: entry,
            reg: value_reg,
        });
        self.emit(Op::LoadInt(kind_reg, 1));
        let finally_start = self.here();
        for at in to_after {
            self.patch(at, finally_start);
        }
        let ctx = self.f().finallys.pop().expect("finally context");
        for at in ctx.entries {
            self.patch(at, finally_start);
        }
        self.block_scope(finalizer)?;
        // After the block, carry on with whatever was pending.
        let one = self.alloc()?;
        let cmp = self.alloc()?;
        self.emit(Op::LoadInt(one, 1));
        self.emit(Op::Binary(BinOp::StrictEq, cmp, kind_reg, one));
        let skip = self.emit(Op::JumpIfFalse(cmp, 0));
        self.emit(Op::Throw(value_reg));
        self.patch_here(skip);
        for (code, action) in ctx.actions {
            let c = self.alloc()?;
            self.emit(Op::LoadInt(c, code));
            self.emit(Op::Binary(BinOp::StrictEq, cmp, kind_reg, c));
            let skip = self.emit(Op::JumpIfFalse(cmp, 0));
            let action = match action {
                JumpAction::Return(_) => JumpAction::Return(value_reg),
                other => other,
            };
            self.jump_out(action);
            self.patch_here(skip);
        }
        Ok(())
    }

    fn begin_loop(&mut self, is_loop: bool) {
        let f = self.f();
        let labels = core::mem::take(&mut f.pending_labels);
        let finally_depth = f.finallys.len();
        f.loops.push(LoopCtx {
            labels,
            is_loop,
            is_switch: false,
            finally_depth,
            continue_depth: finally_depth,
            breaks: Vec::new(),
            continues: Vec::new(),
        });
    }

    /// A `for of` or `for in` loop. A `for of` loop closes its iterator when it
    /// is left early, through a `finally` context of its own.
    fn for_each(&mut self, head: &ForHead, right: &Expr, body: &Stmt, keys: bool) -> CResult<()> {
        self.begin_loop(true);
        let it = self.alloc()?;
        self.alloc()?;
        self.alloc()?;
        let is_await = head.is_await;
        if is_await {
            if !self.f().is_async {
                return fail("for await outside of an async function");
            }
            // One more register tells whether the source is a real async iterator.
            self.alloc()?;
        }
        self.expr_to(right, it)?;
        if keys {
            self.emit(Op::ForInKeys(it, it));
        }
        self.emit(if is_await {
            Op::AsyncIterStart(it)
        } else {
            Op::IterStart(it)
        });
        let (kind_reg, value_reg) = (self.alloc()?, self.alloc()?);
        if !keys {
            self.f().finallys.push(FinallyCtx {
                kind_reg,
                value_reg,
                entries: Vec::new(),
                actions: Vec::new(),
            });
            let depth = self.f().finallys.len();
            self.f().loops.last_mut().expect("loop").continue_depth = depth;
        }
        let start = self.here();
        let exit = if is_await {
            let io = self.alloc()?;
            self.emit(Op::AsyncIterCall(it, io));
            self.emit(Op::Yield(io, io));
            self.emit(Op::AsyncIterResult(it, io));
            let exit = self.emit(Op::JumpIfTrue(io, 0));
            // A plain iterator hands out values that still have to be awaited.
            let skip = self.emit(Op::JumpIfTrue(it + 3, 0));
            self.emit(Op::Yield(it + 2, it + 2));
            self.patch_here(skip);
            exit
        } else {
            self.emit(Op::IterNext(it, 0))
        };
        let try_start = self.here();
        let mark = self.push_scope();
        // A fresh binding for every iteration, so closures capture each one.
        let result = self
            .bind_pattern(&head.target, it + 2, head.kind)
            .and_then(|()| self.stmt(body));
        self.pop_scope(mark);
        result?;
        self.emit(Op::Jump(start));
        if !keys {
            self.close_on_exit(it, kind_reg, value_reg, try_start)?;
        }
        let end = self.here();
        self.patch(exit, end);
        self.end_loop(start, end);
        Ok(())
    }

    /// The code that runs when a `for of` loop is left by an exception, a break,
    /// a return or a jump to an outer loop: it closes the iterator first.
    fn close_on_exit(
        &mut self,
        it: Reg,
        kind_reg: Reg,
        value_reg: Reg,
        try_start: u32,
    ) -> CResult<()> {
        let entry = self.here();
        self.f().handlers.push(Handler {
            start: try_start,
            end: entry,
            target: entry,
            reg: value_reg,
        });
        self.emit(Op::LoadInt(kind_reg, 1));
        let ctx = self.f().finallys.pop().expect("finally context");
        let close_start = self.here();
        for at in ctx.entries {
            self.patch(at, close_start);
        }
        let one = self.alloc()?;
        let cmp = self.alloc()?;
        self.emit(Op::LoadInt(one, 1));
        self.emit(Op::Binary(BinOp::StrictEq, cmp, kind_reg, one));
        let skip = self.emit(Op::JumpIfFalse(cmp, 0));
        self.emit(Op::IterClose(it, true));
        self.emit(Op::Throw(value_reg));
        self.patch_here(skip);
        self.emit(Op::IterClose(it, false));
        for (code, action) in ctx.actions {
            let c = self.alloc()?;
            self.emit(Op::LoadInt(c, code));
            self.emit(Op::Binary(BinOp::StrictEq, cmp, kind_reg, c));
            let skip = self.emit(Op::JumpIfFalse(cmp, 0));
            let action = match action {
                JumpAction::Return(_) => JumpAction::Return(value_reg),
                other => other,
            };
            self.jump_out(action);
            self.patch_here(skip);
        }
        Ok(())
    }

    /// Binds or assigns the parts of the value in `src` to a pattern. With a
    /// declaration kind the names are declared, without one they are assigned.
    fn bind_pattern(&mut self, p: &Pattern, src: Reg, kind: Option<VarKind>) -> CResult<()> {
        let mark = self.f().next_reg;
        let result = self.bind_pattern_inner(p, src, kind);
        // Newly declared variables keep their registers until the scope ends.
        if !matches!(kind, Some(VarKind::Let | VarKind::Const)) {
            self.f().next_reg = mark;
        }
        result
    }

    fn bind_pattern_inner(&mut self, p: &Pattern, src: Reg, kind: Option<VarKind>) -> CResult<()> {
        match p {
            Pattern::Identifier(name) => match kind {
                None | Some(VarKind::Var) => {
                    let binding = if kind.is_none() {
                        self.write_target(name)?
                    } else {
                        match self.resolve(name)? {
                            Some(b) => b,
                            None => return fail("internal: hoisted variable missing"),
                        }
                    };
                    self.write_binding(binding, src);
                }
                Some(kind) => {
                    let ahead = self
                        .f()
                        .scopes
                        .last_mut()
                        .and_then(|sc| {
                            sc.vars
                                .iter_mut()
                                .rev()
                                .find(|(n, v)| n == name && v.pending)
                        })
                        .map(|(_, v)| {
                            v.pending = false;
                            *v
                        });
                    match ahead {
                        Some(var) => self.write_binding(Binding::Local(var), src),
                        None => {
                            // Not stored in the argument register: a register of its own.
                            let reg = self.alloc()?;
                            self.emit(Op::Move(reg, src));
                            self.declare(name, reg, kind == VarKind::Const, false)?;
                            if self.is_captured(name) {
                                self.emit(Op::BoxWrap(reg));
                            }
                        }
                    }
                }
            },
            Pattern::Expr(e) => {
                let target = self.target_of_expr(e)?;
                self.put_target(target, src);
            }
            Pattern::Default(inner, default) => {
                let t = self.alloc()?;
                self.emit(Op::Move(t, src));
                let skip = self.emit(Op::JumpIfNotUndefined(t, 0));
                self.expr_to(default, t)?;
                self.patch_here(skip);
                self.bind_pattern(inner, t, kind)?;
            }
            Pattern::Array { elements, rest } => {
                let it = self.alloc()?;
                self.alloc()?;
                self.alloc()?;
                self.emit(Op::Move(it, src));
                self.emit(Op::IterStart(it));
                let exc = self.alloc()?;
                // Binding an element can throw, in a default value or a nested
                // pattern. The iterator is then closed before the error goes on.
                let mut guarded = Vec::new();
                for element in elements {
                    self.emit(Op::IterStep(it));
                    if let Some(e) = element {
                        let from = self.here();
                        self.bind_pattern(e, it + 2, kind)?;
                        let to = self.here();
                        if to > from {
                            guarded.push((from, to));
                        }
                    }
                }
                if rest.is_none() {
                    self.emit(Op::IterClose(it, false));
                }
                if let Some(rest) = rest {
                    let array = self.alloc()?;
                    self.emit(Op::NewArray(array));
                    let again = self.here();
                    let done = self.emit(Op::IterNext(it, 0));
                    self.emit(Op::ArrayPush(array, it + 2));
                    self.emit(Op::Jump(again));
                    self.patch_here(done);
                    self.bind_pattern(rest, array, kind)?;
                }
                if !guarded.is_empty() {
                    let over = self.emit(Op::Jump(0));
                    let target = self.here();
                    self.emit(Op::IterClose(it, true));
                    self.emit(Op::Throw(exc));
                    self.patch_here(over);
                    for (start, end) in guarded {
                        self.f().handlers.push(Handler {
                            start,
                            end,
                            target,
                            reg: exc,
                        });
                    }
                }
            }
            Pattern::Object { props, rest } => {
                let mut used = Vec::new();
                for (key, pattern) in props {
                    let v = self.alloc()?;
                    let kr = self.alloc()?;
                    match key {
                        PropKey::Computed(c) => {
                            self.expr_to(c, kr)?;
                        }
                        other => {
                            let k = self.constant(Constant::Name(static_key(other)));
                            self.emit(Op::LoadConst(kr, k));
                        }
                    }
                    self.emit(Op::GetElem(v, src, kr));
                    used.push(kr);
                    self.bind_pattern(pattern, v, kind)?;
                }
                if let Some(rest) = rest {
                    let object = self.alloc()?;
                    self.emit(Op::NewObject(object));
                    self.emit(Op::CopyProps(object, src));
                    let scratch = self.alloc()?;
                    for kr in used {
                        self.emit(Op::Delete(scratch, object, kr));
                    }
                    self.bind_pattern(rest, object, kind)?;
                }
            }
        }
        Ok(())
    }

    fn switch(&mut self, disc: &Expr, cases: &[SwitchCase]) -> CResult<()> {
        self.begin_loop(false);
        if let Some(ctx) = self.f().loops.last_mut() {
            ctx.is_switch = true;
        }
        let d = self.alloc()?;
        self.expr_to(disc, d)?;
        let mut hits = Vec::new();
        for (i, case) in cases.iter().enumerate() {
            if let Some(test) = &case.test {
                let mark = self.f().next_reg;
                let t = self.alloc()?;
                self.expr_to(test, t)?;
                self.emit(Op::Binary(BinOp::StrictEq, t, d, t));
                hits.push((i, self.emit(Op::JumpIfTrue(t, 0))));
                self.f().next_reg = mark;
            }
        }
        let no_match = self.emit(Op::Jump(0));
        let mut starts = Vec::new();
        for case in cases {
            starts.push(self.here());
            let mark = self.push_scope();
            let result = self.stmt_list(&case.body);
            self.pop_scope(mark);
            result?;
        }
        let end = self.here();
        for (i, at) in hits {
            self.patch(at, starts[i]);
        }
        let default = cases.iter().position(|c| c.test.is_none());
        self.patch(no_match, default.map_or(end, |i| starts[i]));
        self.end_loop(end, end);
        Ok(())
    }

    fn end_loop(&mut self, continue_target: u32, break_target: u32) {
        let ctx = self.f().loops.pop().expect("loop context");
        for at in ctx.breaks {
            self.patch(at, break_target);
        }
        for at in ctx.continues {
            self.patch(at, continue_target);
        }
    }

    fn find_ctx(&mut self, label: Option<&str>, need_loop: bool) -> Option<usize> {
        self.f().loops.iter().rposition(|ctx| match label {
            Some(l) => ctx.labels.iter().any(|x| x == l) && (!need_loop || ctx.is_loop),
            None => ctx.is_loop || (!need_loop && ctx.is_switch),
        })
    }

    fn jump_if_false(&mut self, test: &Expr) -> CResult<usize> {
        let mark = self.f().next_reg;
        let t = self.expr(test)?;
        self.f().next_reg = mark;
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
        let labels = core::mem::take(&mut self.f().pending_labels);
        let result = self.for_loop_inner(init, test, update, body, labels);
        self.pop_scope(outer);
        result
    }

    fn for_loop_inner(
        &mut self,
        init: &Option<ForInit>,
        test: &Option<Expr>,
        update: &Option<Expr>,
        body: &Stmt,
        labels: Vec<String>,
    ) -> CResult<()> {
        match init {
            Some(ForInit::Var(kind, decls)) => self.var_decl(*kind, decls)?,
            Some(ForInit::Expr(e)) => {
                let mark = self.f().next_reg;
                let t = self.alloc()?;
                self.expr_to(e, t)?;
                self.f().next_reg = mark;
            }
            None => {}
        }
        // Boxed loop variables get a fresh box on every iteration, so closures keep their own copy.
        let per_iteration: Vec<Reg> = self
            .f()
            .scopes
            .last()
            .map(|s| {
                s.vars
                    .iter()
                    .filter(|(_, v)| v.boxed && !v.is_const)
                    .map(|(_, v)| v.reg)
                    .collect()
            })
            .unwrap_or_default();
        self.f().pending_labels = labels;
        self.begin_loop(true);
        let start = self.here();
        let exit = match test {
            Some(t) => Some(self.jump_if_false(t)?),
            None => None,
        };
        self.stmt(body)?;
        let cont = self.here();
        for reg in per_iteration {
            self.emit(Op::RefreshBox(reg));
        }
        if let Some(u) = update {
            let mark = self.f().next_reg;
            let t = self.alloc()?;
            self.expr_discard(u, t)?;
            self.f().next_reg = mark;
        }
        self.emit(Op::Jump(start));
        let end = self.here();
        if let Some(exit) = exit {
            self.patch(exit, end);
        }
        self.end_loop(cont, end);
        Ok(())
    }

    /// Remembers the name that an anonymous function written as `e` receives from its context.
    fn infer_name(&mut self, name: &str, e: &Expr) {
        if matches!(e, Expr::Function(f) if f.name.is_none()) {
            self.pending_name = Some(name.into());
        }
    }

    fn var_decl(&mut self, kind: VarKind, decls: &[Declarator]) -> CResult<()> {
        for d in decls {
            if let (Pattern::Identifier(n), Some(init)) = (&d.target, &d.init) {
                self.infer_name(n, init);
            }
            let Pattern::Identifier(name) = &d.target else {
                let Some(init) = &d.init else {
                    return fail("destructuring needs an initializer");
                };
                let mark = self.f().next_reg;
                let t = self.alloc()?;
                self.expr_to(init, t)?;
                self.bind_pattern(&d.target, t, Some(kind))?;
                if kind == VarKind::Var {
                    self.f().next_reg = mark;
                }
                continue;
            };
            match kind {
                VarKind::Var => {
                    if let Some(init) = &d.init {
                        let Some(binding) = self.resolve(name)? else {
                            return fail("internal: hoisted variable missing");
                        };
                        let mark = self.f().next_reg;
                        let t = self.alloc()?;
                        self.expr_to(init, t)?;
                        self.write_binding(binding, t);
                        self.f().next_reg = mark;
                    }
                }
                VarKind::Let | VarKind::Const => {
                    if kind == VarKind::Const && d.init.is_none() {
                        return fail("const needs an initializer");
                    }
                    let ahead = self
                        .f()
                        .scopes
                        .last_mut()
                        .and_then(|sc| {
                            sc.vars
                                .iter_mut()
                                .rev()
                                .find(|(n, v)| n == name && v.pending)
                        })
                        .map(|(_, v)| {
                            v.pending = false;
                            *v
                        });
                    if let Some(var) = ahead {
                        let mark = self.f().next_reg;
                        match (&d.init, var.boxed) {
                            (Some(init), false) => self.expr_to(init, var.reg)?,
                            (init, _) => {
                                let t = self.alloc()?;
                                match init {
                                    Some(init) => self.expr_to(init, t)?,
                                    None => {
                                        self.emit(Op::LoadUndefined(t));
                                    }
                                }
                                self.write_binding(Binding::Local(var), t);
                            }
                        }
                        self.f().next_reg = mark;
                        continue;
                    }
                    let reg = self.alloc()?;
                    let mark = self.f().next_reg;
                    match &d.init {
                        Some(init) => self.expr_to(init, reg)?,
                        None => {
                            self.emit(Op::LoadUndefined(reg));
                        }
                    }
                    self.f().next_reg = mark;
                    self.declare(name, reg, kind == VarKind::Const, true)?;
                }
            }
        }
        Ok(())
    }

    // Functions

    /// Compiles a function and returns its index in the current function table.
    fn function(&mut self, func: &Function, is_expression: bool) -> CResult<u32> {
        self.function_in(func, is_expression, None)
    }

    fn function_in(
        &mut self,
        func: &Function,
        is_expression: bool,
        class_ctx: Option<Rc<ClassCtx>>,
    ) -> CResult<u32> {
        let mut param_patterns: Vec<&Pattern> = func.params.iter().collect();
        if let Some(r) = &func.rest {
            param_patterns.push(r);
        }
        let captured = captured_names(&func.body, &param_patterns);
        let name = func.name.clone().or_else(|| self.pending_name.take());
        self.fns
            .push(FnState::new(false, func.is_arrow, name, captured));
        self.f().class_ctx = class_ctx;
        self.f().is_generator = func.is_generator;
        self.f().is_async = func.is_async;
        let result = self.function_body(func, is_expression);
        let state = self.fns.pop().expect("function state");
        result?;
        let chunk = state.finish(func.params.len() as u16, func.rest.is_some());
        let parent = self.f();
        parent.functions.push(chunk);
        Ok((parent.functions.len() - 1) as u32)
    }

    fn function_body(&mut self, func: &Function, is_expression: bool) -> CResult<()> {
        // Parameters occupy the registers right after `this`.
        let mut params: Vec<(String, Reg)> = Vec::new();
        // Destructured parameters: the argument register and the pattern to unpack.
        let mut unpack: Vec<(Reg, &Pattern)> = Vec::new();
        for p in &func.params {
            let inner = match p {
                Pattern::Default(t, _) => &**t,
                other => other,
            };
            let reg = self.alloc()?;
            match inner {
                Pattern::Identifier(name) => {
                    self.declare(name, reg, false, false)?;
                    self.set_boxed(name, false);
                    params.push((name.clone(), reg));
                }
                Pattern::Array { .. } | Pattern::Object { .. } => unpack.push((reg, inner)),
                _ => return unsupported(),
            }
        }
        if let Some(rest) = &func.rest {
            let Pattern::Identifier(name) = rest else {
                return unsupported();
            };
            let reg = self.alloc()?;
            self.declare(name, reg, false, false)?;
            self.set_boxed(name, false);
            params.push((name.clone(), reg));
        }
        if !func.is_arrow && !self.f().is_script {
            let mut names = BTreeSet::new();
            walk_stmts(&func.body, &mut names, true);
            for p in &func.params {
                walk_pattern(p, &mut names, true);
            }
            if names.contains("arguments") && !params.iter().any(|(n, _)| n == "arguments") {
                let reg = self.alloc()?;
                self.declare("arguments", reg, false, false)?;
                self.set_boxed("arguments", false);
                params.push(("arguments".into(), reg));
                self.f().uses_arguments = true;
            }
        }
        for (i, p) in func.params.iter().enumerate() {
            if let Pattern::Default(_, default) = p {
                let reg = 1 + i as Reg;
                let skip = self.emit(Op::JumpIfNotUndefined(reg, 0));
                let mark = self.f().next_reg;
                let t = self.alloc()?;
                self.expr_to(default, t)?;
                self.emit(Op::Move(reg, t));
                self.f().next_reg = mark;
                self.patch_here(skip);
            }
        }
        for (reg, pattern) in unpack {
            self.bind_pattern(pattern, reg, Some(VarKind::Let))?;
        }
        for (name, reg) in &params {
            if self.is_captured(name) {
                self.emit(Op::BoxWrap(*reg));
                self.set_boxed(name, true);
            }
        }
        if let (true, Some(name)) = (is_expression && !func.is_arrow, &func.name) {
            if !params.iter().any(|(n, _)| n == name) {
                let reg = self.alloc()?;
                self.emit(Op::LoadCallee(reg));
                self.declare(name, reg, false, true)?;
            }
        }
        if func.is_generator || func.is_async {
            let g = self.alloc()?;
            self.emit(match (func.is_async, func.is_generator) {
                (true, true) => Op::AsyncGeneratorStart(g),
                (true, false) => Op::AsyncStart(g),
                _ => Op::GeneratorStart(g),
            });
            self.emit(Op::Return(g));
        }
        if let Some(ctx) = self.f().class_ctx.clone() {
            if !ctx.derived {
                self.field_inits(&ctx)?;
            }
        }
        self.hoist_vars(&func.body)?;
        self.stmt_list(&func.body)?;
        self.emit(Op::ReturnUndefined);
        Ok(())
    }

    // Expressions

    /// Evaluates `value` into `target`, which may be a variable that `value` reads.
    fn assign_value(&mut self, value: &Expr, target: Reg) -> CResult<()> {
        if writes_late(value) {
            self.expr_to(value, target)
        } else {
            let mark = self.f().next_reg;
            let t = self.alloc()?;
            self.expr_to(value, t)?;
            self.emit(Op::Move(target, t));
            self.f().next_reg = mark;
            Ok(())
        }
    }

    /// Evaluates into some register, reusing a variable's register when possible.
    fn expr(&mut self, e: &Expr) -> CResult<Reg> {
        if let Expr::Ident(name) = e {
            if let Some(Binding::Local(v)) = self.resolve(name)? {
                if !v.boxed {
                    return Ok(v.reg);
                }
            }
        }
        let t = self.alloc()?;
        self.expr_to(e, t)?;
        Ok(t)
    }

    fn load_number(&mut self, dst: Reg, n: f64) {
        if is_integral(n)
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
        let mark = self.f().next_reg;
        let result = self.expr_to_inner(e, dst);
        self.f().next_reg = mark;
        result
    }

    fn expr_to_inner(&mut self, e: &Expr, dst: Reg) -> CResult<()> {
        match e {
            Expr::Number(n) => self.load_number(dst, *n),
            Expr::BigInt(digits) => {
                let k = self.constant(Constant::BigInt(digits.clone()));
                self.emit(Op::LoadConst(dst, k));
            }
            Expr::String(s) => {
                let k = self.constant(Constant::String(s.clone()));
                self.emit(Op::LoadConst(dst, k));
            }
            Expr::RegExp(pattern, flags) => {
                let pk = self.constant(Constant::String(pattern.clone()));
                let fk = self.constant(Constant::String(flags.clone()));
                let mark = self.f().next_reg;
                let (a, b) = (self.alloc()?, self.alloc()?);
                self.emit(Op::LoadConst(a, pk));
                self.emit(Op::LoadConst(b, fk));
                self.emit(Op::NewRegExp(dst, a, b));
                self.f().next_reg = mark;
            }
            Expr::Bool(b) => {
                self.emit(Op::LoadBool(dst, *b));
            }
            Expr::Null => {
                self.emit(Op::LoadNull(dst));
            }
            Expr::This => {
                if self.f().is_script {
                    self.emit(Op::LoadUndefined(dst));
                } else if dst != 0 {
                    self.emit(Op::Move(dst, 0));
                }
            }
            Expr::Super => {
                self.emit(Op::LoadHome(dst));
                self.emit(Op::GetProto(dst, dst));
            }
            Expr::Class(class) => self.class(class, dst)?,
            Expr::Await(value) => {
                if !self.f().is_async {
                    return fail("await outside of an async function");
                }
                let v = self.alloc()?;
                self.expr_to(value, v)?;
                self.emit(Op::Yield(v, dst));
            }
            Expr::Yield(value, delegate) => {
                if !self.f().is_generator {
                    return fail("yield outside of a generator");
                }
                if *delegate && self.f().is_async {
                    // Delegating to an async iterator: await every result, hand the
                    // values on and pass what the consumer sends to the next call.
                    let it = self.alloc()?;
                    self.alloc()?;
                    self.alloc()?;
                    self.alloc()?;
                    match value {
                        Some(v) => self.expr_to(v, it)?,
                        None => {
                            self.emit(Op::LoadUndefined(it));
                        }
                    }
                    self.emit(Op::AsyncIterStart(it));
                    let io = self.alloc()?;
                    self.emit(Op::LoadUndefined(io));
                    let start = self.here();
                    self.emit(Op::AsyncIterNext(it, io));
                    self.emit(Op::Yield(io, io));
                    self.emit(Op::AsyncIterResult(it, io));
                    let exit = self.emit(Op::JumpIfTrue(io, 0));
                    // A plain iterator hands out values that still have to be awaited.
                    let skip = self.emit(Op::JumpIfTrue(it + 3, 0));
                    self.emit(Op::Yield(it + 2, it + 2));
                    self.patch_here(skip);
                    let yield_pc = self.here();
                    self.emit(Op::AsyncYield(it + 2, io));
                    self.after_yield(io, Some(it))?;
                    self.emit(Op::Jump(start));
                    // `throw` on the generator goes to the inner iterator, whose
                    // answer is awaited like the answer of `next`.
                    let exc = self.alloc()?;
                    let target = self.here();
                    self.emit(Op::AsyncIterThrow(it, io, exc));
                    self.emit(Op::Jump(start + 1));
                    self.f().handlers.push(Handler {
                        start: yield_pc,
                        end: yield_pc + 1,
                        target,
                        reg: exc,
                    });
                    self.patch_here(exit);
                    self.emit(Op::Move(dst, it + 2));
                } else if *delegate {
                    let it = self.alloc()?;
                    self.alloc()?;
                    self.alloc()?;
                    match value {
                        Some(v) => self.expr_to(v, it)?,
                        None => {
                            self.emit(Op::LoadUndefined(it));
                        }
                    }
                    self.emit(Op::IterStart(it));
                    // The register `io` carries the sent value in and the done flag out.
                    let io = self.alloc()?;
                    let exc = self.alloc()?;
                    self.emit(Op::LoadUndefined(io));
                    let start = self.here();
                    self.emit(Op::IterSend(it, io));
                    let exit = self.emit(Op::JumpIfTrue(io, 0));
                    let yield_pc = self.here();
                    self.emit(Op::Yield(it + 2, io));
                    self.after_yield(io, Some(it))?;
                    self.emit(Op::Jump(start));
                    // `throw` on the generator goes to the inner iterator.
                    let target = self.here();
                    self.emit(Op::IterThrow(it, io, exc));
                    self.emit(Op::Jump(start + 1));
                    self.f().handlers.push(Handler {
                        start: yield_pc,
                        end: yield_pc + 1,
                        target,
                        reg: exc,
                    });
                    self.patch_here(exit);
                    self.emit(Op::Move(dst, it + 2));
                } else {
                    let v = self.alloc()?;
                    match value {
                        Some(e) => self.expr_to(e, v)?,
                        None => {
                            self.emit(Op::LoadUndefined(v));
                        }
                    }
                    if self.f().is_async {
                        // An async generator awaits the operand, then yields the result.
                        self.emit(Op::Yield(v, v));
                        self.emit(Op::AsyncYield(v, dst));
                    } else {
                        self.emit(Op::Yield(v, dst));
                    }
                    self.after_yield(dst, None)?;
                }
            }
            Expr::TemplateObject(cooked, raw) => {
                let raw_array = self.alloc()?;
                self.emit(Op::NewArray(dst));
                self.emit(Op::NewArray(raw_array));
                let t = self.alloc()?;
                for (list, target) in [(cooked, dst), (raw, raw_array)] {
                    for text in list {
                        let k = self.constant(Constant::String(text.clone()));
                        self.emit(Op::LoadConst(t, k));
                        self.emit(Op::ArrayPush(target, t));
                    }
                }
                let k = self.name_const("raw")?;
                self.emit(Op::InitProp(dst, k, raw_array));
            }
            Expr::Template(strings, exprs) => {
                let acc = self.alloc()?;
                let k = self.constant(Constant::String(strings[0].clone()));
                self.emit(Op::LoadConst(acc, k));
                for (e, text) in exprs.iter().zip(&strings[1..]) {
                    let mark = self.f().next_reg;
                    let r = self.expr(e)?;
                    let t = self.alloc()?;
                    self.emit(Op::Unary(UnOp::ToStr, t, r));
                    self.emit(Op::Binary(BinOp::Add, acc, acc, t));
                    if !text.is_empty() {
                        let t = self.alloc()?;
                        let k = self.constant(Constant::String(text.clone()));
                        self.emit(Op::LoadConst(t, k));
                        self.emit(Op::Binary(BinOp::Add, acc, acc, t));
                    }
                    self.f().next_reg = mark;
                }
                self.emit(Op::Move(dst, acc));
            }
            Expr::Ident(name) => match self.resolve(name)? {
                Some(b) => self.read_binding(b, dst),
                None if self.imports.contains_key(name) => {
                    let (module, imported) = self.imports[name].clone();
                    let read = Expr::Member {
                        object: Box::new(Expr::Ident(module)),
                        prop: MemberProp::Name(imported),
                        optional: false,
                        pos: Pos::default(),
                    };
                    self.expr_to(&read, dst)?;
                }
                None => match name.as_str() {
                    "undefined" => {
                        self.emit(Op::LoadUndefined(dst));
                    }
                    "NaN" => self.load_number(dst, f64::NAN),
                    "Infinity" => self.load_number(dst, f64::INFINITY),
                    _ => {
                        let k = self.name_const(name)?;
                        self.emit(Op::GetGlobal(dst, k));
                    }
                },
            },
            Expr::Function(func) => {
                let index = self.function(func, true)?;
                self.emit(Op::Closure(dst, index));
            }
            Expr::Member { .. } | Expr::Call { .. } => self.chain_top(e, dst)?,
            Expr::New(callee, args, pos) => {
                if args.iter().any(|a| matches!(a, Expr::Spread(_))) {
                    return unsupported();
                }
                let first = self.alloc()?;
                self.expr_to(callee, first)?;
                let this = self.alloc()?;
                self.emit(Op::LoadUndefined(this));
                for a in args {
                    let r = self.alloc()?;
                    self.expr_to(a, r)?;
                }
                self.mark(*pos);
                self.emit(Op::New(dst, first, args.len() as u16));
            }
            Expr::Object(props) => self.object_literal(props, dst)?,
            Expr::Array(items) => {
                self.emit(Op::NewArray(dst));
                for item in items {
                    match item {
                        None => {
                            let t = self.alloc()?;
                            self.emit(Op::LoadUndefined(t));
                            self.emit(Op::ArrayPush(dst, t));
                        }
                        Some(Expr::Spread(inner)) => {
                            let r = self.expr(inner)?;
                            self.emit(Op::ArraySpread(dst, r));
                        }
                        Some(e) => {
                            let r = self.expr(e)?;
                            self.emit(Op::ArrayPush(dst, r));
                        }
                    }
                }
            }
            Expr::Unary(op, arg) => self.unary(op, arg, dst)?,
            Expr::Update { op, prefix, arg } => self.update(op, *prefix, arg, dst, false)?,
            Expr::Binary(op, left, right) => {
                let Some(bop) = bin_op(op) else {
                    return unsupported();
                };
                let l = self.operand(left, right)?;
                if let Some(k) = small_int(right).filter(|_| matches!(bop, BinOp::Add | BinOp::Sub))
                {
                    if bop == BinOp::Add {
                        self.emit(Op::AddImm(dst, l, k));
                    } else {
                        self.emit(Op::Incr(dst, l, -k));
                    }
                } else {
                    let r = self.expr(right)?;
                    self.emit(Op::Binary(bop, dst, l, r));
                }
            }
            Expr::Logical(op, left, right) => {
                self.expr_to(left, dst)?;
                let skip = match *op {
                    "&&" => self.emit(Op::JumpIfFalse(dst, 0)),
                    "||" => self.emit(Op::JumpIfTrue(dst, 0)),
                    _ => self.emit(Op::JumpIfNotNullish(dst, 0)),
                };
                self.expr_to(right, dst)?;
                self.patch_here(skip);
            }
            Expr::Conditional(test, cons, alt) => {
                let to_else = self.jump_if_false(test)?;
                self.expr_to(cons, dst)?;
                let to_end = self.emit(Op::Jump(0));
                self.patch_here(to_else);
                self.expr_to(alt, dst)?;
                self.patch_here(to_end);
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

    /// Compiles a member access or call that is not itself part of a longer chain.
    fn chain_top(&mut self, e: &Expr, dst: Reg) -> CResult<()> {
        let outer = self.f().chain.replace(Vec::new());
        let result = self.member_call_inner(e, dst);
        let exits = self.f().chain.take().unwrap_or_default();
        self.f().chain = outer;
        result?;
        if !exits.is_empty() {
            let over = self.emit(Op::Jump(0));
            for exit in exits {
                self.patch_here(exit);
            }
            self.emit(Op::LoadUndefined(dst));
            self.patch_here(over);
        }
        Ok(())
    }

    fn member_call_inner(&mut self, e: &Expr, dst: Reg) -> CResult<()> {
        match e {
            Expr::Member {
                object,
                prop,
                optional,
                pos,
            } => {
                let o = self.chain_operand(object)?;
                if *optional {
                    self.chain_exit(o)?;
                }
                match prop {
                    MemberProp::Name(n) => {
                        let k = self.name_const(n)?;
                        self.mark(*pos);
                        self.emit(Op::GetProp(dst, o, k));
                    }
                    MemberProp::Computed(c) => {
                        let kr = self.expr(c)?;
                        self.mark(*pos);
                        self.emit(Op::GetElem(dst, o, kr));
                    }
                }
                Ok(())
            }
            Expr::Call {
                callee,
                args,
                optional,
                pos,
            } => self.call(callee, args, *optional, *pos, dst),
            _ => unsupported(),
        }
    }

    fn chain_exit(&mut self, reg: Reg) -> CResult<()> {
        let at = self.emit(Op::JumpIfNullish(reg, 0));
        match self.f().chain.as_mut() {
            Some(exits) => {
                exits.push(at);
                Ok(())
            }
            None => fail("internal: optional chain outside of a chain"),
        }
    }

    /// Evaluates the object of a member access or the callee of a call,
    /// staying inside the current optional chain.
    fn chain_operand(&mut self, e: &Expr) -> CResult<Reg> {
        if matches!(e, Expr::Member { .. } | Expr::Call { .. }) {
            let t = self.alloc()?;
            self.member_call_inner(e, t)?;
            Ok(t)
        } else {
            self.expr(e)
        }
    }

    fn chain_expr_to(&mut self, e: &Expr, dst: Reg) -> CResult<()> {
        if matches!(e, Expr::Member { .. } | Expr::Call { .. }) {
            let mark = self.f().next_reg;
            let result = self.member_call_inner(e, dst);
            self.f().next_reg = mark;
            result
        } else {
            self.expr_to(e, dst)
        }
    }

    fn call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        optional: bool,
        pos: Pos,
        dst: Reg,
    ) -> CResult<()> {
        let spread = args.iter().any(|a| matches!(a, Expr::Spread(_)));
        if spread {
            return self.call_spread(callee, args, optional, pos, dst);
        }
        let first = self.alloc()?;
        match callee {
            Expr::Super => {
                let this = self.alloc()?;
                self.emit(Op::LoadCallee(first));
                self.emit(Op::GetProto(first, first));
                self.emit(Op::Move(this, 0));
            }
            Expr::Member {
                object,
                prop,
                optional: false,
                ..
            } if matches!(**object, Expr::Super) => {
                let this = self.alloc()?;
                self.emit(Op::Move(this, 0));
                let base = self.alloc()?;
                self.expr_to(object, base)?;
                self.member_get(first, base, prop)?;
                self.f().next_reg = u32::from(this) + 1;
            }
            Expr::Member {
                object,
                prop,
                optional: member_optional,
                pos: member_pos,
            } => {
                let this = self.alloc()?;
                self.chain_expr_to(object, this)?;
                if *member_optional {
                    self.chain_exit(this)?;
                }
                match prop {
                    MemberProp::Name(n) => {
                        let k = self.name_const(n)?;
                        self.mark(*member_pos);
                        self.emit(Op::GetProp(first, this, k));
                    }
                    MemberProp::Computed(c) => {
                        // The key register is freed so the arguments stay next to `this`.
                        let mark = self.f().next_reg;
                        let kr = self.expr(c)?;
                        self.mark(*member_pos);
                        self.emit(Op::GetElem(first, this, kr));
                        self.f().next_reg = mark;
                    }
                }
            }
            other => {
                self.chain_expr_to(other, first)?;
                let this = self.alloc()?;
                self.emit(Op::LoadUndefined(this));
            }
        }
        if optional {
            self.chain_exit(first)?;
        }
        for a in args {
            let r = self.alloc()?;
            self.expr_to(a, r)?;
        }
        if args.len() > u16::MAX as usize {
            return fail("too many arguments");
        }
        self.mark(pos);
        if matches!(callee, Expr::Super) {
            self.emit(Op::SuperCall(dst, first, args.len() as u16));
            self.after_super_call(dst)?;
        } else {
            self.emit(Op::Call(dst, first, args.len() as u16));
        }
        Ok(())
    }

    /// Emits a member read of `prop` on the object in `obj`.
    fn member_get(&mut self, dst: Reg, obj: Reg, prop: &MemberProp) -> CResult<()> {
        match prop {
            MemberProp::Name(n) => {
                let k = self.name_const(n)?;
                self.emit(Op::GetProp(dst, obj, k));
            }
            MemberProp::Computed(c) => {
                let mark = self.f().next_reg;
                let kr = self.expr(c)?;
                self.emit(Op::GetElem(dst, obj, kr));
                self.f().next_reg = mark;
            }
        }
        Ok(())
    }

    /// A call with spread arguments goes through `apply` with an argument array.
    fn call_spread(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        optional: bool,
        pos: Pos,
        dst: Reg,
    ) -> CResult<()> {
        let first = self.alloc()?;
        let func = self.alloc()?;
        let this = self.alloc()?;
        let mut array = self.alloc()?;
        match callee {
            Expr::Super => {
                // Laid out for `SuperCall`: parent, this, argument array.
                self.emit(Op::LoadCallee(first));
                self.emit(Op::GetProto(first, first));
                self.emit(Op::Move(func, 0));
                array = this;
            }
            Expr::Member {
                object,
                prop,
                optional: false,
                ..
            } if matches!(**object, Expr::Super) => {
                self.emit(Op::Move(this, 0));
                self.expr_to(object, func)?;
                self.member_get(func, func, prop)?;
            }
            Expr::Member {
                object,
                prop,
                optional: member_optional,
                pos: member_pos,
            } => {
                self.chain_expr_to(object, this)?;
                if *member_optional {
                    self.chain_exit(this)?;
                }
                self.mark(*member_pos);
                self.member_get(func, this, prop)?;
            }
            other => {
                self.chain_expr_to(other, func)?;
                self.emit(Op::LoadUndefined(this));
            }
        }
        if optional {
            self.chain_exit(func)?;
        }
        self.emit(Op::NewArray(array));
        for a in args {
            let mark = self.f().next_reg;
            if let Expr::Spread(inner) = a {
                let r = self.expr(inner)?;
                self.emit(Op::ArraySpread(array, r));
            } else {
                let r = self.expr(a)?;
                self.emit(Op::ArrayPush(array, r));
            }
            self.f().next_reg = mark;
        }
        if matches!(callee, Expr::Super) {
            self.mark(pos);
            self.emit(Op::SuperCall(dst, first, u16::MAX));
            self.after_super_call(dst)?;
        } else {
            let k = self.name_const("apply")?;
            self.emit(Op::GetProp(first, func, k));
            self.mark(pos);
            self.emit(Op::Call(dst, first, 2));
        }
        Ok(())
    }

    /// After a generator's `yield`: when the generator was resumed by `return`,
    /// close the delegate iterator if there is one and return the value, which
    /// runs the `finally` blocks around the yield.
    fn after_yield(&mut self, value: Reg, delegate: Option<Reg>) -> CResult<()> {
        let skip = self.emit(Op::JumpUnlessReturning(0));
        if let Some(it) = delegate {
            self.emit(Op::IterClose(it, false));
        }
        if self.f().is_async {
            // An async generator awaits the value that `return` hands it.
            self.emit(Op::Yield(value, value));
        }
        self.jump_out(JumpAction::Return(value));
        self.patch_here(skip);
        Ok(())
    }

    /// After `super(...)`: adopt what a native parent made, run field initializers,
    /// and make the expression evaluate to `this`.
    fn after_super_call(&mut self, dst: Reg) -> CResult<()> {
        self.emit(Op::AdoptProps(0, dst));
        if let Some(ctx) = self.f().class_ctx.clone() {
            self.field_inits(&ctx)?;
        }
        if dst != 0 {
            self.emit(Op::Move(dst, 0));
        }
        Ok(())
    }

    /// Defines the instance fields on `this`.
    fn field_inits(&mut self, ctx: &ClassCtx) -> CResult<()> {
        let saved = core::mem::replace(&mut self.f().hide_locals, true);
        let result = self.field_inits_inner(ctx);
        self.f().hide_locals = saved;
        result
    }

    fn field_inits_inner(&mut self, ctx: &ClassCtx) -> CResult<()> {
        for (key, init) in &ctx.fields {
            let mark = self.f().next_reg;
            let v = self.alloc()?;
            match init {
                Some(e) => self.expr_to(e, v)?,
                None => {
                    self.emit(Op::LoadUndefined(v));
                }
            }
            self.define_key(0, key, v)?;
            self.f().next_reg = mark;
        }
        Ok(())
    }

    fn define_key(&mut self, obj: Reg, key: &PropKey, value: Reg) -> CResult<()> {
        match key {
            PropKey::Computed(c) => {
                let kr = self.expr(c)?;
                self.emit(Op::InitElem(obj, kr, value));
            }
            key => {
                let k = self.name_const(&static_key(key))?;
                self.emit(Op::InitProp(obj, k, value));
            }
        }
        Ok(())
    }

    fn class(&mut self, class: &Class, dst: Reg) -> CResult<()> {
        let mark = self.f().next_reg;
        self.f().scopes.push(Scope::default());
        let result = self.class_in_scope(class, dst, mark);
        self.f().scopes.pop();
        self.f().next_reg = mark;
        result
    }

    /// Declares one hidden variable per private name, holding its key.
    fn private_names(&mut self, class: &Class) -> CResult<()> {
        let mut names: Vec<&str> = Vec::new();
        for m in &class.members {
            if let PropKey::Computed(c) = &m.key {
                if let Expr::Ident(n) = &**c {
                    if n.starts_with('#') && !names.contains(&n.as_str()) {
                        names.push(n);
                    }
                }
            }
        }
        for name in names {
            let reg = self.alloc()?;
            self.emit(Op::NewPrivate(reg));
            self.declare(name, reg, true, true)?;
        }
        Ok(())
    }

    fn class_in_scope(&mut self, class: &Class, dst: Reg, mark: u32) -> CResult<()> {
        self.private_names(class)?;
        // Inside the class its own name is a constant binding to the class.
        if let Some(name) = &class.name {
            let reg = self.alloc()?;
            self.emit(Op::LoadUndefined(reg));
            self.declare(name, reg, true, true)?;
        }
        let ctor = self.alloc()?;
        let proto = self.alloc()?;
        let derived = class.superclass.is_some();
        let sup = match &class.superclass {
            Some(e) => {
                let r = self.alloc()?;
                self.expr_to(e, r)?;
                Some(r)
            }
            None => None,
        };
        let declared = class
            .members
            .iter()
            .find(|m| m.kind == MemberKind::Constructor && !m.is_static);
        let mut func = match declared.and_then(|m| m.value.as_ref()) {
            Some(Expr::Function(f)) => (**f).clone(),
            _ => Function {
                name: None,
                params: Vec::new(),
                rest: derived.then(|| Pattern::Identifier("args".into())),
                body: if derived {
                    alloc::vec![Stmt::Expr(Expr::Call {
                        callee: Box::new(Expr::Super),
                        args: alloc::vec![Expr::Spread(Box::new(Expr::Ident("args".into())))],
                        optional: false,
                        pos: Pos::default(),
                    })]
                } else {
                    Vec::new()
                },
                is_arrow: false,
                is_generator: false,
                is_async: false,
            },
        };
        func.name = class.name.clone();
        let fields = class
            .members
            .iter()
            .filter(|m| m.kind == MemberKind::Field && !m.is_static)
            .map(|m| (m.key.clone(), m.value.clone()))
            .collect();
        let ctx = Rc::new(ClassCtx { derived, fields });
        let index = self.function_in(&func, false, Some(ctx))?;
        self.emit(Op::Closure(ctor, index));
        if let Some(name) = &class.name {
            if let Some(binding) = self.resolve(name)? {
                self.write_binding(binding, ctor);
            }
        }
        self.emit(Op::NewObject(proto));
        if let Some(sup) = sup {
            let t = self.alloc()?;
            let k = self.name_const("prototype")?;
            self.emit(Op::GetProp(t, sup, k));
            self.emit(Op::SetProto(proto, t));
            self.emit(Op::SetProto(ctor, sup));
        }
        let k = self.name_const("constructor")?;
        self.emit(Op::InitMethod(proto, k, ctor));
        let k = self.name_const("prototype")?;
        self.emit(Op::InitMethod(ctor, k, proto));
        self.emit(Op::SetHome(ctor, proto));
        for m in &class.members {
            let target = if m.is_static { ctor } else { proto };
            let inner = self.f().next_reg;
            match m.kind {
                MemberKind::Constructor => {}
                MemberKind::StaticBlock => {
                    let Some(value) = &m.value else { continue };
                    let fr = self.expr(value)?;
                    self.emit(Op::SetHome(fr, ctor));
                    let first = self.alloc()?;
                    let this = self.alloc()?;
                    self.emit(Op::Move(first, fr));
                    self.emit(Op::Move(this, ctor));
                    self.emit(Op::Call(first, first, 0));
                }
                MemberKind::Method => {
                    let Some(value) = &m.value else { continue };
                    if !matches!(m.key, PropKey::Computed(_)) {
                        self.infer_name(&static_key(&m.key), value);
                    }
                    let fr = self.expr(value)?;
                    self.emit(Op::SetHome(fr, target));
                    match &m.key {
                        PropKey::Computed(c) => {
                            let kr = self.expr(c)?;
                            self.emit(Op::InitMethodElem(target, kr, fr));
                        }
                        key => {
                            let k = self.name_const(&static_key(key))?;
                            self.emit(Op::InitMethod(target, k, fr));
                        }
                    }
                }
                MemberKind::Get | MemberKind::Set => {
                    let Some(value) = &m.value else { continue };
                    let kr = self.alloc()?;
                    match &m.key {
                        PropKey::Computed(c) => self.expr_to(c, kr)?,
                        key => {
                            let k = self.constant(Constant::Name(static_key(key)));
                            self.emit(Op::LoadConst(kr, k));
                        }
                    }
                    let fr = self.expr(value)?;
                    self.emit(Op::SetHome(fr, target));
                    self.emit(Op::DefineAccessor(
                        target,
                        kr,
                        fr,
                        m.kind == MemberKind::Set,
                    ));
                }
                MemberKind::Field => {
                    if m.is_static {
                        let v = self.alloc()?;
                        match &m.value {
                            Some(e) => self.expr_to(e, v)?,
                            None => {
                                self.emit(Op::LoadUndefined(v));
                            }
                        }
                        self.define_key(ctor, &m.key, v)?;
                    }
                }
            }
            self.f().next_reg = inner;
        }
        if dst != ctor {
            self.emit(Op::Move(dst, ctor));
        }
        self.f().next_reg = mark;
        Ok(())
    }

    fn object_literal(&mut self, props: &[Property], dst: Reg) -> CResult<()> {
        self.emit(Op::NewObject(dst));
        for p in props {
            match p.kind {
                PropKind::Spread => {
                    let r = self.expr(&p.value)?;
                    self.emit(Op::CopyProps(dst, r));
                }
                PropKind::Init | PropKind::Method => match &p.key {
                    PropKey::Computed(c) => {
                        let kr = self.expr(c)?;
                        let vr = self.expr(&p.value)?;
                        self.emit(Op::InitElem(dst, kr, vr));
                    }
                    key => {
                        let name = static_key(key);
                        let k = self.name_const(&name)?;
                        self.infer_name(&name, &p.value);
                        let vr = self.expr(&p.value)?;
                        self.emit(Op::InitProp(dst, k, vr));
                    }
                },
                PropKind::Get | PropKind::Set => {
                    let kr = self.alloc()?;
                    match &p.key {
                        PropKey::Computed(c) => self.expr_to(c, kr)?,
                        key => {
                            let k = self.constant(Constant::Name(static_key(key)));
                            self.emit(Op::LoadConst(kr, k));
                        }
                    }
                    let fr = self.expr(&p.value)?;
                    self.emit(Op::DefineAccessor(dst, kr, fr, p.kind == PropKind::Set));
                }
            }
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
                    if self.resolve(name)?.is_none()
                        && !self.imports.contains_key(name)
                        && !matches!(name.as_str(), "undefined" | "NaN" | "Infinity")
                    {
                        let k = self.name_const(name)?;
                        self.emit(Op::TypeofGlobal(dst, k));
                        return Ok(());
                    }
                }
                UnOp::Typeof
            }
            "delete" => {
                if let Expr::Member {
                    object,
                    prop,
                    optional: false,
                    ..
                } = arg
                {
                    let o = self.expr(object)?;
                    let kr = self.alloc()?;
                    match prop {
                        MemberProp::Name(n) => {
                            let k = self.constant(Constant::Name(n.clone()));
                            self.emit(Op::LoadConst(kr, k));
                        }
                        MemberProp::Computed(c) => self.expr_to(c, kr)?,
                    }
                    self.emit(Op::Delete(dst, o, kr));
                } else {
                    self.emit(Op::LoadBool(dst, true));
                }
                return Ok(());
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

    /// Resolves the target of an assignment or update, evaluating its object and key.
    fn target_of_expr(&mut self, e: &Expr) -> CResult<Target> {
        match e {
            Expr::Ident(name) => Ok(Target::Binding(self.write_target(name)?)),
            Expr::Member {
                object,
                prop,
                optional: false,
                ..
            } => {
                let obj = self.expr(object)?;
                match prop {
                    MemberProp::Name(n) => Ok(Target::Prop {
                        obj,
                        key: self.name_const(n)?,
                    }),
                    MemberProp::Computed(c) => Ok(Target::Elem {
                        obj,
                        key: self.expr(c)?,
                    }),
                }
            }
            _ => unsupported(),
        }
    }

    fn target_of_pattern(&mut self, p: &Pattern) -> CResult<Target> {
        match p {
            Pattern::Identifier(name) => Ok(Target::Binding(self.write_target(name)?)),
            Pattern::Expr(e) => self.target_of_expr(e),
            _ => unsupported(),
        }
    }

    fn read_target(&mut self, t: Target, dst: Reg) {
        match t {
            Target::Binding(b) => self.read_binding(b, dst),
            Target::Prop { obj, key } => {
                self.emit(Op::GetProp(dst, obj, key));
            }
            Target::Elem { obj, key } => {
                self.emit(Op::GetElem(dst, obj, key));
            }
        }
    }

    fn put_target(&mut self, t: Target, src: Reg) {
        match t {
            Target::Binding(b) => self.write_binding(b, src),
            Target::Prop { obj, key } => {
                self.emit(Op::SetProp(obj, key, src));
            }
            Target::Elem { obj, key } => {
                self.emit(Op::SetElem(obj, key, src));
            }
        }
    }

    fn update(
        &mut self,
        op: &str,
        prefix: bool,
        arg: &Expr,
        dst: Reg,
        discard: bool,
    ) -> CResult<()> {
        let target = self.target_of_expr(arg)?;
        let delta: i16 = if op == "++" { 1 } else { -1 };
        if let Target::Binding(Binding::Local(Var {
            reg: var,
            boxed: false,
            ..
        })) = target
        {
            if discard || prefix {
                self.emit(Op::Incr(var, var, delta));
                if !discard && dst != var {
                    self.emit(Op::Move(dst, var));
                }
            } else {
                let old = self.alloc()?;
                self.emit(Op::Unary(UnOp::ToNumeric, old, var));
                self.emit(Op::Incr(var, old, delta));
                self.emit(Op::Move(dst, old));
            }
            return Ok(());
        }
        let old = self.alloc()?;
        self.read_target(target, old);
        if !prefix && !discard {
            self.emit(Op::Unary(UnOp::ToNumeric, old, old));
        }
        let new = self.alloc()?;
        self.emit(Op::Incr(new, old, delta));
        self.put_target(target, new);
        if !discard {
            self.emit(Op::Move(dst, if prefix { new } else { old }));
        }
        Ok(())
    }

    /// Compiles an expression whose value is not used.
    fn expr_discard(&mut self, e: &Expr, dst: Reg) -> CResult<()> {
        if let Expr::Update { op, prefix, arg } = e {
            let mark = self.f().next_reg;
            let result = self.update(op, *prefix, arg, dst, true);
            self.f().next_reg = mark;
            return result;
        }
        self.expr_to(e, dst)
    }

    fn assign(&mut self, op: &str, target: &Pattern, value: &Expr, dst: Reg) -> CResult<()> {
        if matches!(target, Pattern::Array { .. } | Pattern::Object { .. }) {
            if op != "=" {
                return unsupported();
            }
            let mark = self.f().next_reg;
            let t = self.alloc()?;
            self.expr_to(value, t)?;
            self.bind_pattern(target, t, None)?;
            self.emit(Op::Move(dst, t));
            self.f().next_reg = mark;
            return Ok(());
        }
        let target = self.target_of_pattern(target)?;
        let Target::Binding(Binding::Local(Var {
            reg: var,
            boxed: false,
            ..
        })) = target
        else {
            return self.assign_indirect(op, target, value, dst);
        };
        match op {
            "=" => self.assign_value(value, var)?,
            "&&=" | "||=" | "??=" => {
                let skip = match op {
                    "&&=" => self.emit(Op::JumpIfFalse(var, 0)),
                    "||=" => self.emit(Op::JumpIfTrue(var, 0)),
                    _ => self.emit(Op::JumpIfNotNullish(var, 0)),
                };
                self.assign_value(value, var)?;
                self.patch_here(skip);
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

    /// Assignment to anything but an unboxed local, always through a temporary.
    fn assign_indirect(&mut self, op: &str, target: Target, value: &Expr, dst: Reg) -> CResult<()> {
        let t = self.alloc()?;
        match op {
            "=" => {
                self.expr_to(value, t)?;
                self.put_target(target, t);
            }
            "&&=" | "||=" | "??=" => {
                self.read_target(target, t);
                let skip = match op {
                    "&&=" => self.emit(Op::JumpIfFalse(t, 0)),
                    "||=" => self.emit(Op::JumpIfTrue(t, 0)),
                    _ => self.emit(Op::JumpIfNotNullish(t, 0)),
                };
                self.expr_to(value, t)?;
                self.put_target(target, t);
                self.patch_here(skip);
            }
            _ => {
                let Some(bop) = bin_op(&op[..op.len() - 1]) else {
                    return unsupported();
                };
                self.read_target(target, t);
                let r = self.expr(value)?;
                self.emit(Op::Binary(bop, t, t, r));
                self.put_target(target, t);
            }
        }
        self.emit(Op::Move(dst, t));
        Ok(())
    }
}

/// The name of a property key that is known at compile time.
fn static_key(key: &PropKey) -> String {
    match key {
        PropKey::Name(n) => n.clone(),
        PropKey::Number(n) => crate::number::to_string(*n),
        PropKey::Computed(_) => String::new(),
    }
}

/// A jump that may have to run `finally` blocks on its way out.
#[derive(Clone, Copy)]
enum JumpAction {
    Return(Reg),
    ReturnUndefined,
    Break(usize),
    Continue(usize),
}

/// A `finally` block that is being compiled around other code.
struct FinallyCtx {
    kind_reg: Reg,
    value_reg: Reg,
    /// Jumps from inside the protected code that must land at the start of the block.
    entries: Vec<usize>,
    /// Pending completions: the code stored in the kind register and what to do after the block.
    actions: Vec<(i32, JumpAction)>,
}

/// Where an assignment stores its value.
#[derive(Clone, Copy)]
enum Target {
    Binding(Binding),
    Prop { obj: Reg, key: u16 },
    Elem { obj: Reg, key: Reg },
}

#[cfg(test)]
mod dump_tests {
    extern crate std;
    use super::*;

    #[test]
    #[ignore]
    fn dump_code() {
        for src in [
            "for (let i = 0; i < 10; i++) ;",
            "let s = 0; for (let i = 0; i < 10; i++) s += i; s",
            "function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }",
        ] {
            let program = crate::parser::parse(src).unwrap();
            let chunk = compile(&program).unwrap();
            std::println!("--- {src}");
            for (i, op) in chunk.code.iter().enumerate() {
                std::println!("{i:3} {op:?}");
            }
            for f in &chunk.functions {
                std::println!("  fn:");
                for (i, op) in f.code.iter().enumerate() {
                    std::println!("{i:3} {op:?}");
                }
            }
        }
    }
}
