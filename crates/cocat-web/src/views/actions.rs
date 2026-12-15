//! What an editor can do to the catalogue on screen: add an event, edit the rule,
//! freeze it, remove its search, move it to the trash.

use cocat_core::model;
use cocat_core::time::Timestamp;
use leptos::prelude::*;

use crate::edit;
use crate::route::Route;
use crate::rows::{self, Row};
use crate::state::Room;
use crate::submissions::{Proposal, PublicAction, menu_proposes, proposal_for, public_actions};
use crate::views::catalogue_details::DetailsEditor;
use crate::views::controls::{Error, NameForm, error_line, go_to, now};
use crate::views::notice::{Notice, Undo};
use crate::views::projects::Projects;
use cocat_core::room_id::is_public_id;

/// Set by a right-click on a catalogue in the list: its menu opens once it is on screen.
#[derive(Clone, Copy)]
pub struct CatalogueMenuRequest(pub RwSignal<bool>);

/// Which form under the heading is open.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Closed,
    Rule,
    Freeze,
    RemoveSearch,
    Submit,
    Update,
    Propose,
    Copy,
    Export,
    Rename,
    Compare,
}

#[component]
pub fn Actions(
    shown: Memo<Route>,
    selected: RwSignal<Option<Row>>,
    form: RwSignal<Form>,
    proposals: RwSignal<Vec<Proposal>>,
) -> impl IntoView {
    let room_id = expect_context::<Room>().config.room_id.clone();
    let public = is_public_id(&room_id);
    let relayed = crate::views::public::relay_of(room_id);
    let editor = expect_context::<Room>().can_write();
    let room = StoredValue::new_local(expect_context::<Room>());
    let error: Error = RwSignal::new(None);
    let catalogue = Memo::new(move |_| match shown.get() {
        Route::Catalogue(uuid) => Some(uuid),
        _ => None,
    });
    let smart = Memo::new(move |_| {
        let uuid = catalogue.get()?;
        let found = room.with_value(|room| room.read(|txn| model::catalogue(txn, &uuid)));
        found.map(|found| found.rule.is_some())
    });
    let new_event = move |_| {
        if let (Some(uuid), Some(now)) = (catalogue.get_untracked(), now()) {
            room.with_value(|room| add_event(room, &uuid, now, selected, error));
        }
    };
    let notice = expect_context::<Projects>().notice;
    let trash = move |_| {
        if let Some(uuid) = catalogue.get_untracked() {
            match room.with_value(|room| trash_catalogue(room, &uuid)) {
                Ok(name) => notice.set(Some(Notice {
                    text: format!("“{name}” moved to the trash."),
                    link: None,
                    undo: Some(Undo::Trashed(uuid)),
                })),
                Err(failure) => error.set(Some(failure)),
            }
        }
    };
    let linked = move || {
        let uuid = catalogue.get()?;
        proposals.with(|listed| proposal_for(listed, &uuid).map(|proposal| proposal.name.clone()))
    };
    let menu = NodeRef::<leptos::html::Details>::new();
    if let Some(CatalogueMenuRequest(requested)) = use_context::<CatalogueMenuRequest>() {
        Effect::new(move |_| {
            if let Some(menu) = menu.get()
                && requested.get()
            {
                menu.set_open(true);
                requested.set(false);
            }
        });
    }
    let details = use_context::<DetailsEditor>();
    let close_menu = move || {
        if let Some(menu) = menu.get_untracked() {
            menu.set_open(false);
        }
    };
    let toggle = move |which: Form| {
        form.update(|open| *open = if *open == which { Form::Closed } else { which });
        if let Some(menu) = menu.get_untracked() {
            let _ = menu.remove_attribute("open");
        }
    };
    view! {
        <Show when=move || smart.get().is_some()>
            <details class="menu-button catalogue-menu" data-menu node_ref=menu>
                <summary aria-label="Catalogue actions">"Catalogue"<span class="caret" aria-hidden="true">"▾"</span></summary>
                <div class="menu">
                    {editor.then(|| view! {
                        <button type="button" on:click=move |_| toggle(Form::Rename)>"Rename…"</button>
                        {details.map(|details| view! {
                            <button type="button" on:click=move |_| { close_menu(); details.open(); }>"Edit details…"</button>
                        })}
                        <button type="button" on:click=move |_| toggle(Form::Rule)>"Edit rule as JSON…"</button>
                        <Show when=move || smart.get() == Some(true)>
                            <button type="button" on:click=move |_| toggle(Form::Freeze)>"Freeze…"</button>
                            <button type="button" on:click=move |_| toggle(Form::RemoveSearch)>"Remove the search…"</button>
                        </Show>
                    })}
                    {editor.then(|| view! {
                        <button type="button" on:click=move |_| toggle(Form::Compare)>"Compare with…"</button>
                    })}
                    <button type="button" on:click=move |_| toggle(Form::Export)>"Export…"</button>
                    {move || menu_proposes(public, relayed.with(Option::is_some)).then(|| view! {
                        <button type="button" on:click=move |_| toggle(Form::Propose)>"Propose a change…"</button>
                    })}
                    {(editor && !public).then(|| view! {
                        <button type="button" on:click=move |_| toggle(Form::Submit)>"Submit to Public catalogues…"</button>
                    })}
                    {move || linked().filter(|_| editor).map(|name| view! {
                        <button type="button" on:click=move |_| toggle(Form::Update)>{format!("Submit as an update to “{name}”…")}</button>
                    })}
                    {editor.then(|| view! {
                        <button type="button" class="danger" on:click=trash>"Move to trash"</button>
                    })}
                </div>
            </details>
            {editor.then(|| view! {
                <button type="button" class="button primary" on:click=new_event>"New event"</button>
            })}
        </Show>
        {error_line(error)}
    }
}

