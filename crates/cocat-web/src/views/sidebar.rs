use leptos::prelude::*;

use crate::catalogues::{CatalogueItem, catalogue_list};
use crate::edit;
use crate::layout::{Span, reveal};
use crate::route::Route;
use crate::state::Room;
use crate::views::controls::{NameForm, go_to};
use crate::views::files::{FilesSection, ProjectFiles};
use crate::views::links::{LinkPicker, LinkedSection};
use crate::views::rounds::project_rounds;
use crate::views::submissions::waiting_submissions;
use crate::views::transfer::Importer;
use crate::views::upload::UploadPanel;

#[component]
pub fn Sidebar(shown: Memo<Route>) -> impl IntoView {
    let room = expect_context::<Room>();
    let reader = room.clone();
    let list = Memo::new(move |_| reader.read(|txn| catalogue_list(txn)));
    let picked = RwSignal::new(std::collections::BTreeSet::<String>::new());
    let tags =
        Memo::new(move |_| list.with(|list| crate::catalogues::tag_counts(&list.catalogues)));
    let kept = Memo::new(move |_| {
        list.with(|list| {
            picked.with(|picked| crate::catalogues::with_tags(&list.catalogues, picked))
        })
    });
    let files = expect_context::<ProjectFiles>();
    let page = window().location().pathname().unwrap_or_default();
    let trash = Route::Trash.href(&page);
    let all = Route::AllEvents.href(&page);
    let reader = room.clone();
    let everything =
        Memo::new(move |_| reader.read(|txn| cocat_core::model::live_event_count(txn)));
    let public = page.clone();
    let rounds = project_rounds();
    let rounds_href = Route::Rounds.href(&page);
    // Read as the project list arrives: until then a personal project looks like any other.
    let can_start = {
        let (projects, writable) = (
            expect_context::<crate::views::projects::Projects>(),
            room.can_write(),
        );
        let id = room.config.room_id.clone();
        move || {
            crate::rounds::can_start(
                writable,
                crate::views::links::is_personal(projects, &id),
                cocat_core::room_id::is_public_id(&id),
            )
        }
    };
    let linked = page.clone();
    let entries = NodeRef::<leptos::html::Nav>::new();
    keep_current_in_view(entries, move || shown.track());
    view! {
        <aside class="sidebar" aria-label="Catalogues">
            <div class="sidebar-head">
                <h2 class="eyebrow">"Catalogues"</h2>
                {room.can_write().then(|| view! { <NewCatalogue/> })}
            </div>
            <OwnTagChips tags picked/>
            <nav class="catalogue-list" node_ref=entries>
                <a class="catalogue all-events" href=all
                    aria-current=move || current(shown.get() == Route::AllEvents)>
                    <span class="name">
                        <AllIcon/>
                        <span class="label">"All events"</span>
                    </span>
                    <span class="count">{move || everything.get()}</span>
                </a>
                <For each=move || kept.get() key=Clone::clone let:item>
                    <Entry item shown page=page.clone()/>
                </For>
                <Show when=move || list.with(|list| list.catalogues.is_empty())>
                    <p class="quiet">"No catalogues in this project yet."</p>
                </Show>
            </nav>
            <LinkedSection shown page=linked/>
            <FilesSection state=files shown/>
            {room.can_write().then(|| view! { <UploadPanel config=(*room.config).clone() state=files/> })}
            <a
                class="catalogue trash"
                href=trash
                aria-current=move || current(shown.get() == Route::Trash)
            >
                <span class="name">
                    <TrashIcon/>
                    "Trash"
                </span>
                <span class="count">{move || list.get().trash}</span>
            </a>
            <Show when=move || can_start() || rounds.with(|rounds| !rounds.is_empty())>
                <a class="catalogue" href=rounds_href.clone()
                    aria-current=move || current(shown.with(Route::in_rounds))>
                    <span class="name">"Rounds"</span>
                    <span class="count">{move || rounds.with(Vec::len)}</span>
                </a>
            </Show>
            <PublicEntry page=public/>
        </aside>
    }
}

