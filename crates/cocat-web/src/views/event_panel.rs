//! The selected event: its editor for those who can write, else what it holds.

use leptos::prelude::*;

use crate::detail::{EventDetail, event_detail, range_text};
use crate::format::{duration_text, value_text};
use crate::route::Route;
use crate::rows::Row;
use crate::state::Room;
use crate::views::catalogue::OnScreen;
use crate::views::event_editor::{Editor, TrashActions};
use crate::views::history::LastChanges;
use crate::views::projects::Projects;
use crate::views::stats::Statistics;

/// What the panel shows. Built from the selection so that the editor of one event stays put
/// while the room changes around it.
#[derive(Clone, PartialEq)]
pub enum Shown {
    Nothing,
    Derived(Row),
    /// An event of a public catalogue, found by a search: not an event of the project.
    Public(Row),
    Event(String),
}

impl Shown {
    pub fn of(selected: &Option<Row>) -> Self {
        match selected {
            None => Shown::Nothing,
            Some(row) if row.catalogue.is_some() => Shown::Public(row.clone()),
            Some(row) => match &row.uuid {
                Some(uuid) => Shown::Event(uuid.clone()),
                None => Shown::Derived(row.clone()),
            },
        }
    }

    pub fn event(&self) -> Option<&str> {
        match self {
            Shown::Event(uuid) => Some(uuid),
            _ => None,
        }
    }
}

#[component]
pub fn EventPanel(
    selected: RwSignal<Option<Row>>,
    shown: Memo<Shown>,
    route: Memo<Route>,
    screen: RwSignal<Option<OnScreen>>,
) -> impl IntoView {
    let content = move || match shown.get() {
        Shown::Nothing => view! { <Statistics screen/> }.into_any(),
        Shown::Derived(row) => derived(&row).into_any(),
        Shown::Public(row) => {
            let range = (row.start, row.stop, Vec::new());
            view! {
                {public(&row)}
                <CopyRange read=Callback::new(move |()| Some(range.clone()))/>
            }
            .into_any()
        }
        Shown::Event(uuid) => {
            let room = use_context::<Room>().map(StoredValue::new_local);
            let event = uuid.clone();
            // Read when copied: the times may have been edited since the panel opened.
            let read = Callback::new(move |()| {
                let found = room?.with_value(|room| {
                    room.read_untracked(|txn| cocat_core::model::event(txn, &event))
                })?;
                let nanos =
                    |time: cocat_core::time::Timestamp| time.unix_nanos().unwrap_or_default();
                Some((nanos(found.start), nanos(found.stop), found.products))
            });
            view! {
                <Event uuid=uuid.clone() selected/>
                <crate::views::thread::Thread uuid=uuid.clone()/>
                <CopyRange read/>
                <LastChanges uuid shown=route/>
            }
            .into_any()
        }
    };
    view! {
        <aside class="panel" class:showing-event=move || shown.with(|shown| *shown != Shown::Nothing)
            aria-label=move || match shown.get() {
            Shown::Nothing => "Statistics",
            _ => "Selected event",
        }>
            <crate::views::resize::Resizer side=crate::layout::Side::Panel label="Width of the side panel"/>
            <Show when=move || shown.with(|shown| *shown != Shown::Nothing)>
                <button type="button" class="close" aria-label="Close"
                    on:click=move |_| selected.set(None)>"×"</button>
            </Show>
            {move || linkable(&shown.get(), &route.get()).map(|(catalogue, event)| view! {
                <CopyLink catalogue event/>
            })}
            {content}
        </aside>
    }
}

/// The catalogue and event a link can point at: an event of the project, in a catalogue.
fn linkable(shown: &Shown, route: &Route) -> Option<(String, String)> {
    match (shown.event(), route) {
        (Some(event), Route::Catalogue(catalogue)) => Some((catalogue.clone(), event.to_owned())),
        _ => None,
    }
}

