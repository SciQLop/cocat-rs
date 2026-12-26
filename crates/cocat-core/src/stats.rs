//! What a set of events adds up to: how much time they cover, how long they last, how far
//! apart they are, and how their tags, statuses, attributes and authors spread.
//!
//! The summary is cheap enough to follow every keystroke of the filter; the other sections
//! are their own functions so that the page computes them only while they are open.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::model::{EventRecord, Status};

const SECOND: i64 = 1_000_000_000;
const DAY: i64 = 86_400 * SECOND;
/// The log histograms cover 1 s to 10^6 s (11.6 days) in half-decades; what falls outside
/// counts in the first or last bin.
pub const LOG_BINS: usize = 12;
const LOG_DECADES: f64 = 6.0;
/// Where the log histograms mark familiar lengths.
pub const LOG_TICKS: [(&str, i64); 5] = [
    ("1 s", SECOND),
    ("1 min", 60 * SECOND),
    ("1 h", 3_600 * SECOND),
    ("1 d", 86_400 * SECOND),
    ("1 w", 7 * 86_400 * SECOND),
];
pub const CONFIDENCE_BINS: usize = 10;
pub const TOP_TAGS: usize = 5;
const TOP_PAIRS: usize = 5;
const TOP_VALUES: usize = 3;
/// The slices of a numeric attribute's histogram.
pub const NUMBER_BINS: usize = 10;

/// What the statistics read of an event: the browser's table rows and the stored events
/// both have it, so the page and the server count alike.
pub trait Stated {
    /// Start and stop, in nanoseconds.
    fn range(&self) -> (i64, i64);
    fn tags(&self) -> &[String];
    fn status(&self) -> Status;
    fn confidence(&self) -> Option<f64>;
    /// The author, or none.
    fn author(&self) -> &[String];
    fn attributes(&self) -> &Map<String, Value>;
}

