//! The `JSON` object.

use super::*;

const MAX_DEPTH: usize = 200;

pub(super) fn install(vm: &mut Vm) {
    let json = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    let global = vm.realm.global;
    vm.define_value(global, "JSON", Value::object(json));
    vm.define_native(json, "parse", parse);
    vm.define_native(json, "stringify", stringify);
}

fn syntax_error(vm: &mut Vm, message: &str) -> RuntimeError {
    RuntimeError::Thrown(vm.new_error(ErrorKind::Syntax, message))
}

// Parsing

struct Parser<'a> {
    text: &'a [u16],
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.text.get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0A | 0x0D)) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(u16::from(c)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn literal(&mut self, word: &str) -> bool {
        let units: Vec<u16> = word.encode_utf16().collect();
        if self.text[self.pos..].starts_with(&units) {
            self.pos += units.len();
            true
        } else {
            false
        }
    }
}

fn parse(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let text = vm.string_of(arg(args, 0))?;
    let mut p = Parser {
        text: &text,
        pos: 0,
    };
    p.skip_space();
    let value = parse_value(vm, &mut p, 0)?;
    p.skip_space();
    if p.pos != p.text.len() {
        let at = p.pos;
        return Err(syntax_error(
            vm,
            &alloc::format!("unexpected token in JSON at position {at}"),
        ));
    }
    let reviver = arg(args, 1);
    if matches!(vm.callable(reviver), Callable::No) {
        return Ok(value);
    }
    let holder = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    let empty = vm.heap.intern("");
    vm.define_data(holder, Key::Name(empty), value);
    let at = vm.pinned.len();
    vm.pinned.push(Value::object(holder));
    let result = revive(vm, Value::object(holder), Key::Name(empty), reviver, 0);
    vm.pinned.truncate(at);
    result
}

fn parse_value(vm: &mut Vm, p: &mut Parser, depth: usize) -> RResult<Value> {
    if depth > MAX_DEPTH {
        return Err(syntax_error(vm, "JSON nested too deeply"));
    }
    let at = p.pos;
    let bad = |vm: &mut Vm| {
        syntax_error(
            vm,
            &alloc::format!("unexpected token in JSON at position {at}"),
        )
    };
    match p.peek() {
        None => Err(syntax_error(vm, "unexpected end of JSON input")),
        Some(c) if c == u16::from(b'{') => {
            p.pos += 1;
            let object = vm.heap.alloc_object(Some(vm.realm.object_prototype));
            p.skip_space();
            if p.eat(b'}') {
                return Ok(Value::object(object));
            }
            loop {
                p.skip_space();
                if p.peek() != Some(u16::from(b'"')) {
                    return Err(bad_at(vm, p));
                }
                let key = parse_string(vm, p)?;
                p.skip_space();
                if !p.eat(b':') {
                    return Err(bad_at(vm, p));
                }
                p.skip_space();
                let value = parse_value(vm, p, depth + 1)?;
                let name = vm.heap.intern_utf16(key);
                vm.define_data(object, Key::Name(name), value);
                p.skip_space();
                if p.eat(b',') {
                    continue;
                }
                if p.eat(b'}') {
                    return Ok(Value::object(object));
                }
                return Err(bad_at(vm, p));
            }
        }
        Some(c) if c == u16::from(b'[') => {
            p.pos += 1;
            let array = vm
                .heap
                .alloc_array(Some(vm.realm.array_prototype), Vec::new());
            p.skip_space();
            if p.eat(b']') {
                return Ok(Value::object(array));
            }
            loop {
                p.skip_space();
                let value = parse_value(vm, p, depth + 1)?;
                let items = vm.array_items_mut(array)?;
                if items.len() >= MAX_ARRAY_LEN {
                    return Err(RuntimeError::Range("invalid array length"));
                }
                items.push(value);
                p.skip_space();
                if p.eat(b',') {
                    continue;
                }
                if p.eat(b']') {
                    return Ok(Value::object(array));
                }
                return Err(bad_at(vm, p));
            }
        }
        Some(c) if c == u16::from(b'"') => {
            let s = parse_string(vm, p)?;
            Ok(vm.heap.alloc_string_utf16(s))
        }
        Some(_) if p.literal("true") => Ok(Value::TRUE),
        Some(_) if p.literal("false") => Ok(Value::FALSE),
        Some(_) if p.literal("null") => Ok(Value::NULL),
        Some(c) if c == u16::from(b'-') || (0x30..=0x39).contains(&c) => parse_number(vm, p),
        Some(_) => Err(bad(vm)),
    }
}

