//! A small calculator: + - * / % ^, parentheses, a few functions and
//! constants. `=2^10` in the box, or any text that is only math.

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Op(char),
    Open,
    Close,
    Name(String),
    Comma,
}

fn lex(s: &str) -> Option<Vec<Tok>> {
    let mut out = vec![];
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() || c == '_' {
            i += 1;
        } else if c.is_ascii_digit()
            || (c == '.' && cs.get(i + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            if c == '0' && matches!(cs.get(i + 1), Some('x' | 'X')) {
                let start = i + 2;
                let mut j = start;
                while j < cs.len() && cs[j].is_ascii_hexdigit() {
                    j += 1;
                }
                let hex: String = cs[start..j].iter().collect();
                out.push(Tok::Num(i64::from_str_radix(&hex, 16).ok()? as f64));
                i = j;
                continue;
            }
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.' || cs[i] == ',') {
                i += 1;
            }
            if i < cs.len() && (cs[i] == 'e' || cs[i] == 'E') {
                let mut j = i + 1;
                if j < cs.len() && (cs[j] == '+' || cs[j] == '-') {
                    j += 1;
                }
                if j < cs.len() && cs[j].is_ascii_digit() {
                    i = j;
                    while i < cs.len() && cs[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let n: String = cs[start..i].iter().filter(|c| **c != ',').collect();
            out.push(Tok::Num(n.parse().ok()?));
        } else if c.is_alphabetic() {
            let start = i;
            while i < cs.len() && cs[i].is_alphanumeric() {
                i += 1;
            }
            out.push(Tok::Name(
                cs[start..i].iter().collect::<String>().to_lowercase(),
            ));
        } else {
            out.push(match c {
                '+' | '-' | '*' | '/' | '%' | '^' => Tok::Op(c),
                'x' | '×' => Tok::Op('*'),
                '÷' => Tok::Op('/'),
                '(' => Tok::Open,
                ')' => Tok::Close,
                ';' => Tok::Comma,
                _ => return None,
            });
            i += 1;
        }
    }
    Some(out)
}

struct P {
    t: Vec<Tok>,
    i: usize,
}

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.t.get(self.i).cloned();
        self.i += 1;
        t
    }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        while let Some(Tok::Op(c @ ('+' | '-'))) = self.peek().cloned() {
            self.i += 1;
            let r = self.term()?;
            v = if c == '+' { v + r } else { v - r };
        }
        Some(v)
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            match self.peek().cloned() {
                Some(Tok::Op(c @ ('*' | '/' | '%'))) => {
                    self.i += 1;
                    let r = self.unary()?;
                    v = match c {
                        '*' => v * r,
                        '/' => v / r,
                        _ => v % r,
                    };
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
            Tok::Name(n) => match n.as_str() {
                "pi" => Some(std::f64::consts::PI),
                "e" => Some(std::f64::consts::E),
                "tau" => Some(std::f64::consts::TAU),
                f => {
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
                    Some(match (f, b) {
                        ("sqrt", None) => a.sqrt(),
                        ("abs", None) => a.abs(),
                        ("sin", None) => a.sin(),
                        ("cos", None) => a.cos(),
                        ("tan", None) => a.tan(),
                        ("ln", None) => a.ln(),
                        ("log", None) => a.log10(),
                        ("log2", None) => a.log2(),
                        ("exp", None) => a.exp(),
                        ("floor", None) => a.floor(),
                        ("ceil", None) => a.ceil(),
                        ("round", None) => a.round(),
                        ("min", Some(b)) => a.min(b),
                        ("max", Some(b)) => a.max(b),
                        ("pow", Some(b)) => a.powf(b),
                        _ => return None,
                    })
                }
            },
            _ => None,
        }
    }
}

/// The value of `s`, if it is an expression. `15% of 80` is a share.
pub fn eval(s: &str) -> Option<f64> {
    let s = s.replace("% of", "/100*").replace("%of", "/100*");
    let t = lex(&s)?;
    if t.is_empty() {
        return None;
    }
    let mut p = P { t, i: 0 };
    let v = p.expr()?;
    (p.i == p.t.len() && v.is_finite()).then_some(v)
}

/// Whether text typed into the mixed box is math rather than a name: it
/// has a digit and an operator and nothing a word search would want.
pub fn looks_like_math(s: &str) -> bool {
    let s = s.trim();
    s.chars().any(|c| c.is_ascii_digit())
        && s.chars().any(|c| "+-*/%^×÷(".contains(c))
        && !s.starts_with('-')
        && eval(s).is_some()
}

/// A result for people: no float noise, thousands kept plain so it pastes.
pub fn format(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let s = format!("{:.10}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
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
    }
}
