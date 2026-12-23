//! Symbols and emoji. Emoji, with their keywords, come from the GTK the box
//! already loads (its emoji chooser's data); the other symbols (arrows,
//! math, Greek, boxes) from a small table built from Unicode's names
//! (`tools/symbols.py`).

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
    pub text: String,
    pub name: String,
    pub keywords: String,
    pub emoji: bool,
}

impl Symbol {
    /// Coarse category used by the Symbols grid filter pills.
    pub fn group(&self) -> SymbolGroup {
        if self.emoji {
            return SymbolGroup::Emoji;
        }
        let code = self.text.chars().next().map_or(0, |c| c as u32);
        match code {
            0x2190..=0x21FF | 0x27F0..=0x27FF | 0x2900..=0x297F => SymbolGroup::Arrows,
            0x0370..=0x03FF => SymbolGroup::Greek,
            0x2200..=0x22FF | 0x00B1 | 0x00D7 | 0x00F7 | 0x2070..=0x209F | 0x2150..=0x218F => {
                SymbolGroup::Math
            }
            _ => SymbolGroup::Ui,
        }
    }

    /// Space-separated Unicode code points (`U+2192`).
    pub fn codepoint(&self) -> String {
        self.text
            .chars()
            .map(|c| format!("U+{:04X}", c as u32))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub fn table() -> Vec<Symbol> {
    TABLE
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let (c, name) = l.split_once('\t')?;
            Some(Symbol {
                text: c.into(),
                name: name.into(),
                keywords: String::new(),
                emoji: false,
            })
        })
        .collect()
}

/// An emoji from GTK's data: its code points, name and keywords.
pub fn emoji(codes: &[u32], name: &str, keywords: &[String]) -> Option<Symbol> {
    let text: String = codes.iter().filter_map(|c| char::from_u32(*c)).collect();
    if text.is_empty() {
        return None;
    }
    Some(Symbol {
        text,
        name: name.to_lowercase(),
        keywords: keywords.join(" "),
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
