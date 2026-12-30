// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The account: who is signed in to the Hub, the sheet that signs someone
//! in, and the menu under the title strip's account button.
//!
//! Signing in is never asked for and never needed: nothing in the editor
//! waits on it. The host does the work (`concat_host::account`); this
//! shows it.
//!
//! The Hub is somebody else's computer, and the editor does not lean on
//! it. Every call to it runs on a thread of this module's own - not on the
//! engine's lanes, where a Hub that hangs would hold a place a waveform or
//! a download wants - and comes back as a message. A Hub that is down,
//! slow or talking nonsense leaves the button as it was and, at most, a
//! sentence in the sheet the person opened themselves.

use concat_host::account::{self, Ending, Hub, Person, Progress, SignIn, Store};

use crate::host::on_ui;
use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::studio::Studio;
use crate::ui::{AccountPhase, AccountSheetData, AvatarData};

#[derive(Debug)]
pub enum AccountMsg {
    /// The launch: ask the Hub who the kept sign-in is for.
    Recall,
    /// The Hub's answer to [`AccountMsg::Recall`].
    Recalled(Result<Option<Person>, String>),
    /// The account button, with nobody signed in.
    SignIn,
    /// The sheet's × or Cancel.
    Dismiss,
    /// The sheet's Open the browser.
    OpenBrowser,
    /// How a sign-in is going, and which one: see [`AccountPane::attempt`].
    Progress(u32, Progress),
    /// The signed-in person's picture, and the address it came from.
    Picture(String, Picture),
    /// The menu's My profile.
    OpenProfile,
    /// The menu's Creator Studio.
    OpenStudio,
    /// The menu's Account settings.
    OpenSettings,
    /// The menu's Sign out, which asks first.
    SignOut,
    /// The sheet's yes to that.
    SignOutConfirmed,
}

/// A picture read, on its way to the window: what the window makes its own
/// image of cannot leave its thread.
pub enum Picture {
    Pixels(slint::SharedPixelBuffer<slint::Rgba8Pixel>),
    Drawing(Vec<u8>),
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Picture::Pixels(_) => "Pixels",
            Picture::Drawing(_) => "Drawing",
        })
    }
}

/// Who is signed in, and the sign-in under way if there is one.
#[derive(Default)]
pub struct AccountPane {
    open: bool,
    phase: Phase,
    code: String,
    /// The page the code is typed into, and the same with the code on it.
    page: String,
    link: String,
    message: String,
    person: Option<Person>,
    /// Their picture, by its address: what the Hub shows for them.
    picture: Option<(String, slint::Image)>,
    running: Option<SignIn>,
    /// Counts sign-ins begun. A sign-in closed here goes on for as long as
    /// its last question to the Hub takes, and what it says after that -
    /// its code, its end - is about a sheet that has moved on, perhaps to
    /// another sign-in: only the newest one's word is taken.
    attempt: u32,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Asking,
    Waiting,
    Failed,
}