/// The tags the project's catalogues carry, as chips: picking some keeps the catalogues
/// that carry them all. Nothing shows while no catalogue has a tag.
#[component]
fn OwnTagChips(
    tags: Memo<Vec<(String, usize)>>,
    picked: RwSignal<std::collections::BTreeSet<String>>,
) -> impl IntoView {
    let chip = move |(name, count): (String, usize)| {
        let on = {
            let name = name.clone();
            move || picked.with(|picked| picked.contains(&name))
        };
        let clicked = name.clone();
        let flip = move |_| {
            picked.update(|picked| {
                if !picked.remove(&clicked) {
                    picked.insert(clicked.clone());
                }
            })
        };
        view! {
            <button type="button" class="tag-chip" class:on=on.clone()
                aria-pressed=move || on().to_string()
                title="Only the catalogues with this tag" on:click=flip>
                {name}<small>{count}</small>
            </button>
        }
    };
    view! {
        <Show when=move || tags.with(|tags| !tags.is_empty())>
            <div class="own-tags" role="group" aria-label="Catalogue tags">
                {move || tags.get().into_iter().map(chip).collect_view()}
            </div>
        </Show>
    }
}

/// The "+" of the list: a new catalogue, with the form it opens, or a file to import.
#[component]
fn NewCatalogue() -> impl IntoView {
    let room = expect_context::<Room>();
    let importer = expect_context::<Importer>();
    let open = RwSignal::new(false);
    let linking = RwSignal::new(false);
    let personal = {
        let (projects, id) = (
            expect_context::<crate::views::projects::Projects>(),
            room.config.room_id.clone(),
        );
        move || crate::views::links::is_personal(projects, &id)
    };
    let menu = NodeRef::<leptos::html::Details>::new();
    let close = move || {
        if let Some(menu) = menu.get_untracked() {
            menu.set_open(false);
        }
    };
    let writer = room.clone();
    let submit = move |name: String| {
        let room = &writer;
        let author = room.config.user_email.clone();
        let made = room.write(|txn| edit::new_catalogue(txn, &name, &author))?;
        go_to(&Route::Catalogue(made).hash());
        Ok(())
    };
    let submit = StoredValue::new_local(submit);
    let me = room.config.user_email.clone();
    let preset = {
        let room = room.clone();
        move |name: &str, text: &str| {
            let author = room.config.user_email.clone();
            let made = room.write(|txn| {
                let names = cocat_core::model::catalogue_names(txn);
                let predicate = cocat_core::query::parse(text, &names)?;
                let rule = cocat_core::query::rule(&predicate, None);
                edit::new_smart_search(txn, name, &author, &rule, text)
            });
            if let Ok(made) = made {
                go_to(&Route::Catalogue(made).hash());
            }
        }
    };
    let preset = StoredValue::new_local(preset);
    let presets = crate::search::presets(&me);
    view! {
        <details class="menu-button add-menu" data-menu node_ref=menu>
            <summary class="icon add-catalogue" aria-label="Add a catalogue">
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"
                    stroke-width="2" aria-hidden="true"><path d="M12 5v14M5 12h14"></path></svg>
            </summary>
            <div class="menu">
                <button type="button" on:click=move |_| { close(); open.set(true); }>"New catalogue…"</button>
                <button type="button" on:click=move |_| { close(); importer.open(None); }>"Import a file…"</button>
                <Show when=move || personal()>
                    <button type="button" on:click=move |_| { close(); linking.set(true); }>"Link a catalogue from another project…"</button>
                </Show>
                <p class="menu-group">"New smart catalogue"</p>
                {presets.into_iter().map(|(name, text)| view! {
                    <button type="button" class="preset" title=text.clone()
                        on:click=move |_| { close(); preset.with_value(|preset| preset(name, &text)); }>{name}</button>
                }).collect_view()}
                <p class="menu-hint">"Or search, then “Save as smart catalogue…”."</p>
            </div>
        </details>
        <Show when=move || open.get()>
            <div class="sidebar-form">
                <NameForm label="Name of the new catalogue" action="Create" initial="" open
                    submit=move |name| submit.with_value(|submit| submit(name))/>
            </div>
        </Show>
        <Show when=move || linking.get()>
            <div class="sidebar-form">
                <LinkPicker open=linking/>
            </div>
        </Show>
    }
}

