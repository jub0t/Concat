// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What the library lists beside what is on this computer. A shelf shows
//! both alike, and marks the cards of what is not here: a press on the mark
//! fetches that one thing, once, and it stays. A card used before then is
//! fetched first and used as it lands. A shelf's page can fetch everything
//! it shows at once.
//!
//! What the library lists is asked for at start and kept, so the shelves
//! are the same with no connection; see `concat_host::packs`.

use concat_host::packs::{self, Item, Shelf};

use super::*;
use crate::ui::{CardState, LibraryAsk, ShelfAwayData};

/// The Text page's place among the shelves, after `SHELF_KINDS`'.
pub(super) const TEXT: usize = 4;

/// How many things are fetched before the shelves are read again: a few
/// times over a whole library, not for every file.
const A_READING: usize = 24;

type Pixels = slint::SharedPixelBuffer<slint::Rgb8Pixel>;

/// What to do with a thing once it is here.
type Then = Box<dyn FnOnce(&mut Studio)>;

/// How asking the library what it has went, this launch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Asked {
    #[default]
    No,
    Under,
    Heard,
    Unheard,
}

/// Everything a shelf shows being fetched: how much of it is here.
#[derive(Clone, Copy, Debug)]
struct Bulk {
    shelf: usize,
    done: usize,
    of: usize,
}

#[derive(Default)]
pub struct Listed {
    /// Everything the library lists, here or not.
    items: Vec<Item>,
    /// The ids of those that are not here.
    away: HashSet<String>,
    /// Those being fetched.
    coming: HashSet<String>,
    /// The cards' pictures, by id: what a card shows until its own is
    /// painted here.
    pictures: HashMap<String, slint::Image>,
    /// The last thing used that was not here, and what was to be done.
    then: Option<(String, Then)>,
    bulk: Option<Bulk>,
    asked: Asked,
    /// Goes up when any of the above changes what a shelf shows.
    edition: u64,
    /// What each shelf shows that is not here, and how much that is to
    /// fetch, as last published.
    shown: std::cell::RefCell<[Shown; 5]>,
}

#[derive(Clone, Default)]
struct Shown {
    edition: u64,
    ids: Vec<String>,
    bytes: u64,
}

/// The place of a thing among the shelves; see `Library.views`.
fn place_of(shelf: Shelf) -> usize {
    match shelf {
        Shelf::Filter => 0,
        Shelf::Effect => 1,
        Shelf::Audio => 2,
        Shelf::Transition => 3,
        Shelf::Text => TEXT,
    }
}

impl Listed {
    pub(super) fn edition(&self) -> u64 {
        self.edition
    }

    /// What the shelf shows that is not here, with how each is doing.
    pub(super) fn away(&self, shelf: usize) -> impl Iterator<Item = (&Item, CardState)> {
        self.items
            .iter()
            .filter(move |item| place_of(item.shelf) == shelf && self.away.contains(&item.id))
            .map(|item| {
                let state = if self.coming.contains(&item.id) {
                    CardState::Coming
                } else {
                    CardState::Away
                };
                (item, state)
            })
    }

    pub(super) fn picture(&self, id: &str) -> Option<slint::Image> {
        self.pictures.get(id).cloned()
    }

    fn lists(&self, shelf: usize) -> bool {
        self.items.iter().any(|item| place_of(item.shelf) == shelf)
    }

    /// Notes what a shelf shows that is not here.
    pub(super) fn show(&self, dirs: &concat_host::AppDirs, shelf: usize, ids: Vec<String>) {
        let shown = &mut self.shown.borrow_mut()[shelf];
        if shown.edition == self.edition && shown.ids == ids {
            return;
        }
        let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let items = self
            .items
            .iter()
            .filter(|item| wanted.contains(item.id.as_str()));
        *shown = Shown {
            edition: self.edition,
            bytes: packs::bytes(dirs, items),
            ids,
        };
    }
}

