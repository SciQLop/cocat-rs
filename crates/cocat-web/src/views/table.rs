//! The event table. Only the rows in view, and a few beyond, are in the page: the rest
//! are two spacers, so a catalogue of any size scrolls at the same cost.

use std::collections::HashMap;

use leptos::html::Div;
use leptos::prelude::*;

use crate::format::{duration_text, person_text, time_text, value_text};
use crate::hits::{AUTHOR, Found, Hits, START, STATUS, TAGS};
use crate::layout::{Span, reveal, tags_that_fit, window};
use crate::presence::{Peer, editing};
use crate::preview::sort_hint;
use crate::rows::{Row, SortKey, alike, fixed_columns, left_out, stepped};
use crate::state::Room;
use crate::views::catalogue::Members;
use crate::views::unseen::Unseen;

/// Every row's height in pixels; the stylesheet sets the same.
const ROW: f64 = 40.0;
/// Each attribute column's width; the stylesheet sets the same.
const ATTRIBUTE_WIDTH: f64 = 130.0;
/// The tag cell's inner width: `.w-tags` less the cell's padding.
const TAGS_WIDTH: f64 = 162.0;

/// A fixed column's header, its `<col>` class and its width in pixels; the stylesheet sets
/// the same widths, and the author column takes whatever room is left past its 100 px.
fn fixed(key: &SortKey) -> (&'static str, &'static str, f64) {
    match key {
        SortKey::Start => ("Start", "w-start", 220.0),
        SortKey::Duration => ("Duration", "w-duration", 110.0),
        SortKey::Catalogue => ("Catalogue", "w-catalogue", 220.0),
        SortKey::Gap => ("Gap", "w-duration", 110.0),
        SortKey::Tags => ("Tags", "w-tags", 190.0),
        SortKey::Confidence => ("Confidence", "w-confidence", 130.0),
        SortKey::Status => ("Status", "w-status", 120.0),
        _ => ("Author", "w-author", 100.0),
    }
}

