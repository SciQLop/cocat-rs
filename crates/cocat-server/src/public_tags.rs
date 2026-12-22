//! The tags the public index gives a catalogue from its folder and name: what it is about and
//! where it was observed, by the rules of `survey.sql`. They are read from that file, so the
//! survey in the browser and the index's tags never disagree.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

const SURVEY: &str = include_str!("../sql/survey.sql");

/// A tag and the kind it is: the index groups them by kind, and combines kinds with AND.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct Tag {
    /// `phenomenon`, `observer`, `collection` (the folder's first part) or `tag` (set on
    /// the catalogue).
    pub kind: &'static str,
    pub name: String,
}

impl Tag {
    fn new(kind: &'static str, name: &str) -> Self {
        Self {
            kind,
            name: name.to_owned(),
        }
    }
}

/// What `survey.sql` says: rules in rank order, the first match wins.
struct Rules {
    themes: Vec<(Regex, String)>,
    observers: Vec<(Regex, String)>,
    /// By catalogue name: a theme or an observer that replaces what the rules say.
    overrides: HashMap<String, (Option<String>, Option<String>)>,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| Rules::read(SURVEY));

/// The tags of a public catalogue: its collection, phenomenon and observer, then its own.
pub fn tags(folder: Option<&str>, name: &str, own: &[String]) -> Vec<Tag> {
    let rules = &*RULES;
    let folder = folder.unwrap_or("");
    let (theme, observer) = rules.overrides.get(name).cloned().unwrap_or_default();
    let theme = theme.or_else(|| rules.theme(folder, name));
    let observer = observer.or_else(|| rules.observer(folder, name));
    let collection = folder.split('/').next().filter(|root| !root.is_empty());
    let named = [
        ("collection", collection.map(str::to_owned)),
        ("phenomenon", theme),
        ("observer", observer),
    ];
    let mut tags: Vec<Tag> = named
        .into_iter()
        .filter_map(|(kind, name)| Some(Tag::new(kind, &name?)))
        .collect();
    tags.extend(own.iter().map(|tag| Tag::new("tag", tag)));
    tags
}

impl Rules {
    fn read(sql: &str) -> Self {
        let rules = |table: &str| -> Vec<(Regex, String)> {
            let mut rows = values(sql, table);
            rows.sort_by_key(|row| row[0].as_deref().and_then(|rank| rank.parse::<u32>().ok()));
            rows.into_iter()
                .filter_map(|row| {
                    let pattern = Regex::new(row[1].as_deref()?).ok()?;
                    Some((pattern, row[2].clone()?))
                })
                .collect()
        };
        let overrides = values(sql, "overrides")
            .into_iter()
            .filter_map(|row| Some((row[0].clone()?, (row[1].clone(), row[2].clone()))))
            .collect();
        Self {
            themes: rules("theme_rules"),
            observers: rules("observer_rules"),
            overrides,
        }
    }

    /// `theme_of(folder, name)`; "Other" says nothing, so it is no tag.
    fn theme(&self, folder: &str, name: &str) -> Option<String> {
        first(&self.themes, &format!("{folder} / {name}").to_lowercase())
    }

    /// `observer_of(folder, name)`; "Unknown" is no tag.
    fn observer(&self, folder: &str, name: &str) -> Option<String> {
        let name = name.to_lowercase();
        if folder.contains("ARRCAT") {
            return first(&self.observers, &name.replace("earth l1", "l1"));
        }
        first(&self.observers, &name).or_else(|| first(&self.observers, &folder.to_lowercase()))
    }
}

fn first(rules: &[(Regex, String)], text: &str) -> Option<String> {
    rules
        .iter()
        .find(|(pattern, _)| pattern.is_match(text))
        .map(|(_, value)| value.clone())
}

