//! Lock, screens off, the idle line and the session: what power-menu.sh did,
//! as rows. Leaving the session asks for a second Enter, and says what is
//! still running on Switchyard's line first.

use crate::art::Art;
use crate::item::{Action, Item, Key, Leave, Source, Tone};
use serde::Deserialize;

/// The sections of [`screen`]: what keeps the session, and what ends or
/// suspends it and so asks twice.
pub const STAY: &str = "Stay";
pub const LEAVE: &str = "Leave";

/// What is known of Layover's daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layover {
    /// Not installed, not running, or off in the config.
    #[default]
    Away,
    /// Installed, and not heard from yet. Its rows show, so nothing moves
    /// when it answers.
    Asked,
    /// It answered: it holds the idle line and locks when logind asks.
    Running,
}

pub struct Power<'a> {
    pub layover: Layover,
    /// What Switchyard runs now ("det33 export on hoarfrost").
    pub running: &'a [String],
    /// Active Logbook recording warning ("meeting recording in progress").
    pub recording: Option<&'a str>,
    /// True when Roundhouse has a live `rh updates run` transaction.
    pub update_running: bool,
    /// What `lamproom-session preflight` said when the screen opened.
    pub preflight: Option<&'a Preflight>,
}

/// `lamproom-session preflight --json`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Preflight {
    pub blockers: Vec<Blocker>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Blocker {
    pub source: String,
    pub message: String,
    pub resolvable_with_flush: bool,
}

impl Blocker {
    /// The message without the hint for the command line after it, or the way
    /// out it was asked about.
    fn text(&self) -> &str {
        let m = self.message.as_str();
        let end = m.find(" (pass --").or_else(|| m.find(" (will be killed"));
        m[..end.unwrap_or(m.len())].trim()
    }
}

impl Preflight {
    /// Whether `lamproom-session stop` needs `--force`: `--flush` alone
    /// saves a recording.
    pub fn needs_force(&self) -> bool {
        self.blockers.iter().any(|b| !b.resolvable_with_flush)
    }

    /// What to ask when a blocker came up that the box had not shown, and
    /// what it has shown after that.
    pub fn unseen(&self, how: Leave, shown: &[String]) -> Option<Action> {
        let new: Vec<&Blocker> = self
            .blockers
            .iter()
            .filter(|b| !shown.contains(&b.source))
            .collect();
        if new.is_empty() {
            return None;
        }
        let says: Vec<String> = new.iter().map(|b| b.text().to_owned()).collect();
        let mut shown = shown.to_vec();
        shown.extend(new.iter().map(|b| b.source.clone()));
        Some(again(how, &says, shown))
    }
}

/// What to ask, once, when the preflight did not answer: silence does not mean
/// that nothing would be cut off.
pub fn unanswered(how: Leave, shown: &[String]) -> Option<Action> {
    const ASKED: &str = "preflight";
    if shown.iter().any(|s| s == ASKED) {
        return None;
    }
    let says = "The check for what this would cut off did not answer";
    let shown = [shown, &[ASKED.to_owned()]].concat();
    Some(again(how, &[says.to_owned()], shown))
}

/// "a is running", "a and 2 more are running", or nothing.
pub fn busy(running: &[String]) -> Option<String> {
    match running {
        [] => None,
        [one] => Some(format!("{one} is running")),
        [one, rest @ ..] => Some(format!("{one} and {} more are running", rest.len())),
    }
}

/// What leaving would cut off, each with the source that says so.
fn blocking(p: &Power) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vec![];
    if let Some(b) = busy(p.running) {
        v.push(("switchyard".into(), b));
    }
    if let Some(r) = p.recording {
        v.push(("logbook".into(), r.to_owned()));
    }
    if p.update_running {
        v.push(("roundhouse".into(), "a package update is running".into()));
    }
    for b in p.preflight.iter().flat_map(|f| &f.blockers) {
        if !v.iter().any(|(s, _)| *s == b.source) {
            v.push((b.source.clone(), b.text().to_owned()));
        }
    }
    v
}

/// The same as one line, for the head of the power screen.
pub fn blocked(p: &Power) -> Option<String> {
    let says: Vec<String> = blocking(p).into_iter().map(|(_, m)| m).collect();
    (!says.is_empty()).then(|| says.join(", and "))
}