#[component]
pub fn Table(
    members: Members,
    order: Memo<Vec<usize>>,
    sorting: RwSignal<(SortKey, bool)>,
    columns: Memo<Vec<String>>,
    selected: RwSignal<Option<Row>>,
    empty: Signal<&'static str>,
    /// A link under the empty text, when the page has somewhere to send the visitor.
    #[prop(optional)]
    empty_link: Option<Signal<Option<(&'static str, String)>>>,
    /// Where the table is scrolled to; the table opens there.
    scroll_top: RwSignal<f64>,
    /// The preview cannot sort yet.
    #[prop(default = true)]
    sortable: bool,
    /// Told where the view ends, as a position in `order`.
    #[prop(optional)]
    view_end: Option<RwSignal<usize>>,
    /// What the search found, marked in the cells.
    #[prop(optional, into)]
    hits: Option<Signal<Hits>>,
) -> impl IntoView {
    let peers = expect_context::<Room>().peers;
    let editors = Memo::new(move |_| peers.with(|peers| editing(peers)));
    let scroller = NodeRef::<Div>::new();
    let viewport = RwSignal::new(ROW * 16.0);
    let measure = move || {
        if let Some(scroller) = scroller.get() {
            scroll_top.set(f64::from(scroller.scroll_top()));
            viewport.set(f64::from(scroller.client_height()));
        }
    };
    let opening_at = scroll_top.get_untracked();
    Effect::new(move |_| {
        if let Some(scroller) = scroller.get() {
            scroller.set_scroll_top(opening_at as i32);
        }
        measure();
    });
    let range =
        Memo::new(move |_| window(scroll_top.get(), viewport.get(), ROW, order.with(Vec::len)));
    follow_keys(members, order, selected, move |position| {
        if let Some(scroller) = scroller.get_untracked() {
            scroll_to_row(&scroller, position);
            measure();
        }
    });
    if let Some(view_end) = view_end {
        Effect::new(move |_| view_end.set(range.get().end));
    }
    let keys = Memo::new(move |_| {
        let sorted = sorting.with(|(key, _)| key.clone());
        members.with(|members| match members {
            Ok(rows) => order.with(|order| fixed_columns(rows, order, &sorted)),
            Err(_) => fixed_columns(&[], &[], &sorted),
        })
    });
    let body = move || {
        let range = range.get();
        let keys = keys.get();
        let total = order.with(Vec::len);
        let columns = columns.get();
        let none = Hits::default();
        let rows = members.with(|members| {
            let Ok(rows) = members else {
                return Vec::new();
            };
            let shown = |hits: &Hits| {
                order.with(|order| {
                    order[range.clone()]
                        .iter()
                        .map(|&index| row(&rows[index], &keys, &columns, selected, editors, hits))
                        .collect::<Vec<_>>()
                })
            };
            match hits {
                Some(hits) => hits.with(shown),
                None => shown(&none),
            }
        });
        view! {
            <tr class="spacer" style=format!("height: {}px", range.start as f64 * ROW)></tr>
            {rows}
            <tr class="spacer" style=format!("height: {}px", (total - range.end) as f64 * ROW)></tr>
        }
    };
    let none_shown = move || order.with(Vec::is_empty);
    view! {
        <div class="table-scroll" node_ref=scroller on:scroll=move |_| measure()>
            {move || columns_note(keys.get(), members, order).map(|note| view! { <p class="quiet columns-note">{note}</p> })}
            <table class="events" style=move || {
                let fixed_width: f64 = keys.with(|keys| keys.iter().map(|key| fixed(key).2).sum());
                let width = fixed_width + ATTRIBUTE_WIDTH * columns.with(Vec::len) as f64;
                format!("min-width: {width}px")
            }>
                <colgroup>
                    {move || {
                        // The last column takes the room left over, as the author column does.
                        let keys = keys.get();
                        let last = (keys.len() - 1, columns.with(Vec::is_empty));
                        keys.iter().enumerate().map(|(index, key)| {
                            let class = if last == (index, true) { "" } else { fixed(key).1 };
                            view! { <col class=class/> }
                        }).collect_view()
                    }}
                    {move || columns.get().into_iter().map(|_| view! { <col class="w-attribute"/> }).collect_view()}
                </colgroup>
                <thead>
                    <tr>
                        {move || keys.get().into_iter().map(|key| header(fixed(&key).0, key, sorting, sortable)).collect_view()}
                        {move || columns.get().into_iter().map(|key| {
                            header_owned(key.clone(), SortKey::Attribute(key), sorting, sortable)
                        }).collect_view()}
                    </tr>
                </thead>
                <tbody>{body}</tbody>
            </table>
            <Show when=none_shown>
                <p class="quiet empty">{empty}</p>
                {move || empty_link.and_then(|link| link.get()).map(|(label, href)| view! {
                    <p class="empty-link"><a class="button" href=href>{label}</a></p>
                })}
            </Show>
        </div>
    }
}

/// The line above the table: the fixed columns it left out, empty or alike everywhere.
fn columns_note(keys: Vec<SortKey>, members: Members, order: Memo<Vec<usize>>) -> Option<String> {
    let alike = members.with(|members| {
        members
            .as_ref()
            .ok()
            .and_then(|rows| order.with(|order| alike(rows, order, &keys)))
    });
    let notes: Vec<String> = [left_out(&keys), alike].into_iter().flatten().collect();
    (!notes.is_empty()).then(|| notes.join(" "))
}

fn header(
    label: &'static str,
    key: SortKey,
    sorting: RwSignal<(SortKey, bool)>,
    sortable: bool,
) -> impl IntoView {
    header_owned(label.to_owned(), key, sorting, sortable)
}

fn header_owned(
    label: String,
    key: SortKey,
    sorting: RwSignal<(SortKey, bool)>,
    sortable: bool,
) -> impl IntoView {
    let sorted_by = {
        let key = key.clone();
        move || {
            sorting.with(
                |(current, descending)| match (current == &key, descending) {
                    (false, _) => "none",
                    (true, false) => "ascending",
                    (true, true) => "descending",
                },
            )
        }
    };
    let pick = move |_| {
        sorting.update(|(current, descending)| {
            *descending = *current == key && !*descending;
            *current = key.clone();
        });
    };
    view! {
        <th scope="col" aria-sort=sorted_by title=sort_hint(sortable)>
            <button type="button" on:click=pick disabled=!sortable>{label}</button>
        </th>
    }
}

fn row(
    row: &Row,
    keys: &[SortKey],
    columns: &[String],
    selected: RwSignal<Option<Row>>,
    editors: Memo<HashMap<String, Peer>>,
    hits: &Hits,
) -> impl IntoView + use<> {
    let editor = {
        let uuid = row.uuid.clone();
        move || {
            let uuid = uuid.as_deref()?;
            editors.with(|editors| editors.get(uuid).cloned())
        }
    };
    let editor = Memo::new(move |_| editor());
    let unseen = use_context::<Unseen>();
    let changed = {
        let uuid = row.uuid.clone();
        Memo::new(move |_| unseen.is_some_and(|unseen| unseen.has(uuid.as_deref())))
    };
    let title = move || match editor.get() {
        Some(peer) => Some(format!("{} is editing this event", peer.email)),
        None => changed
            .get()
            .then(|| "Changed by others since your last visit".to_owned()),
    };
    let is_selected = {
        let key = (row.uuid.clone(), row.start, row.stop);
        move || {
            selected.with(|selected| {
                selected
                    .as_ref()
                    .is_some_and(|row| (row.uuid.clone(), row.start, row.stop) == key)
            })
        }
    };
    let picked = row.clone();
    let attributes = columns
        .iter()
        .map(|key| {
            let text = row.attributes.get(key).map(value_text).unwrap_or_default();
            view! { <td class="text" title=text.clone()>{marked(hits, &format!("#{key}"), &text)}</td> }
        })
        .collect_view();
    view! {
        <tr class="row" aria-selected=move || is_selected().to_string()
            class:peer=move || editor.with(Option::is_some)
            style=move || editor.with(|peer| peer.as_ref().map(|peer| format!("--peer: {}", peer.color)))
            class:unseen=changed
            title=title
            on:click=move |_| selected.set(Some(picked.clone()))>
            {keys.iter().map(|key| cell(row, key, hits)).collect_view()}
            {attributes}
        </tr>
    }
}

fn cell(row: &Row, key: &SortKey, hits: &Hits) -> AnyView {
    match key {
        SortKey::Start => view! {
            <td class="mono">
                {marked(hits, START, &time_text(row.start))}
                {row.commented.then(comment_mark)}
                {messages_mark(row.uuid.clone())}
            </td>
        }
        .into_any(),
        SortKey::Duration => {
            view! { <td class="mono">{duration_text(row.stop - row.start)}</td> }.into_any()
        }
        SortKey::Tags => view! { <td class="text">{tags(row, hits)}</td> }.into_any(),
        SortKey::Catalogue => {
            let name = row.catalogue.clone().unwrap_or_default();
            // Unmarked: a search's words never match the catalogue's name.
            view! { <td class="text" title=name.clone()>{name.clone()}</td> }.into_any()
        }
        SortKey::Gap => {
            let gap = row.gap.map(duration_text).unwrap_or_default();
            view! { <td class="mono">{gap}</td> }.into_any()
        }
        SortKey::Confidence => view! { <td>{confidence(row.confidence)}</td> }.into_any(),
        SortKey::Status => view! { <td>{status(row, hits)}</td> }.into_any(),
        _ => {
            let author = row
                .author
                .as_deref()
                .map(person_text)
                .unwrap_or_default()
                .to_owned();
            let author = marked(hits, AUTHOR, &author);
            view! { <td class="text quiet-cell" title=row.author.clone()>{author}</td> }.into_any()
        }
    }
}

/// Down or j picks the next row, Up or k the one before, while nobody types in a field:
/// the panel follows, and the table scrolls to keep the row in view.
fn follow_keys(
    members: Members,
    order: Memo<Vec<usize>>,
    selected: RwSignal<Option<Row>>,
    shown_at: impl Fn(usize) + 'static,
) {
    let listener = window_event_listener(leptos::ev::keydown, move |event| {
        let forward = match event.key().as_str() {
            "ArrowDown" | "j" => true,
            "ArrowUp" | "k" => false,
            _ => return,
        };
        let modified = event.ctrl_key() || event.meta_key() || event.alt_key();
        if modified || crate::views::review::typing(&event) {
            return;
        }
        let picked = untrack(|| {
            members.with(|members| {
                let rows = members.ok()?;
                order.with(|order| {
                    let at = selected
                        .with_untracked(|picked| stepped(rows, order, picked.as_ref(), forward))?;
                    Some((at, rows[order[at]].clone()))
                })
            })
        });
        if let Some((position, row)) = picked {
            event.prevent_default();
            selected.set(Some(row));
            shown_at(position);
        }
    });
    on_cleanup(move || listener.remove());
}

/// Scrolls the table so the row at `position` shows below the sticky headings. The rows
/// start at the first spacer, all [`ROW`] pixels high, drawn or not.
fn scroll_to_row(scroller: &web_sys::HtmlDivElement, position: usize) {
    let top = |element: &web_sys::Element| element.get_bounding_client_rect().top();
    let height = |selector: &str| {
        scroller
            .query_selector(selector)
            .ok()
            .flatten()
            .map(|found| found.get_bounding_client_rect().height())
    };
    let Some(first) = scroller.query_selector("tr.spacer").ok().flatten() else {
        return;
    };
    let headings = height("thead").unwrap_or(ROW);
    let list = Span {
        top: top(scroller) + headings,
        height: f64::from(scroller.client_height()) - headings,
    };
    let item = Span {
        top: top(&first) + position as f64 * ROW,
        height: ROW,
    };
    if let Some(to) = reveal(f64::from(scroller.scroll_top()), list, item) {
        scroller.set_scroll_top(to as i32);
    }
}

/// What a related mark says on hover.
pub const RELATED_TIP: &str = "Related to your search: same acronym";

/// `text` with what the search found in it, in the column of `field`, inside `<mark>`; a
/// name found through the search's acronyms in a `<mark>` of its own colour.
/// A speech bubble after the start time: the event has a comment.
fn comment_mark() -> impl IntoView {
    view! {
        <svg class="comment-mark" width="13" height="13" viewBox="0 0 24 24" fill="none"
            stroke="currentColor" stroke-width="2" role="img" aria-label="Has a note">
            <title>"Has a note"</title>
            <path d="M21 12a8 8 0 0 1-11.6 7.1L4 20l1-4.6A8 8 0 1 1 21 12z"></path>
        </svg>
    }
}

/// How many messages the event has, when it has some: the server counts them.
fn messages_mark(event: Option<String>) -> impl IntoView {
    let counts = use_context::<crate::views::thread::MessageCounts>();
    move || {
        let count = counts.map_or(0, |counts| counts.of(event.as_deref()));
        let label = match count {
            1 => "1 message".to_owned(),
            count => format!("{count} messages"),
        };
        (count > 0).then(|| view! { <span class="messages-mark" title=label.clone() aria-label=label>{count}</span> })
    }
}

pub fn marked(hits: &Hits, field: &str, text: &str) -> AnyView {
    if hits.is_empty() {
        return text.to_owned().into_any();
    }
    hits.runs(field, text)
        .into_iter()
        .map(|(run, found)| match found {
            Found::Exact => view! { <mark>{run.to_owned()}</mark> }.into_any(),
            Found::Related => view! {
                <mark class="related" title=RELATED_TIP>{run.to_owned()}</mark>
            }
            .into_any(),
            Found::No => run.to_owned().into_any(),
        })
        .collect_view()
        .into_any()
}

fn tags(row: &Row, hits: &Hits) -> impl IntoView + use<> {
    if row.uuid.is_none() {
        let count = row.sources.len();
        let plural = if count == 1 { "" } else { "s" };
        return view! { <span class="quiet-cell">{format!("from {count} event{plural}")}</span> }
            .into_any();
    }
    let shown = tags_that_fit(&row.tags, TAGS_WIDTH);
    let hidden = row.tags.len() - shown;
    view! {
        <span class="tags" title=(hidden > 0).then(|| row.tags.join(", "))>
            {row.tags[..shown].iter().map(|tag| view! { <span class="tag">{marked(hits, TAGS, tag)}</span> }).collect_view()}
            {(hidden > 0).then(|| view! { <span class="tag more">{format!("+{hidden}")}</span> })}
        </span>
    }
    .into_any()
}

fn confidence(confidence: Option<f64>) -> impl IntoView + use<> {
    confidence.map(|confidence| {
        let width = format!("width: {:.0}%", confidence.clamp(0.0, 1.0) * 100.0);
        view! {
            <span class="confidence">
                <span class="meter"><span style=width></span></span>
                <span class="mono small">{format!("{confidence:.2}")}</span>
            </span>
        }
    })
}

fn status(row: &Row, hits: &Hits) -> impl IntoView + use<> {
    let name = if row.uuid.is_none() {
        "derived"
    } else {
        row.status.name()
    };
    view! { <span class=format!("badge {name}")>{marked(hits, STATUS, name)}</span> }
}
