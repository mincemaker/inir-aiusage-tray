pub fn remaining(secs: i64) -> String {
    let (d, h, m) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        "<1m".into()
    }
}

pub fn tokens(n: u64) -> String {
    const UNITS: [(u128, &str); 3] = [(1_000, "K"), (1_000_000, "M"), (1_000_000_000, "B")];
    if n < 1_000 {
        return n.to_string();
    }
    let n = u128::from(n);
    for (i, (div, unit)) in UNITS.into_iter().enumerate() {
        let tenths = (n * 10 + div / 2) / div;
        // Move up a unit instead of printing "1000.0K".
        if tenths < 10_000 || i == UNITS.len() - 1 {
            return format!("{}.{}{unit}", tenths / 10, tenths % 10);
        }
    }
    unreachable!("the last unit always returns")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_days_and_hours() {
        assert_eq!(remaining(34 * 3600 + 59), "1d 10h");
    }

    #[test]
    fn remaining_hours_and_minutes() {
        assert_eq!(remaining(75 * 60 + 30), "1h 15m");
    }

    #[test]
    fn remaining_minutes_only() {
        assert_eq!(remaining(42 * 60), "42m");
    }

    #[test]
    fn remaining_under_a_minute_or_past() {
        assert_eq!(remaining(59), "<1m");
        assert_eq!(remaining(-10), "<1m");
    }

    #[test]
    fn tokens_scaled() {
        assert_eq!(tokens(0), "0");
        assert_eq!(tokens(999), "999");
        assert_eq!(tokens(12_340), "12.3K");
        assert_eq!(tokens(28_249_000), "28.2M");
        assert_eq!(tokens(1_500_000_000), "1.5B");
        assert_eq!(tokens(999_999), "1.0M");
        assert_eq!(tokens(999_499), "999.5K");
    }
}
