//! Where a thread works: its project folder and its connection.

use super::*;

impl App {
    /// The project a thread (or, for an empty id, the next new thread) works in.
    pub(super) fn target_project(&self, id: &str) -> Option<String> {
        let own = if id.is_empty() { self.draft.new_project.clone() } else { self.state.thread(id).and_then(|t| t.project.clone()) };
        own.filter(|p| self.state.project(p).is_some())
    }

    pub(super) fn target_connection(&self, id: &str) -> Option<String> {
        if id.is_empty() {
            return self.connection_for_new();
        }
        self.state.thread(id).map(|t| t.connection.clone()).filter(|c| self.state.connection(c).is_some())
    }

    /// Chooses the project and/or connection of a thread that has not started yet, and always of
    /// the next new thread. The agent of an empty thread is restarted so it works in the new place.
    pub(super) fn set_target(&mut self, id: &str, project: Option<Option<String>>, connection: Option<String>) {
        if let Some(p) = &project {
            self.draft.new_project = p.clone();
        }
        if let Some(c) = &connection {
            self.draft.new_connection = Some(c.clone());
            self.state.last_agent = Some(c.clone());
        }
        self.dirty = true;
        if id.is_empty() {
            return;
        }
        let Some(t) = self.state.thread_mut(id) else { return };
        if !t.items.is_empty() || t.busy {
            return;
        }
        if let Some(p) = project {
            t.project = p;
        }
        let connection_changed = connection.as_ref().is_some_and(|c| *c != t.connection);
        if let Some(c) = connection {
            t.connection = c;
        }
        let was_open = t.live || t.connecting;
        t.live = false;
        t.connecting = false;
        t.takes_images = None;
        t.session = None;
        t.choices = Default::default();
        if connection_changed {
            t.chosen = Default::default();
        }
        if was_open {
            self.backend.send(Cmd::Close { thread: id.to_string() });
        }
        self.started.remove(id);
    }

}
