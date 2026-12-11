//! Recursive descent parser producing the AST.

use crate::ast::*;
use crate::lexer::{tokenize, LexError, Token, TokenKind};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

/// Maximum nesting depth, so hostile input cannot overflow a small kernel stack.
const MAX_DEPTH: u32 = 200;

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub message: &'static str,
    pub line: u32,
    pub column: u32,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}:{}", self.message, self.line, self.column)
    }
}

impl From<LexError> for ParseError {
    fn from(e: LexError) -> Self {
        ParseError {
            message: e.message,
            line: e.line,
            column: e.column,
        }
    }
}

type PResult<T> = Result<T, ParseError>;

/// Parses a script into a [`Program`].
pub fn parse(source: &str) -> PResult<Program> {
    match parse_script(source, false) {
        Ok(program) => Ok(program),
        Err(first) => {
            // A script that uses await outside of functions is run as the body
            // of an async function, so it can wait for promises.
            if source.contains("await") {
                if let Ok(program) = parse_script(source, true) {
                    return Ok(wrap_in_async_function(program));
                }
            }
            Err(first)
        }
    }
}

fn parse_script(source: &str, top_level_await: bool) -> PResult<Program> {
    let mut parser = Parser {
        tokens: tokenize(source)?,
        pos: 0,
        no_in: false,
        depth: 0,
        in_async: top_level_await,
        pending_async: false,
        module: None,
    };
    let mut body = Vec::new();
    while !parser.at_eof() {
        body.push(parser.statement()?);
    }
    Ok(Program {
        body,
        imports: Vec::new(),
        import_bindings: Vec::new(),
    })
}

/// Parses a module. Its `import` and `export` declarations become calls to
/// `$moduleImport`, `$moduleExport` and `$moduleExportAll` at the top of the
/// program, the engine provides those functions while it loads the module.
pub fn parse_module(source: &str) -> PResult<Program> {
    let mut parser = Parser {
        tokens: tokenize(source)?,
        pos: 0,
        no_in: false,
        depth: 0,
        in_async: false,
        pending_async: false,
        module: Some(ModuleParts::default()),
    };
    let mut body = Vec::new();
    while !parser.at_eof() {
        body.push(parser.statement()?);
    }
    let parts = parser.module.take().unwrap_or_default();
    let mut all = parts.imports;
    let specifiers = parts.specifiers;
    if !parts.exports.is_empty() {
        all.push(Stmt::Expr(call_named(
            "$moduleExport",
            vec![Expr::Object(parts.exports)],
        )));
    }
    all.extend(body);
    Ok(Program {
        body: all,
        imports: specifiers,
        import_bindings: parts.bindings,
    })
}

fn call_named(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Call {
        callee: Box::new(Expr::Ident(String::from(name))),
        args,
        optional: false,
        pos: Pos::default(),
    }
}

fn member_named(object: Expr, name: &str) -> Expr {
    Expr::Member {
        object: Box::new(object),
        prop: MemberProp::Name(String::from(name)),
        optional: false,
        pos: Pos::default(),
    }
}

fn const_statement(declarators: Vec<(String, Expr)>) -> Stmt {
    Stmt::Var(
        VarKind::Const,
        declarators
            .into_iter()
            .map(|(name, init)| Declarator {
                target: Pattern::Identifier(name),
                init: Some(init),
            })
            .collect(),
    )
}

/// A function that gives back the value of an expression, the way exports are read.
fn thunk(value: Expr) -> Expr {
    Expr::Function(Box::new(Function {
        name: None,
        params: Vec::new(),
        rest: None,
        body: vec![Stmt::Return(Some(value))],
        is_arrow: true,
        is_generator: false,
        is_async: false,
    }))
}

fn export_property(name: &str, value: Expr) -> Property {
    Property {
        key: PropKey::Name(String::from(name)),
        value: thunk(value),
        kind: PropKind::Init,
        shorthand: false,
    }
}

fn pattern_names(pattern: &Pattern, out: &mut Vec<String>) {
    match pattern {
        Pattern::Identifier(name) => out.push(name.clone()),
        Pattern::Array { elements, rest } => {
            for element in elements.iter().flatten() {
                pattern_names(element, out);
            }
            if let Some(rest) = rest {
                pattern_names(rest, out);
            }
        }
        Pattern::Object { props, rest } => {
            for (_, target) in props {
                pattern_names(target, out);
            }
            if let Some(rest) = rest {
                pattern_names(rest, out);
            }
        }
        Pattern::Default(target, _) => pattern_names(target, out),
        Pattern::Expr(_) => {}
    }
}

