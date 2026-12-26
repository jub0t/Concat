// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Copy Settings and Paste Settings: one clip's look, sound and pace given
//! to others in one step, rather than set again on each by hand.

use concat_doc::commands::ItemPatch;

use super::menus::{shifted_effect, shifted_mask};
use super::*;

/// What a paste of `source`'s settings does to `target`, as edits of
/// `item`. The picture's settings go where both have a picture, the
/// sound's where both have sound, a title's style to a title and a
/// shape's to a shape, and the pace where both play footage. What makes
/// the target itself stays its own: its file, name and words, its trim,
/// its keys, and the transition into it. Keys are times on a clip's own
/// footage, which another clip does not share.
pub(super) fn settings_commands(
    doc: &Doc,
    source: &Item,
    item: ItemId,
    target: &Item,
    ripple: bool,
) -> Vec<Command> {
    let (from, to) = (doc_view::kind(doc, source), doc_view::kind(doc, target));
    let mut edits = Vec::new();
    let mut patch = ItemPatch::default();
    if from.is_visual() && to.is_visual() {
        let picture = &source.picture;
        edits.push(Command::SetClipTransform {
            item,
            offset_x: Some(picture.offset_x.value),
            offset_y: Some(picture.offset_y.value),
            rotation: Some(picture.rotation.value),
            scale: Some(picture.scale.value),
            stretch_x: Some(picture.stretch_x.value),
            stretch_y: Some(picture.stretch_y.value),
        });
        patch.background = Some(picture.background.clone());
        patch.blend = Some(picture.blend.clone());
        patch.crop = Some(picture.crop);
        patch.flip_h = Some(picture.flip_h);
        patch.flip_v = Some(picture.flip_v);
        patch.motion = Some(picture.motion.clone());
        patch.opacity = Some(picture.opacity.value);
        patch.effects = Some(
            doc_view::chain(&source.effects)
                .into_iter()
                .map(|effect| shifted_effect(effect, TickDur::ZERO))
                .collect(),
        );
        patch.masks = Some(
            doc_view::masks(&source.masks)
                .into_iter()
                .map(|mask| shifted_mask(mask, TickDur::ZERO))
                .collect(),
        );
        if picture.cutout != target.picture.cutout {
            edits.push(Command::SetClipCutout {
                item,
                cutout: picture.cutout.clone(),
            });
        }
        if picture.stabilize != target.picture.stabilize {
            edits.push(Command::SetClipStabilize {
                item,
                stabilize: picture.stabilize.clone(),
            });
        }
    }
    let sounds = |kind: Kind, clip: &Item| {
        kind == Kind::Audio || (kind == Kind::Video && doc_view::has_sound(doc, clip))
    };
    if sounds(from, source) && sounds(to, target) {
        let sound = &source.sound;
        patch.volume = Some(sound.volume.value);
        patch.fade_in = Some(sound.fade_in);
        patch.fade_out = Some(sound.fade_out);
        patch.keep_pitch = Some(sound.keep_pitch);
        patch.filters = Some(
            doc_view::chain(&source.filters)
                .into_iter()
                .map(|effect| shifted_effect(effect, TickDur::ZERO))
                .collect(),
        );
        if sound.voice != target.sound.voice {
            edits.push(Command::SetClipVoice {
                item,
                voice: sound.voice.clone(),
            });
        }
    }
    if let (Some(style), Some(own)) = (doc_view::title(source), doc_view::title(target)) {
        // The look of the words, never the words: each keeps its own
        // text, the styles of its own words, and when each is said.
        patch.title = Some(Title {
            content: own.content.clone(),
            runs: own.runs.clone(),
            words: own.words.clone(),
            ..style.clone()
        });
    }
    if let (Some(shape), Some(_)) = (doc_view::shape(source), doc_view::shape(target)) {
        patch.shape = Some(shape.clone());
    }
    if patch != ItemPatch::default() {
        edits.push(Command::UpdateClip { item, patch });
    }
    if doc_view::time_map(source).is_some() && doc_view::time_map(target).is_some() {
        edits.extend(chains::speed_commands(item, target, source, ripple));
    }
    edits
}

impl Studio {
    /// Copy Settings: the clip as it is, for Paste Settings to give others.
    pub fn copy_settings(&mut self, id: &str) {
        self.flush_commit();
        let Some(clip) = self.clip(id).cloned() else {
            return;
        };
        self.settings_held = Some(clip);
        self.notify(&t("studio.settingsCopied"), false);
    }

    /// Paste Settings: the copied clip's settings onto the clip asked
    /// about, or onto the whole selection when that clip is in it, as one
    /// undo step. A clip on a locked lane, and the copied clip itself, are
    /// left alone.
    pub fn paste_settings(&mut self, on: Option<&str>) {
        self.flush_commit();
        let Some(source) = self.settings_held.clone() else {
            return;
        };
        let targets: Vec<String> = match on {
            Some(id) if !self.selection.iter().any(|held| held == id) => vec![id.to_owned()],
            _ => self.selection.clone(),
        };
        let doc = self.doc().clone();
        let ripple = self.prefs.magnetic;
        let mut commands = Vec::new();
        let mut pasted = 0;
        for id in &targets {
            let (Some(item), Some(target)) = (doc_view::parse::<ItemId>(id), self.clip(id)) else {
                continue;
            };
            if self.lane_locked(target.lane) {
                continue;
            }
            let edits = settings_commands(&doc, &source, item, target, ripple);
            if !edits.is_empty() {
                pasted += 1;
                commands.extend(edits);
            }
        }
        if commands.is_empty() {
            self.notify(&t("studio.settingsNothingToPaste"), false);
            return;
        }
        self.apply(Command::Batch { commands });
        let said = if pasted == 1 {
            t("studio.settingsPastedOne")
        } else {
            tf("studio.settingsPasted", &[&pasted])
        };
        self.notify(&said, false);
    }
}

