//! What a search found in a piece of text, so the page can mark it: the parts of a cell, or of
//! a public catalogue's name, that made the row match.

use std::ops::Range;

use cocat_core::rules::{Op, Predicate};
use regex::{Regex, RegexBuilder};
use serde_json::Value;

use crate::search::Query;

/// The patterns a search looks for, by the column they apply to.
#[derive(Debug, Default)]
pub struct Hits {
    /// Plain words: they match any text of the row, and the start time they begin.
    anywhere: Vec<Regex>,
    /// The words of a catalogue search: where a word of any text begins with them.
    starts: Vec<Regex>,
    /// A field's own term, `author:alice` or `#spacecraft:MMS1`: (field, pattern).
    fields: Vec<(String, Regex)>,
    /// Names the search takes for a word of the query, `CIR` for `SIR`: whole words of any
    /// text.
    related: Vec<Regex>,
}

/// Whether a run of text is something the search found, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    No,
    /// What the query says.
    Exact,
    /// A name the search takes for it, through its acronyms.
    Related,
}

/// Two are the same when they look for the same patterns, so a page redraws its marks only
/// when the search changes them.
impl PartialEq for Hits {
    fn eq(&self, other: &Self) -> bool {
        patterns(self) == patterns(other)
    }
}

fn patterns(hits: &Hits) -> Vec<(&str, &str)> {
    let anywhere = hits.anywhere.iter().map(|regex| ("", regex.as_str()));
    let starts = hits.starts.iter().map(|regex| ("^", regex.as_str()));
    let fields = hits
        .fields
        .iter()
        .map(|(field, regex)| (field.as_str(), regex.as_str()));
    let related = hits.related.iter().map(|regex| ("~", regex.as_str()));
    anywhere
        .chain(starts)
        .chain(fields)
        .chain(related)
        .collect()
}

/// The columns a row's texts sit in, named as the search names their field.
pub const START: &str = "start";
pub const TAGS: &str = "tags";
pub const STATUS: &str = "status";
pub const AUTHOR: &str = "author";

impl Hits {
    /// What the filter box's search marks; nothing for a search that does not read.
    pub fn of(query: &Query, text: &str) -> Self {
        match query {
            Query::Words => Self {
                anywhere: text.split_whitespace().filter_map(contains).collect(),
                ..Self::default()
            },
            Query::Rule(predicate) => {
                let mut hits = Self::default();
                hits.collect(predicate);
                hits
            }
            Query::Empty | Query::Broken(_) => Self::default(),
        }
    }

    /// The words of a catalogue search, each marked where a word of the text begins with it,
    /// and the names its acronyms stand for, marked apart where whole words write them. Words
    /// end where the search ends them, at anything but a letter or digit: `_` too.
    pub fn words(text: &str) -> Self {
        let words: Vec<&str> = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        let telling: Vec<&str> = words
            .iter()
            .copied()
            .filter(|word| !SMALL_WORDS.contains(&word.to_lowercase().as_str()))
            .collect();
        let marked = if telling.is_empty() { words } else { telling };
        let starts = marked.into_iter().filter_map(contains).collect();
        let related = cocat_core::text_search::related(text)
            .iter()
            .filter_map(|words| pattern(&name(words)))
            .collect();
        Self {
            starts,
            related,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anywhere.is_empty()
            && self.starts.is_empty()
            && self.fields.is_empty()
            && self.related.is_empty()
    }

    /// `text`, shown in the column of `field` (an attribute as `#key`), cut into runs, each
    /// with whether the search found it. A related name that overlaps what the query says
    /// is left unmarked, so the query's own words keep their colour.
    pub fn runs<'t>(&self, field: &str, text: &'t str) -> Vec<(&'t str, Found)> {
        let anywhere = self.anywhere.iter().flat_map(|regex| {
            regex
                .find_iter(text)
                .filter(|found| field != START || found.start() == 0)
                .map(|found| found.range())
        });
        let starts = self.starts.iter().flat_map(|regex| {
            regex
                .find_iter(text)
                .map(|found| found.range())
                .filter(|range| begins_word(text, range))
        });
        let own = self
            .fields
            .iter()
            .filter(|(name, _)| name == field)
            .flat_map(|(_, regex)| regex.find_iter(text).map(|found| found.range()));
        let exact = merged(anywhere.chain(starts).chain(own).collect());
        let related = merged(
            self.related
                .iter()
                .flat_map(|regex| regex.find_iter(text).map(|found| found.range()))
                .filter(|range| begins_word(text, range) && ends_word(text, range))
                .collect(),
        );
        let apart: Vec<_> = related
            .into_iter()
            .filter(|range| !exact.iter().any(|hit| overlap(hit, range)))
            .map(|range| (range, Found::Related))
            .collect();
        let mut ranges: Vec<_> = exact
            .into_iter()
            .map(|range| (range, Found::Exact))
            .chain(apart)
            .collect();
        ranges.sort_by_key(|(range, _)| range.start);
        cut(text, &ranges)
    }

