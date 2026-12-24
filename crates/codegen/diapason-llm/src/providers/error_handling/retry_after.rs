//! Parses the `Retry-After` response header into a typed retry hint.
//!
//! This is the adapter that owns provider response headers, so it is the only
//! place that parses the header's HTTP-date form. The relative form shares
//! [`RetryHint::from_delay_seconds`], and the domain receives a typed hint.

use diapason_commons::llm::RetryHint;

/// Parse a `Retry-After` header value.
///
/// Returns `None` for an empty, malformed, signed, exponent, or otherwise
/// non-conforming value, so a bad header falls back to the ordinary policy
/// instead of producing a fabricated wait.
pub(super) fn parse_retry_after(raw: &str) -> Option<RetryHint> {
    RetryHint::from_delay_seconds(raw).or_else(|| {
        let deadline = httpdate::parse_http_date(raw.trim()).ok()?;
        Some(RetryHint::Deadline(deadline))
    })
}

#[cfg(test)]
mod tests {
    use super::parse_retry_after;
    use diapason_commons::llm::RetryHint;
    use std::time::{Duration, SystemTime};

    #[test]
    fn numeric_values_are_relative_and_uncapped() {
        assert_eq!(parse_retry_after("86401"), Some(RetryHint::Delay(Duration::from_secs(86_401))));
        assert_eq!(parse_retry_after("18446744073709551616.5"), Some(RetryHint::Delay(Duration::MAX)));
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
