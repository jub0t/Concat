// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The Text page's shelf: every look a title can be given, each a picture
//! of its own words painted by the title painter, so a card is what lands
//! on the timeline. Narrowed here by shelf and by search, as the effect
//! libraries are.

use super::*;
use crate::ui::{Look, LookStyles};

/// The Text page's place in `Studio::library`, after `SHELF_KINDS`'.
const SHELF: usize = 4;

/// How many cards are handed to the window at a time while they are
/// painted: each is a redraw of the page.
const BATCH: usize = 24;

/// The cards' pictures.
#[derive(Default)]
pub struct TextShelf {
    /// By preset id. One painted again takes the place of the one before.
    pictures: HashMap<String, slint::Image>,
    /// The page was opened this launch: nothing is painted before it is.
    shown: bool,
    painting: bool,
    /// The presets changed while they were being painted.
    again: bool,
    /// Every look of the library is on this computer.
    here: bool,
    pub(super) fetch: Fetch,
}

/// How asking the library for what is not here yet went, this launch.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Fetch {
    #[default]
    Unasked,
    /// How much is done, 0 to 1.
    Under(f32),
    Done,
    Failed,
}

impl TextShelf {
    /// What the page says of the library's looks: nothing once they are
    /// here, whatever is being fetched or could not be.
    fn note(&self) -> LookStyles {
        match self.fetch {
            _ if self.here => LookStyles::Here,
            Fetch::Under(_) => LookStyles::Downloading,
            Fetch::Done => LookStyles::Here,
            Fetch::Failed => LookStyles::Failed,
            Fetch::Unasked => LookStyles::Unasked,
        }
    }
}

type Pixels = slint::SharedPixelBuffer<slint::Rgb8Pixel>;

impl Studio {
    /// The Text page came up: its cards are painted, the first time.
    pub fn show_text_shelf(&mut self) {
        if !self.text_shelf.shown {
            self.text_shelf.shown = true;
            self.paint_text_cards();
        }
        // The connection may be back since.
        if self.text_shelf.note() == LookStyles::Failed {
            self.sync_library();
        }
    }

    /// Asks for the library's looks, from the page's own button: pressing
    /// it turns the library on where it was off.
    pub fn download_styles(&mut self) {
        if !self.prefs.syncs_library() {
            self.prefs.library_sync = Some(true);
            self.prefs.save(&self.host.dirs);
        }
        self.sync_library();
    }

    /// Looks again at whether the library's looks are all here.
    pub(super) fn count_styles(&mut self) {
        self.text_shelf.here = concat_host::packs::texts_are_here(&self.host.dirs);
    }

    pub(super) fn publish_styles_note(&self, app: &App) {
        let look = app.global::<Look>();
        look.set_styles(self.text_shelf.note());
        if let Fetch::Under(done) = self.text_shelf.fetch {
            look.set_downloaded(done);
        }
    }

    /// Paints every preset's card on a thread of its own, a batch at a
    /// time. One painted before is read back from the previews folder, so
    /// it is only the first time that takes a moment.
    pub(super) fn paint_text_cards(&mut self) {
        if !self.text_shelf.shown {
            return;
        }
        if self.text_shelf.painting {
            self.text_shelf.again = true;
            return;
        }
        let looks: Vec<(String, Title, Option<std::path::PathBuf>)> = self
            .text_presets
            .iter()
            .map(|preset| {
                (
                    preset.id.clone(),
                    self.title_of_preset(preset),
                    preset.font.clone(),
                )
            })
            .collect();
        let dirs = self.host.dirs.clone();
        let spawned = std::thread::Builder::new()
            .name("concat text cards".to_owned())
            .spawn(move || {
                // A painter of its own: the library's fonts are read for
                // the cards, and let go of with it.
                let titles = concat_host::titles::Titles::new(&dirs);
                for some in looks.chunks(BATCH) {
                    let painted: Vec<(String, Pixels)> = some
                        .iter()
                        .filter_map(|(id, look, font)| {
                            let card = titles.text_card(look, font.as_deref());
                            match card.and_then(|path| pixels_at(&path)) {
                                Ok(pixels) => Some((id.clone(), pixels)),
                                Err(why) => {
                                    log::warn!("text: the card of {id} was not painted: {why}");
                                    None
                                }
                            }
                        })
                        .collect();
                    crate::host::on_ui(move |studio, _, _| {
                        let painted = painted
                            .into_iter()
                            .map(|(id, pixels)| (id, slint::Image::from_rgb8(pixels)));
                        studio.text_shelf.pictures.extend(painted);
                    });
                }
                crate::host::on_ui(|studio, _, _| {
                    studio.text_shelf.painting = false;
                    if std::mem::take(&mut studio.text_shelf.again) {
                        studio.paint_text_cards();
                    }
                });
            });
        match spawned {
            Ok(_) => self.text_shelf.painting = true,
            Err(error) => log::warn!("text: wanted a thread for the cards and got none: {error}"),
        }
    }

