// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A project's copies of the effect packages it uses.
//!
//! A project keeps, in [`folder`], a copy of every package its clips use
//! that did not ship with the app: the library's, and the user's own. So a
//! project copied to another computer opens there with every effect it
//! was made with, offline, and a library that has since moved on, or
//! taken an effect back, does not take the look out of an edit made with
//! it. The copies are package folders like any other, read by the
//! catalogue as [`concat_effects::Sources::carried`]: the one in hand
//! comes first unless the copy is a later version of a package the app
//! keeps itself, and the user's own packages are never stood in for.
//!
//! [`carry`] runs after each save. It copies what the document has come
//! to use, leaves alone a copy of a package this computer does not have
//! (it is someone else's, and the only one), and lets go of a copy of a
//! package the document no longer uses.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use concat_effects::Catalogue;

/// The folder in the project `root` its copies are kept in.
pub fn folder(root: &Path) -> PathBuf {
    root.join("effects")
}

/// What [`carry`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Carried {
    /// The copies written, new or changed.
    pub written: Vec<String>,
    /// The copies let go of.
    pub dropped: Vec<String>,
}

/// The copies last written, by where they went: the folder they came from
/// and its files' sizes and times then. A save that finds them the same
/// reads no file.
static WRITTEN: Mutex<Option<HashMap<PathBuf, (PathBuf, String)>>> = Mutex::new(None);

/// Brings the copies in the project `root` level with `used`, the ids of
/// the packages its document uses, as `catalogue` - the one installed,
/// [`Catalogue::builtin`] - has them. Nothing here fails a save: what
/// cannot be written is logged and tried again at the next.
pub fn carry(root: &Path, used: &BTreeSet<&str>, catalogue: &Catalogue) -> Carried {
    let kept = folder(root);
    let mut carried = Carried::default();
    let mut keep: BTreeSet<String> = BTreeSet::new();
    for id in used {
        let Some(package) = catalogue.get(id) else {
            // Not here: a copy the project has is the only one, kept.
            keep.insert((*id).to_owned());
            continue;
        };
        let Some(source) = package.folder.as_deref() else {
            // It ships with the app.
            continue;
        };
        let name = package.id().to_owned();
        let target = kept.join(&name);
        keep.insert(name.clone());
        if source == target {
            continue;
        }
        let stamp = stamp(source);
        let unchanged = WRITTEN
            .lock()
            .ok()
            .and_then(|written| written.as_ref()?.get(&target).cloned())
            .is_some_and(|(from, then)| from == source && then == stamp)
            && target.is_dir();
        if unchanged {
            continue;
        }
        let same = target.is_dir()
            && crate::packs::fingerprint(source).is_some()
            && crate::packs::fingerprint(source) == crate::packs::fingerprint(&target);
        if !same {
            if let Err(error) = copy_package(source, &kept, &name) {
                log::warn!(
                    "project: the effect {name} could not be kept in the project: {error}; tried again at the next save"
                );
                continue;
            }
            carried.written.push(name);
        }
        if let Ok(mut written) = WRITTEN.lock() {
            written
                .get_or_insert_with(HashMap::new)
                .insert(target, (source.to_path_buf(), stamp));
        }
    }
    if let Ok(folders) = concat_effects::package_folders(&kept) {
        for gone in folders {
            let Some(name) = gone.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if keep.contains(name) || !gone.join("effect.toml").is_file() {
                continue;
            }
            match std::fs::remove_dir_all(&gone) {
                Ok(()) => carried.dropped.push(name.to_owned()),
                Err(error) => log::warn!(
                    "project: the copy of {name} it no longer uses could not be removed: {error}"
                ),
            }
        }
    }
    // An empty folder is not left behind.
    let _ = std::fs::remove_dir(&kept);
    if !carried.written.is_empty() || !carried.dropped.is_empty() {
        log::info!(
            "project: effects kept in the project: {} written, {} let go",
            carried.written.len(),
            carried.dropped.len()
        );
    }
    carried
}

