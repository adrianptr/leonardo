//! Lexical analysis of JavaScript source text.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Reserved words recognised by the lexer.
const KEYWORDS: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

/// Punctuators ordered so that longer ones are matched first.
const PUNCTUATORS: &[&str] = &[
    ">>>=", "...", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "=>", "==", "!=",
    "<=", ">=", "&&", "||", "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    "<<", ">>", "**", "{", "}", "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%",
    "&", "|", "^", "!", "~", "?", ":", "=", ".",
];

/// The kind of a token.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Identifier(String),
    Keyword(&'static str),
    Number(f64),
    /// An integer literal with the n suffix, as written without the suffix.
    BigInt(String),
    String(String),
    /// A template literal: the text parts, their raw source and the source of each `${}` part.
    Template(Vec<String>, Vec<String>, Vec<String>),
    /// A regular expression literal: the pattern and the flags.
    RegExp(String, String),
    Punctuator(&'static str),
    Eof,
}

/// A token with the position where it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub line: u32,
    pub column: u32,
    /// True when a line terminator precedes the token (needed for semicolon insertion).
    pub newline_before: bool,
}

/// A lexical error with its position.
#[derive(Debug, Clone, PartialEq)]
pub struct LexError {
    pub message: &'static str,
    pub line: u32,
    pub column: u32,
}

impl fmt::Display for LexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}:{}", self.message, self.line, self.column)
    }
}

struct Lexer<'a> {
    chars: core::iter::Peekable<core::str::Chars<'a>>,
    rest: &'a str,
    line: u32,
    column: u32,
}

/// Splits `source` into tokens. The last token is always `Eof`.
pub fn tokenize(source: &str) -> Result<Vec<Token>, LexError> {
    let mut lexer = Lexer {
        chars: source.chars().peekable(),
        rest: source,
        line: 1,
        column: 1,
    };
    let mut tokens = Vec::new();
    loop {
        let newline_before = lexer.skip_trivia()?;
        let (line, column) = (lexer.line, lexer.column);
        let regex_allowed = match tokens.last().map(|t: &Token| &t.kind) {
            None => true,
            Some(TokenKind::Punctuator(p)) => !matches!(*p, ")" | "]" | "}"),
            Some(TokenKind::Keyword(k)) => {
                !matches!(*k, "this" | "super" | "null" | "true" | "false")
            }
            Some(_) => false,
        };
        let kind = lexer.next_kind(regex_allowed)?;
        let done = kind == TokenKind::Eof;
        tokens.push(Token {
            kind,
            line,
            column,
            newline_before,
        });
        if done {
            return Ok(tokens);
        }
    }
}

fn is_id_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_id_part(c: char) -> bool {
    is_id_start(c) || c.is_ascii_digit()
}

impl<'a> Lexer<'a> {
    fn error<T>(&self, message: &'static str) -> Result<T, LexError> {
        Err(LexError {
            message,
            line: self.line,
            column: self.column,
        })
    }

    fn peek(&mut self) -> Option<char> {
        self.chars.peek().copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.next()?;
        self.rest = &self.rest[c.len_utf8()..];
        if c == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(c)
    }

    /// Skips whitespace and comments. Returns whether a line terminator was seen.
    fn skip_trivia(&mut self) -> Result<bool, LexError> {
        let mut newline = false;
        loop {
            match self.peek() {
                Some('\n') | Some('\r') | Some('\u{2028}') | Some('\u{2029}') => {
                    newline = true;
                    self.bump();
                }
                Some(c) if c.is_whitespace() || c == '\u{feff}' => {
                    self.bump();
                }
                Some('/') if self.rest.starts_with("//") => {
                    while !matches!(self.peek(), Some('\n') | Some('\r') | None) {
                        self.bump();
                    }
                }
                Some('/') if self.rest.starts_with("/*") => {
                    self.bump();
                    self.bump();
                    loop {
                        if self.rest.starts_with("*/") {
                            self.bump();
                            self.bump();
                            break;
                        }
                        match self.bump() {
                            Some('\n') => newline = true,
                            Some(_) => {}
                            None => return self.error("unterminated comment"),
                        }
                    }
                }
                _ => return Ok(newline),
            }
        }
    }

