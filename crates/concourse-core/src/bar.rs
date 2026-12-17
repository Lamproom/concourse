//! The waybar lamp: one question, is the clipboard being recorded right
//! now? Green while it is, amber while the screen is shared (previews are
//! hidden), dim while you paused it, red when the watcher is down.

use crate::protocol::{Recording, State};
use crate::share::Verdict;
use serde_json::json;

/// The lamp's glyph (a clipboard, Nerd Font).
pub const GLYPH: &str = "\u{f0147}";

/// One waybar line for `state`, or for no daemon at all.
pub fn line(state: Option<&State>, now: f64) -> String {
    let Some(s) = state else {
        return json!({
            "text": GLYPH,
            "class": ["broken"],
            "alt": "broken",
            "tooltip": "Concourse: the daemon is not running\nconcourse doctor says why",
        })
        .to_string();
    };
    let (class, word, tip) = match (s.recording, s.share) {
        (Recording::Broken, _) => (
            "broken",
            "",
            format!(
                "Clipboard history is not recording: {}",
                s.problem.as_deref().unwrap_or("the watcher stopped")
            ),
        ),
        (Recording::Off, _) => (
            "off",
            "",
            "Clipboard history is off in the config".to_string(),
        ),
        (Recording::Paused, _) => {
            let left = match s.paused_until {
                Some(t) if t > now => format!(" {}", minutes_left(t - now)),
                _ => String::new(),
            };
            (
                "paused",
                "",
                format!(
                    "Clipboard history is paused{}\nRight-click resumes",
                    if left.is_empty() {
                        " until you resume it".into()
                    } else {
                        format!(" for{left}")
                    }
                ),
            )
        }
        (Recording::On, Verdict::Sharing) => (
            "hidden",
            "",
            "Recording; your screen is shared, so the box hides previews".to_string(),
        ),
        (Recording::On, _) => (
            "recording",
            "",
            format!(
                "Clipboard history is recording ({} kept)\nRight-click pauses it for 30 min",
                s.clips
            ),
        ),
    };
    let text = if word.is_empty() {
        GLYPH.to_string()
    } else {
        format!("{GLYPH} {word}")
    };
    json!({
        "text": text,
        "class": [class],
        "alt": class,
        "tooltip": format!("{tip}\nClick opens clipboard history"),
    })
    .to_string()
}

fn minutes_left(secs: f64) -> String {
    let m = (secs / 60.0).ceil() as u64;
    if m >= 60 {
        format!("{} h {} min", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(recording: Recording, share: Verdict) -> State {
        State {
            version: "0".into(),
            recording,
            paused_until: Some(1800.0),
            share,
            clips: 7,
            files: 0,
            indexed_at: None,
            indexing: false,
            problem: None,
        }
    }

    #[test]
    fn classes() {
        let class = |s: &State| -> String {
            let v: serde_json::Value = serde_json::from_str(&line(Some(s), 0.0)).unwrap();
            v["class"][0].as_str().unwrap().to_string()
        };
        assert_eq!(class(&state(Recording::On, Verdict::Clear)), "recording");
        assert_eq!(class(&state(Recording::On, Verdict::Sharing)), "hidden");
        assert_eq!(class(&state(Recording::Paused, Verdict::Clear)), "paused");
        let v: serde_json::Value =
            serde_json::from_str(&line(Some(&state(Recording::Paused, Verdict::Clear)), 0.0))
                .unwrap();
        assert!(v["tooltip"].as_str().unwrap().contains("paused for 30 min"));
        assert!(line(None, 0.0).contains("broken"));
    }
}
