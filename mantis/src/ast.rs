//! Abstract syntax tree for the supported JavaScript subset.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// A place in the source text, counted from 1. A line of 0 means unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pos {
    pub line: u32,
    pub column: u32,
}

/// A parsed script.
#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub body: Vec<Stmt>,
    /// The names of the modules a module imports, as written, in order.
    pub imports: Vec<String>,
    /// The names an import brings in, as the local name, the hidden variable that
    /// holds the exports of the module and the exported name. They are read
    /// from the exports each time, so a change in the other module is seen.
    pub import_bindings: Vec<(String, String, String)>,
    /// A module that uses `await` at its top level. Its body is an async
    /// function and running it gives back a promise.
    pub top_level_await: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VarKind {
    Var,
    Let,
    Const,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Declarator {
    pub target: Pattern,
    pub init: Option<Expr>,
}

/// Left side of a for-in or for-of loop.
#[derive(Debug, Clone, PartialEq)]
pub struct ForHead {
    pub kind: Option<VarKind>,
    pub target: Pattern,
    /// `for await (... of ...)`
    pub is_await: bool,
}

/// Initializer of a classic for loop.
#[derive(Debug, Clone, PartialEq)]
pub enum ForInit {
    Var(VarKind, Vec<Declarator>),
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SwitchCase {
    /// `None` for the default clause.
    pub test: Option<Expr>,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Empty,
    Expr(Expr),
    Var(VarKind, Vec<Declarator>),
    Function(Box<Function>),
    Class(Box<Class>),
    Return(Option<Expr>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    Block(Vec<Stmt>),
    For {
        init: Option<ForInit>,
        test: Option<Expr>,
        update: Option<Expr>,
        body: Box<Stmt>,
    },
    ForIn(ForHead, Expr, Box<Stmt>),
    ForOf(ForHead, Expr, Box<Stmt>),
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    Break(Option<String>),
    Continue(Option<String>),
    Throw(Expr, Pos),
    Try {
        block: Vec<Stmt>,
        param: Option<Pattern>,
        handler: Option<Vec<Stmt>>,
        finalizer: Option<Vec<Stmt>>,
    },
    Switch(Expr, Vec<SwitchCase>),
    Labeled(String, Box<Stmt>),
}

/// A binding or assignment target.
#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    Identifier(String),
    Array {
        elements: Vec<Option<Pattern>>,
        rest: Option<Box<Pattern>>,
    },
    Object {
        props: Vec<(PropKey, Pattern)>,
        rest: Option<Box<Pattern>>,
    },
    /// A pattern with a default value.
    Default(Box<Pattern>, Box<Expr>),
    /// A member expression used as an assignment target.
    Expr(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub name: Option<String>,
    pub params: Vec<Pattern>,
    pub rest: Option<Pattern>,
    pub body: Vec<Stmt>,
    pub is_arrow: bool,
    pub is_generator: bool,
    pub is_async: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PropKey {
    Name(String),
    Number(f64),
    Computed(Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PropKind {
    Init,
    Method,
    Get,
    Set,
    Spread,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Property {
    pub key: PropKey,
    pub value: Expr,
    pub kind: PropKind,
    pub shorthand: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MemberKind {
    Constructor,
    Method,
    Get,
    Set,
    Field,
    /// A `static { }` block, held as a function without parameters.
    StaticBlock,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClassMember {
    pub key: PropKey,
    pub is_static: bool,
    pub kind: MemberKind,
    /// A function expression for methods, the initializer for fields.
    pub value: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Class {
    pub name: Option<String>,
    pub superclass: Option<Expr>,
    pub members: Vec<ClassMember>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MemberProp {
    Name(String),
    Computed(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f64),
    /// A BigInt literal, the digits without the suffix.
    BigInt(String),
    String(String),
    /// A regular expression literal with its pattern and flags.
    RegExp(String, String),
    Bool(bool),
    Null,
    Ident(String),
    This,
    Super,
    Array(Vec<Option<Expr>>),
    Object(Vec<Property>),
    Function(Box<Function>),
    Class(Box<Class>),
    /// Text parts around the expressions, always one more part than expressions.
    Template(Vec<String>, Vec<Expr>),
    /// The strings array handed to a template tag, with its `raw` property.
    TemplateObject(Vec<String>, Vec<String>),
    Spread(Box<Expr>),
    /// `yield value` or, when the flag is set, `yield* iterable`.
    Yield(Option<Box<Expr>>, bool),
    Await(Box<Expr>),
    Unary(&'static str, Box<Expr>),
    Update {
        op: &'static str,
        prefix: bool,
        arg: Box<Expr>,
    },
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Logical(&'static str, Box<Expr>, Box<Expr>),
    Assign(&'static str, Box<Pattern>, Box<Expr>),
    Conditional(Box<Expr>, Box<Expr>, Box<Expr>),
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        optional: bool,
        /// Where the call is written, for stack traces.
        pos: Pos,
    },
    New(Box<Expr>, Vec<Expr>, Pos),
    Member {
        object: Box<Expr>,
        prop: MemberProp,
        optional: bool,
        /// Where the property is written, for stack traces.
        pos: Pos,
    },
    Sequence(Vec<Expr>),
}
