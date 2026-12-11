//! `String` and its prototype. Strings are UTF-16 code unit sequences.

use super::*;

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    let sp = vm.realm.string_prototype;
    let ctor = vm.define_native(global, "String", string_function);
    vm.define_value(ctor, "prototype", Value::object(sp));
    vm.define_value(sp, "constructor", Value::object(ctor));
    vm.define_native(ctor, "fromCharCode", |vm, _, a| {
        let mut out = JsString::new();
        for v in a {
            out.push(number::to_uint32(vm.to_number(*v)?) as u16);
        }
        Ok(vm.heap.alloc_string_utf16(out))
    });
    vm.define_native(ctor, "raw", |vm, _, a| {
        let strings = a.first().copied().unwrap_or(Value::UNDEFINED);
        let key = vm.heap.intern("raw");
        let raw = vm.get_value(strings, Key::Name(key))?;
        let length_key = Key::Name(vm.realm.length);
        let length = vm.get_value(raw, length_key)?;
        let count = vm.to_number(length)?;
        let mut out = JsString::new();
        let mut i = 0usize;
        while (i as f64) < count {
            let part = vm.get_value(raw, Key::Index(i as u32))?;
            out.extend_from_slice(&vm.string_of(part)?);
            if i + 1 < count as usize {
                if let Some(v) = a.get(i + 1) {
                    out.extend_from_slice(&vm.string_of(*v)?);
                }
            }
            i += 1;
        }
        Ok(vm.heap.alloc_string_utf16(out))
    });
    vm.define_native(ctor, "fromCodePoint", |vm, _, a| {
        let mut out = JsString::new();
        for v in a {
            let n = vm.to_number(*v)?;
            let c = (n >= 0.0 && number::trunc(n) == n)
                .then(|| char::from_u32(n as u32))
                .flatten()
                .ok_or(RuntimeError::Range("invalid code point"))?;
            let mut buf = [0u16; 2];
            out.extend_from_slice(c.encode_utf16(&mut buf));
        }
        Ok(vm.heap.alloc_string_utf16(out))
    });

    let methods: [(&'static str, NativeFn); 36] = [
        ("toString", |vm, t, _| this_str(vm, t).map(|(v, _)| v)),
        ("valueOf", |vm, t, _| this_str(vm, t).map(|(v, _)| v)),
        ("charAt", char_at),
        ("charCodeAt", char_code_at),
        ("codePointAt", code_point_at),
        ("at", at),
        ("indexOf", index_of),
        ("lastIndexOf", last_index_of),
        ("includes", includes),
        ("startsWith", starts_with),
        ("endsWith", ends_with),
        ("slice", slice),
        ("substring", substring),
        ("substr", substr),
        ("toUpperCase", |vm, t, _| map_case(vm, t, true)),
        ("toLowerCase", |vm, t, _| map_case(vm, t, false)),
        ("toLocaleUpperCase", |vm, t, _| map_case(vm, t, true)),
        ("toLocaleLowerCase", |vm, t, _| map_case(vm, t, false)),
        ("trim", |vm, t, _| trim(vm, t, true, true)),
        ("trimStart", |vm, t, _| trim(vm, t, true, false)),
        ("trimEnd", |vm, t, _| trim(vm, t, false, true)),
        ("padStart", |vm, t, a| pad(vm, t, a, true)),
        ("padEnd", |vm, t, a| pad(vm, t, a, false)),
        ("repeat", repeat),
        ("split", |vm, t, a| via_symbol(vm, 7, t, a, split)),
        ("match", |vm, t, a| {
            via_symbol(vm, 3, t, a, regexp::string_match)
        }),
        ("matchAll", |vm, t, a| {
            via_symbol(vm, 4, t, a, regexp::string_match_all)
        }),
        ("search", |vm, t, a| {
            via_symbol(vm, 6, t, a, regexp::string_search)
        }),
        ("concat", concat),
        ("replace", |vm, t, a| {
            via_symbol(vm, 5, t, a, |vm, t, a| replace(vm, t, a, false))
        }),
        ("replaceAll", |vm, t, a| {
            via_symbol(vm, 5, t, a, |vm, t, a| replace(vm, t, a, true))
        }),
        ("localeCompare", locale_compare),
        ("normalize", |vm, t, _| this_str(vm, t).map(|(v, _)| v)),
        ("isWellFormed", is_well_formed),
        ("trimLeft", |vm, t, _| trim(vm, t, true, false)),
        ("trimRight", |vm, t, _| trim(vm, t, false, true)),
    ];
    for (name, func) in methods {
        vm.define_native(sp, name, func);
    }
}