impl Studio {
    /// Asks the library what it has, on the long lane, and brings what is
    /// here already up to its latest version. Once a launch, when the
    /// switch in Settings is turned on, and when a page that has nothing to
    /// show asks again; nothing is asked while the switch is off
    /// (`Preferences::library_sync`), and the shelves go by what was kept.
    pub fn sync_library(&mut self) {
        if self.listed.asked == Asked::Under {
            return;
        }
        let asks = self.prefs.syncs_library();
        if asks {
            self.listed.asked = Asked::Under;
            self.listed.edition += 1;
        }
        let dirs = self.host.dirs.clone();
        crate::host::spawn_long(
            move || {
                // What was kept shows at once, before anything is asked.
                let items = packs::listing(&dirs);
                tell_listing(&dirs, items.clone());
                if !asks {
                    return Asked::No;
                }
                let hub = concat_host::account::Hub::new();
                let synced = match packs::sync(&hub, &dirs) {
                    Ok(synced) => synced,
                    Err(why) => {
                        log::info!("library: not brought level this launch: {why}");
                        return Asked::Unheard;
                    }
                };
                log::info!(
                    "library: {} packs listed, {} taken",
                    synced.listed,
                    synced.taken
                );
                let items = packs::listing(&dirs);
                tell_listing(&dirs, items.clone());
                let behind = packs::behind(&dirs, &items);
                if !behind.is_empty() {
                    let missed = packs::fetch_items(&hub, &dirs, &behind, &|_| {});
                    log::info!(
                        "library: {} brought to their latest version",
                        behind.len() - missed
                    );
                }
                if synced.changed || !behind.is_empty() {
                    tell_arrived(&dirs, &items, true, true);
                }
                Asked::Heard
            },
            |studio, _, _, asked| {
                studio.listed.asked = asked;
                studio.listed.edition += 1;
                studio.fetch_card_pictures(false);
                if studio.text_shelf.is_shown() {
                    studio.fetch_card_pictures(true);
                }
            },
        );
    }

    /// Asks again, from a page's own button: pressing it turns the library
    /// on where it was off.
    pub fn ask_library(&mut self) {
        if !self.prefs.syncs_library() {
            self.prefs.library_sync = Some(true);
            self.prefs.save(&self.host.dirs);
        }
        self.sync_library();
    }

    /// The connection may be back since the library did not answer.
    pub(super) fn ask_library_again(&mut self) {
        if self.listed.asked == Asked::Unheard {
            self.sync_library();
        }
    }

    /// Fetches the pictures of the cards of what is not here, the titles'
    /// or everything else's, and reads those that came before.
    pub(super) fn fetch_card_pictures(&mut self, text: bool) {
        let items: Vec<Item> = self
            .listed
            .items
            .iter()
            .filter(|item| {
                (item.shelf == Shelf::Text) == text
                    && self.listed.away.contains(&item.id)
                    && !self.listed.pictures.contains_key(&item.id)
            })
            .cloned()
            .collect();
        if items.is_empty() {
            return;
        }
        let all = self.listed.items.clone();
        let asks = self.prefs.syncs_library();
        let dirs = self.host.dirs.clone();
        crate::host::spawn_long(
            move || {
                show_pictures(&dirs, &items);
                if asks {
                    let hub = concat_host::account::Hub::new();
                    for some in items.chunks(A_READING) {
                        let came = std::sync::Mutex::new(Vec::new());
                        packs::fetch_pictures(&hub, &dirs, some, &all, &|id| {
                            if let Ok(mut came) = came.lock() {
                                came.push(id.to_owned());
                            }
                        });
                        let came = came.into_inner().unwrap_or_default();
                        let some: Vec<Item> = some
                            .iter()
                            .filter(|item| came.contains(&item.id))
                            .cloned()
                            .collect();
                        show_pictures(&dirs, &some);
                    }
                }
            },
            |_, _, _, ()| {},
        );
    }

    /// Fetches the library's fonts the open project is set in and this
    /// computer lacks, as when it was made on another one. Until they are
    /// here its titles are drawn in a plain face.
    pub(super) fn fetch_project_fonts(&mut self) {
        if self.session.is_none() || !self.prefs.syncs_library() || self.listed.items.is_empty() {
            return;
        }
        let missing: Vec<String> = self
            .doc()
            .fonts
            .iter()
            .map(|font| font.path.clone())
            .filter(|path| !path.is_empty() && !std::path::Path::new(path).is_file())
            .collect();
        if missing.is_empty() {
            return;
        }
        let items = self.listed.items.clone();
        let dirs = self.host.dirs.clone();
        crate::host::spawn_long(
            move || {
                let hub = concat_host::account::Hub::new();
                let came = packs::fetch_fonts(&hub, &dirs, &items, &missing);
                if came > 0 {
                    log::info!("library: {came} of the project's fonts fetched");
                }
                (came > 0).then(|| presets::installed_fonts(&dirs))
            },
            |studio, _, _, fonts| {
                if let Some(fonts) = fonts {
                    studio.fonts_arrived(fonts);
                }
            },
        );
    }

    /// Fonts landed: the picker offers them, and titles that were waiting
    /// for one are painted again in it.
    fn fonts_arrived(&mut self, fonts: Vec<(String, String)>) {
        self.installed_fonts = fonts;
        self.flat = None;
        // Tried without the font, on a document that has not changed since.
        self.titles_tried = None;
        self.request_preview();
    }

