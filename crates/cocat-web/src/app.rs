//! The page's views. Logic the views need lives in the native-tested modules beside this one.

use leptos::prelude::*;

use crate::connection;
use crate::layout::Side;
use crate::route::Route;
use crate::rows::Row;
use crate::session::{ConfigError, RoomConfig};
use crate::state::Room;
use crate::views::actions::CatalogueMenuRequest;
use crate::views::catalogue::CataloguePage;
use crate::views::catalogue_details::DetailsEditor;
use crate::views::event_panel::{EventPanel, Shown};
use crate::views::files::{FilePane, FilesLoader, FilesState, ProjectFiles};
use crate::views::groups::GroupsPage;
use crate::views::header::Header;
use crate::views::history::HistoryPage;
use crate::views::home::HomeSpace;
use crate::views::links::{LinkedCatalogue, Lookups};
use crate::views::notice::{Notice, NoticeBar};
use crate::views::projects::Projects;
use crate::views::projects::set_title;
use crate::views::public::{PublicSidebar, PublicSpace};
use crate::views::resize::Resizer;
use crate::views::rounds::RoundsPage;
use crate::views::sidebar::Sidebar;
use crate::views::transfer::{ImportDialog, Importer, drop_on};
use crate::views::upload::Uploads;
use cocat_core::model;

pub fn start() {
    console_error_panic_hook::set_once();
    crate::views::menus::close_menus_from_outside();
    crate::views::resize::restore();
    match read_config() {
        Ok(config) => leptos::mount::mount_to_body(move || view! { <Shell config/> }),
        Err(error) => leptos::mount::mount_to_body(move || failure(error.to_string())),
    }
}

fn read_config() -> Result<RoomConfig, ConfigError> {
    let base = document().base_uri().ok().flatten().unwrap_or_default();
    RoomConfig::from_meta(meta, &base)
}

fn meta(name: &str) -> Option<String> {
    document()
        .query_selector(&format!("meta[name=\"{name}\"]"))
        .ok()
        .flatten()?
        .get_attribute("content")
}

/// What the server's last action said, when a form of the old pages sent the visitor here.
fn read_notice() -> Option<Notice> {
    Some(Notice {
        text: meta("cocat-flash")?,
        link: meta("cocat-share-link"),
        undo: None,
    })
}

/// Asks the page to download the whole project it reads in pages.
#[derive(Clone, Copy)]
pub struct LoadWhole(pub RwSignal<bool>);

/// Connects the room: a project at once; a public catalogue the visitor cannot edit once the
/// public index says it is small, or when the visitor asks for all of it, and until then it
/// is read in pages.
fn connect_when_due(room: &Room) -> Result<(), yrs::TransactionAcqError> {
    let public = cocat_core::room_id::is_public_id(&room.config.room_id);
    let editor = room.can_write();
    let asked = RwSignal::new(false);
    provide_context(LoadWhole(asked));
    let connection = StoredValue::new_local(None::<connection::Connection>);
    on_cleanup(move || {
        connection
            .try_with_value(|connection| connection.as_ref().map(connection::Connection::close));
    });
    if crate::preview::downloads(public, editor, None) == Some(true) {
        connection.set_value(Some(connection::connect_project(room.clone())?));
        return Ok(());
    }
    room.loading.set(Some(crate::sync::Loading::Paged));
    let projects = expect_context::<Projects>();
    projects.read_public();
    let (room, id) = (room.clone(), room.config.room_id.clone());
    Effect::new(move |_| {
        if connection.with_value(Option::is_some) {
            return;
        }
        let count = projects.public.with(|all| {
            let all = all.as_ref()?;
            Some(
                all.iter()
                    .find(|listed| listed.id == id)
                    .and_then(|listed| listed.count),
            )
        });
        if asked.get() || crate::preview::downloads(public, editor, count) == Some(true) {
            match connection::connect_project(room.clone()) {
                Ok(link) => connection.set_value(Some(link)),
                Err(error) => leptos::logging::warn!("the project cannot sync: {error}"),
            }
        }
    });
    Ok(())
}

fn failure(message: String) -> impl IntoView {
    view! {
        <main class="loading">
            <p role="alert">{message}</p>
        </main>
    }
}

/// Holds the open project; each project gets an `App` of its own, so switching starts from a
/// fresh room, connection and view state. The public catalogues' index holds no project: the
/// last one's `App` goes, and its connection with it.
#[component]
fn Shell(config: RoomConfig) -> impl IntoView {
    let projects = Projects::new(config, read_notice());
    provide_context(projects);
    let queries = crate::views::queries::QueryLog::new();
    crate::views::webmcp::offer_tools(projects, queries);
    projects.reload();
    // The shell lives as long as the page: nothing to remove the listeners for.
    let _ = window_event_listener(leptos::ev::popstate, move |_| projects.arrived());
    let _ = window_event_listener(leptos::ev::hashchange, move |_| projects.follow_hash());
    let on_index = Memo::new(move |_| projects.route.with(Route::is_public_index));
    let at_home = Memo::new(move |_| projects.route.with(|route| *route == Route::Home));
    let opened = Memo::new(move |_| projects.open.with(|config| config.room_id.clone()));
    let space = move || {
        if at_home.get() {
            return view! { <HomeSpace/> }.into_any();
        }
        if on_index.get() {
            return view! { <PublicSpace/> }.into_any();
        }
        opened.with(|_| {
            let config = projects.open.get_untracked();
            view! { <App config/> }.into_any()
        })
    };
    view! {
        {space}
        <crate::views::queries::QueryPanel log=queries/>
    }
}