impl Stated for EventRecord {
    fn range(&self) -> (i64, i64) {
        let nanos = |time: crate::time::Timestamp| time.unix_nanos().unwrap_or_default();
        (nanos(self.start), nanos(self.stop))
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

/// Every section of the statistics at once, for a catalogue too big to read in the browser:
/// the server computes it once per version of the catalogue.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct WholeStats {
    pub summary: CatalogueStats,
    pub gaps: Gaps,
    pub statuses: Statuses,
    pub attributes: Vec<AttributeStats>,
    pub tags: TagStats,
    pub authors: Counted,
}

pub fn whole<R: Stated>(rows: &[&R]) -> WholeStats {
    WholeStats {
        summary: summary(rows),
        gaps: gaps(rows),
        statuses: statuses(rows),
        attributes: attributes(rows),
        tags: all_tags(rows),
        authors: authors(rows),
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// The always-shown summary of the events on screen.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CatalogueStats {
    pub count: usize,
    /// The first start and the last stop.
    pub span: Option<(i64, i64)>,
    /// The time at least one event covers: overlaps count once.
    pub covered: i64,
    pub overlapping_pairs: u64,
    pub duration: Option<Spread>,
    pub durations: Vec<u32>,
    pub tags: Counted,
}

impl CatalogueStats {
    /// The covered time as a percentage of the span; none for a span of no length.
    pub fn coverage_percent(&self) -> Option<f64> {
        let (first, last) = self.span?;
        (last > first).then(|| self.covered as f64 / (last - first) as f64 * 100.0)
    }

    /// Every event is an instant (a crossing, an onset): coverage and durations say nothing.
    pub fn instants(&self) -> bool {
        self.duration.is_some_and(|spread| spread.max == 0)
    }

    /// How often events come over the span: "12 per day", "1.5 per year".
    pub fn rate_text(&self) -> Option<String> {
        let (first, last) = self.span?;
        let days = (last - first) as f64 / DAY as f64;
        let per_day = (days > 0.0).then_some(self.count as f64 / days)?;
        let (rate, unit) = if per_day >= 1.0 {
            (per_day, "day")
        } else {
            (per_day * 365.25, "year")
        };
        let text = if rate >= 10.0 {
            format!("{rate:.0}")
        } else {
            number_text((rate * 10.0).round() / 10.0)
        };
        Some(format!("{text} per {unit}"))
    }
}

/// The least, the median and the greatest of some lengths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Spread {
    pub min: i64,
    pub median: i64,
    pub max: i64,
}

/// How many events have each value, most frequent first, and how many have none.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Counted {
    pub shares: Vec<Share>,
    pub missing: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Share {
    pub name: String,
    pub count: usize,
}

/// The waiting times from one event's stop to the next one's start.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Gaps {
    pub spread: Option<Spread>,
    pub bins: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Statuses {
    /// Only the statuses some event has, in the order a status goes through.
    pub counts: Vec<(Status, usize)>,
    pub confidence_mean: Option<f64>,
    pub confidence_bins: Vec<u32>,
    pub without_confidence: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct AttributeStats {
    pub key: String,
    pub present: usize,
    pub values: Values,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Values {
    /// `bins`: how many values fall in each of [`NUMBER_BINS`] equal slices from `min` to
    /// `max` (see [`bin_range`]); one bin when every value is the same.
    Numbers {
        min: f64,
        median: f64,
        max: f64,
        bins: Vec<u32>,
    },
    Text {
        distinct: usize,
        top: Vec<Share>,
    },
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TagStats {
    pub tags: Counted,
    /// The tags most often found together on one event.
    pub pairs: Vec<(String, String, usize)>,
}

pub fn summary<R: Stated>(rows: &[&R]) -> CatalogueStats {
    let ranges = sorted_ranges(rows);
    let durations: Vec<i64> = ranges.iter().map(|(start, stop)| stop - start).collect();
    let mut tags = count_by(rows, |row| row.tags());
    tags.shares.truncate(TOP_TAGS);
    CatalogueStats {
        count: rows.len(),
        span: span(&ranges),
        covered: covered(&ranges),
        overlapping_pairs: overlapping_pairs(&ranges),
        durations: log_bins(&durations),
        duration: spread(durations),
        tags,
    }
}

pub fn gaps<R: Stated>(rows: &[&R]) -> Gaps {
    let waits = waits(&sorted_ranges(rows));
    Gaps {
        bins: log_bins(&waits),
        spread: spread(waits),
    }
}

pub fn statuses<R: Stated>(rows: &[&R]) -> Statuses {
    let counts = Status::ALL
        .iter()
        .map(|&status| {
            (
                status,
                rows.iter().filter(|row| row.status() == status).count(),
            )
        })
        .filter(|&(_, count)| count > 0)
        .collect();
    let confidences: Vec<f64> = rows.iter().filter_map(|row| row.confidence()).collect();
    let mut confidence_bins = vec![0; CONFIDENCE_BINS];
    for confidence in &confidences {
        let bin = (confidence.max(0.0) * CONFIDENCE_BINS as f64).floor() as usize;
        confidence_bins[bin.min(CONFIDENCE_BINS - 1)] += 1;
    }
    Statuses {
        counts,
        confidence_mean: (!confidences.is_empty())
            .then(|| confidences.iter().sum::<f64>() / confidences.len() as f64),
        confidence_bins,
        without_confidence: rows.len() - confidences.len(),
    }
}

/// One summary per attribute key, by key. A key whose values are all numbers gets their
/// range; any other gets its most frequent values as text.
pub fn attributes<R: Stated>(rows: &[&R]) -> Vec<AttributeStats> {
    let mut by_key: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for row in rows {
        for (key, value) in row.attributes() {
            by_key.entry(key).or_default().push(value);
        }
    }
    by_key
        .into_iter()
        .map(|(key, values)| AttributeStats {
            key: key.to_owned(),
            present: values.len(),
            values: summarise(&values),
        })
        .collect()
}

pub fn all_tags<R: Stated>(rows: &[&R]) -> TagStats {
    TagStats {
        tags: count_by(rows, |row| row.tags()),
        pairs: pairs(rows),
    }
}

pub fn authors<R: Stated>(rows: &[&R]) -> Counted {
    count_by(rows, |row| row.author())
}

/// Where a length sits on a log histogram's axis, in percent.
pub fn log_position(nanos: i64) -> f64 {
    (decades(nanos) / LOG_DECADES * 100.0).min(100.0)
}

/// "412 events", "1 event", "37 of 412 events".
pub fn heading(shown: usize, total: usize) -> String {
    match (shown, total) {
        (0, 0) => "No events".to_owned(),
        (1, 1) => "1 event".to_owned(),
        _ if shown == total => format!("{shown} events"),
        _ => format!("{shown} of {total} events"),
    }
}

/// "1.2 %", "37 %", "< 0.1 %".
pub fn percent_text(percent: f64) -> String {
    match percent {
        0.0 => "0 %".to_owned(),
        _ if percent < 0.1 => "< 0.1 %".to_owned(),
        _ if percent < 10.0 => format!("{percent:.1} %"),
        _ => format!("{percent:.0} %"),
    }
}

/// A number as short as it reads well: "3", "1.25", "0.333".
pub fn number_text(number: f64) -> String {
    let text = format!("{number:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    match text {
        "-0" => "0".to_owned(),
        _ => text.to_owned(),
    }
}

/// Every event's start and stop, by start then stop.
fn sorted_ranges<R: Stated>(rows: &[&R]) -> Vec<(i64, i64)> {
    let mut ranges: Vec<(i64, i64)> = rows.iter().map(|row| row.range()).collect();
    ranges.sort_unstable();
    ranges
}

fn span(sorted: &[(i64, i64)]) -> Option<(i64, i64)> {
    let first = sorted.first()?.0;
    let last = sorted.iter().map(|&(_, stop)| stop).max()?;
    Some((first, last))
}

/// The length of the union of `sorted`'s intervals.
fn covered(sorted: &[(i64, i64)]) -> i64 {
    let mut total = 0;
    let mut reach = i64::MIN;
    for &(start, stop) in sorted {
        let from = start.max(reach);
        if stop > from {
            total += stop - from;
            reach = stop;
        }
    }
    total
}

/// Pairs that share some time: each start meets the events still open. Sorting by stop
/// after start keeps an instant from counting an event that only starts at it.
fn overlapping_pairs(sorted: &[(i64, i64)]) -> u64 {
    let mut open = BinaryHeap::new();
    let mut pairs = 0;
    for &(start, stop) in sorted {
        while open.peek().is_some_and(|&Reverse(end)| end <= start) {
            open.pop();
        }
        pairs += open.len() as u64;
        open.push(Reverse(stop));
    }
    pairs
}

/// From the latest stop so far to the next start; a start before it overlaps and waits not.
fn waits(sorted: &[(i64, i64)]) -> Vec<i64> {
    let mut waits = Vec::new();
    let mut reach: Option<i64> = None;
    for &(start, stop) in sorted {
        if let Some(reached) = reach.filter(|&reached| start >= reached) {
            waits.push(start - reached);
        }
        reach = Some(reach.map_or(stop, |reached| reached.max(stop)));
    }
    waits
}

fn spread(mut values: Vec<i64>) -> Option<Spread> {
    values.sort_unstable();
    Some(Spread {
        min: *values.first()?,
        median: middle(&values, |low, high| low + (high - low) / 2)?,
        max: *values.last()?,
    })
}

/// The median of sorted values: the middle one, or `halfway` between the middle two.
fn middle<T: Copy>(sorted: &[T], halfway: impl Fn(T, T) -> T) -> Option<T> {
    let half = sorted.len() / 2;
    let upper = *sorted.get(half)?;
    Some(match sorted.len() % 2 {
        0 => halfway(sorted[half - 1], upper),
        _ => upper,
    })
}

fn decades(nanos: i64) -> f64 {
    let seconds = nanos as f64 / SECOND as f64;
    if seconds <= 1.0 { 0.0 } else { seconds.log10() }
}

fn log_bins(lengths: &[i64]) -> Vec<u32> {
    let per_decade = LOG_BINS as f64 / LOG_DECADES;
    let mut bins = vec![0; LOG_BINS];
    for &length in lengths {
        let bin = (decades(length) * per_decade).floor() as usize;
        bins[bin.min(LOG_BINS - 1)] += 1;
    }
    bins
}

fn count_by<'r, R: Stated>(rows: &[&'r R], values: impl Fn(&'r R) -> &'r [String]) -> Counted {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut missing = 0;
    for &row in rows {
        let values = values(row);
        if values.is_empty() {
            missing += 1;
        }
        for value in values {
            *counts.entry(value).or_default() += 1;
        }
    }
    Counted {
        shares: ranked(
            counts
                .into_iter()
                .map(|(name, count)| (name.to_owned(), count)),
        ),
        missing,
    }
}

/// Most frequent first; ties by name.
fn ranked(counts: impl IntoIterator<Item = (String, usize)>) -> Vec<Share> {
    let mut shares: Vec<Share> = counts
        .into_iter()
        .map(|(name, count)| Share { name, count })
        .collect();
    shares.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.name.cmp(&right.name))
    });
    shares
}

