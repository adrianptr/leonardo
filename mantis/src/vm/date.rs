//! The `Date` object.
//!
//! Times are milliseconds since the epoch held in a double. There is no time
//! zone support yet, local time is UTC. The current time comes from the host
//! through `Vm::set_clock`.

use super::*;
use crate::math;

const MS_PER_DAY: f64 = 86_400_000.0;
const MAX_TIME: f64 = 8.64e15;
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    let proto = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    let ctor = vm.define_native(global, "Date", date_constructor);
    vm.define_value(ctor, "prototype", Value::object(proto));
    vm.define_value(proto, "constructor", Value::object(ctor));
    vm.define_native(ctor, "now", |vm, _, _| {
        Ok(Value::number(math::floor((vm.clock)())))
    });
    vm.define_native(ctor, "parse", |vm, _, a| {
        let units = vm.string_of(arg(a, 0))?;
        Ok(Value::number(parse(&String::from_utf16_lossy(&units))))
    });
    vm.define_native(ctor, "UTC", |vm, _, a| {
        Ok(Value::number(from_components(vm, a)?))
    });

    macro_rules! getters {
        ($($local:literal, $utc:literal, $field:expr;)*) => {$(
            vm.define_native(proto, $local, |vm, t, _| get(vm, t, $field));
            vm.define_native(proto, $utc, |vm, t, _| get(vm, t, $field));
        )*};
    }
    getters! {
        "getFullYear", "getUTCFullYear", 0;
        "getMonth", "getUTCMonth", 1;
        "getDate", "getUTCDate", 2;
        "getDay", "getUTCDay", 7;
        "getHours", "getUTCHours", 3;
        "getMinutes", "getUTCMinutes", 4;
        "getSeconds", "getUTCSeconds", 5;
        "getMilliseconds", "getUTCMilliseconds", 6;
    }
    macro_rules! setters {
        ($($local:literal, $utc:literal, $first:expr, $max:expr;)*) => {$(
            vm.define_native(proto, $local, |vm, t, a| set(vm, t, a, $first, $max));
            vm.define_native(proto, $utc, |vm, t, a| set(vm, t, a, $first, $max));
        )*};
    }
    setters! {
        "setFullYear", "setUTCFullYear", 0, 3;
        "setMonth", "setUTCMonth", 1, 2;
        "setDate", "setUTCDate", 2, 1;
        "setHours", "setUTCHours", 3, 4;
        "setMinutes", "setUTCMinutes", 4, 3;
        "setSeconds", "setUTCSeconds", 5, 2;
        "setMilliseconds", "setUTCMilliseconds", 6, 1;
    }
    let plain: [(&'static str, NativeFn); 14] = [
        ("getTime", |vm, t, _| {
            this_time(vm, t).map(|(_, n)| Value::number(n))
        }),
        ("valueOf", |vm, t, _| {
            this_time(vm, t).map(|(_, n)| Value::number(n))
        }),
        ("getTimezoneOffset", |vm, t, _| {
            let (_, n) = this_time(vm, t)?;
            Ok(Value::number(if n.is_nan() { f64::NAN } else { 0.0 }))
        }),
        ("setTime", |vm, t, a| {
            let (h, _) = this_time(vm, t)?;
            let n = vm.to_number(arg(a, 0))?;
            let n = time_clip(n);
            vm.heap.object_mut(h).kind = ObjectKind::Date(n);
            Ok(Value::number(n))
        }),
        ("toISOString", |vm, t, _| {
            let (_, n) = this_time(vm, t)?;
            if n.is_nan() {
                return Err(RuntimeError::Range("invalid time value"));
            }
            Ok(vm.heap.alloc_string(&iso(n)))
        }),
        ("toJSON", |vm, t, _| {
            let (_, n) = this_time(vm, t)?;
            if n.is_nan() {
                return Ok(Value::NULL);
            }
            Ok(vm.heap.alloc_string(&iso(n)))
        }),
        ("toString", |vm, t, _| text(vm, t, Format::Full)),
        ("toDateString", |vm, t, _| text(vm, t, Format::Date)),
        ("toTimeString", |vm, t, _| text(vm, t, Format::Time)),
        ("toUTCString", |vm, t, _| text(vm, t, Format::Utc)),
        ("toGMTString", |vm, t, _| text(vm, t, Format::Utc)),
        ("toLocaleString", |vm, t, _| text(vm, t, Format::Local)),
        ("toLocaleDateString", |vm, t, _| {
            text(vm, t, Format::LocalDate)
        }),
        ("toLocaleTimeString", |vm, t, _| {
            text(vm, t, Format::LocalTime)
        }),
    ];
    for (name, f) in plain {
        vm.define_native(proto, name, f);
    }
}

