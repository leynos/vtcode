//! The typed provider retry hint and its relative-delay grammar.

use std::time::{Duration, SystemTime};

/// Decimal digits of a second that a [`Duration`] can represent.
const NANOSECOND_DIGITS: usize = 9;

/// A parsed provider `Retry-After` hint.
///
/// The provider adapter owns the header grammar and produces this value, so the
/// domain never re-parses a wire format. The two forms stay distinct because
/// only a relative delay is a durable provider minimum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryHint {
    /// A relative delay the provider asked for.
    Delay(Duration),
    /// An absolute instant by which the provider expects the retry.
    Deadline(SystemTime),
}

impl RetryHint {
    /// The wait this hint asks for when observed at `now`.
    ///
    /// A deadline already in the past asks for no additional wait.
    #[must_use]
    pub fn wait_from(self, now: SystemTime) -> Duration {
        match self {
            Self::Delay(delay) => delay,
            Self::Deadline(deadline) => deadline.duration_since(now).unwrap_or(Duration::ZERO),
        }
    }

    /// Whether the hint may be retained as a provider minimum for later
    /// attempts that omit the header.
    ///
    /// An absolute deadline may not: it describes one point in time, not a
    /// duration the provider is asking for.
    #[must_use]
    pub const fn is_retained_floor(self) -> bool {
        matches!(self, Self::Delay(_))
    }

    /// Parse a relative delay in decimal seconds, such as `7` or `0.5`.
    ///
    /// Accepts the fractional extension some providers emit. Surrounding
    /// whitespace is ignored. A signed, exponent, or otherwise non-decimal
    /// value yields `None`. A delay beyond `u64` seconds saturates to
    /// [`Duration::MAX`], so an oversized wait never becomes a shorter one.
    ///
    /// # Examples
    ///
    /// ```
    /// use diapason_commons::llm::RetryHint;
    /// use std::time::Duration;
    ///
    /// let half = RetryHint::from_delay_seconds("0.5");
    /// assert_eq!(half, Some(RetryHint::Delay(Duration::from_millis(500))));
    /// assert_eq!(RetryHint::from_delay_seconds("soon"), None);
    /// ```
    #[must_use]
    pub fn from_delay_seconds(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
        if whole.is_empty() && fraction.is_empty() {
            return None;
        }
        if !whole.bytes().chain(fraction.bytes()).all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(Self::Delay(decimal_seconds(whole, fraction)))
    }
}

/// Combine digit-only whole and fractional seconds, saturating on overflow.
///
/// A sub-nanosecond remainder rounds up, so a wait is never shortened below
/// what the provider asked for.
fn decimal_seconds(whole: &str, fraction: &str) -> Duration {
    // Only digits reach here, so a non-empty whole part fails only on overflow.
    let seconds = if whole.is_empty() { Ok(0) } else { whole.parse::<u64>() };
    let Ok(seconds) = seconds else {
        return Duration::MAX;
    };
    let nanoseconds = fraction
        .bytes()
        .chain(std::iter::repeat(b'0'))
        .take(NANOSECOND_DIGITS)
        .fold(0_u64, |total, digit| total * 10 + u64::from(digit - b'0'));
    let rounds_up = fraction.bytes().skip(NANOSECOND_DIGITS).any(|digit| digit != b'0');
    Duration::from_secs(seconds).saturating_add(Duration::from_nanos(nanoseconds + u64::from(rounds_up)))
}

#[cfg(test)]
mod tests {
    //! Covers the relative-delay grammar, its rounding, and its saturation.

    use super::*;

    #[test]
    fn decimal_seconds_are_retained_delays() {
        for (raw, expected) in [
            (" 7 ", Duration::from_secs(7)),
            ("0.5", Duration::from_millis(500)),
            (".5", Duration::from_millis(500)),
            ("1.", Duration::from_secs(1)),
            ("172800.001", Duration::from_millis(172_800_001)),
            // A sub-nanosecond remainder rounds up and may carry.
            ("0.0000000001", Duration::from_nanos(1)),
            ("0.9999999999", Duration::from_secs(1)),
            // Overflow saturates instead of shortening the wait.
            ("18446744073709551616", Duration::MAX),
            ("18446744073709551616.5", Duration::MAX),
            ("18446744073709551615.9999999999", Duration::MAX),
        ] {
            let hint = RetryHint::from_delay_seconds(raw);
            assert_eq!(hint, Some(RetryHint::Delay(expected)), "{raw}");
            assert!(hint.is_some_and(RetryHint::is_retained_floor), "{raw}");
        }
    }

    #[test]
    fn non_decimal_values_are_rejected() {
        for raw in ["", ".", "soon", "-1", "+5", "inf", "1e20", "1.2.3"] {
            assert_eq!(RetryHint::from_delay_seconds(raw), None, "{raw:?} must be rejected");
        }
    }
}