/// `(async () => { body })()`, so that the script gives back a promise.
fn wrap_in_async_function(program: Program) -> Program {
    let function = Function {
        name: None,
        params: Vec::new(),
        rest: None,
        body: program.body,
        is_arrow: true,
        is_generator: false,
        is_async: true,
    };
    let call = Expr::Call {
        callee: Box::new(Expr::Function(Box::new(function))),
        args: Vec::new(),
        optional: false,
        pos: Pos::default(),
    };
    Program {
        body: alloc::vec![Stmt::Expr(call)],
        imports: Vec::new(),
        import_bindings: Vec::new(),
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// True while parsing a for-loop head, where `in` is not an operator.
    no_in: bool,
    depth: u32,
    /// True inside the body of an async function, where `await` is an operator.
    in_async: bool,
    /// Set just before parsing a function so its body knows it is async.
    pending_async: bool,
    /// What the import and export declarations of a module collect.
    module: Option<ModuleParts>,
}

/// The pieces of a module that move to the top of the program.
#[derive(Default)]
struct ModuleParts {
    /// Statements that load the modules this one needs, in order.
    imports: Vec<Stmt>,
    /// The exported names, each with a function that reads its value.
    exports: Vec<Property>,
    /// How many names were made for loaded modules.
    count: usize,
    /// The names of the modules to load, as written.
    specifiers: Vec<String>,
    /// Imported names, see `Program::import_bindings`.
    bindings: Vec<(String, String, String)>,
}

const ASSIGN_OPS: &[&str] = &[
    "=", "+=", "-=", "*=", "/=", "%=", "**=", "<<=", ">>=", ">>>=", "&=", "|=", "^=", "&&=", "||=",
    "??=",
];

impl Parser {
    // Token helpers

    fn tok(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn tok_at(&self, n: usize) -> &Token {
        let i = (self.pos + n).min(self.tokens.len() - 1);
        &self.tokens[i]
    }

    /// The position of the current token.
    fn pos_here(&self) -> Pos {
        let t = self.tok();
        Pos {
            line: t.line,
            column: t.column,
        }
    }

    /// The position of the token before the current one, where a call is named.
    fn pos_before(&self) -> Pos {
        let t = &self.tokens[self.pos.saturating_sub(1)];
        Pos {
            line: t.line,
            column: t.column,
        }
    }

    fn at_eof(&self) -> bool {
        self.tok().kind == TokenKind::Eof
    }

    fn error<T>(&self, message: &'static str) -> PResult<T> {
        let t = self.tok();
        Err(ParseError {
            message,
            line: t.line,
            column: t.column,
        })
    }

    fn advance(&mut self) -> Token {
        let t = self.tokens[self.pos].clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn is_punct_at(&self, n: usize, p: &str) -> bool {
        matches!(&self.tok_at(n).kind, TokenKind::Punctuator(x) if *x == p)
    }

    fn is_punct(&self, p: &str) -> bool {
        self.is_punct_at(0, p)
    }

    fn eat_punct(&mut self, p: &str) -> bool {
        let found = self.is_punct(p);
        if found {
            self.advance();
        }
        found
    }

    fn expect_punct(&mut self, p: &str) -> PResult<()> {
        if self.eat_punct(p) {
            Ok(())
        } else {
            self.error("unexpected token")
        }
    }

    fn is_kw(&self, k: &str) -> bool {
        matches!(&self.tok().kind, TokenKind::Keyword(x) if *x == k)
    }

    fn eat_kw(&mut self, k: &str) -> bool {
        let found = self.is_kw(k);
        if found {
            self.advance();
        }
        found
    }

    fn expect_kw(&mut self, k: &str) -> PResult<()> {
        if self.eat_kw(k) {
            Ok(())
        } else {
            self.error("unexpected token")
        }
    }

    fn is_ident_named(&self, n: usize, name: &str) -> bool {
        matches!(&self.tok_at(n).kind, TokenKind::Identifier(x) if x == name)
    }

    fn identifier(&mut self) -> PResult<String> {
        match &self.tok().kind {
            TokenKind::Identifier(name) => {
                let name = name.clone();
                self.advance();
                Ok(name)
            }
            _ => self.error("identifier expected"),
        }
    }

    /// Accepts identifiers and keywords, for property names.
    fn name(&mut self) -> PResult<String> {
        match &self.tok().kind {
            TokenKind::Identifier(name) => {
                let name = name.clone();
                self.advance();
                Ok(name)
            }
            TokenKind::Keyword(k) => {
                let name = String::from(*k);
                self.advance();
                Ok(name)
            }
            _ => self.error("name expected"),
        }
    }

    fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.error("nesting too deep");
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// Consumes a statement terminator, applying automatic semicolon insertion.
    fn semicolon(&mut self) -> PResult<()> {
        if self.eat_punct(";") || self.is_punct("}") || self.at_eof() || self.tok().newline_before {
            Ok(())
        } else {
            self.error("semicolon expected")
        }
    }

    // Modules

    fn module_specifier(&mut self) -> PResult<String> {
        match self.tok().kind.clone() {
            TokenKind::String(text) => {
                self.advance();
                Ok(text)
            }
            _ => self.error("module name expected"),
        }
    }

    /// Adds `const __moduleN = $moduleImport(spec)` and returns the name.
    fn load_module(&mut self, spec: String) -> String {
        let parts = self.module.as_mut().expect("module parts");
        let name = alloc::format!("__module{}", parts.count);
        parts.count += 1;
        parts.specifiers.push(spec.clone());
        parts.imports.push(const_statement(vec![(
            name.clone(),
            call_named("$moduleImport", vec![Expr::String(spec)]),
        )]));
        name
    }

    fn expect_from(&mut self) -> PResult<String> {
        if !self.is_ident_named(0, "from") {
            return self.error("from expected");
        }
        self.advance();
        self.module_specifier()
    }

    fn import_declaration(&mut self) -> PResult<()> {
        if self.depth != 1 {
            return self.error("import is only allowed at the top level");
        }
        self.advance();
        if let TokenKind::String(spec) = self.tok().kind.clone() {
            self.advance();
            self.semicolon()?;
            let parts = self.module.as_mut().expect("module parts");
            parts.specifiers.push(spec.clone());
            parts.imports.push(Stmt::Expr(call_named(
                "$moduleImport",
                vec![Expr::String(spec)],
            )));
            return Ok(());
        }
        let mut default = None;
        let mut namespace = None;
        let mut named: Vec<(String, String)> = Vec::new();
        if matches!(self.tok().kind, TokenKind::Identifier(_)) {
            default = Some(self.identifier()?);
            if !self.eat_punct(",") && !self.is_ident_named(0, "from") {
                return self.error("unexpected token in import");
            }
        }
        if self.eat_punct("*") {
            if !self.is_ident_named(0, "as") {
                return self.error("as expected");
            }
            self.advance();
            namespace = Some(self.identifier()?);
        } else if self.eat_punct("{") {
            while !self.is_punct("}") {
                let imported = self.name()?;
                let mut local = imported.clone();
                if self.is_ident_named(0, "as") {
                    self.advance();
                    local = self.identifier()?;
                }
                named.push((imported, local));
                if !self.eat_punct(",") {
                    break;
                }
            }
            self.expect_punct("}")?;
        }
        let spec = self.expect_from()?;
        self.semicolon()?;
        let module = self.load_module(spec);
        let parts = self.module.as_mut().expect("module parts");
        if let Some(name) = default {
            parts
                .bindings
                .push((name, module.clone(), String::from("default")));
        }
        for (imported, local) in named {
            parts.bindings.push((local, module.clone(), imported));
        }
        if let Some(name) = namespace {
            parts
                .imports
                .push(const_statement(vec![(name, Expr::Ident(module))]));
        }
        Ok(())
    }

    fn add_export(&mut self, name: &str, value: Expr) {
        let parts = self.module.as_mut().expect("module parts");
        parts.exports.push(export_property(name, value));
    }

    fn export_declaration(&mut self) -> PResult<Stmt> {
        if self.depth != 1 {
            return self.error("export is only allowed at the top level");
        }
        self.advance();
        if self.eat_punct("*") {
            let exported = if self.is_ident_named(0, "as") {
                self.advance();
                Some(self.name()?)
            } else {
                None
            };
            let spec = self.expect_from()?;
            self.semicolon()?;
            let module = self.load_module(spec);
            match exported {
                Some(name) => self.add_export(&name, Expr::Ident(module)),
                None => {
                    let parts = self.module.as_mut().expect("module parts");
                    parts.imports.push(Stmt::Expr(call_named(
                        "$moduleExportAll",
                        vec![Expr::Ident(module)],
                    )));
                }
            }
            return Ok(Stmt::Empty);
        }
        if self.eat_punct("{") {
            let mut list: Vec<(String, String)> = Vec::new();
            while !self.is_punct("}") {
                let local = self.name()?;
                let mut exported = local.clone();
                if self.is_ident_named(0, "as") {
                    self.advance();
                    exported = self.name()?;
                }
                list.push((local, exported));
                if !self.eat_punct(",") {
                    break;
                }
            }
            self.expect_punct("}")?;
            let source = if self.is_ident_named(0, "from") {
                self.advance();
                let spec = self.module_specifier()?;
                Some(self.load_module(spec))
            } else {
                None
            };
            self.semicolon()?;
            for (local, exported) in list {
                let value = match &source {
                    Some(module) => member_named(Expr::Ident(module.clone()), &local),
                    None => Expr::Ident(local),
                };
                self.add_export(&exported, value);
            }
            return Ok(Stmt::Empty);
        }
        if self.eat_kw("default") {
            return self.export_default();
        }
        let statement = self.statement()?;
        let mut names = Vec::new();
        match &statement {
            Stmt::Var(_, declarators) => {
                for d in declarators {
                    pattern_names(&d.target, &mut names);
                }
            }
            Stmt::Function(f) => names.extend(f.name.clone()),
            Stmt::Class(c) => names.extend(c.name.clone()),
            _ => return self.error("declaration expected after export"),
        }
        for name in names {
            self.add_export(&name, Expr::Ident(name.clone()));
        }
        Ok(statement)
    }

    fn export_default(&mut self) -> PResult<Stmt> {
        // A named function or class stays a declaration, so it is hoisted and keeps its name.
        let named_function = self.is_kw("function")
            && (matches!(self.tok_at(1).kind, TokenKind::Identifier(_))
                || (self.is_punct_at(1, "*")
                    && matches!(self.tok_at(2).kind, TokenKind::Identifier(_))));
        let named_async = self.is_ident_named(0, "async")
            && matches!(self.tok_at(1).kind, TokenKind::Keyword("function"))
            && (matches!(self.tok_at(2).kind, TokenKind::Identifier(_))
                || (self.is_punct_at(2, "*")
                    && matches!(self.tok_at(3).kind, TokenKind::Identifier(_))));
        let named_class =
            self.is_kw("class") && matches!(self.tok_at(1).kind, TokenKind::Identifier(_));
        if named_function || named_async || named_class {
            let statement = self.statement()?;
            let name = match &statement {
                Stmt::Function(f) => f.name.clone(),
                Stmt::Class(c) => c.name.clone(),
                _ => None,
            };
            if let Some(name) = name {
                self.add_export("default", Expr::Ident(name));
            }
            return Ok(statement);
        }
        let value = self.assignment()?;
        self.semicolon()?;
        self.add_export("default", Expr::Ident(String::from("__default")));
        Ok(const_statement(vec![(String::from("__default"), value)]))
    }

    // Statements

    fn statement(&mut self) -> PResult<Stmt> {
        self.enter()?;
        let result = self.statement_inner();
        self.leave();
        result
    }

    fn statement_inner(&mut self) -> PResult<Stmt> {
        if self.is_ident_named(0, "async")
            && matches!(self.tok_at(1).kind, TokenKind::Keyword("function"))
            && !self.tok_at(1).newline_before
        {
            self.advance();
            self.advance();
            let star = self.eat_punct("*");
            self.pending_async = true;
            let mut f = self.function_rest(true)?;
            f.is_generator = star;
            return Ok(Stmt::Function(Box::new(f)));
        }
        match self.tok().kind.clone() {
            TokenKind::Keyword("import")
                if self.module.is_some()
                    && !self.is_punct_at(1, "(")
                    && !self.is_punct_at(1, ".") =>
            {
                self.import_declaration()?;
                Ok(Stmt::Empty)
            }
            TokenKind::Keyword("export") if self.module.is_some() => self.export_declaration(),
            TokenKind::Punctuator("{") => Ok(Stmt::Block(self.block()?)),
            TokenKind::Punctuator(";") => {
                self.advance();
                Ok(Stmt::Empty)
            }
            TokenKind::Keyword("var") | TokenKind::Keyword("let") | TokenKind::Keyword("const") => {
                let kind = self.var_kind();
                let decls = self.declarators()?;
                self.semicolon()?;
                Ok(Stmt::Var(kind, decls))
            }
            TokenKind::Keyword("function") => {
                self.advance();
                let star = self.eat_punct("*");
                let mut f = self.function_rest(true)?;
                f.is_generator = star;
                Ok(Stmt::Function(Box::new(f)))
            }
            TokenKind::Keyword("class") => Ok(Stmt::Class(Box::new(self.class(true)?))),
            TokenKind::Keyword("if") => self.if_statement(),
            TokenKind::Keyword("for") => self.for_statement(),
            TokenKind::Keyword("while") => {
                self.advance();
                let test = self.paren_expression()?;
                Ok(Stmt::While(test, Box::new(self.statement()?)))
            }
            TokenKind::Keyword("do") => {
                self.advance();
                let body = Box::new(self.statement()?);
                self.expect_kw("while")?;
                let test = self.paren_expression()?;
                self.eat_punct(";");
                Ok(Stmt::DoWhile(body, test))
            }
            TokenKind::Keyword("return") => {
                self.advance();
                let value = if self.is_punct(";")
                    || self.is_punct("}")
                    || self.at_eof()
                    || self.tok().newline_before
                {
                    None
                } else {
                    Some(self.expression()?)
                };
                self.semicolon()?;
                Ok(Stmt::Return(value))
            }
            TokenKind::Keyword(k @ ("break" | "continue")) => {
                self.advance();
                let label = if !self.tok().newline_before
                    && matches!(self.tok().kind, TokenKind::Identifier(_))
                {
                    Some(self.identifier()?)
                } else {
                    None
                };
                self.semicolon()?;
                Ok(if k == "break" {
                    Stmt::Break(label)
                } else {
                    Stmt::Continue(label)
                })
            }
            TokenKind::Keyword("throw") => {
                let pos = self.pos_here();
                self.advance();
                if self.tok().newline_before {
                    return self.error("newline after throw");
                }
                let value = self.expression()?;
                self.semicolon()?;
                Ok(Stmt::Throw(value, pos))
            }
            TokenKind::Keyword("try") => self.try_statement(),
            TokenKind::Keyword("switch") => self.switch_statement(),
            TokenKind::Keyword("debugger") => {
                self.advance();
                self.semicolon()?;
                Ok(Stmt::Empty)
            }
            TokenKind::Identifier(label) if self.is_punct_at(1, ":") => {
                self.advance();
                self.advance();
                Ok(Stmt::Labeled(label, Box::new(self.statement()?)))
            }
            _ => {
                let expr = self.expression()?;
                self.semicolon()?;
                Ok(Stmt::Expr(expr))
            }
        }
    }

    fn block(&mut self) -> PResult<Vec<Stmt>> {
        self.expect_punct("{")?;
        let mut body = Vec::new();
        while !self.is_punct("}") {
            if self.at_eof() {
                return self.error("unterminated block");
            }
            body.push(self.statement()?);
        }
        self.advance();
        Ok(body)
    }

    fn paren_expression(&mut self) -> PResult<Expr> {
        self.expect_punct("(")?;
        let expr = self.expression()?;
        self.expect_punct(")")?;
        Ok(expr)
    }

    fn var_kind(&mut self) -> VarKind {
        match self.advance().kind {
            TokenKind::Keyword("let") => VarKind::Let,
            TokenKind::Keyword("const") => VarKind::Const,
            _ => VarKind::Var,
        }
    }

    fn declarators(&mut self) -> PResult<Vec<Declarator>> {
        let mut decls = Vec::new();
        loop {
            decls.push(self.declarator()?);
            if !self.eat_punct(",") {
                return Ok(decls);
            }
        }
    }

    fn declarator(&mut self) -> PResult<Declarator> {
        let target = self.binding()?;
        let init = if self.eat_punct("=") {
            Some(self.assignment()?)
        } else {
            None
        };
        Ok(Declarator { target, init })
    }

    fn if_statement(&mut self) -> PResult<Stmt> {
        self.advance();
        let test = self.paren_expression()?;
        let cons = Box::new(self.statement()?);
        let alt = if self.eat_kw("else") {
            Some(Box::new(self.statement()?))
        } else {
            None
        };
        Ok(Stmt::If(test, cons, alt))
    }

    fn for_statement(&mut self) -> PResult<Stmt> {
        self.advance();
        let is_await = self.in_async && self.is_ident_named(0, "await");
        if is_await {
            self.advance();
        }
        self.expect_punct("(")?;
        let mut init = None;
        if self.is_kw("var") || self.is_kw("let") || self.is_kw("const") {
            let kind = self.var_kind();
            let target = self.binding()?;
            if self.is_ident_named(0, "of") || self.is_kw("in") {
                return self.for_in_of(ForHead {
                    kind: Some(kind),
                    target,
                    is_await,
                });
            }
            let saved = self.no_in;
            self.no_in = true;
            let first_init = if self.eat_punct("=") {
                Some(self.assignment())
            } else {
                None
            };
            let mut decls = Vec::new();
            let mut result = Ok(());
            match first_init {
                Some(Ok(e)) => decls.push(Declarator {
                    target,
                    init: Some(e),
                }),
                Some(Err(e)) => result = Err(e),
                None => decls.push(Declarator { target, init: None }),
            }
            while result.is_ok() && self.eat_punct(",") {
                match self.declarator() {
                    Ok(d) => decls.push(d),
                    Err(e) => result = Err(e),
                }
            }
            self.no_in = saved;
            result?;
            init = Some(ForInit::Var(kind, decls));
        } else if !self.is_punct(";") {
            let saved = self.no_in;
            self.no_in = true;
            let expr = self.expression();
            self.no_in = saved;
            let expr = expr?;
            if self.is_ident_named(0, "of") || self.is_kw("in") {
                let target = self.to_pattern(expr)?;
                return self.for_in_of(ForHead {
                    kind: None,
                    target,
                    is_await,
                });
            }
            init = Some(ForInit::Expr(expr));
        }
        self.expect_punct(";")?;
        let test = if self.is_punct(";") {
            None
        } else {
            Some(self.expression()?)
        };
        self.expect_punct(";")?;
        let update = if self.is_punct(")") {
            None
        } else {
            Some(self.expression()?)
        };
        self.expect_punct(")")?;
        let body = Box::new(self.statement()?);
        Ok(Stmt::For {
            init,
            test,
            update,
            body,
        })
    }

    fn for_in_of(&mut self, head: ForHead) -> PResult<Stmt> {
        let is_of = self.is_ident_named(0, "of");
        self.advance();
        let right = if is_of {
            self.assignment()?
        } else {
            self.expression()?
        };
        self.expect_punct(")")?;
        let body = Box::new(self.statement()?);
        Ok(if is_of {
            Stmt::ForOf(head, right, body)
        } else {
            Stmt::ForIn(head, right, body)
        })
    }

    fn try_statement(&mut self) -> PResult<Stmt> {
        self.advance();
        let block = self.block()?;
        let mut param = None;
        let mut handler = None;
        let mut finalizer = None;
        if self.eat_kw("catch") {
            if self.eat_punct("(") {
                param = Some(self.binding()?);
                self.expect_punct(")")?;
            }
            handler = Some(self.block()?);
        }
        if self.eat_kw("finally") {
            finalizer = Some(self.block()?);
        }
        if handler.is_none() && finalizer.is_none() {
            return self.error("catch or finally expected");
        }
        Ok(Stmt::Try {
            block,
            param,
            handler,
            finalizer,
        })
    }

    fn switch_statement(&mut self) -> PResult<Stmt> {
        self.advance();
        let discriminant = self.paren_expression()?;
        self.expect_punct("{")?;
        let mut cases = Vec::new();
        while !self.eat_punct("}") {
            let test = if self.eat_kw("case") {
                Some(self.expression()?)
            } else {
                self.expect_kw("default")?;
                None
            };
            self.expect_punct(":")?;
            let mut body = Vec::new();
            while !self.is_kw("case") && !self.is_kw("default") && !self.is_punct("}") {
                if self.at_eof() {
                    return self.error("unterminated switch");
                }
                body.push(self.statement()?);
            }
            cases.push(SwitchCase { test, body });
        }
        Ok(Stmt::Switch(discriminant, cases))
    }

    // Bindings and functions

    fn binding(&mut self) -> PResult<Pattern> {
        self.enter()?;
        let result = self.binding_inner();
        self.leave();
        result
    }

    fn binding_inner(&mut self) -> PResult<Pattern> {
        if self.eat_punct("[") {
            let mut elements = Vec::new();
            let mut rest = None;
            while !self.eat_punct("]") {
                if self.eat_punct(",") {
                    elements.push(None);
                    continue;
                }
                if self.eat_punct("...") {
                    rest = Some(Box::new(self.binding()?));
                    self.expect_punct("]")?;
                    break;
                }
                elements.push(Some(self.binding_element()?));
                if !self.is_punct("]") {
                    self.expect_punct(",")?;
                }
            }
            return Ok(Pattern::Array { elements, rest });
        }
        if self.eat_punct("{") {
            let mut props = Vec::new();
            let mut rest = None;
            while !self.eat_punct("}") {
                if self.eat_punct("...") {
                    rest = Some(Box::new(self.binding()?));
                    self.expect_punct("}")?;
                    break;
                }
                let shorthand = matches!(self.tok().kind, TokenKind::Identifier(_))
                    && !self.is_punct_at(1, ":");
                let key = self.property_key()?;
                let value = if shorthand {
                    let PropKey::Name(name) = &key else {
                        return self.error("invalid shorthand");
                    };
                    let target = Pattern::Identifier(name.clone());
                    if self.eat_punct("=") {
                        Pattern::Default(Box::new(target), Box::new(self.assignment()?))
                    } else {
                        target
                    }
                } else {
                    self.expect_punct(":")?;
                    self.binding_element()?
                };
                props.push((key, value));
                if !self.is_punct("}") {
                    self.expect_punct(",")?;
                }
            }
            return Ok(Pattern::Object { props, rest });
        }
        Ok(Pattern::Identifier(self.identifier()?))
    }

    fn binding_element(&mut self) -> PResult<Pattern> {
        let target = self.binding()?;
        if self.eat_punct("=") {
            Ok(Pattern::Default(
                Box::new(target),
                Box::new(self.assignment()?),
            ))
        } else {
            Ok(target)
        }
    }

    /// Parses `(params) { body }` after the optional name.
    fn function_rest(&mut self, require_name: bool) -> PResult<Function> {
        let name = if matches!(self.tok().kind, TokenKind::Identifier(_)) {
            Some(self.identifier()?)
        } else if require_name {
            return self.error("function name expected");
        } else {
            None
        };
        self.function_tail(name)
    }

    fn function_tail(&mut self, name: Option<String>) -> PResult<Function> {
        let is_async = core::mem::take(&mut self.pending_async);
        let saved = core::mem::replace(&mut self.in_async, is_async);
        self.expect_punct("(")?;
        let result = self.params().and_then(|(params, rest)| {
            let body = self.function_body()?;
            Ok(Function {
                name,
                params,
                rest,
                body,
                is_arrow: false,
                is_generator: false,
                is_async,
            })
        });
        self.in_async = saved;
        result
    }

    /// Parses parameters up to and including the closing parenthesis.
    fn params(&mut self) -> PResult<(Vec<Pattern>, Option<Pattern>)> {
        let mut params = Vec::new();
        let mut rest = None;
        while !self.eat_punct(")") {
            if self.eat_punct("...") {
                rest = Some(self.binding()?);
                self.expect_punct(")")?;
                break;
            }
            params.push(self.binding_element()?);
            if !self.is_punct(")") {
                self.expect_punct(",")?;
            }
        }
        Ok((params, rest))
    }

    fn function_body(&mut self) -> PResult<Vec<Stmt>> {
        let saved = self.no_in;
        self.no_in = false;
        let body = self.block();
        self.no_in = saved;
        body
    }

    // Classes

    fn class(&mut self, require_name: bool) -> PResult<Class> {
        self.expect_kw("class")?;
        let name = if matches!(self.tok().kind, TokenKind::Identifier(_)) {
            Some(self.identifier()?)
        } else if require_name {
            return self.error("class name expected");
        } else {
            None
        };
        let superclass = if self.eat_kw("extends") {
            Some(self.lhs()?)
        } else {
            None
        };
        self.expect_punct("{")?;
        let mut members = Vec::new();
        while !self.eat_punct("}") {
            if self.eat_punct(";") {
                continue;
            }
            members.push(self.class_member()?);
        }
        Ok(Class {
            name,
            superclass,
            members,
        })
    }

    fn class_member(&mut self) -> PResult<ClassMember> {
        if self.is_ident_named(0, "static") && self.is_punct_at(1, "{") {
            self.advance();
            let saved = core::mem::replace(&mut self.in_async, false);
            let body = self.function_body();
            self.in_async = saved;
            let function = Function {
                name: None,
                params: Vec::new(),
                rest: None,
                body: body?,
                is_arrow: false,
                is_generator: false,
                is_async: false,
            };
            return Ok(ClassMember {
                key: PropKey::Name(String::new()),
                is_static: true,
                kind: MemberKind::StaticBlock,
                value: Some(Expr::Function(Box::new(function))),
            });
        }
        let mut is_static = false;
        if self.is_ident_named(0, "static")
            && !self.is_punct_at(1, "(")
            && !self.is_punct_at(1, "=")
        {
            self.advance();
            is_static = true;
        }
        let mut kind = MemberKind::Method;
        for (word, k) in [("get", MemberKind::Get), ("set", MemberKind::Set)] {
            if self.is_ident_named(0, word)
                && !self.is_punct_at(1, "(")
                && !self.is_punct_at(1, "=")
                && !self.is_punct_at(1, ";")
                && !self.is_punct_at(1, "}")
            {
                self.advance();
                kind = k;
            }
        }
        let is_async = self.eat_async_modifier();
        let star = self.eat_punct("*");
        let key = self.property_key()?;
        if self.is_punct("(") {
            if kind == MemberKind::Method
                && !is_static
                && matches!(&key, PropKey::Name(n) if n == "constructor")
            {
                kind = MemberKind::Constructor;
            }
            self.pending_async = is_async;
            let mut function = self.function_tail(None)?;
            function.is_generator = star;
            return Ok(ClassMember {
                key,
                is_static,
                kind,
                value: Some(Expr::Function(Box::new(function))),
            });
        }
        let value = if self.eat_punct("=") {
            Some(self.assignment()?)
        } else {
            None
        };
        self.semicolon()?;
        Ok(ClassMember {
            key,
            is_static,
            kind: MemberKind::Field,
            value,
        })
    }

    /// Consumes `async` before a method name, when it is a modifier and not a name.
    fn eat_async_modifier(&mut self) -> bool {
        if self.is_ident_named(0, "async")
            && !self.tok_at(1).newline_before
            && !["(", "=", ";", "}", ",", ":"]
                .iter()
                .any(|p| self.is_punct_at(1, p))
        {
            self.advance();
            return true;
        }
        false
    }

    fn property_key(&mut self) -> PResult<PropKey> {
        match self.tok().kind.clone() {
            TokenKind::String(s) => {
                self.advance();
                Ok(PropKey::Name(s))
            }
            TokenKind::Number(n) => {
                self.advance();
                Ok(PropKey::Number(n))
            }
            TokenKind::Punctuator("[") => {
                self.advance();
                let expr = self.assignment()?;
                self.expect_punct("]")?;
                Ok(PropKey::Computed(Box::new(expr)))
            }
            _ => match self.name()? {
                n if n.starts_with('#') => Ok(PropKey::Computed(Box::new(Expr::Ident(n)))),
                n => Ok(PropKey::Name(n)),
            },
        }
    }

    // Expressions

    fn expression(&mut self) -> PResult<Expr> {
        let first = self.assignment()?;
        if !self.is_punct(",") {
            return Ok(first);
        }
        let mut list = vec![first];
        while self.eat_punct(",") {
            list.push(self.assignment()?);
        }
        Ok(Expr::Sequence(list))
    }

    /// Whether the tokens at the cursor form an arrow function head.
    fn is_arrow(&self) -> bool {
        self.is_arrow_at(0)
    }

    fn is_arrow_at(&self, offset: usize) -> bool {
        if matches!(self.tok_at(offset).kind, TokenKind::Identifier(_)) {
            return self.is_punct_at(offset + 1, "=>");
        }
        if !self.is_punct_at(offset, "(") {
            return false;
        }
        let mut depth = 0usize;
        let mut i = self.pos + offset;
        while i < self.tokens.len() {
            match &self.tokens[i].kind {
                TokenKind::Punctuator("(" | "[" | "{") => depth += 1,
                TokenKind::Punctuator(")" | "]" | "}") => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(
                            self.tokens.get(i + 1).map(|t| &t.kind),
                            Some(TokenKind::Punctuator("=>"))
                        );
                    }
                }
                TokenKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn arrow(&mut self) -> PResult<Expr> {
        let is_async = core::mem::take(&mut self.pending_async);
        let saved = core::mem::replace(&mut self.in_async, is_async);
        let result = self.arrow_inner(is_async);
        self.in_async = saved;
        result
    }

    fn arrow_inner(&mut self, is_async: bool) -> PResult<Expr> {
        let (params, rest) = if self.eat_punct("(") {
            self.params()?
        } else {
            (vec![Pattern::Identifier(self.identifier()?)], None)
        };
        self.expect_punct("=>")?;
        let body = if self.is_punct("{") {
            self.function_body()?
        } else {
            vec![Stmt::Return(Some(self.assignment()?))]
        };
        Ok(Expr::Function(Box::new(Function {
            name: None,
            params,
            rest,
            body,
            is_arrow: true,
            is_generator: false,
            is_async,
        })))
    }

    fn assignment(&mut self) -> PResult<Expr> {
        self.enter()?;
        let result = self.assignment_inner();
        self.leave();
        result
    }

    fn assignment_inner(&mut self) -> PResult<Expr> {
        if self.is_ident_named(0, "async") && !self.tok_at(1).newline_before && self.is_arrow_at(1)
        {
            self.advance();
            self.pending_async = true;
            return self.arrow();
        }
        if self.is_kw("yield") {
            self.advance();
            let delegate = !self.tok().newline_before && self.eat_punct("*");
            let ends = self.tok().newline_before
                || matches!(
                    self.tok().kind,
                    TokenKind::Eof | TokenKind::Punctuator(")" | "]" | "}" | "," | ";" | ":")
                );
            let value = if ends && !delegate {
                None
            } else {
                Some(Box::new(self.assignment()?))
            };
            return Ok(Expr::Yield(value, delegate));
        }
        if self.is_arrow() {
            return self.arrow();
        }
        let left = self.conditional()?;
        if let TokenKind::Punctuator(op) = self.tok().kind {
            if ASSIGN_OPS.contains(&op) {
                let target = if op == "=" {
                    self.to_pattern(left)?
                } else {
                    match left {
                        Expr::Ident(name) => Pattern::Identifier(name),
                        e @ Expr::Member { .. } => Pattern::Expr(Box::new(e)),
                        _ => return self.error("invalid assignment target"),
                    }
                };
                self.advance();
                let value = self.assignment()?;
                return Ok(Expr::Assign(op, Box::new(target), Box::new(value)));
            }
        }
        Ok(left)
    }

    fn conditional(&mut self) -> PResult<Expr> {
        let test = self.binary(0)?;
        if !self.eat_punct("?") {
            return Ok(test);
        }
        let saved = self.no_in;
        self.no_in = false;
        let cons = self.assignment();
        self.no_in = saved;
        let cons = cons?;
        self.expect_punct(":")?;
        let alt = self.assignment()?;
        Ok(Expr::Conditional(
            Box::new(test),
            Box::new(cons),
            Box::new(alt),
        ))
    }

    fn binary_op(&self) -> Option<(&'static str, u8)> {
        let op = match &self.tok().kind {
            TokenKind::Punctuator(p) => *p,
            TokenKind::Keyword("instanceof") => "instanceof",
            TokenKind::Keyword("in") if !self.no_in => "in",
            _ => return None,
        };
        let prec = match op {
            "??" => 1,
            "||" => 2,
            "&&" => 3,
            "|" => 4,
            "^" => 5,
            "&" => 6,
            "==" | "!=" | "===" | "!==" => 7,
            "<" | ">" | "<=" | ">=" | "instanceof" | "in" => 8,
            "<<" | ">>" | ">>>" => 9,
            "+" | "-" => 10,
            "*" | "/" | "%" => 11,
            "**" => 12,
            _ => return None,
        };
        Some((op, prec))
    }

    fn binary(&mut self, min_prec: u8) -> PResult<Expr> {
        let mut left = self.unary()?;
        while let Some((op, prec)) = self.binary_op() {
            if prec < min_prec {
                break;
            }
            self.advance();
            // `**` is right associative, every other operator is left associative.
            let next_min = if op == "**" { prec } else { prec + 1 };
            let right = self.binary(next_min)?;
            left = if matches!(op, "&&" | "||" | "??") {
                Expr::Logical(op, Box::new(left), Box::new(right))
            } else {
                Expr::Binary(op, Box::new(left), Box::new(right))
            };
        }
        Ok(left)
    }

    fn unary(&mut self) -> PResult<Expr> {
        self.enter()?;
        let result = self.unary_inner();
        self.leave();
        result
    }

    fn unary_inner(&mut self) -> PResult<Expr> {
        if self.in_async && self.is_ident_named(0, "await") {
            self.advance();
            return Ok(Expr::Await(Box::new(self.unary()?)));
        }
        let op = match self.tok().kind {
            TokenKind::Punctuator(p @ ("!" | "~" | "+" | "-")) => Some(p),
            TokenKind::Keyword(k @ ("typeof" | "void" | "delete")) => Some(k),
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            return Ok(Expr::Unary(op, Box::new(self.unary()?)));
        }
        if let TokenKind::Punctuator(op @ ("++" | "--")) = self.tok().kind {
            self.advance();
            let arg = self.unary()?;
            return Ok(Expr::Update {
                op,
                prefix: true,
                arg: Box::new(arg),
            });
        }
        let expr = self.lhs()?;
        if let TokenKind::Punctuator(op @ ("++" | "--")) = self.tok().kind {
            if !self.tok().newline_before {
                self.advance();
                return Ok(Expr::Update {
                    op,
                    prefix: false,
                    arg: Box::new(expr),
                });
            }
        }
        Ok(expr)
    }

    fn arguments(&mut self) -> PResult<Vec<Expr>> {
        let mut args = Vec::new();
        while !self.eat_punct(")") {
            if self.eat_punct("...") {
                args.push(Expr::Spread(Box::new(self.assignment()?)));
            } else {
                args.push(self.assignment()?);
            }
            if !self.is_punct(")") {
                self.expect_punct(",")?;
            }
        }
        Ok(args)
    }

    /// Parses the expressions of the `${}` parts of a template.
    fn template_exprs(&mut self, sources: &[String]) -> PResult<Vec<Expr>> {
        let mut exprs = Vec::with_capacity(sources.len());
        for source in sources {
            let mut sub = Parser {
                tokens: tokenize(source)?,
                pos: 0,
                no_in: false,
                depth: self.depth,
                in_async: self.in_async,
                pending_async: false,
                module: None,
            };
            let e = sub.expression()?;
            if !sub.at_eof() {
                return self.error("unexpected token in template");
            }
            exprs.push(e);
        }
        Ok(exprs)
    }

    /// Parses member accesses and, when `calls` is true, calls.
    fn suffixes(&mut self, mut expr: Expr, calls: bool) -> PResult<Expr> {
        loop {
            if self.eat_punct(".") {
                let pos = self.pos_here();
                let name = self.name()?;
                expr = member(expr, member_prop(name), false, pos);
            } else if self.is_punct("[") {
                let pos = self.pos_here();
                self.advance();
                let index = self.expression()?;
                self.expect_punct("]")?;
                expr = member(expr, MemberProp::Computed(Box::new(index)), false, pos);
            } else if let (true, TokenKind::Template(strings, raws, sources)) =
                (calls, self.tok().kind.clone())
            {
                // A tagged template calls the tag with the strings and the values.
                let pos = self.pos_before();
                self.advance();
                let mut args = alloc::vec![Expr::TemplateObject(strings, raws)];
                args.extend(self.template_exprs(&sources)?);
                expr = Expr::Call {
                    callee: Box::new(expr),
                    args,
                    optional: false,
                    pos,
                };
            } else if calls && self.is_punct("(") {
                let pos = self.pos_before();
                self.advance();
                let args = self.arguments()?;
                expr = Expr::Call {
                    callee: Box::new(expr),
                    args,
                    optional: false,
                    pos,
                };
            } else if calls && self.is_punct("?.") {
                let pos = self.pos_before();
                self.advance();
                if self.eat_punct("(") {
                    let args = self.arguments()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                        optional: true,
                        pos,
                    };
                } else if self.eat_punct("[") {
                    let index = self.expression()?;
                    self.expect_punct("]")?;
                    expr = member(expr, MemberProp::Computed(Box::new(index)), true, pos);
                } else {
                    let name = self.name()?;
                    expr = member(expr, member_prop(name), true, pos);
                }
            } else {
                return Ok(expr);
            }
        }
    }

    fn lhs(&mut self) -> PResult<Expr> {
        let base = if self.is_kw("new") {
            self.new_expression()?
        } else {
            self.primary()?
        };
        self.suffixes(base, true)
    }

    fn new_expression(&mut self) -> PResult<Expr> {
        let pos = self.pos_here();
        self.expect_kw("new")?;
        let callee = if self.is_kw("new") {
            self.new_expression()?
        } else {
            self.primary()?
        };
        let callee = self.suffixes(callee, false)?;
        let args = if self.eat_punct("(") {
            self.arguments()?
        } else {
            Vec::new()
        };
        Ok(Expr::New(Box::new(callee), args, pos))
    }

    fn primary(&mut self) -> PResult<Expr> {
        match self.tok().kind.clone() {
            TokenKind::Number(n) => {
                self.advance();
                Ok(Expr::Number(n))
            }
            TokenKind::BigInt(digits) => {
                self.advance();
                Ok(Expr::BigInt(digits))
            }
            TokenKind::String(s) => {
                self.advance();
                Ok(Expr::String(s))
            }
            TokenKind::RegExp(pattern, flags) => {
                self.advance();
                Ok(Expr::RegExp(pattern, flags))
            }
            TokenKind::Template(strings, _, sources) => {
                self.advance();
                let exprs = self.template_exprs(&sources)?;
                Ok(Expr::Template(strings, exprs))
            }
            TokenKind::Identifier(name)
                if name == "async"
                    && matches!(self.tok_at(1).kind, TokenKind::Keyword("function"))
                    && !self.tok_at(1).newline_before =>
            {
                self.advance();
                self.advance();
                let star = self.eat_punct("*");
                self.pending_async = true;
                let mut f = self.function_rest(false)?;
                f.is_generator = star;
                Ok(Expr::Function(Box::new(f)))
            }
            TokenKind::Identifier(name) => {
                self.advance();
                Ok(Expr::Ident(name))
            }
            TokenKind::Keyword("this") => {
                self.advance();
                Ok(Expr::This)
            }
            TokenKind::Keyword("super") => {
                self.advance();
                Ok(Expr::Super)
            }
            TokenKind::Keyword("null") => {
                self.advance();
                Ok(Expr::Null)
            }
            TokenKind::Keyword("true") => {
                self.advance();
                Ok(Expr::Bool(true))
            }
            TokenKind::Keyword("false") => {
                self.advance();
                Ok(Expr::Bool(false))
            }
            TokenKind::Keyword("function") => {
                self.advance();
                let star = self.eat_punct("*");
                let mut f = self.function_rest(false)?;
                f.is_generator = star;
                Ok(Expr::Function(Box::new(f)))
            }
            TokenKind::Keyword("class") => Ok(Expr::Class(Box::new(self.class(false)?))),
            TokenKind::Punctuator("(") => {
                self.advance();
                let saved = self.no_in;
                self.no_in = false;
                let expr = self.expression();
                self.no_in = saved;
                let expr = expr?;
                self.expect_punct(")")?;
                Ok(expr)
            }
            TokenKind::Punctuator("[") => self.array_literal(),
            TokenKind::Punctuator("{") => self.object_literal(),
            _ => self.error("unexpected token"),
        }
    }

    fn array_literal(&mut self) -> PResult<Expr> {
        self.expect_punct("[")?;
        let saved = self.no_in;
        self.no_in = false;
        let mut elements = Vec::new();
        let mut result = Ok(());
        while !self.eat_punct("]") {
            if self.eat_punct(",") {
                elements.push(None);
                continue;
            }
            let element = if self.eat_punct("...") {
                self.assignment().map(|e| Expr::Spread(Box::new(e)))
            } else {
                self.assignment()
            };
            match element {
                Ok(e) => elements.push(Some(e)),
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
            if !self.is_punct("]") {
                if let Err(e) = self.expect_punct(",") {
                    result = Err(e);
                    break;
                }
            }
        }
        self.no_in = saved;
        result?;
        Ok(Expr::Array(elements))
    }

    fn object_literal(&mut self) -> PResult<Expr> {
        self.expect_punct("{")?;
        let saved = self.no_in;
        self.no_in = false;
        let mut props = Vec::new();
        let mut result = Ok(());
        while !self.eat_punct("}") {
            match self.property() {
                Ok(p) => props.push(p),
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
            if !self.is_punct("}") {
                if let Err(e) = self.expect_punct(",") {
                    result = Err(e);
                    break;
                }
            }
        }
        self.no_in = saved;
        result?;
        Ok(Expr::Object(props))
    }

    fn property(&mut self) -> PResult<Property> {
        if self.eat_punct("...") {
            return Ok(Property {
                key: PropKey::Name(String::new()),
                value: self.assignment()?,
                kind: PropKind::Spread,
                shorthand: false,
            });
        }
        let mut kind = PropKind::Init;
        for (word, k) in [("get", PropKind::Get), ("set", PropKind::Set)] {
            if self.is_ident_named(0, word)
                && !self.is_punct_at(1, ",")
                && !self.is_punct_at(1, ":")
                && !self.is_punct_at(1, "(")
                && !self.is_punct_at(1, "}")
                && !self.is_punct_at(1, "=")
            {
                self.advance();
                kind = k;
            }
        }
        let is_async = self.eat_async_modifier();
        let star = self.eat_punct("*");
        let is_ident = matches!(self.tok().kind, TokenKind::Identifier(_));
        let key = self.property_key()?;
        if self.is_punct("(") {
            self.pending_async = is_async;
            let mut function = self.function_tail(None)?;
            function.is_generator = star;
            return Ok(Property {
                key,
                value: Expr::Function(Box::new(function)),
                kind: if kind == PropKind::Init {
                    PropKind::Method
                } else {
                    kind
                },
                shorthand: false,
            });
        }
        if self.eat_punct(":") {
            return Ok(Property {
                key,
                value: self.assignment()?,
                kind: PropKind::Init,
                shorthand: false,
            });
        }
        let PropKey::Name(name) = &key else {
            return self.error("invalid shorthand property");
        };
        if !is_ident {
            return self.error("invalid shorthand property");
        }
        let mut value = Expr::Ident(name.clone());
        if self.eat_punct("=") {
            // Cover grammar for destructuring defaults, only valid once converted to a pattern.
            let default = self.assignment()?;
            value = Expr::Assign(
                "=",
                Box::new(Pattern::Identifier(name.clone())),
                Box::new(default),
            );
        }
        Ok(Property {
            key,
            value,
            kind: PropKind::Init,
            shorthand: true,
        })
    }

    /// Converts an already parsed expression into an assignment target.
    fn to_pattern(&self, expr: Expr) -> PResult<Pattern> {
        match expr {
            Expr::Ident(name) => Ok(Pattern::Identifier(name)),
            e @ Expr::Member { .. } => Ok(Pattern::Expr(Box::new(e))),
            Expr::Assign("=", target, value) => Ok(Pattern::Default(target, value)),
            Expr::Array(items) => {
                let mut elements = Vec::new();
                let mut rest = None;
                let count = items.len();
                for (i, item) in items.into_iter().enumerate() {
                    match item {
                        None => elements.push(None),
                        Some(Expr::Spread(inner)) if i + 1 == count => {
                            rest = Some(Box::new(self.to_pattern(*inner)?));
                        }
                        Some(e) => elements.push(Some(self.to_pattern(e)?)),
                    }
                }
                Ok(Pattern::Array { elements, rest })
            }
            Expr::Object(items) => {
                let mut props = Vec::new();
                let mut rest = None;
                for p in items {
                    match p.kind {
                        PropKind::Init => props.push((p.key, self.to_pattern(p.value)?)),
                        PropKind::Spread => rest = Some(Box::new(self.to_pattern(p.value)?)),
                        _ => return self.error("invalid assignment target"),
                    }
                }
                Ok(Pattern::Object { props, rest })
            }
            _ => self.error("invalid assignment target"),
        }
    }
}

/// A private name (`#x`) reads the hidden variable that holds its key.
fn member_prop(name: String) -> MemberProp {
    if name.starts_with('#') {
        MemberProp::Computed(Box::new(Expr::Ident(name)))
    } else {
        MemberProp::Name(name)
    }
}

fn member(object: Expr, prop: MemberProp, optional: bool, pos: Pos) -> Expr {
    Expr::Member {
        object: Box::new(object),
        prop,
        optional,
        pos,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(source: &str) -> Program {
        parse(source).unwrap_or_else(|e| panic!("{source}: {e}"))
    }

    fn expr(source: &str) -> Expr {
        match ok(source).body.into_iter().next().unwrap() {
            Stmt::Expr(e) => e,
            other => panic!("not an expression: {other:?}"),
        }
    }

    #[test]
    fn precedence_and_associativity() {
        assert_eq!(
            expr("1 + 2 * 3"),
            Expr::Binary(
                "+",
                Box::new(Expr::Number(1.0)),
                Box::new(Expr::Binary(
                    "*",
                    Box::new(Expr::Number(2.0)),
                    Box::new(Expr::Number(3.0))
                ))
            )
        );
        assert_eq!(
            expr("2 ** 3 ** 2"),
            Expr::Binary(
                "**",
                Box::new(Expr::Number(2.0)),
                Box::new(Expr::Binary(
                    "**",
                    Box::new(Expr::Number(3.0)),
                    Box::new(Expr::Number(2.0))
                ))
            )
        );
        assert!(matches!(expr("a || b && c"), Expr::Logical("||", _, _)));
    }

    #[test]
    fn declarations_and_destructuring() {
        ok("let a = 1, b; const {x, y: [z, ...r], ...o} = obj; var [p = 1, , q] = arr;");
        let program = ok("[a, b] = [b, a];");
        assert!(matches!(
            &program.body[0],
            Stmt::Expr(Expr::Assign("=", target, _)) if matches!(**target, Pattern::Array { .. })
        ));
    }

    #[test]
    fn functions_and_arrows() {
        ok("function f(a, b = 2, ...rest) { return a + b; }");
        let Expr::Function(f) = expr("(a, {b}) => a + b") else {
            panic!()
        };
        assert!(f.is_arrow);
        assert_eq!(f.params.len(), 2);
        assert!(matches!(expr("x => x * 2"), Expr::Function(_)));
        assert!(matches!(expr("(1 + 2) * 3"), Expr::Binary("*", _, _)));
    }

    #[test]
    fn control_flow() {
        ok("if (a) b(); else if (c) d(); else { e() }");
        ok("for (let i = 0; i < 10; i++) { if (i % 2) continue; else break; }");
        ok("for (const k in obj) {} for (const [a, b] of pairs) {} for (x of xs) ;");
        ok("for (var i = 0, n = a.length; i < n; i++) ;");
        ok("while (1) { do { x++ } while (x < 3) }");
        ok("switch (v) { case 1: a(); break; default: b() }");
        ok("try { f() } catch (e) { g(e) } finally { h() } try { f() } catch { }");
        ok("outer: for (;;) { break outer; }");
        ok("throw new Error('x');");
    }

    #[test]
    fn classes_and_objects() {
        ok("class A extends B { constructor(x) { super(x); } static s = 1; n; get v() { return 1 } set v(x) {} m() {} static f() {} }");
        ok("const o = { a, b: 2, [c]: 3, d() {}, get e() { return 1 }, set e(v) {}, ...rest, 'f': 1, 3: 4 };");
        ok("const o = {if: 1}; o.if; o.class;");
    }

    #[test]
    fn calls_members_and_optional_chaining() {
        assert!(matches!(expr("a.b[c](d, ...e)"), Expr::Call { .. }));
        assert!(matches!(
            expr("a?.b?.[c]?.(d)"),
            Expr::Call { optional: true, .. }
        ));
        assert!(matches!(expr("new A(1).b"), Expr::Member { .. }));
        assert!(matches!(expr("new new A()()"), Expr::New(..)));
        assert!(matches!(expr("a ? b : c ? d : e"), Expr::Conditional(..)));
    }

    #[test]
    fn automatic_semicolon_insertion() {
        let program = ok("let a = 1\nlet b = 2\nreturn_value\n++a");
        assert_eq!(program.body.len(), 4);
        ok("function f() { return\n1 }");
    }

    #[test]
    fn errors() {
        for bad in [
            "let", "1 +", "if (", "a = = 1", "{", "x => ", "1 = 2", "try {}", "f(1 2)",
        ] {
            assert!(parse(bad).is_err(), "should fail: {bad}");
        }
    }

    #[test]
    fn depth_limit() {
        let deep = "(".repeat(5000);
        assert!(parse(&deep).is_err());
    }
}