// Calendar arithmetic

fn floor_div(a: f64, b: f64) -> f64 {
    math::floor(a / b)
}

/// Days since the epoch of a civil date, the month counted from 1.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Civil date of a day count, the month counted from 1.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn time_clip(t: f64) -> f64 {
    if !t.is_finite() || t.abs() > MAX_TIME {
        f64::NAN
    } else {
        number::trunc(t) + 0.0
    }
}

/// Year, month from 0, day of month, hours, minutes, seconds, milliseconds, weekday.
fn split(t: f64) -> [f64; 8] {
    let days = floor_div(t, MS_PER_DAY);
    let ms = t - days * MS_PER_DAY;
    let (y, m, d) = civil_from_days(days as i64);
    [
        y as f64,
        (m - 1) as f64,
        d as f64,
        math::floor(ms / 3_600_000.0),
        math::floor(ms / 60_000.0) % 60.0,
        math::floor(ms / 1000.0) % 60.0,
        ms % 1000.0,
        ((days as i64 + 4).rem_euclid(7)) as f64,
    ]
}

/// Builds a time from the fields year, month, day, hours, minutes, seconds, milliseconds.
fn compose(f: &[f64; 7]) -> f64 {
    if f.iter().any(|x| !x.is_finite()) {
        return f64::NAN;
    }
    let f = f.map(number::trunc);
    let year = f[0] + math::floor(f[1] / 12.0);
    let month = f[1] - 12.0 * math::floor(f[1] / 12.0);
    if year.abs() > 400_000.0 {
        return f64::NAN;
    }
    let days = days_from_civil(year as i64, month as i64 + 1, 1) as f64 + f[2] - 1.0;
    time_clip(days * MS_PER_DAY + f[3] * 3_600_000.0 + f[4] * 60_000.0 + f[5] * 1000.0 + f[6])
}

// Parsing

fn parse(text: &str) -> f64 {
    parse_iso(text.trim())
        .or_else(|| parse_loose(text))
        .map_or(f64::NAN, time_clip)
}

fn digits(s: &[u8], at: &mut usize, count: usize) -> Option<f64> {
    let part = s.get(*at..*at + count)?;
    if !part.iter().all(u8::is_ascii_digit) {
        return None;
    }
    *at += count;
    Some(part.iter().fold(0.0, |n, d| n * 10.0 + f64::from(d - b'0')))
}

fn parse_iso(text: &str) -> Option<f64> {
    let s = text.as_bytes();
    let mut at = 0;
    let sign = match s.first()? {
        b'+' => {
            at = 1;
            Some(1.0)
        }
        b'-' => {
            at = 1;
            Some(-1.0)
        }
        _ => None,
    };
    let mut year = match sign {
        Some(_) => digits(s, &mut at, 6)?,
        None => digits(s, &mut at, 4)?,
    };
    if let Some(sg) = sign {
        year *= sg;
    }
    let (mut month, mut day) = (1.0, 1.0);
    if s.get(at) == Some(&b'-') {
        at += 1;
        month = digits(s, &mut at, 2)?;
        if s.get(at) == Some(&b'-') {
            at += 1;
            day = digits(s, &mut at, 2)?;
        }
    }
    let (mut h, mut mi, mut sec, mut ms) = (0.0, 0.0, 0.0, 0.0);
    let mut offset = 0.0;
    if matches!(s.get(at), Some(b'T' | b't' | b' ')) {
        at += 1;
        h = digits(s, &mut at, 2)?;
        if s.get(at) != Some(&b':') {
            return None;
        }
        at += 1;
        mi = digits(s, &mut at, 2)?;
        if s.get(at) == Some(&b':') {
            at += 1;
            sec = digits(s, &mut at, 2)?;
            if s.get(at) == Some(&b'.') {
                at += 1;
                let start = at;
                while s.get(at).is_some_and(u8::is_ascii_digit) {
                    at += 1;
                }
                if at == start {
                    return None;
                }
                let mut scale = 100.0;
                for d in &s[start..at.min(start + 3)] {
                    ms += f64::from(d - b'0') * scale;
                    scale /= 10.0;
                }
            }
        }
        match s.get(at) {
            Some(b'Z' | b'z') => at += 1,
            Some(&c @ (b'+' | b'-')) => {
                at += 1;
                let oh = digits(s, &mut at, 2)?;
                if s.get(at) == Some(&b':') {
                    at += 1;
                }
                let om = digits(s, &mut at, 2)?;
                offset = (oh * 60.0 + om) * 60_000.0 * if c == b'+' { 1.0 } else { -1.0 };
            }
            _ => {}
        }
    }
    if at != s.len()
        || !(1.0..=12.0).contains(&month)
        || !(1.0..=31.0).contains(&day)
        || h > 24.0
        || mi > 59.0
        || sec > 59.0
    {
        return None;
    }
    let t = compose(&[year, month - 1.0, day, h, mi, sec, ms]);
    Some(t - offset)
}