fn bad_at(vm: &mut Vm, p: &Parser) -> RuntimeError {
    if p.pos >= p.text.len() {
        syntax_error(vm, "unexpected end of JSON input")
    } else {
        syntax_error(
            vm,
            &alloc::format!("unexpected token in JSON at position {}", p.pos),
        )
    }
}

fn parse_number(vm: &mut Vm, p: &mut Parser) -> RResult<Value> {
    let start = p.pos;
    let digit = |p: &Parser| p.peek().is_some_and(|c| (0x30..=0x39).contains(&c));
    p.eat(b'-');
    if p.eat(b'0') {
        if digit(p) {
            return Err(bad_at(vm, p));
        }
    } else if digit(p) {
        while digit(p) {
            p.pos += 1;
        }
    } else {
        return Err(bad_at(vm, p));
    }
    if p.eat(b'.') {
        if !digit(p) {
            return Err(bad_at(vm, p));
        }
        while digit(p) {
            p.pos += 1;
        }
    }
    if p.eat(b'e') || p.eat(b'E') {
        if !p.eat(b'+') {
            p.eat(b'-');
        }
        if !digit(p) {
            return Err(bad_at(vm, p));
        }
        while digit(p) {
            p.pos += 1;
        }
    }
    let text = String::from_utf16_lossy(&p.text[start..p.pos]);
    Ok(Value::number(number::parse(&text)))
}

fn parse_string(vm: &mut Vm, p: &mut Parser) -> RResult<JsString> {
    p.pos += 1;
    let mut out = JsString::new();
    loop {
        let Some(c) = p.peek() else {
            return Err(syntax_error(vm, "unterminated string in JSON"));
        };
        p.pos += 1;
        match c {
            0x22 => return Ok(out),
            0x5C => {
                let Some(e) = p.peek() else {
                    return Err(syntax_error(vm, "unterminated string in JSON"));
                };
                p.pos += 1;
                match e as u8 as char {
                    '"' | '\\' | '/' if e < 128 => out.push(e),
                    'b' => out.push(8),
                    'f' => out.push(12),
                    'n' => out.push(10),
                    'r' => out.push(13),
                    't' => out.push(9),
                    'u' => {
                        let mut code = 0u16;
                        for _ in 0..4 {
                            let d = p
                                .peek()
                                .and_then(|u| char::from_u32(u32::from(u)))
                                .and_then(|ch| ch.to_digit(16));
                            let Some(d) = d else {
                                return Err(bad_at(vm, p));
                            };
                            code = code * 16 + d as u16;
                            p.pos += 1;
                        }
                        out.push(code);
                    }
                    _ => {
                        p.pos -= 1;
                        return Err(bad_at(vm, p));
                    }
                }
            }
            c if c < 0x20 => {
                p.pos -= 1;
                return Err(bad_at(vm, p));
            }
            c => out.push(c),
        }
    }
}

fn revive(vm: &mut Vm, holder: Value, key: Key, reviver: Value, depth: usize) -> RResult<Value> {
    if depth > MAX_DEPTH {
        return Err(RuntimeError::StackOverflow);
    }
    let value = vm.get_value(holder, key)?;
    if let Some(h) = value.as_object() {
        let keys: Vec<Key> = if matches!(vm.heap.object(h).kind, ObjectKind::Array(_)) {
            let len = vm.array_items_mut(h)?.len();
            (0..len).map(|i| Key::Index(i as u32)).collect()
        } else {
            vm.own_enumerable(h)
                .into_iter()
                .filter_map(|(k, _)| match k {
                    PropertyKey::String(s) => Some(Key::Name(s)),
                    PropertyKey::Symbol(_) => None,
                })
                .collect()
        };
        for k in keys {
            let revived = revive(vm, value, k, reviver, depth + 1)?;
            if revived.is_undefined() {
                vm.delete_value(value, k)?;
            } else if let Key::Index(i) = k {
                if matches!(vm.heap.object(h).kind, ObjectKind::Array(_)) {
                    vm.set_array_index(h, i, revived)?;
                } else {
                    vm.define_data(h, k, revived);
                }
            } else {
                vm.define_data(h, k, revived);
            }
        }
    }
    let key_value = match key {
        Key::Name(n) => Value::string(n),
        Key::Index(i) => {
            let name = vm.heap.intern(&number::to_string(f64::from(i)));
            Value::string(name)
        }
        Key::Symbol(_) | Key::Private(_) => Value::UNDEFINED,
    };
    vm.call_value(reviver, holder, &[key_value, value])
}

