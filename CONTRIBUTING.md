# Contributing to Concat

Thanks for being here. Concat is a video editor that runs entirely on the
user's machine, and it gets better mostly through people using it hard and
reporting what broke.

## The most valuable thing you can do

Grab a build from the [Releases](https://github.com/jub0t/Concat/releases) page
and edit a real video with it. Real footage finds what no reading of the
source does. A good bug report (what you did, what happened, your
OS, the media you used) is worth more than most patches.

Longer-form discussion lives in
[the contribution discussion](https://github.com/jub0t/Concat/discussions/3)
and on [Discord](https://discord.gg/DVuPfpXfqP).

## Before you write code

Open an issue or drop into Discord first for anything beyond a small fix. Large
areas are already in progress or intentionally deferred, and it is
no fun to review a big PR that has to be turned down for reasons that were
invisible from outside.

## What we merge

The bar is high, and a polite or persistent PR does not lower it. A pull
request is merged only when all of these hold:

1. **The basics.** The contributing terms are confirmed, every commit is
   signed off, and CI is green on the PR's own branch, rebased on `main`.
2. **It is one of three things:**
   - a fix for a real, reproducible bug, at its cause rather than around
     it, with a test that fails before the fix and passes after;
   - a feature an issue on our roadmap asks for, built the way the issue
     says, after we have agreed it there;
   - a speed-up, with the numbers before and after on named hardware.
3. **It is small and on topic.** No new dependency we did not ask for, no
   unrelated refactors, renames or formatting, nothing that lowers quality
   or speed anywhere else.
4. **It is not in an area being rebuilt.** Ask first: the render engine,
   on-device AI, captions, templates and the editor core are being
   redesigned, and a change there is likely to be closed.

Anything else is closed with a one-line reason. A closed PR is not a
judgement of you; it is usually a sign the change needed an issue first.

## Setting up

You will need Rust (see `rust-version` in `src/Cargo.toml`), the FFmpeg
7+ development libraries (`brew install ffmpeg`; see `src/README.md` for
Windows and Linux), cmake and a C++ compiler. Then:

```sh
cd src && cargo run -p concat
```

That is the editor window. Everything - the engine, the host layer and the
Slint UI - is one Cargo workspace under `src/`.

## Layout

| Path | What lives there |
|---|---|
| `src/crates/` | The engine (core, media, render, effects, export, project), the host layer (`concat-host`, `concat-speech`), the API (`concat-api`, `concat-server`), the CLI, and `concat`, the Slint editor window |

[`src/README.md`](src/README.md) explains how the crates fit together and
where the sharp edges are. Read it before touching the engine.

## Checks

Run these before opening a PR:

```sh
cd src && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

If you added or changed text the interface shows, also run
`python3 scripts/locales.py` so the string inventory follows; CI checks it.
Translations live in one JSON file per language; see
[`TRANSLATING.md`](TRANSLATING.md).

If you added or changed a downloadable model, put it in
[`models/manifest.toml`](models/manifest.toml) as well as the engine table it
belongs to, and run `python3 scripts/models.py --check`; CI checks that too.
A maintainer then runs the *Mirror models* workflow, which fetches the model,
records its digest in both places and publishes it to the mirror the app
downloads from.

Write what happens through the `log` facade (`log::info!`, `log::warn!`,
`log::error!`) rather than to standard output or standard error. Every run
writes `<app data>/logs/concat-<when>.log`, and a packaged build has no
terminal for anything that goes anywhere else; `CONCAT_LOG=debug` turns the
level up. See `src/crates/concat-host/src/logs.rs`.

New source files need a licence header (see below). Match the style of the code
around you; the engine avoids cleverness on purpose.

## Licensing your contribution

Concat is published under **AGPL-3.0-or-later** ([`LICENSE`](LICENSE)) and
also licensed on commercial terms by its owner ([`LICENSING.md`](LICENSING.md)).

Contributions come in under the terms in [`CLA.md`](CLA.md): **you license
your contribution under the MIT No Attribution licence (MIT-0)**. You keep
your copyright and can use your own work for anything; Concat's owner, and
anyone else, can use it for anything too, commercial terms included, with no
credit owed.

Two things are needed before a pull request can be merged:

1. Every commit is signed off, with your real name and a working email:

   ```sh
   git commit -s -m "your message"
   ```

2. On your first pull request, a comment from you confirming you have read the
   terms and agree to them. The pull request asks for it.

### File headers

Every source file starts with:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah
```

Use this header as it is, and don't add a copyright line of your own.

### Third-party code

If your patch brings in code you did not write, say so in the PR: what it is,
where it came from, and its licence. It has to be under a permissive licence
(MIT, BSD, Apache-2.0, zlib, ISC or similar), because Concat's commercial
builds must be able to carry it too; GPL, AGPL, LGPL and other copyleft code
cannot be merged. Licence problems are much cheaper to catch before a merge
than after a release.

## Trademarks

The code is free to fork. The Concat name and logo are not covered by the AGPL
grant; see [`TRADEMARK.md`](TRADEMARK.md). Forks are welcome; please ship them
under your own name.

## Conduct

[`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) applies to the repo, the Discussions
and Discord.
