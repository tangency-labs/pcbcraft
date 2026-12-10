use web_time::{SystemTime, UNIX_EPOCH};

/// Format the wall clock at whole-second UTC precision. An unsupported clock
/// value cannot represent the capture and is refused rather than replaced.
pub(super) fn format_utc(time: SystemTime) -> Option<String> {
    let seconds = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    // Midnight at 10000-01-01 is outside the four-digit year representation.
    if seconds >= 253_402_300_800 {
        return None;
    }
    let days = seconds / 86_400;
    let seconds = seconds % 86_400;
    // Every 400 consecutive Gregorian years contain exactly 146097 days.
    let mut year = 1970 + 400 * (days / 146_097);
    let mut day = days % 146_097;
    for _ in 0..400 {
        let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let months = [31, 28 + u64::from(leap), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let year_days = 365 + u64::from(leap);
        if day >= year_days {
            day -= year_days;
            year += 1;
            continue;
        }
        for (month, length) in months.into_iter().enumerate() {
            if day < length {
                let (month, day) = (month + 1, day + 1);
                let (hour, minute, second) = (seconds / 3600, (seconds / 60) % 60, seconds % 60);
                return Some(format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"));
            }
            day -= length;
        }
    }
    None
}
