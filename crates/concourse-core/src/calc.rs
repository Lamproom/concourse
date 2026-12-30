//! A small calculator: + - * / % ^, parentheses, a few functions and
//! constants. `=2^10` in the box, or any text that is only math. It also
//! converts units, number bases and clock times: `72F to C`, `255 to hex`,
//! `2pm PST to CET`.

use std::borrow::Cow;

use crate::time;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Tok<'a> {
    Num(f64),
    Op(char),
    Open,
    Close,
    Name(&'a str),
    Comma,
}

fn lex<'a>(s: &'a str) -> Option<Vec<Tok<'a>>> {
    let mut out = Vec::with_capacity(s.len().min(32));
    let bytes = s.as_bytes();
    // `max(3, 5)`: a comma there parts the arguments. With a `;` about, or
    // anywhere else, it groups digits.
    let grouping = s.contains(';');
    let mut calls: Vec<bool> = vec![];
    let mut i = 0;
    while i < bytes.len() {
        let parts = !grouping && calls.last() == Some(&true);
        let rest = &s[i..];
        let c = rest.chars().next()?;
        let clen = c.len_utf8();
        if c.is_whitespace() || c == '_' {
            i += clen;
        } else if c.is_ascii_digit()
            || (c == '.' && bytes.get(i + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            if c == '0' && matches!(bytes.get(i + 1), Some(b'x' | b'X')) {
                let start = i + 2;
                let mut j = start;
                while j < bytes.len() && bytes[j].is_ascii_hexdigit() {
                    j += 1;
                }
                out.push(Tok::Num(i64::from_str_radix(&s[start..j], 16).ok()? as f64));
                i = j;
                continue;
            }
            let start = i;
            let mut has_comma = false;
            while i < bytes.len() {
                let b = bytes[i];
                if b.is_ascii_digit() || b == b'.' {
                    i += 1;
                } else if b == b',' && !parts {
                    has_comma = true;
                    i += 1;
                } else {
                    break;
                }
            }
            if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                let mut j = i + 1;
                if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
                    j += 1;
                }
                if j < bytes.len() && bytes[j].is_ascii_digit() {
                    i = j;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let num = if has_comma {
                let mut clean = String::with_capacity(i - start);
                for &b in &bytes[start..i] {
                    if b != b',' {
                        clean.push(b as char);
                    }
                }
                clean.parse().ok()?
            } else {
                s[start..i].parse().ok()?
            };
            out.push(Tok::Num(num));
        } else if matches!(c, 'x' | 'X')
            && matches!(out.last(), Some(Tok::Num(_) | Tok::Close))
            && s[i + 1..]
                .trim_start()
                .starts_with(|n: char| n.is_ascii_digit() || matches!(n, '.' | '('))
        {
            // 3x4, 1920 x 1080
            out.push(Tok::Op('*'));
            i += 1;
        } else if c.is_alphabetic() {
            let start = i;
            i += clen;
            while i < bytes.len() {
                let nc = s[i..].chars().next()?;
                if nc.is_alphanumeric() {
                    i += nc.len_utf8();
                } else {
                    break;
                }
            }
            out.push(Tok::Name(&s[start..i]));
        } else {
            out.push(match c {
                '+' | '-' | '*' | '/' | '%' | '^' => Tok::Op(c),
                '×' => Tok::Op('*'),
                '÷' => Tok::Op('/'),
                '(' => {
                    calls.push(matches!(out.last(), Some(Tok::Name(n))
                        if ["min", "max", "pow"].iter().any(|f| f.eq_ignore_ascii_case(n))));
                    Tok::Open
                }
                ')' => {
                    calls.pop();
                    Tok::Close
                }
                ';' => Tok::Comma,
                ',' if parts => Tok::Comma,
                _ => return None,
            });
            i += clen;
        }
    }
    Some(out)
}

struct P<'a> {
    t: Vec<Tok<'a>>,
    i: usize,
    /// A step came out far smaller than what went into it, so its last
    /// digits are rounding: 19.99 - 20 + 0.01, sin(pi).
    lost: bool,
}

