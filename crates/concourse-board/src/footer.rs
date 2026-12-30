//! Structured footer with bordered keycaps: selected-item actions on the left,
//! global navigation on the right.

use bar_anchor::widgets::{clear, label};
use gtk::prelude::*;
use std::cell::RefCell;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum FooterState {
    #[default]
    Empty,
    Hints(Vec<(String, String)>, Vec<(String, String)>),
    Text(String),
}

pub struct KeyFooter {
    root: gtk::Box,
    left: gtk::Box,
    right: gtk::Box,
    status: gtk::Label,
    last: RefCell<FooterState>,
}

impl KeyFooter {
    pub fn new() -> KeyFooter {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        root.add_css_class("footer");
        let left = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        left.set_hexpand(true);
        let right = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        right.set_halign(gtk::Align::End);
        let status = label("", &["flabel"]);
        status.set_hexpand(true);
        status.set_visible(false);
        root.append(&left);
        root.append(&right);
        root.append(&status);
        KeyFooter {
            root,
            left,
            right,
            status,
            last: RefCell::new(FooterState::Empty),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn set_hints(&self, left: &[(String, String)], right: &[(String, String)]) {
        if let FooterState::Hints(prev_l, prev_r) = &*self.last.borrow()
            && prev_l.as_slice() == left
            && prev_r.as_slice() == right
        {
            return;
        }
        fill(&self.left, left);
        fill(&self.right, right);
        self.status.set_visible(false);
        self.left.set_visible(true);
        self.right.set_visible(true);
        *self.last.borrow_mut() = FooterState::Hints(left.to_vec(), right.to_vec());
    }

    pub fn set_text(&self, text: &str) {
        if let FooterState::Text(prev) = &*self.last.borrow()
            && prev == text
        {
            return;
        }
        self.left.set_visible(false);
        self.right.set_visible(false);
        self.status.set_text(text);
        self.status.set_visible(true);
        *self.last.borrow_mut() = FooterState::Text(text.to_string());
    }
}

fn fill(into: &gtk::Box, hints: &[(String, String)]) {
    clear(into);
    for (k, what) in hints {
        let item = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        item.add_css_class("fhint");
        item.set_valign(gtk::Align::Center);
        let key = label(k, &["fkey"]);
        key.set_valign(gtk::Align::Center);
        item.append(&key);
        item.update_property(&[gtk::accessible::Property::Label(&format!("{k} {what}"))]);
        if !what.is_empty() {
            let desc = label(what, &["flabel"]);
            desc.set_valign(gtk::Align::Center);
            desc.set_ellipsize(gtk::pango::EllipsizeMode::End);
            item.append(&desc);
        }
        into.append(&item);
    }
}
