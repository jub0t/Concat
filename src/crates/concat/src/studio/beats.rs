// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A file's beats in the editor - a song's, or a video's soundtrack: heard
//! once in the background when that file's beats are asked for (its own
//! switch, `Media::beats`), kept in the project's cache, drawn as marks
//! along its clips and snapped to when the timeline snaps. See `concat_speech::beats` for the
//! listening.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use concat_doc::model::{BeatMarks, Media, MediaKind};
use concat_speech::beats::{Beats, VERSION};

use super::*;

/// One file's beats, as the job hands them back.
pub(crate) struct HeardBeats {
    /// The media item they are of.
    pub id: String,
    /// `None` when the file could not be listened to.
    pub beats: Option<Arc<Beats>>,
}

/// The cache entry's name: the path, and the file's size and change time
/// so a file replaced in place is heard again, and the analysis version so
/// a better one is too.
fn beats_key(path: &str) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let changed = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs());
    Some(format!(
        "{:016x}-{}-{changed}-v{VERSION}.beats",
        concat_host::media::fnv1a(path.as_bytes()),
        meta.len()
    ))
}

/// Hears `path`'s beats, from the project's cache when they are there.
pub(crate) fn heard_beats(id: String, path: String, project: String) -> HeardBeats {
    let cached =
        beats_key(&path).and_then(|key| concat_host::media::artwork_file(&project, &key).ok());
    if let Some(file) = &cached
        && let Ok(bytes) = std::fs::read(file)
        && let Some(beats) = Beats::decode(&bytes)
    {
        return HeardBeats {
            id,
            beats: Some(Arc::new(beats)),
        };
    }
    let begun = std::time::Instant::now();
    let heard = concat_speech::beats::analyse_file(
        std::path::Path::new(&path),
        None,
        &AtomicBool::new(false),
        |_| {},
    );
    match heard {
        Ok(beats) => {
            log::info!(
                "beats: {} heard in {}: {} beats, {}",
                file_name_of(&path),
                concat_log::span(begun.elapsed()),
                beats.beats.len(),
                beats
                    .tempo
                    .map_or("no tempo".to_owned(), |tempo| format!("{tempo:.1} BPM"))
            );
            if let Some(file) = &cached {
                if let Some(parent) = file.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(file, beats.encode());
            }
            HeardBeats {
                id,
                beats: Some(Arc::new(beats)),
            }
        }
        Err(error) => {
            log::warn!("beats: {} could not be heard: {error}", file_name_of(&path));
            HeardBeats { id, beats: None }
        }
    }
}

/// What Audio › Beats shows for the selected clip's file.
#[derive(Default)]
pub(crate) struct BeatsShown {
    /// The clip's file has sound to listen to: the section is there.
    pub shown: bool,
    /// Its beats are asked for.
    pub on: bool,
    /// Which, as the Marks control counts them.
    pub marks: i32,
    /// "131 BPM", or empty while there is none to show.
    pub tempo: String,
    /// What stands in the Tempo row's place: listening, or no beat found.
    pub note: String,
}

/// The Marks control's index of `marks`, and back.
fn marks_index(marks: &BeatMarks) -> i32 {
    match marks {
        BeatMarks::Zoom | BeatMarks::Unknown(_) => 0,
        BeatMarks::Every => 1,
        BeatMarks::Second => 2,
        BeatMarks::Bar => 3,
    }
}

fn marks_of(index: i32) -> BeatMarks {
    match index {
        1 => BeatMarks::Every,
        2 => BeatMarks::Second,
        3 => BeatMarks::Bar,
        _ => BeatMarks::Zoom,
    }
}

/// Whether `item` has sound to listen to: a sound file, or a video that
/// carries some.
fn sounds(item: &Media) -> bool {
    (item.kind == MediaKind::Audio || item.has_sound) && !item.placeholder
}

/// The clip the song is, for Cut on beats: its id, and where it is.
struct Song {
    id: String,
    item: Item,
    media: MediaId,
}

impl Studio {
    fn media_item(&self, id: MediaId) -> Option<&Media> {
        doc_view::media(self.doc(), id)
    }

    /// The file whose beats Audio › Beats speaks of: the sole selected
    /// clip's, when it plays sound from one.
    fn beats_media(&self) -> Option<(Song, &Media)> {
        let id = self.sole_selection()?;
        let clip = self.clip(&id).cloned()?;
        if !matches!(self.kind(&clip), Kind::Audio | Kind::Video) {
            return None;
        }
        let media = doc_view::media_id(&clip)?;
        let item = self.media_item(media).filter(|item| sounds(item))?;
        Some((
            Song {
                id,
                item: clip,
                media,
            },
            item,
        ))
    }

