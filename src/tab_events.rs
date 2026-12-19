/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::{collections::HashSet, hash::Hash};

/// Delegate notifications are keyed by their WebView. Taking notifications
/// for the active page never substitutes events from a hidden or closed page.
pub struct TabEvents<Id> {
    pub crashed: HashSet<Id>,
    pub navigated: HashSet<Id>,
    pub completed: HashSet<Id>,
    pub load_changed: HashSet<Id>,
}

impl<Id> Default for TabEvents<Id> {
    fn default() -> Self {
        Self {
            crashed: HashSet::new(),
            navigated: HashSet::new(),
            completed: HashSet::new(),
            load_changed: HashSet::new(),
        }
    }
}

impl<Id: Copy + Eq + Hash> TabEvents<Id> {
    pub fn take_active(&mut self, active: Id) -> (bool, bool, bool) {
        let flags = (
            self.navigated.contains(&active),
            self.completed.contains(&active),
            !self.load_changed.is_empty(),
        );
        self.navigated.clear();
        self.completed.clear();
        self.load_changed.clear();
        flags
    }

    pub fn clear_crash(&mut self, id: Id) {
        self.crashed.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::TabEvents;

    #[test]
    fn background_completion_and_crash_do_not_follow_the_active_view() {
        let mut tabs = TabEvents::default();
        tabs.completed.insert(3);
        tabs.navigated.insert(3);
        tabs.load_changed.insert(3);
        tabs.crashed.insert(3);
        assert_eq!(tabs.take_active(4), (false, false, true));
        assert!(!tabs.crashed.contains(&4));
        assert!(tabs.crashed.contains(&3));
        tabs.clear_crash(4);
        assert!(tabs.crashed.contains(&3));
        tabs.clear_crash(3);
        assert!(!tabs.crashed.contains(&3));
    }

    #[test]
    fn the_active_views_notifications_are_consumed_once() {
        let mut tabs = TabEvents::default();
        tabs.navigated.insert(4);
        tabs.completed.insert(4);
        tabs.load_changed.insert(4);
        assert_eq!(tabs.take_active(4), (true, true, true));
        assert_eq!(tabs.take_active(4), (false, false, false));
    }
}
