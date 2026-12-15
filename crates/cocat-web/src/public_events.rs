//! A search of every public catalogue, answered by the server (`GET /api/public/events`): the
//! rows it gives the table, and the names `catalogue:` takes in it.

use std::collections::BTreeMap;

use cocat_core::model::EventRecord;
use cocat_core::query::search_box::merged_values;
use serde::Deserialize;

use crate::public::PublicCatalogue;
use crate::rows::{Row, public_row};

/// The most events a search shows; the heading says when there are more.
pub const LIMIT: usize = 10_000;

/// The server's answer.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Found {
    pub events: Vec<PublicEvent>,
    pub total: usize,
    /// How many public catalogues the server left out: their index is still being written.
    #[serde(default)]
    pub indexing: usize,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PublicEvent {
    /// The id of the public catalogue holding it.
    pub catalogue: String,
    pub event: EventRecord,
}

/// The search's URL under `api`.
pub fn url(api: &str, query: &str) -> Option<String> {
    let mut url = url::Url::parse(&crate::projects::api_url(api, &["public", "events"])?).ok()?;
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("limit", &LIMIT.to_string());
    Some(url.into())
}

/// The (id, name) of each public catalogue, as a search names them.
pub fn names(public: &[PublicCatalogue]) -> Vec<(String, String)> {
    public
        .iter()
        .map(|catalogue| (catalogue.id.clone(), catalogue.name.clone()))
        .collect()
}

/// Every attribute key the public catalogues' events carry, sorted; `None` unless the server
/// sent each catalogue's, and then a search of them refuses no name for not being one.
pub fn attributes(public: &[PublicCatalogue]) -> Option<Vec<String>> {
    let keys: Option<Vec<&Vec<String>>> = public
        .iter()
        .map(|catalogue| catalogue.attributes.as_ref())
        .collect();
    let keys: std::collections::BTreeSet<&String> = keys?.into_iter().flatten().collect();
    Some(keys.into_iter().cloned().collect())
}

/// The values of the public catalogues' text attributes, each once, for the completions.
pub fn attribute_values(public: &[PublicCatalogue]) -> BTreeMap<String, Vec<String>> {
    merged_values(
        public
            .iter()
            .filter_map(|catalogue| catalogue.attribute_values.as_ref()),
    )
}

/// The search for the events that touch `period`, a year, a month or a day (`2015`,
/// `2015-03`, `2015-03-17`); `None` for anything else.
pub fn touching(period: &str) -> Option<String> {
    let period = period.trim();
    let widths: Vec<usize> = period.split('-').map(str::len).collect();
    let digits = period.chars().all(|c| c.is_ascii_digit() || c == '-');
    let dated = matches!(widths.as_slice(), [4] | [4, 2] | [4, 2, 2]);
    (digits && dated).then(|| format!("start:<={period} stop:>={period}"))
}

/// How many of the events found each public catalogue holds, by id.
pub fn per_catalogue(found: &Found) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for found in &found.events {
        *counts.entry(found.catalogue.clone()).or_default() += 1;
    }
    counts
}

/// The table's rows, each naming its catalogue (by id when the index does not list it).
pub fn rows(found: Found, public: &[PublicCatalogue]) -> Vec<Row> {
    let name = |id: &str| {
        public
            .iter()
            .find(|catalogue| catalogue.id == id)
            .map_or_else(|| id.to_owned(), |catalogue| catalogue.name.clone())
    };
    found
        .events
        .into_iter()
        .map(|found| {
            let catalogue = name(&found.catalogue);
            public_row(found.event, catalogue)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use cocat_core::role::Role;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_year_month_or_day_asks_for_the_events_touching_it() {
        assert_eq!(
            touching(" 2015-03-17 ").as_deref(),
            Some("start:<=2015-03-17 stop:>=2015-03-17")
        );
        assert_eq!(
            touching("2015").as_deref(),
            Some("start:<=2015 stop:>=2015")
        );
        assert_eq!(touching("2015-3"), None);
        assert_eq!(touching("March 2015"), None);
        assert_eq!(touching(""), None);
    }

    #[test]
    fn the_events_found_are_counted_by_catalogue() {
        let at = cocat_core::time::Timestamp::parse("2015-03-17T00:00:00Z").unwrap();
        let event = |catalogue: &str, uuid: &str| PublicEvent {
            catalogue: catalogue.into(),
            event: EventRecord::new(uuid, at, at),
        };
        let found = Found {
            events: vec![event("a", "1"), event("b", "2"), event("a", "3")],
            total: 3,
            indexing: 0,
        };
        assert_eq!(
            per_catalogue(&found),
            BTreeMap::from([("a".to_owned(), 2), ("b".to_owned(), 1)])
        );
    }

    fn donki() -> PublicCatalogue {
        PublicCatalogue {
            id: "public.donki.cme".into(),
            name: "DONKI CMEs".into(),
            folder: None,
            source: None,
            description: None,
            role: Role::Viewer,
            changed: None,
            count: None,
            attributes: None,
            attribute_values: None,
            first: None,
            last: None,
            tags: Vec::new(),
            relay: None,
        }
    }

    #[test]
    fn the_attribute_keys_are_known_only_when_every_catalogue_sent_its_own() {
        let with = |keys: &[&str]| PublicCatalogue {
            attributes: Some(keys.iter().map(|key| (*key).to_owned()).collect()),
            ..donki()
        };
        assert_eq!(
            attributes(&[with(&["speed", "width"]), with(&["speed", "mass"])]),
            Some(vec!["mass".into(), "speed".into(), "width".into()])
        );
        assert_eq!(attributes(&[with(&["speed"]), donki()]), None);
    }

    #[test]
    fn the_search_goes_to_the_server_escaped() {
        assert_eq!(
            url("https://host/cocat/api", "tag:shock \"bow shock\"").as_deref(),
            Some("https://host/cocat/api/public/events?q=tag%3Ashock+%22bow+shock%22&limit=10000")
        );
    }

    #[test]
    fn each_row_names_its_public_catalogue() {
        let found: Found = serde_json::from_value(json!({
            "total": 2,
            "events": [
                {"catalogue": "public.donki.cme", "event": {"uuid": "a",
                 "start": "2020-01-01T00:00:00Z", "stop": "2020-01-01T01:00:00Z",
                 "tags": ["cme"], "attributes": {"speed": 900}}},
                {"catalogue": "public.gone", "event": {"uuid": "b",
                 "start": "2020-01-02T00:00:00Z", "stop": "2020-01-02T00:00:00Z"}},
            ],
        }))
        .unwrap();
        let rows = rows(found, &[donki()]);
        assert_eq!(rows[0].catalogue.as_deref(), Some("DONKI CMEs"));
        assert_eq!(rows[0].tags, ["cme"]);
        assert_eq!(rows[0].attributes["speed"], 900);
        assert_eq!(rows[0].stop - rows[0].start, 3_600_000_000_000);
        assert_eq!(rows[1].catalogue.as_deref(), Some("public.gone"));
    }
}
