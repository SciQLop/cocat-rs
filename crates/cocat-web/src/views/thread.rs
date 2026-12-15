//! The discussion under an event. Messages are a server feature, outside the project's
//! document: the panel reads the thread when it opens, again every half minute while open,
//! and after the visitor posts or deletes. The table reads the counts.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use cocat_core::role::Role;
use leptos::ev::KeyboardEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, Message};
use crate::history::when_text;
use crate::mention_input::{complete, suggestions};
use crate::session::RoomConfig;
use crate::state::Room;
use crate::views::history::offset;

const REFRESH: Duration = Duration::from_secs(30);

type Config = Arc<RoomConfig>;

/// How many messages each event of the project has, for the table.
#[derive(Clone, Copy)]
pub struct MessageCounts {
    counts: RwSignal<HashMap<String, usize>>,
    config: StoredValue<Option<Config>>,
}

impl MessageCounts {
    /// Asks once now; a public project has no messages.
    pub fn provide(room: &Room) {
        let private = !cocat_core::room_id::is_public_id(&room.config.room_id);
        let counts = MessageCounts {
            counts: RwSignal::new(HashMap::new()),
            config: StoredValue::new(private.then(|| room.config.clone())),
        };
        provide_context(counts);
        counts.reload();
    }

    pub fn reload(self) {
        let Some(config) = self.config.get_value() else {
            return;
        };
        spawn_local(async move {
            if let Ok(counts) = api::message_counts(&config).await {
                self.counts.try_set(counts);
            }
        });
    }

    pub fn of(self, event: Option<&str>) -> usize {
        event.map_or(0, |event| {
            self.counts
                .with(|counts| counts.get(event).copied().unwrap_or(0))
        })
    }
}

#[component]
pub fn Thread(uuid: String) -> impl IntoView {
    let room = expect_context::<Room>();
    let Some(counts) = use_context::<MessageCounts>() else {
        return ().into_any();
    };
    if cocat_core::room_id::is_public_id(&room.config.room_id) {
        return ().into_any();
    }
    let config = StoredValue::new(room.config.clone());
    let (me, owner) = (
        room.config.user_email.clone(),
        room.config.role == Role::Owner,
    );
    let event = StoredValue::new(uuid);
    let messages = RwSignal::new(Vec::<Message>::new());
    let error = RwSignal::new(None::<String>);
    let load = move || {
        spawn_local(async move {
            match api::thread(&config.get_value(), &event.get_value()).await {
                Ok(read) => {
                    messages.try_set(read);
                }
                Err(failed) => {
                    error.try_set(Some(failed.to_string()));
                }
            }
        });
    };
    load();
    if let Ok(timer) = set_interval_with_handle(load, REFRESH) {
        on_cleanup(move || timer.clear());
    }
    let changed = move || {
        load();
        counts.reload();
    };
    let people = LocalResource::new(move || {
        let config = config.get_value();
        async move { api::people(&config).await.unwrap_or_default() }
    });
    let draft = RwSignal::new(String::new());
    let sending = RwSignal::new(false);
    let post = move || {
        let text = draft.get_untracked();
        if text.trim().is_empty() || sending.get_untracked() {
            return;
        }
        sending.set(true);
        spawn_local(async move {
            match api::post_message(&config.get_value(), &event.get_value(), &text).await {
                Ok(()) => {
                    draft.set(String::new());
                    error.set(None);
                    changed();
                }
                Err(failed) => error.set(Some(failed.to_string())),
            }
            sending.set(false);
        });
    };
    let on_key = move |key: KeyboardEvent| {
        if key.key() == "Enter" && (key.ctrl_key() || key.meta_key()) {
            key.prevent_default();
            post();
        }
    };
    let me_too = me.clone();
    let offered = move || {
        let people = people.get().unwrap_or_default();
        draft.with(|text| {
            suggestions(text, &people, &me_too)
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
    };
    let entry = move |message: Message| {
        let deletable = message.author == me || owner;
        message_view(message, deletable, config, error, changed)
    };
    view! {
        <section class="thread">
            <h3 class="section-label">"Discussion"</h3>
            <ul class="plain messages">
                <For each=move || messages.get() key=|message| (message.id.clone(), message.deleted) children=entry/>
            </ul>
            <textarea rows="2" placeholder="Write a message; @ to mention someone"
                aria-label="New message" prop:value=move || draft.get()
                on:input=move |input| draft.set(event_target_value(&input)) on:keydown=on_key></textarea>
            {move || {
                let offered = offered();
                (!offered.is_empty()).then(|| view! {
                    <ul class="plain mention-suggestions" aria-label="Mention">
                        {offered.into_iter().map(|email| {
                            let label = email.clone();
                            view! {
                                <li><button type="button" class="link-button"
                                    on:click=move |_| draft.update(|text| *text = complete(text, &email))>
                                    {format!("@{label}")}
                                </button></li>
                            }
                        }).collect_view()}
                    </ul>
                })
            }}
            <div class="thread-actions">
                <button type="button" on:click=move |_| post()
                    disabled=move || sending.get() || draft.with(|text| text.trim().is_empty())>"Post"</button>
                <span class="quiet">"Ctrl+Enter"</span>
            </div>
            {move || error.get().map(|error| view! { <p class="error">{error}</p> })}
        </section>
    }
    .into_any()
}

fn message_view(
    message: Message,
    deletable: bool,
    config: StoredValue<Config>,
    error: RwSignal<Option<String>>,
    changed: impl Fn() + Copy + 'static,
) -> impl IntoView {
    let when = when_text(message.at_ms, offset(message.at_ms));
    if message.deleted {
        return view! { <li class="message deleted quiet">{format!("Message deleted · {when}")}</li> }
            .into_any();
    }
    let id = message.id.clone();
    let delete = move |_| {
        let id = id.clone();
        spawn_local(async move {
            match api::delete_message(&config.get_value(), &id).await {
                Ok(()) => changed(),
                Err(failed) => error.set(Some(failed.to_string())),
            }
        });
    };
    view! {
        <li class="message">
            <div class="message-head">
                <strong>{message.author}</strong>
                <span class="quiet">{when}</span>
                {deletable.then(|| view! {
                    <button type="button" class="link-button remove" on:click=delete>"Delete"</button>
                })}
            </div>
            <p class="message-text">{message.text}</p>
        </li>
    }
    .into_any()
}
