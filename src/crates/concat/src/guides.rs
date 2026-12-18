// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The guides the window carries inside itself.
//!
//! A guide is a PDF - Settings > Add-ons > Docs - and a PDF has nowhere
//! to be inside a program except as bytes, so it is embedded here and
//! written out to be opened. `docs/ADDONS.md` stays the one source to
//! edit; `scripts/make-addons-pdf.py` draws the file this carries, and the
//! file is checked in beside this module so a build needs neither Python
//! nor the network.
//!
//! Written to `<app data>/guides` rather than handed over as bytes,
//! because a viewer is given a path to a file: nothing opens a slice of a
//! program. The bytes are compared with what is there first, so opening
//! the guide twice does not rewrite the file a viewer may have open.

use concat_host::dirs::AppDirs;

/// The Add-ons guide, as `scripts/make-addons-pdf.py` drew it.
const ADDONS: &[u8] = include_bytes!("../docs/addons-guide.pdf");

/// What it is written under, which is what its source is called.
const ADDONS_FILE: &str = "addons-guide.pdf";

/// Writes the Add-ons guide out and opens it in whatever this platform
/// shows a PDF with. A file that will not be written, or a platform with
/// nothing that opens one, says why.
pub fn open_addons(dirs: &AppDirs) -> Result<(), String> {
    let folder = dirs.guides();
    let path = folder.join(ADDONS_FILE);
    let there = std::fs::read(&path).ok();
    if there.as_deref() != Some(ADDONS) {
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        std::fs::write(&path, ADDONS).map_err(|error| error.to_string())?;
    }
    crate::platform::open_file(&path)
}
