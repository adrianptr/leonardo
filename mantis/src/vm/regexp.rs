//! `RegExp` and the regular expression forms of the `String` methods.

use super::*;
use crate::heap::RegExpData;
use crate::regex::{self, Regex};

const UNSET: usize = usize::MAX;
const CACHE_LIMIT: usize = 64;

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    let proto = vm.realm.regexp_prototype;
    let ctor = vm.define_native(global, "RegExp", regexp_constructor);
    vm.define_value(ctor, "prototype", Value::object(proto));
    vm.define_value(proto, "constructor", Value::object(ctor));
    vm.define_native(proto, "exec", |vm, t, a| {
        let (h, text, units) = receiver_and_text(vm, t, arg(a, 0))?;
        match builtin_exec(vm, h, &units)? {
            Some(caps) => Ok(match_array(vm, h, text, &units, &caps)),
            None => Ok(Value::NULL),
        }
    });
    vm.define_native(proto, "test", |vm, t, a| {
        let (h, _, units) = receiver_and_text(vm, t, arg(a, 0))?;
        Ok(Value::bool(builtin_exec(vm, h, &units)?.is_some()))
    });
    vm.define_native(proto, "toString", |vm, t, _| {
        let h = this_regexp(vm, t)?;
        let ObjectKind::RegExp(r) = &vm.heap.object(h).kind else {
            unreachable!()
        };
        let mut out: JsString = "/".encode_utf16().collect();
        out.extend_from_slice(&r.source);
        out.extend(alloc::format!("/{}", sorted_flags(&r.flags)).encode_utf16());
        Ok(vm.heap.alloc_string_utf16(out))
    });
    let source = vm.native_with_data(
        "source",
        |vm, t, _| {
            let h = this_regexp(vm, t)?;
            let ObjectKind::RegExp(r) = &vm.heap.object(h).kind else {
                unreachable!()
            };
            let text = if r.source.is_empty() {
                "(?:)".encode_utf16().collect()
            } else {
                r.source.clone()
            };
            Ok(vm.heap.alloc_string_utf16(text))
        },
        [Value::UNDEFINED; 4],
    );
    let name = vm.heap.intern("source");
    vm.define_accessor(proto, Key::Name(name), source, false);
    let flags = vm.native_with_data(
        "flags",
        |vm, t, _| {
            let h = this_regexp(vm, t)?;
            let ObjectKind::RegExp(r) = &vm.heap.object(h).kind else {
                unreachable!()
            };
            let text = sorted_flags(&r.flags);
            Ok(vm.heap.alloc_string(&text))
        },
        [Value::UNDEFINED; 4],
    );
    let name = vm.heap.intern("flags");
    vm.define_accessor(proto, Key::Name(name), flags, false);
    macro_rules! flag_getter {
        ($($name:literal, $letter:literal;)*) => {$(
            let getter = vm.native_with_data($name, |vm, t, _| {
                let h = this_regexp(vm, t)?;
                let ObjectKind::RegExp(r) = &vm.heap.object(h).kind else {
                    unreachable!()
                };
                Ok(Value::bool(r.flags.contains($letter)))
            }, [Value::UNDEFINED; 4]);
            let name = vm.heap.intern($name);
            vm.define_accessor(proto, Key::Name(name), getter, false);
        )*};
    }
    flag_getter! {
        "global", 'g';
        "ignoreCase", 'i';
        "multiline", 'm';
        "dotAll", 's';
        "unicode", 'u';
        "sticky", 'y';
        "hasIndices", 'd';
    }
}

fn sorted_flags(flags: &str) -> String {
    "dgimsuy".chars().filter(|c| flags.contains(*c)).collect()
}

fn syntax_error(vm: &mut Vm, message: &str) -> RuntimeError {
    RuntimeError::Thrown(vm.new_error(ErrorKind::Syntax, message))
}

fn this_regexp(vm: &Vm, this: Value) -> RResult<Handle> {
    as_regexp(vm, this).ok_or(RuntimeError::Type("receiver is not a RegExp"))
}