impl<'a> P<'a> {
    fn peek(&self) -> Option<Tok<'a>> {
        self.t.get(self.i).copied()
    }
    fn next(&mut self) -> Option<Tok<'a>> {
        let t = self.t.get(self.i).copied();
        self.i += 1;
        t
    }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        let mut size = v.abs();
        while let Some(Tok::Op(c @ ('+' | '-'))) = self.peek() {
            self.i += 1;
            let r = self.term()?;
            size = size.max(r.abs());
            v = if c == '+' { v + r } else { v - r };
            self.lost |= v.abs() < 1e-3 * size;
        }
        Some(v)
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            match self.peek() {
                Some(Tok::Op(c @ ('*' | '/' | '%'))) => {
                    self.i += 1;
                    // `50% - 20` means the percent sign, not a remainder.
                    if c == '%' && matches!(self.peek(), Some(Tok::Op(_))) {
                        return None;
                    }
                    let (r, whole) = (self.unary()?, v.abs());
                    v = match c {
                        '*' => v * r,
                        '/' => v / r,
                        _ => v % r,
                    };
                    self.lost |= c == '%' && v.abs() < 1e-3 * whole;
                }
                // 2(3+4), 2pi
                Some(Tok::Open | Tok::Name(_)) => {
                    let r = self.unary()?;
                    v *= r;
                }
                _ => return Some(v),
            }
        }
    }
    fn unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(Tok::Op('-')) => {
                self.i += 1;
                Some(-self.unary()?)
            }
            Some(Tok::Op('+')) => {
                self.i += 1;
                self.unary()
            }
            _ => self.power(),
        }
    }
    fn power(&mut self) -> Option<f64> {
        let b = self.atom()?;
        if let Some(Tok::Op('^')) = self.peek() {
            self.i += 1;
            let e = self.unary()?;
            return Some(b.powf(e));
        }
        Some(b)
    }
    fn atom(&mut self) -> Option<f64> {
        match self.next()? {
            Tok::Num(n) => Some(n),
            Tok::Open => {
                let v = self.expr()?;
                matches!(self.next(), Some(Tok::Close)).then_some(v)
            }
            Tok::Name(n) => {
                if n.eq_ignore_ascii_case("pi") {
                    return Some(std::f64::consts::PI);
                }
                if n.eq_ignore_ascii_case("e") {
                    return Some(std::f64::consts::E);
                }
                if n.eq_ignore_ascii_case("tau") {
                    return Some(std::f64::consts::TAU);
                }
                if !matches!(self.next(), Some(Tok::Open)) {
                    return None;
                }
                let a = self.expr()?;
                let b = if let Some(Tok::Comma) = self.peek() {
                    self.i += 1;
                    Some(self.expr()?)
                } else {
                    None
                };
                if !matches!(self.next(), Some(Tok::Close)) {
                    return None;
                }
                let mut lower = [0u8; 8];
                if n.len() > lower.len() || !n.is_ascii() {
                    return None;
                }
                for (dst, &src) in lower.iter_mut().zip(n.as_bytes()) {
                    *dst = src.to_ascii_lowercase();
                }
                let name = &lower[..n.len()];
                let v = match (name, b) {
                    (b"sqrt", None) => a.sqrt(),
                    (b"abs", None) => a.abs(),
                    (b"sin", None) => a.sin(),
                    (b"cos", None) => a.cos(),
                    (b"tan", None) => a.tan(),
                    (b"ln", None) => a.ln(),
                    (b"log", None) => a.log10(),
                    (b"log2", None) => a.log2(),
                    (b"exp", None) => a.exp(),
                    (b"floor", None) => a.floor(),
                    (b"ceil", None) => a.ceil(),
                    (b"round", None) => a.round(),
                    (b"min", Some(b)) => a.min(b),
                    (b"max", Some(b)) => a.max(b),
                    (b"pow", Some(b)) => a.powf(b),
                    _ => return None,
                };
                self.lost |= v.abs() < 1e-9 * a.abs() && matches!(name, b"sin" | b"cos" | b"tan");
                Some(v)
            }
            _ => None,
        }
    }
}