/// Lets an object with its own `Symbol.match`, `replace`, `search` or `split`
/// method (`well_known[index]`) take over the string method. Regular
/// expressions are handled by the string method itself.
fn via_symbol(
    vm: &mut Vm,
    index: usize,
    this: Value,
    args: &[Value],
    fallback: NativeFn,
) -> RResult<Value> {
    let pattern = arg(args, 0);
    if let Some(h) = pattern.as_object() {
        if !matches!(vm.heap.object(h).kind, ObjectKind::RegExp(_)) {
            let key = Key::Symbol(vm.realm.well_known[index].heap_handle().expect("symbol"));
            let method = vm.object_get(h, key, pattern)?;
            if !matches!(vm.callable(method), Callable::No) {
                if this.is_undefined() || this.is_null() {
                    return Err(RuntimeError::Type(
                        "string method called on null or undefined",
                    ));
                }
                let text = vm.string_of(this)?;
                let text = vm.heap.alloc_string_utf16(text);
                let mut call_args = alloc::vec![text];
                call_args.extend_from_slice(args.get(1..).unwrap_or(&[]));
                return vm.call_value(method, pattern, &call_args);
            }
        }
    }
    fallback(vm, this, args)
}

fn string_function(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let text = match args.first() {
        None => vm.heap.alloc_string(""),
        Some(v) if v.kind() == Some(Kind::Symbol) => {
            let text = vm.display(*v);
            vm.heap.alloc_string(&text)
        }
        Some(v) => {
            let units = vm.string_of(*v)?;
            vm.heap.alloc_string_utf16(units)
        }
    };
    let proto = vm.realm.string_prototype;
    Ok(vm.wrap_new(this, text, proto).unwrap_or(text))
}

/// The receiver as a string value and its code units.
fn this_str(vm: &mut Vm, this: Value) -> RResult<(Value, JsString)> {
    let this = vm.unwrap_primitive(this);
    if let Some(h) = this.as_string() {
        return Ok((this, vm.heap.string(h).to_vec()));
    }
    if this.is_undefined() || this.is_null() {
        return Err(RuntimeError::Type(
            "string method called on null or undefined",
        ));
    }
    let units = vm.string_of(this)?;
    let value = vm.heap.alloc_string_utf16(units.clone());
    Ok((value, units))
}

fn units_arg(vm: &mut Vm, v: Value) -> RResult<JsString> {
    vm.string_of(v)
}

/// ToIntegerOrInfinity as an `f64`, with NaN as zero.
fn integer_arg(vm: &mut Vm, v: Value) -> RResult<f64> {
    let n = vm.to_number(v)?;
    Ok(if n.is_nan() { 0.0 } else { number::trunc(n) })
}

/// Clamps a relative position (negative counts from the end) into `0..=len`.
fn relative(n: f64, len: usize) -> usize {
    if n < 0.0 {
        (len as f64 + n).max(0.0) as usize
    } else {
        n.min(len as f64) as usize
    }
}

fn find(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return (from <= hay.len()).then_some(from);
    }
    if needle.len() > hay.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

fn new_string(vm: &mut Vm, units: &[u16]) -> RResult<Value> {
    if units.len() > MAX_STRING_LEN {
        return Err(RuntimeError::Range("string too long"));
    }
    Ok(vm.heap.alloc_string_utf16(units.to_vec()))
}

fn char_at(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let i = integer_arg(vm, arg(args, 0))?;
    if i < 0.0 || i >= s.len() as f64 {
        return Ok(vm.heap.alloc_string(""));
    }
    Ok(vm.heap.alloc_string_utf16(alloc::vec![s[i as usize]]))
}