pub(super) fn as_regexp(vm: &Vm, v: Value) -> Option<Handle> {
    v.as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::RegExp(_)))
}

fn receiver_and_text(vm: &mut Vm, this: Value, text: Value) -> RResult<(Handle, Value, JsString)> {
    let h = this_regexp(vm, this)?;
    let units = vm.string_of(text)?;
    let value = vm.heap.alloc_string_utf16(units.clone());
    Ok((h, value, units))
}

fn regex_of(vm: &Vm, h: Handle) -> Rc<Regex> {
    match &vm.heap.object(h).kind {
        ObjectKind::RegExp(r) => r.regex.clone(),
        _ => unreachable!("checked by the caller"),
    }
}

/// Builds a RegExp object, compiling the pattern or taking it from the cache.
pub(super) fn create(vm: &mut Vm, pattern: &[u16], flags: &str) -> RResult<Value> {
    let key = (pattern.to_vec(), String::from(flags));
    let regex = match vm.regex_cache.get(&key) {
        Some(r) => r.clone(),
        None => {
            let compiled = regex::compile(pattern, flags).map_err(|m| syntax_error(vm, m))?;
            let rc = Rc::new(compiled);
            if vm.regex_cache.len() >= CACHE_LIMIT {
                vm.regex_cache.clear();
            }
            vm.regex_cache.insert(key, rc.clone());
            rc
        }
    };
    let object = vm.heap.alloc_object(Some(vm.realm.regexp_prototype));
    vm.heap.object_mut(object).kind = ObjectKind::RegExp(Box::new(RegExpData {
        regex,
        source: pattern.to_vec(),
        flags: String::from(flags),
    }));
    set_last_index(vm, object, 0);
    Ok(Value::object(object))
}

fn regexp_constructor(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let pattern = arg(args, 0);
    let flags = arg(args, 1);
    let (source, inherited) = match as_regexp(vm, pattern) {
        Some(h) => {
            let ObjectKind::RegExp(r) = &vm.heap.object(h).kind else {
                unreachable!()
            };
            (r.source.clone(), Some(r.flags.clone()))
        }
        None if pattern.is_undefined() => (JsString::new(), None),
        None => (vm.string_of(pattern)?, None),
    };
    let flags = if flags.is_undefined() {
        inherited.unwrap_or_default()
    } else {
        String::from_utf16_lossy(&vm.string_of(flags)?)
    };
    create(vm, &source, &flags)
}

// lastIndex

fn last_index(vm: &mut Vm, h: Handle) -> RResult<usize> {
    let name = vm.heap.intern("lastIndex");
    let v = vm.get_value(Value::object(h), Key::Name(name))?;
    let n = vm.to_number(v)?;
    Ok(if n.is_nan() || n < 0.0 {
        0
    } else {
        number::trunc(n).min(1e15) as usize
    })
}

fn set_last_index(vm: &mut Vm, h: Handle, n: usize) {
    let key = vm.heap.key("lastIndex");
    vm.heap.define(
        h,
        key,
        Property::Data {
            value: Value::number(n as f64),
            flags: WRITABLE,
        },
    );
}

fn run(
    vm: &mut Vm,
    regex: &Regex,
    units: &[u16],
    from: usize,
    sticky: bool,
) -> RResult<Option<Vec<usize>>> {
    regex
        .exec_with(units, from, sticky)
        .map_err(|_| RuntimeError::Range("regular expression is too complex"))
        .inspect_err(|_| {
            let _ = vm;
        })
}

/// RegExpBuiltinExec: honors and updates `lastIndex` for global and sticky patterns.
fn builtin_exec(vm: &mut Vm, h: Handle, units: &[u16]) -> RResult<Option<Vec<usize>>> {
    let regex = regex_of(vm, h);
    let flags = regex.flags();
    let uses_last = flags.global || flags.sticky;
    let from = if uses_last { last_index(vm, h)? } else { 0 };
    if from > units.len() {
        set_last_index(vm, h, 0);
        return Ok(None);
    }
    let result = run(vm, &regex, units, from, flags.sticky)?;
    if uses_last {
        match &result {
            Some(caps) => set_last_index(vm, h, caps[1]),
            None => set_last_index(vm, h, 0),
        }
    }
    Ok(result)
}