/// The value of `s`, if it is an expression. `15% of 80` is a share.
pub fn eval(s: &str) -> Option<f64> {
    let owned: Cow<'_, str> = if s.contains('%') {
        Cow::Owned(s.replace("% of", "/100*").replace("%of", "/100*"))
    } else {
        Cow::Borrowed(s)
    };
    let t = lex(&owned)?;
    if t.is_empty() {
        return None;
    }
    let (i, lost) = (0, false);
    let mut p = P { t, i, lost };
    let v = p.expr()?;
    if p.i != p.t.len() || !v.is_finite() {
        return None;
    }
    // Ten places are all such a result has.
    if p.lost {
        return format!("{v:.10}").parse().ok();
    }
    Some(v)
}

/// Evaluates `s` only when it looks like math rather than a word search.
pub fn eval_if_math(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.bytes().any(|b| b.is_ascii_digit())
        && s.chars().any(|c| "+-*/%^×÷(".contains(c))
        && !s.starts_with('-')
        && !date_or_phone(s)
    {
        eval(s)
    } else {
        None
    }
}

/// `2026-12-30`, `30/12/2026`, `800-555-1234`: digits people look up, not
/// sums.
fn date_or_phone(s: &str) -> bool {
    let groups = |sep: char| -> Option<Vec<(usize, u32)>> {
        s.split(sep)
            .map(|g| {
                let digits = g.bytes().all(|b| b.is_ascii_digit());
                Some((g.len(), g.parse().ok().filter(|_| digits)?))
            })
            .collect()
    };
    let date = |g: &[(usize, u32)]| {
        matches!(
            g,
            [(4, 1900..=2100), (_, 1..=12), (_, 1..=31)]
                | [(_, 1..=12), (_, 1..=31), (4, 1900..=2100)]
                | [(_, 1..=31), (_, 1..=12), (4, 1900..=2100)]
        )
    };
    let phone = |g: &[(usize, u32)]| {
        matches!(
            g,
            [(3, _), (3, _), (4, _)] | [(1, _), (3, _), (3, _), (4, _)]
        )
    };
    groups('-').is_some_and(|g| date(&g) || phone(&g)) || groups('/').is_some_and(|g| date(&g))
}

/// Whether text typed into the mixed box is math rather than a name: it
/// has a digit and an operator and nothing a word search would want.
pub fn looks_like_math(s: &str) -> bool {
    eval_if_math(s).is_some()
}

/// A result for people: no float noise, thousands kept plain so it pastes.
pub fn format(v: f64) -> String {
    let size = v.abs();
    if v.fract() == 0.0 && size < 1e21 {
        return format!("{}", v as i128);
    }
    // An `f64` holds 15 digits for certain. A result past the point needs no
    // more than ten of them there, and a very long one keeps all it has.
    let whole = size.log10().floor().max(-1.0) as i32 + 1;
    let digits = match whole {
        14..=16 => 17,
        _ => (whole + 10).clamp(10, 15) as usize,
    };
    let Ok(short) = format!("{v:.*e}", digits - 1).parse::<f64>() else {
        return v.to_string();
    };
    if (1e-6..1e21).contains(&size) {
        short.to_string()
    } else {
        format!("{short:e}")
    }
}

/// What a conversion came to. `value` is what gets copied, `note` is shown
/// after it: a unit, a time zone.
#[derive(Debug, Clone, PartialEq)]
pub struct Converted {
    pub value: String,
    pub note: String,
}

/// The time of day a conversion runs at, for `now` and for zones that move
/// with daylight time.
#[derive(Clone, Copy)]
struct Clock {
    now: f64,
    /// Minutes the local zone is ahead of UTC.
    local: i32,
}

/// Reads `<amount> to <unit>` or `<amount> in <unit>`. The whole text has to
/// be a conversion, so a search such as `go to bed` is never one.
pub fn convert(s: &str) -> Option<Converted> {
    let now = time::now();
    let local = time::utc_offset(now);
    convert_at(s, Clock { now, local })
}