/// Forms such as `Thu, 01 Jan 1970 00:00:00 GMT` and `Jan 1 1970 10:00`.
fn parse_loose(text: &str) -> Option<f64> {
    let (mut year, mut month, mut day) = (None, None, None);
    let (mut h, mut mi, mut sec) = (0.0, 0.0, 0.0);
    let mut offset = 0.0;
    for token in text.split([' ', ',']).filter(|t| !t.is_empty()) {
        let lower = token.to_ascii_lowercase();
        if let Some(i) = MONTHS
            .iter()
            .position(|m| lower.len() >= 3 && lower.starts_with(&m.to_ascii_lowercase()))
        {
            month = Some(i as f64);
        } else if DAYS
            .iter()
            .any(|d| lower.starts_with(&d.to_ascii_lowercase()))
        {
        } else if token.contains(':') {
            let mut parts = token.split(':').map(|p| p.parse::<f64>().ok());
            h = parts.next()??;
            mi = parts.next()??;
            sec = parts.next().flatten().unwrap_or(0.0);
        } else if let Some(zone) = lower.strip_prefix("gmt").or(lower.strip_prefix("utc")) {
            if zone.len() == 5 {
                let sign = if zone.starts_with('-') { -1.0 } else { 1.0 };
                let oh: f64 = zone[1..3].parse().ok()?;
                let om: f64 = zone[3..5].parse().ok()?;
                offset = sign * (oh * 60.0 + om) * 60_000.0;
            }
        } else if token.starts_with('(') || token == "z" {
        } else if let Ok(n) = token.parse::<f64>() {
            if day.is_none() && n <= 31.0 && token.len() <= 2 {
                day = Some(n);
            } else {
                year = Some(n);
            }
        } else {
            return None;
        }
    }
    let t = compose(&[year?, month?, day.unwrap_or(1.0), h, mi, sec, 0.0]);
    Some(t - offset)
}

// Construction

fn from_components(vm: &mut Vm, args: &[Value]) -> RResult<f64> {
    let mut f = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (i, a) in args.iter().take(7).enumerate() {
        f[i] = vm.to_number(*a)?;
    }
    if f[0].is_finite() {
        let y = number::trunc(f[0]);
        if (0.0..=99.0).contains(&y) {
            f[0] = 1900.0 + y;
        }
    }
    Ok(compose(&f))
}

fn date_constructor(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let fresh = this
        .as_object()
        .filter(|h| matches!(vm.heap.object(*h).kind, ObjectKind::Ordinary));
    let Some(fresh) = fresh else {
        let now = math::floor((vm.clock)());
        return Ok(vm.heap.alloc_string(&full(now)));
    };
    let t = match args.len() {
        0 => time_clip(math::floor((vm.clock)())),
        1 => {
            let v = args[0];
            let existing = v.as_object().and_then(|h| match vm.heap.object(h).kind {
                ObjectKind::Date(n) => Some(n),
                _ => None,
            });
            match existing {
                Some(n) => n,
                None => {
                    let p = vm.primitive_with(v, Hint::Default)?;
                    if p.as_string().is_some() {
                        let units = vm.to_string_units(p)?;
                        parse(&String::from_utf16_lossy(&units))
                    } else {
                        time_clip(vm.to_number(p)?)
                    }
                }
            }
        }
        _ => from_components(vm, args)?,
    };
    vm.heap.object_mut(fresh).kind = ObjectKind::Date(t);
    Ok(this)
}

// Methods

