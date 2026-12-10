//! Regular expressions.
//!
//! A pattern is parsed into a tree, compiled to a small instruction set and run
//! by a backtracking matcher over UTF-16 text. The matcher keeps its own
//! backtrack stack, so nesting never uses the native stack, and it spends a
//! step budget so a pattern that backtracks forever ends with an error instead
//! of stopping the engine.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// Longest compiled program, in instructions.
const MAX_PROGRAM: usize = 100_000;
/// Instructions one match attempt may run.
const MAX_STEPS: u64 = 20_000_000;
/// Entries the backtrack stack may hold.
const MAX_STACK: usize = 4_000_000;
/// Deepest nesting of groups in a pattern.
const MAX_NESTING: usize = 200;

const UNSET: usize = usize::MAX;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    pub global: bool,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub unicode: bool,
    pub sticky: bool,
    pub indices: bool,
}

impl Flags {
    pub fn parse(text: &str) -> Option<Flags> {
        let mut f = Flags::default();
        for c in text.chars() {
            let slot = match c {
                'g' => &mut f.global,
                'i' => &mut f.ignore_case,
                'm' => &mut f.multiline,
                's' => &mut f.dot_all,
                'u' => &mut f.unicode,
                'y' => &mut f.sticky,
                'd' => &mut f.indices,
                _ => return None,
            };
            if *slot {
                return None;
            }
            *slot = true;
        }
        Some(f)
    }
}

/// Why a match attempt gave up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooComplex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prop {
    Letter,
    Upper,
    Lower,
    Number,
    Space,
}