/// Copies the address that opens this catalogue on this event, to paste in a chat or a draft.
#[component]
fn CopyLink(catalogue: String, event: String) -> impl IntoView {
    let copied = RwSignal::new(false);
    let copy = move |_| {
        let location = window().location();
        let page = location.href().unwrap_or_default();
        let page = page.split('#').next().unwrap_or_default().to_owned();
        let link = format!("{page}{}", crate::route::event_hash(&catalogue, &event));
        leptos::task::spawn_local(async move {
            if crate::views::invite::write_clipboard(&link).await {
                copied.try_set(true);
            }
        });
    };
    view! {
        <button type="button" class="link-button copy-event-link" on:click=copy
            title="Copy a link that opens this event">
            {move || if copied.get() { "Link copied" } else { "Copy link" }}
        </button>
    }
}

/// Copies the event's time range for another tool: ISO 8601, or a Speasy call with margins.
#[component]
fn CopyRange(read: Callback<(), Option<(i64, i64, Vec<String>)>>) -> impl IntoView {
    use crate::time_range::{iso_range, speasy};
    let copied = RwSignal::new(None::<&'static str>);
    let menu = NodeRef::<leptos::html::Details>::new();
    type Format = fn(i64, i64, &[String]) -> String;
    let formats: [(&'static str, Format); 2] = [
        ("ISO 8601", |start, stop, _| iso_range(start, stop)),
        ("Speasy, with margins", speasy),
    ];
    let items = formats
        .into_iter()
        .map(|(label, format)| {
            let copy = move |_| {
                let Some((start, stop, products)) = read.run(()) else {
                    return;
                };
                let text = format(start, stop, &products);
                if let Some(menu) = menu.get_untracked() {
                    menu.set_open(false);
                }
                leptos::task::spawn_local(async move {
                    if crate::views::invite::write_clipboard(&text).await {
                        copied.try_set(Some(label));
                    }
                });
            };
            view! { <button type="button" on:click=copy>{label}</button> }
        })
        .collect_view();
    view! {
        <div class="copy-range">
            <details class="menu-button" data-menu node_ref=menu>
                <summary class="button">"Copy time range"<span class="caret" aria-hidden="true">"▾"</span></summary>
                <div class="menu">{items}</div>
            </details>
            <span class="quiet" role="status">{move || copied.get().map(|label| format!("Copied as {label}"))}</span>
        </div>
    }
}

/// The parts of the panel that depend on whether the event is there, in the trash, and
/// whether the visitor may write.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Gone,
    Read,
    Edit,
    Trashed,
}

#[component]
fn Event(uuid: String, selected: RwSignal<Option<Row>>) -> impl IntoView {
    let room = expect_context::<Room>();
    let can_write = room.can_write();
    let loading = room.loading;
    let detail = {
        let uuid = uuid.clone();
        Memo::new(move |_| room.read(|txn| event_detail(txn, &uuid)))
    };
    let mode = Memo::new(move |_| {
        detail.with(|detail| match detail {
            None => Mode::Gone,
            Some(_) if !can_write => Mode::Read,
            Some(detail) if detail.deleted => Mode::Trashed,
            Some(_) => Mode::Edit,
        })
    });
    move || match mode.get() {
        Mode::Gone if loading.with(Option::is_some) => {
            view! { <p class="quiet">"The event opens once the project has loaded."</p> }.into_any()
        }
        Mode::Gone => {
            view! { <p class="quiet">"This event is no longer in the project."</p> }.into_any()
        }
        Mode::Read => detail.get().map(read_only).into_any(),
        Mode::Trashed => view! {
            {detail.get().map(read_only)}
            <TrashActions uuid=uuid.clone() selected/>
        }
        .into_any(),
        Mode::Edit => view! { <Editor uuid=uuid.clone() detail/> }.into_any(),
    }
}

fn read_only(detail: EventDetail) -> impl IntoView {
    let field = |label: &'static str, value: Option<String>| {
        value.map(|value| view! { <dt>{label}</dt><dd>{value}</dd> })
    };
    view! {
        {head(&detail)}
        <dl class="facts">
            {field("Duration", Some(detail.duration.clone()))}
            {field("Status", Some(detail.status.clone()))}
            {field("Confidence", detail.confidence.map(|confidence| format!("{confidence:.2}")))}
            {field("Author", detail.author.clone())}
            {field("Origin", detail.origin.clone())}
        </dl>
        {(!detail.tags.is_empty()).then(|| view! {
            <div class="tags">
                {detail.tags.iter().map(|tag| view! { <span class="tag">{tag.clone()}</span> }).collect_view()}
            </div>
        })}
        {(!detail.attributes.is_empty()).then(|| view! {
            <section>
                <h3 class="section-label">"Attributes"</h3>
                <dl class="attributes">
                    {detail.attributes.iter().map(|(key, value)| view! {
                        <dt>{key.clone()}</dt><dd class="mono">{value.clone()}</dd>
                    }).collect_view()}
                </dl>
            </section>
        })}
        {detail.comment.clone().map(|comment| view! {
            <section>
                <h3 class="section-label">"Note"</h3>
                <p class="comment">{comment}</p>
            </section>
        })}
        {(!detail.catalogues.is_empty()).then(|| view! {
            <section>
                <h3 class="section-label">"Listed in"</h3>
                <ul class="plain">
                    {detail.catalogues.iter().map(|named| view! { <li>{named.name.clone()}</li> }).collect_view()}
                </ul>
            </section>
        })}
    }
}

