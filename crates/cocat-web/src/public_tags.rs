//! The tags of the public catalogues, as chips above the index. A chip writes `tag:"name"`
//! into the search, then `-tag:"name"` to leave its catalogues out, then nothing: the search
//! text holds the whole filter, to copy or send. Tags of one kind widen the list (Mercury or
//! Venus); kinds narrow it (Mercury and bow shocks).

use serde::Deserialize;

use crate::public::PublicCatalogue;

/// A tag of a public catalogue, as `GET /api/public` gives it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Tag {
    pub kind: String,
    pub name: String,
}

/// The kinds, in the order the chips show them, and their labels.
pub const KINDS: [(&str, &str); 4] = [
    ("collection", "Collection"),
    ("phenomenon", "Phenomenon"),
    ("observer", "Observer"),
    ("tag", "Tags"),
];

/// A tag the search names, and whether it leaves its catalogues out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub name: String,
    pub excluded: bool,
}

/// What a chip shows: picked, left out, or neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Off,
    On,
    Out,
}

/// One kind's chips, the most used first, with how many catalogues of the scope carry each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub label: &'static str,
    pub chips: Vec<(String, usize, State)>,
}

const PREFIX: &str = "tag:";

/// The tags `search` names, and the rest of it: the words the ranking reads.
pub fn picks(search: &str) -> (Vec<Pick>, String) {
    let mut picks = Vec::new();
    let mut rest = Vec::new();
    let mut text = search.trim_start();
    while !text.is_empty() {
        let (excluded, after) = match text.strip_prefix('-') {
            Some(after) if after.starts_with(PREFIX) => (true, after),
            _ => (false, text),
        };
        let (token, remaining) = match after.strip_prefix(PREFIX) {
            Some(value) => match value.strip_prefix('"') {
                Some(quoted) => match quoted.split_once('"') {
                    Some((name, remaining)) => (Some(name), remaining),
                    None => (Some(quoted), ""),
                },
                None => {
                    let end = value.find(char::is_whitespace).unwrap_or(value.len());
                    (Some(&value[..end]), &value[end..])
                }
            },
            None => {
                let end = text.find(char::is_whitespace).unwrap_or(text.len());
                rest.push(&text[..end]);
                (None, &text[end..])
            }
        };
        if let Some(name) = token.filter(|name| !name.is_empty()) {
            picks.push(Pick {
                name: name.to_owned(),
                excluded,
            });
        }
        text = remaining.trim_start();
    }
    (picks, rest.join(" "))
}

/// The catalogues the picks keep: none of the left-out tags, and for each kind picked, one
/// of its picked tags at least.
pub fn kept<'a>(all: &'a [PublicCatalogue], picks: &[Pick]) -> Vec<&'a PublicCatalogue> {
    let kind_of = |name: &str| {
        all.iter()
            .flat_map(|catalogue| &catalogue.tags)
            .find(|tag| tag.name == name)
            .map(|tag| tag.kind.clone())
    };
    let wanted: Vec<(Option<String>, &str)> = picks
        .iter()
        .filter(|pick| !pick.excluded)
        .map(|pick| (kind_of(&pick.name), pick.name.as_str()))
        .collect();
    let carries =
        |catalogue: &PublicCatalogue, name: &str| catalogue.tags.iter().any(|tag| tag.name == name);
    all.iter()
        .filter(|catalogue| {
            let left_out = picks
                .iter()
                .any(|pick| pick.excluded && carries(catalogue, &pick.name));
            let every_kind = wanted.iter().all(|(kind, _)| {
                wanted
                    .iter()
                    .filter(|(other, _)| other == kind)
                    .any(|(_, name)| carries(catalogue, name))
            });
            !left_out && every_kind
        })
        .collect()
}