impl Prop {
    fn test(self, c: u32) -> bool {
        let Some(ch) = char::from_u32(c) else {
            return false;
        };
        match self {
            Prop::Letter => ch.is_alphabetic(),
            Prop::Upper => ch.is_uppercase(),
            Prop::Lower => ch.is_lowercase(),
            Prop::Number => ch.is_numeric(),
            Prop::Space => ch.is_whitespace(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Class {
    negate: bool,
    ranges: Vec<(u32, u32)>,
    props: Vec<(Prop, bool)>,
}

impl Class {
    fn raw_contains(&self, c: u32) -> bool {
        self.ranges.iter().any(|&(lo, hi)| lo <= c && c <= hi)
            || self.props.iter().any(|&(p, neg)| p.test(c) != neg)
    }

    fn matches(&self, c: u32, ignore_case: bool) -> bool {
        let mut hit = self.raw_contains(c);
        if !hit && ignore_case {
            hit = self.raw_contains(canon(c)) || self.raw_contains(upper(c));
        }
        hit != self.negate
    }
}

#[derive(Debug)]
enum Node {
    Empty,
    Char(u32),
    Any,
    Class(Class),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Group(Box<Node>, Option<usize>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: Option<u32>,
        greedy: bool,
    },
    Bol,
    Eol,
    WordBoundary(bool),
    BackRef(usize),
    NamedRef(String),
    Look {
        behind: bool,
        negate: bool,
        node: Box<Node>,
    },
}

#[derive(Debug, Clone, Copy)]
enum Inst {
    Char(u32),
    Any,
    Class(usize),
    Split(usize, usize),
    Jump(usize),
    Save(usize),
    Bol,
    Eol,
    WordBoundary(bool),
    BackRef(usize),
    Look {
        behind: bool,
        negate: bool,
        end: usize,
    },
    LookEnd,
    LoopStart(usize),
    LoopCheck(usize),
    Match,
}

#[derive(Debug)]
pub struct Regex {
    prog: Vec<Inst>,
    classes: Vec<Class>,
    flags: Flags,
    groups: usize,
    names: Vec<(String, usize)>,
    loops: usize,
    /// A unit every match must start with, used to skip ahead quickly.
    first: Option<u16>,
}

// Character helpers

fn canon(c: u32) -> u32 {
    if c < 128 {
        return if (b'A' as u32..=b'Z' as u32).contains(&c) {
            c + 32
        } else {
            c
        };
    }
    let Some(ch) = char::from_u32(c) else {
        return c;
    };
    let mut it = ch.to_lowercase();
    match (it.next(), it.next()) {
        (Some(l), None) => l as u32,
        _ => c,
    }
}

fn upper(c: u32) -> u32 {
    let Some(ch) = char::from_u32(c) else {
        return c;
    };
    let mut it = ch.to_uppercase();
    match (it.next(), it.next()) {
        (Some(u), None) => u as u32,
        _ => c,
    }
}

fn is_line_terminator(c: u32) -> bool {
    matches!(c, 0x0A | 0x0D | 0x2028 | 0x2029)
}

fn is_word(c: u32) -> bool {
    c < 128 && ((c as u8).is_ascii_alphanumeric() || c == u32::from(b'_'))
}

const DIGIT: &[(u32, u32)] = &[(0x30, 0x39)];
const WORD: &[(u32, u32)] = &[(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)];
const SPACE: &[(u32, u32)] = &[
    (0x09, 0x0D),
    (0x20, 0x20),
    (0xA0, 0xA0),
    (0x1680, 0x1680),
    (0x2000, 0x200A),
    (0x2028, 0x2029),
    (0x202F, 0x202F),
    (0x205F, 0x205F),
    (0x3000, 0x3000),
    (0xFEFF, 0xFEFF),
];

fn complement(ranges: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut next = 0;
    for &(lo, hi) in ranges {
        if lo > next {
            out.push((next, lo - 1));
        }
        next = hi + 1;
    }
    if next <= 0x10FFFF {
        out.push((next, 0x10FFFF));
    }
    out
}

// Parser

struct Parser<'a> {
    src: &'a [u32],
    pos: usize,
    unicode: bool,
    groups: usize,
    total_groups: usize,
    names: Vec<(String, usize)>,
    has_named: bool,
    depth: usize,
}

type PResult<T> = Result<T, &'static str>;

impl Parser<'_> {
    fn peek(&self) -> Option<u32> {
        self.src.get(self.pos).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c as u32) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn looking_at(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(i, c)| self.src.get(self.pos + i) == Some(&(c as u32)))
    }

    fn disjunction(&mut self) -> PResult<Node> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err("regular expression is nested too deeply");
        }
        let mut alts = alloc::vec![self.alternative()?];
        while self.eat('|') {
            alts.push(self.alternative()?);
        }
        self.depth -= 1;
        Ok(if alts.len() == 1 {
            alts.pop().expect("one")
        } else {
            Node::Alt(alts)
        })
    }

    fn alternative(&mut self) -> PResult<Node> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == u32::from(b'|') || c == u32::from(b')') {
                break;
            }
            items.push(self.term()?);
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().expect("one"),
            _ => Node::Seq(items),
        })
    }

    fn term(&mut self) -> PResult<Node> {
        let c = self.peek().expect("checked");
        let ch = char::from_u32(c).unwrap_or('\u{FFFD}');
        let atom = match ch {
            '^' => {
                self.pos += 1;
                return Ok(Node::Bol);
            }
            '$' => {
                self.pos += 1;
                return Ok(Node::Eol);
            }
            '*' | '+' | '?' => return Err("nothing to repeat"),
            '{' if self.unicode || self.quantifier_ahead() => return Err("nothing to repeat"),
            '(' => self.group()?,
            '.' => {
                self.pos += 1;
                Node::Any
            }
            '[' => self.class()?,
            '\\' => {
                if self.looking_at("\\b") {
                    self.pos += 2;
                    return Ok(Node::WordBoundary(true));
                }
                if self.looking_at("\\B") {
                    self.pos += 2;
                    return Ok(Node::WordBoundary(false));
                }
                self.pos += 1;
                self.atom_escape()?
            }
            ')' => return Err("unmatched parenthesis"),
            ']' | '}' if self.unicode => return Err("lone quantifier bracket"),
            _ => {
                self.pos += 1;
                Node::Char(c)
            }
        };
        self.quantifier(atom)
    }

    /// True when the text at the cursor is a well formed `{n}`, `{n,}` or `{n,m}`.
    fn quantifier_ahead(&self) -> bool {
        let mut i = self.pos + 1;
        let digits = |i: &mut usize| {
            let start = *i;
            while self.src.get(*i).is_some_and(|c| (0x30..=0x39).contains(c)) {
                *i += 1;
            }
            *i > start
        };
        if !digits(&mut i) {
            return false;
        }
        if self.src.get(i) == Some(&u32::from(b',')) {
            i += 1;
            digits(&mut i);
        }
        self.src.get(i) == Some(&u32::from(b'}'))
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.pos;
        let mut n: u32 = 0;
        while let Some(c) = self.peek().filter(|c| (0x30..=0x39).contains(c)) {
            n = n.saturating_mul(10).saturating_add(c - 0x30);
            self.pos += 1;
        }
        (self.pos > start).then_some(n)
    }

    fn quantifier(&mut self, atom: Node) -> PResult<Node> {
        let (min, max) = match self.peek().and_then(char::from_u32) {
            Some('*') => {
                self.pos += 1;
                (0, None)
            }
            Some('+') => {
                self.pos += 1;
                (1, None)
            }
            Some('?') => {
                self.pos += 1;
                (0, Some(1))
            }
            Some('{') if self.quantifier_ahead() => {
                self.pos += 1;
                let min = self.number().unwrap_or(0);
                let max = if self.eat(',') {
                    self.number()
                } else {
                    Some(min)
                };
                self.pos += 1;
                if max.is_some_and(|m| m < min) {
                    return Err("numbers out of order in quantifier");
                }
                (min, max)
            }
            _ => return Ok(atom),
        };
        let greedy = !self.eat('?');
        if matches!(atom, Node::Bol | Node::Eol | Node::WordBoundary(_)) {
            return Err("nothing to repeat");
        }
        Ok(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
            greedy,
        })
    }

    fn group(&mut self) -> PResult<Node> {
        self.pos += 1;
        let mut capture = None;
        let mut look = None;
        if self.eat('?') {
            if self.eat(':') {
            } else if self.eat('=') {
                look = Some((false, false));
            } else if self.eat('!') {
                look = Some((false, true));
            } else if self.looking_at("<=") {
                self.pos += 2;
                look = Some((true, false));
            } else if self.looking_at("<!") {
                self.pos += 2;
                look = Some((true, true));
            } else if self.eat('<') {
                let mut name = String::new();
                loop {
                    let Some(c) = self.peek().and_then(char::from_u32) else {
                        return Err("invalid group name");
                    };
                    self.pos += 1;
                    if c == '>' {
                        break;
                    }
                    if !(c.is_alphanumeric() || c == '_' || c == '$') {
                        return Err("invalid group name");
                    }
                    name.push(c);
                }
                if name.is_empty() || self.names.iter().any(|(n, _)| *n == name) {
                    return Err("invalid or duplicate group name");
                }
                self.groups += 1;
                self.names.push((name, self.groups));
                capture = Some(self.groups);
            } else {
                return Err("invalid group");
            }
        } else {
            self.groups += 1;
            capture = Some(self.groups);
        }
        let inner = self.disjunction()?;
        if !self.eat(')') {
            return Err("unterminated group");
        }
        Ok(match look {
            Some((behind, negate)) => Node::Look {
                behind,
                negate,
                node: Box::new(inner),
            },
            None => Node::Group(Box::new(inner), capture),
        })
    }

    fn atom_escape(&mut self) -> PResult<Node> {
        let Some(c) = self.peek() else {
            return Err("pattern ends with a backslash");
        };
        let ch = char::from_u32(c).unwrap_or('\u{FFFD}');
        match ch {
            '1'..='9' => {
                let save = self.pos;
                let n = self.number().unwrap_or(0) as usize;
                if n <= self.total_groups {
                    return Ok(Node::BackRef(n));
                }
                if self.unicode {
                    return Err("invalid escape");
                }
                self.pos = save;
                // Legacy octal escape, or the digit itself.
                if ch <= '7' {
                    let mut v = 0;
                    let mut count = 0;
                    while let Some(d) = self.peek().filter(|d| (0x30..=0x37).contains(d)) {
                        if count == 3 || v * 8 + (d - 0x30) > 255 {
                            break;
                        }
                        v = v * 8 + (d - 0x30);
                        self.pos += 1;
                        count += 1;
                    }
                    return Ok(Node::Char(v));
                }
                self.pos += 1;
                Ok(Node::Char(c))
            }
            'k' if self.unicode || self.has_named => {
                self.pos += 1;
                if !self.eat('<') {
                    return Err("invalid named reference");
                }
                let mut name = String::new();
                loop {
                    let Some(c) = self.peek().and_then(char::from_u32) else {
                        return Err("invalid named reference");
                    };
                    self.pos += 1;
                    if c == '>' {
                        break;
                    }
                    name.push(c);
                }
                Ok(Node::NamedRef(name))
            }
            'd' | 'D' | 'w' | 'W' | 's' | 'S' | 'p' | 'P' => {
                let mut class = Class::default();
                self.class_escape_set(&mut class)?;
                Ok(Node::Class(class))
            }
            _ => Ok(Node::Char(self.char_escape()?)),
        }
    }

    /// Adds the set named by `\d`, `\w`, `\s`, `\p{..}` and their negations.
    fn class_escape_set(&mut self, class: &mut Class) -> PResult<()> {
        let c = self.peek().and_then(char::from_u32).expect("checked");
        self.pos += 1;
        let (set, negated): (&[(u32, u32)], bool) = match c {
            'd' => (DIGIT, false),
            'D' => (DIGIT, true),
            'w' => (WORD, false),
            'W' => (WORD, true),
            's' => (SPACE, false),
            'S' => (SPACE, true),
            _ => {
                if !self.unicode {
                    // Without the u flag `\p` is just the letter.
                    class.ranges.push((c as u32, c as u32));
                    return Ok(());
                }
                if !self.eat('{') {
                    return Err("invalid property escape");
                }
                let mut name = String::new();
                loop {
                    let Some(n) = self.peek().and_then(char::from_u32) else {
                        return Err("invalid property escape");
                    };
                    self.pos += 1;
                    if n == '}' {
                        break;
                    }
                    name.push(n);
                }
                let prop = match name.as_str() {
                    "L" | "Letter" | "Alphabetic" | "Alpha" => Prop::Letter,
                    "Lu" | "Uppercase_Letter" | "Uppercase" => Prop::Upper,
                    "Ll" | "Lowercase_Letter" | "Lowercase" => Prop::Lower,
                    "N" | "Number" | "Nd" | "Decimal_Number" => Prop::Number,
                    "White_Space" | "space" => Prop::Space,
                    _ => return Err("unsupported property name"),
                };
                class.props.push((prop, c == 'P'));
                return Ok(());
            }
        };
        if negated {
            class.ranges.extend(complement(set));
        } else {
            class.ranges.extend_from_slice(set);
        }
        Ok(())
    }

    /// A single character escape, after the backslash.
    fn char_escape(&mut self) -> PResult<u32> {
        let c = self.peek().ok_or("pattern ends with a backslash")?;
        self.pos += 1;
        let ch = char::from_u32(c).unwrap_or('\u{FFFD}');
        Ok(match ch {
            't' => 9,
            'n' => 10,
            'v' => 11,
            'f' => 12,
            'r' => 13,
            '0' if !self.peek().is_some_and(|d| (0x30..=0x39).contains(&d)) => 0,
            'c' => match self.peek().and_then(char::from_u32) {
                Some(l) if l.is_ascii_alphabetic() => {
                    self.pos += 1;
                    l as u32 % 32
                }
                _ if self.unicode => return Err("invalid control escape"),
                _ => {
                    self.pos -= 1;
                    u32::from(b'\\')
                }
            },
            'x' => match self.hex(2) {
                Some(v) => v,
                None if self.unicode => return Err("invalid escape"),
                None => u32::from(b'x'),
            },
            'u' => {
                if self.unicode && self.eat('{') {
                    let mut v: u32 = 0;
                    let mut count = 0;
                    while let Some(d) = self.peek().and_then(|d| char::from_u32(d)?.to_digit(16)) {
                        v = v.saturating_mul(16).saturating_add(d);
                        self.pos += 1;
                        count += 1;
                    }
                    if count == 0 || !self.eat('}') || v > 0x10FFFF {
                        return Err("invalid unicode escape");
                    }
                    v
                } else {
                    match self.hex(4) {
                        Some(hi) => {
                            if self.unicode
                                && (0xD800..0xDC00).contains(&hi)
                                && self.looking_at("\\u")
                            {
                                let save = self.pos;
                                self.pos += 2;
                                match self.hex(4) {
                                    Some(lo) if (0xDC00..0xE000).contains(&lo) => {
                                        0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                                    }
                                    _ => {
                                        self.pos = save;
                                        hi
                                    }
                                }
                            } else {
                                hi
                            }
                        }
                        None if self.unicode => return Err("invalid unicode escape"),
                        None => u32::from(b'u'),
                    }
                }
            }
            c if self.unicode && c.is_ascii_alphanumeric() => return Err("invalid escape"),
            _ => c,
        })
    }

    fn hex(&mut self, digits: usize) -> Option<u32> {
        let mut v = 0;
        for i in 0..digits {
            let d = char::from_u32(*self.src.get(self.pos + i)?)?.to_digit(16)?;
            v = v * 16 + d;
        }
        self.pos += digits;
        Some(v)
    }

    fn class(&mut self) -> PResult<Node> {
        self.pos += 1;
        let mut class = Class {
            negate: self.eat('^'),
            ..Class::default()
        };
        loop {
            let Some(c) = self.peek() else {
                return Err("unterminated character class");
            };
            if c == u32::from(b']') {
                self.pos += 1;
                break;
            }
            let lo = self.class_atom(&mut class)?;
            if self.peek() == Some(u32::from(b'-'))
                && self.src.get(self.pos + 1) != Some(&u32::from(b']'))
            {
                if let Some(lo) = lo {
                    self.pos += 1;
                    let mut scratch = Class::default();
                    match self.class_atom(&mut scratch)? {
                        Some(hi) => {
                            if hi < lo {
                                return Err("range out of order in character class");
                            }
                            class.ranges.push((lo, hi));
                        }
                        None => {
                            if self.unicode {
                                return Err("invalid character class");
                            }
                            class.ranges.push((lo, lo));
                            class.ranges.push((u32::from(b'-'), u32::from(b'-')));
                            class.ranges.extend(scratch.ranges);
                            class.props.extend(scratch.props);
                        }
                    }
                    continue;
                }
            }
            if let Some(lo) = lo {
                class.ranges.push((lo, lo));
            }
        }
        Ok(Node::Class(class))
    }

    /// Reads one class member. Sets such as `\d` go straight into `class` and give `None`.
    fn class_atom(&mut self, class: &mut Class) -> PResult<Option<u32>> {
        let c = self.peek().ok_or("unterminated character class")?;
        self.pos += 1;
        if c != u32::from(b'\\') {
            return Ok(Some(c));
        }
        let e = self
            .peek()
            .and_then(char::from_u32)
            .ok_or("pattern ends with a backslash")?;
        match e {
            'd' | 'D' | 'w' | 'W' | 's' | 'S' | 'p' | 'P' => {
                self.class_escape_set(class)?;
                Ok(None)
            }
            'b' => {
                self.pos += 1;
                Ok(Some(8))
            }
            '-' => {
                self.pos += 1;
                Ok(Some(u32::from(b'-')))
            }
            _ => self.char_escape().map(Some),
        }
    }
}

