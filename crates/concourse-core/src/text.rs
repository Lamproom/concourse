//! Text that arrives from elsewhere (a clipboard, a notification, a window
//! title) made fit for one row.

use std::borrow::Cow;

/// One line: whitespace runs (newlines, tabs) become one space, control
/// characters go, and it is cut to `max` characters with an ellipsis.
pub fn one_line(s: &str, max: usize) -> String {
    one_line_cow(s, max).into_owned()
}

/// Like [`one_line`], borrowing `s` directly when it is already clean ASCII
/// within `max` characters.
pub fn one_line_cow<'a>(s: &'a str, max: usize) -> Cow<'a, str> {
    let bytes = s.as_bytes();
    if bytes.len() <= max && is_clean_ascii_line(bytes) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len().min(max.saturating_add(3)));
    let mut space = false;
    let mut n = 0;
    if s.is_ascii() {
        for &b in bytes {
            if b == b' ' || (0x09..=0x0d).contains(&b) {
                space = !out.is_empty();
                continue;
            }
            if b < 0x20 || b == 0x7f {
                continue;
            }
            if space {
                out.push(' ');
                n += 1;
                space = false;
            }
            if n >= max {
                out.push('…');
                return Cow::Owned(out);
            }
            out.push(b as char);
            n += 1;
        }
        return Cow::Owned(out);
    }
    for c in s.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if c.is_control() {
            continue;
        }
        if space {
            out.push(' ');
            n += 1;
            space = false;
        }
        if n >= max {
            out.push('…');
            return Cow::Owned(out);
        }
        out.push(c);
        n += 1;
    }
    Cow::Owned(out)
}

fn is_clean_ascii_line(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return true;
    }
    if bytes[0] == b' ' || bytes[bytes.len() - 1] == b' ' {
        return false;
    }
    let mut prev_space = false;
    for &b in bytes {
        if b == b' ' {
            if prev_space {
                return false;
            }
            prev_space = true;
        } else if (0x21..=0x7e).contains(&b) {
            prev_space = false;
        } else {
            return false;
        }
    }
    true
}

/// Byte sizes for people: 512 B, 4.2 KB, 1.3 MB.
pub fn bytes(n: u64) -> String {
    const K: f64 = 1024.0;
    let f = n as f64;
    if f < K {
        format!("{n} B")
    } else if f < K * K {
        format!("{:.1} KB", f / K)
    } else if f < K * K * K {
        format!("{:.1} MB", f / K / K)
    } else {
        format!("{:.1} GB", f / K / K / K)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_whitespace_and_cuts() {
        assert_eq!(one_line("  a\n\tb  c ", 10), "a b c");
        assert_eq!(one_line("abcdef", 3), "abc…");
        assert_eq!(one_line("a\u{7}b", 9), "ab");
    }

    #[test]
    fn sizes() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(5_662_310), "5.4 MB");
    }
}