/// In a public catalogue: copy it to use it, and for its readers, copy it to change it
/// and submit the change.
#[component]
pub fn PublicButtons(shown: Memo<Route>, form: RwSignal<Form>, editor: bool) -> impl IntoView {
    let on_catalogue = move || matches!(shown.get(), Route::Catalogue(_));
    let id = expect_context::<Room>().config.room_id.clone();
    let relay = crate::views::public::relay_of(id);
    let buttons = move || {
        public_actions(true, editor, relay.with(Option::is_some)).iter().map(|&(action, main)| {
        let which = match action {
            PublicAction::Copy => Form::Copy,
            PublicAction::Propose => Form::Propose,
        };
        let toggle = move |_| form.update(|open| *open = if *open == which { Form::Closed } else { which });
        view! {
            <button type="button" class="button" class:primary=main aria-pressed=move || (form.get() == which).to_string()
                on:click=toggle>{action.label()}</button>
        }
    }).collect_view()
    };
    view! { <Show when=on_catalogue>{buttons}</Show> }
}

/// A new event in the catalogue, selected so its panel opens.
fn add_event(
    room: &Room,
    catalogue: &str,
    now: Timestamp,
    selected: RwSignal<Option<Row>>,
    error: Error,
) {
    let author = room.config.user_email.clone();
    match room.write(|txn| edit::new_event(txn, Some(catalogue), now, &author)) {
        Ok(event) => {
            error.set(None);
            selected.set(room.read_untracked(|txn| rows::event(txn, &event)));
        }
        Err(failure) => error.set(Some(failure.to_string())),
    }
}

/// Moves the catalogue on screen to the trash, without asking: the notice that follows
/// takes it back. The page moves on to the first catalogue. Answers the catalogue's name.
fn trash_catalogue(room: &Room, uuid: &str) -> Result<String, String> {
    let name = room
        .read_untracked(|txn| model::catalogue(txn, uuid))
        .map(|found| found.name)
        .unwrap_or_default();
    room.write(|txn| edit::trash_catalogue(txn, uuid))
        .map_err(|failure| failure.to_string())?;
    go_to("");
    Ok(name)
}