    /// Whether the search found anything in `text`, in the column of `field`.
    pub fn found(&self, field: &str, text: &str) -> bool {
        self.runs(field, text)
            .iter()
            .any(|(_, found)| *found != Found::No)
    }

    /// Terms under a NOT are what the row lacks: nothing in it to mark.
    fn collect(&mut self, predicate: &Predicate) {
        match predicate {
            Predicate::And(all) | Predicate::Or(all) => all.iter().for_each(|p| self.collect(p)),
            Predicate::Text(word) => self.anywhere.extend(contains(word)),
            Predicate::Match(field, regex) => self.add(field, pattern(regex)),
            Predicate::Contains(field, Value::String(text))
            | Predicate::Cmp(field, Op::Eq, Value::String(text)) => {
                self.add(field, pattern(&format!("^{}$", regex::escape(text))));
            }
            _ => {}
        }
    }

    fn add(&mut self, field: &str, regex: Option<Regex>) {
        if let Some(regex) = regex {
            self.fields.push((field.to_owned(), regex));
        }
    }
}

/// Words a sentence holds that say nothing of what is sought: marking them would light up
/// every description. The ranking weighs them down by itself.
const SMALL_WORDS: [&str; 16] = [
    "a", "an", "and", "at", "by", "for", "from", "in", "is", "of", "on", "or", "the", "to", "with",
    "vs",
];

fn contains(word: &str) -> Option<Regex> {
    pattern(&regex::escape(word))
}

/// A name written out, whatever separates its words, its last word maybe plural.
fn name(words: &[&str]) -> String {
    let words: Vec<String> = words.iter().map(|word| regex::escape(word)).collect();
    format!(r"{}s?", words.join(r"[^\p{L}\p{N}]+"))
}

/// Whether `range` of `text` starts a word: nothing but a letter or digit before it.
fn begins_word(text: &str, range: &Range<usize>) -> bool {
    !text[..range.start]
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric)
}

/// Whether `range` of `text` ends a word: nothing but a letter or digit after it.
fn ends_word(text: &str, range: &Range<usize>) -> bool {
    !text[range.end..]
        .chars()
        .next()
        .is_some_and(char::is_alphanumeric)
}

fn pattern(text: &str) -> Option<Regex> {
    RegexBuilder::new(text).case_insensitive(true).build().ok()
}

/// `ranges` sorted by start and merged where they touch, empty ones left out.
fn merged(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|range| !range.is_empty());
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

