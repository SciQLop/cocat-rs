//! The statistics of the events on screen. The counting lives in cocat-core, which the
//! server runs too, for a public catalogue too big to read in the page.

pub use cocat_core::stats::*;

use cocat_core::model::Status;
use serde_json::{Map, Value};

use crate::rows::Row;

impl Stated for Row {
    fn range(&self) -> (i64, i64) {
        (self.start, self.stop)
    }
    fn tags(&self) -> &[String] {
        &self.tags
    }
    fn status(&self) -> Status {
        self.status
    }
    fn confidence(&self) -> Option<f64> {
        self.confidence
    }
    fn author(&self) -> &[String] {
        self.author.as_slice()
    }
    fn attributes(&self) -> &Map<String, Value> {
        &self.attributes
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};

    use super::*;

    const SECOND: i64 = 1_000_000_000;
    const MINUTE: i64 = 60 * SECOND;
    const HOUR: i64 = 3_600 * SECOND;

    fn row(start: i64, stop: i64) -> Row {
        Row {
            uuid: Some(format!("{start}-{stop}")),
            start,
            stop,
            tags: Vec::new(),
            confidence: None,
            status: Status::Confirmed,
            author: None,
            attributes: Map::new(),
            sources: Vec::new(),
            catalogue: None,
            commented: false,
            gap: None,
        }
    }

    fn tagged(start: i64, tags: &[&str]) -> Row {
        Row {
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            ..row(start, start + SECOND)
        }
    }

    fn with(value: Value) -> Row {
        Row {
            attributes: value.as_object().cloned().unwrap(),
            ..row(0, SECOND)
        }
    }

    fn refs(rows: &[Row]) -> Vec<&Row> {
        rows.iter().collect()
    }

    fn share(name: &str, count: usize) -> Share {
        Share {
            name: name.into(),
            count,
        }
    }

    #[test]
    fn a_catalogue_of_instants_is_told_by_its_rate() {
        let rows: Vec<Row> = (0..30)
            .map(|day| row(day * 86_400 * SECOND, day * 86_400 * SECOND))
            .collect();
        let stats = summary(&refs(&rows));
        assert!(stats.instants());
        assert_eq!(stats.rate_text().as_deref(), Some("1 per day"));
    }

    #[test]
    fn a_rare_kind_of_instant_counts_per_year() {
        let year = 365 * 86_400 * SECOND;
        let rows = [row(0, 0), row(year, year), row(2 * year, 2 * year)];
        assert_eq!(
            summary(&refs(&rows)).rate_text().as_deref(),
            Some("1.5 per year")
        );
    }

    #[test]
    fn events_that_last_are_not_instants() {
        let rows = [row(0, 0), row(HOUR, 2 * HOUR)];
        assert!(!summary(&refs(&rows)).instants());
        assert!(!summary::<Row>(&[]).instants());
    }

    #[test]
    fn no_events_have_no_statistics() {
        let stats = summary::<Row>(&[]);
        assert_eq!(stats.count, 0);
        assert_eq!(stats.span, None);
        assert_eq!(stats.covered, 0);
        assert_eq!(stats.duration, None);
        assert_eq!(stats.coverage_percent(), None);
        assert_eq!(stats.durations, vec![0; LOG_BINS]);
        assert_eq!(
            gaps::<Row>(&[]),
            Gaps {
                spread: None,
                bins: vec![0; LOG_BINS]
            }
        );
        assert!(attributes::<Row>(&[]).is_empty());
        assert_eq!(statuses::<Row>(&[]).confidence_mean, None);
    }