fn this_time(vm: &Vm, this: Value) -> RResult<(Handle, f64)> {
    this.as_object()
        .and_then(|h| match vm.heap.object(h).kind {
            ObjectKind::Date(n) => Some((h, n)),
            _ => None,
        })
        .ok_or(RuntimeError::Type("receiver is not a Date"))
}

fn get(vm: &mut Vm, this: Value, field: usize) -> RResult<Value> {
    let (_, t) = this_time(vm, this)?;
    if t.is_nan() {
        return Ok(Value::number(f64::NAN));
    }
    Ok(Value::number(split(t)[field]))
}

fn set(vm: &mut Vm, this: Value, args: &[Value], first: usize, max: usize) -> RResult<Value> {
    let (h, t) = this_time(vm, this)?;
    let mut nums = Vec::new();
    for a in args.iter().take(max) {
        nums.push(vm.to_number(*a)?);
    }
    let base = if t.is_nan() {
        if first == 0 {
            split(0.0)
        } else {
            return Ok(Value::number(f64::NAN));
        }
    } else {
        split(t)
    };
    let mut f = [
        base[0], base[1], base[2], base[3], base[4], base[5], base[6],
    ];
    if nums.is_empty() {
        f[first] = f64::NAN;
    }
    for (i, n) in nums.into_iter().enumerate() {
        f[first + i] = n;
    }
    let n = compose(&f);
    vm.heap.object_mut(h).kind = ObjectKind::Date(n);
    Ok(Value::number(n))
}

#[derive(Clone, Copy)]
enum Format {
    Full,
    Date,
    Time,
    Utc,
    Local,
    LocalDate,
    LocalTime,
}

fn text(vm: &mut Vm, this: Value, format: Format) -> RResult<Value> {
    let (_, t) = this_time(vm, this)?;
    let s = if t.is_nan() {
        "Invalid Date".into()
    } else {
        match format {
            Format::Full => full(t),
            Format::Date => date_part(t),
            Format::Time => time_part(t),
            Format::Utc => utc(t),
            Format::Local => alloc::format!("{} {}", plain_date(t), plain_time(t)),
            Format::LocalDate => plain_date(t),
            Format::LocalTime => plain_time(t),
        }
    };
    Ok(vm.heap.alloc_string(&s))
}

fn year_text(y: f64) -> String {
    if y < 0.0 {
        alloc::format!("-{:06}", -y as i64)
    } else {
        alloc::format!("{:04}", y as i64)
    }
}

fn date_part(t: f64) -> String {
    let f = split(t);
    alloc::format!(
        "{} {} {:02} {}",
        DAYS[f[7] as usize],
        MONTHS[f[1] as usize],
        f[2] as i64,
        year_text(f[0])
    )
}

fn time_part(t: f64) -> String {
    let f = split(t);
    alloc::format!(
        "{:02}:{:02}:{:02} GMT+0000 (UTC)",
        f[3] as i64,
        f[4] as i64,
        f[5] as i64
    )
}

pub(super) fn full(t: f64) -> String {
    if t.is_nan() {
        return "Invalid Date".into();
    }
    alloc::format!("{} {}", date_part(t), time_part(t))
}

fn utc(t: f64) -> String {
    let f = split(t);
    alloc::format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        DAYS[f[7] as usize],
        f[2] as i64,
        MONTHS[f[1] as usize],
        year_text(f[0]),
        f[3] as i64,
        f[4] as i64,
        f[5] as i64
    )
}

fn plain_date(t: f64) -> String {
    let f = split(t);
    alloc::format!(
        "{}-{:02}-{:02}",
        year_text(f[0]),
        f[1] as i64 + 1,
        f[2] as i64
    )
}

fn plain_time(t: f64) -> String {
    let f = split(t);
    alloc::format!("{:02}:{:02}:{:02}", f[3] as i64, f[4] as i64, f[5] as i64)
}

fn iso(t: f64) -> String {
    let f = split(t);
    let y = f[0] as i64;
    let year = if (0..=9999).contains(&y) {
        alloc::format!("{y:04}")
    } else if y < 0 {
        alloc::format!("-{:06}", -y)
    } else {
        alloc::format!("+{y:06}")
    };
    alloc::format!(
        "{}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year,
        f[1] as i64 + 1,
        f[2] as i64,
        f[3] as i64,
        f[4] as i64,
        f[5] as i64,
        f[6] as i64
    )
}
