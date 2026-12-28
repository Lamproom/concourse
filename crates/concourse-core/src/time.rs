//! Clock time for people: "4 min ago", "9:30", the local hour.

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn local_tm(t: f64) -> libc::tm {
    let secs = t as libc::time_t;
    // SAFETY: localtime_r writes into the zeroed struct we own.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&secs, &mut tm);
    }
    tm
}

fn format_date(tm: &libc::tm) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!("{} {}", MONTHS[tm.tm_mon.clamp(0, 11) as usize], tm.tm_mday)
}

/// Local broken-down time: (hour, minute, weekday 0 = Sunday, yday, year).
pub fn local(t: f64) -> (u32, u32, u32, u32, i32) {
    let tm = local_tm(t);
    (
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_wday as u32,
        tm.tm_yday as u32,
        tm.tm_year + 1900,
    )
}

pub fn hour(t: f64) -> u32 {
    local_tm(t).tm_hour as u32
}

/// "9:30", "14:05".
pub fn clock(t: f64) -> String {
    let tm = local_tm(t);
    format!("{}:{:02}", tm.tm_hour as u32, tm.tm_min as u32)
}

/// Both `clock(t)` and `iso_date(t)` with a single `localtime_r` call.
pub fn clock_and_iso_date(t: f64) -> (String, String) {
    let tm = local_tm(t);
    let clock = format!("{}:{:02}", tm.tm_hour as u32, tm.tm_min as u32);
    let iso = format!(
        "{:04}-{:02}-{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday
    );
    (clock, iso)
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// "9:30" today, "yesterday 22:40", "Mon 9:30" within a week, else
/// "Dec 4".
pub fn when(t: f64, now: f64) -> String {
    let tm = local_tm(t);
    let ntm = local_tm(now);
    let h = tm.tm_hour as u32;
    let m = tm.tm_min as u32;
    let wd = tm.tm_wday as u32;
    let days = if tm.tm_year == ntm.tm_year {
        ntm.tm_yday as i64 - tm.tm_yday as i64
    } else {
        ((now - t) / 86400.0).round() as i64
    };
    match days {
        0 => format!("{h}:{m:02}"),
        1 => format!("yesterday at {h}:{m:02}"),
        -1 => format!("tomorrow at {h}:{m:02}"),
        2..=6 => format!("{} {h}:{m:02}", DAYS[wd as usize]),
        _ => format_date(&tm),
    }
}

/// "Dec 4".
pub fn date(t: f64) -> String {
    format_date(&local_tm(t))
}

/// "2026-12-24" in local time.
pub fn iso_date(t: f64) -> String {
    let tm = local_tm(t);
    format!(
        "{:04}-{:02}-{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday
    )
}

/// "00:24:13" from elapsed seconds.
pub fn clock_hms(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// Compact duration: "45m", "1h 12m", "1:42".
pub fn duration_short(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    if total < 60 {
        format!("0:{total:02}")
    } else if total < 10 * 60 {
        format!("{}:{:02}", total / 60, total % 60)
    } else if total < 3600 {
        format!("{}m", total / 60)
    } else {
        let h = total / 3600;
        let m = (total % 3600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h {m}m")
        }
    }
}

/// "just now", "4 min ago", "2 h ago", "3 days ago".
pub fn ago(t: f64, now: f64) -> String {
    let s = (now - t).max(0.0);
    if s < 45.0 {
        "just now".into()
    } else if s < 3600.0 {
        format!("{} min ago", (s / 60.0).round().max(1.0) as u64)
    } else if s < 86400.0 {
        let h = (s / 3600.0).floor() as u64;
        let m = ((s - (h as f64) * 3600.0) / 60.0).round() as u64;
        if h < 3 && m >= 5 {
            format!("{h} h {m} min ago")
        } else {
            format!("{h} h ago")
        }
    } else {
        let d = (s / 86400.0).round() as u64;
        if d == 1 {
            "1 day ago".into()
        } else {
            format!("{d} days ago")
        }
    }
}

/// "now", "4m", "2h", "3d": compact age for a row's right edge.
pub fn short_ago(t: f64, now: f64) -> String {
    let s = (now - t).max(0.0);
    if s < 45.0 {
        "now".into()
    } else if s < 3600.0 {
        format!("{}m", (s / 60.0).round().max(1.0) as u64)
    } else if s < 86400.0 {
        format!("{}h", (s / 3600.0).floor() as u64)
    } else {
        format!("{}d", (s / 86400.0).round() as u64)
    }
}

/// "in 12 min", "in 2 h", "now".
pub fn until(t: f64, now: f64) -> String {
    let s = (t - now).max(0.0);
    if s <= 30.0 {
        "now".into()
    } else if s < 3600.0 {
        format!("in {} min", (s / 60.0).round().max(1.0) as u64)
    } else {
        let h = (s / 3600.0).floor() as u64;
        let m = ((s - (h as f64) * 3600.0) / 60.0).round() as u64;
        if m >= 1 && h < 3 {
            format!("in {h} h {m} min")
        } else {
            format!("in {h} h")
        }
    }
}

/// A span such as `45s`, `30m`, `2h`, `1d`, `2w`, in seconds.
pub fn span(s: &str) -> Option<f64> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit())?);
    let n: f64 = num.parse().ok()?;
    let mult = match unit {
        "s" => 1.0,
        "m" | "min" => 60.0,
        "h" => 3600.0,
        "d" => 86400.0,
        "w" => 7.0 * 86400.0,
        _ => return None,
    };
    Some(n * mult)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times() {
        assert_eq!(ago(1000.0, 1010.0), "just now");
        assert_eq!(ago(0.0, 14.0 * 60.0), "14 min ago");
        assert_eq!(ago(0.0, 6720.0), "1 h 52 min ago");
        assert_eq!(ago(0.0, 5.0 * 3600.0), "5 h ago");
        assert_eq!(short_ago(1000.0, 1020.0), "now");
        assert_eq!(short_ago(0.0, 14.0 * 60.0), "14m");
        assert_eq!(short_ago(0.0, 5.0 * 3600.0), "5h");
        assert_eq!(short_ago(0.0, 3.0 * 86400.0), "3d");
        assert_eq!(until(720.0, 0.0), "in 12 min");
    }

    #[test]
    fn spans() {
        assert_eq!(span("2h"), Some(7200.0));
        assert_eq!(span("30m"), Some(1800.0));
        assert_eq!(span("2w"), Some(1_209_600.0));
        assert_eq!(span("discord"), None);
        assert_eq!(span("12"), None);
        assert_eq!(clock_hms(1453.0), "00:24:13");
        assert_eq!(duration_short(102.0), "1:42");
        assert_eq!(duration_short(2700.0), "45m");
        assert_eq!(duration_short(4500.0), "1h 15m");
        assert_eq!(iso_date(0.0).len(), 10);
    }
}
