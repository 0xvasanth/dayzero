//! Which connections there are, and which rooms they are in.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

use super::config::SlowReceiver;
use super::message::Message;

#[derive(Default)]
pub(super) struct Registry {
    connections: HashMap<Uuid, Member>,
    rooms: HashMap<String, HashSet<Uuid>>,
}

struct Member {
    queue: mpsc::Sender<Message>,
    too_slow: Arc<Notify>,
    rooms: HashSet<String>,
}

impl Registry {
    /// Add a connection, and return its id.
    pub fn add(&mut self, queue: mpsc::Sender<Message>, too_slow: Arc<Notify>) -> Uuid {
        let id = Uuid::new_v4();
        let member = Member {
            queue,
            too_slow,
            rooms: HashSet::new(),
        };
        self.connections.insert(id, member);
        id
    }

    pub fn remove(&mut self, id: Uuid) {
        if let Some(member) = self.connections.remove(&id) {
            for room in &member.rooms {
                self.forget(id, room);
            }
        }
    }

    /// Every connection.
    pub fn ids(&self) -> Vec<Uuid> {
        self.connections.keys().copied().collect()
    }

    /// Everyone in a room.
    pub fn members(&self, room: &str) -> Vec<Uuid> {
        self.rooms
            .get(room)
            .into_iter()
            .flatten()
            .copied()
            .collect()
    }

    /// Returns whether the connection is in the room now.
    pub fn join(&mut self, id: Uuid, room: &str, max_rooms: usize) -> bool {
        let Some(member) = self.connections.get_mut(&id) else {
            return false;
        };
        if member.rooms.contains(room) {
            return true;
        }
        if member.rooms.len() >= max_rooms {
            return false;
        }
        member.rooms.insert(room.to_owned());
        self.rooms.entry(room.to_owned()).or_default().insert(id);
        true
    }

    pub fn leave(&mut self, id: Uuid, room: &str) {
        if let Some(member) = self.connections.get_mut(&id)
            && member.rooms.remove(room)
        {
            self.forget(id, room);
        }
    }

    /// Take the connection off the list of the room, and the room away if it is empty.
    fn forget(&mut self, id: Uuid, room: &str) {
        if let Some(members) = self.rooms.get_mut(room) {
            members.remove(&id);
            if members.is_empty() {
                self.rooms.remove(room);
            }
        }
    }

    /// Queue a message for each of `ids`, and return how many took it.
    pub fn send(&mut self, ids: &[Uuid], message: &Message, policy: SlowReceiver) -> usize {
        let mut sent = 0;
        for id in ids {
            let Some(member) = self.connections.get(id) else {
                continue;
            };
            match (member.queue.try_send(message.clone()), policy) {
                (Ok(()), _) => sent += 1,
                (Err(mpsc::error::TrySendError::Full(_)), SlowReceiver::Disconnect) => {
                    member.too_slow.notify_one();
                    self.remove(*id);
                }
                // Skipped, or already closing.
                (Err(_), _) => {}
            }
        }
        sent
    }
}