fn again(how: Leave, says: &[String], shown: Vec<String>) -> Action {
    let what = match how {
        Leave::Suspend => "suspend",
        Leave::Logout => "log out",
        Leave::Reboot => "reboot",
        Leave::Poweroff => "shut down",
    };
    let warn = if says.is_empty() {
        format!("Enter again to {what}")
    } else {
        format!("{}. Enter again to {what} anyway", says.join(", and "))
    };
    Action::Again {
        warn,
        then: Box::new(Action::Leave { how, shown }),
    }
}

pub fn items(p: &Power) -> Vec<Item> {
    let mut v = Vec::with_capacity(8);
    let (shown, says): (Vec<String>, Vec<String>) = blocking(p).into_iter().unzip();
    let leave = |how| again(how, &says, shown.clone());
    let locks = p.layover == Layover::Running;
    // Only a running Layover answers logind; without it nothing would lock,
    // so Layover's own command does.
    let lock = if p.layover == Layover::Running {
        Action::spawn(&["loginctl", "lock-session"])
    } else {
        Action::spawn(&["layover", "lock"])
    };
    v.push(
        Item::new("power:lock", Source::Power, "Lock")
            .sub("Lock the session now")
            .drawn(Art::Lock, Tone::Frost)
            .tile("Lock", "now")
            .hay("away")
            .act("Lock", Key::Enter, lock),
    );
    // Wait for the Enter that picked this to be released, or its release
    // wakes the screens right back up.
    v.push(
        Item::new("power:screens-off", Source::Power, "Screens off")
            .sub("Turn the monitors off until a key or the mouse moves")
            .drawn(Art::ScreensOff, Tone::Frost)
            .tile("Screens off", "until you move")
            .hay("idle dpms monitors display blank")
            .act(
                "Turn off",
                Key::Enter,
                Action::spawn(&["layover", "dark", "--delay", "600ms"]),
            ),
    );
    if p.layover != Layover::Away {
        v.push(
            Item::new(
                "power:hold",
                Source::Power,
                "Hold the idle line for an hour",
            )
            .sub("Layover: no saver, lock or screens off for 1 h")
            .drawn(Art::Hold, Tone::Caution)
            .tile("Hold", "awake for 1 h")
            .hay("layover caffeine awake stay on presentation")
            .act(
                "Hold 1 h",
                Key::Enter,
                Action::spawn(&["layover", "hold", "1h"]),
            )
            .act(
                "Release the hold",
                Key::CtrlEnter,
                Action::spawn(&["layover", "release"]),
            ),
        );
        v.push(
            Item::new("power:saver", Source::Power, "Start the screensaver")
                .sub("Layover runs a hack now")
                .drawn(Art::Saver, Tone::Violet)
                .tile("Screensaver", "start now")
                .hay("layover saver hack")
                .act("Start", Key::Enter, Action::spawn(&["layover", "now"])),
        );
    }
    v.push(
        Item::new("power:suspend", Source::Power, "Suspend")
            .sub(if locks {
                "Sleep; the session locks first"
            } else {
                "Sleep; nothing locks the session first"
            })
            .drawn(Art::Suspend, Tone::Frost)
            .tile(
                "Suspend",
                if locks {
                    "locks first"
                } else {
                    "does not lock"
                },
            )
            .hay("sleep")
            .act("Suspend", Key::Enter, leave(Leave::Suspend)),
    );
    v.push(
        Item::new("power:logout", Source::Power, "Log out")
            .sub("End the session")
            .drawn(Art::LogOut, Tone::Caution)
            .tile("Log out", "ends the session")
            .hay("exit quit session logout")
            .act("Log out", Key::Enter, leave(Leave::Logout)),
    );
    v.push(
        Item::new("power:reboot", Source::Power, "Reboot")
            .sub("Restart the machine")
            .drawn(Art::Reboot, Tone::Burn)
            .tile("Reboot", "restarts")
            .hay("restart")
            .act("Reboot", Key::Enter, leave(Leave::Reboot)),
    );
    v.push(
        Item::new("power:shutdown", Source::Power, "Shut down")
            .sub("Power off the machine")
            .drawn(Art::ShutDown, Tone::Stop)
            .tile("Shut down", "powers off")
            .hay("poweroff halt off")
            .act("Shut down", Key::Enter, leave(Leave::Poweroff)),
    );
    v
}