/// Counts capture groups ahead of parsing, which back references need.
fn count_groups(src: &[u32]) -> (usize, bool) {
    let (mut count, mut named) = (0, false);
    let mut i = 0;
    let mut in_class = false;
    while i < src.len() {
        let c = src[i];
        if c == u32::from(b'\\') {
            i += 2;
            continue;
        }
        if in_class {
            in_class = c != u32::from(b']');
        } else if c == u32::from(b'[') {
            in_class = true;
        } else if c == u32::from(b'(') {
            if src.get(i + 1) != Some(&u32::from(b'?')) {
                count += 1;
            } else if src.get(i + 2) == Some(&u32::from(b'<'))
                && !matches!(src.get(i + 3), Some(&c) if c == u32::from(b'=') || c == u32::from(b'!'))
            {
                count += 1;
                named = true;
            }
        }
        i += 1;
    }
    (count, named)
}

// Compiler

struct Compiler {
    prog: Vec<Inst>,
    classes: Vec<Class>,
    names: Vec<(String, usize)>,
    ignore_case: bool,
    loops: usize,
}

fn can_be_empty(node: &Node) -> bool {
    match node {
        Node::Char(_) | Node::Any | Node::Class(_) => false,
        Node::Seq(items) => items.iter().all(can_be_empty),
        Node::Alt(items) => items.iter().any(can_be_empty),
        Node::Group(inner, _) => can_be_empty(inner),
        Node::Repeat { node, min, .. } => *min == 0 || can_be_empty(node),
        _ => true,
    }
}

