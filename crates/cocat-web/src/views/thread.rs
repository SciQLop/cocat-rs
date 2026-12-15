//! The discussion under an event: its messages, read from the project as it syncs, and a
//! box to post one. The server writes the messages, so viewers post too.

use cocat_core::model::{self, Message};
use cocat_core::role::Role;
use leptos::ev::KeyboardEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::history::when_text;
use crate::mention_input::{complete, suggestions};
use crate::state::Room;
use crate::views::history::offset;

type Config = std::sync::Arc<crate::session::RoomConfig>;

#[component]
pub fn Thread(uuid: String) -> impl IntoView {
    let room = expect_context::<Room>();
    if cocat_core::room_id::is_public_id(&room.config.room_id) {
        return ().into_any();
    }
    let config = StoredValue::new(room.config.clone());
    let (me, owner) = (
        room.config.user_email.clone(),
        room.config.role == Role::Owner,
    );
    let event = StoredValue::new(uuid.clone());
    let messages = Memo::new({
        let room = room.clone();
        move |_| room.read(|txn| model::thread(txn, &uuid))
    });
    see_my_mentions(config, event, messages, me.clone());
    let people = LocalResource::new(move || {
        let config = config.get_value();
        async move { api::people(&config).await.unwrap_or_default() }
    });
    let draft = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let post = move || {
        let text = draft.get_untracked();
        if text.trim().is_empty() || sending.get_untracked() {
            return;
        }
        sending.set(true);
        spawn_local(async move {
            let posted = api::post_message(&config.get_value(), &event.get_value(), &text).await;
            match posted {
                Ok(()) => {
                    draft.set(String::new());
                    error.set(None);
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
        let mine = message.author == me || owner;
        message_view(message, mine, config, error)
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
) -> impl IntoView {
    let when = when_text(message.at, offset(message.at));
    if message.deleted {
        return view! { <li class="message deleted quiet">{format!("Message deleted · {when}")}</li> }
            .into_any();
    }
    let id = message.id.clone();
    let delete = move |_| {
        let id = id.clone();
        spawn_local(async move {
            if let Err(failed) = api::delete_message(&config.get_value(), &id).await {
                error.set(Some(failed.to_string()));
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

/// Once the visitor sees a message that mentions them, Home stops listing its mentions.
fn see_my_mentions(
    config: StoredValue<Config>,
    event: StoredValue<String>,
    messages: Memo<Vec<Message>>,
    me: String,
) {
    Effect::new(move |told: Option<bool>| {
        if told == Some(true) {
            return true;
        }
        let mentioned = messages.with(|messages| {
            messages
                .iter()
                .any(|message| message.mentions.contains(&me))
        });
        if mentioned {
            spawn_local(async move {
                let _ = api::see_mentions(&config.get_value(), &event.get_value()).await;
            });
        }
        mentioned
    });
}