    /// Whether `id` is something of the library's that is not here: when it
    /// is, it is fetched, and `then` done once it has come. Only the last
    /// thing asked for this way is: pressing one card and then another
    /// means the other.
    pub(super) fn fetch_first(
        &mut self,
        id: &str,
        then: impl FnOnce(&mut Studio) + 'static,
    ) -> bool {
        if !self.listed.away.contains(id) {
            return false;
        }
        self.listed.then = Some((id.to_owned(), Box::new(then)));
        self.fetch_listed(&[id.to_owned()]);
        true
    }

    /// Fetches one thing: a press on its card's mark.
    pub fn library_fetch(&mut self, id: &str) {
        self.fetch_listed(&[id.to_owned()]);
    }

    /// Fetches everything a shelf shows that is not here.
    pub fn library_fetch_all(&mut self, shelf: i32) {
        let Ok(shelf) = usize::try_from(shelf) else {
            return;
        };
        let shown = self.listed.shown.borrow();
        let Some(ids) = shown.get(shelf).map(|shown| shown.ids.clone()) else {
            return;
        };
        drop(shown);
        if self.listed.bulk.is_some() || ids.is_empty() {
            return;
        }
        self.listed.bulk = Some(Bulk {
            shelf,
            done: 0,
            of: ids.len(),
        });
        self.fetch_listed(&ids);
    }

    /// Fetches a dozen of the library's text styles this computer does not
    /// have, whichever, then does `then`: false when it has none to give.
    pub(super) fn fetch_some_styles(
        &mut self,
        seed: u64,
        then: impl FnOnce(&mut Studio) + 'static,
    ) -> bool {
        const A_DOZEN: usize = 12;
        let away: Vec<&str> = self
            .listed
            .away(TEXT)
            .map(|(item, _)| item.id.as_str())
            .collect();
        // Far enough apart to be of different kinds: they are listed by
        // shelf.
        let step = (away.len() / A_DOZEN).max(1);
        let from = usize::try_from(seed % step as u64).unwrap_or(0);
        let ids: Vec<String> = away
            .iter()
            .skip(from)
            .step_by(step)
            .take(A_DOZEN)
            .map(|id| (*id).to_owned())
            .collect();
        let Some(last) = ids.last() else {
            return false;
        };
        self.listed.then = Some((last.clone(), Box::new(then)));
        self.fetch_listed(&ids);
        true
    }

    fn fetch_listed(&mut self, ids: &[String]) {
        let listed = &mut self.listed;
        let items: Vec<Item> = listed
            .items
            .iter()
            .filter(|item| ids.contains(&item.id) && listed.away.contains(&item.id))
            .filter(|item| !listed.coming.contains(&item.id))
            .cloned()
            .collect();
        if items.is_empty() {
            return;
        }
        listed
            .coming
            .extend(items.iter().map(|item| item.id.clone()));
        listed.edition += 1;
        let bulk = listed.bulk.is_some() && items.len() > 1;
        let dirs = self.host.dirs.clone();
        // A thread of its own: a press on one card is not to wait for a
        // shelf of others.
        let spawned = std::thread::Builder::new()
            .name("concat library".to_owned())
            .spawn(move || {
                let hub = concat_host::account::Hub::new();
                let mut missed = 0;
                for some in items.chunks(A_READING) {
                    let gone = packs::fetch_items(&hub, &dirs, some, &|_| {
                        if bulk {
                            crate::host::on_ui(|studio, _, _| {
                                if let Some(bulk) = &mut studio.listed.bulk {
                                    bulk.done += 1;
                                }
                            });
                        }
                    });
                    missed += gone;
                    let text = some.iter().any(|item| item.shelf == Shelf::Text);
                    let packages = some.iter().any(|item| item.shelf != Shelf::Text);
                    tell_arrived(&dirs, some, packages, text);
                    // The rest would go the same way.
                    if gone == some.len() {
                        missed = items.len();
                        break;
                    }
                }
                crate::host::on_ui(move |studio, _, _| studio.listed_fetched(&items, missed, bulk));
            });
        if let Err(error) = spawned {
            log::warn!("library: wanted a thread to fetch on and got none: {error}");
            self.listed.coming.clear();
            self.listed.bulk = None;
        }
    }