    #[test]
    fn one_event_covers_its_whole_span() {
        let rows = [row(10 * HOUR, 12 * HOUR)];
        let stats = summary(&refs(&rows));
        assert_eq!(stats.count, 1);
        assert_eq!(stats.span, Some((10 * HOUR, 12 * HOUR)));
        assert_eq!(stats.covered, 2 * HOUR);
        assert_eq!(stats.coverage_percent(), Some(100.0));
        assert_eq!(stats.overlapping_pairs, 0);
        let two_hours = 2 * HOUR;
        assert_eq!(
            stats.duration,
            Some(Spread {
                min: two_hours,
                median: two_hours,
                max: two_hours
            })
        );
        assert_eq!(gaps(&refs(&rows)).spread, None);
    }

    #[test]
    fn overlapping_events_count_their_shared_time_once() {
        let rows = [
            row(0, 2 * HOUR),
            row(HOUR, 3 * HOUR),
            row(5 * HOUR, 6 * HOUR),
        ];
        let stats = summary(&refs(&rows));
        assert_eq!(stats.covered, 4 * HOUR);
        assert_eq!(stats.span, Some((0, 6 * HOUR)));
        let percent = stats.coverage_percent().unwrap();
        assert!((percent - 400.0 / 6.0).abs() < 1e-9, "{percent}");
        assert_eq!(stats.overlapping_pairs, 1);
    }

    #[test]
    fn a_nested_event_adds_no_coverage_and_overlaps_its_host() {
        let rows = [
            row(0, 10 * HOUR),
            row(2 * HOUR, 3 * HOUR),
            row(4 * HOUR, 5 * HOUR),
        ];
        let stats = summary(&refs(&rows));
        assert_eq!(stats.covered, 10 * HOUR);
        assert_eq!(stats.overlapping_pairs, 2);
    }

    #[test]
    fn the_span_ends_at_the_latest_stop_not_the_last_start() {
        let rows = [row(0, 10 * HOUR), row(HOUR, 2 * HOUR)];
        assert_eq!(summary(&refs(&rows)).span, Some((0, 10 * HOUR)));
    }

    #[test]
    fn zero_length_events_cover_nothing_and_overlap_only_what_they_fall_inside() {
        let rows = [
            row(0, 2 * HOUR),
            row(HOUR, HOUR),
            row(0, 0),
            row(2 * HOUR, 2 * HOUR),
            row(5 * HOUR, 5 * HOUR),
            row(5 * HOUR, 5 * HOUR),
        ];
        let stats = summary(&refs(&rows));
        assert_eq!(stats.covered, 2 * HOUR);
        assert_eq!(stats.overlapping_pairs, 1);
        assert_eq!(stats.duration.unwrap().min, 0);
        assert_eq!(stats.durations[0], 5);
    }

    #[test]
    fn touching_events_do_not_overlap() {
        let rows = [row(0, HOUR), row(HOUR, 2 * HOUR)];
        let stats = summary(&refs(&rows));
        assert_eq!(stats.overlapping_pairs, 0);
        assert_eq!(stats.covered, 2 * HOUR);
    }

    #[test]
    fn the_median_of_an_odd_count_is_the_middle_one() {
        let rows = [row(0, MINUTE), row(0, HOUR), row(0, 5 * SECOND)];
        assert_eq!(
            summary(&refs(&rows)).duration,
            Some(Spread {
                min: 5 * SECOND,
                median: MINUTE,
                max: HOUR
            })
        );
    }

    #[test]
    fn the_median_of_an_even_count_is_halfway_between_the_middle_two() {
        let rows = [
            row(0, MINUTE),
            row(0, HOUR),
            row(0, 3 * MINUTE),
            row(0, 5 * SECOND),
        ];
        assert_eq!(summary(&refs(&rows)).duration.unwrap().median, 2 * MINUTE);
    }

    #[test]
    fn durations_fall_in_half_decade_bins() {
        let rows = [
            row(0, SECOND),
            row(0, 2 * SECOND),
            row(0, 10 * SECOND),
            row(0, MINUTE),
            row(0, HOUR),
            row(0, 86_400 * SECOND),
            row(0, 100 * 86_400 * SECOND),
        ];
        let mut expected = vec![0; LOG_BINS];
        expected[0] = 2;
        expected[2] = 1;
        expected[3] = 1;
        expected[7] = 1;
        expected[9] = 1;
        expected[11] = 1;
        assert_eq!(summary(&refs(&rows)).durations, expected);
    }