fn group_value(vm: &mut Vm, units: &[u16], caps: &[usize], i: usize) -> Value {
    if caps[2 * i] == UNSET || caps[2 * i + 1] == UNSET {
        Value::UNDEFINED
    } else {
        vm.heap
            .alloc_string_utf16(units[caps[2 * i]..caps[2 * i + 1]].to_vec())
    }
}

fn groups_object(vm: &mut Vm, regex: &Regex, units: &[u16], caps: &[usize]) -> Value {
    if regex.group_names().is_empty() {
        return Value::UNDEFINED;
    }
    let object = vm.heap.alloc_object(None);
    for (name, index) in regex.group_names() {
        let v = group_value(vm, units, caps, *index);
        let key = vm.heap.intern(name);
        vm.define_data(object, Key::Name(key), v);
    }
    Value::object(object)
}

/// The array that `exec` returns, with `index`, `input` and `groups`.
fn match_array(vm: &mut Vm, h: Handle, text: Value, units: &[u16], caps: &[usize]) -> Value {
    let regex = regex_of(vm, h);
    let items: Vec<Value> = (0..regex.group_count())
        .map(|i| group_value(vm, units, caps, i))
        .collect();
    let array = vm.heap.alloc_array(Some(vm.realm.array_prototype), items);
    let groups = groups_object(vm, &regex, units, caps);
    for (name, value) in [
        ("index", Value::number(caps[0] as f64)),
        ("input", text),
        ("groups", groups),
    ] {
        let key = vm.heap.intern(name);
        vm.define_data(array, Key::Name(key), value);
    }
    Value::object(array)
}

// String methods

/// A RegExp for a pattern argument that may be a string.
fn pattern_arg(vm: &mut Vm, v: Value, flags: &str) -> RResult<Handle> {
    if let Some(h) = as_regexp(vm, v) {
        return Ok(h);
    }
    let source = if v.is_undefined() {
        JsString::new()
    } else {
        vm.string_of(v)?
    };
    let made = create(vm, &source, flags)?;
    Ok(made.as_object().expect("object"))
}

fn subject(vm: &mut Vm, this: Value) -> RResult<(Value, JsString)> {
    if this.is_undefined() || this.is_null() {
        return Err(RuntimeError::Type(
            "string method called on null or undefined",
        ));
    }
    let units = vm.string_of(this)?;
    let value = if this.as_string().is_some() {
        this
    } else {
        vm.heap.alloc_string_utf16(units.clone())
    };
    Ok((value, units))
}

/// Every match from the start, advancing past empty matches.
fn all_matches(vm: &mut Vm, regex: &Regex, units: &[u16]) -> RResult<Vec<Vec<usize>>> {
    let mut out = Vec::new();
    let mut from = 0;
    while from <= units.len() {
        let Some(caps) = run(vm, regex, units, from, regex.flags().sticky)? else {
            break;
        };
        from = if caps[1] == caps[0] {
            advance(regex, units, caps[1])
        } else {
            caps[1]
        };
        out.push(caps);
        if out.len() > MAX_ARRAY_LEN {
            return Err(RuntimeError::Range("too many matches"));
        }
    }
    Ok(out)
}

fn advance(regex: &Regex, units: &[u16], at: usize) -> usize {
    let pair = regex.flags().unicode
        && at + 1 < units.len()
        && (0xD800..0xDC00).contains(&units[at])
        && (0xDC00..0xE000).contains(&units[at + 1]);
    at + if pair { 2 } else { 1 }
}

pub(super) fn string_match(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (text, units) = subject(vm, this)?;
    let h = pattern_arg(vm, arg(args, 0), "")?;
    let regex = regex_of(vm, h);
    if !regex.flags().global {
        return match builtin_exec(vm, h, &units)? {
            Some(caps) => Ok(match_array(vm, h, text, &units, &caps)),
            None => Ok(Value::NULL),
        };
    }
    set_last_index(vm, h, 0);
    let matches = all_matches(vm, &regex, &units)?;
    if matches.is_empty() {
        return Ok(Value::NULL);
    }
    let items: Vec<Value> = matches
        .iter()
        .map(|c| group_value(vm, &units, c, 0))
        .collect();
    Ok(Value::object(
        vm.heap.alloc_array(Some(vm.realm.array_prototype), items),
    ))
}