fn convert_at(s: &str, clock: Clock) -> Option<Converted> {
    let (rest, to) = s.trim().rsplit_once(char::is_whitespace)?;
    let (from, word) = rest.trim_end().rsplit_once(char::is_whitespace)?;
    if !["to", "in"].iter().any(|w| w.eq_ignore_ascii_case(word)) {
        return None;
    }
    let from = from.trim_end();
    base(from, word, to)
        .or_else(|| measure(from, to))
        .or_else(|| clock_time(from, to, clock))
}

/// `255 to hex`, `0xff to dec`: whole numbers, exact to 128 bits. `12 in oct`
/// and `2026 in dec` are months.
fn base(from: &str, word: &str, to: &str) -> Option<Converted> {
    let (minus, digits) = match from.strip_prefix('-') {
        Some(d) => ("-", d),
        None => ("", from),
    };
    let (radix, digits) = match digits.get(..2).map(str::to_ascii_lowercase).as_deref() {
        Some("0x") => (16, digits[2..].replace('_', "")),
        Some("0b") => (2, digits[2..].replace('_', "")),
        Some("0o") => (8, digits[2..].replace('_', "")),
        _ => (10, ungroup(digits)?),
    };
    // The parser would take a sign of its own: 0x+5.
    if digits.starts_with('+') {
        return None;
    }
    let n = u128::from_str_radix(&digits, radix).ok()?;
    let minus = if n == 0 { "" } else { minus };
    let value = match to.to_ascii_lowercase().as_str() {
        "hex" => format!("{minus}{n:#x}"),
        "bin" => format!("{minus}{n:#b}"),
        "oct" if radix != 10 || word.eq_ignore_ascii_case("to") => format!("{minus}{n:#o}"),
        "dec" if radix != 10 => format!("{minus}{n}"),
        _ => return None,
    };
    let note = String::new();
    Some(Converted { value, note })
}

/// `1,024` without its commas. They part thousands and nothing else: `1,5`
/// is one and a half to half the world.
fn ungroup(s: &str) -> Option<String> {
    let whole = s.split('.').next()?;
    let mut groups = whole.split(',');
    let first = groups.next()?;
    let grouped = whole.len() > first.len();
    if grouped && (first.is_empty() || first.len() > 3 || groups.any(|g| g.len() != 3))
        || s[whole.len()..].contains(',')
    {
        return None;
    }
    Some(s.replace(',', ""))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Temperature,
    Storage,
    Length,
    Mass,
    /// A frame's length against frames per second.
    Frame,
}

/// A unit's kind, its size and how it is written. Sizes are whole numbers of
/// something small (a byte, 0.1 um, a nanogram), so they are exact.
fn unit(w: &str) -> Option<(Kind, f64, &'static str)> {
    use Kind::*;
    // `Mb` is a megabit; `Mm` and `Mg` are a million meters and grams.
    if matches!(
        w,
        "Kb" | "Mb" | "Gb" | "Tb" | "Pb" | "Kib" | "Mib" | "Gib" | "Tib" | "Pib" | "Mm" | "Mg"
    ) {
        return None;
    }
    const KI: f64 = 1024.0;
    Some(match w.to_ascii_lowercase().as_str() {
        "c" | "°c" => (Temperature, 1.0, "°C"),
        "f" | "°f" => (Temperature, 1.0, "°F"),
        "k" => (Temperature, 1.0, "K"),
        "b" => (Storage, 1.0, "B"),
        "kb" => (Storage, 1e3, "KB"),
        "mb" => (Storage, 1e6, "MB"),
        "gb" => (Storage, 1e9, "GB"),
        "tb" => (Storage, 1e12, "TB"),
        "pb" => (Storage, 1e15, "PB"),
        "kib" => (Storage, KI, "KiB"),
        "mib" => (Storage, KI * KI, "MiB"),
        "gib" => (Storage, KI * KI * KI, "GiB"),
        "tib" => (Storage, KI * KI * KI * KI, "TiB"),
        "pib" => (Storage, KI * KI * KI * KI * KI, "PiB"),
        "mm" => (Length, 1e4, "mm"),
        "cm" => (Length, 1e5, "cm"),
        "m" => (Length, 1e7, "m"),
        "km" => (Length, 1e10, "km"),
        "in" => (Length, 254_000.0, "in"),
        "ft" => (Length, 3_048_000.0, "ft"),
        "yd" => (Length, 9_144_000.0, "yd"),
        "mi" => (Length, 16_093_440_000.0, "mi"),
        "mg" => (Mass, 1e6, "mg"),
        "g" => (Mass, 1e9, "g"),
        "kg" => (Mass, 1e12, "kg"),
        "oz" => (Mass, 28_349_523_125.0, "oz"),
        "lb" | "lbs" => (Mass, 453_592_370_000.0, "lb"),
        "ms" => (Frame, 1.0, "ms"),
        "fps" => (Frame, 1.0, "fps"),
        "hz" => (Frame, 1.0, "Hz"),
        _ => return None,
    })
}