    #[test]
    fn familiar_lengths_sit_at_their_log_position() {
        assert_eq!(log_position(SECOND), 0.0);
        assert_eq!(log_position(1_000_000 * SECOND), 100.0);
        assert!((log_position(1_000 * SECOND) - 50.0).abs() < 1e-9);
        assert_eq!(log_position(0), 0.0);
        assert_eq!(log_position(i64::MAX), 100.0);
    }

    #[test]
    fn tags_count_events_most_frequent_first_and_untagged_ones_apart() {
        let rows = [
            tagged(0, &["shock", "icme"]),
            tagged(1, &["shock"]),
            tagged(2, &[]),
            tagged(3, &["icme", "shock"]),
            tagged(4, &["flux rope"]),
        ];
        let tags = summary(&refs(&rows)).tags;
        assert_eq!(
            tags.shares,
            [share("shock", 3), share("icme", 2), share("flux rope", 1)]
        );
        assert_eq!(tags.missing, 1);
    }

    #[test]
    fn the_summary_keeps_the_top_five_tags() {
        let rows: Vec<Row> = (0..7)
            .map(|index| {
                tagged(
                    index,
                    &[["a", "b", "c", "d", "e", "f", "g"][index as usize]],
                )
            })
            .collect();
        assert_eq!(summary(&refs(&rows)).tags.shares.len(), TOP_TAGS);
        assert_eq!(all_tags(&refs(&rows)).tags.shares.len(), 7);
    }

    #[test]
    fn tags_found_together_count_as_pairs() {
        let rows = [
            tagged(0, &["shock", "icme", "sheath"]),
            tagged(1, &["icme", "shock"]),
            tagged(2, &["shock"]),
        ];
        let pairs = all_tags(&refs(&rows)).pairs;
        assert_eq!(pairs[0], ("icme".into(), "shock".into(), 2));
        assert_eq!(pairs.len(), 3);
    }

    #[test]
    fn gaps_run_from_a_stop_to_the_next_start_and_skip_overlaps() {
        let rows = [
            row(10 * HOUR, 11 * HOUR),
            row(0, 4 * HOUR),
            row(HOUR, 2 * HOUR),
            row(3 * HOUR, 5 * HOUR),
            row(7 * HOUR, 8 * HOUR),
        ];
        let gaps = gaps(&refs(&rows));
        assert_eq!(
            gaps.spread,
            Some(Spread {
                min: 2 * HOUR,
                median: 2 * HOUR,
                max: 2 * HOUR
            })
        );
        assert_eq!(gaps.bins.iter().sum::<u32>(), 2);
    }

    #[test]
    fn statuses_count_in_their_order_and_confidence_spreads_over_ten_bins() {
        let mut rows = vec![row(0, 1), row(0, 1), row(0, 1), row(0, 1)];
        rows[0].status = Status::Final;
        rows[1].confidence = Some(0.0);
        rows[2].confidence = Some(1.0);
        rows[3].confidence = Some(0.55);
        rows[3].status = Status::Preliminary;
        let statuses = statuses(&refs(&rows));
        assert_eq!(
            statuses.counts,
            [
                (Status::Preliminary, 1),
                (Status::Confirmed, 2),
                (Status::Final, 1)
            ]
        );
        assert_eq!(statuses.without_confidence, 1);
        let mean = statuses.confidence_mean.unwrap();
        assert!((mean - 1.55 / 3.0).abs() < 1e-9, "{mean}");
        let mut bins = vec![0; CONFIDENCE_BINS];
        bins[0] = 1;
        bins[5] = 1;
        bins[9] = 1;
        assert_eq!(statuses.confidence_bins, bins);
    }