/// Copies the files of the package `source` into `kept/name`: written
/// beside it first and swapped in whole, so a copy cut short never stands
/// as the package.
fn copy_package(source: &Path, kept: &Path, name: &str) -> std::io::Result<()> {
    let staging = kept.join(format!(".{name}.writing"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    for entry in std::fs::read_dir(source)? {
        let path = entry?.path();
        if path.is_file()
            && let Some(file) = path.file_name()
        {
            std::fs::copy(&path, staging.join(file))?;
        }
    }
    let target = kept.join(name);
    let _ = std::fs::remove_dir_all(&target);
    std::fs::rename(&staging, &target)
}

/// The names, sizes and times of the files of the package in `folder`:
/// what tells a package unchanged without reading it.
fn stamp(folder: &Path) -> String {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return String::new();
    };
    let mut files: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            let modified = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos();
            meta.is_file().then(|| {
                format!(
                    "{}:{}:{modified}",
                    entry.file_name().to_string_lossy(),
                    meta.len()
                )
            })
        })
        .collect();
    files.sort();
    files.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(dir: &Path, id: &str, version: u32) -> PathBuf {
        let folder = dir.join(id);
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(
            folder.join("effect.toml"),
            format!(
                "format = {}\n\n[effect]\nid = \"{id}\"\nname = \"{id}\"\nkind = \"filter\"\ncategory = \"Mono\"\nversion = {version}\n\n[wgsl]\nentry = \"effect.wgsl\"\n",
                concat_effects::FORMAT
            ),
        )
        .expect("manifest");
        std::fs::write(
            folder.join("effect.wgsl"),
            "fn effect(uv: vec2<f32>) -> vec4<f32> { return sample(uv); }",
        )
        .expect("shader");
        folder
    }

    /// The library's packages a project uses are kept in it, a built-in's
    /// is not; a copy of one this computer lacks stays; one no longer used
    /// goes; and the copy kept opens the project on a computer with no
    /// library, as the catalogue's carried source.
    #[test]
    fn a_project_keeps_the_effects_it_uses() {
        let home = tempfile::tempdir().expect("a folder");
        let (own, library, project) = (
            home.path().join("own"),
            home.path().join("library"),
            home.path().join("project"),
        );
        std::fs::create_dir_all(&own).expect("folder");
        std::fs::create_dir_all(&project).expect("folder");
        package(&library, "concat.from-the-library", 3);
        package(&library, "concat.unused", 1);
        // A copy the project brought from elsewhere, of a package not here.
        package(&folder(&project), "someone.elses", 1);
        package(&folder(&project), "concat.once-used", 1);
        let pass = &mut |_: &concat_effects::Package| Ok(());
        let (here, refused) = Catalogue::assemble(
            &concat_effects::Sources {
                own: &own,
                library: &library,
                carried: None,
                recalled: &[],
            },
            pass,
        );
        assert!(refused.all().next().is_none());

        let used: BTreeSet<&str> = ["concat.from-the-library", "concat.mono", "someone.elses"]
            .into_iter()
            .collect();
        let first = carry(&project, &used, &here);
        assert_eq!(first.written, ["concat.from-the-library"]);
        assert_eq!(first.dropped, ["concat.once-used"]);
        let kept = folder(&project);
        assert!(kept.join("concat.from-the-library/effect.wgsl").is_file());
        assert!(kept.join("someone.elses/effect.toml").is_file());
        assert!(
            !kept.join("concat.mono").exists(),
            "a built-in ships with every app"
        );
        assert!(!kept.join("concat.unused").exists());

        // Again, with nothing changed: nothing written.
        assert_eq!(carry(&project, &used, &here), Carried::default());

        // On a computer with no library, the project brings its effects.
        let bare = tempfile::tempdir().expect("a folder");
        let (there, _) = Catalogue::assemble(
            &concat_effects::Sources {
                own: bare.path(),
                library: &bare.path().join("library"),
                carried: Some(&kept),
                recalled: &[],
            },
            pass,
        );
        let brought = there.get("concat.from-the-library").expect("brought");
        assert!(brought.carried);
        assert_eq!(brought.manifest.effect.version, 3);
        assert!(there.get("someone.elses").is_some());

        // Saved there, its copies are what it reads, and stay as they are.
        assert_eq!(carry(&project, &used, &there), Carried::default());
        // Nothing used: every copy goes, and the folder with them.
        let none = carry(&project, &BTreeSet::new(), &there);
        assert_eq!(none.dropped, ["concat.from-the-library", "someone.elses"]);
        assert!(!kept.exists());
    }
}
