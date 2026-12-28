//! Emoji and their keywords from the GTK the box already loads: the data
//! behind its emoji chooser, a GVariant of `(codes, name, localized name,
//! keywords, shortcodes, group)`.

use concourse_core::symbols::{self, Symbol};
use gtk::{gio, glib};
use std::collections::HashSet;

const DATA: &str = "/org/gtk/libgtk/emoji/en.data";

pub fn load() -> Vec<Symbol> {
    let Ok(bytes) = gio::resources_lookup_data(DATA, gio::ResourceLookupFlags::NONE) else {
        return vec![];
    };
    let Ok(ty) = glib::VariantTy::new("a(aussasasu)") else {
        return vec![];
    };
    let v = glib::Variant::from_bytes_with_type(&bytes, ty);
    let mut out = Vec::with_capacity(v.n_children());
    let mut codes: Vec<u32> = Vec::with_capacity(8);
    let mut seen: HashSet<String> = HashSet::new();
    let mut keywords: Vec<String> = Vec::new();
    for e in v.iter() {
        if e.n_children() < 5 {
            continue;
        }
        codes.clear();
        let c0 = e.child_value(0);
        if let Ok(arr) = c0.fixed_array::<u32>() {
            codes.extend(arr.iter().copied().filter(|&c| c != 0));
        } else {
            codes.extend(c0.iter().filter_map(|c| c.get::<u32>()).filter(|&c| c != 0));
        }
        let name_v = e.child_value(1);
        let name = name_v.str().unwrap_or_default();
        seen.clear();
        keywords.clear();
        let k3 = e.child_value(3);
        if let Ok(it) = k3.array_iter_str() {
            for s in it {
                if seen.insert(s.to_lowercase()) {
                    keywords.push(s.to_string());
                }
            }
        } else {
            for k in k3.iter() {
                if let Some(s) = k.str()
                    && seen.insert(s.to_lowercase())
                {
                    keywords.push(s.to_string());
                }
            }
        }
        let k4 = e.child_value(4);
        if let Ok(it) = k4.array_iter_str() {
            for raw in it {
                let s = raw.trim_matches(':');
                if seen.insert(s.to_lowercase()) {
                    keywords.push(s.to_string());
                }
            }
        } else {
            for k in k4.iter() {
                if let Some(raw) = k.str() {
                    let s = raw.trim_matches(':');
                    if seen.insert(s.to_lowercase()) {
                        keywords.push(s.to_string());
                    }
                }
            }
        }
        if let Some(s) = symbols::emoji(&codes, name, &keywords) {
            out.push(s);
        }
    }
    out
}