/// Returns an iterator over the match arrays.
pub(super) fn string_match_all(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (text, units) = subject(vm, this)?;
    let pattern = arg(args, 0);
    if let Some(h) = as_regexp(vm, pattern) {
        if !regex_of(vm, h).flags().global {
            return Err(RuntimeError::Type(
                "matchAll needs a global regular expression",
            ));
        }
    }
    let h = pattern_arg(vm, pattern, "g")?;
    let regex = regex_of(vm, h);
    let matches = all_matches(vm, &regex, &units)?;
    let items: Vec<Value> = matches
        .iter()
        .map(|c| match_array(vm, h, text, &units, c))
        .collect();
    let list = Value::object(vm.heap.alloc_array(Some(vm.realm.array_prototype), items));
    Ok(super::collections::make_list_iterator(vm, list, 1))
}

pub(super) fn string_search(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let (_, units) = subject(vm, this)?;
    let h = pattern_arg(vm, arg(args, 0), "")?;
    let regex = regex_of(vm, h);
    let found = run(vm, &regex, &units, 0, false)?;
    Ok(Value::number(found.map_or(-1.0, |c| c[0] as f64)))
}

pub(super) fn string_split(
    vm: &mut Vm,
    text: Value,
    units: &[u16],
    re: Handle,
    limit: usize,
) -> RResult<Value> {
    let regex = regex_of(vm, re);
    let mut parts: Vec<Value> = Vec::new();
    if limit == 0 {
        return Ok(Value::object(
            vm.heap.alloc_array(Some(vm.realm.array_prototype), parts),
        ));
    }
    if units.is_empty() {
        if run(vm, &regex, units, 0, true)?.is_none() {
            parts.push(text);
        }
        return Ok(Value::object(
            vm.heap.alloc_array(Some(vm.realm.array_prototype), parts),
        ));
    }
    let (mut p, mut q) = (0, 0);
    'scan: while q < units.len() {
        let Some(caps) = run(vm, &regex, units, q, false)? else {
            break;
        };
        let (ms, me) = (caps[0], caps[1]);
        if ms >= units.len() {
            break;
        }
        if me == p {
            q = advance(&regex, units, ms.max(q));
            continue;
        }
        parts.push(vm.heap.alloc_string_utf16(units[p..ms].to_vec()));
        if parts.len() >= limit {
            break 'scan;
        }
        for i in 1..regex.group_count() {
            let v = group_value(vm, units, &caps, i);
            parts.push(v);
            if parts.len() >= limit {
                break 'scan;
            }
        }
        p = me;
        q = p;
    }
    if parts.len() < limit {
        parts.push(vm.heap.alloc_string_utf16(units[p..].to_vec()));
    }
    Ok(Value::object(
        vm.heap.alloc_array(Some(vm.realm.array_prototype), parts),
    ))
}

