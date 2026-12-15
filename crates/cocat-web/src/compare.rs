//! Comparing two catalogues: a smart catalogue whose rule holds the events of one near the
//! events of the other, or every event of one with its gap to the other.

use serde_json::{Value, json};

/// What the comparison keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// The events of A within some minutes of an event of B: the coincidences.
    Near,
    /// Every event of A, with the gap to the nearest event of B.
    Gaps,
}

/// The rule comparing catalogue `a` with `b`; `minutes` counts for [`Kept::Near`] only.
pub fn rule(a: &str, b: &str, kept: Kept, minutes: f64) -> Value {
    let pair = json!([{"catalogue": a}, {"catalogue": b}]);
    match kept {
        Kept::Near => json!({"window": pair, "within": minutes * 60.0}),
        Kept::Gaps => json!({"closest": pair}),
    }
}

/// The name of the smart catalogue the comparison makes: what differs first, as a list cuts
/// long names short.
pub fn name(a: &str, b: &str, kept: Kept, minutes: f64) -> String {
    match kept {
        Kept::Near if minutes == 0.0 => format!("Touching {b}: {a}"),
        Kept::Near => format!(
            "Within {} of {b}: {a}",
            crate::format::duration_text((minutes * 60e9) as i64)
        ),
        Kept::Gaps => format!("Gaps to {b}: {a}"),
    }
}

/// The minutes typed: a number, zero or more.
pub fn minutes(typed: &str) -> Option<f64> {
    typed
        .trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|minutes| minutes.is_finite() && *minutes >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_events_are_a_window_rule_in_seconds() {
        assert_eq!(
            rule("a", "b", Kept::Near, 10.0),
            json!({"window": [{"catalogue": "a"}, {"catalogue": "b"}], "within": 600.0})
        );
        assert_eq!(
            rule("a", "b", Kept::Gaps, 10.0),
            json!({"closest": [{"catalogue": "a"}, {"catalogue": "b"}]})
        );
    }

    #[test]
    fn the_rule_reads_back() {
        for kept in [Kept::Near, Kept::Gaps] {
            cocat_core::rules::parse(&rule("a", "b", kept, 1.5)).unwrap();
        }
    }

    #[test]
    fn the_name_says_what_was_compared() {
        assert_eq!(
            name("FTEs", "Shocks", Kept::Near, 10.0),
            "Within 10 min of Shocks: FTEs"
        );
        assert_eq!(
            name("FTEs", "Shocks", Kept::Near, 0.0),
            "Touching Shocks: FTEs"
        );
        assert_eq!(
            name("FTEs", "Shocks", Kept::Gaps, 10.0),
            "Gaps to Shocks: FTEs"
        );
    }

    #[test]
    fn minutes_are_a_number_not_below_zero() {
        assert_eq!(minutes(" 2,5 "), Some(2.5));
        assert_eq!(minutes("0"), Some(0.0));
        assert_eq!(minutes("-1"), None);
        assert_eq!(minutes("ten"), None);
    }
}
