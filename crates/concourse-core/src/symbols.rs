//! Symbols and emoji. Emoji, with their keywords, come from the GTK the box
//! already loads (its emoji chooser's data); the other symbols (arrows,
//! math, Greek, boxes) from a small table built from Unicode's names
//! (`tools/symbols.py`).

use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::OnceLock;

const TABLE: &str = include_str!("../data/symbols.tsv");

/// Category pills for the Symbols grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SymbolGroup {
    #[default]
    All,
    Arrows,
    Math,
    Greek,
    Ui,
    Emoji,
}

impl SymbolGroup {
    pub const ALL: [SymbolGroup; 6] = [
        SymbolGroup::All,
        SymbolGroup::Arrows,
        SymbolGroup::Math,
        SymbolGroup::Greek,
        SymbolGroup::Ui,
        SymbolGroup::Emoji,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SymbolGroup::All => "All",
            SymbolGroup::Arrows => "Arrows",
            SymbolGroup::Math => "Math",
            SymbolGroup::Greek => "Greek",
            SymbolGroup::Ui => "UI & Box",
            SymbolGroup::Emoji => "Emoji",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    pub text: Cow<'static, str>,
    pub name: Cow<'static, str>,
    pub keywords: Cow<'static, str>,
    pub group: SymbolGroup,
    pub emoji: bool,
}

fn classify(text: &str, emoji: bool) -> SymbolGroup {
    if emoji {
        return SymbolGroup::Emoji;
    }
    let code = text.chars().next().map_or(0, |c| c as u32);
    match code {
        0x2190..=0x21FF | 0x27F0..=0x27FF | 0x2900..=0x297F => SymbolGroup::Arrows,
        0x0370..=0x03FF => SymbolGroup::Greek,
        0x2200..=0x22FF | 0x00B1 | 0x00D7 | 0x00F7 | 0x2070..=0x209F | 0x2150..=0x218F => {
            SymbolGroup::Math
        }
        _ => SymbolGroup::Ui,
    }
}

impl Symbol {
    /// Coarse category used by the Symbols grid filter pills.
    pub fn group(&self) -> SymbolGroup {
        self.group
    }

    /// Space-separated Unicode code points (`U+2192`).
    pub fn codepoint(&self) -> String {
        let mut out = String::with_capacity(self.text.len() * 7);
        for (i, c) in self.text.chars().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let _ = write!(out, "U+{:04X}", c as u32);
        }
        out
    }
}

/// Static built-in symbol table parsed once and backed by `.rodata` slices.
pub fn table_ref() -> &'static [Symbol] {
    static SYMS: OnceLock<Vec<Symbol>> = OnceLock::new();
    SYMS.get_or_init(|| {
        let mut out = Vec::with_capacity(2920);
        for l in TABLE.lines() {
            if l.starts_with('#') {
                continue;
            }
            if let Some((c, name)) = l.split_once('\t') {
                out.push(Symbol {
                    text: Cow::Borrowed(c),
                    name: Cow::Borrowed(name),
                    keywords: Cow::Borrowed(""),
                    group: classify(c, false),
                    emoji: false,
                });
            }
        }
        out
    })
}

pub fn table() -> Vec<Symbol> {
    table_ref().to_vec()
}

/// An emoji from GTK's data: its code points, name and keywords.
pub fn emoji(codes: &[u32], name: &str, keywords: &[String]) -> Option<Symbol> {
    let text: String = codes.iter().filter_map(|c| char::from_u32(*c)).collect();
    if text.is_empty() {
        return None;
    }
    Some(Symbol {
        text: Cow::Owned(text),
        name: Cow::Owned(name.to_lowercase()),
        keywords: if keywords.is_empty() {
            Cow::Borrowed("")
        } else {
            Cow::Owned(keywords.join(" "))
        },
        group: SymbolGroup::Emoji,
        emoji: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_arrows_and_greek() {
        let t = table();
        assert!(t.len() > 2000);
        assert!(
            t.iter()
                .any(|s| s.text == "→" && s.name == "rightwards arrow")
        );
        assert!(t.iter().any(|s| s.text == "λ"));
    }

    #[test]
    fn emoji_from_codes() {
        let e = emoji(&[0x1F44D], "Thumbs Up", &["yes".into()]).unwrap();
        assert_eq!(e.text, "👍");
        assert_eq!(e.name, "thumbs up");
        assert_eq!(e.group(), SymbolGroup::Emoji);
        assert_eq!(e.codepoint(), "U+1F44D");
    }

    #[test]
    fn groups_and_codepoints() {
        let t = table();
        let arrow = t.iter().find(|s| s.text == "→").unwrap();
        assert_eq!(arrow.group(), SymbolGroup::Arrows);
        assert_eq!(arrow.codepoint(), "U+2192");
        let lambda = t.iter().find(|s| s.text == "λ").unwrap();
        assert_eq!(lambda.group(), SymbolGroup::Greek);
        let approx = t.iter().find(|s| s.text == "≈").unwrap();
        assert_eq!(approx.group(), SymbolGroup::Math);
    }
}
