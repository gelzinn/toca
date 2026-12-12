//! How sizes and dates read in the list.

use std::time::SystemTime;

use jiff::{Timestamp, Zoned, civil::Date, tz::TimeZone};

/// Decimal units, as GNOME and most Linux tools show them: 1 kB is 1000 bytes.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if value < 99.95 { format!("{value:.1} {}", UNITS[unit]) } else { format!("{value:.0} {}", UNITS[unit]) }
}

/// A date close to now reads as a day and a time, an older one as a date.
/// About how long `seconds` is, for a time left: "4 min", "2 h 10 min".
pub fn span(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("about {minutes} min"),
        (hours, 0) => format!("about {hours} h"),
        (hours, minutes) => format!("about {hours} h {minutes} min"),
    }
}

pub fn modified(time: SystemTime, now: &Zoned) -> String {
    let Ok(timestamp) = Timestamp::try_from(time) else {
        return String::new();
    };
    let zoned = timestamp.to_zoned(now.time_zone().clone());
    relative(&zoned, now.date())
}

/// A date in full, for the properties sheet: `12 December 2026, 05:12`.
pub fn date_time(time: SystemTime, now: &Zoned) -> String {
    let Ok(timestamp) = Timestamp::try_from(time) else {
        return String::new();
    };
    timestamp.to_zoned(now.time_zone().clone()).strftime("%-d %B %Y, %H:%M").to_string()
}

pub fn now() -> Zoned {
    Zoned::now().with_time_zone(TimeZone::system())
}

fn relative(zoned: &Zoned, today: Date) -> String {
    let date = zoned.date();
    if date == today {
        zoned.strftime("Today %H:%M").to_string()
    } else if today.yesterday().is_ok_and(|y| y == date) {
        zoned.strftime("Yesterday %H:%M").to_string()
    } else if date.year() == today.year() {
        zoned.strftime("%-d %b %H:%M").to_string()
    } else {
        zoned.strftime("%-d %b %Y").to_string()
    }
}

/// Why a folder couldn't be opened, in words for the status line.
pub fn folder_error(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "You don't have permission to open this folder".into(),
        std::io::ErrorKind::NotFound => "This folder no longer exists".into(),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_about_how_long() {
        assert_eq!(span(61), "about 2 min");
        assert_eq!(span(3600), "about 1 h");
        assert_eq!(span(2 * 3600 + 9 * 60 + 30), "about 2 h 10 min");
    }

    #[test]
    fn sizes() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1000), "1.0 kB");
        assert_eq!(size(1_234_567), "1.2 MB");
        assert_eq!(size(345_000_000), "345 MB");
        assert_eq!(size(999_999_999), "1.0 GB");
    }

    #[test]
    fn dates() {
        let tz = TimeZone::fixed(jiff::tz::offset(-3));
        let now: Zoned = "2026-12-11T10:00:00-03:00[-03:00]".parse::<Zoned>().unwrap().with_time_zone(tz.clone());
        let at = |s: &str| s.parse::<Zoned>().unwrap().with_time_zone(tz.clone());
        assert_eq!(relative(&at("2026-12-11T08:05:00-03:00[-03:00]"), now.date()), "Today 08:05");
        assert_eq!(relative(&at("2026-12-10T23:59:00-03:00[-03:00]"), now.date()), "Yesterday 23:59");
        assert_eq!(relative(&at("2026-03-02T14:00:00-03:00[-03:00]"), now.date()), "2 Mar 14:00");
        assert_eq!(relative(&at("2024-07-30T14:00:00-03:00[-03:00]"), now.date()), "30 Jul 2024");
    }

    #[test]
    fn dates_in_full() {
        let now: Zoned = "2026-12-11T10:00:00-03:00[-03:00]".parse().unwrap();
        let time = SystemTime::from("2026-03-02T14:05:00-03:00[-03:00]".parse::<Zoned>().unwrap().timestamp());
        assert_eq!(date_time(time, &now), "2 March 2026, 14:05");
    }

    #[test]
    fn folder_errors() {
        use std::io::{Error, ErrorKind};
        assert_eq!(folder_error(&Error::from(ErrorKind::NotFound)), "This folder no longer exists");
        assert_eq!(
            folder_error(&Error::from(ErrorKind::PermissionDenied)),
            "You don't have permission to open this folder"
        );
        assert_eq!(folder_error(&Error::other("disk on fire")), "disk on fire");
    }
}