#[component]
fn App(config: RoomConfig) -> impl IntoView {
    set_title(&config.room_name);
    let public = cocat_core::room_id::is_public_id(&config.room_id);
    let current = public.then(|| config.room_id.clone());
    let config_has_files = config.files;
    let loader_config = config.clone();
    let room = Room::new(config);
    provide_context(room.clone());
    let selected = RwSignal::new(None::<Row>);
    crate::views::unseen::Unseen::provide(&room, selected);
    crate::views::thread::MessageCounts::provide(&room);
    Lookups::provide(&room);
    let files: ProjectFiles = RwSignal::new(FilesState::initial(config_has_files));
    provide_context(files);
    // An upload into a project without files makes its file list; the page syncs it then.
    let files_on = Uploads::provide(config_has_files).files_on;
    if let Err(error) = connect_when_due(&room) {
        return failure(format!("The project cannot sync: {error}")).into_any();
    }
    let (editor, published) = (room.can_write(), room.editing);
    let route = expect_context::<Projects>().route;
    let editing_details = RwSignal::new(false);
    let shown = Memo::new(move |_| {
        let first = room.read(|txn| model::catalogues(txn).into_iter().next().map(|c| c.uuid));
        route.get().or_first(first.as_deref())
    });
    // The details editor belongs to the catalogue it opened on.
    Effect::new(move |seen: Option<Route>| {
        let now = shown.get();
        if seen.is_some_and(|seen| seen != now) {
            editing_details.set(false);
        }
        now
    });
    let screen = RwSignal::new(None);
    let importer = Importer::new();
    provide_context(importer);
    provide_context(CatalogueMenuRequest(RwSignal::new(false)));
    provide_context(DetailsEditor(editing_details));
    let (drag_over, drop) = drop_on(importer, editor);
    let panel = Memo::new(move |_| selected.with(Shown::of));
    Effect::new(move |_| {
        let editing = panel.with(|shown| shown.event().map(str::to_owned));
        published.set(editing.filter(|_| editor));
    });
    let file_path = Memo::new(move |_| match shown.get() {
        Route::File(path) => Some(path),
        _ => None,
    });
    let link = Memo::new(move |_| match shown.get() {
        Route::Link(id) => Some(id),
        _ => None,
    });
    let in_history = Memo::new(move |_| matches!(shown.get(), Route::History { .. }));
    let in_groups = Memo::new(move |_| matches!(shown.get(), Route::Groups | Route::Group(_)));
    let in_rounds = Memo::new(move |_| shown.with(Route::in_rounds));
    // They keep their value once the page leaves the history: see `HistoryPage`.
    let scope = Memo::new(move |kept: Option<&Option<String>>| match shown.get() {
        Route::History { catalogue, .. } => catalogue,
        _ => kept.cloned().flatten(),
    });
    let event = Memo::new(move |kept: Option<&Option<String>>| match shown.get() {
        Route::History { event, .. } => event,
        _ => kept.cloned().flatten(),
    });
    let picked = Memo::new(move |kept: Option<&Option<u64>>| match shown.get() {
        Route::History { version, .. } => version,
        _ => kept.copied().flatten(),
    });
    Effect::new(move |_| {
        let elsewhere = file_path.with(Option::is_some) || link.with(Option::is_some);
        if in_history.get() || in_groups.get() || in_rounds.get() || elsewhere {
            selected.set(None);
        }
    });
    view! {
        {move || files_on.get().then(|| view! { <FilesLoader config=loader_config.clone() state=files/> })}
        <Header shown/>
        <NoticeBar/>
        {move || importer.is_open().then(|| view! { <ImportDialog/> })}
        {move || if in_history.get() {
            view! { <HistoryPage scope picked event/> }.into_any()
        } else if in_groups.get() {
            view! { <GroupsPage shown/> }.into_any()
        } else if in_rounds.get() {
            view! { <RoundsPage shown/> }.into_any()
        } else {
            view! {
                <div class="browser">
                    {match current.clone() {
                        Some(current) => view! { <PublicSidebar current=Some(current)/> }.into_any(),
                        None => view! { <Sidebar shown/> }.into_any(),
                    }}
                    <Resizer side=Side::Sidebar label="Width of the catalogue list"/>
                    <div class="pane">
                        {move || match (file_path.get(), link.get()) {
                            (_, Some(id)) => view! { <LinkedCatalogue id/> }.into_any(),
                            (Some(path), None) => view! {
                                <main class="content file-pane" on:dragover=drag_over on:drop=drop><FilePane state=files path/></main>
                            }.into_any(),
                            (None, None) => view! {
                                <main class="content" on:dragover=drag_over on:drop=drop>
                                    <CataloguePage shown selected screen/>
                                </main>
                                <EventPanel selected shown=panel route=shown screen/>
                            }.into_any(),
                        }}
                    </div>
                </div>
            }
            .into_any()
        }}
    }
    .into_any()
}
