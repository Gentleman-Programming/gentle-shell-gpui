//! Formatting for one session's figures (the Usage screen's Session tab),
//! mirroring the Stats section of Gentle Shell's terminal (gentle-pi's
//! `lib/shell-stats.ts`).

/// How long a session has run, as the terminal writes it: `42s`, `7m05s`,
/// `1h09m`.
pub fn format_span(ms: u64) -> String {
    let total = ms / 1000;
    let minutes = total / 60;
    if total < 60 {
        format!("{total}s")
    } else if minutes < 60 {
        format!("{minutes}m{:02}s", total % 60)
    } else {
        format!("{}h{:02}m", minutes / 60, minutes % 60)
    }
}

/// The cache hit rate (0 to 1) as a whole percent. A rate outside that
/// range, which only a malformed answer carries, is brought back into it.
pub fn hit_percent(rate: f64) -> u8 {
    if rate.is_nan() {
        return 0;
    }
    (rate.clamp(0.0, 1.0) * 100.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::{format_span, hit_percent};

    #[test]
    fn a_span_drops_the_unit_it_no_longer_needs() {
        assert_eq!(format_span(0), "0s");
        assert_eq!(format_span(59_999), "59s");
        assert_eq!(format_span(60_000), "1m00s");
        assert_eq!(format_span(425_000), "7m05s");
        assert_eq!(format_span(3_599_000), "59m59s");
        assert_eq!(format_span(3_600_000), "1h00m");
        assert_eq!(format_span(4_140_000), "1h09m");
        assert_eq!(format_span(90_000_000), "25h00m");
    }

    #[test]
    fn a_hit_rate_rounds_to_a_whole_percent_within_range() {
        assert_eq!(hit_percent(0.0), 0);
        assert_eq!(hit_percent(0.972), 97);
        assert_eq!(hit_percent(0.995), 100);
        assert_eq!(hit_percent(1.0), 100);
        assert_eq!(hit_percent(1.7), 100);
        assert_eq!(hit_percent(-0.2), 0);
        assert_eq!(hit_percent(f64::NAN), 0);
    }
}
