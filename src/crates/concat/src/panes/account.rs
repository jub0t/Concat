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
    /// The menu's My Hub page.
    OpenProfile,
    /// The menu's Sign out.
    SignOut,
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
            AccountMsg::OpenProfile => {
                if let Some(person) = &self.person {
                    open(&person.profile, studio);
                }
            }
            AccountMsg::SignOut => {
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
            ..Default::default()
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
    use super::shown;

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
