// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Where a file's picture cuts, and how long finding it took:
//! `cargo run -p concat-footage --example look -- <file> [--cores] [--people] [--tall]`.
//! `--cores` reads on the CPU alone, without the decoder chip beside it;
//! `--people` looks for people in the same reading, and `--tall` prints
//! where a 9:16 crop kept on them sits, twice a second.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use concat_footage::people::{Onlooker, People};
use concat_footage::picture::Reading;
use concat_footage::reframe::plan;
use concat_footage::shots::{SIDE, Shots};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(file) = args.iter().find(|a| !a.starts_with("--")) else {
        eprintln!("which file?");
        return;
    };
    let path = Path::new(file);
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    concat_media::set_hardware_decode(!args.iter().any(|a| a == "--cores"));
    let begun = std::time::Instant::now();
    let tall = args.iter().any(|a| a == "--tall");
    if tall || args.iter().any(|a| a == "--people") {
        people(path, cores, begun, tall);
        return;
    }
    let found = Reading::of(path, SIDE, cores).and_then(|(reading, seconds)| {
        let keyframes = concat_media::probe(path)
            .ok()
            .and_then(|info| info.video.map(|video| video.keyframes))
            .unwrap_or_default();
        Shots::read(
            path,
            reading,
            &keyframes,
            seconds,
            &AtomicBool::new(false),
            &mut |_| {},
        )
    });
    let shots = match found {
        Ok(shots) => shots,
        Err(error) => {
            eprintln!("{error:?}");
            return;
        }
    };
    let took = begun.elapsed().as_secs_f64();
    println!(
        "{:.1} s of picture looked at in {took:.2} s ({:.0}x), {} shots",
        shots.seconds,
        shots.seconds / took,
        shots.shots.len()
    );
    for cut in &shots.cuts {
        println!(
            "{:9.3} {:?} {:.2}..{:.2}",
            cut.at, cut.kind, cut.span.0, cut.span.1
        );
    }
}

/// The people in `path`, as [`People::find`] reads them with the
/// finder that ships.
fn people(path: &Path, cores: usize, begun: std::time::Instant, tall: bool) {
    let finder = match Onlooker::new() {
        Ok(finder) => finder,
        Err(error) => {
            eprintln!("{error}");
            return;
        }
    };
    let (people, shots) = match People::find(
        path,
        &finder,
        cores,
        None,
        &AtomicBool::new(false),
        &mut |_| {},
    ) {
        Ok(found) => found,
        Err(error) => {
            eprintln!("{error:?}");
            return;
        }
    };
    let took = begun.elapsed().as_secs_f64();
    let seen = people
        .samples
        .iter()
        .filter(|s| !s.people.is_empty())
        .count();
    println!(
        "{:.1} s of picture looked at for people in {took:.2} s ({:.0}x): {} moments, someone in {seen}, {} shots",
        people.seconds,
        people.seconds / took,
        people.samples.len(),
        shots.shots.len()
    );
    for shot in &shots.shots {
        let moments = people.between(shot.from, shot.to);
        let seen = moments.iter().filter(|s| !s.people.is_empty()).count();
        println!(
            "{:9.3}..{:9.3} someone in {seen} of {}",
            shot.from,
            shot.to,
            moments.len()
        );
    }
    if !tall {
        return;
    }
    let Ok((reading, _)) = Reading::of(path, SIDE, cores) else {
        return;
    };
    let picture = f64::from(reading.size.0) / f64::from(reading.size.1.max(1));
    let plan = plan(&shots, &people, picture, 9.0 / 16.0, 0.0, shots.seconds);
    for k in 0..(shots.seconds * 2.0) as usize {
        let at = k as f64 / 2.0;
        println!("crop {at:.1} {:.4} {:.4}", plan.centre(at).0, plan.size.0);
    }
}