/// `3.4 GiB` to `MB`, `72F` to `C`, `60 fps` to `ms`.
fn measure(from: &str, to: &str) -> Option<Converted> {
    let (n, from) = amount(from)?;
    let ((kind, size, a), (to_kind, to_size, b)) = (unit(from)?, unit(to)?);
    if kind != to_kind {
        return None;
    }
    let v = match kind {
        Kind::Temperature => temperature(n, a, b)?,
        Kind::Frame if n <= 0.0 => return None,
        Kind::Frame if (a == "ms") != (b == "ms") => 1000.0 / n,
        _ => n * size / to_size,
    };
    v.is_finite().then(|| Converted {
        value: format(v),
        note: format!(" {b}"),
    })
}

/// The number `s` starts with, and the word after it.
fn amount(s: &str) -> Option<(f64, &str)> {
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let sign = usize::from(s.starts_with('-'));
    let mut end = sign
        + s[sign..]
            .bytes()
            .take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b','))
            .count();
    let mut n = ungroup(&s[sign..end])?;
    // 1e3, 2.5e-3
    if let Some(e) = s[end..].strip_prefix(['e', 'E']) {
        let e_sign = usize::from(e.starts_with(['+', '-']));
        let e_len = e_sign + digits(&e[e_sign..]);
        if e_len > e_sign {
            n = format!("{n}e{}", &e[..e_len]);
            end += 1 + e_len;
        }
    }
    let n = n.parse::<f64>().ok().filter(|n| n.is_finite())?;
    Some((if sign == 1 { -n } else { n }, s[end..].trim_start()))
}

/// Nothing is colder than 0 K.
fn temperature(n: f64, from: &str, to: &str) -> Option<f64> {
    let kelvin = match from {
        "°C" => n + 273.15,
        "°F" => (n + 459.67) * 5.0 / 9.0,
        _ => n,
    };
    if kelvin < 0.0 {
        return None;
    }
    let v = match to {
        _ if from == to => n,
        "°C" => kelvin - 273.15,
        "°F" => kelvin * 9.0 / 5.0 - 459.67,
        _ => kelvin,
    };
    // The offsets cancel digits near zero: 32F is not 5.7e-14 C.
    format!("{v:.10}").parse().ok()
}

/// `2pm PST` to `CET`, `14:00 UTC` to `EET`, `now` to `UTC`. A time without
/// a zone is local.
fn clock_time(from: &str, to: &str, clock: Clock) -> Option<Converted> {
    let (to_offset, to_name) = zone(to, clock)?;
    let (minutes, offset, twelve) = if from.eq_ignore_ascii_case("now") {
        let local = (clock.now / 60.0).floor() as i64 + i64::from(clock.local);
        (local.rem_euclid(1440) as i32, clock.local, false)
    } else {
        let (minutes, twelve, name) = time_of_day(from)?;
        let offset = if name.is_empty() {
            clock.local
        } else {
            zone(name, clock)?.0
        };
        (minutes, offset, twelve)
    };
    let there = minutes - offset + to_offset;
    let (h, m) = (there.rem_euclid(1440) / 60, there.rem_euclid(60));
    let value = if twelve {
        let half = if h < 12 { "AM" } else { "PM" };
        format!("{}:{m:02} {half}", (h + 11) % 12 + 1)
    } else {
        format!("{h:02}:{m:02}")
    };
    let day = match there.div_euclid(1440) {
        0 => String::new(),
        -1 => " (the day before)".into(),
        1 => " (the next day)".into(),
        d => format!(" ({d:+} days)"),
    };
    let note = format!(" {to_name}{day}");
    Some(Converted { value, note })
}