fn char_code_at(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let i = integer_arg(vm, arg(args, 0))?;
    if i < 0.0 || i >= s.len() as f64 {
        return Ok(Value::number(f64::NAN));
    }
    Ok(Value::int(i32::from(s[i as usize])))
}

fn code_point_at(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let i = integer_arg(vm, arg(args, 0))?;
    if i < 0.0 || i >= s.len() as f64 {
        return Ok(Value::UNDEFINED);
    }
    let i = i as usize;
    let first = u32::from(s[i]);
    if (0xD800..0xDC00).contains(&first) {
        if let Some(&low) = s.get(i + 1) {
            if (0xDC00..0xE000).contains(&low) {
                let cp = 0x10000 + ((first - 0xD800) << 10) + (u32::from(low) - 0xDC00);
                return Ok(Value::number(f64::from(cp)));
            }
        }
    }
    Ok(Value::number(f64::from(first)))
}

fn at(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let mut i = integer_arg(vm, arg(args, 0))?;
    if i < 0.0 {
        i += s.len() as f64;
    }
    if i < 0.0 || i >= s.len() as f64 {
        return Ok(Value::UNDEFINED);
    }
    Ok(vm.heap.alloc_string_utf16(alloc::vec![s[i as usize]]))
}

fn index_of(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let needle = units_arg(vm, arg(args, 0))?;
    let from = integer_arg(vm, arg(args, 1))?.clamp(0.0, s.len() as f64) as usize;
    Ok(Value::number(
        find(&s, &needle, from).map_or(-1.0, |i| i as f64),
    ))
}

fn last_index_of(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let needle = units_arg(vm, arg(args, 0))?;
    let pos = vm.to_number(arg(args, 1))?;
    let max_start = if pos.is_nan() {
        s.len()
    } else {
        number::trunc(pos).clamp(0.0, s.len() as f64) as usize
    };
    if needle.len() > s.len() {
        return Ok(Value::int(-1));
    }
    let last = (s.len() - needle.len()).min(max_start);
    let found = (0..=last)
        .rev()
        .find(|&i| s[i..i + needle.len()] == needle[..]);
    Ok(Value::number(found.map_or(-1.0, |i| i as f64)))
}

fn includes(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let needle = units_arg(vm, arg(args, 0))?;
    let from = integer_arg(vm, arg(args, 1))?.clamp(0.0, s.len() as f64) as usize;
    Ok(Value::bool(find(&s, &needle, from).is_some()))
}

fn starts_with(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let needle = units_arg(vm, arg(args, 0))?;
    let from = integer_arg(vm, arg(args, 1))?.clamp(0.0, s.len() as f64) as usize;
    Ok(Value::bool(s[from..].starts_with(&needle)))
}

fn ends_with(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let needle = units_arg(vm, arg(args, 0))?;
    let end = match args.get(1).copied().filter(|v| !v.is_undefined()) {
        Some(v) => integer_arg(vm, v)?.clamp(0.0, s.len() as f64) as usize,
        None => s.len(),
    };
    Ok(Value::bool(s[..end].ends_with(&needle)))
}

fn slice(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let start = relative(integer_arg(vm, arg(args, 0))?, s.len());
    let end = match args.get(1).copied().filter(|v| !v.is_undefined()) {
        Some(v) => relative(integer_arg(vm, v)?, s.len()),
        None => s.len(),
    };
    if start >= end {
        return Ok(vm.heap.alloc_string(""));
    }
    new_string(vm, &s[start..end])
}

fn substring(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let clamp = |n: f64| n.clamp(0.0, s.len() as f64) as usize;
    let a = clamp(integer_arg(vm, arg(args, 0))?);
    let b = match args.get(1).copied().filter(|v| !v.is_undefined()) {
        Some(v) => clamp(integer_arg(vm, v)?),
        None => s.len(),
    };
    new_string(vm, &s[a.min(b)..a.max(b)])
}