/// Expands `$$`, `$&`, `` $` ``, `$'`, `$n` and `$<name>`.
fn expand(template: &[u16], units: &[u16], caps: &[usize], regex: &Regex) -> JsString {
    let mut out = JsString::new();
    let groups = regex.group_count();
    let mut i = 0;
    while i < template.len() {
        let c = template[i];
        let next = template.get(i + 1).copied().unwrap_or(0);
        if c != u16::from(b'$') || next == 0 {
            out.push(c);
            i += 1;
            continue;
        }
        let digit = |u: u16| {
            (u16::from(b'0')..=u16::from(b'9'))
                .contains(&u)
                .then(|| (u - u16::from(b'0')) as usize)
        };
        match next as u8 as char {
            '$' if next < 128 => {
                out.push(c);
                i += 2;
            }
            '&' if next < 128 => {
                out.extend_from_slice(&units[caps[0]..caps[1]]);
                i += 2;
            }
            '`' if next < 128 => {
                out.extend_from_slice(&units[..caps[0]]);
                i += 2;
            }
            '\'' if next < 128 => {
                out.extend_from_slice(&units[caps[1]..]);
                i += 2;
            }
            '<' if next < 128 && !regex.group_names().is_empty() => {
                match template[i + 2..].iter().position(|&u| u == u16::from(b'>')) {
                    Some(end) => {
                        let name = String::from_utf16_lossy(&template[i + 2..i + 2 + end]);
                        if let Some((_, g)) = regex.group_names().iter().find(|(n, _)| *n == name) {
                            if caps[2 * g] != UNSET {
                                out.extend_from_slice(&units[caps[2 * g]..caps[2 * g + 1]]);
                            }
                        }
                        i += end + 3;
                    }
                    None => {
                        out.push(c);
                        i += 1;
                    }
                }
            }
            _ => match digit(next) {
                Some(d1) => {
                    let two = template
                        .get(i + 2)
                        .copied()
                        .and_then(digit)
                        .map(|d2| d1 * 10 + d2);
                    let (n, used) = match two {
                        Some(n) if n >= 1 && n < groups => (n, 3),
                        _ if d1 >= 1 && d1 < groups => (d1, 2),
                        _ => (0, 0),
                    };
                    if used == 0 {
                        out.push(c);
                        i += 1;
                    } else {
                        if caps[2 * n] != UNSET {
                            out.extend_from_slice(&units[caps[2 * n]..caps[2 * n + 1]]);
                        }
                        i += used;
                    }
                }
                None => {
                    out.push(c);
                    i += 1;
                }
            },
        }
    }
    out
}

pub(super) fn string_replace(
    vm: &mut Vm,
    text: Value,
    units: &[u16],
    re: Handle,
    replacement: Value,
    all: bool,
) -> RResult<Value> {
    let regex = regex_of(vm, re);
    let flags = regex.flags();
    if all && !flags.global {
        return Err(RuntimeError::Type(
            "replaceAll needs a global regular expression",
        ));
    }
    let is_fn = !matches!(vm.callable(replacement), Callable::No);
    let template = if is_fn {
        JsString::new()
    } else {
        vm.string_of(replacement)?
    };
    let matches = if flags.global {
        set_last_index(vm, re, 0);
        all_matches(vm, &regex, units)?
    } else {
        builtin_exec(vm, re, units)?.into_iter().collect()
    };
    if matches.is_empty() {
        return Ok(text);
    }
    let at = vm.pinned.len();
    vm.pinned.push(text);
    vm.pinned.push(replacement);
    let mut out = JsString::new();
    let mut last = 0;
    let mut failure = None;
    for caps in &matches {
        out.extend_from_slice(&units[last..caps[0]]);
        if is_fn {
            let mark = vm.pinned.len();
            let mut call_args: Vec<Value> = (0..regex.group_count())
                .map(|i| group_value(vm, units, caps, i))
                .collect();
            call_args.push(Value::number(caps[0] as f64));
            call_args.push(text);
            if !regex.group_names().is_empty() {
                call_args.push(groups_object(vm, &regex, units, caps));
            }
            vm.pinned.extend(call_args.iter().copied());
            let result = vm
                .call_value(replacement, Value::UNDEFINED, &call_args)
                .and_then(|r| vm.string_of(r));
            vm.pinned.truncate(mark);
            match result {
                Ok(u) => out.extend(u),
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        } else {
            out.extend(expand(&template, units, caps, &regex));
        }
        last = caps[1];
        if out.len() > MAX_STRING_LEN {
            failure = Some(RuntimeError::Range("string too long"));
            break;
        }
    }
    vm.pinned.truncate(at);
    if let Some(e) = failure {
        return Err(e);
    }
    out.extend_from_slice(&units[last..]);
    if out.len() > MAX_STRING_LEN {
        return Err(RuntimeError::Range("string too long"));
    }
    Ok(vm.heap.alloc_string_utf16(out))
}