/// `2pm`, `9:30 am`, `14:00`: minutes past midnight, whether it was on a
/// 12-hour clock, and the text after it. A bare `14` is not a time.
fn time_of_day(s: &str) -> Option<(i32, bool, &str)> {
    let two = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let n = two(s);
    if !(1..=2).contains(&n) {
        return None;
    }
    let (h, mut rest) = (s[..n].parse::<i32>().ok()?, &s[n..]);
    let mut m = None;
    if let Some(r) = rest.strip_prefix(':') {
        if two(r) != 2 {
            return None;
        }
        m = Some(r[..2].parse::<i32>().ok().filter(|m| *m < 60)?);
        rest = &r[2..];
    }
    let spaced = rest.trim_start();
    let (word, after) = spaced
        .split_once(char::is_whitespace)
        .unwrap_or((spaced, ""));
    let pm = word.eq_ignore_ascii_case("pm");
    if pm || word.eq_ignore_ascii_case("am") {
        let h = (1..=12).contains(&h).then_some(h % 12)?;
        let h = if pm { h + 12 } else { h };
        return Some((h * 60 + m.unwrap_or(0), true, after.trim_start()));
    }
    (h < 24).then_some((h * 60 + m?, false, spaced))
}

/// Minutes ahead of UTC, and the zone's name. An abbreviation is the offset
/// it stands for all year (PST is UTC-8 in July too); `ET`, `CT`, `MT` and
/// `PT` follow US daylight time and `local` this machine, both as of now.
/// CST, IST and BST are the US, Indian and British ones.
fn zone(w: &str, clock: Clock) -> Option<(i32, String)> {
    let name = w.to_ascii_uppercase();
    let us = |hours: i32| {
        let standard = hours * 60;
        standard + 60 * i32::from(time::us_daylight(clock.now, standard))
    };
    let offset = match name.as_str() {
        "LOCAL" => return Some((clock.local, "local".into())),
        "ET" => us(-5),
        "CT" => us(-6),
        "MT" => us(-7),
        "PT" => us(-8),
        "HST" => -10 * 60,
        "AKST" => -9 * 60,
        "AKDT" | "PST" => -8 * 60,
        "PDT" | "MST" => -7 * 60,
        "MDT" | "CST" => -6 * 60,
        "CDT" | "EST" => -5 * 60,
        "EDT" | "AST" => -4 * 60,
        "NST" => -(3 * 60 + 30),
        "ADT" | "BRT" => -3 * 60,
        "NDT" => -(2 * 60 + 30),
        "UTC" | "GMT" => 0,
        "BST" | "CET" => 60,
        "CEST" | "EET" | "SAST" => 2 * 60,
        "EEST" | "MSK" | "TRT" => 3 * 60,
        "GST" => 4 * 60,
        "PKT" => 5 * 60,
        "IST" => 5 * 60 + 30,
        "ICT" => 7 * 60,
        "SGT" | "HKT" | "AWST" => 8 * 60,
        "JST" | "KST" => 9 * 60,
        "ACST" => 9 * 60 + 30,
        "AEST" => 10 * 60,
        "ACDT" => 10 * 60 + 30,
        "AEDT" => 11 * 60,
        "NZST" => 12 * 60,
        "NZDT" => 13 * 60,
        _ => utc_plus(&name)?,
    };
    Some((offset, name))
}