    /// Audio › Beats' switch: asks for the selected clip's file's beats,
    /// or stops - for that file alone, an undoable step like any other.
    pub(crate) fn set_beats_on(&mut self, on: bool) {
        let Some((song, item)) = self.beats_media() else {
            return;
        };
        let marks = on.then(|| item.beats.clone().unwrap_or(BeatMarks::Zoom));
        self.apply(Command::SetMediaBeats {
            media: song.media,
            marks,
        });
    }

    /// Audio › Beats' Marks, for the selected clip's file.
    pub(crate) fn set_beat_marks(&mut self, index: i32) {
        let Some((song, item)) = self.beats_media() else {
            return;
        };
        if item.beats.is_none() {
            return;
        }
        self.apply(Command::SetMediaBeats {
            media: song.media,
            marks: Some(marks_of(index)),
        });
    }

    /// Starts hearing the beats of every file in the project whose beats
    /// are asked for and not heard yet, one job each on the long lane: a
    /// song is a couple of seconds of every core, and nothing waits on it.
    pub(crate) fn request_beats(&mut self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let project = session.path().to_owned();
        let wanted: Vec<(String, String)> = doc_view::bin(self.doc())
            .map(|(id, item)| (id.to_string(), item))
            .filter(|(id, item)| {
                item.beats.is_some()
                    && sounds(item)
                    && !item.path.is_empty()
                    && !self.beats.contains_key(id)
                    && !self.beats_pending.contains(id)
                    && !self.beats_failed.contains(id)
            })
            .map(|(id, item)| (id, item.path.clone()))
            .collect();
        for (id, path) in wanted {
            self.beats_pending.insert(id.clone());
            let project = project.clone();
            crate::host::spawn_long_in_project(
                move || heard_beats(id, path, project),
                |studio, _, _, heard: HeardBeats| studio.beats_landed(heard),
            );
        }
    }

    fn beats_landed(&mut self, heard: HeardBeats) {
        self.beats_pending.remove(&heard.id);
        match heard.beats {
            Some(beats) => {
                self.beats.insert(heard.id, beats);
            }
            None => {
                self.beats_failed.insert(heard.id);
            }
        }
    }

    /// The beats a clip plays, as timeline seconds and whether each starts
    /// a bar - its file's beats inside its window, through its speed - and
    /// which of them its file asks to be marked. Empty when the file's
    /// beats are not asked for, and for a clip with a speed curve until
    /// the one source-to-timeline map (`reports/Beat detection
    /// 2026-11-19.md`) carries curves too: no marks rather than marks in
    /// the wrong place.
    pub(super) fn clip_beats(&self, clip: &Item) -> (Vec<(f64, bool)>, BeatMarks) {
        let none = (Vec::new(), BeatMarks::Zoom);
        let Some(speed) = doc_view::constant_speed(clip).map(model::Speed::display) else {
            return none;
        };
        if !matches!(self.kind(clip), Kind::Audio | Kind::Video) || speed <= 0.0 {
            return none;
        }
        let Some(media) = doc_view::media_id(clip) else {
            return none;
        };
        let Some(marks) = self.media_item(media).and_then(|item| item.beats.clone()) else {
            return none;
        };
        let Some(beats) = self.beats.get(&media.to_string()) else {
            return none;
        };
        let placed = placed(
            beats,
            doc_view::start_s(clip),
            doc_view::in_point_s(clip),
            doc_view::len_s(clip),
            speed,
        );
        (placed, marks)
    }

    /// A clip's beat marks as path commands in a 1x1 box its width: the
    /// beats, then the first beats of bars, each a vertical tick on the
    /// rail along the clip's floor. How much is drawn follows the zoom, as
    /// a beat grid does: every beat while beats are [`LEAST_GAP`] pixels
    /// apart or more, else the bars alone, else every fourth bar - never a
    /// wall of ticks that reads as a second waveform.
    pub(super) fn beat_marks(&self, clip: &Item) -> (SharedString, SharedString) {
        let (start, duration) = (doc_view::start_s(clip), doc_view::len_s(clip));
        let (placed, marks) = self.clip_beats(clip);
        let placed = chosen(&placed, &marks);
        let (every, bars) = marks_at(&placed, f64::from(self.lanes.seconds_per_pixel));
        let path = |times: &[f64]| -> SharedString {
            let mut path = String::new();
            for time in times {
                let x = ((time - start) / duration).clamp(0.0, 1.0);
                path.push_str(&format!("M {x:.5} 0 L {x:.5} 1 "));
            }
            path.into()
        };
        (path(&every), path(&bars))
    }