    #[test]
    fn numeric_attributes_give_their_range_and_median() {
        let rows = [
            with(json!({"density": 4})),
            with(json!({"density": 1.5})),
            with(json!({})),
            with(json!({"density": 10})),
            with(json!({"density": 2})),
        ];
        assert_eq!(
            attributes(&refs(&rows)),
            [AttributeStats {
                key: "density".into(),
                present: 4,
                values: Values::Numbers {
                    min: 1.5,
                    median: 3.0,
                    max: 10.0,
                    bins: vec![2, 0, 1, 0, 0, 0, 0, 0, 0, 1],
                },
            }]
        );
    }

    #[test]
    fn numbers_fall_into_bins_from_min_to_max_the_last_holding_max() {
        let rows: Vec<Row> = (0..=9).map(|n| with(json!({"n": n}))).collect();
        let Values::Numbers { bins, .. } = &attributes(&refs(&rows))[0].values else {
            panic!("numbers")
        };
        assert_eq!(bins, &vec![1; NUMBER_BINS]);
        let alike: Vec<Row> = (0..3).map(|_| with(json!({"n": 7}))).collect();
        let Values::Numbers { bins, .. } = &attributes(&refs(&alike))[0].values else {
            panic!("numbers")
        };
        assert_eq!(bins, &vec![3], "one value: one bin");
        assert_eq!(bin_range(0.0, 9.0, 10, 9), (8.1, 9.0));
    }

    #[test]
    fn text_and_mixed_attributes_give_their_most_frequent_values() {
        let rows = [
            with(json!({"spacecraft": "MMS1", "mixed": 1})),
            with(json!({"spacecraft": "MMS2", "mixed": "one"})),
            with(json!({"spacecraft": "MMS1", "mixed": true})),
            with(json!({"spacecraft": "MMS3"})),
            with(json!({"spacecraft": "MMS4"})),
        ];
        let stats = attributes(&refs(&rows));
        assert_eq!(stats[0].key, "mixed");
        assert_eq!(stats[0].present, 3);
        let Values::Text { distinct, .. } = &stats[0].values else {
            panic!("{:?}", stats[0]);
        };
        assert_eq!(*distinct, 3);
        assert_eq!(
            stats[1].values,
            Values::Text {
                distinct: 4,
                top: vec![share("MMS1", 2), share("MMS2", 1), share("MMS3", 1)],
            }
        );
    }

    #[test]
    fn authors_count_their_events_and_unknown_ones_apart() {
        let mut rows = vec![row(0, 1), row(0, 1), row(0, 1)];
        rows[0].author = Some("lavraud".into());
        rows[1].author = Some("lavraud".into());
        let authors = authors(&refs(&rows));
        assert_eq!(authors.shares, [share("lavraud", 2)]);
        assert_eq!(authors.missing, 1);
    }

    #[test]
    fn the_heading_counts_what_is_on_screen_out_of_the_whole() {
        assert_eq!(heading(412, 412), "412 events");
        assert_eq!(heading(1, 1), "1 event");
        assert_eq!(heading(37, 412), "37 of 412 events");
        assert_eq!(heading(0, 0), "No events");
    }

    #[test]
    fn percentages_keep_one_decimal_while_small() {
        assert_eq!(percent_text(0.0), "0 %");
        assert_eq!(percent_text(0.04), "< 0.1 %");
        assert_eq!(percent_text(1.234), "1.2 %");
        assert_eq!(percent_text(37.4), "37 %");
        assert_eq!(percent_text(100.0), "100 %");
    }

    #[test]
    fn numbers_drop_needless_decimals() {
        assert_eq!(number_text(3.0), "3");
        assert_eq!(number_text(1.25), "1.25");
        assert_eq!(number_text(1.0 / 3.0), "0.333");
        assert_eq!(number_text(-2.5), "-2.5");
        assert_eq!(number_text(-0.0001), "0");
    }
}
