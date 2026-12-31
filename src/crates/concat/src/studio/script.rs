// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Who is editing the project on screen besides the person: the bar a
//! script's work puts over the editor ("live mode", #337).
//!
//! A script is attached from its first call on the project on screen until
//! it closes the project, the server stops, or the person presses the bar's
//! Stop, which turns the Automation page's live switch off. The bar covers
//! nothing and takes no keys: the person keeps working beside the script.

use super::*;

impl Studio {
    /// A script has started editing `path`, the project on screen.
    pub(crate) fn script_attached(&mut self, path: &str) {
        let showing = self
            .session
            .as_ref()
            .is_some_and(|session| same_folder(session.path(), path));
        if !showing || self.script.is_some() {
            return;
        }
        log::info!("live: a script is editing {}", file_name_of(path));
        self.script = Some(path.to_owned());
    }

    /// The script is done with `path`, or with whatever it was editing
    /// when `path` is `None`.
    pub(crate) fn script_detached(&mut self, path: Option<&str>) {
        let done = match (&self.script, path) {
            (Some(editing), Some(path)) => same_folder(editing, path),
            (Some(_), None) => true,
            (None, _) => false,
        };
        if done && let Some(editing) = self.script.take() {
            log::info!("live: the script is done with {}", file_name_of(&editing));
        }
    }

    pub(super) fn script_bar_data(&self) -> crate::ui::ScriptBarData {
        match &self.script {
            Some(path) => crate::ui::ScriptBarData {
                open: true,
                message: tf("studio.scriptBarMessage", &[&file_name_of(path)]).into(),
            },
            None => crate::ui::ScriptBarData::default(),
        }
    }
}