impl Compiler {
    fn push(&mut self, inst: Inst) -> PResult<usize> {
        if self.prog.len() >= MAX_PROGRAM {
            return Err("regular expression is too large");
        }
        self.prog.push(inst);
        Ok(self.prog.len() - 1)
    }

    fn emit(&mut self, node: &Node) -> PResult<()> {
        match node {
            Node::Empty => {}
            Node::Char(c) => {
                let c = if self.ignore_case { canon(*c) } else { *c };
                self.push(Inst::Char(c))?;
            }
            Node::Any => {
                self.push(Inst::Any)?;
            }
            Node::Class(class) => {
                self.classes.push(class.clone());
                let index = self.classes.len() - 1;
                self.push(Inst::Class(index))?;
            }
            Node::Seq(items) => {
                for item in items {
                    self.emit(item)?;
                }
            }
            Node::Alt(items) => {
                let mut jumps = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    if i + 1 < items.len() {
                        let split = self.push(Inst::Split(0, 0))?;
                        self.emit(item)?;
                        jumps.push(self.push(Inst::Jump(0))?);
                        let next = self.prog.len();
                        self.prog[split] = Inst::Split(split + 1, next);
                    } else {
                        self.emit(item)?;
                    }
                }
                let end = self.prog.len();
                for j in jumps {
                    self.prog[j] = Inst::Jump(end);
                }
            }
            Node::Group(inner, index) => match index {
                Some(i) => {
                    self.push(Inst::Save(2 * i))?;
                    self.emit(inner)?;
                    self.push(Inst::Save(2 * i + 1))?;
                }
                None => self.emit(inner)?,
            },
            Node::Repeat {
                node,
                min,
                max,
                greedy,
            } => self.repeat(node, *min, *max, *greedy)?,
            Node::Bol => {
                self.push(Inst::Bol)?;
            }
            Node::Eol => {
                self.push(Inst::Eol)?;
            }
            Node::WordBoundary(at) => {
                self.push(Inst::WordBoundary(*at))?;
            }
            Node::BackRef(i) => {
                self.push(Inst::BackRef(*i))?;
            }
            Node::NamedRef(name) => {
                let Some((_, i)) = self.names.iter().find(|(n, _)| n == name) else {
                    return Err("reference to an unknown group name");
                };
                let i = *i;
                self.push(Inst::BackRef(i))?;
            }
            Node::Look {
                behind,
                negate,
                node,
            } => {
                let look = self.push(Inst::Look {
                    behind: *behind,
                    negate: *negate,
                    end: 0,
                })?;
                self.emit(node)?;
                self.push(Inst::LookEnd)?;
                let end = self.prog.len();
                self.prog[look] = Inst::Look {
                    behind: *behind,
                    negate: *negate,
                    end,
                };
            }
        }
        Ok(())
    }

    fn repeat(&mut self, node: &Node, min: u32, max: Option<u32>, greedy: bool) -> PResult<()> {
        for _ in 0..min {
            self.emit(node)?;
        }
        let split = |a: usize, b: usize, greedy: bool| {
            if greedy {
                Inst::Split(a, b)
            } else {
                Inst::Split(b, a)
            }
        };
        match max {
            None => {
                let guard = can_be_empty(node);
                let top = self.push(Inst::Split(0, 0))?;
                let reg = self.loops;
                if guard {
                    self.loops += 1;
                    self.push(Inst::LoopStart(reg))?;
                }
                self.emit(node)?;
                if guard {
                    self.push(Inst::LoopCheck(reg))?;
                }
                self.push(Inst::Jump(top))?;
                let end = self.prog.len();
                self.prog[top] = split(top + 1, end, greedy);
            }
            Some(max) => {
                let mut splits = Vec::new();
                for _ in min..max {
                    splits.push(self.push(Inst::Split(0, 0))?);
                    self.emit(node)?;
                }
                let end = self.prog.len();
                for s in splits {
                    self.prog[s] = split(s + 1, end, greedy);
                }
            }
        }
        Ok(())
    }
}