    /// What Audio › Beats shows of the selected clip's file: whether it is
    /// there at all (a file with sound), whether the file's beats are
    /// asked for and which, and its tempo for the Tempo row or a sentence
    /// in its place - that it is being listened to, or that it has no beat.
    pub(crate) fn beats_shown(&self) -> BeatsShown {
        let Some((song, item)) = self.beats_media() else {
            return BeatsShown::default();
        };
        let Some(marks) = item.beats.as_ref() else {
            return BeatsShown {
                shown: true,
                ..BeatsShown::default()
            };
        };
        let key = song.media.to_string();
        let (tempo, note) = match self.beats.get(&key).map(|beats| beats.tempo) {
            Some(Some(tempo)) => (
                crate::i18n::tf("beats.bpm", &[&format!("{tempo:.0}")]),
                String::new(),
            ),
            Some(None) => (String::new(), crate::i18n::t("beats.none")),
            None if self.beats_failed.contains(&key) => {
                (String::new(), crate::i18n::t("beats.none"))
            }
            None => (String::new(), crate::i18n::t("beats.listening")),
        };
        BeatsShown {
            shown: true,
            on: true,
            marks: marks_index(marks),
            tempo,
            note,
        }
    }

    /// Cut on beats: every clip on another track over the selected song is
    /// split at each of its marks (every beat, second beat or bar as its
    /// Marks says; every beat when Marks follows the zoom), in one step to
    /// undo. Splits go on the frame grid, and none closer than a
    /// frame-and-a-bit to a clip's own edge.
    pub(crate) fn cut_on_beats(&mut self) {
        let Some((song, _)) = self.beats_media() else {
            return;
        };
        let (placed, marks) = self.clip_beats(&song.item);
        let marks = match marks {
            BeatMarks::Zoom | BeatMarks::Unknown(_) => BeatMarks::Every,
            marks => marks,
        };
        let marks: Vec<f64> = chosen(&placed, &marks)
            .into_iter()
            .map(|(time, _)| time)
            .collect();
        let rate = doc_view::sequence(self.doc())
            .map_or(concat_doc::Rate::FPS_30, |sequence| sequence.frame.rate);
        let edge = concat_doc::commands::MIN_LEN;
        let (song_start, song_end) = (song.item.start, doc_view::end(&song.item));
        let targets: Vec<(ItemId, Tick, Tick)> = doc_view::items(self.doc())
            .into_iter()
            .filter(|(id, clip)| id.to_string() != song.id && clip.lane != song.item.lane)
            .filter(|(_, clip)| !self.lane_locked(clip.lane))
            .filter(|(_, clip)| clip.start < song_end && song_start < doc_view::end(clip))
            .map(|(id, clip)| (id, clip.start, doc_view::end(clip)))
            .collect();
        // Latest first: a split keeps the clip's id on its head, so each
        // earlier cut finds the same clip still under it.
        let mut commands = Vec::new();
        for time in marks.iter().rev() {
            let beat = doc_view::tick(*time);
            let at = rate.snap(beat, concat_doc::Snap::Nearest).unwrap_or(beat);
            let ids: Vec<ItemId> = targets
                .iter()
                .filter(|(_, start, end)| at > *start + edge && at + edge < *end)
                .map(|(id, _, _)| *id)
                .collect();
            if !ids.is_empty() {
                commands.push(Command::SplitClips { items: ids, at });
            }
        }
        if commands.is_empty() {
            self.notify(&crate::i18n::t("beats.nothingToCut"), false);
            return;
        }
        self.flush_commit();
        self.apply(Command::Batch { commands });
    }

