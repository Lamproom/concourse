//! Symbols and emoji. Emoji, with their keywords, come from the GTK the box
//! already loads (its emoji chooser's data); the other symbols (arrows,
//! math, Greek, boxes) from a small table built from Unicode's names
//! (`tools/symbols.py`).

const TABLE: &str = include_str!("../data/symbols.tsv");

#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    pub text: String,
    pub name: String,
    pub keywords: String,
    pub emoji: bool,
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
    }
}
