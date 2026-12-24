//! Parses the `Retry-After` response header into a typed retry hint.
//!
//! This is the adapter that owns provider response headers, so it is also the
//! only place that knows the header's HTTP wire grammar. The domain receives a
//! typed hint and never re-parses a wire value.

use diapason_commons::llm::RetryHint;
use std::time::{Duration, SystemTime};

/// Parse a `Retry-After` header value.
///
/// Returns `None` for an empty, malformed, signed, exponent, or otherwise
/// non-conforming value, so a bad header falls back to the ordinary policy
/// instead of producing a fabricated wait.
pub(super) fn parse_retry_after(raw: &str) -> Option<RetryHint> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }

    if let Some(delay) = parse_delta_seconds(raw) {
        return Some(RetryHint::Delay(delay));
    }

    let deadline = httpdate::parse_http_date(raw).ok()?;
    Some(RetryHint::Deadline(deadline))
}

/// Parse a `delay-seconds` value, including the fractional extension that the
/// providers wired into this bridge emit.
fn parse_delta_seconds(raw: &str) -> Option<Duration> {
    if !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some(raw.parse::<u64>().map_or(Duration::MAX, Duration::from_secs));
    }

    let (whole, fraction) = raw.split_once('.')?;
    let (whole, fraction) = (DecimalSeconds { whole, fraction }).parts()?;
    Some(whole.checked_add(fraction).unwrap_or(Duration::MAX))
}

/// A `whole.fraction` seconds pair split from a `Retry-After` delta.
struct DecimalSeconds<'a> {
    whole: &'a str,
    fraction: &'a str,
}

impl DecimalSeconds<'_> {
    /// Whole and fractional parts, or `None` when either side is not decimal
    /// digits.
    ///
    /// Either side may be empty, but not both. A whole part beyond `u64`
    /// saturates, so an oversized wait never becomes a shorter one, and a
    /// sub-nanosecond fraction rounds up, so a wait is never shortened
    /// below what the provider asked for.
    fn parts(&self) -> Option<(Duration, Duration)> {
        if self.whole.is_empty() && self.fraction.is_empty() {
            return None;
        }
        if !self.whole.bytes().all(|byte| byte.is_ascii_digit())
            || !self.fraction.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }

        let whole_seconds = if self.whole.is_empty() {
            0
        } else {
            // Only digits reach here, so the parse can fail only on overflow.
            self.whole.parse::<u64>().unwrap_or(u64::MAX)
        };
        let digits = self.fraction.get(..self.fraction.len().min(9))?;
        let scale = 10_u32.checked_pow(u32::try_from(9 - digits.len()).ok()?)?;
        let base = if digits.is_empty() {
            0
        } else {
            digits.parse::<u32>().ok()?
        };
        let rounds_up = self
            .fraction
            .as_bytes()
            .get(digits.len()..)
            .is_some_and(|tail| tail.iter().any(|digit| *digit != b'0'));
        let nanoseconds = base.checked_mul(scale)?.checked_add(u32::from(rounds_up))?;

        Some((Duration::from_secs(whole_seconds), Duration::from_nanos(u64::from(nanoseconds))))
    }
}

#[cfg(test)]
mod tests {
    use super::parse_retry_after;
    use diapason_commons::llm::RetryHint;
    use std::time::{Duration, SystemTime};

    #[test]
    fn delta_seconds_values_are_retained_floors() {
        assert_eq!(parse_retry_after(" 7 "), Some(RetryHint::Delay(Duration::from_secs(7))));
        assert_eq!(parse_retry_after("0.5"), Some(RetryHint::Delay(Duration::from_millis(500))));
        assert_eq!(parse_retry_after(".5"), Some(RetryHint::Delay(Duration::from_millis(500))));
        assert_eq!(parse_retry_after("1."), Some(RetryHint::Delay(Duration::from_secs(1))));
        assert!(parse_retry_after("7").is_some_and(RetryHint::is_retained_floor));
    }

    #[test]
    fn sub_nanosecond_fractions_round_up() {
        assert_eq!(parse_retry_after("0.0000000001"), Some(RetryHint::Delay(Duration::from_nanos(1))));
    }

    #[test]
    fn numeric_values_are_not_capped_at_a_day_and_saturate_on_overflow() {
        assert_eq!(parse_retry_after("86401"), Some(RetryHint::Delay(Duration::from_secs(86_401))));
        assert_eq!(
            parse_retry_after("172800.001").map(|hint| hint.wait_from(SystemTime::UNIX_EPOCH)),
            Some(Duration::from_millis(172_800_001))
        );
        for overflow in ["18446744073709551616", "18446744073709551615.9999999999"] {
            assert_eq!(parse_retry_after(overflow), Some(RetryHint::Delay(Duration::MAX)), "{overflow}");
        }
        assert!(
            parse_retry_after("18446744073709551616.5")
                .is_some_and(|hint| hint.wait_from(SystemTime::UNIX_EPOCH) >= Duration::from_secs(u64::MAX)),
            "a fractional overflow must saturate instead of being discarded"
        );
    }

    #[test]
    fn http_dates_stay_absolute_and_are_not_retained() {
        let retry_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_445_412_480);
        let parsed = parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT").expect("valid HTTP date");

        assert_eq!(parsed, RetryHint::Deadline(retry_at));
        assert!(!parsed.is_retained_floor());
        assert_eq!(parsed.wait_from(retry_at - Duration::from_millis(1_500)), Duration::from_millis(1_500));
    }

    #[test]
    fn http_date_in_the_past_means_no_additional_wait() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_445_412_481);

        assert_eq!(
            parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT").map(|hint| hint.wait_from(now)),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn malformed_values_are_rejected() {
        for raw in [
            "",
            "soon",
            "-1",
            "inf",
            "1e20",
            "+5",
            ".",
            "Wed, 99 Oct 2015 07:28:00 GMT",
        ] {
            assert_eq!(parse_retry_after(raw), None, "{raw:?} must be rejected");
        }
    }
}
