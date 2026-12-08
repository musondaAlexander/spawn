//! Durations and times as people type and read them, shared by the CLI and
//! the orchestrator's admin commands.

use std::time::Duration;

/// A duration that could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid duration: use a number and a unit (s, m, h, d or w), e.g. 90d or 1h30m")]
pub struct DurationError;

/// Parses `90d`, `24h`, `1h30m`, `45s`, `2w`: one or more number + unit
/// pairs, with units `s`, `m`, `h`, `d` and `w`. No spaces, no bare numbers,
/// no zero total.
///
/// # Errors
/// [`DurationError`] for anything else, or on overflow.
pub fn parse_duration(text: &str) -> Result<Duration, DurationError> {
    let mut total: u64 = 0;
    let mut number: Option<u64> = None;
    for c in text.chars() {
        if let Some(digit) = c.to_digit(10) {
            let value = number
                .unwrap_or(0)
                .checked_mul(10)
                .and_then(|n| n.checked_add(u64::from(digit)))
                .ok_or(DurationError)?;
            number = Some(value);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            'w' => 604_800,
            _ => return Err(DurationError),
        };
        let seconds = number.take().ok_or(DurationError)?.checked_mul(unit);
        total = seconds
            .and_then(|s| total.checked_add(s))
            .ok_or(DurationError)?;
    }
    if number.is_some() || total == 0 {
        return Err(DurationError);
    }
    Ok(Duration::from_secs(total))
}

/// Formats Unix seconds as `YYYY-MM-DDTHH:MM:SSZ` (UTC).
#[must_use]
pub fn format_utc(unix_seconds: i64) -> String {
    let days = unix_seconds.div_euclid(86_400);
    let secs = unix_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Days since 1970-01-01 to a proleptic Gregorian date (H. Hinnant's
/// `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_parse() {
        for (text, secs) in [
            ("45s", 45),
            ("90m", 5400),
            ("24h", 86_400),
            ("90d", 7_776_000),
            ("2w", 1_209_600),
            ("1h30m", 5400),
            ("1d12h", 129_600),
        ] {
            assert_eq!(
                parse_duration(text),
                Ok(Duration::from_secs(secs)),
                "{text}"
            );
        }
        for bad in [
            "",
            "90",
            "d",
            "1x",
            "1 h",
            "-1h",
            "0s",
            "1h30",
            "99999999999999999999s",
        ] {
            assert_eq!(parse_duration(bad), Err(DurationError), "{bad:?}");
        }
    }

    #[test]
    fn utc_formatting() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_765_065_600), "2025-12-07T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_798_761_599), "2026-12-31T23:59:59Z");
        assert_eq!(format_utc(-1), "1969-12-31T23:59:59Z");
    }
}