    /// A round of fetching is over, `missed` of `items` not here.
    fn listed_fetched(&mut self, items: &[Item], missed: usize, bulk: bool) {
        for item in items {
            self.listed.coming.remove(&item.id);
        }
        if bulk {
            self.listed.bulk = None;
        }
        self.listed.edition += 1;
        if missed > 0 {
            let message = match items {
                [one] => tf("library.failedOne", &[&one.name]),
                _ => tf("library.failedMany", &[&missed, &items.len()]),
            };
            self.notify(&message, true);
            if let Some((id, _)) = &self.listed.then
                && items.iter().any(|item| item.id == *id)
                && self.listed.away.contains(id)
            {
                self.listed.then = None;
            }
        }
    }

    /// What the pages say of the library: whether it answered, and what of
    /// each shelf is not here.
    pub(super) fn publish_listed(&self, app: &App, models: &Models) {
        let listed = &self.listed;
        let shown = listed.shown.borrow();
        let rows = shown
            .iter()
            .enumerate()
            .map(|(shelf, shown)| {
                let bulk = listed.bulk.filter(|bulk| bulk.shelf == shelf);
                ShelfAwayData {
                    count: shown.ids.len() as i32,
                    size: crate::format::bytes(shown.bytes as f32).into(),
                    done: bulk.map_or(0, |bulk| bulk.done as i32),
                    of: bulk.map_or(0, |bulk| bulk.of as i32),
                }
            })
            .collect();
        sync(&models.library_away, rows);
        // Only a library never heard from is worth a word: one that is
        // listed is on the shelves whether it answers today or not.
        let asked = match listed.asked {
            _ if listed.lists(TEXT) => LibraryAsk::Heard,
            Asked::Heard => LibraryAsk::Heard,
            Asked::Under => LibraryAsk::Asking,
            Asked::Unheard => LibraryAsk::Unheard,
            Asked::No => LibraryAsk::Off,
        };
        let library = app.global::<crate::ui::Library>();
        if library.get_asked() != asked {
            library.set_asked(asked);
        }
    }
}

/// Hands the window what the library lists and which of it is not here.
fn tell_listing(dirs: &concat_host::AppDirs, items: Vec<Item>) {
    let here = packs::here(dirs, &items);
    crate::host::on_ui(move |studio, _, _| {
        studio.listed.away = away(&items, &here);
        studio.listed.items = items;
        studio.listed.edition += 1;
        studio.fetch_project_fonts();
    });
}

/// Those of `items` neither fetched nor in the app already.
fn away(items: &[Item], here: &HashSet<String>) -> HashSet<String> {
    items
        .iter()
        .filter(|item| {
            !here.contains(&item.id)
                && (item.shelf == Shelf::Text || Catalogue::builtin().get(&item.id).is_none())
        })
        .map(|item| item.id.clone())
        .collect()
}

/// Reads what landed where it is called, hands it to the window, and has
/// done what was waiting for it.
fn tell_arrived(dirs: &concat_host::AppDirs, items: &[Item], packages: bool, text: bool) {
    let here = packs::here(dirs, items);
    if here.is_empty() && !packages {
        return;
    }
    let texts = text.then(|| (presets::all(dirs), presets::installed_fonts(dirs)));
    crate::host::on_ui(move |studio, _, _| {
        if let Some((found, fonts)) = texts {
            studio.text_presets = found;
            studio.fonts_arrived(fonts);
            studio.paint_text_cards();
        }
        if packages {
            studio.reload_packages(false);
            studio.refresh_art();
        }
        for id in &here {
            studio.listed.away.remove(id);
            studio.listed.coming.remove(id);
        }
        studio.listed.edition += 1;
        if let Some((_, then)) = studio.listed.then.take_if(|(id, _)| here.contains(id)) {
            then(studio);
        }
    });
}

/// Reads the pictures of `items` that are here and hands them over.
fn show_pictures(dirs: &concat_host::AppDirs, items: &[Item]) {
    let read: Vec<(String, Pixels)> = items
        .iter()
        .filter_map(|item| {
            let place = item.picture(dirs).filter(|place| place.is_file())?;
            match text_shelf::pixels_at(&place) {
                Ok(pixels) => Some((item.id.clone(), pixels)),
                Err(why) => {
                    log::warn!("library: the picture of {} does not read: {why}", item.id);
                    None
                }
            }
        })
        .collect();
    if read.is_empty() {
        return;
    }
    crate::host::on_ui(move |studio, _, _| {
        let read = read
            .into_iter()
            .map(|(id, pixels)| (id, slint::Image::from_rgb8(pixels)));
        studio.listed.pictures.extend(read);
        studio.listed.edition += 1;
    });
}