fn overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// `text` cut at `ranges`, sorted by start and apart, each run with how it was found.
fn cut<'t>(text: &'t str, ranges: &[(Range<usize>, Found)]) -> Vec<(&'t str, Found)> {
    let mut runs = Vec::new();
    let mut at = 0;
    for (range, found) in ranges {
        if range.start > at {
            runs.push((&text[at..range.start], Found::No));
        }
        runs.push((&text[range.clone()], *found));
        at = range.end;
    }
    if at < text.len() || runs.is_empty() {
        runs.push((&text[at..], Found::No));
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::read;

    fn hits(text: &str) -> Hits {
        Hits::of(&read(text, &[]), text)
    }

    fn marked(hits: &Hits, field: &str, text: &str) -> Vec<String> {
        hits.runs(field, text)
            .into_iter()
            .filter(|(_, found)| *found == Found::Exact)
            .map(|(run, _)| run.to_owned())
            .collect()
    }

    #[test]
    fn plain_words_mark_every_text_ignoring_case() {
        let hits = hits("shock mms");
        assert_eq!(marked(&hits, TAGS, "Bow Shock"), ["Shock"]);
        assert_eq!(marked(&hits, "#spacecraft", "MMS1"), ["MMS"]);
        assert_eq!(marked(&hits, AUTHOR, "alice"), Vec::<String>::new());
    }

    #[test]
    fn the_small_words_of_a_sentence_mark_nothing() {
        let hits = Hits::words("Mirror modes at comet");
        assert_eq!(marked(&hits, "text", "Saturn at a comet"), ["comet"]);
        let alone = Hits::words("at");
        assert_eq!(marked(&alone, "text", "at L1"), ["at"]);
    }

    #[test]
    fn the_runs_give_back_the_text_exactly() {
        let hits = hits("ab bc");
        let text = "xabcx abc";
        let runs = hits.runs(AUTHOR, text);
        assert_eq!(runs.iter().map(|(run, _)| *run).collect::<String>(), text);
        assert_eq!(
            runs,
            [
                ("x", Found::No),
                ("abc", Found::Exact),
                ("x ", Found::No),
                ("abc", Found::Exact)
            ]
        );
    }

    #[test]
    fn a_word_marks_the_start_time_only_where_it_begins() {
        let hits = hits("2015-03");
        assert_eq!(marked(&hits, START, "2015-03-01 12:00"), ["2015-03"]);
        let hits = Hits::of(&read("03", &[]), "03");
        assert_eq!(marked(&hits, START, "2015-03-01"), Vec::<String>::new());
    }

    #[test]
    fn a_field_term_marks_only_its_column() {
        let hits = hits("author:alice tag:shock status:reviewed #spacecraft:MMS1");
        assert_eq!(marked(&hits, AUTHOR, "Alice@lab.fr"), ["Alice"]);
        assert_eq!(marked(&hits, TAGS, "alice"), Vec::<String>::new());
        assert_eq!(marked(&hits, TAGS, "shock"), ["shock"]);
        assert_eq!(
            marked(&hits, TAGS, "shocks"),
            Vec::<String>::new(),
            "a tag is exact"
        );
        assert!(hits.found(STATUS, "reviewed"));
        assert!(hits.found("#spacecraft", "MMS1"));
    }

    #[test]
    fn what_a_search_excludes_is_not_marked() {
        let hits = hits("shock NOT tag:wave");
        assert!(hits.found(TAGS, "shock"));
        assert!(!hits.found(TAGS, "wave"));
    }

    #[test]
    fn nothing_is_marked_without_a_readable_search() {
        assert!(hits("").is_empty());
        assert!(hits("author:(").is_empty());
        assert!(hits("confidence:>0.5").is_empty());
    }

    fn found(hits: &Hits, text: &str, kind: Found) -> Vec<String> {
        hits.runs("text", text)
            .into_iter()
            .filter(|(_, found)| *found == kind)
            .map(|(run, _)| run.to_owned())
            .collect()
    }

    #[test]
    fn a_catalogue_search_marks_the_names_its_acronyms_stand_for_apart() {
        let hits = Hits::words("SIR");
        let text = "SIR list, CIRs and stream interaction regions; Corotating Interaction Region";
        assert_eq!(found(&hits, text, Found::Exact), ["SIR"]);
        assert_eq!(
            found(&hits, text, Found::Related),
            [
                "CIRs",
                "stream interaction regions",
                "Corotating Interaction Region"
            ]
        );
    }

    #[test]
    fn a_word_the_query_holds_is_marked_exact_and_not_related() {
        let hits = Hits::words("sir");
        assert_eq!(found(&hits, "sir and Sir", Found::Exact), ["sir", "Sir"]);
        assert_eq!(found(&hits, "SIRCAT", Found::Exact), ["SIR"]);
        assert!(found(&hits, "sir SIRCAT", Found::Related).is_empty());
    }

    #[test]
    fn words_are_cut_where_the_search_cuts_them_at_an_underscore_too() {
        let hits = Hits::words("sir");
        assert_eq!(found(&hits, "Jian_SIR_list", Found::Exact), ["SIR"]);
        assert_eq!(found(&hits, "Jian_CIR_list", Found::Related), ["CIR"]);
        assert!(found(&hits, "desire", Found::Exact).is_empty());
    }

    #[test]
    fn a_related_name_is_marked_whole_words_only() {
        let hits = Hits::words("sir");
        assert!(found(&hits, "circle, CIRA", Found::Related).is_empty());
    }

    #[test]
    fn catalogue_search_words_mark_where_a_word_begins() {
        let hits = Hits::words("recon solar");
        assert_eq!(
            marked(&hits, "name", "Reconnection exhausts, Solar Orbiter"),
            ["Recon", "Solar"]
        );
        assert_eq!(marked(&hits, "name", "unreconciled"), Vec::<String>::new());
    }
}
