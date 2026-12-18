//! Lock, screens off, the idle line and the session: what power-menu.sh did,
//! as rows. Leaving the session asks for a second Enter, and says what is
//! still running on Switchyard's line first.

use crate::item::{Action, Item, Key, Source, Tone};

pub struct Power<'a> {
    /// Layover's daemon is running: lock through the idle line, hold it.
    pub layover: bool,
    /// What Switchyard runs now ("det33 export on hoarfrost").
    pub running: &'a [String],
}

fn again(what: &str, running: &[String], then: Action) -> Action {
    let warn = match running {
        [] => format!("Enter again to {what}"),
        [one] => format!("{one} is running. Enter again to {what} anyway"),
        [one, rest @ ..] => format!(
            "{one} and {} more are running. Enter again to {what} anyway",
            rest.len()
        ),
    };
    Action::Again {
        warn,
        then: Box::new(then),
    }
}

pub fn items(p: &Power) -> Vec<Item> {
    let sh = |line: &str| Action::spawn(&["sh", "-c", line]);
    let mut v = vec![];
    let lock = if p.layover {
        Action::spawn(&["loginctl", "lock-session"])
    } else {
        Action::spawn(&["hyprlock"])
    };
    v.push(
        Item::new("power:lock", Source::Power, "Lock")
            .sub("Lock the session now")
            .text_icon("⏻", Tone::Frost)
            .hay("hyprlock away")
            .act("Lock", Key::Enter, lock),
    );
    // Wait for the Enter that picked this to be released, or its release
    // wakes the screens right back up.
    v.push(
        Item::new("power:screens-off", Source::Power, "Screens off")
            .sub("Turn the monitors off until a key or the mouse moves")
            .text_icon("☾", Tone::Frost)
            .hay("idle dpms monitors display blank")
            .act(
                "Turn off",
                Key::Enter,
                sh("sleep 0.6; hyprctl dispatch 'hl.dsp.dpms({ action = \"off\" })'"),
            ),
    );
    if p.layover {
        v.push(
            Item::new(
                "power:hold",
                Source::Power,
                "Hold the idle line for an hour",
            )
            .sub("Layover: no saver, lock or screens off for 1 h")
            .text_icon("☾", Tone::Caution)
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
                .text_icon("☾", Tone::Violet)
                .hay("layover saver hack")
                .act("Start", Key::Enter, Action::spawn(&["layover", "now"])),
        );
    }
    v.push(
        Item::new("power:suspend", Source::Power, "Suspend")
            .sub("Sleep; the session locks first")
            .text_icon("⏾", Tone::Frost)
            .hay("sleep")
            .act(
                "Suspend",
                Key::Enter,
                again(
                    "suspend",
                    p.running,
                    Action::spawn(&["systemctl", "suspend"]),
                ),
            ),
    );
    v.push(
        Item::new("power:logout", Source::Power, "Log out")
            .sub("End the Hyprland session")
            .text_icon("⏻", Tone::Caution)
            .hay("exit quit session logout")
            .act(
                "Log out",
                Key::Enter,
                again(
                    "log out",
                    p.running,
                    Action::Dispatch("hl.dsp.exit()".into()),
                ),
            ),
    );
    v.push(
        Item::new("power:reboot", Source::Power, "Reboot")
            .sub("Restart the machine")
            .text_icon("⟳", Tone::Burn)
            .hay("restart")
            .act(
                "Reboot",
                Key::Enter,
                again("reboot", p.running, Action::spawn(&["systemctl", "reboot"])),
            ),
    );
    v.push(
        Item::new("power:shutdown", Source::Power, "Shut down")
            .sub("Power off the machine")
            .text_icon("⏻", Tone::Stop)
            .hay("poweroff halt off")
            .act(
                "Shut down",
                Key::Enter,
                again(
                    "shut down",
                    p.running,
                    Action::spawn(&["systemctl", "poweroff"]),
                ),
            ),
    );
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaving_warns_about_running_jobs() {
        let running = vec!["det33 export on hoarfrost".to_string()];
        let rows = items(&Power {
            layover: true,
            running: &running,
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
            layover: false,
            running: &[],
        });
        assert!(rows.iter().all(|r| r.id != "power:hold"));
    }
}