    /// Arrange on the beat: the pictures of the track with the most footage
    /// laid one after another from where the selected song starts, each
    /// change on one of its marks, in one step to undo. With Marks on the
    /// zoom's choice, the pace follows the song and how many clips there
    /// are.
    pub(crate) fn arrange_on_beats(&mut self) {
        use concat_footage::beat_edit::{lay, paced};
        let Some((song, _)) = self.beats_media() else {
            return;
        };
        let (placed, marks) = self.clip_beats(&song.item);
        if placed.is_empty() {
            let listening = self.beats_pending.contains(&song.media.to_string());
            let why = if listening {
                "beats.listening"
            } else {
                "beats.none"
            };
            self.notify(&crate::i18n::t(why), !listening);
            return;
        }
        let mut tracks: std::collections::BTreeMap<LaneId, Vec<(ItemId, Tick, TickLen)>> =
            std::collections::BTreeMap::new();
        for (id, clip) in doc_view::items(self.doc()) {
            if clip.lane != song.item.lane
                && matches!(self.kind(clip), Kind::Video | Kind::Image)
                && !self.lane_locked(clip.lane)
            {
                let track = tracks.entry(clip.lane).or_default();
                track.push((id, clip.start, clip.len));
            }
        }
        let footage = tracks.into_values().max_by_key(|clips| {
            let whole = clips.iter().map(|(_, _, len)| len.get()).sum::<i64>();
            (whole, clips.len())
        });
        let Some(mut clips) = footage else {
            self.notify(&crate::i18n::t("beats.nothingToArrange"), false);
            return;
        };
        clips.sort_by_key(|(_, start, _)| *start);
        let clips: Vec<(ItemId, TickLen)> =
            clips.into_iter().map(|(id, _, len)| (id, len)).collect();
        let ticks = |beats: &[(f64, bool)]| -> Vec<(Tick, bool)> {
            beats
                .iter()
                .map(|(time, bar)| (doc_view::tick(*time), *bar))
                .collect()
        };
        let beats = ticks(&placed);
        let marks = match marks {
            BeatMarks::Zoom | BeatMarks::Unknown(_) => paced(&beats, clips.len()),
            marks => ticks(&chosen(&placed, &marks))
                .into_iter()
                .map(|(at, _)| at)
                .collect(),
        };
        let rate = doc_view::sequence(self.doc())
            .map_or(concat_doc::Rate::FPS_30, |sequence| sequence.frame.rate);
        let within = (song.item.start, doc_view::end(&song.item));
        let pieces = lay(&clips, &beats, &marks, within, rate);
        if pieces.is_empty() {
            self.notify(&crate::i18n::t("beats.none"), true);
            return;
        }
        log::info!(
            "beats: {} clips laid in {} pieces over {}",
            clips.len(),
            pieces.len(),
            song.id
        );
        self.apply(Command::LayPieces { pieces });
        // The song stays the one in hand: undo, another pace, again.
        self.selection = [song.id].into_iter().collect();
    }

    /// Every beat of the timeline's clips whose files' beats are asked
    /// for, in timeline seconds: what a dragged edge, a split or the
    /// playhead snaps to beside the cuts, when the timeline snaps.
    pub(super) fn timeline_beats(&self) -> Vec<f64> {
        doc_view::items(self.doc())
            .into_iter()
            .filter(|(_, clip)| !clip.sound.muted)
            .flat_map(|(_, clip)| self.clip_beats(clip).0.into_iter().map(|(time, _)| time))
            .collect()
    }
}

/// `beats` of a file as a clip at `start` plays them: those from
/// `source_start` for `duration` timeline seconds at `speed`, in timeline
/// seconds, with whether each starts a bar.
fn placed(
    beats: &Beats,
    start: f64,
    source_start: f64,
    duration: f64,
    speed: f64,
) -> Vec<(f64, bool)> {
    let to = source_start + duration * speed;
    beats
        .beats
        .iter()
        .filter(|beat| beat.time >= source_start && beat.time < to)
        .map(|beat| (start + (beat.time - source_start) / speed, beat.downbeat))
        .collect()
}

/// The beats Marks asks for of `placed`: all (as the zoom has room for,
/// or every one), every second beat counted from each bar's first, or the
/// bars' first beats.
fn chosen(placed: &[(f64, bool)], marks: &BeatMarks) -> Vec<(f64, bool)> {
    match marks {
        BeatMarks::Second => {
            let mut since_bar = 0usize;
            placed
                .iter()
                .filter(|(_, bar)| {
                    since_bar = if *bar { 0 } else { since_bar + 1 };
                    since_bar.is_multiple_of(2)
                })
                .copied()
                .collect()
        }
        BeatMarks::Bar => placed.iter().filter(|(_, bar)| *bar).copied().collect(),
        _ => placed.to_vec(),
    }
}

/// The fewest pixels between two ticks that still read as two.
const LEAST_GAP: f64 = 6.0;