/// The search after a click on the chip `name`: picked, then left out, then gone.
pub fn toggle(search: &str, name: &str) -> String {
    let (picks, rest) = picks(search);
    let state = state_of(&picks, name);
    let mut picks: Vec<Pick> = picks.into_iter().filter(|pick| pick.name != name).collect();
    match state {
        State::Off => picks.push(Pick {
            name: name.to_owned(),
            excluded: false,
        }),
        State::On => picks.push(Pick {
            name: name.to_owned(),
            excluded: true,
        }),
        State::Out => {}
    }
    let written = picks.iter().map(written);
    written
        .chain((!rest.is_empty()).then_some(rest))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The chips for the catalogues in scope, by kind; a picked tag stays though none carry it.
pub fn groups(scope: &[PublicCatalogue], search: &str) -> Vec<Group> {
    let (picks, _) = picks(search);
    KINDS
        .iter()
        .map(|(kind, label)| {
            let mut counted: Vec<(String, usize)> = Vec::new();
            for tag in scope.iter().flat_map(|catalogue| &catalogue.tags) {
                if tag.kind != *kind {
                    continue;
                }
                match counted.iter_mut().find(|(name, _)| *name == tag.name) {
                    Some((_, count)) => *count += 1,
                    None => counted.push((tag.name.clone(), 1)),
                }
            }
            counted.sort_by(|(a, left), (b, right)| right.cmp(left).then_with(|| a.cmp(b)));
            Group {
                label,
                chips: counted
                    .into_iter()
                    .map(|(name, count)| {
                        let state = state_of(&picks, &name);
                        (name, count, state)
                    })
                    .collect(),
            }
        })
        .filter(|group| !group.chips.is_empty())
        .collect()
}

fn state_of(picks: &[Pick], name: &str) -> State {
    match picks.iter().find(|pick| pick.name == name) {
        None => State::Off,
        Some(pick) if pick.excluded => State::Out,
        Some(_) => State::On,
    }
}

fn written(pick: &Pick) -> String {
    let sign = if pick.excluded { "-" } else { "" };
    match pick.name.contains(char::is_whitespace) {
        true => format!("{sign}{PREFIX}\"{}\"", pick.name),
        false => format!("{sign}{PREFIX}{}", pick.name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::public::tests::entry;

    fn tagged(name: &str, tags: &[(&str, &str)]) -> PublicCatalogue {
        PublicCatalogue {
            tags: tags
                .iter()
                .map(|(kind, name)| Tag {
                    kind: (*kind).into(),
                    name: (*name).into(),
                })
                .collect(),
            ..entry(name, Some("Literature"), None)
        }
    }

    fn shelf() -> Vec<PublicCatalogue> {
        vec![
            tagged(
                "Mercury shocks",
                &[("observer", "Mercury"), ("phenomenon", "Bow shocks")],
            ),
            tagged(
                "Mercury FTEs",
                &[("observer", "Mercury"), ("phenomenon", "Flux ropes")],
            ),
            tagged(
                "Venus shocks",
                &[("observer", "Venus"), ("phenomenon", "Bow shocks")],
            ),
            tagged(
                "Earth shocks",
                &[("observer", "Earth"), ("phenomenon", "Bow shocks")],
            ),
        ]
    }

    fn names(kept: &[&PublicCatalogue]) -> Vec<String> {
        kept.iter()
            .map(|catalogue| catalogue.name.clone())
            .collect()
    }

    #[test]
    fn a_search_names_its_tags_apart_from_its_words() {
        let (picks, rest) = picks(r#"shock tag:Mercury -tag:"Bow shocks" crossings"#);
        assert_eq!(
            picks,
            [
                Pick {
                    name: "Mercury".into(),
                    excluded: false
                },
                Pick {
                    name: "Bow shocks".into(),
                    excluded: true
                },
            ]
        );
        assert_eq!(rest, "shock crossings");
    }

    #[test]
    fn kinds_narrow_and_tags_of_one_kind_widen() {
        let all = shelf();
        let (mercury_or_venus, _) = picks("tag:Mercury tag:Venus");
        assert_eq!(
            names(&kept(&all, &mercury_or_venus)),
            ["Mercury shocks", "Mercury FTEs", "Venus shocks"]
        );
        let (shocks_at_mercury, _) = picks(r#"tag:Mercury tag:"Bow shocks""#);
        assert_eq!(names(&kept(&all, &shocks_at_mercury)), ["Mercury shocks"]);
        let (shocks_not_earth, _) = picks(r#"tag:"Bow shocks" -tag:Earth"#);
        assert_eq!(
            names(&kept(&all, &shocks_not_earth)),
            ["Mercury shocks", "Venus shocks"]
        );
    }

    #[test]
    fn the_index_keeps_what_the_tags_pick_then_ranks_the_words() {
        let shelves = crate::public::index(&shelf(), None, "tag:Mercury FTEs");
        let listed: Vec<&str> = shelves
            .iter()
            .flat_map(|shelf| &shelf.catalogues)
            .map(|catalogue| catalogue.name.as_str())
            .collect();
        assert_eq!(listed, ["Mercury FTEs"]);
        let tags_only = crate::public::index(&shelf(), None, "tag:Mercury");
        assert_eq!(tags_only[0].catalogues.len(), 2);
    }

    #[test]
    fn a_chip_cycles_through_picked_left_out_and_gone() {
        let picked = toggle("shock", "Bow shocks");
        assert_eq!(picked, r#"tag:"Bow shocks" shock"#);
        let out = toggle(&picked, "Bow shocks");
        assert_eq!(out, r#"-tag:"Bow shocks" shock"#);
        assert_eq!(toggle(&out, "Bow shocks"), "shock");
        assert_eq!(toggle("", "Mercury"), "tag:Mercury");
    }

    #[test]
    fn chips_count_the_catalogues_in_scope_and_say_their_state() {
        let groups = groups(&shelf(), "-tag:Earth");
        assert_eq!(groups[0].label, "Phenomenon");
        assert_eq!(
            groups[0].chips,
            [
                ("Bow shocks".into(), 3, State::Off),
                ("Flux ropes".into(), 1, State::Off),
            ]
        );
        assert_eq!(groups[1].label, "Observer");
        assert_eq!(groups[1].chips[0], ("Mercury".into(), 2, State::Off));
        assert!(groups[1].chips.contains(&("Earth".into(), 1, State::Out)));
    }
}
