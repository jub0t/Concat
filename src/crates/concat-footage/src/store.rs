// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Where facts about files are kept between runs.
//!
//! In the app's data folder rather than a project's, under a key made from
//! the file itself and not its path: a recording that is moved, renamed or
//! used in another project is still known, and one replaced in place is
//! not taken for the one before it.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use concat_host::dirs::AppDirs;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// The folder under the app's data the facts are in.
const FOLDER: &str = "footage";

/// How much of a file's start, middle and end its key is made from.
const SAMPLE: u64 = 64 * 1024;

/// Something known about a file.
pub trait Fact: Serialize + DeserializeOwned {
    /// What it is, as a file name: lower case, no spaces.
    const KIND: &'static str;
    /// Raised when the finding changes, so an older answer is found again.
    const VERSION: u32;
}

/// A file, as the store knows it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key(String);

impl Key {
    /// The key of the file at `path`: its length, with a hash of its
    /// start, middle and end. Reads 192 KB however long the file is.
    pub fn of(path: &Path) -> Result<Key, String> {
        let told = |error| format!("{}: {error}", path.display());
        let mut file = std::fs::File::open(path).map_err(told)?;
        let length = file.metadata().map_err(told)?.len();
        let mut hash = Fnv::new();
        let mut bytes = Vec::with_capacity(SAMPLE as usize);
        for at in [
            0,
            (length / 2).saturating_sub(SAMPLE / 2),
            length.saturating_sub(SAMPLE),
        ] {
            bytes.clear();
            file.seek(SeekFrom::Start(at)).map_err(told)?;
            (&mut file)
                .take(SAMPLE)
                .read_to_end(&mut bytes)
                .map_err(told)?;
            hash.eat(&bytes);
        }
        Ok(Key(format!("{length:x}-{:032x}", hash.0)))
    }
}

/// FNV-1a over 128 bits: wide enough that two recordings never share it.
struct Fnv(u128);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d)
    }

    fn eat(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u128::from(*byte);
            self.0 = self
                .0
                .wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
        }
    }
}

/// The facts kept on this machine.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// The store in the app's folders.
    pub fn open(dirs: &AppDirs) -> Store {
        Store {
            root: dirs.data.join(FOLDER),
        }
    }

    /// Where one fact is: `which` tells apart facts of one kind that
    /// depend on more than the file - the sound stream, the model.
    fn file<F: Fact>(&self, key: &Key, which: &str) -> PathBuf {
        let which: String = which
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        self.root
            .join(&key.0)
            .join(format!("{}-{which}.v{}.json", F::KIND, F::VERSION))
    }

    /// The fact, if it was found before and can be read.
    pub fn get<F: Fact>(&self, key: &Key, which: &str) -> Option<F> {
        let bytes = std::fs::read(self.file::<F>(key, which)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Keeps a fact. One that cannot be written is said in the log and
    /// found again next time: the work in hand goes on.
    pub fn put<F: Fact>(&self, key: &Key, which: &str, fact: &F) {
        if let Err(error) = self.write(&self.file::<F>(key, which), fact) {
            log::warn!("footage: {} could not be kept: {error}", F::KIND);
        }
    }

    fn write<F: Fact>(&self, file: &Path, fact: &F) -> Result<(), String> {
        static PART: AtomicU64 = AtomicU64::new(0);
        let bytes = serde_json::to_vec(fact).map_err(|error| error.to_string())?;
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        }
        // Whole or not at all: another window may be reading.
        let part = file.with_extension(format!(
            "part-{}-{}",
            std::process::id(),
            PART.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&part, bytes)
            .and_then(|()| std::fs::rename(&part, file))
            .map_err(|error| {
                let _ = std::fs::remove_file(&part);
                error.to_string()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct Note(String);
    impl Fact for Note {
        const KIND: &'static str = "note";
        const VERSION: u32 = 1;
    }
    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct Later(String);
    impl Fact for Later {
        const KIND: &'static str = "note";
        const VERSION: u32 = 2;
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("footage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_moved_is_known_and_one_replaced_is_not() {
        let dir = folder("moved");
        let store = Store::open(&AppDirs::under(&dir));
        let (a, b) = (dir.join("a.mp4"), dir.join("b.mp4"));
        std::fs::write(&a, vec![7u8; 300_000]).unwrap();
        store.put(&Key::of(&a).unwrap(), "0", &Note("said".into()));
        std::fs::rename(&a, &b).unwrap();
        let key = Key::of(&b).unwrap();
        assert_eq!(store.get(&key, "0"), Some(Note("said".into())));
        assert_eq!(store.get::<Note>(&key, "1"), None, "another stream");
        assert_eq!(store.get::<Later>(&key, "0"), None, "a newer finding");
        // The same length, one byte of its middle another.
        let mut other = vec![7u8; 300_000];
        other[150_000] = 8;
        std::fs::write(&b, other).unwrap();
        assert_eq!(store.get::<Note>(&Key::of(&b).unwrap(), "0"), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_fact_cut_short_is_found_again() {
        let dir = folder("short");
        let store = Store::open(&AppDirs::under(&dir));
        let file = dir.join("a.mp4");
        std::fs::write(&file, b"tiny").unwrap();
        let key = Key::of(&file).unwrap();
        store.put(&key, "0", &Note("whole".into()));
        let kept = store.file::<Note>(&key, "0");
        std::fs::write(&kept, b"\"who").unwrap();
        assert_eq!(store.get::<Note>(&key, "0"), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