/// The rows of `CREATE OR REPLACE TABLE <table> AS SELECT ... FROM (VALUES (...), ...)`:
/// each literal as text, `NULL` as none.
fn values(sql: &str, table: &str) -> Vec<Vec<Option<String>>> {
    let start = format!("CREATE OR REPLACE TABLE {table} AS");
    let Some(body) = sql
        .split_once(&start)
        .and_then(|(_, rest)| rest.split_once("(VALUES"))
        .and_then(|(_, rest)| rest.split_once(") AS rows("))
        .map(|(values, _)| values)
    else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let mut row: Vec<Option<String>> = Vec::new();
    let mut chars = body.chars().peekable();
    let mut bare = String::new();
    let end_bare = |bare: &mut String, row: &mut Vec<Option<String>>| {
        let word = bare.trim();
        if !word.is_empty() {
            row.push((word != "NULL").then(|| word.to_owned()));
        }
        bare.clear();
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let mut text = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\'' if chars.peek() == Some(&'\'') => {
                            chars.next();
                            text.push('\'');
                        }
                        '\'' => break,
                        _ => text.push(c),
                    }
                }
                row.push(Some(text));
            }
            '(' => row.clear(),
            ',' => end_bare(&mut bare, &mut row),
            ')' => {
                end_bare(&mut bare, &mut row);
                rows.push(std::mem::take(&mut row));
            }
            _ => bare.push(c),
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(tags: &[Tag], kind: &str) -> Option<String> {
        tags.iter()
            .find(|tag| tag.kind == kind)
            .map(|tag| tag.name.clone())
    }

    #[test]
    fn every_rule_of_the_survey_reads() {
        let rules = Rules::read(SURVEY);
        assert_eq!(rules.themes.len(), 55);
        assert_eq!(rules.observers.len(), 33);
        assert_eq!(rules.overrides.len(), 12);
        let quoted =
            "Stream interaction regions at L1 matching PSP's, 2018-2019 (Allen et al. 2021)";
        assert_eq!(
            rules.overrides[quoted],
            (None, Some("L1 (near-Earth solar wind)".to_owned()))
        );
    }

    #[test]
    fn a_catalogue_is_tagged_by_its_collection_phenomenon_and_observer() {
        let tags = tags(
            Some("Literature/Earth"),
            "Refined magnetopause crossings, THEMIS and Cluster 2003-2022 (Klingenstein et al. 2026)",
            &["curated".to_owned()],
        );
        assert_eq!(named(&tags, "collection").as_deref(), Some("Literature"));
        assert_eq!(named(&tags, "phenomenon").as_deref(), Some("Magnetopauses"));
        assert_eq!(
            named(&tags, "observer").as_deref(),
            Some("Earth (magnetosphere)")
        );
        assert_eq!(named(&tags, "tag").as_deref(), Some("curated"));
    }

    #[test]
    fn the_folder_tells_the_observer_when_the_name_does_not() {
        let tags = tags(
            Some("Literature/Upstream structures (TUMS)/Mercury"),
            "Foreshock bubbles at Mercury",
            &[],
        );
        assert_eq!(named(&tags, "observer").as_deref(), Some("Mercury"));
        assert_eq!(
            named(&tags, "phenomenon").as_deref(),
            Some("Foreshock transients")
        );
    }

    #[test]
    fn a_word_that_holds_another_does_not_mislead() {
        let storms = tags(
            Some("Literature/Earth"),
            "Geomagnetic storms, September 2012 to July 2019 (Remya et al. 2023)",
            &[],
        );
        assert_eq!(
            named(&storms, "phenomenon").as_deref(),
            Some("Geomagnetic activity")
        );
        let bursts = tags(
            Some("Literature/Sun"),
            "Solar radio bursts seen by the e-CALLISTO network, 2020-2026",
            &[],
        );
        assert_eq!(
            named(&bursts, "observer").as_deref(),
            Some("Sun (remote sensing)")
        );
    }

    #[test]
    fn a_catalogue_the_rules_miss_gets_no_tag_for_it() {
        let tags = tags(None, "Something new", &[]);
        assert_eq!(tags, []);
    }

    #[test]
    fn an_override_wins() {
        let tags = tags(Some("AMDA/WIND"), "WAVES type II bursts", &[]);
        assert_eq!(
            named(&tags, "observer").as_deref(),
            Some("Sun (remote sensing)")
        );
        assert_eq!(named(&tags, "phenomenon").as_deref(), Some("Radio bursts"));
    }
}