pub fn head(detail: &EventDetail) -> impl IntoView + use<> {
    let range = match &detail.error {
        Some(error) => format!("→ {} · {error}", detail.stop),
        None => format!("→ {}", detail.stop),
    };
    let eyebrow = if detail.deleted {
        "Event in the trash"
    } else {
        "Event"
    };
    view! {
        <div class="panel-head">
            <span class="eyebrow">{eyebrow}</span>
            <h2 class="mono">{detail.start.clone()}</h2>
            <p class="quiet mono">{range}</p>
        </div>
    }
}

/// An event the public catalogues' search found: what the table shows of it, and the way to
/// its catalogue.
fn public(row: &Row) -> impl IntoView + use<> {
    let (start, stop) = range_text(row.start, row.stop);
    let name = row.catalogue.clone().unwrap_or_default();
    let projects = expect_context::<Projects>();
    let catalogue = projects.public.with_untracked(|all| {
        all.iter()
            .flatten()
            .find(|catalogue| catalogue.name == name)
            .cloned()
    });
    let fact = |label: String, value: String| view! { <dt>{label}</dt><dd>{value}</dd> };
    let tags = (!row.tags.is_empty()).then(|| fact("Tags".into(), row.tags.join(", ")));
    let author = row
        .author
        .clone()
        .map(|author| fact("Author".into(), author));
    let attributes = row
        .attributes
        .iter()
        .map(|(key, value)| fact(key.clone(), value_text(value)))
        .collect_view();
    view! {
        <div class="panel-head">
            <span class="eyebrow">"Public catalogue event"</span>
            <h2 class="mono">{start}</h2>
            <p class="quiet mono">{format!("→ {stop}")}</p>
        </div>
        <dl class="facts">
            <dt>"Catalogue"</dt><dd>{name.clone()}</dd>
            <dt>"Duration"</dt><dd>{duration_text(row.stop - row.start)}</dd>
            {tags}
            {author}
            {attributes}
        </dl>
        <p class="quiet">"It belongs to a public catalogue, not to this project."</p>
        {catalogue.map(|catalogue| {
            let project = catalogue.project();
            view! {
                <button type="button" class="button" on:click=move |_| projects.switch(&project)>
                    {format!("Open “{}”", catalogue.name)}
                </button>
            }
        })}
    }
}

fn derived(row: &Row) -> impl IntoView + use<> {
    let (start, stop) = range_text(row.start, row.stop);
    let count = row.sources.len();
    let plural = if count == 1 { "" } else { "s" };
    view! {
        <div class="panel-head">
            <span class="eyebrow">"Derived interval"</span>
            <h2 class="mono">{start}</h2>
            <p class="quiet mono">{format!("→ {stop}")}</p>
        </div>
        <dl class="facts">
            <dt>"Duration"</dt><dd>{duration_text(row.stop - row.start)}</dd>
            <dt>"Made from"</dt><dd>{format!("{count} event{plural}")}</dd>
        </dl>
        <p class="quiet">"The rule made this interval; it is not an event of the project."</p>
    }
}