impl AccountPane {
    pub fn update(&mut self, msg: AccountMsg, studio: &mut Studio) {
        match msg {
            AccountMsg::Recall => {
                // The name kept from the last launch stands until the Hub
                // answers, so the button does not blink signed out first -
                // and with no network it is all there is to show.
                self.person = studio.prefs.hub_person();
                self.send_for_picture(studio);
                let store = Store::system(&studio.host.dirs);
                apart("recall", move || {
                    let result = account::signed_in(&Hub::new(), &store);
                    on_ui(move |studio, _, _| {
                        studio.handle(Msg::Account(AccountMsg::Recalled(result)));
                    });
                });
            }
            AccountMsg::Recalled(Ok(person)) => self.settle(person, studio),
            // No answer says nothing about the sign-in: it is kept, and
            // the name kept with it stays up.
            AccountMsg::Recalled(Err(why)) => {
                log::info!("account: the Hub was not asked who is signed in: {why}");
            }
            AccountMsg::SignIn => self.begin(studio),
            AccountMsg::Dismiss => {
                self.running = None;
                self.attempt = self.attempt.wrapping_add(1);
                self.open = false;
            }
            AccountMsg::OpenBrowser => {
                if !self.link.is_empty() {
                    open(&self.link, studio);
                }
            }
            // A sign-in that was closed and is only now hearing of it.
            AccountMsg::Progress(attempt, progress) if attempt != self.attempt => {
                // Approved in the instant it was closed here: nobody asked
                // for it any more, so it is handed back.
                if matches!(progress, Progress::SignedIn(_))
                    && self.running.is_none()
                    && self.person.is_none()
                {
                    let store = Store::system(&studio.host.dirs);
                    apart("sign-out", move || account::sign_out(&Hub::new(), &store));
                }
            }
            AccountMsg::Progress(_, Progress::Code(code)) => {
                self.phase = Phase::Waiting;
                self.code = code.code;
                self.page = code.page;
                self.link = code.link;
                open(&self.link, studio);
            }
            AccountMsg::Progress(_, Progress::SignedIn(person)) => {
                self.running = None;
                self.open = false;
                studio.notify(&tf("account.signedInAs", &[&person.name]), false);
                self.settle(Some(person), studio);
            }
            AccountMsg::Progress(_, Progress::Ended(ending)) => {
                self.running = None;
                self.phase = Phase::Failed;
                self.message = match ending {
                    // Closed here, which takes the sheet down and moves the
                    // count on: this one's end is not heard under its number.
                    Ending::Cancelled => return,
                    Ending::Denied => t("account.denied"),
                    Ending::Expired => t("account.expired"),
                    Ending::Suspended => t("account.suspended"),
                    // Why is in the log, where the host wrote it: an address
                    // and a socket's error are no use to the person reading
                    // the sheet.
                    Ending::Failed(_) => t("account.failed"),
                };
            }
            AccountMsg::Picture(address, picture) => {
                let wanted = self
                    .person
                    .as_ref()
                    .is_some_and(|person| person.picture.as_ref() == Some(&address));
                let image = match picture {
                    Picture::Pixels(pixels) => Ok(slint::Image::from_rgba8(pixels)),
                    Picture::Drawing(svg) => slint::Image::load_from_svg_data(&svg),
                };
                match image {
                    Ok(image) if wanted => self.picture = Some((address, image)),
                    Ok(_) => {}
                    Err(_) => log::info!("account: the picture could not be drawn"),
                }
            }
            AccountMsg::OpenStudio => open(&Hub::new().studio_page(), studio),
            AccountMsg::OpenSettings => open(&Hub::new().settings_page(), studio),
            AccountMsg::OpenProfile => {
                if let Some(person) = &self.person {
                    open(&person.profile, studio);
                }
            }
            AccountMsg::SignOut => {
                studio.confirm = Some(crate::studio::Confirm::SignOut);
            }
            AccountMsg::SignOutConfirmed => {
                self.settle(None, studio);
                studio.notify(&t("account.signedOut"), false);
                let store = Store::system(&studio.host.dirs);
                apart("sign-out", move || account::sign_out(&Hub::new(), &store));
            }
        }
    }

    /// Puts the sheet up and starts a sign-in.
    fn begin(&mut self, studio: &mut Studio) {
        self.open = true;
        self.phase = Phase::Asking;
        self.code.clear();
        self.link.clear();
        self.message.clear();
        self.attempt = self.attempt.wrapping_add(1);
        let attempt = self.attempt;
        let store = Store::system(&studio.host.dirs);
        let started = account::sign_in(Hub::new(), store, move |progress| {
            on_ui(move |studio, _, _| {
                studio.handle(Msg::Account(AccountMsg::Progress(attempt, progress)));
            });
        });
        match started {
            Ok(running) => self.running = Some(running),
            Err(why) => {
                self.phase = Phase::Failed;
                log::warn!("account: the sign-in could not start: {why}");
                self.message = t("account.failed");
            }
        }
    }

    /// Who is signed in from here on, kept for the next launch's button.
    fn settle(&mut self, person: Option<Person>, studio: &mut Studio) {
        if studio.prefs.set_hub_person(person.as_ref()) {
            studio.prefs.save(&studio.host.dirs);
        }
        self.person = person;
        if self.person.is_none() {
            account::forget_picture(&studio.host.dirs);
        }
        self.send_for_picture(studio);
    }

    /// Sees that the picture shown is the signed-in person's: read or
    /// fetched apart, and the letter stands until it is here.
    fn send_for_picture(&mut self, studio: &Studio) {
        let address = self
            .person
            .as_ref()
            .and_then(|person| person.picture.clone());
        if self.picture.as_ref().map(|(held, _)| held) == address.as_ref() {
            return;
        }
        self.picture = None;
        let Some(address) = address else {
            return;
        };
        let dirs = studio.host.dirs.clone();
        apart("picture", move || {
            let hub = Hub::new();
            let read = hub
                .picture(&dirs, &address)
                .and_then(|bytes| read_picture(bytes, hub.draws(&address)));
            match read {
                Ok(picture) => on_ui(move |studio, _, _| {
                    studio.handle(Msg::Account(AccountMsg::Picture(address, picture)));
                }),
                Err(why) => log::info!("account: the picture did not come: {why}"),
            }
        });
    }