    fn next_kind(&mut self, regex_allowed: bool) -> Result<TokenKind, LexError> {
        let c = match self.peek() {
            Some(c) => c,
            None => return Ok(TokenKind::Eof),
        };
        if is_id_start(c) {
            return Ok(self.identifier());
        }
        if c == '#' && self.rest[1..].starts_with(is_id_start) {
            // A private name is an identifier that keeps its `#`.
            self.bump();
            return Ok(match self.identifier() {
                TokenKind::Identifier(name) => TokenKind::Identifier(alloc::format!("#{name}")),
                TokenKind::Keyword(name) => TokenKind::Identifier(alloc::format!("#{name}")),
                other => other,
            });
        }
        if c.is_ascii_digit()
            || (c == '.' && self.rest[1..].starts_with(|d: char| d.is_ascii_digit()))
        {
            return self.number();
        }
        if c == '"' || c == '\'' {
            return self.string(c);
        }
        if c == '`' {
            return self.template();
        }
        if c == '/' && regex_allowed {
            return self.regexp();
        }
        for punctuator in PUNCTUATORS {
            if self.rest.starts_with(punctuator) {
                // `?.` followed by a digit is a conditional and a number, not optional chaining.
                if *punctuator == "?." && self.rest[2..].starts_with(|d: char| d.is_ascii_digit()) {
                    continue;
                }
                for _ in 0..punctuator.len() {
                    self.bump();
                }
                return Ok(TokenKind::Punctuator(punctuator));
            }
        }
        self.error("unexpected character")
    }

    fn regexp(&mut self) -> Result<TokenKind, LexError> {
        self.bump();
        let mut pattern = String::new();
        let mut in_class = false;
        loop {
            let Some(c) = self.bump() else {
                return self.error("unterminated regular expression");
            };
            match c {
                '\n' | '\r' | '\u{2028}' | '\u{2029}' => {
                    return self.error("unterminated regular expression")
                }
                '/' if !in_class => break,
                '[' => in_class = true,
                ']' => in_class = false,
                '\\' => {
                    pattern.push(c);
                    match self.bump() {
                        Some(n) if n != '\n' && n != '\r' => pattern.push(n),
                        _ => return self.error("unterminated regular expression"),
                    }
                    continue;
                }
                _ => {}
            }
            pattern.push(c);
        }
        let mut flags = String::new();
        while let Some(c) = self.peek() {
            if !is_id_part(c) {
                break;
            }
            flags.push(c);
            self.bump();
        }
        Ok(TokenKind::RegExp(pattern, flags))
    }