/// One catalogue of the list: a place to go. What can be done with it is in the Catalogue
/// menu above its events; a right-click opens the catalogue with that menu open.
#[component]
fn Entry(item: CatalogueItem, shown: Memo<Route>, page: String) -> impl IntoView {
    let route = Route::Catalogue(item.uuid.clone());
    let href = route.href(&page);
    let (count, count_title) = match item.count {
        _ if item.public => (
            String::new(),
            Some("Open it to count what the public catalogues add"),
        ),
        Some(count) => (count.to_string(), None),
        None => ("!".to_owned(), Some("The rule does not evaluate")),
    };
    let request = use_context::<crate::views::actions::CatalogueMenuRequest>();
    let target = route.hash();
    let open_menu = move |event: leptos::ev::MouseEvent| {
        if let Some(crate::views::actions::CatalogueMenuRequest(requested)) = request {
            event.prevent_default();
            go_to(&target);
            requested.set(true);
        }
    };
    view! {
        <div class="entry">
            <a class="catalogue" href=href aria-current=move || current(shown.get() == route)
                on:contextmenu=open_menu>
                <span class="name">
                    <Show when=move || item.smart>
                        <SmartIcon/>
                    </Show>
                    <span class="label" title=item.name.clone()>{item.name.clone()}</span>
                </span>
                <span class="count" title=count_title>{count}</span>
            </a>
        </div>
    }
}

/// The way to the public catalogues, from any project; a curator also sees how many
/// submissions wait.
#[component]
fn PublicEntry(page: String) -> impl IntoView {
    let room = expect_context::<Room>();
    let waiting = waiting_submissions(room.config.api_url.clone());
    let badge = move || {
        waiting.get().filter(|count| *count > 0).map(|count| {
            let plural = if count == 1 { "" } else { "s" };
            view! {
                <span class="count-badge" title=format!("{count} submission{plural} to review")
                    aria-label=format!("{count} waiting")>{count}</span>
            }
        })
    };
    view! {
        <a
            class="catalogue public-link"
            href=Route::Public(None).href(&page)
        >
            <span class="name">
                <PublicIcon size=14/>
                "Public catalogues"
            </span>
            {badge}
        </a>
    }
}

/// After each change `watch` tracks, scrolls `list`, and nothing around it, so its
/// highlighted entry shows. A list that does not scroll (the phone's stacked layout) stays put.
pub fn keep_current_in_view(list: NodeRef<leptos::html::Nav>, watch: impl Fn() + 'static) {
    Effect::new(move |_| {
        watch();
        if let Some(list) = list.get() {
            request_animation_frame(move || reveal_current(&list));
        }
    });
}

fn reveal_current(list: &web_sys::Element) {
    let Ok(Some(entry)) = list.query_selector("[aria-current]") else {
        return;
    };
    let span = |rect: web_sys::DomRect| Span {
        top: rect.top(),
        height: rect.height(),
    };
    let list_span = Span {
        top: list.get_bounding_client_rect().top(),
        height: f64::from(list.client_height()),
    };
    let entry_span = span(entry.get_bounding_client_rect());
    if let Some(top) = reveal(f64::from(list.scroll_top()), list_span, entry_span) {
        list.set_scroll_top(top.round() as i32);
    }
}

fn current(selected: bool) -> Option<&'static str> {
    selected.then_some("page")
}

#[component]
fn SmartIcon() -> impl IntoView {
    view! {
        <svg class="smart" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor"
            stroke-width="2" role="img" aria-label="Smart catalogue">
            <path d="M4 6h16M7 12h10M10 18h4"></path>
        </svg>
    }
}

#[component]
fn TrashIcon() -> impl IntoView {
    view! {
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor"
            stroke-width="2" aria-hidden="true">
            <path d="M3 6h18M8 6V4h8v2M6 6l1 14h10l1-14"></path>
        </svg>
    }
}

/// A globe: what everyone signed in can read.
#[component]
pub fn PublicIcon(size: u32) -> impl IntoView {
    view! {
        <svg width=size height=size viewBox="0 0 24 24" fill="none" stroke="currentColor"
            stroke-width="2" aria-hidden="true">
            <circle cx="12" cy="12" r="9"></circle>
            <path d="M3 12h18M12 3c2.5 2.6 3.8 5.6 3.8 9s-1.3 6.4-3.8 9c-2.5-2.6-3.8-5.6-3.8-9s1.3-6.4 3.8-9z"></path>
        </svg>
    }
}

#[component]
fn AllIcon() -> impl IntoView {
    view! {
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor"
            stroke-width="2" aria-hidden="true">
            <rect x="3" y="4" width="18" height="4" rx="1"/><rect x="3" y="10" width="18" height="4" rx="1"/>
            <rect x="3" y="16" width="18" height="4" rx="1"/>
        </svg>
    }
}