/// The power screen: the same rows in their two sections, [`STAY`] first.
pub fn screen(p: &Power) -> Vec<Item> {
    items(p)
        .into_iter()
        .map(|it| {
            let leaves = matches!(
                it.action_for(Key::Enter).map(|a| &a.action),
                Some(Action::Again { .. })
            );
            it.section(if leaves { LEAVE } else { STAY })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::Icon;

    #[test]
    fn leaving_warns_about_running_jobs() {
        let running = vec!["det33 export on hoarfrost".to_string()];
        let rows = items(&Power {
            layover: Layover::Running,
            running: &running,
            recording: None,
            update_running: false,
            preflight: None,
        });
        let reboot = rows.iter().find(|r| r.id == "power:reboot").unwrap();
        match &reboot.acts[0].action {
            Action::Again { warn, .. } => assert_eq!(
                warn,
                "det33 export on hoarfrost is running. Enter again to reboot anyway"
            ),
            a => panic!("{a:?}"),
        }
        let lock = rows.iter().find(|r| r.id == "power:lock").unwrap();
        assert!(matches!(lock.acts[0].action, Action::Spawn { .. }));
    }

    /// A check that hangs asks once more, and does not block for good.
    #[test]
    fn a_silent_preflight_asks_once() {
        let Some(Action::Again { then, .. }) = unanswered(Leave::Reboot, &["logbook".into()])
        else {
            panic!("a silent check let it through")
        };
        let Action::Leave { how, shown } = *then else {
            panic!("asks about something else")
        };
        assert_eq!((how, shown.len()), (Leave::Reboot, 2));
        assert_eq!(unanswered(how, &shown), None);
    }

    #[test]
    fn without_layover_no_hold() {
        let rows = items(&Power {
            layover: Layover::Away,
            running: &[],
            recording: None,
            update_running: false,
            preflight: None,
        });
        assert!(rows.iter().all(|r| r.id != "power:hold"));
    }

    fn enter_of(id: &str, layover: Layover) -> Action {
        let rows = items(&Power {
            layover,
            running: &[],
            recording: None,
            update_running: false,
            preflight: None,
        });
        let row = rows.iter().find(|r| r.id == id).unwrap();
        row.action_for(Key::Enter).unwrap().action.clone()
    }

    /// Nothing but a running Layover answers `loginctl lock-session`.
    #[test]
    fn lock_asks_logind_only_when_layover_runs() {
        let own = Action::spawn(&["layover", "lock"]);
        assert_eq!(enter_of("power:lock", Layover::Away), own);
        assert_eq!(enter_of("power:lock", Layover::Asked), own);
        assert_eq!(
            enter_of("power:lock", Layover::Running),
            Action::spawn(&["loginctl", "lock-session"])
        );
    }

    /// Neither may depend on which compositor runs.
    #[test]
    fn dark_and_log_out_are_no_compositor_s_own() {
        assert_eq!(
            enter_of("power:screens-off", Layover::Away),
            Action::spawn(&["layover", "dark", "--delay", "600ms"])
        );
        match enter_of("power:logout", Layover::Away) {
            Action::Again { then, .. } => assert_eq!(
                *then,
                Action::Leave {
                    how: Leave::Logout,
                    shown: vec![]
                }
            ),
            a => panic!("log out does not ask twice: {a:?}"),
        }
    }

    #[test]
    fn the_screen_keeps_its_places_while_layover_answers() {
        let ids = |layover| -> Vec<(String, Option<String>)> {
            screen(&Power {
                layover,
                running: &[],
                recording: None,
                update_running: false,
                preflight: None,
            })
            .into_iter()
            .map(|i| (i.id, i.section.map(std::borrow::Cow::into_owned)))
            .collect()
        };
        assert_eq!(ids(Layover::Asked), ids(Layover::Running));
        let all = ids(Layover::Running);
        let stay: Vec<&str> = all[..4].iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            stay,
            [
                "power:lock",
                "power:screens-off",
                "power:hold",
                "power:saver"
            ]
        );
        assert!(all[..4].iter().all(|(_, s)| s.as_deref() == Some(STAY)));
        assert!(all[4..].iter().all(|(_, s)| s.as_deref() == Some(LEAVE)));
        assert_eq!(all.len(), 8);
    }

    #[test]
    fn every_row_has_a_tile_and_its_own_drawing() {
        let rows = screen(&Power {
            layover: Layover::Running,
            running: &[],
            recording: None,
            update_running: false,
            preflight: None,
        });
        let mut seen = vec![];
        for r in &rows {
            assert!(r.tile.is_some(), "{}", r.id);
            let Icon::Drawn(art, _) = r.icon else {
                panic!("{} has no drawing", r.id)
            };
            assert!(!seen.contains(&art), "{art:?} twice");
            seen.push(art);
        }
    }

    #[test]
    fn a_few_letters_find_the_tile() {
        let rows = screen(&Power {
            layover: Layover::Running,
            running: &[],
            recording: None,
            update_running: false,
            preflight: None,
        });
        for (typed, id) in [
            ("l", "power:lock"),
            ("log", "power:logout"),
            ("re", "power:reboot"),
            ("sh", "power:shutdown"),
            ("sus", "power:suspend"),
            ("sleep", "power:suspend"),
            ("hold", "power:hold"),
        ] {
            let first = crate::matcher::rank(&rows, typed, |_| 0.0)[0];
            assert_eq!(rows[first].id, id, "{typed}");
        }
    }

    #[test]
    fn busy_names_one_and_counts_the_rest() {
        let s = |v: &[&str]| busy(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(s(&[]), None);
        assert_eq!(s(&["a"]).unwrap(), "a is running");
        assert_eq!(s(&["a", "b", "c"]).unwrap(), "a and 2 more are running");
    }

    #[test]
    fn a_blocker_is_said_once_and_a_new_one_asks_again() {
        let flight: Preflight = serde_json::from_str(
            r#"{"ok":false,"blockers":[
            {"source":"switchyard","message":"det33 export is running (will be killed by reboot)"},
            {"source":"coupler","message":"1 removable drive(s) still flushing writes"}],"warnings":[]}"#,
        )
        .unwrap();
        let running = vec!["det33 export".to_string()];
        let rows = items(&Power {
            layover: Layover::Running,
            running: &running,
            recording: Some("a meeting recording is live"),
            update_running: false,
            preflight: Some(&flight),
        });
        let reboot = rows.iter().find(|r| r.id == "power:reboot").unwrap();
        let Action::Again { warn, then } = &reboot.acts[0].action else {
            panic!("reboot does not ask twice")
        };
        assert_eq!(
            warn,
            "det33 export is running, and a meeting recording is live, and \
             1 removable drive(s) still flushing writes. Enter again to reboot anyway"
        );
        let Action::Leave { how, shown } = &**then else {
            panic!("{then:?}")
        };
        assert!(flight.needs_force());
        assert_eq!(flight.unseen(*how, shown), None);

        // One that started after the box said its piece.
        let update = Preflight {
            blockers: vec![Blocker {
                source: "roundhouse".into(),
                message: "a package update is in progress".into(),
                resolvable_with_flush: false,
            }],
        };
        let Some(Action::Again { warn, then }) = update.unseen(*how, shown) else {
            panic!("a new blocker went unsaid")
        };
        assert!(warn.starts_with("a package update is in progress."));
        let Action::Leave { how, shown } = *then else {
            panic!()
        };
        assert_eq!(update.unseen(how, &shown), None);
    }

    /// `--flush` stops and saves a recording; `--force` is for the rest.
    #[test]
    fn a_recording_alone_needs_no_force() {
        let f: Preflight = serde_json::from_str(
            r#"{"blockers":[{"source":"logbook","message":"meeting is live (pass --flush to stop and save)","resolvable_with_flush":true}]}"#,
        )
        .unwrap();
        assert!(!f.needs_force());
        assert_eq!(f.blockers[0].text(), "meeting is live");
    }
}