    fn identifier(&mut self) -> TokenKind {
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if !is_id_part(c) {
                break;
            }
            name.push(c);
            self.bump();
        }
        match KEYWORDS.iter().find(|k| **k == name) {
            Some(keyword) => TokenKind::Keyword(keyword),
            None => TokenKind::Identifier(name),
        }
    }

    fn number(&mut self) -> Result<TokenKind, LexError> {
        if self.rest.starts_with("0x") || self.rest.starts_with("0X") {
            return self.radix_number(16);
        }
        if self.rest.starts_with("0b") || self.rest.starts_with("0B") {
            return self.radix_number(2);
        }
        if self.rest.starts_with("0o") || self.rest.starts_with("0O") {
            return self.radix_number(8);
        }
        let mut text = String::new();
        self.digits(&mut text);
        if self.peek() == Some('.') {
            text.push('.');
            self.bump();
            self.digits(&mut text);
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            text.push('e');
            self.bump();
            if let Some(sign @ ('+' | '-')) = self.peek() {
                text.push(sign);
                self.bump();
            }
            let before = text.len();
            self.digits(&mut text);
            if text.len() == before {
                return self.error("missing exponent digits");
            }
        }
        if self.peek() == Some('n') && !text.contains(['.', 'e']) {
            self.bump();
            if self.peek().is_some_and(is_id_start) {
                return self.error("identifier directly after number");
            }
            return Ok(TokenKind::BigInt(text));
        }
        if self.peek().is_some_and(is_id_start) {
            return self.error("identifier directly after number");
        }
        match parse_f64(&text) {
            Some(value) => Ok(TokenKind::Number(value)),
            None => self.error("invalid number"),
        }
    }

    fn digits(&mut self, out: &mut String) {
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                out.push(c);
                self.bump();
            } else if c == '_' {
                self.bump();
            } else {
                break;
            }
        }
    }

    fn radix_number(&mut self, radix: u32) -> Result<TokenKind, LexError> {
        self.bump();
        self.bump();
        let mut value = 0f64;
        let mut count = 0;
        let mut digits = String::new();
        while let Some(c) = self.peek() {
            if c == '_' {
                self.bump();
                continue;
            }
            match c.to_digit(radix) {
                Some(d) => {
                    value = value * radix as f64 + d as f64;
                    digits.push(c);
                    count += 1;
                    self.bump();
                }
                None => break,
            }
        }
        if count == 0 {
            return self.error("missing digits");
        }
        if self.peek() == Some('n') {
            self.bump();
            if self.peek().is_some_and(is_id_start) {
                return self.error("identifier directly after number");
            }
            let prefix = match radix {
                16 => "0x",
                8 => "0o",
                _ => "0b",
            };
            return Ok(TokenKind::BigInt(alloc::format!("{prefix}{digits}")));
        }
        if self.peek().is_some_and(is_id_start) {
            return self.error("identifier directly after number");
        }
        Ok(TokenKind::Number(value))
    }

    fn string(&mut self, quote: char) -> Result<TokenKind, LexError> {
        self.bump();
        let mut value = String::new();
        loop {
            match self.bump() {
                None | Some('\n') => return self.error("unterminated string"),
                Some(c) if c == quote => return Ok(TokenKind::String(value)),
                Some('\\') => value.push(self.escape()?),
                Some(c) => value.push(c),
            }
        }
    }

    fn template(&mut self) -> Result<TokenKind, LexError> {
        self.bump();
        let mut strings = Vec::new();
        let mut raws = Vec::new();
        let mut sources = Vec::new();
        let mut text = String::new();
        let mut raw = String::new();
        loop {
            match self.bump() {
                None => return self.error("unterminated template"),
                Some('`') => {
                    strings.push(text);
                    raws.push(raw);
                    return Ok(TokenKind::Template(strings, raws, sources));
                }
                Some('\\') => {
                    let before = self.rest;
                    text.push(self.escape()?);
                    raw.push('\\');
                    raw.push_str(&before[..before.len() - self.rest.len()]);
                }
                Some('$') if self.peek() == Some('{') => {
                    self.bump();
                    strings.push(core::mem::take(&mut text));
                    raws.push(core::mem::take(&mut raw));
                    let mut source = String::new();
                    self.copy_braced(&mut source, 0)?;
                    sources.push(source);
                }
                Some('\r') => {
                    // Line breaks are normalized to a line feed.
                    if self.peek() == Some('\n') {
                        self.bump();
                    }
                    text.push('\n');
                    raw.push('\n');
                }
                Some(c) => {
                    text.push(c);
                    raw.push(c);
                }
            }
        }
    }

    /// Copies the source of a `${}` part, up to its closing brace.
    fn copy_braced(&mut self, out: &mut String, nesting: u32) -> Result<(), LexError> {
        if nesting > MAX_TEMPLATE_NESTING {
            return self.error("templates nested too deeply");
        }
        let mut depth = 0u32;
        loop {
            match self.bump() {
                None => return self.error("unterminated template"),
                Some('}') if depth == 0 => return Ok(()),
                Some(c @ ('{' | '}')) => {
                    depth = if c == '{' { depth + 1 } else { depth - 1 };
                    out.push(c);
                }
                Some(q @ ('\'' | '"')) => {
                    out.push(q);
                    loop {
                        match self.bump() {
                            None | Some('\n') => return self.error("unterminated string"),
                            Some(c) => {
                                out.push(c);
                                if c == '\\' {
                                    out.extend(self.bump());
                                } else if c == q {
                                    break;
                                }
                            }
                        }
                    }
                }
                Some('`') => {
                    out.push('`');
                    self.copy_template(out, nesting + 1)?;
                }
                Some(c) => out.push(c),
            }
        }
    }

    /// Copies a nested template, after its opening backtick, through its closing one.
    fn copy_template(&mut self, out: &mut String, nesting: u32) -> Result<(), LexError> {
        loop {
            match self.bump() {
                None => return self.error("unterminated template"),
                Some('`') => {
                    out.push('`');
                    return Ok(());
                }
                Some('\\') => {
                    out.push('\\');
                    out.extend(self.bump());
                }
                Some('$') if self.peek() == Some('{') => {
                    self.bump();
                    out.push_str("${");
                    self.copy_braced(out, nesting)?;
                    out.push('}');
                }
                Some(c) => out.push(c),
            }
        }
    }

    fn escape(&mut self) -> Result<char, LexError> {
        match self.bump() {
            Some('n') => Ok('\n'),
            Some('r') => Ok('\r'),
            Some('t') => Ok('\t'),
            Some('b') => Ok('\u{8}'),
            Some('f') => Ok('\u{c}'),
            Some('v') => Ok('\u{b}'),
            Some('0') => Ok('\0'),
            Some('x') => self.hex_escape(2),
            Some('u') => {
                if self.peek() == Some('{') {
                    self.bump();
                    let mut code = 0u32;
                    loop {
                        match self.bump() {
                            Some('}') => break,
                            Some(c) => match c.to_digit(16) {
                                Some(d) => code = code.saturating_mul(16).saturating_add(d),
                                None => return self.error("invalid unicode escape"),
                            },
                            None => return self.error("invalid unicode escape"),
                        }
                    }
                    char::from_u32(code).map_or_else(|| self.error("invalid unicode escape"), Ok)
                } else {
                    self.hex_escape(4)
                }
            }
            Some(c) => Ok(c),
            None => self.error("unterminated string"),
        }
    }

    fn hex_escape(&mut self, digits: u32) -> Result<char, LexError> {
        let mut code = 0u32;
        for _ in 0..digits {
            match self.bump().and_then(|c| c.to_digit(16)) {
                Some(d) => code = code * 16 + d,
                None => return self.error("invalid escape"),
            }
        }
        // Lone surrogates cannot be represented in a Rust string.
        char::from_u32(code).map_or_else(|| self.error("unsupported surrogate escape"), Ok)
    }
}