/// Compiles `pattern` with the given flag letters.
pub fn compile(pattern: &[u16], flags: &str) -> Result<Regex, &'static str> {
    let flags = Flags::parse(flags).ok_or("invalid regular expression flags")?;
    let src: Vec<u32> = if flags.unicode {
        char::decode_utf16(pattern.iter().copied())
            .map(|r| r.map_or_else(|e| u32::from(e.unpaired_surrogate()), |c| c as u32))
            .collect()
    } else {
        pattern.iter().map(|&u| u32::from(u)).collect()
    };
    let (total, has_named) = count_groups(&src);
    let mut parser = Parser {
        src: &src,
        pos: 0,
        unicode: flags.unicode,
        groups: 0,
        total_groups: total,
        names: Vec::new(),
        has_named,
        depth: 0,
    };
    let tree = parser.disjunction()?;
    if parser.pos < src.len() {
        return Err("unmatched parenthesis");
    }
    let mut c = Compiler {
        prog: Vec::new(),
        classes: Vec::new(),
        names: parser.names.clone(),
        ignore_case: flags.ignore_case,
        loops: 0,
    };
    c.push(Inst::Save(0))?;
    c.emit(&tree)?;
    c.push(Inst::Save(1))?;
    c.push(Inst::Match)?;
    let first = match (c.prog.get(1), flags.ignore_case, flags.unicode) {
        (Some(Inst::Char(ch)), false, _) if *ch < 0xD800 => Some(*ch as u16),
        _ => None,
    };
    Ok(Regex {
        prog: c.prog,
        classes: c.classes,
        flags,
        groups: parser.groups + 1,
        names: parser.names,
        loops: c.loops,
        first,
    })
}