    /// Whether the sign-in sheet is up.
    pub fn open(&self) -> bool {
        self.open
    }

    pub fn signed_in(&self) -> bool {
        self.person.is_some()
    }

    /// The signed-in person's name and their name on the Hub, for the menu.
    pub fn names(&self) -> Option<(&str, &str)> {
        self.person
            .as_ref()
            .map(|person| (person.name.as_str(), person.username.as_str()))
    }

    /// The account button's face.
    pub fn avatar(&self) -> AvatarData {
        let name = self.person.as_ref().map_or("", |person| {
            if person.name.trim().is_empty() {
                person.username.as_str()
            } else {
                person.name.as_str()
            }
        });
        AvatarData {
            letter: crate::panes::speech::avatar_letter(name).into(),
            hue: crate::panes::speech::avatar_hue(name),
            pictured: self.picture.is_some(),
            picture: self
                .picture
                .as_ref()
                .map(|(_, image)| image.clone())
                .unwrap_or_default(),
        }
    }

    pub fn data(&self) -> AccountSheetData {
        AccountSheetData {
            open: self.open,
            phase: match self.phase {
                Phase::Asking => AccountPhase::Asking,
                Phase::Waiting => AccountPhase::Waiting,
                Phase::Failed => AccountPhase::Failed,
            },
            code: self.code.as_str().into(),
            page: shown(&self.page).into(),
            message: self.message.as_str().into(),
        }
    }
}

/// A picture out of its file: a photograph cut square and made small, or
/// one the Hub drew. A drawing is only taken from the Hub, since one can
/// ask for other files to be drawn into it.
fn read_picture(bytes: Vec<u8>, from_hub: bool) -> Result<Picture, String> {
    /// Its side, in pixels: several times the button's, for any screen.
    const SIDE: u32 = 128;
    if bytes.trim_ascii_start().starts_with(b"<svg") {
        return if from_hub {
            Ok(Picture::Drawing(bytes))
        } else {
            Err("it is a drawing from somewhere else".to_owned())
        };
    }
    let picture = image::load_from_memory(&bytes).map_err(|error| error.to_string())?;
    let small = picture
        .resize_to_fill(SIDE, SIDE, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    Ok(Picture::Pixels(slint::SharedPixelBuffer::clone_from_slice(
        small.as_raw(),
        small.width(),
        small.height(),
    )))
}

/// Runs `work` on a thread of its own, for a question to the Hub. A thread
/// that will not start costs the question and nothing else.
fn apart(what: &str, work: impl FnOnce() + Send + 'static) {
    let started = std::thread::Builder::new()
        .name(format!("concat account {what}"))
        .spawn(work);
    if let Err(why) = started {
        log::warn!("account: could not start a thread to {what}: {why}");
    }
}

/// Opens `url` in the browser; an opener that will not is said, since the
/// sheet is then waiting on a page nobody is looking at.
fn open(url: &str, studio: &mut Studio) {
    if let Err(why) = crate::platform::open_link(url) {
        log::warn!("account: the browser would not open: {why}");
        studio.warn(&t("account.noBrowser"));
    }
}

/// An address as a person reads it out: `concatapp.com/device`.
fn shown(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .trim_end_matches('/')
}

#[cfg(test)]
mod tests {
    use super::{Picture, read_picture, shown};

    /// A photograph of any shape comes out square, and a drawing is taken
    /// from the Hub alone.
    #[test]
    fn a_picture_is_read_square_and_a_drawing_only_from_the_hub() {
        let mut file = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(300, 90, image::Rgb([200, 40, 40]))
            .write_to(&mut file, image::ImageFormat::Png)
            .expect("a picture");
        match read_picture(file.into_inner(), false) {
            Ok(Picture::Pixels(pixels)) => {
                assert_eq!((pixels.width(), pixels.height()), (128, 128))
            }
            other => panic!("{other:?}"),
        }
        let drawing = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec();
        assert!(matches!(
            read_picture(drawing.clone(), true),
            Ok(Picture::Drawing(_))
        ));
        assert!(read_picture(drawing, false).is_err());
        assert!(read_picture(b"<html>".to_vec(), true).is_err());
    }

    #[test]
    fn an_address_is_shown_without_its_scheme() {
        assert_eq!(
            shown("https://concatapp.com/device"),
            "concatapp.com/device"
        );
        assert_eq!(
            shown("http://127.0.0.1:3000/device/"),
            "127.0.0.1:3000/device"
        );
        assert_eq!(shown(""), "");
    }
}
