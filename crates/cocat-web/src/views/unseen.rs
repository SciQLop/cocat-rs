//! The events others changed since the visitor's visit before this one: the table marks
//! them until the visitor opens them.

use std::collections::HashSet;

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::rows::Row;
use crate::state::Room;
use crate::sync::Status;

#[derive(Clone, Copy)]
pub struct Unseen(RwSignal<HashSet<String>>);

impl Unseen {
    /// Asks the server once, when the socket first goes live: it moved the last visit to
    /// the previous one on accepting it, and would again on a reconnect.
    pub fn provide(room: &Room, selected: RwSignal<Option<Row>>) {
        let unseen = Unseen(RwSignal::new(HashSet::new()));
        provide_context(unseen);
        if cocat_core::room_id::is_public_id(&room.config.room_id) {
            return;
        }
        let (config, status) = (room.config.clone(), room.status);
        Effect::new(move |asked: Option<bool>| {
            if asked == Some(true) || status.get() != Status::Live {
                return asked.unwrap_or(false);
            }
            let config = config.clone();
            spawn_local(async move {
                if let Ok(events) = api::news(&config).await {
                    unseen.0.set(events.into_iter().collect());
                }
            });
            true
        });
        Effect::new(move |_| {
            let opened = selected.with(|row| row.as_ref().and_then(|row| row.uuid.clone()));
            if let Some(uuid) = opened
                && unseen.0.with_untracked(|events| events.contains(&uuid))
            {
                unseen.0.update(|events| {
                    events.remove(&uuid);
                });
            }
        });
    }

    pub fn has(self, uuid: Option<&str>) -> bool {
        uuid.is_some_and(|uuid| self.0.with(|events| events.contains(uuid)))
    }
}