// Matcher

enum Undo {
    Branch { pc: usize, pos: usize },
    Cap { slot: usize, old: usize },
    Reg { reg: usize, old: usize },
}

impl Regex {
    pub fn flags(&self) -> Flags {
        self.flags
    }

    /// Number of capture groups including the whole match.
    pub fn group_count(&self) -> usize {
        self.groups
    }

    pub fn group_names(&self) -> &[(String, usize)] {
        &self.names
    }

    /// Finds the first match at or after `start`, or exactly at `start` when sticky.
    /// The result holds the start and end of every group, `usize::MAX` for unset ones.
    pub fn exec(&self, input: &[u16], start: usize) -> Result<Option<Vec<usize>>, TooComplex> {
        self.exec_with(input, start, self.flags.sticky)
    }

    /// Like `exec` with the sticky behavior chosen by the caller.
    pub fn exec_with(
        &self,
        input: &[u16],
        start: usize,
        sticky: bool,
    ) -> Result<Option<Vec<usize>>, TooComplex> {
        let mut caps = alloc::vec![UNSET; self.groups * 2];
        let mut regs = alloc::vec![UNSET; self.loops];
        let mut steps = 0u64;
        let mut at = start;
        while at <= input.len() {
            if let Some(first) = self.first {
                if !sticky {
                    match input[at..].iter().position(|&u| u == first) {
                        Some(i) => at += i,
                        None => return Ok(None),
                    }
                }
            }
            let in_pair = self.flags.unicode
                && at > 0
                && at < input.len()
                && (0xD800..0xDC00).contains(&input[at - 1])
                && (0xDC00..0xE000).contains(&input[at]);
            if !in_pair {
                caps.iter_mut().for_each(|c| *c = UNSET);
                if self
                    .run(input, 0, at, &mut caps, &mut regs, &mut steps, None)?
                    .is_some()
                {
                    return Ok(Some(caps));
                }
            }
            if sticky {
                return Ok(None);
            }
            at += 1;
        }
        Ok(None)
    }

