//! Search terms the statistics write into the filter when a value or a range is clicked,
//! printed by the search language itself so they read back as typed.

use cocat_core::query::print;
use cocat_core::rules::{Op, Predicate};
use serde_json::{Value, json};

/// Events whose attribute `key` is exactly `value`.
pub fn value_term(key: &str, value: &str) -> Option<String> {
    print(&Predicate::Cmp(field(key), Op::Eq, json!(value)), &[])
}

/// Events whose attribute `key` lies from `low` up to `high`, `high` itself only for the
/// `last` bin, so neighbouring bins never share an event.
pub fn range_term(key: &str, low: f64, high: f64, last: bool) -> Option<String> {
    let top = if last { Op::Le } else { Op::Lt };
    let range = Predicate::And(vec![
        Predicate::Cmp(field(key), Op::Ge, number(low)),
        Predicate::Cmp(field(key), top, number(high)),
    ]);
    print(&range, &[])
}

/// `query` with `term` added, once.
pub fn with_term(query: &str, term: &str) -> String {
    let query = query.trim();
    match query {
        "" => term.to_owned(),
        _ if format!(" {query} ").contains(&format!(" {term} ")) => query.to_owned(),
        _ => format!("{query} {term}"),
    }
}

fn field(key: &str) -> String {
    format!("#{key}")
}

/// A whole number stays one in the term (`3`, not `3.0`).
fn number(value: f64) -> Value {
    match value.fract() == 0.0 && value.abs() < 1e15 {
        true => json!(value as i64),
        false => json!(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Predicate {
        cocat_core::query::parse(text, &[]).unwrap()
    }

    #[test]
    fn a_value_term_keeps_events_with_exactly_that_value() {
        let term = value_term("region", "Magnetosheath transition").unwrap();
        assert_eq!(
            read(&term),
            Predicate::Cmp("#region".into(), Op::Eq, json!("Magnetosheath transition"))
        );
    }

    #[test]
    fn a_range_term_keeps_its_bin_and_the_last_bin_its_top() {
        let term = range_term("speed", 400.0, 450.5, false).unwrap();
        assert_eq!(
            read(&term),
            Predicate::And(vec![
                Predicate::Cmp("#speed".into(), Op::Ge, json!(400)),
                Predicate::Cmp("#speed".into(), Op::Lt, json!(450.5)),
            ])
        );
        let last = range_term("speed", 450.5, 500.0, true).unwrap();
        assert!(matches!(read(&last), Predicate::And(clauses)
            if clauses[1] == Predicate::Cmp("#speed".into(), Op::Le, json!(500))));
    }

    #[test]
    fn a_term_is_added_once() {
        assert_eq!(with_term("  ", "#a:1"), "#a:1");
        assert_eq!(with_term("shock", "#a:1"), "shock #a:1");
        assert_eq!(with_term("shock #a:1", "#a:1"), "shock #a:1");
        assert_eq!(with_term("shock #a:10", "#a:1"), "shock #a:10 #a:1");
        let quoted = r#"#r:="a b""#;
        assert_eq!(
            with_term(&format!("{quoted} x"), quoted),
            format!("{quoted} x")
        );
    }
}
