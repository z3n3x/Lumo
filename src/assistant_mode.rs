/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::{fs, io, path::Path};

pub struct AssistantMode {
    cancellation: Option<(async_channel::Sender<()>, async_channel::Receiver<()>)>,
}

impl Drop for AssistantMode {
    fn drop(&mut self) {
        self.set_enabled(false);
    }
}

impl AssistantMode {
    pub fn new(enabled: bool) -> Self {
        Self {
            cancellation: enabled.then(|| async_channel::bounded(1)),
        }
    }

    pub fn enabled(&self) -> bool {
        self.cancellation.is_some()
    }

    pub fn cancellation(&self) -> Option<async_channel::Receiver<()>> {
        self.cancellation.as_ref().map(|(_, rx)| rx.clone())
    }

    pub fn cancel_requests(&mut self) {
        if self.enabled() {
            self.set_enabled(false);
            self.set_enabled(true);
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled() == enabled {
            return;
        }
        if enabled {
            self.cancellation = Some(async_channel::bounded(1));
        } else if let Some((sender, _)) = self.cancellation.take() {
            sender.close();
        }
    }
}

pub fn load(path: &Path) -> bool {
    match fs::read(path) {
        Ok(value) => value == b"on\n",
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

pub fn save(path: &Path, enabled: bool) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(
        path,
        if enabled {
            b"on\n".as_slice()
        } else {
            b"off\n"
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_cancels_both_kinds_of_request_without_reusing_the_signal() {
        let mut mode = AssistantMode::new(true);
        let sidebar = mode.cancellation().unwrap();
        let selection = mode.cancellation().unwrap();
        mode.set_enabled(false);
        assert!(sidebar.is_closed());
        assert!(selection.is_closed());
        assert!(mode.cancellation().is_none());
        mode.set_enabled(true);
        assert!(!mode.cancellation().unwrap().is_closed());
        assert!(sidebar.is_closed());
    }

    #[test]
    fn saves_preferences_and_fails_closed_on_invalid_content() {
        let dir = std::env::temp_dir().join(format!("lumo-mode-test-{}", std::process::id()));
        let path = dir.join("assistant-mode.txt");
        assert!(load(&path));
        save(&path, false).unwrap();
        assert!(!load(&path));
        save(&path, true).unwrap();
        assert!(load(&path));
        fs::write(&path, b"partial").unwrap();
        assert!(!load(&path));
        fs::remove_dir_all(dir).unwrap();
    }
}