fn substr(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let start = relative(integer_arg(vm, arg(args, 0))?, s.len());
    let len = match args.get(1).copied().filter(|v| !v.is_undefined()) {
        Some(v) => integer_arg(vm, v)?.clamp(0.0, s.len() as f64) as usize,
        None => s.len(),
    };
    let end = (start + len).min(s.len());
    new_string(vm, &s[start..end])
}

fn map_case(vm: &mut Vm, this: Value, upper: bool) -> RResult<Value> {
    let (v, s) = this_str(vm, this)?;
    let mut out = JsString::with_capacity(s.len());
    for ch in char::decode_utf16(s.iter().copied()) {
        match ch {
            Ok(c) => {
                let mut buf = [0u16; 2];
                if upper {
                    for u in c.to_uppercase() {
                        out.extend_from_slice(u.encode_utf16(&mut buf));
                    }
                } else {
                    for l in c.to_lowercase() {
                        out.extend_from_slice(l.encode_utf16(&mut buf));
                    }
                }
            }
            Err(e) => out.push(e.unpaired_surrogate()),
        }
    }
    if out == s {
        return Ok(v);
    }
    new_string(vm, &out)
}

fn is_js_space(u: u16) -> bool {
    char::from_u32(u32::from(u)).is_some_and(|c| c.is_whitespace() || c == '\u{feff}')
}

fn trim(vm: &mut Vm, this: Value, start: bool, end: bool) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let mut a = 0;
    let mut b = s.len();
    if start {
        while a < b && is_js_space(s[a]) {
            a += 1;
        }
    }
    if end {
        while b > a && is_js_space(s[b - 1]) {
            b -= 1;
        }
    }
    new_string(vm, &s[a..b])
}

fn pad(vm: &mut Vm, this: Value, args: &[Value], at_start: bool) -> RResult<Value> {
    let (v, s) = this_str(vm, this)?;
    let target = integer_arg(vm, arg(args, 0))?;
    let filler = match args.get(1).copied().filter(|f| !f.is_undefined()) {
        Some(f) => units_arg(vm, f)?,
        None => alloc::vec![u16::from(b' ')],
    };
    if target <= s.len() as f64 || filler.is_empty() {
        return Ok(v);
    }
    if target > MAX_STRING_LEN as f64 {
        return Err(RuntimeError::Range("string too long"));
    }
    let missing = target as usize - s.len();
    let padding: JsString = filler.iter().copied().cycle().take(missing).collect();
    let mut out = JsString::with_capacity(target as usize);
    if at_start {
        out.extend_from_slice(&padding);
        out.extend_from_slice(&s);
    } else {
        out.extend_from_slice(&s);
        out.extend_from_slice(&padding);
    }
    new_string(vm, &out)
}

fn repeat(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    let n = integer_arg(vm, arg(args, 0))?;
    if n < 0.0 || n.is_infinite() {
        return Err(RuntimeError::Range("invalid repeat count"));
    }
    if s.len() as f64 * n > MAX_STRING_LEN as f64 {
        return Err(RuntimeError::Range("string too long"));
    }
    let mut out = JsString::with_capacity(s.len() * n as usize);
    for _ in 0..n as usize {
        out.extend_from_slice(&s);
    }
    new_string(vm, &out)
}

fn split(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (v, s) = this_str(vm, this)?;
    let limit = match args.get(1).copied().filter(|l| !l.is_undefined()) {
        Some(l) => number::to_uint32(vm.to_number(l)?) as usize,
        None => usize::MAX,
    };
    let sep = arg(args, 0);
    if let Some(re) = regexp::as_regexp(vm, sep) {
        return regexp::string_split(vm, v, &s, re, limit);
    }
    let mut parts: Vec<Value> = Vec::new();
    if sep.is_undefined() {
        parts.push(v);
    } else {
        let sep = units_arg(vm, sep)?;
        if sep.is_empty() {
            for u in &s {
                if parts.len() >= limit {
                    break;
                }
                parts.push(vm.heap.alloc_string_utf16(alloc::vec![*u]));
            }
        } else {
            let mut from = 0;
            while let Some(i) = find(&s, &sep, from) {
                parts.push(vm.heap.alloc_string_utf16(s[from..i].to_vec()));
                from = i + sep.len();
            }
            parts.push(vm.heap.alloc_string_utf16(s[from..].to_vec()));
            parts.truncate(limit);
        }
    }
    if limit == 0 {
        parts.clear();
    }
    Ok(Value::object(
        vm.heap.alloc_array(Some(vm.realm.array_prototype), parts),
    ))
}