    fn read(&self, input: &[u16], pos: usize) -> Option<(u32, usize)> {
        let unit = *input.get(pos)?;
        if self.flags.unicode && (0xD800..0xDC00).contains(&unit) {
            if let Some(&lo) = input.get(pos + 1) {
                if (0xDC00..0xE000).contains(&lo) {
                    let c = 0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(lo) - 0xDC00);
                    return Some((c, 2));
                }
            }
        }
        Some((u32::from(unit), 1))
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        input: &[u16],
        entry: usize,
        mut pos: usize,
        caps: &mut [usize],
        regs: &mut [usize],
        steps: &mut u64,
        must_end: Option<usize>,
    ) -> Result<Option<usize>, TooComplex> {
        let icase = self.flags.ignore_case;
        let mut stack: Vec<Undo> = Vec::new();
        let mut pc = entry;
        loop {
            *steps += 1;
            if *steps > MAX_STEPS || stack.len() > MAX_STACK {
                return Err(TooComplex);
            }
            let ok = match self.prog[pc] {
                Inst::Char(c) => match self.read(input, pos) {
                    Some((ch, len)) if (if icase { canon(ch) } else { ch }) == c => {
                        pos += len;
                        pc += 1;
                        true
                    }
                    _ => false,
                },
                Inst::Any => match self.read(input, pos) {
                    Some((ch, len)) if self.flags.dot_all || !is_line_terminator(ch) => {
                        pos += len;
                        pc += 1;
                        true
                    }
                    _ => false,
                },
                Inst::Class(i) => match self.read(input, pos) {
                    Some((ch, len)) if self.classes[i].matches(ch, icase) => {
                        pos += len;
                        pc += 1;
                        true
                    }
                    _ => false,
                },
                Inst::Split(a, b) => {
                    stack.push(Undo::Branch { pc: b, pos });
                    pc = a;
                    true
                }
                Inst::Jump(t) => {
                    pc = t;
                    true
                }
                Inst::Save(slot) => {
                    stack.push(Undo::Cap {
                        slot,
                        old: caps[slot],
                    });
                    caps[slot] = pos;
                    pc += 1;
                    true
                }
                Inst::Bol => {
                    let ok = pos == 0
                        || (self.flags.multiline && is_line_terminator(u32::from(input[pos - 1])));
                    pc += 1;
                    ok
                }
                Inst::Eol => {
                    let ok = pos == input.len()
                        || (self.flags.multiline && is_line_terminator(u32::from(input[pos])));
                    pc += 1;
                    ok
                }
                Inst::WordBoundary(at) => {
                    let before = pos > 0 && is_word(u32::from(input[pos - 1]));
                    let after = pos < input.len() && is_word(u32::from(input[pos]));
                    pc += 1;
                    (before != after) == at
                }
                Inst::BackRef(i) => {
                    let (s, e) = (caps[2 * i], caps[2 * i + 1]);
                    pc += 1;
                    if s == UNSET || e == UNSET {
                        true
                    } else {
                        let len = e - s;
                        let same = pos + len <= input.len()
                            && (0..len).all(|k| {
                                let (a, b) = (u32::from(input[s + k]), u32::from(input[pos + k]));
                                if icase {
                                    canon(a) == canon(b)
                                } else {
                                    a == b
                                }
                            });
                        if same {
                            pos += len;
                        }
                        same
                    }
                }
                Inst::Look {
                    behind,
                    negate,
                    end,
                } => {
                    let mut sub = caps.to_vec();
                    let found = if behind {
                        let mut found = false;
                        for from in (0..=pos).rev() {
                            let mut attempt = caps.to_vec();
                            if self
                                .run(input, pc + 1, from, &mut attempt, regs, steps, Some(pos))?
                                .is_some()
                            {
                                sub = attempt;
                                found = true;
                                break;
                            }
                        }
                        found
                    } else {
                        self.run(input, pc + 1, pos, &mut sub, regs, steps, None)?
                            .is_some()
                    };
                    pc = end;
                    if found && !negate {
                        for slot in 0..caps.len() {
                            if caps[slot] != sub[slot] {
                                stack.push(Undo::Cap {
                                    slot,
                                    old: caps[slot],
                                });
                                caps[slot] = sub[slot];
                            }
                        }
                        true
                    } else {
                        found != negate
                    }
                }
                Inst::LookEnd => {
                    if must_end.is_some_and(|e| e != pos) {
                        false
                    } else {
                        return Ok(Some(pos));
                    }
                }
                Inst::LoopStart(reg) => {
                    stack.push(Undo::Reg {
                        reg,
                        old: regs[reg],
                    });
                    regs[reg] = pos;
                    pc += 1;
                    true
                }
                Inst::LoopCheck(reg) => {
                    pc += 1;
                    regs[reg] != pos
                }
                Inst::Match => return Ok(Some(pos)),
            };
            if !ok {
                loop {
                    match stack.pop() {
                        None => return Ok(None),
                        Some(Undo::Branch { pc: p, pos: q }) => {
                            pc = p;
                            pos = q;
                            break;
                        }
                        Some(Undo::Cap { slot, old }) => caps[slot] = old,
                        Some(Undo::Reg { reg, old }) => regs[reg] = old,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    /// Matches and renders the groups, `-` for unset ones, `none` for no match.
    fn m(pattern: &str, flags: &str, input: &str) -> String {
        let p: Vec<u16> = pattern.encode_utf16().collect();
        let re = match compile(&p, flags) {
            Ok(re) => re,
            Err(e) => return format!("error: {e}"),
        };
        let text: Vec<u16> = input.encode_utf16().collect();
        match re.exec(&text, 0) {
            Err(_) => "too complex".into(),
            Ok(None) => "none".into(),
            Ok(Some(caps)) => caps
                .chunks(2)
                .map(|c| {
                    if c[0] == UNSET {
                        "-".into()
                    } else {
                        String::from_utf16_lossy(&text[c[0]..c[1]])
                    }
                })
                .collect::<Vec<_>>()
                .join("|"),
        }
    }

    #[test]
    fn literals_and_classes() {
        assert_eq!(m("abc", "", "xxabcxx"), "abc");
        assert_eq!(m("a.c", "", "abc"), "abc");
        assert_eq!(m("a.c", "", "a\nc"), "none");
        assert_eq!(m("a.c", "s", "a\nc"), "a\nc");
        assert_eq!(m("[a-c]+", "", "xxabcabxx"), "abcab");
        assert_eq!(m("[^a-c]+", "", "abcxyzabc"), "xyz");
        assert_eq!(m("\\d+", "", "ab123cd"), "123");
        assert_eq!(m("\\w+\\s\\w+", "", "  hello world "), "hello world");
        assert_eq!(m("[\\d-]+", "", "x12-34y"), "12-34");
        assert_eq!(m("[a-]+", "", "a-a"), "a-a");
        assert_eq!(m("\\x41\\u0042\\t", "", "AB\t"), "AB\t");
    }

    #[test]
    fn quantifiers() {
        assert_eq!(m("a*", "", "aaa"), "aaa");
        assert_eq!(m("a*?", "", "aaa"), "");
        assert_eq!(m("a+?", "", "aaa"), "a");
        assert_eq!(m("a{2}", "", "aaaa"), "aa");
        assert_eq!(m("a{2,}", "", "aaaa"), "aaaa");
        assert_eq!(m("a{1,3}", "", "aaaa"), "aaa");
        assert_eq!(m("a{1,3}?", "", "aaaa"), "a");
        assert_eq!(m("colou?r", "", "color"), "color");
        assert_eq!(m("a{,2}", "", "a{,2}"), "a{,2}");
        assert_eq!(m("(a*)*b", "", "aaab"), "aaab|aaa");
        assert_eq!(m("(a*)*", "", "b"), "|-");
        assert_eq!(m("(?:a|b)*c", "", "abbac"), "abbac");
    }

    #[test]
    fn groups_and_alternation() {
        assert_eq!(m("(a)(b)?", "", "ac"), "a|a|-");
        assert_eq!(m("(\\d+)-(\\d+)", "", "tel 12-34"), "12-34|12|34");
        assert_eq!(m("cat|dog", "", "hotdog"), "dog");
        assert_eq!(
            m("(?<y>\\d{4})-(?<m>\\d\\d)", "", "2024-05"),
            "2024-05|2024|05"
        );
        assert_eq!(m("(a)\\1", "", "aa"), "aa|a");
        assert_eq!(m("(?<c>.)\\k<c>", "", "xaab"), "aa|a");
        assert_eq!(m("(a|ab)(c|bcd)(d*)", "", "abcd"), "abcd|a|bcd|");
    }

    #[test]
    fn anchors_and_lookaround() {
        assert_eq!(m("^abc$", "", "abc"), "abc");
        assert_eq!(m("^b", "", "a\nb"), "none");
        assert_eq!(m("^b", "m", "a\nb"), "b");
        assert_eq!(m("\\bfoo\\b", "", "a foo b"), "foo");
        assert_eq!(m("\\Boo", "", "foo"), "oo");
        assert_eq!(m("a(?=b)", "", "acab"), "a");
        assert_eq!(m("a(?!b)", "", "abac"), "a");
        assert_eq!(m("(?<=\\$)\\d+", "", "cost $42"), "42");
        assert_eq!(m("(?<!\\$)\\b\\d+", "", "$42 17"), "17");
        assert_eq!(m("(?=(a+))a*b\\1", "", "baaabac"), "aba|a");
    }

    #[test]
    fn case_and_unicode() {
        assert_eq!(m("hello", "i", "HeLLo"), "HeLLo");
        assert_eq!(m("[a-z]+", "i", "ABC"), "ABC");
        assert_eq!(m("\\u{1F600}", "u", "x\u{1F600}"), "\u{1F600}");
        assert_eq!(m("^.$", "u", "\u{1F600}"), "\u{1F600}");
        assert_eq!(m("^.$", "", "\u{1F600}"), "none");
        assert_eq!(m("\\p{Lu}+", "u", "abCDe"), "CD");
        assert_eq!(m("\u{e9}", "i", "\u{c9}"), "\u{c9}");
    }

    #[test]
    fn errors_and_limits() {
        assert!(m("(", "", "").starts_with("error"));
        assert!(m("a)", "", "").starts_with("error"));
        assert!(m("[a", "", "").starts_with("error"));
        assert!(m("*a", "", "").starts_with("error"));
        assert!(m("a{3,2}", "", "").starts_with("error"));
        assert!(m("\\1(a)", "", "a").starts_with("a"));
        assert!(m("a", "gg", "").starts_with("error"));
        assert!(m("(?<n>a)(?<n>b)", "", "").starts_with("error"));
        assert!(m("a{100000}{100000}", "", "").starts_with("error"));
        // Catastrophic backtracking ends with an error instead of hanging.
        assert_eq!(
            m("(a+)+$", "", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab"),
            "too complex"
        );
        let deep = "(".repeat(500) + &")".repeat(500);
        assert!(m(&deep, "", "").starts_with("error"));
    }
}