/// Asks the name of the normal catalogue to freeze the smart one on screen into, then shows it.
#[component]
pub fn Freeze(uuid: String, form: RwSignal<Form>) -> impl IntoView {
    let room = expect_context::<Room>();
    let name = room
        .read_untracked(|txn| model::catalogue(txn, &uuid))
        .map(|found| format!("{} (frozen)", found.name))
        .unwrap_or_default();
    let open = RwSignal::new(true);
    Effect::new(move |_| {
        if !open.get() {
            form.set(Form::Closed);
        }
    });
    let show = crate::views::links::opener();
    let submit = move |name: String| {
        let made = room.write(|txn| edit::materialize(txn, &uuid, &name, &room.config))?;
        show(made);
        Ok(())
    };
    view! {
        <div class="inline-form">
            <p class="quiet">"A normal catalogue holding the events this one picks now. Joined intervals become events you can edit. This smart catalogue stays as it is."</p>
            <NameForm label="Name of the new catalogue" action="Freeze" initial=name open submit/>
        </div>
    }
}

/// Compares the catalogue on screen with another of the project, or a public one copied in
/// first: a new smart catalogue keeps its events near the other's, or all of them with their
/// gap to the other's.
#[component]
pub fn Compare(uuid: String, form: RwSignal<Form>) -> impl IntoView {
    use crate::compare::{self, Kept, Other};
    let room = expect_context::<Room>();
    let projects = expect_context::<Projects>();
    if projects.public.with_untracked(Option::is_none) {
        projects.reload_public(|_| {});
    }
    let listed: Vec<(String, String)> = room
        .read_untracked(|txn| model::catalogues(txn))
        .into_iter()
        .filter(|catalogue| !catalogue.deleted)
        .map(|catalogue| (catalogue.uuid, catalogue.name))
        .collect();
    let this = name_in(&listed, &uuid);
    let others: Vec<(String, String)> = listed
        .iter()
        .filter(|(id, _)| *id != uuid)
        .cloned()
        .collect();
    let public = move || -> Vec<(String, String)> {
        projects.public.with(|all| {
            all.iter()
                .flatten()
                .map(|catalogue| (catalogue.id.clone(), catalogue.name.clone()))
                .collect()
        })
    };
    let first = others
        .first()
        .map(|(id, _)| Other::Here(id.clone()).value())
        .unwrap_or_default();
    let other = RwSignal::new(first);
    let kept = RwSignal::new(Kept::Near);
    let typed = RwSignal::new("10".to_owned());
    let error: Error = RwSignal::new(None);
    let busy = RwSignal::new(false);
    let show = StoredValue::new_local(crate::views::links::opener());
    let names = StoredValue::new(listed);
    let (room, this_uuid) = (StoredValue::new_local(room), StoredValue::new(uuid));
    let finish = move |b: String, b_name: String, how: Kept, minutes: f64| {
        let a = this_uuid.get_value();
        let rule = compare::rule(&a, &b, how, minutes);
        let name = compare::name(
            &names.with_value(|names| name_in(names, &a)),
            &b_name,
            how,
            minutes,
        );
        let written = room.with_value(|room| {
            let author = room.config.user_email.clone();
            room.write(|txn| edit::new_smart_catalogue(txn, &name, &author, &rule))
        });
        match written {
            Ok(made) => {
                form.set(Form::Closed);
                show.with_value(|show| show(made));
            }
            Err(failure) => error.set(Some(failure.to_string())),
        }
    };
    let make = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let Some(minutes) = compare::minutes(&typed.get_untracked()) else {
            error.set(Some("Type the minutes as a number, 0 or more.".to_owned()));
            return;
        };
        let how = kept.get_untracked();
        match Other::from_value(&other.get_untracked()) {
            Other::Here(b) => {
                let b_name = names.with_value(|names| name_in(names, &b));
                finish(b, b_name, how, minutes);
            }
            Other::Public(id) => {
                let b_name = untrack(public)
                    .into_iter()
                    .find(|(public, _)| *public == id)
                    .map(|(_, name)| name)
                    .unwrap_or_default();
                let project = room.with_value(|room| room.config.room_id.clone());
                busy.set(true);
                leptos::task::spawn_local(async move {
                    match crate::api::copy_public(&projects.api(), &id, &project).await {
                        Ok(b) => finish(b, b_name, how, minutes),
                        Err(failure) => error.set(Some(failure.to_string())),
                    }
                    busy.set(false);
                });
            }
        }
    };
    let alone = others.is_empty();
    let none = move || alone && public().is_empty();
    Effect::new(move |_| {
        if other.with_untracked(String::is_empty)
            && let Some((id, _)) = public().into_iter().next()
        {
            other.set(Other::Public(id).value());
        }
    });
    view! {
        <form class="inline-form compare-form" on:submit=make>
            <p class="quiet">{format!(
                "A new smart catalogue compares “{this}” with another catalogue. It follows both as they change."
            )}</p>
            <Show when=none>
                <p class="quiet">"There is no other catalogue to compare with."</p>
            </Show>
            <label>"Compare with"
                <select disabled=none on:change=move |event| other.set(event_target_value(&event))>
                    <optgroup label="In this project">
                        {others.into_iter().map(|(id, name)| view! {
                            <option value=Other::Here(id).value()>{name}</option>
                        }).collect_view()}
                    </optgroup>
                    <optgroup label="Public catalogues">
                        {move || public().into_iter().map(|(id, name)| view! {
                            <option value=Other::Public(id).value()>{name}</option>
                        }).collect_view()}
                    </optgroup>
                </select>
            </label>
            <Show when=move || other.with(|value| matches!(Other::from_value(value), Other::Public(_)))>
                <p class="quiet">"A public catalogue is copied into this project first. The comparison follows the copy, not later changes to the public one."</p>
            </Show>
            <fieldset>
                <legend>"Keep"</legend>
                <label><input type="radio" name="compare-kept" checked=true
                    on:change=move |_| kept.set(Kept::Near)/>
                    "only its events within "
                    <input type="text" inputmode="decimal" size="4" aria-label="Minutes"
                        prop:value=move || typed.get() on:input=move |event| typed.set(event_target_value(&event))/>
                    " minutes of an event there"</label>
                <label><input type="radio" name="compare-kept"
                    on:change=move |_| kept.set(Kept::Gaps)/>
                    "every event, with its gap to the nearest event there"</label>
            </fieldset>
            {error_line(error)}
            <div class="row-buttons">
                <button type="submit" class="button primary" disabled=move || none() || busy.get()>
                    {move || if busy.get() { "Copying…" } else { "Compare" }}
                </button>
                <button type="button" class="button" on:click=move |_| form.set(Form::Closed)>"Cancel"</button>
            </div>
        </form>
    }
}