/// `UTC+2`, `GMT-5`, `UTC+5:30`, `UTC+0530`.
fn utc_plus(name: &str) -> Option<i32> {
    let rest = name
        .strip_prefix("UTC")
        .or_else(|| name.strip_prefix("GMT"))?;
    let (sign, rest) = match rest.strip_prefix('+') {
        Some(r) => (1, r),
        None => (-1, rest.strip_prefix('-')?),
    };
    let (h, m) = match rest.split_once(':') {
        Some(parts) => parts,
        None if rest.len() == 4 => rest.split_at_checked(2)?,
        None => (rest, "00"),
    };
    let number = |s: &str| -> Option<i32> {
        let digits = s.bytes().all(|b| b.is_ascii_digit());
        s.parse().ok().filter(|_| digits && s.len() <= 2)
    };
    let (h, m) = (number(h)?, number(m).filter(|n| m.len() == 2 && *n < 60)?);
    let minutes = h * 60 + m;
    (minutes <= 14 * 60).then_some(sign * minutes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(s: &str) -> String {
        eval(s).map(format).unwrap_or_else(|| "none".into())
    }

    #[test]
    fn arithmetic() {
        assert_eq!(e("2+3*4"), "14");
        assert_eq!(e("(2+3)*4"), "20");
        assert_eq!(e("2^10"), "1024");
        assert_eq!(e("2^3^2"), "512");
        assert_eq!(e("-2^2"), "-4");
        assert_eq!(e("10/4"), "2.5");
        assert_eq!(e("0.1+0.2"), "0.3");
        assert_eq!(e("7 % 3"), "1");
        assert_eq!(e("2^10 + 15% of 80"), "1036");
        assert_eq!(e("1,000 * 3"), "3000");
        assert_eq!(e("0xff"), "255");
        assert_eq!(e("2(3+4)"), "14");
        assert_eq!(e("sqrt(16) + max(2;5)"), "9");
        assert_eq!(e("1e3/8"), "125");
        assert_eq!(e("max(3,5)"), "5");
        assert_eq!(e("pow(2, 3) + sqrt(1,600)"), "48");
        assert_eq!(e("max(1,000; 2)"), "1000");
        assert_eq!(e("3x4"), "12");
        assert_eq!(e("1920 x 1080"), "2073600");
        assert_eq!(e("0x10 x 2"), "32");
        assert_eq!(e("2^64"), "18446744073709551616");
        assert_eq!(e("1234567.89*1"), "1234567.89");
        assert_eq!(e("1/3"), "0.3333333333");
        assert_eq!(e("1/2^40"), "9.094947018e-13");
        assert_eq!(e("0.1+0.2-0.3"), "0");
        assert_eq!(e("19.99-20+0.01"), "0");
        assert_eq!(e("(10.1-10)*10-1"), "0");
        assert_eq!(e("1000000.1-1000000"), "0.1");
        assert_eq!(e("1000000.1 % 1"), "0.1");
        assert_eq!(e("5212.70-4608.27-542.13-49.94-8.89-3.46"), "0.01");
        assert_eq!(e("(1.6e-19+3.2e-19)*1e19"), "4.8");
        assert_eq!(e("sin(pi) + cos(pi/2)"), "0");
        assert_eq!(e("1e15+1-1e15"), "1");
        assert_eq!(e("1e16/3"), "3333333333333333.5");
        assert_eq!(e("1e25*0.1"), "1e24");
    }

    #[test]
    fn not_math() {
        assert_eq!(e("kitty"), "none");
        assert_eq!(e("2+"), "none");
        assert_eq!(e("1/0"), "none");
        assert!(!looks_like_math("chrome"));
        assert!(!looks_like_math("2024"));
        assert!(looks_like_math("385*2"));
        assert!(!looks_like_math("plos-origins"));
        assert!(!looks_like_math("2026-12-30"));
        assert!(!looks_like_math("800-555-1234"));
        for sum in ["1000/10/5", "1200/12/4", "2000-50-25", "500-1200"] {
            assert!(looks_like_math(sum), "{sum}");
        }
        assert!(!looks_like_math("50%-20"));
        assert!(looks_like_math("100-37"));
        assert!(looks_like_math("10/4/2"));
    }

    fn c(s: &str) -> String {
        // Noon on Jan 1 2026 UTC, on a machine in Chicago.
        let clock = Clock {
            now: 1_767_268_800.0,
            local: -360,
        };
        convert_at(s, clock).map_or("none".into(), |c| format!("{}|{}", c.value, c.note))
    }

    #[test]
    fn units_convert() {
        for (from, to) in [
            ("72F to C", "22.2222222222| °C"),
            ("100 c in k", "373.15| K"),
            ("32 f to c", "0| °C"),
            ("-40 °C to °F", "-40| °F"),
            ("0 K to F", "-459.67| °F"),
            ("3.4 GiB to MB", "3650.7222016| MB"),
            ("512 GB to GiB", "476.8371582031| GiB"),
            ("1 PiB to B", "1125899906842624| B"),
            ("1,024 kib to mib", "1| MiB"),
            ("68 in to cm", "172.72| cm"),
            ("12 in in ft", "1| ft"),
            ("5 mi to km", "8.04672| km"),
            ("1e3 mm to m", "1| m"),
            ("2.5 kg to lb", "5.5115565546| lb"),
            ("16 oz in g", "453.59237| g"),
            ("3 lbs to oz", "48| oz"),
            ("16.67ms to fps", "59.9880023995| fps"),
            ("60 fps to ms", "16.6666666667| ms"),
            ("120hz to ms", "8.3333333333| ms"),
            ("144 Hz to fps", "144| fps"),
        ] {
            assert_eq!(c(from), to, "{from}");
        }
    }

    #[test]
    fn bases_convert() {
        for (from, to) in [
            ("255 to hex", "0xff|"),
            ("0xff to dec", "255|"),
            ("42 to bin", "0b101010|"),
            ("0b1010_1010 to oct", "0o252|"),
            ("0o755 in dec", "493|"),
            ("493 to oct", "0o755|"),
            ("-1,000 to hex", "-0x3e8|"),
            // More digits than an f64 holds.
            ("0xffffffffffffffff to dec", "18446744073709551615|"),
        ] {
            assert_eq!(c(from), to, "{from}");
        }
    }

    #[test]
    fn times_convert() {
        for (from, to) in [
            ("2pm PST to CST", "4:00 PM| CST"),
            ("14:00 UTC in EET", "16:00| EET"),
            ("9:30am CDT to GMT", "2:30 PM| GMT"),
            ("12am utc to est", "7:00 PM| EST (the day before)"),
            ("12 pm UTC to IST", "5:30 PM| IST"),
            ("23:15 UTC-5 to UTC+5:30", "09:45| UTC+5:30 (the next day)"),
            ("23:00 UTC-12 to UTC+14", "01:00| UTC+14 (+2 days)"),
            ("2pm to UTC", "8:00 PM| UTC"),
            ("now in UTC", "12:00| UTC"),
            ("now in NZDT", "01:00| NZDT (the next day)"),
            ("2pm PT to local", "4:00 PM| local"),
        ] {
            assert_eq!(c(from), to, "{from}");
        }
    }

    /// The mixed box puts a conversion above every other row, so Enter on a
    /// search that looked like one would copy instead of open.
    #[test]
    fn searches_are_not_conversions() {
        for s in [
            "",
            "to",
            "to c",
            "in c",
            "kitty",
            "chrome",
            "2024",
            "0xff",
            "72F",
            "plos-origins",
            "go to bed",
            "in progress",
            "now in progress",
            "log in to c",
            "7 days to die",
            "5 to 9",
            "9 to et",
            "2 in ist",
            "10 things to c",
            "12 in oct",
            "2026 in dec",
            "2pm to c",
            "2pm meeting in utc",
            "15 minutes in ms",
            "5 km to",
            "5 km to kg",
            "5 km to m file",
            "to 5 km",
            "1,5 km to m",
            "1.2.3 m to km",
            "100 Mb to MB",
            "0 fps to ms",
            "-1 K to C",
            "1e999 m to km",
            "1e999 fps to ms",
            "2.5 to hex",
            "0x+5 to dec",
            "25:00 UTC to CET",
            "13pm UTC to CET",
            "9:5 UTC to CET",
            "14:00 UTC to UTC+99",
            "é to c",
            "5é to c",
            "0é to hex",
            "2€ in utc",
        ] {
            assert_eq!(c(s), "none", "{s}");
        }
    }
}
