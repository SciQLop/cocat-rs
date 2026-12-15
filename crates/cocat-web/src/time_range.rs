//! An event's time range to copy into another tool: as ISO 8601, or as a Speasy call over the
//! range with margins, since one plots an event with some data around it.

use crate::format::iso_text;

const MINUTE: i64 = 60_000_000_000;
/// The least margin on each side: an instant still gets data around it.
const LEAST_MARGIN: i64 = 5 * MINUTE;

/// The range with a margin on each side: half its length, at least [`LEAST_MARGIN`].
pub fn with_margins(start: i64, stop: i64) -> (i64, i64) {
    let margin = ((stop - start) / 2).max(LEAST_MARGIN);
    (start - margin, stop + margin)
}

/// `2015-03-17T10:00:00Z/2015-03-17T10:20:00Z`; an instant is one time.
pub fn iso_range(start: i64, stop: i64) -> String {
    match stop == start {
        true => iso_text(start),
        false => format!("{}/{}", iso_text(start), iso_text(stop)),
    }
}

/// A Speasy call per product of the event over the range with margins; a placeholder for
/// the product when the event names none.
pub fn speasy(start: i64, stop: i64, products: &[String]) -> String {
    let (from, to) = with_margins(start, stop);
    let call = |product: &str| {
        format!(
            "spz.get_data({product:?}, \"{}\", \"{}\")",
            iso_text(from),
            iso_text(to)
        )
    };
    let calls: Vec<String> = match products {
        [] => vec![call("<product>")],
        _ => products.iter().map(|product| call(product)).collect(),
    };
    format!("import speasy as spz\n{}", calls.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: i64 = 1_426_586_400_000_000_000; // 2015-03-17T10:00:00Z

    #[test]
    fn an_instant_gets_the_least_margin_and_a_long_event_half_its_length() {
        assert_eq!(with_margins(AT, AT), (AT - 5 * MINUTE, AT + 5 * MINUTE));
        let hour = 60 * MINUTE;
        assert_eq!(
            with_margins(AT, AT + hour),
            (AT - 30 * MINUTE, AT + hour + 30 * MINUTE)
        );
    }

    #[test]
    fn the_range_reads_as_iso_8601() {
        assert_eq!(
            iso_range(AT, AT + 20 * MINUTE),
            "2015-03-17T10:00:00Z/2015-03-17T10:20:00Z"
        );
        assert_eq!(
            iso_range(AT, AT),
            "2015-03-17T10:00:00Z",
            "an instant is one time"
        );
    }

    #[test]
    fn speasy_gets_each_product_over_the_range_with_margins() {
        let products = ["amda/imf".to_owned(), "cda/WI_H0_MFI/BGSE".to_owned()];
        assert_eq!(
            speasy(AT, AT, &products),
            "import speasy as spz\n\
             spz.get_data(\"amda/imf\", \"2015-03-17T09:55:00Z\", \"2015-03-17T10:05:00Z\")\n\
             spz.get_data(\"cda/WI_H0_MFI/BGSE\", \"2015-03-17T09:55:00Z\", \"2015-03-17T10:05:00Z\")"
        );
        assert!(speasy(AT, AT, &[]).contains("spz.get_data(\"<product>\""));
    }
}
