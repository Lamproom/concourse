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

/// Minutes the local zone is ahead of UTC at `t`.
pub fn utc_offset(t: f64) -> i32 {
    (local_tm(t).tm_gmtoff / 60) as i32
}

/// Whether US daylight time runs at `t` in the zone `standard` minutes ahead
/// of UTC: from 2:00 on March's second Sunday to 2:00 on November's first.
pub fn us_daylight(t: f64, standard: i32) -> bool {
    let secs = (t + f64::from(standard) * 60.0) as libc::time_t;
    // SAFETY: gmtime_r writes into the zeroed struct we own.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::gmtime_r(&secs, &mut tm);
    }
    // The Sunday this week began on, once its clocks have changed. In
    // November that is 1:00 here, since `tm` has no daylight hour in it.
    let begun = |change: i32| {
        let early = tm.tm_wday == 0 && tm.tm_hour < change;
        tm.tm_mday - tm.tm_wday - if early { 7 } else { 0 }
    };
    match tm.tm_mon {
        2 => begun(2) >= 8,
        3..=9 => true,
        10 => begun(1) < 1,
        _ => false,
    }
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

/// Days on the calendar, counted from a fixed one.
fn day_number(tm: &libc::tm) -> i64 {
    let y = i64::from(tm.tm_year) + 1899;
    y * 365 + y / 4 - y / 100 + y / 400 + i64::from(tm.tm_yday)
}

/// "9:30" today, "yesterday 22:40", "Mon 9:30" within a week, else
/// "Dec 4".
pub fn when(t: f64, now: f64) -> String {
    let tm = local_tm(t);
    let ntm = local_tm(now);
    let h = tm.tm_hour as u32;
    let m = tm.tm_min as u32;
    let wd = tm.tm_wday as u32;
    match day_number(&ntm) - day_number(&tm) {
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

/// The first spans that round to an hour and to a day, so no line says
/// "60 min" or "24 h".
const HOUR: f64 = 3570.0;
const DAY: f64 = 86370.0;

/// Hours and minutes, rounded to the minute before they are split.
fn hours(secs: f64) -> (u64, u64) {
    let m = (secs / 60.0).round() as u64;
    (m / 60, m % 60)
}

/// "just now", "4 min ago", "2 h ago", "3 days ago".
pub fn ago(t: f64, now: f64) -> String {
    let s = (now - t).max(0.0);
    if s < 45.0 {
        "just now".into()
    } else if s < HOUR {
        format!("{} min ago", (s / 60.0).round().max(1.0) as u64)
    } else if s < DAY {
        let (h, m) = hours(s);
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
    } else if s < HOUR {
        format!("{}m", (s / 60.0).round().max(1.0) as u64)
    } else if s < DAY {
        format!("{}h", hours(s).0)
    } else {
        format!("{}d", (s / 86400.0).round() as u64)
    }
}

/// "in 12 min", "in 2 h", "now".
pub fn until(t: f64, now: f64) -> String {
    let s = (t - now).max(0.0);
    if s <= 30.0 {
        "now".into()
    } else if s < HOUR {
        format!("in {} min", (s / 60.0).round().max(1.0) as u64)
    } else {
        let (h, m) = hours(s);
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
        // 1:59:40 rounds to two hours, never to "1 h 60 min".
        assert_eq!(ago(0.0, 7180.0), "2 h ago");
        assert_eq!(until(7180.0, 0.0), "in 2 h");
        assert_eq!(ago(0.0, 3595.0), "1 h ago");
        assert_eq!(short_ago(0.0, 86395.0), "1d");
    }

    /// 22:00 on Dec 30 was two days before 9:00 on Jan 1, not one.
    #[test]
    fn days_are_counted_across_a_new_year() {
        // Noon on Jan 1 2026 UTC, then the start of that day here.
        let noon = 1_767_268_800.0;
        let (h, m, ..) = local(noon);
        let midnight = noon - f64::from(h * 3600 + m * 60);
        let now = midnight + 9.0 * 3600.0;
        assert_eq!(when(midnight - 2.0 * 3600.0, now), "yesterday at 22:00");
        assert_eq!(when(midnight - 26.0 * 3600.0, now), "Tue 22:00");
    }

    #[test]
    fn us_clocks_change_on_their_sundays() {
        let central = -360;
        // 2026: March 8, 8:00 UTC, to November 1, 7:00 UTC.
        assert!(!us_daylight(1_772_956_799.0, central));
        assert!(us_daylight(1_772_956_800.0, central));
        assert!(us_daylight(1_793_516_399.0, central));
        assert!(!us_daylight(1_793_516_400.0, central));
        assert!(!us_daylight(1_767_268_800.0, central));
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