/// Which of `placed` beats to draw at `seconds_per_pixel`: the plain
/// beats (none when they would crowd) and the bars' first beats (every
/// fourth when even those would). Gaps are the beats' own median, so a
/// skipped beat does not change the level.
fn marks_at(placed: &[(f64, bool)], seconds_per_pixel: f64) -> (Vec<f64>, Vec<f64>) {
    let median_gap = |times: &[f64]| {
        let mut gaps: Vec<f64> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
        gaps.sort_by(f64::total_cmp);
        gaps.get(gaps.len() / 2).copied()
    };
    let pixels =
        |gap: Option<f64>| gap.map_or(f64::INFINITY, |gap| gap / seconds_per_pixel.max(1e-9));
    let all: Vec<f64> = placed.iter().map(|(time, _)| *time).collect();
    let bars: Vec<f64> = placed
        .iter()
        .filter(|(_, bar)| *bar)
        .map(|(time, _)| *time)
        .collect();
    if pixels(median_gap(&all)) >= LEAST_GAP {
        let plain = placed
            .iter()
            .filter(|(_, bar)| !*bar)
            .map(|(time, _)| *time)
            .collect();
        return (plain, bars);
    }
    if pixels(median_gap(&bars)) >= LEAST_GAP {
        return (Vec::new(), bars);
    }
    (Vec::new(), bars.into_iter().step_by(4).collect())
}

fn file_name_of(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use concat_doc::model::BeatMarks;
    use concat_speech::beats::{Beat, Beats};

    fn every_half_second() -> Beats {
        Beats {
            beats: (0..20)
                .map(|index| Beat {
                    time: 0.25 + index as f64 * 0.5,
                    confidence: 0.9,
                    downbeat: index % 4 == 0,
                })
                .collect(),
            tempo: Some(120.0),
            seconds: 10.0,
        }
    }

    /// A clip plays the beats inside its trim, where it sits: trimmed in
    /// by a second and placed at 10 s, the beat at 1.25 s of the file is
    /// at 10.25 s; at double speed the gaps halve; beats outside the trim
    /// are not the clip's.
    #[test]
    fn a_clip_plays_the_beats_inside_its_trim() {
        let beats = every_half_second();
        let plain = super::placed(&beats, 10.0, 1.0, 2.0, 1.0);
        assert_eq!(
            plain,
            vec![
                (10.25, false),
                (10.75, false),
                (11.25, true),
                (11.75, false)
            ]
        );
        let fast = super::placed(&beats, 0.0, 0.0, 2.0, 2.0);
        assert_eq!(fast.len(), 8);
        assert!((fast[1].0 - fast[0].0 - 0.25).abs() < 1e-12);
        assert!(super::placed(&beats, 0.0, 20.0, 5.0, 1.0).is_empty());
    }

    /// Marks picks every beat, every second one from each bar's first, or
    /// the bars alone.
    #[test]
    fn marks_picks_the_beats() {
        let placed = super::placed(&every_half_second(), 0.0, 0.0, 10.0, 1.0);
        assert_eq!(super::chosen(&placed, &BeatMarks::Zoom).len(), 20);
        assert_eq!(super::chosen(&placed, &BeatMarks::Every).len(), 20);
        let second = super::chosen(&placed, &BeatMarks::Second);
        assert_eq!(second.len(), 10);
        assert!((second[1].0 - second[0].0 - 1.0).abs() < 1e-12);
        let bars = super::chosen(&placed, &BeatMarks::Bar);
        assert_eq!(bars.len(), 5);
        assert!(bars.iter().all(|(_, bar)| *bar));
    }

    /// The marks thin out with the zoom: every beat when beats are six
    /// pixels apart or more, the bars alone when only they are, every
    /// fourth bar when even bars would crowd.
    #[test]
    fn the_marks_thin_out_with_the_zoom() {
        let placed = super::placed(&every_half_second(), 0.0, 0.0, 10.0, 1.0);
        // 0.5 s a beat, 2 s a bar.
        let (plain, bars) = super::marks_at(&placed, 0.05); // 10 px a beat
        assert_eq!((plain.len(), bars.len()), (15, 5));
        let (plain, bars) = super::marks_at(&placed, 0.2); // 2.5 px a beat, 10 a bar
        assert_eq!((plain.len(), bars.len()), (0, 5));
        let (plain, bars) = super::marks_at(&placed, 1.0); // 2 px a bar
        assert_eq!((plain.len(), bars.len()), (0, 2));
    }
}