fn name_in(listed: &[(String, String)], uuid: &str) -> String {
    listed
        .iter()
        .find(|(id, _)| id == uuid)
        .map(|(_, name)| name.clone())
        .unwrap_or_default()
}

/// Asks before the smart catalogue on screen loses its search, in the words SciQLop uses too.
#[component]
pub fn RemoveSearch(uuid: String, form: RwSignal<Form>) -> impl IntoView {
    let room = expect_context::<Room>();
    let name = room
        .read_untracked(|txn| model::catalogue(txn, &uuid))
        .map(|found| found.name)
        .unwrap_or_default();
    let error: Error = RwSignal::new(None);
    let remove = move |_| match room.write(|txn| edit::remove_search(txn, &uuid)) {
        Ok(()) => form.set(Form::Closed),
        Err(failure) => error.set(Some(failure.to_string())),
    };
    view! {
        <div class="inline-form">
            <p class="quiet">{format!(
                "“{name}” keeps the events it lists and stops adding events. The events the search picked leave it."
            )}</p>
            {error_line(error)}
            <div class="row-buttons">
                <button type="button" class="button danger" on:click=remove>"Remove the search"</button>
                <button type="button" class="button" on:click=move |_| form.set(Form::Closed)>"Cancel"</button>
            </div>
        </div>
    }
}