fn concat(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, mut s) = this_str(vm, this)?;
    for a in args {
        s.extend(vm.string_of(*a)?);
        if s.len() > MAX_STRING_LEN {
            return Err(RuntimeError::Range("string too long"));
        }
    }
    new_string(vm, &s)
}

/// Expands `$&`, `$$`, `` $` `` and `$'` in a replacement string.
fn expand_replacement(
    template: &[u16],
    matched: &[u16],
    before: &[u16],
    after: &[u16],
) -> JsString {
    let mut out = JsString::new();
    let mut i = 0;
    while i < template.len() {
        let c = template[i];
        if c == u16::from(b'$') && i + 1 < template.len() {
            match template[i + 1] as u8 as char {
                '$' if template[i + 1] < 128 => {
                    out.push(c);
                    i += 2;
                    continue;
                }
                '&' if template[i + 1] < 128 => {
                    out.extend_from_slice(matched);
                    i += 2;
                    continue;
                }
                '`' if template[i + 1] < 128 => {
                    out.extend_from_slice(before);
                    i += 2;
                    continue;
                }
                '\'' if template[i + 1] < 128 => {
                    out.extend_from_slice(after);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn replace(vm: &mut Vm, this: Value, args: &[Value], all: bool) -> RResult<Value> {
    let (subject, s) = this_str(vm, this)?;
    if let Some(re) = regexp::as_regexp(vm, arg(args, 0)) {
        return regexp::string_replace(vm, subject, &s, re, arg(args, 1), all);
    }
    let pattern = units_arg(vm, arg(args, 0))?;
    let replacement = arg(args, 1);
    let is_fn = !matches!(vm.callable(replacement), Callable::No);
    let template = if is_fn {
        JsString::new()
    } else {
        units_arg(vm, replacement)?
    };
    let mut matches = Vec::new();
    let mut from = 0;
    while let Some(i) = find(&s, &pattern, from) {
        matches.push(i);
        from = i + pattern.len().max(1);
        if !all || from > s.len() {
            break;
        }
    }
    if matches.is_empty() {
        return Ok(subject);
    }
    let at = vm.pinned.len();
    vm.pinned.push(subject);
    let mut out = JsString::new();
    let mut last = 0;
    let mut failure = None;
    for i in matches {
        out.extend_from_slice(&s[last..i]);
        let matched = &s[i..i + pattern.len()];
        if is_fn {
            let m = vm.heap.alloc_string_utf16(matched.to_vec());
            vm.pinned.push(m);
            match vm.call_value(
                replacement,
                Value::UNDEFINED,
                &[m, Value::number(i as f64), subject],
            ) {
                Ok(r) => match vm.string_of(r) {
                    Ok(u) => out.extend(u),
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                },
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        } else {
            out.extend(expand_replacement(
                &template,
                matched,
                &s[..i],
                &s[i + pattern.len()..],
            ));
        }
        last = i + pattern.len();
        if out.len() > MAX_STRING_LEN {
            failure = Some(RuntimeError::Range("string too long"));
            break;
        }
    }
    vm.pinned.truncate(at);
    if let Some(e) = failure {
        return Err(e);
    }
    out.extend_from_slice(&s[last..]);
    new_string(vm, &out)
}

fn locale_compare(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, a) = this_str(vm, this)?;
    let b = units_arg(vm, arg(args, 0))?;
    Ok(Value::int(match a.cmp(&b) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }))
}

fn is_well_formed(vm: &mut Vm, this: Value, _args: &[Value]) -> RResult<Value> {
    let (_, s) = this_str(vm, this)?;
    Ok(Value::bool(char::decode_utf16(s).all(|c| c.is_ok())))
}
