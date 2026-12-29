//! Lock, screens off, the idle line and the session: what power-menu.sh did,
//! as rows. Leaving the session asks for a second Enter, and says what is
//! still running on Switchyard's line first.

use crate::art::Art;
use crate::item::{Action, Item, Key, Source, Tone};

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
    /// True when running inside a `lamproom-session` managed session.
    pub lamproom_session: bool,
}

/// "det33 export is running", or nothing.
pub fn busy(running: &[String]) -> Option<String> {
    busy_with_blockers(running, None, false)
}

/// Combines active Switchyard jobs, an optional active Logbook recording, and
/// an active Roundhouse package update transaction.
pub fn busy_with_blockers(
    running: &[String],
    recording: Option<&str>,
    update_running: bool,
) -> Option<String> {
    let mut parts = Vec::new();
    match running {
        [] => {}
        [one] => parts.push(format!("{one} is running")),
        [one, rest @ ..] => parts.push(format!("{one} and {} more are running", rest.len())),
    }
    if let Some(r) = recording {
        parts.push(r.to_owned());
    }
    if update_running {
        parts.push("a package update is running".to_owned());
    }
    match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(parts.join(", and ")),
    }
}

fn again(what: &str, busy_msg: Option<&str>, then: Action) -> Action {
    let warn = match busy_msg {
        None => format!("Enter again to {what}"),
        Some(b) => format!("{b}. Enter again to {what} anyway"),
    };
    Action::Again {
        warn,
        then: Box::new(then),
    }
}

pub fn items(p: &Power) -> Vec<Item> {
    let mut v = Vec::with_capacity(8);
    let busy_msg = busy_with_blockers(p.running, p.recording, p.update_running);
    let busy_ref = busy_msg.as_deref();
    // Pass --force only when the user explicitly confirmed shown blockers.
    let force_override = busy_ref.is_some();
    let reboot_action = if p.lamproom_session {
        if force_override {
            Action::spawn(&[
                "/usr/bin/lamproom-session",
                "stop",
                "--action",
                "reboot",
                "--flush",
                "--force",
            ])
        } else {
            Action::spawn(&[
                "/usr/bin/lamproom-session",
                "stop",
                "--action",
                "reboot",
                "--flush",
            ])
        }
    } else {
        Action::spawn(&["systemctl", "reboot"])
    };
    let shutdown_action = if p.lamproom_session {
        if force_override {
            Action::spawn(&[
                "/usr/bin/lamproom-session",
                "stop",
                "--action",
                "poweroff",
                "--flush",
                "--force",
            ])
        } else {
            Action::spawn(&[
                "/usr/bin/lamproom-session",
                "stop",
                "--action",
                "poweroff",
                "--flush",
            ])
        }
    } else {
        Action::spawn(&["systemctl", "poweroff"])
    };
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
            .sub("Sleep; the session locks first")
            .drawn(Art::Suspend, Tone::Frost)
            .tile("Suspend", "locks first")
            .hay("sleep")
            .act(
                "Suspend",
                Key::Enter,
                again(
                    "suspend",
                    busy_ref,
                    Action::spawn(&["systemctl", "suspend"]),
                ),
            ),
    );
    v.push(
        Item::new("power:logout", Source::Power, "Log out")
            .sub("End the session")
            .drawn(Art::LogOut, Tone::Caution)
            .tile("Log out", "ends the session")
            .hay("exit quit session logout")
            .act(
                "Log out",
                Key::Enter,
                again(
                    "log out",
                    busy_ref,
                    Action::ExitSession {
                        force: force_override,
                    },
                ),
            ),
    );
    v.push(
        Item::new("power:reboot", Source::Power, "Reboot")
            .sub("Restart the machine")
            .drawn(Art::Reboot, Tone::Burn)
            .tile("Reboot", "restarts")
            .hay("restart")
            .act(
                "Reboot",
                Key::Enter,
                again("reboot", busy_ref, reboot_action),
            ),
    );
    v.push(
        Item::new("power:shutdown", Source::Power, "Shut down")
            .sub("Power off the machine")
            .drawn(Art::ShutDown, Tone::Stop)
            .tile("Shut down", "powers off")
            .hay("poweroff halt off")
            .act(
                "Shut down",
                Key::Enter,
                again("shut down", busy_ref, shutdown_action),
            ),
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
            lamproom_session: false,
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

    #[test]
    fn without_layover_no_hold() {
        let rows = items(&Power {
            layover: Layover::Away,
            running: &[],
            recording: None,
            update_running: false,
            lamproom_session: false,
        });
        assert!(rows.iter().all(|r| r.id != "power:hold"));
    }

    fn enter_of(id: &str, layover: Layover) -> Action {
        let rows = items(&Power {
            layover,
            running: &[],
            recording: None,
            update_running: false,
            lamproom_session: false,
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
            Action::Again { then, .. } => assert_eq!(*then, Action::ExitSession { force: false }),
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
                lamproom_session: false,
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
            lamproom_session: false,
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
            lamproom_session: false,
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
    fn recording_warning_and_lamproom_session_routing() {
        let clear = items(&Power {
            layover: Layover::Running,
            running: &[],
            recording: None,
            update_running: false,
            lamproom_session: true,
        });
        let reboot_clear = clear.iter().find(|r| r.id == "power:reboot").unwrap();
        match &reboot_clear.acts[0].action {
            Action::Again { then, .. } => assert_eq!(
                **then,
                Action::spawn(&[
                    "/usr/bin/lamproom-session",
                    "stop",
                    "--action",
                    "reboot",
                    "--flush",
                ])
            ),
            a => panic!("{a:?}"),
        }

        let running = vec!["det33 export".to_string()];
        let rows = items(&Power {
            layover: Layover::Running,
            running: &running,
            recording: Some("a meeting recording is live"),
            update_running: true,
            lamproom_session: true,
        });
        let reboot = rows.iter().find(|r| r.id == "power:reboot").unwrap();
        match &reboot.acts[0].action {
            Action::Again { warn, then } => {
                assert!(warn.contains("det33 export is running"));
                assert!(warn.contains("a meeting recording is live"));
                assert!(warn.contains("a package update is running"));
                assert_eq!(
                    **then,
                    Action::spawn(&[
                        "/usr/bin/lamproom-session",
                        "stop",
                        "--action",
                        "reboot",
                        "--flush",
                        "--force",
                    ])
                );
            }
            a => panic!("{a:?}"),
        }
        let logout = rows.iter().find(|r| r.id == "power:logout").unwrap();
        match &logout.acts[0].action {
            Action::Again { then, .. } => assert_eq!(**then, Action::ExitSession { force: true }),
            a => panic!("{a:?}"),
        }
    }
}
