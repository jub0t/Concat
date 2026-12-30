// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The window that says a newer Concat is out, as Concat starts.
//!
//! Most people never open Settings to look, and go on meeting bugs that
//! are long fixed. So the launch looks for them, on a worker, and says
//! nothing when there is nothing to say: no network, an answer that came
//! too late, or a person already at work. It never comes up over what they
//! are doing; the next launch says it instead, at once, from the answer
//! this one kept.
//!
//! Installing is the Version page's (`panes::settings`): this window starts
//! it and shows how far it is.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use concat_host::updates::{self, PackageKind, Release, Standing, Version};

use crate::host::spawn_long;
use crate::i18n::tf;
use crate::panes::Msg;
use crate::panes::settings::SettingsMsg;
use crate::platform;
use crate::prefs::UpdatePutOff;
use crate::studio::Studio;
use crate::ui::UpdateSheetData;

/// How long after the launch the window may still come up. Past it the
/// person is at work.
const WELCOME: Duration = Duration::from_secs(20);

/// How long Later is for, in seconds: a day.
const PUT_OFF: u64 = 24 * 60 * 60;

#[derive(Debug)]
pub enum UpdateMsg {
    /// Concat has started: look for a newer release.
    Launched,
    /// The releases, with when the launch asked for them.
    Listed(Instant, Result<Vec<Release>, String>),
    /// Later, the × or Escape.
    Later,
    /// The release's own page, in the browser.
    Notes,
    /// Update now.
    Install,
    /// The switch is over and this window with it.
    Done,
}

/// The release on offer, while its window is up.
#[derive(Default)]
pub struct UpdatePane {
    offer: Option<Release>,
}

impl UpdatePane {
    pub fn update(&mut self, msg: UpdateMsg, studio: &mut Studio) {
        match msg {
            UpdateMsg::Launched => {
                // Flatpak and the stores keep their own packages up to
                // date, and a build from the tree has nothing to install.
                if !studio.prefs.checks_for_updates() || updates::installed_as().is_err() {
                    return;
                }
                let dirs = studio.host.dirs.clone();
                let asked = Instant::now();
                spawn_long(
                    move || updates::recent_releases(&dirs),
                    move |studio, _, _, result| {
                        studio.handle(Msg::Update(UpdateMsg::Listed(asked, result)));
                    },
                );
            }
            UpdateMsg::Listed(asked, result) => {
                let releases = match result {
                    Ok(releases) => releases,
                    Err(error) => {
                        log::info!("update: could not look for a newer version: {error}");
                        return;
                    }
                };
                let Standing::Behind(newest) = updates::standing(Version::current(), &releases)
                else {
                    return;
                };
                log::info!("update: {newest} is out");
                if !due(studio.prefs.update_put_off.as_ref(), newest, now()) {
                    return;
                }
                if asked.elapsed() > WELCOME || at_work(studio) {
                    log::info!("update: not now, the next launch offers it");
                    return;
                }
                self.offer = releases
                    .iter()
                    .find(|release| release.version == newest)
                    .cloned();
                studio.settings.know_releases(releases);
            }
            UpdateMsg::Later => {
                if studio.settings.installing() {
                    return;
                }
                if let Some(release) = self.offer.take() {
                    studio.prefs.update_put_off = Some(UpdatePutOff {
                        version: release.version.to_string(),
                        at: now(),
                    });
                    studio.prefs.save(&studio.host.dirs);
                }
            }
            UpdateMsg::Notes => {
                if let Some(release) = &self.offer
                    && let Err(error) = platform::open_link(&updates::page_url(&release.tag))
                {
                    studio.notify(&error, true);
                }
            }
            UpdateMsg::Install => {
                let Some(release) = &self.offer else {
                    return;
                };
                if studio.settings.choose_release(release.version) {
                    studio.handle(Msg::Settings(SettingsMsg::InstallVersion));
                }
            }
            UpdateMsg::Done => self.offer = None,
        }
    }

    pub fn data(&self, studio: &Studio) -> UpdateSheetData {
        let Some(release) = &self.offer else {
            return UpdateSheetData::default();
        };
        let (installing, progress, transferred) = studio.settings.install_shown();
        let news: Vec<slint::SharedString> = release
            .notes
            .news
            .iter()
            .map(|line| line.as_str().into())
            .collect();
        UpdateSheetData {
            open: true,
            name: tf("settings.concat", &[&release.version]).into(),
            standing: tf("update.youHave", &[&Version::current()]).into(),
            summary: release.notes.summary.as_str().into(),
            news: slint::ModelRc::new(slint::VecModel::from(news)),
            closes: updates::installed_as().is_ok_and(closes_for),
            installing,
            progress,
            transferred: transferred.into(),
        }
    }
}

/// Whether installing a package of `kind` closes Concat: not where it is
/// handed to the desktop's own installer.
fn closes_for(kind: PackageKind) -> bool {
    matches!(
        kind,
        PackageKind::Dmg | PackageKind::Setup | PackageKind::Msi | PackageKind::AppImage
    )
}

/// Whether the person is in the middle of something this window would
/// come up over.
fn at_work(studio: &Studio) -> bool {
    studio.playing
        || studio.confirm.is_some()
        || studio.export.open
        || studio.settings.open
        || studio.relink.open
        || studio.project_sheet.open
        || studio.captions.open
        || studio.account.open()
        || studio.voiceover.recording()
}

/// Whether a release may be offered: not one put off within the day. A
/// newer one than that is news.
fn due(put_off: Option<&UpdatePutOff>, newest: Version, now: u64) -> bool {
    put_off.is_none_or(|put_off| {
        Version::parse(&put_off.version) != Some(newest)
            // A clock set back leaves a time still to come, which is no
            // reason to wait for it.
            || put_off.at > now
            || now - put_off.at >= PUT_OFF
    })
}

/// Seconds since 1970.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_is_a_day_for_that_release_alone() {
        let (this, next) = (Version::new(0, 2, 16), Version::new(0, 2, 17));
        let put_off = UpdatePutOff {
            version: "0.2.16".to_owned(),
            at: 1_000_000,
        };
        assert!(due(None, this, 1_000_000));
        assert!(!due(Some(&put_off), this, 1_000_000));
        assert!(!due(Some(&put_off), this, 1_000_000 + PUT_OFF - 1));
        assert!(due(Some(&put_off), this, 1_000_000 + PUT_OFF));
        assert!(due(Some(&put_off), next, 1_000_001), "a newer one is news");
        assert!(due(Some(&put_off), this, 999_999), "the clock was set back");
    }
}