/// Whether every word of `query`, in lower case, is somewhere in what a
/// thing of the library's is called, is for or is tagged with.
pub(super) fn finds(item: &Item, query: &str) -> bool {
    let about: Vec<String> = [&item.name, &item.category]
        .into_iter()
        .chain(&item.tags)
        .map(|text| text.to_lowercase())
        .collect();
    query
        .split_whitespace()
        .all(|word| about.iter().any(|text| text.contains(word)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A library that lists `things`: an id, the kind of thing, its name
    /// and its shelf. None of it is here.
    fn listing(things: &[(&str, &str, &str, &str)]) -> Listed {
        let sha = "0".repeat(64);
        let packages: Vec<_> = things
            .iter()
            .map(|(id, kind, name, category)| {
                serde_json::json!({
                    "id": id, "kind": kind, "name": name, "category": category,
                    "version": 1, "tags": ["Lobster"],
                    "item": {
                        "path": format!("/api/app/v1/library/doc/library/item/{sha}.json"),
                        "sha256": sha, "bytes": 1000,
                    },
                })
            })
            .collect();
        let items = packs::read(
            serde_json::json!({ "format": 2, "packages": packages })
                .to_string()
                .as_bytes(),
        )
        .expect("a catalogue");
        Listed {
            away: away(&items, &HashSet::new()),
            items,
            ..Listed::default()
        }
    }

    fn view(query: &str) -> LibraryView {
        LibraryView {
            query: query.to_owned(),
            ..LibraryView::default()
        }
    }

    fn shelf(listed: &Listed, view: &LibraryView) -> Vec<(String, CardState)> {
        let (groups, entries) = shelves(
            Some(0),
            SHELF_KINDS[0],
            view,
            &[],
            &std::cell::RefCell::default(),
            &HashMap::new(),
            listed,
            |_| true,
        );
        assert!(groups.iter().any(|group| group == "Seaside"), "its shelf");
        entries
            .into_iter()
            .map(|entry| (entry.id.to_string(), entry.state))
            .collect()
    }

    /// What is not here stands on its shelf among what is, marked, and says
    /// when it is on its way; what the app has already is there once.
    #[test]
    fn a_shelf_shows_what_is_here_and_what_is_not() {
        let mono = "concat.mono";
        assert!(Catalogue::builtin().get(mono).is_some(), "it ships");
        let mut listed = listing(&[
            ("concat.test-tide", "filter", "Tide", "Seaside"),
            ("concat.test-drum", "audio", "Drum", "Seaside"),
            (mono, "filter", "Mono", "Mono"),
        ]);
        let shown = shelf(&listed, &view(""));
        let state = |shown: &[(String, CardState)], id: &str| {
            let found: Vec<_> = shown.iter().filter(|(held, _)| held == id).collect();
            assert!(found.len() < 2, "{id} is there twice");
            found.first().map(|(_, state)| *state)
        };
        assert_eq!(state(&shown, "concat.test-tide"), Some(CardState::Away));
        assert_eq!(state(&shown, mono), Some(CardState::Here));
        assert_eq!(state(&shown, "concat.test-drum"), None, "another shelf's");

        listed.coming.insert("concat.test-tide".to_owned());
        let shown = shelf(&listed, &view(""));
        assert_eq!(state(&shown, "concat.test-tide"), Some(CardState::Coming));
        for query in ["tide", "seaside", "lobster tide"] {
            assert!(state(&shelf(&listed, &view(query)), "concat.test-tide").is_some());
        }
        assert!(state(&shelf(&listed, &view("mountain")), "concat.test-tide").is_none());
    }

    /// How much a shelf has to fetch is what it shows, narrowed as it is.
    #[test]
    fn a_shelf_counts_what_it_shows() {
        let dirs = concat_host::AppDirs::under(std::path::Path::new("no such folder"));
        let mut listed = listing(&[
            ("concat.test-one", "text", "One", "Neon"),
            ("concat.test-two", "text", "Two", "Neon"),
        ]);
        let shown = |listed: &Listed| {
            let shown = &listed.shown.borrow()[TEXT];
            (shown.ids.len(), shown.bytes)
        };
        let ids = |some: &[&str]| some.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
        listed.show(&dirs, TEXT, ids(&["concat.test-one", "concat.test-two"]));
        assert_eq!(shown(&listed), (2, 2000));
        listed.show(&dirs, TEXT, ids(&["concat.test-two"]));
        assert_eq!(shown(&listed), (1, 1000));
        listed.away.clear();
        listed.edition += 1;
        listed.show(&dirs, TEXT, Vec::new());
        assert_eq!(shown(&listed), (0, 0));
    }
}