    /// The shelves, and the cards the search and the shelf let through.
    pub(super) fn publish_text_shelf(&self, models: &Models) {
        let mut groups: Vec<&str> = Vec::new();
        for preset in &self.text_presets {
            if !groups.contains(&preset.category.as_str()) {
                groups.push(&preset.category);
            }
        }
        let view = &self.library[SHELF];
        let query = view.query.trim().to_lowercase();
        let group = usize::try_from(view.group)
            .ok()
            .and_then(|index| groups.get(index).copied());
        let cards = self
            .text_presets
            .iter()
            .filter(|preset| {
                if query.is_empty() {
                    group.is_none_or(|group| preset.category == group)
                } else {
                    // Across every shelf, as the effect libraries search.
                    finds(preset, &query)
                }
            })
            .map(|preset| self.text_card(preset))
            .collect();
        sync(&models.text_cards, cards);
        sync(
            &models.text_groups,
            groups
                .into_iter()
                .map(|group| match group {
                    presets::OWN_SHELF => t("textPanel.myStyles").into(),
                    group => group.into(),
                })
                .collect(),
        );
    }

    /// A preset's card.
    pub(super) fn text_card(&self, preset: &TextPreset) -> TextCardData {
        TextCardData {
            id: preset.id.as_str().into(),
            name: preset.name.as_str().into(),
            art: self
                .text_shelf
                .pictures
                .get(&preset.id)
                .cloned()
                .unwrap_or_default(),
            own: preset.category == presets::OWN_SHELF,
        }
    }
}

/// Whether every word of `query`, in lower case, is somewhere in what a
/// preset is called, is for, says or is set in.
pub(super) fn finds(preset: &TextPreset, query: &str) -> bool {
    let about = [
        &preset.name,
        &preset.category,
        &preset.language,
        &preset.style.content,
        &preset.style.font_family,
    ]
    .into_iter()
    .chain(&preset.tags)
    .map(|text| text.to_lowercase())
    .collect::<Vec<_>>();
    query
        .split_whitespace()
        .all(|word| about.iter().any(|text| text.contains(word)))
}

/// A card's picture, read into what the window draws.
fn pixels_at(path: &std::path::Path) -> Result<Pixels, String> {
    let picture = image::open(path).map_err(|error| error.to_string())?;
    let picture = picture.into_rgb8();
    Ok(Pixels::clone_from_slice(
        picture.as_raw(),
        picture.width(),
        picture.height(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_reads_a_presets_name_shelf_words_tags_and_font() {
        let preset = |text: &str| presets::parse(text, None).expect("it reads");
        let sign = preset(
            "id = \"t.sign\"\nname = \"Amber Bulb\"\ncategory = \"Neon\"\ntags = [\"night\"]\n\
             [style]\ncontent = \"Diner\"\nfontFamily = \"Lobster\"\n",
        );
        let plain = preset("id = \"t.plain\"\nname = \"Plain\"\nlanguage = \"Japanese\"\n");
        for query in [
            "amber",
            "neon",
            "diner",
            "night",
            "lobster",
            "latin",
            "bulb neon",
        ] {
            assert!(finds(&sign, query), "{query} finds nothing");
            assert!(!finds(&plain, query), "{query} finds the other");
        }
        assert!(finds(&plain, "japanese plain"));
        assert!(!finds(&plain, "japanese neon"), "every word counts");
    }

    /// The page says how the download is going only while looks are missing.
    #[test]
    fn the_note_is_there_while_looks_are_missing() {
        let note = |here, fetch| {
            TextShelf {
                here,
                fetch,
                ..TextShelf::default()
            }
            .note()
        };
        assert_eq!(note(false, Fetch::Unasked), LookStyles::Unasked);
        assert_eq!(note(false, Fetch::Under(0.5)), LookStyles::Downloading);
        assert_eq!(note(false, Fetch::Failed), LookStyles::Failed);
        assert_eq!(note(false, Fetch::Done), LookStyles::Here);
        for fetch in [Fetch::Unasked, Fetch::Under(0.5), Fetch::Failed] {
            assert_eq!(note(true, fetch), LookStyles::Here);
        }
    }
}
