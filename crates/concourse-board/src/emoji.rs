//! Emoji and their keywords from the GTK the box already loads: the data
//! behind its emoji chooser, a GVariant of `(codes, name, localized name,
//! keywords, shortcodes, group)`.

use concourse_core::symbols::{self, Symbol};
use gtk::{gio, glib};

const DATA: &str = "/org/gtk/libgtk/emoji/en.data";

pub fn load() -> Vec<Symbol> {
    let Ok(bytes) = gio::resources_lookup_data(DATA, gio::ResourceLookupFlags::NONE) else {
        return vec![];
    };
    let Ok(ty) = glib::VariantTy::new("a(aussasasu)") else {
        return vec![];
    };
    let v = glib::Variant::from_bytes_with_type(&bytes, ty);
    let mut out = vec![];
    for e in v.iter() {
        if e.n_children() < 5 {
            continue;
        }
        let codes: Vec<u32> = e
            .child_value(0)
            .iter()
            .filter_map(|c| c.get::<u32>())
            .filter(|c| *c != 0)
            .collect();
        let name = e.child_value(1).str().unwrap_or_default().to_string();
        let mut seen = std::collections::HashSet::new();
        let mut keywords: Vec<String> = Vec::new();
        for k in e
            .child_value(3)
            .iter()
            .filter_map(|k| k.str().map(String::from))
            .chain(
                e.child_value(4)
                    .iter()
                    .filter_map(|k| k.str().map(|s| s.trim_matches(':').to_string())),
            )
        {
            if seen.insert(k.to_lowercase()) {
                keywords.push(k);
            }
        }
        if let Some(s) = symbols::emoji(&codes, &name, &keywords) {
            out.push(s);
        }
    }
    out
}