/// Bin `at` of `bins` from `min` to `max`: from its low edge, included, to its high edge,
/// excluded but for the last bin, which ends at `max` included.
pub fn bin_range(min: f64, max: f64, bins: usize, at: usize) -> (f64, f64) {
    let edge = |index: usize| min + (max - min) * index as f64 / bins as f64;
    let high = if at + 1 >= bins { max } else { edge(at + 1) };
    (edge(at), high)
}

fn number_bins(numbers: &[f64], min: f64, max: f64) -> Vec<u32> {
    if max <= min {
        return vec![u32::try_from(numbers.len()).unwrap_or(u32::MAX)];
    }
    let mut bins = vec![0u32; NUMBER_BINS];
    // The same edges as `bin_range`, so a value on an edge counts where its range term finds it.
    let lows: Vec<f64> = (1..NUMBER_BINS)
        .map(|at| bin_range(min, max, NUMBER_BINS, at).0)
        .collect();
    for number in numbers {
        bins[lows.iter().filter(|low| **low <= *number).count()] += 1;
    }
    bins
}

fn summarise(values: &[&Value]) -> Values {
    let numbers: Option<Vec<f64>> = values.iter().map(|value| value.as_f64()).collect();
    match numbers {
        Some(mut numbers) if !numbers.is_empty() => {
            numbers.sort_by(f64::total_cmp);
            let (min, max) = (numbers[0], numbers[numbers.len() - 1]);
            Values::Numbers {
                min,
                median: middle(&numbers, |low, high| (low + high) / 2.0).unwrap_or_default(),
                max,
                bins: number_bins(&numbers, min, max),
            }
        }
        _ => {
            let mut counts: HashMap<String, usize> = HashMap::new();
            for value in values {
                *counts.entry(value_text(value)).or_default() += 1;
            }
            let distinct = counts.len();
            let mut top = ranked(counts);
            top.truncate(TOP_VALUES);
            Values::Text { distinct, top }
        }
    }
}

