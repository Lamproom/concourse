//! A small calculator: + - * / % ^, parentheses, a few functions and
//! constants. `=2^10` in the box, or any text that is only math.

use std::borrow::Cow;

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
}