#[cfg(test)]
mod tests {
    use concat_doc::commands::{Command, ItemPatch, speed_from_decimal};
    use concat_doc::model::{Item, ItemId, MediaKind, TimedWord, Title};

    use super::settings_commands;
    use crate::doc_view::{self, bench::Bench};

    fn clip(bench: &Bench, id: ItemId) -> Item {
        doc_view::item(bench.doc(), id)
            .expect("on the timeline")
            .clone()
    }

    fn paste(bench: &mut Bench, source: ItemId, target: ItemId) {
        let (from, to) = (clip(bench, source), clip(bench, target));
        let commands = settings_commands(bench.doc(), &from, target, &to, false);
        bench.apply(&Command::Batch { commands });
    }

    /// A video's look, sound and pace onto another video; its own file,
    /// name and start stay its own.
    #[test]
    fn a_video_takes_another_videos_look_sound_and_pace() {
        let mut bench = Bench::new();
        let lane = bench.main_lane();
        let (a, b) = (
            bench.add_media("a.mov", MediaKind::Video, 10.0),
            bench.add_media("b.mov", MediaKind::Video, 10.0),
        );
        let source = bench.add_clip(a, lane, 0.0);
        let target = bench.add_clip(b, lane, 20.0);
        bench.apply(&Command::SetClipTransform {
            item: source,
            offset_x: Some(0.25),
            offset_y: None,
            rotation: Some(12.0),
            scale: Some(1.5),
            stretch_x: None,
            stretch_y: None,
        });
        bench.apply(&Command::UpdateClip {
            item: source,
            patch: ItemPatch {
                opacity: Some(0.5),
                volume: Some(0.25),
                flip_h: Some(true),
                ..ItemPatch::default()
            },
        });
        bench.apply(&Command::SetClipSpeed {
            item: source,
            speed: speed_from_decimal(2.0).expect("a speed"),
            ripple: false,
        });
        let before = clip(&bench, target);
        paste(&mut bench, source, target);
        let after = clip(&bench, target);
        assert_eq!(after.picture.scale.value, 1.5);
        assert_eq!(after.picture.rotation.value, 12.0);
        assert_eq!(after.picture.offset_x.value, 0.25);
        assert_eq!(after.picture.opacity.value, 0.5);
        assert!(after.picture.flip_h);
        assert_eq!(after.sound.volume.value, 0.25);
        assert!((doc_view::len_s(&after) - 5.0).abs() < 1e-6, "at 2x");
        assert_eq!(after.name, before.name);
        assert_eq!(after.start, before.start);
        assert_eq!(doc_view::media_id(&after), doc_view::media_id(&before));
    }

    /// Sound onto sound, picture nowhere: a recording takes a video's
    /// volume and nothing of its picture; a still takes the picture and
    /// no sound, and no pace, having none.
    #[test]
    fn each_clip_takes_only_what_it_has() {
        let mut bench = Bench::new();
        let lane = bench.main_lane();
        let video = bench.add_media("a.mov", MediaKind::Video, 10.0);
        let voice = bench.add_media("v.wav", MediaKind::Audio, 10.0);
        let still = bench.add_media("s.png", MediaKind::Image, 0.0);
        let source = bench.add_clip(video, lane, 0.0);
        let sound = bench.add_clip(voice, bench.lane(1), 0.0);
        let picture = bench.add_clip(still, lane, 20.0);
        bench.apply(&Command::SetClipTransform {
            item: source,
            offset_x: None,
            offset_y: None,
            rotation: None,
            scale: Some(2.0),
            stretch_x: None,
            stretch_y: None,
        });
        bench.apply(&Command::UpdateClip {
            item: source,
            patch: ItemPatch {
                volume: Some(0.5),
                ..ItemPatch::default()
            },
        });
        let (from, to) = (clip(&bench, source), clip(&bench, sound));
        let commands = settings_commands(bench.doc(), &from, sound, &to, false);
        assert!(
            commands
                .iter()
                .all(|command| !matches!(command, Command::SetClipTransform { .. })),
            "no picture for a recording"
        );
        paste(&mut bench, source, sound);
        assert_eq!(clip(&bench, sound).sound.volume.value, 0.5);

        paste(&mut bench, source, picture);
        let still_after = clip(&bench, picture);
        assert_eq!(still_after.picture.scale.value, 2.0);
    }

    /// A caption takes another's look and keeps what it says and when each
    /// word of it is said.
    #[test]
    fn a_caption_keeps_its_own_words_and_their_times() {
        let mut bench = Bench::new();
        let mut caption = |at: f64, words: &str, from: f64, size: f64| {
            let length = words.chars().count() as u32;
            let made = bench.apply(&Command::AddTextClip {
                start: doc_view::tick(at),
                len: None,
                lane: None,
                above: true,
                offset_y: None,
                title: Some(Title {
                    content: words.to_owned(),
                    font_size: size,
                    words: vec![TimedWord {
                        start: from,
                        end: from + 0.5,
                        from: 0,
                        to: length,
                        keyword: false,
                    }],
                    ..Title::default()
                }),
            });
            made.created
                .and_then(|id| id.typed())
                .expect("the caption is placed")
        };
        let source: ItemId = caption(0.0, "hello", 0.0, 0.2);
        let target = caption(10.0, "world", 1.0, 0.1);
        paste(&mut bench, source, target);
        let after = clip(&bench, target);
        let title = doc_view::title(&after).expect("a title");
        assert_eq!((title.content.as_str(), title.font_size), ("world", 0.2));
        assert_eq!(title.words[0].start, 1.0);
    }
}