/// Parses an unsigned decimal literal such as `12`, `1.5`, `.5` or `2e-3`.
pub(crate) fn parse_decimal(text: &str) -> Option<f64> {
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().ok()?),
        None => (text, 0),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    let mut value = 0f64;
    for c in int_part.chars().chain(frac_part.chars()) {
        value = value * 10.0 + c.to_digit(10)? as f64;
    }
    let scale = exponent.saturating_sub(frac_part.len() as i32);
    // Dividing by an exact power of ten rounds better than multiplying by an inexact one.
    Some(if scale < 0 {
        value / pow10(scale.unsigned_abs())
    } else {
        value * pow10(scale as u32)
    })
}

/// How deep templates may nest inside each other.
const MAX_TEMPLATE_NESTING: u32 = 50;

fn parse_f64(text: &str) -> Option<f64> {
    parse_decimal(text)
}

fn pow10(exp: u32) -> f64 {
    let mut result = 1f64;
    let mut base = 10f64;
    let mut n = exp;
    while n > 0 {
        if n & 1 == 1 {
            result *= base;
        }
        base *= base;
        n >>= 1;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn kinds(source: &str) -> Vec<TokenKind> {
        tokenize(source)
            .unwrap()
            .into_iter()
            .map(|t| t.kind)
            .collect()
    }

    #[test]
    fn keywords_identifiers_and_punctuators() {
        assert_eq!(
            kinds("let x = a?.b ?? 1;"),
            vec![
                TokenKind::Keyword("let"),
                TokenKind::Identifier("x".into()),
                TokenKind::Punctuator("="),
                TokenKind::Identifier("a".into()),
                TokenKind::Punctuator("?."),
                TokenKind::Identifier("b".into()),
                TokenKind::Punctuator("??"),
                TokenKind::Number(1.0),
                TokenKind::Punctuator(";"),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn numbers() {
        assert_eq!(
            kinds("0x1F 0b101 0o17 1_000")[..4],
            [
                TokenKind::Number(31.0),
                TokenKind::Number(5.0),
                TokenKind::Number(15.0),
                TokenKind::Number(1000.0),
            ]
        );
        assert_eq!(
            kinds("1.5 .5 2e3")[..3],
            [
                TokenKind::Number(1.5),
                TokenKind::Number(0.5),
                TokenKind::Number(2000.0),
            ]
        );
    }

    #[test]
    fn decimal_literals_are_correctly_rounded() {
        assert_eq!(
            kinds("0.3 0.1 1e22 2.5e-5")[..4],
            [
                TokenKind::Number(0.3),
                TokenKind::Number(0.1),
                TokenKind::Number(1e22),
                TokenKind::Number(2.5e-5),
            ]
        );
    }

    #[test]
    fn strings_and_escapes() {
        assert_eq!(
            kinds(r#"'a\n' "\u0041\x42\u{43}""#)[..2],
            [
                TokenKind::String("a\n".into()),
                TokenKind::String("ABC".into())
            ]
        );
    }

    #[test]
    fn comments_and_newlines() {
        let tokens = tokenize("a // c\n/* x\ny */ b").unwrap();
        assert!(!tokens[0].newline_before);
        assert!(tokens[1].newline_before);
        assert_eq!((tokens[1].line, tokens[1].column), (3, 6));
    }

    #[test]
    fn errors() {
        assert!(tokenize("'abc").is_err());
        assert!(tokenize("/* open").is_err());
        assert!(tokenize("3abc").is_err());
        assert!(tokenize("@").is_err());
    }
}