// simplify: every tag of an event pairs with every other, k² per event; fine for the few tags
// an event has, worth a cap on k if catalogues with dozens of tags per event show up.
fn pairs<R: Stated>(rows: &[&R]) -> Vec<(String, String, usize)> {
    let mut counts: HashMap<(&str, &str), usize> = HashMap::new();
    for row in rows {
        let mut tags: Vec<&str> = row.tags().iter().map(String::as_str).collect();
        tags.sort_unstable();
        tags.dedup();
        for (index, &first) in tags.iter().enumerate() {
            for &second in &tags[index + 1..] {
                *counts.entry((first, second)).or_default() += 1;
            }
        }
    }
    let mut pairs: Vec<(String, String, usize)> = counts
        .into_iter()
        .map(|((first, second), count)| (first.to_owned(), second.to_owned(), count))
        .collect();
    pairs.sort_by(|left, right| {
        right
            .2
            .cmp(&left.2)
            .then_with(|| left.0.cmp(&right.0))
            .then_with(|| left.1.cmp(&right.1))
    });
    pairs.truncate(TOP_PAIRS);
    pairs
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::time::Timestamp;

    fn event(start: &str, stop: &str, attributes: Value) -> EventRecord {
        let at = |text| Timestamp::parse(text).unwrap();
        let mut event = EventRecord::new(format!("{start}/{stop}"), at(start), at(stop));
        event.attributes = attributes.as_object().cloned().unwrap();
        event
    }

    #[test]
    fn stored_events_count_as_the_page_counts_its_rows() {
        let events = [
            event(
                "2020-01-01T00:00:00Z",
                "2020-01-01T01:00:00Z",
                json!({"kind": "a"}),
            ),
            event(
                "2020-01-01T00:30:00Z",
                "2020-01-01T02:00:00Z",
                json!({"kind": "b"}),
            ),
            event(
                "2020-01-02T00:00:00Z",
                "2020-01-02T00:00:00Z",
                json!({"kind": "a"}),
            ),
        ];
        let stats = whole(&events.iter().collect::<Vec<_>>());
        assert_eq!(stats.summary.count, 3);
        assert_eq!(stats.summary.overlapping_pairs, 1);
        assert_eq!(stats.summary.covered, 2 * 3_600 * 1_000_000_000);
        assert_eq!(
            stats.gaps.spread.map(|spread| spread.min),
            Some(22 * 3_600 * 1_000_000_000)
        );
        assert_eq!(stats.statuses.counts, vec![(Status::Confirmed, 3)]);
        assert_eq!(stats.authors.missing, 3);
        let Values::Text { distinct, top } = &stats.attributes[0].values else {
            panic!("kind is text");
        };
        assert_eq!((*distinct, top[0].name.as_str(), top[0].count), (2, "a", 2));
    }

    #[test]
    fn whole_stats_travel_as_json_unchanged() {
        let events = [
            event(
                "2020-01-01T00:00:00Z",
                "2020-01-01T01:00:00Z",
                json!({"n": 1.5}),
            ),
            event(
                "2020-01-03T00:00:00Z",
                "2020-01-03T02:00:00Z",
                json!({"n": 4}),
            ),
        ];
        let stats = whole(&events.iter().collect::<Vec<_>>());
        let text = serde_json::to_string(&stats).unwrap();
        assert_eq!(serde_json::from_str::<WholeStats>(&text).unwrap(), stats);
    }
}