// Serializing

struct Writer {
    out: JsString,
    indent: JsString,
    replacer: Value,
    allow: Option<Vec<Handle>>,
    stack: Vec<Handle>,
}

fn stringify(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let replacer = arg(args, 1);
    let mut allow = None;
    let mut replacer_fn = Value::UNDEFINED;
    if let Some(h) = replacer.as_object() {
        if matches!(vm.heap.object(h).kind, ObjectKind::Array(_)) {
            let items = vm.array_items_mut(h)?.clone();
            let mut names = Vec::new();
            for item in items {
                if item.as_string().is_some() || item.is_number() {
                    let units = vm.string_of(item)?;
                    let name = vm.heap.intern_utf16(units);
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
            allow = Some(names);
        } else if !matches!(vm.callable(replacer), Callable::No) {
            replacer_fn = replacer;
        }
    }
    let space = arg(args, 2);
    let indent: JsString = if let Some(n) = space.as_number() {
        core::iter::repeat_n(u16::from(b' '), n.clamp(0.0, 10.0) as usize).collect()
    } else if let Some(h) = space.as_string() {
        vm.heap.string(h).iter().copied().take(10).collect()
    } else {
        JsString::new()
    };
    let mut w = Writer {
        out: JsString::new(),
        indent,
        replacer: replacer_fn,
        allow,
        stack: Vec::new(),
    };
    let holder = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    let empty = vm.heap.intern("");
    let value = arg(args, 0);
    vm.define_data(holder, Key::Name(empty), value);
    let at = vm.pinned.len();
    vm.pinned.extend([Value::object(holder), replacer_fn]);
    let written = write_property(
        vm,
        &mut w,
        Value::object(holder),
        Key::Name(empty),
        value,
        0,
    );
    vm.pinned.truncate(at);
    if !written? {
        return Ok(Value::UNDEFINED);
    }
    if w.out.len() > MAX_STRING_LEN {
        return Err(RuntimeError::Range("string too long"));
    }
    Ok(vm.heap.alloc_string_utf16(w.out))
}

fn key_text(vm: &mut Vm, key: Key) -> Value {
    match key {
        Key::Name(n) => Value::string(n),
        Key::Index(i) => {
            let name = vm.heap.intern(&number::to_string(f64::from(i)));
            Value::string(name)
        }
        Key::Symbol(_) | Key::Private(_) => Value::UNDEFINED,
    }
}

/// Writes the property value, returning false when it has no JSON form.
fn write_property(
    vm: &mut Vm,
    w: &mut Writer,
    holder: Value,
    key: Key,
    mut value: Value,
    depth: usize,
) -> RResult<bool> {
    if depth > MAX_DEPTH {
        return Err(RuntimeError::StackOverflow);
    }
    let at = vm.pinned.len();
    let result = (|| {
        if value.as_object().is_some() {
            let name = vm.heap.intern("toJSON");
            let to_json = vm.get_value(value, Key::Name(name))?;
            if !matches!(vm.callable(to_json), Callable::No) {
                let k = key_text(vm, key);
                vm.pinned.push(k);
                value = vm.call_value(to_json, value, &[k])?;
                vm.pinned.push(value);
            }
        }
        if !w.replacer.is_undefined() {
            let k = key_text(vm, key);
            vm.pinned.push(k);
            value = vm.call_value(w.replacer, holder, &[k, value])?;
            vm.pinned.push(value);
        }
        write_value(vm, w, value, depth)
    })();
    vm.pinned.truncate(at);
    result
}

fn write_value(vm: &mut Vm, w: &mut Writer, value: Value, depth: usize) -> RResult<bool> {
    match value.kind() {
        Some(Kind::BigInt) => return Err(RuntimeError::Type("cannot serialize a BigInt")),
        Some(Kind::Null) => w.out.extend("null".encode_utf16()),
        Some(Kind::Bool) => w.out.extend(
            if value.as_bool() == Some(true) {
                "true"
            } else {
                "false"
            }
            .encode_utf16(),
        ),
        None | Some(Kind::Int) => {
            let n = value.as_number().unwrap_or(f64::NAN);
            let text = if n.is_finite() {
                number::to_string(n)
            } else {
                "null".into()
            };
            w.out.extend(text.encode_utf16());
        }
        Some(Kind::String) => {
            let units = vm.heap.string(value.as_string().unwrap()).to_vec();
            quote(&mut w.out, &units);
        }
        Some(Kind::Undefined | Kind::Symbol) => return Ok(false),
        Some(Kind::Object) => {
            let h = value.as_object().unwrap();
            if !matches!(vm.callable(value), Callable::No) {
                return Ok(false);
            }
            if w.stack.contains(&h) {
                return Err(RuntimeError::Type("converting circular structure to JSON"));
            }
            w.stack.push(h);
            let result = if matches!(vm.heap.object(h).kind, ObjectKind::Array(_)) {
                write_array(vm, w, value, h, depth)
            } else {
                write_object(vm, w, value, h, depth)
            };
            w.stack.pop();
            result?;
        }
    }
    Ok(true)
}

fn newline(w: &mut Writer, level: usize) {
    if w.indent.is_empty() {
        return;
    }
    w.out.push(10);
    for _ in 0..level {
        w.out.extend_from_slice(&w.indent);
    }
}

fn write_array(vm: &mut Vm, w: &mut Writer, value: Value, h: Handle, depth: usize) -> RResult<()> {
    let len = vm.array_items_mut(h)?.len();
    w.out.push(u16::from(b'['));
    for i in 0..len {
        if i > 0 {
            w.out.push(u16::from(b','));
        }
        newline(w, depth + 1);
        let item = match &vm.heap.object(h).kind {
            ObjectKind::Array(items) => items.get(i).copied().unwrap_or(Value::UNDEFINED),
            _ => Value::UNDEFINED,
        };
        if !write_property(vm, w, value, Key::Index(i as u32), item, depth + 1)? {
            w.out.extend("null".encode_utf16());
        }
    }
    if len > 0 {
        newline(w, depth);
    }
    w.out.push(u16::from(b']'));
    Ok(())
}

fn write_object(vm: &mut Vm, w: &mut Writer, value: Value, h: Handle, depth: usize) -> RResult<()> {
    let keys: Vec<Handle> = match &w.allow {
        Some(allow) => allow.clone(),
        None => vm
            .own_enumerable(h)
            .into_iter()
            .filter_map(|(k, _)| match k {
                PropertyKey::String(s) => Some(s),
                PropertyKey::Symbol(_) => None,
            })
            .collect(),
    };
    w.out.push(u16::from(b'{'));
    let mut first = true;
    for name in keys {
        let item = vm.get_value(value, Key::Name(name))?;
        let mark = w.out.len();
        if !first {
            w.out.push(u16::from(b','));
        }
        newline(w, depth + 1);
        let units = vm.heap.string(name).to_vec();
        quote(&mut w.out, &units);
        w.out.push(u16::from(b':'));
        if !w.indent.is_empty() {
            w.out.push(u16::from(b' '));
        }
        if write_property(vm, w, value, Key::Name(name), item, depth + 1)? {
            first = false;
        } else {
            w.out.truncate(mark);
        }
    }
    if !first {
        newline(w, depth);
    }
    w.out.push(u16::from(b'}'));
    Ok(())
}

fn quote(out: &mut JsString, units: &[u16]) {
    out.push(0x22);
    let mut i = 0;
    while i < units.len() {
        let c = units[i];
        match c {
            0x22 => out.extend("\\\"".encode_utf16()),
            0x5C => out.extend("\\\\".encode_utf16()),
            8 => out.extend("\\b".encode_utf16()),
            12 => out.extend("\\f".encode_utf16()),
            10 => out.extend("\\n".encode_utf16()),
            13 => out.extend("\\r".encode_utf16()),
            9 => out.extend("\\t".encode_utf16()),
            c if c < 0x20 => out.extend(alloc::format!("\\u{c:04x}").encode_utf16()),
            0xD800..=0xDBFF
                if units
                    .get(i + 1)
                    .is_some_and(|l| (0xDC00..0xE000).contains(l)) =>
            {
                out.push(c);
                out.push(units[i + 1]);
                i += 1;
            }
            0xD800..=0xDFFF => out.extend(alloc::format!("\\u{c:04x}").encode_utf16()),
            c => out.push(c),
        }
        i += 1;
    }
    out.push(0x22);
}
