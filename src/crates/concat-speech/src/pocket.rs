// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Quick voice: Kyutai's Pocket TTS, run through ONNX Runtime.
//!
//! A hundred-million-parameter model that reads in the voice of any few
//! seconds of speech, faster than they play on a plain CPU. One bundle per
//! language - English, German, Spanish, Italian, Portuguese - of five
//! networks:
//!
//! - the *voice encoder* turns a recording into frames the language model
//!   is prompted with: the voice it goes on to read in;
//! - the *text conditioner* turns the words, as tokens, into the same;
//! - the *language model* writes the speech a frame at a time (12.5 a
//!   second) behind a key-value cache, each step giving a conditioning
//!   vector and the odds that the speech is over;
//! - the *flow* turns that vector and a little noise into the frame's 32
//!   numbers, in one Euler step from noise to sound;
//! - the *decoder* turns the frames into 24 kHz audio, a few at a time,
//!   carrying its own state from one run to the next.
//!
//! The graphs are the community ONNX export (CC-BY-4.0, as Kyutai's
//! weights are), whose `bundle.json` lists every piece of state each
//! stateful graph takes and gives back: what it is called, its shape and
//! how a fresh one is filled. Nothing about the state is hard-coded here,
//! so a bundle with more layers is read the same way.
//!
//! A language's bundle is fetched the first time it is asked for, into
//! `<app data>/tts-models/pocket-tts/<code>/`: English with the model, the
//! others when a read in them first needs them. Each file lands in a
//! `.part` and is renamed whole.
//!
//! Every voice is a recording: Concat's stock readers are the same
//! public-domain LibriVox readings the studio voice uses, so the two
//! models share one cast; a recording of the person's choosing is read
//! the same way.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use concat_core::Halt;
use concat_infer::ort;
use concat_infer::ort::session::SessionInputValue;
use concat_infer::ort::value::{DynValue, Tensor};
use concat_infer::{Options, Shared};
use serde::Deserialize;

use crate::DownloadProgress;
use crate::tts::ReadError;

/// The model's id.
pub const ID: &str = "pocket-tts";

/// The rate it writes at, and listens to a voice at.
pub const SAMPLE_RATE: u32 = 24_000;

/// One language the model reads: its code, and how it is called on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Language {
    /// BCP 47.
    pub code: &'static str,
}

/// The languages, in the order the voice list offers them.
pub const LANGUAGES: &[Language] = &[
    Language { code: "en" },
    Language { code: "de" },
    Language { code: "es" },
    Language { code: "it" },
    Language { code: "pt" },
];

/// The language the model is downloaded with; the others come when asked
/// for.
pub const FIRST: &str = "en";

/// One file of a language's bundle.
struct File {
    /// What it is called on Concat's mirror.
    id: &'static str,
    /// Where it lives under the model's folder.
    local: &'static str,
    upstream: &'static str,
    bytes: u64,
    sha256: &'static str,
}

/// Every language's files, smallest first in each so a torn download
/// costs the least.
const FILES: &[File] = &[
    File {
        id: "pocket-tts-en-bundle.json",
        local: "en/bundle.json",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/english_2026-04/bundle.json",
        bytes: 24_381,
        sha256: "bab643150f437f37df080a710520ff39ed9ebd9a339f8ebdc739f7eddfc28b3f",
    },
    File {
        id: "pocket-tts-en-tokenizer.model",
        local: "en/tokenizer.model",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/english_2026-04/tokenizer.model",
        bytes: 59_339,
        sha256: "d461765ae179566678c93091c5fa6f2984c31bbe990bf1aa62d92c64d91bc3f6",
    },
    File {
        id: "pocket-tts-en-bos_before_voice.npy",
        local: "en/bos_before_voice.npy",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/english_2026-04/bos_before_voice.npy",
        bytes: 4_224,
        sha256: "f46edf4f7007b7ba4ea58831f49d003e59e167b4641c44bb3addfe9231a780b1",
    },
    File {
        id: "pocket-tts-en-text_conditioner.onnx",
        local: "en/text_conditioner.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/english_2026-04/text_conditioner.onnx",
        bytes: 16_388_344,
        sha256: "4ecee995fb69f85c7a7493d11f7b5ee15d9950facc7ab3f5c9c49ef1e03847bb",
    },
    File {
        id: "pocket-tts-en-mimi_encoder.onnx",
        local: "en/mimi_encoder.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/english_2026-04/mimi_encoder.onnx",
        bytes: 39_768_446,
        sha256: "853e2ca623b8782d94c3745ec6133bfdff7ce33d9b11128bd29ea03f28d76e3d",
    },
    File {
        id: "pocket-tts-en-flow_lm_flow_int8.onnx",
        local: "en/flow_lm_flow_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/english_2026-04/flow_lm_flow_int8.onnx",
        bytes: 9_962_530,
        sha256: "3dd781ee5abee9e195320bf0106bebd6372a852b3b36352524ee78b40554635d",
    },
    File {
        id: "pocket-tts-en-mimi_decoder_int8.onnx",
        local: "en/mimi_decoder_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/english_2026-04/mimi_decoder_int8.onnx",
        bytes: 22_684_077,
        sha256: "3630450a3297a101792a6ac66619ebc70ab916b265e6220c2afaef8b1673f925",
    },
    File {
        id: "pocket-tts-en-flow_lm_main_int8.onnx",
        local: "en/flow_lm_main_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/english_2026-04/flow_lm_main_int8.onnx",
        bytes: 76_341_079,
        sha256: "f9bd8106b79a0192c1c43399ab938fb24900a95c1c599870d75a884e99000116",
    },
    File {
        id: "pocket-tts-de-bundle.json",
        local: "de/bundle.json",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/german/bundle.json",
        bytes: 24_362,
        sha256: "7f032e4df0db3a02e24871dfa496e2b7ffa095dd98640bfcf12c04b8671ac60e",
    },
    File {
        id: "pocket-tts-de-tokenizer.model",
        local: "de/tokenizer.model",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/german/tokenizer.model",
        bytes: 59_837,
        sha256: "389079b9c67cd17ff1c565d53bc695df390b4ca8abf2300947e659585edd9d2a",
    },
    File {
        id: "pocket-tts-de-bos_before_voice.npy",
        local: "de/bos_before_voice.npy",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/german/bos_before_voice.npy",
        bytes: 4_224,
        sha256: "8c866aec4bcd5f0e6ca788f4b24eacba799b02262905e9f5d6f967409872f8df",
    },
    File {
        id: "pocket-tts-de-text_conditioner.onnx",
        local: "de/text_conditioner.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/german/text_conditioner.onnx",
        bytes: 16_388_344,
        sha256: "a004c74047bc1c4208f6ca150c6337fb541ab03e154493f456d43baa0fd469f1",
    },
    File {
        id: "pocket-tts-de-mimi_encoder.onnx",
        local: "de/mimi_encoder.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/german/mimi_encoder.onnx",
        bytes: 39_768_446,
        sha256: "71a00b2c6270af5f99389609bcd3d4682bf692fccb8f0ff9b21c3d2e473a204b",
    },
    File {
        id: "pocket-tts-de-flow_lm_flow_int8.onnx",
        local: "de/flow_lm_flow_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/german/flow_lm_flow_int8.onnx",
        bytes: 9_962_530,
        sha256: "2b0eb8381c49672ac1050c50221db02033b5dc6c346ab45c67bd05344257f06c",
    },
    File {
        id: "pocket-tts-de-mimi_decoder_int8.onnx",
        local: "de/mimi_decoder_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/german/mimi_decoder_int8.onnx",
        bytes: 22_684_077,
        sha256: "3fe868810d66fa0c26bb3ae0d5ee65cae83028c0fe83398bcf3d96478f68083b",
    },
    File {
        id: "pocket-tts-de-flow_lm_main_int8.onnx",
        local: "de/flow_lm_main_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/german/flow_lm_main_int8.onnx",
        bytes: 76_341_079,
        sha256: "3d5e9cd303ecd26fc75b91e2766bce6de3d274d397d3ee9a392f6299366681ef",
    },
    File {
        id: "pocket-tts-es-bundle.json",
        local: "es/bundle.json",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/spanish/bundle.json",
        bytes: 24_365,
        sha256: "c9f18b5fc326c2a99f645588b79ef27ef3c9c6c3066f8df73bccb7f7c1f855b3",
    },
    File {
        id: "pocket-tts-es-tokenizer.model",
        local: "es/tokenizer.model",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/spanish/tokenizer.model",
        bytes: 60_895,
        sha256: "aac2b96478e3e3068712bd5c45dc196f84b7341ea72587c33a2094957f0c1b0c",
    },
    File {
        id: "pocket-tts-es-bos_before_voice.npy",
        local: "es/bos_before_voice.npy",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/spanish/bos_before_voice.npy",
        bytes: 4_224,
        sha256: "2c77a716ac206316d6656bdb4cf09e8a2fc9fa7a7f6cde4cceadc3fd7bb1d2a1",
    },
    File {
        id: "pocket-tts-es-text_conditioner.onnx",
        local: "es/text_conditioner.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/spanish/text_conditioner.onnx",
        bytes: 16_388_344,
        sha256: "836ad5231fffe6d8fd23c8340d6d91676f466cd35057afd06b7db6ab69baae11",
    },
    File {
        id: "pocket-tts-es-mimi_encoder.onnx",
        local: "es/mimi_encoder.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/spanish/mimi_encoder.onnx",
        bytes: 39_768_446,
        sha256: "6702fb117c58ff1f486f0b5153cafa41bca3811f08c560cc857ba445dd98a614",
    },
    File {
        id: "pocket-tts-es-flow_lm_flow_int8.onnx",
        local: "es/flow_lm_flow_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/spanish/flow_lm_flow_int8.onnx",
        bytes: 9_962_530,
        sha256: "4cc630a8fc1d28e3b432349e492f5f81696aab88b1067b5282b15427fde19efe",
    },
    File {
        id: "pocket-tts-es-mimi_decoder_int8.onnx",
        local: "es/mimi_decoder_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/spanish/mimi_decoder_int8.onnx",
        bytes: 22_684_077,
        sha256: "309efd11b65c58cd176e554d09241f3e2c9aaabd8cbf74b8f01bdd3ec8f7d8e5",
    },
    // Spanish at full precision: its eight-bit language model loses its
    // place mid-sentence, repeating or trailing off in one read in four
    // (16 words in a hundred heard back wrong, against 5 with this one).
    File {
        id: "pocket-tts-es-flow_lm_main.onnx",
        local: "es/flow_lm_main.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/spanish/flow_lm_main.onnx",
        bytes: 302_742_149,
        sha256: "45c1a49d6c8b6ef89a90bcc3c7e0070e5c0249f56650b9e7241f7867f6336083",
    },
    File {
        id: "pocket-tts-it-bundle.json",
        local: "it/bundle.json",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/italian/bundle.json",
        bytes: 24_365,
        sha256: "c779c25fd836c9b85a3fc570474774777176757bd6bec0b5bffbbe599644a9f9",
    },
    File {
        id: "pocket-tts-it-tokenizer.model",
        local: "it/tokenizer.model",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/italian/tokenizer.model",
        bytes: 60_078,
        sha256: "6583b974a11b90e14d8a4c8e9c43f06c3861b9ede6e5023a4c27ab5a3a7d4c39",
    },
    File {
        id: "pocket-tts-it-bos_before_voice.npy",
        local: "it/bos_before_voice.npy",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/italian/bos_before_voice.npy",
        bytes: 4_224,
        sha256: "212357ca66b450e7dc2ae6cb11f1efd08b49c59e25196a6979c37962fef6cd82",
    },
    File {
        id: "pocket-tts-it-text_conditioner.onnx",
        local: "it/text_conditioner.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/italian/text_conditioner.onnx",
        bytes: 16_388_344,
        sha256: "692369f5ac340006fa44252155da77fe6c8a60a859848297777e0caea534068e",
    },
    File {
        id: "pocket-tts-it-mimi_encoder.onnx",
        local: "it/mimi_encoder.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/italian/mimi_encoder.onnx",
        bytes: 39_768_446,
        sha256: "8936e1f95baedb898941fc7a259d7ab8c031aeaf6d3746ecac3cf7b280a9adda",
    },
    File {
        id: "pocket-tts-it-flow_lm_flow_int8.onnx",
        local: "it/flow_lm_flow_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/italian/flow_lm_flow_int8.onnx",
        bytes: 9_962_530,
        sha256: "21b2bec2f9ae4323fc545a0c7ffb274bdfa925a699fd304ed03aba53e4ca9129",
    },
    File {
        id: "pocket-tts-it-mimi_decoder_int8.onnx",
        local: "it/mimi_decoder_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/italian/mimi_decoder_int8.onnx",
        bytes: 22_684_077,
        sha256: "f120bc5cddca9514c511f128786f5d9e6e6893b067faae5e30f5b2bd5643aa03",
    },
    File {
        id: "pocket-tts-it-flow_lm_main_int8.onnx",
        local: "it/flow_lm_main_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/italian/flow_lm_main_int8.onnx",
        bytes: 76_341_079,
        sha256: "f43ce4d823471095a7bd6d9dcfcceb46145ea96b0f2b85b7d668f15816965055",
    },
    File {
        id: "pocket-tts-pt-bundle.json",
        local: "pt/bundle.json",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/portuguese/bundle.json",
        bytes: 24_371,
        sha256: "389ab9d942f044a6a71d04e86ba89b100dee21ed91ca9d099b19ac45b122d242",
    },
    File {
        id: "pocket-tts-pt-tokenizer.model",
        local: "pt/tokenizer.model",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/portuguese/tokenizer.model",
        bytes: 60_995,
        sha256: "3aa51309c55f114771c156aaeb86f6fc325991364aa3c38af74aecf1cbd0fade",
    },
    File {
        id: "pocket-tts-pt-bos_before_voice.npy",
        local: "pt/bos_before_voice.npy",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/portuguese/bos_before_voice.npy",
        bytes: 4_224,
        sha256: "9396378d581d63554cc30f2861e5d5b825650ff3dd3594a9ddc73d18df0973f1",
    },
    File {
        id: "pocket-tts-pt-text_conditioner.onnx",
        local: "pt/text_conditioner.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/portuguese/text_conditioner.onnx",
        bytes: 16_388_344,
        sha256: "693523a9b8e8853a7130676fd0e8189939255411700f0207664715226a26c409",
    },
    File {
        id: "pocket-tts-pt-mimi_encoder.onnx",
        local: "pt/mimi_encoder.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/portuguese/mimi_encoder.onnx",
        bytes: 39_768_446,
        sha256: "189d737f150a3d72be0818235c2b42f921cb1ad39107d11bb2e7f605fbdc7bc5",
    },
    File {
        id: "pocket-tts-pt-flow_lm_flow_int8.onnx",
        local: "pt/flow_lm_flow_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/portuguese/flow_lm_flow_int8.onnx",
        bytes: 9_962_530,
        sha256: "53c50fc75f892687920c316513715bfbefbdb3b7642786e287c7971df53edb26",
    },
    File {
        id: "pocket-tts-pt-mimi_decoder_int8.onnx",
        local: "pt/mimi_decoder_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/portuguese/mimi_decoder_int8.onnx",
        bytes: 22_684_077,
        sha256: "691f89f074585c828914cecd5396e30e0e2a14dbfa4890bd1b5806d303daeb4e",
    },
    File {
        id: "pocket-tts-pt-flow_lm_main_int8.onnx",
        local: "pt/flow_lm_main_int8.onnx",
        upstream: "https://huggingface.co/KevinAHM/pocket-tts-onnx/resolve/58a6d00cf13d239b6748cb0769f35c580a8f606c/onnx/portuguese/flow_lm_main_int8.onnx",
        bytes: 76_341_079,
        sha256: "119e5ce926cadc273508565143c86a7a9cd86450fa99cad6a37a79ba50f9db02",
    },
];

/// A language's files.
fn files(code: &str) -> impl Iterator<Item = &'static File> + '_ {
    FILES
        .iter()
        .filter(move |file| file.local.split('/').next() == Some(code))
}

/// The file `code`'s language model is in: eight-bit where that reads as
/// well as the full one, and the full one where it does not.
fn language_model(code: &str) -> Result<&'static str, String> {
    files(code)
        .filter_map(|file| file.local.split('/').nth(1))
        .find(|name| name.starts_with("flow_lm_main"))
        .ok_or_else(|| format!("the quick voice reads no {code}"))
}

/// The bytes of `code`'s bundle, whole.
pub fn language_bytes(code: &str) -> u64 {
    files(code).map(|file| file.bytes).sum()
}

/// The English bundle's size, for the settings row.
pub const BYTES: u64 = 165_232_420;

/// Whether `code`'s bundle is all in `dir`.
pub fn has_language(dir: &Path, code: &str) -> bool {
    let mut any = false;
    for file in files(code) {
        any = true;
        if !std::fs::metadata(dir.join(file.local))
            .is_ok_and(|meta| meta.is_file() && meta.len() == file.bytes)
        {
            return false;
        }
    }
    any
}

/// Whether the model is downloaded: its first language is.
pub fn installed(dir: &Path) -> bool {
    has_language(dir, FIRST)
}

/// Fetches whatever of `code`'s bundle is not in `dir` yet, the mirror
/// first and the upstream second, reporting the bytes of the whole as one
/// download under the model's id. Blocks: run it on its own thread.
pub fn download(
    dir: &Path,
    code: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<(), Halt> {
    concat_vision::runtime::ready()?;
    let total = language_bytes(code);
    if total == 0 {
        return Err(format!("the quick voice does not read {code}").into());
    }
    let mut before: u64 = 0;
    for file in files(code) {
        let target = dir.join(file.local);
        if std::fs::metadata(&target).is_ok_and(|meta| meta.len() == file.bytes) {
            before += file.bytes;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
        }
        let partial = target.with_extension(match target.extension().and_then(|e| e.to_str()) {
            Some(extension) => format!("{extension}.part"),
            None => "part".to_owned(),
        });
        let so_far = before;
        crate::fetch_model(
            file.id,
            file.upstream,
            &partial,
            ID,
            file.bytes,
            file.sha256,
            cancel,
            &mut |report: DownloadProgress| {
                progress(DownloadProgress {
                    id: ID.to_owned(),
                    received: so_far + report.received.min(file.bytes),
                    total,
                    unpacking: false,
                    done: false,
                });
            },
        )?;
        std::fs::rename(&partial, &target)
            .map_err(|error| format!("could not finish {}: {error}", target.display()))?;
        before += file.bytes;
        if cancel.load(Ordering::Relaxed) {
            return Err(Halt::Cancelled);
        }
    }
    progress(DownloadProgress {
        id: ID.to_owned(),
        received: total,
        total,
        unpacking: false,
        done: true,
    });
    Ok(())
}

/// One piece of a graph's state, as `bundle.json` lists it.
#[derive(Deserialize, Clone, Debug)]
struct Slot {
    dtype: String,
    fill: String,
    input_name: String,
    output_name: String,
    shape: Vec<usize>,
}

/// What `bundle.json` says about a language's graphs.
#[derive(Deserialize, Clone, Debug)]
struct Bundle {
    flow_lm_state_manifest: Vec<Slot>,
    mimi_state_manifest: Vec<Slot>,
    latent_dim: usize,
    conditioning_dim: usize,
    #[serde(default)]
    insert_bos_before_voice: bool,
    #[serde(default)]
    model_recommended_frames_after_eos: Option<usize>,
    #[serde(default)]
    remove_semicolons: bool,
    #[serde(default)]
    pad_with_spaces_for_short_inputs: bool,
    #[serde(default = "fifty")]
    max_token_per_chunk: usize,
}

fn fifty() -> usize {
    50
}

/// A piece of state held on the host: a fresh one, or one kept to start
/// every piece of a read from.
#[derive(Clone, Debug)]
enum Held {
    F32(Vec<usize>, Vec<f32>),
    I64(Vec<usize>, Vec<i64>),
    Bool(Vec<usize>, Vec<bool>),
}

impl Held {
    /// A fresh slot, filled the way the bundle says.
    fn fresh(slot: &Slot) -> Result<Held, String> {
        let count: usize = slot.shape.iter().product();
        let shape = slot.shape.clone();
        Ok(match slot.dtype.as_str() {
            "float32" => Held::F32(
                shape,
                vec![
                    match slot.fill.as_str() {
                        "nan" => f32::NAN,
                        "ones" => 1.0,
                        _ => 0.0,
                    };
                    count
                ],
            ),
            "int64" => Held::I64(shape, vec![i64::from(slot.fill == "ones"); count]),
            "bool" => Held::Bool(shape, vec![slot.fill == "ones"; count]),
            other => return Err(format!("quick voice: state of type {other} is not read")),
        })
    }

    /// The value a graph takes.
    fn value(&self) -> Result<DynValue, String> {
        let fail = |error: ort::Error| format!("quick voice: {error}");
        Ok(match self {
            Held::F32(shape, data) => Tensor::from_array((shape.clone(), data.clone()))
                .map_err(fail)?
                .into_dyn(),
            Held::I64(shape, data) => Tensor::from_array((shape.clone(), data.clone()))
                .map_err(fail)?
                .into_dyn(),
            Held::Bool(shape, data) => Tensor::from_array((shape.clone(), data.clone()))
                .map_err(fail)?
                .into_dyn(),
        })
    }

    /// A value a graph gave, kept on the host.
    fn keep(value: &DynValue) -> Result<Held, String> {
        let shape = |dims: &[i64]| dims.iter().map(|&d| d.max(0) as usize).collect::<Vec<_>>();
        if let Ok((dims, data)) = value.try_extract_tensor::<f32>() {
            return Ok(Held::F32(shape(dims), data.to_vec()));
        }
        if let Ok((dims, data)) = value.try_extract_tensor::<i64>() {
            return Ok(Held::I64(shape(dims), data.to_vec()));
        }
        if let Ok((dims, data)) = value.try_extract_tensor::<bool>() {
            return Ok(Held::Bool(shape(dims), data.to_vec()));
        }
        Err("quick voice: a piece of state of a type that is not read".into())
    }
}

/// A graph's state between runs: one value a slot, in the bundle's order.
struct State {
    values: Vec<Option<DynValue>>,
}

impl State {
    fn fresh(slots: &[Slot]) -> Result<State, String> {
        Ok(State {
            values: slots
                .iter()
                .map(|slot| Held::fresh(slot).and_then(|held| held.value()).map(Some))
                .collect::<Result<_, _>>()?,
        })
    }

    fn from_held(held: &[Held]) -> Result<State, String> {
        Ok(State {
            values: held
                .iter()
                .map(|piece| piece.value().map(Some))
                .collect::<Result<_, _>>()?,
        })
    }

    /// The state as inputs, handed over.
    fn feed(&mut self, slots: &[Slot], inputs: &mut Vec<Fed>) -> Result<(), String> {
        for (slot, value) in slots.iter().zip(self.values.iter_mut()) {
            let value = value
                .take()
                .ok_or_else(|| format!("quick voice: {} was fed twice", slot.input_name))?;
            inputs.push((slot.input_name.clone().into(), value.into()));
        }
        Ok(())
    }

    /// The state a run gave back.
    fn take(
        &mut self,
        slots: &[Slot],
        outputs: &mut ort::session::SessionOutputs<'_>,
    ) -> Result<(), String> {
        for (slot, value) in slots.iter().zip(self.values.iter_mut()) {
            *value =
                Some(outputs.remove(slot.output_name.as_str()).ok_or_else(|| {
                    format!("quick voice: the graph gave no {}", slot.output_name)
                })?);
        }
        Ok(())
    }

    fn hold(&self) -> Result<Vec<Held>, String> {
        self.values
            .iter()
            .map(|value| {
                value
                    .as_ref()
                    .ok_or_else(|| "quick voice: state missing".to_owned())
                    .and_then(Held::keep)
            })
            .collect()
    }
}

type Fed = (std::borrow::Cow<'static, str>, SessionInputValue<'static>);

fn f32_value(shape: Vec<usize>, data: Vec<f32>) -> Result<DynValue, String> {
    Tensor::from_array((shape, data))
        .map(|tensor| tensor.into_dyn())
        .map_err(|error| format!("quick voice: {error}"))
}

fn take_f32(
    outputs: &ort::session::SessionOutputs<'_>,
    name: &str,
) -> Result<(Vec<usize>, Vec<f32>), String> {
    let value = outputs
        .get(name)
        .ok_or_else(|| format!("quick voice: the graph gave no {name}"))?;
    let (shape, data) = value
        .try_extract_tensor::<f32>()
        .map_err(|error| format!("quick voice: {name}: {error}"))?;
    Ok((
        shape.iter().map(|&d| d.max(0) as usize).collect(),
        data.to_vec(),
    ))
}

/// The tokenizer: a unigram model with byte fallback, read straight out
/// of SentencePiece's `tokenizer.model`, whose text needs no rules of its
/// own beyond a word mark before each word.
struct Words {
    model: tokenizers::models::unigram::Unigram,
}

/// SentencePiece's word mark.
const MARK: char = '\u{2581}';

impl Words {
    fn open(path: &Path) -> Result<Words, String> {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?;
        let pieces = spm_pieces(&bytes)?;
        let model = tokenizers::models::unigram::Unigram::from(pieces, Some(0), true)
            .map_err(|error| format!("quick voice tokenizer: {error}"))?;
        Ok(Words { model })
    }

    fn ids(&self, text: &str) -> Result<Vec<i64>, String> {
        use tokenizers::Model as _;
        let mut marked = String::with_capacity(text.len() + 4);
        marked.push(MARK);
        for c in text.chars() {
            marked.push(if c == ' ' { MARK } else { c });
        }
        Ok(self
            .model
            .tokenize(&marked)
            .map_err(|error| format!("quick voice tokenizer: {error}"))?
            .into_iter()
            .map(|token| i64::from(token.id))
            .collect())
    }
}

/// The pieces and scores of a SentencePiece model: field 1 of its
/// `ModelProto`, each a `SentencePiece` of a piece (1) and a score (2).
/// Everything else in the file is skipped.
fn spm_pieces(bytes: &[u8]) -> Result<Vec<(String, f64)>, String> {
    let mut pieces = Vec::new();
    for (field, value) in Proto(bytes) {
        if field != 1 {
            continue;
        }
        let Wire::Bytes(entry) = value? else {
            return Err("quick voice tokenizer: a piece is not a message".into());
        };
        let mut piece = None;
        let mut score = 0.0f64;
        for (inner, value) in Proto(entry) {
            match (inner, value?) {
                (1, Wire::Bytes(text)) => {
                    piece = Some(String::from_utf8_lossy(text).into_owned());
                }
                (2, Wire::Fixed32(bits)) => score = f64::from(f32::from_bits(bits)),
                _ => {}
            }
        }
        pieces.push((
            piece.ok_or("quick voice tokenizer: a piece with no text")?,
            score,
        ));
    }
    if pieces.is_empty() {
        return Err("quick voice tokenizer: no pieces".into());
    }
    Ok(pieces)
}

/// One field's value in protobuf's wire format.
enum Wire<'a> {
    /// A length-delimited field: a string or a message.
    Bytes(&'a [u8]),
    Fixed32(u32),
    /// A number the tokenizer does not need.
    Skipped,
}

/// A protobuf message's fields, in order.
struct Proto<'a>(&'a [u8]);

impl<'a> Iterator for Proto<'a> {
    type Item = (u64, Result<Wire<'a>, String>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let key = match varint(&mut self.0) {
            Ok(key) => key,
            Err(error) => {
                self.0 = &[];
                return Some((0, Err(error)));
            }
        };
        let field = key >> 3;
        let short = || "quick voice tokenizer: the file is cut short".to_owned();
        let value = match key & 7 {
            0 => varint(&mut self.0).map(|_| Wire::Skipped),
            1 => match self.0.split_first_chunk::<8>() {
                Some((_, rest)) => {
                    self.0 = rest;
                    Ok(Wire::Skipped)
                }
                None => Err(short()),
            },
            2 => varint(&mut self.0).and_then(|length| {
                let length = usize::try_from(length).map_err(|_| short())?;
                if length > self.0.len() {
                    return Err(short());
                }
                let (head, rest) = self.0.split_at(length);
                self.0 = rest;
                Ok(Wire::Bytes(head))
            }),
            5 => match self.0.split_first_chunk::<4>() {
                Some((head, rest)) => {
                    self.0 = rest;
                    Ok(Wire::Fixed32(u32::from_le_bytes(*head)))
                }
                None => Err(short()),
            },
            other => Err(format!("quick voice tokenizer: wire type {other}")),
        };
        if value.is_err() {
            self.0 = &[];
        }
        Some((field, value))
    }
}

fn varint(bytes: &mut &[u8]) -> Result<u64, String> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes
            .split_first()
            .ok_or("quick voice tokenizer: the file is cut short")?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    Err("quick voice tokenizer: a number runs on".into())
}

/// A `.npy` file of `f32`, little-endian: its numbers.
fn npy_f32(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let bad = || "quick voice: an unreadable .npy".to_owned();
    if bytes.get(..6) != Some(b"\x93NUMPY") {
        return Err(bad());
    }
    let major = *bytes.get(6).ok_or_else(bad)?;
    let (header, start) = if major == 1 {
        (
            usize::from(u16::from_le_bytes([
                *bytes.get(8).ok_or_else(bad)?,
                *bytes.get(9).ok_or_else(bad)?,
            ])),
            10,
        )
    } else {
        let len = bytes.get(8..12).ok_or_else(bad)?;
        (
            u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize,
            12,
        )
    };
    let text = std::str::from_utf8(bytes.get(start..start + header).ok_or_else(bad)?)
        .map_err(|_| bad())?;
    if !text.contains("'<f4'") || text.contains("'fortran_order': True") {
        return Err(bad());
    }
    let data = bytes.get(start + header..).ok_or_else(bad)?;
    Ok(data
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect())
}

/// How noisy each frame's start is: the square of the spread of the
/// noise the flow begins from. Kyutai's default.
const TEMPERATURE: f32 = 0.7;

/// Words per second the length cap allows, and seconds on top: a piece
/// that has not ended by then has lost its way.
const TOKENS_A_SECOND: f64 = 3.0;
const SPARE_SECONDS: f64 = 2.0;
const FRAME_RATE: f64 = 12.5;

/// The language model's odds, as a logit, past which the speech is over.
const END_LOGIT: f32 = -4.0;

/// Frames the decoder is given at once.
const DECODE_FRAMES: usize = 15;

/// Threads for the networks run a frame at a time: a step that small
/// waits on memory, and more threads only fight over it.
const STEP_THREADS: usize = 4;

/// One language's networks, open.
pub struct Pocket {
    code: String,
    bundle: Bundle,
    words: Words,
    start_of_voice: Option<Vec<f32>>,
    encoder: Shared,
    text: Shared,
    main: Shared,
    flow: Shared,
    decoder: Shared,
}

fn lock(model: &Shared) -> Result<std::sync::MutexGuard<'_, concat_infer::Model>, String> {
    model
        .lock()
        .map_err(|_| "quick voice: a network is poisoned".to_owned())
}

/// Runs `inputs` once through `model`, and `read` over what it gives.
fn run_once<T>(
    model: &Shared,
    inputs: Vec<Fed>,
    read: impl FnOnce(&mut ort::session::SessionOutputs<'_>) -> Result<T, String>,
) -> Result<T, ReadError> {
    let mut guard = lock(model)?;
    let mut inputs = Some(inputs);
    let mut read = Some(read);
    guard
        .run(|session| {
            // Opened on the CPU, so a run is never tried twice; were it,
            // the second would say so rather than run on nothing.
            let (inputs, read) = inputs
                .take()
                .zip(read.take())
                .ok_or("quick voice: a run was tried twice")?;
            let mut outputs = session
                .run(inputs)
                .map_err(|error| format!("quick voice: {error}"))?;
            read(&mut outputs)
        })
        .map_err(ReadError::Runtime)
}

/// The name of a session's output `index`.
fn output_name(model: &Shared, index: usize) -> Result<String, String> {
    lock(model)?
        .session()
        .outputs()
        .get(index)
        .map(|outlet| outlet.name().to_owned())
        .ok_or_else(|| format!("quick voice: a network has no output {index}"))
}

/// Which of a state's slots a session takes: the decoder's export lists
/// the voice encoder's state beside its own.
fn taken(model: &Shared, slots: &[Slot]) -> Result<Vec<Slot>, String> {
    let guard = lock(model)?;
    let inputs: Vec<&str> = guard
        .session()
        .inputs()
        .iter()
        .map(|outlet| outlet.name())
        .collect();
    Ok(slots
        .iter()
        .filter(|slot| inputs.contains(&slot.input_name.as_str()))
        .cloned()
        .collect())
}

/// A voice, heard: the language model's state once it has been prompted
/// with the recording, from which every piece of a read starts.
pub struct Voice {
    held: Vec<Held>,
}

/// A small, quick generator for the noise each frame starts from: the
/// same seed gives the same read.
struct Noise(u64);

impl Noise {
    fn seeded() -> Noise {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Noise(seed | 1)
    }

    fn unit(&mut self) -> f64 {
        // xorshift64*, then the top 53 bits as a fraction in (0, 1].
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let bits = self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
        (bits as f64 + 1.0) / (1u64 << 53) as f64
    }

    /// A normal deviate, by Box and Muller.
    fn normal(&mut self) -> f32 {
        let (u, v) = (self.unit(), self.unit());
        ((-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()) as f32
    }
}

/// The names the language model's two outputs go by: the conditioning
/// vector and the end-of-speech logit.
struct MainOutputs {
    conditioning: String,
    end: String,
}

impl Pocket {
    /// Opens `code`'s networks in `dir`, or finds them open from an
    /// earlier read. `loading` is told when they are really being read in.
    pub fn open(dir: &Path, code: &str, loading: &mut dyn FnMut()) -> Result<Pocket, String> {
        if !has_language(dir, code) {
            return Err(format!("the quick voice's {code} files are not downloaded"));
        }
        let folder = dir.join(code);
        let bundle: Bundle = serde_json::from_slice(
            &std::fs::read(folder.join("bundle.json"))
                .map_err(|error| format!("quick voice: bundle.json: {error}"))?,
        )
        .map_err(|error| format!("quick voice: bundle.json: {error}"))?;
        let start_of_voice = if bundle.insert_bos_before_voice {
            let numbers = npy_f32(
                &std::fs::read(folder.join("bos_before_voice.npy"))
                    .map_err(|error| format!("quick voice: bos_before_voice.npy: {error}"))?,
            )?;
            if numbers.len() != bundle.conditioning_dim {
                return Err("quick voice: the start-of-voice frame is the wrong size".into());
            }
            Some(numbers)
        } else {
            None
        };
        let step = Options::cpu(STEP_THREADS.min(concat_infer::threads()));
        let whole = Options::cpu(concat_infer::threads());
        let mut open = |name: &str, options: Options| {
            concat_infer::cached(&folder.join(name), options, loading)
        };
        Ok(Pocket {
            code: code.to_owned(),
            words: Words::open(&folder.join("tokenizer.model"))?,
            start_of_voice,
            encoder: open("mimi_encoder.onnx", whole)?,
            text: open("text_conditioner.onnx", step)?,
            main: open(language_model(code)?, step)?,
            flow: open("flow_lm_flow_int8.onnx", step)?,
            decoder: open("mimi_decoder_int8.onnx", whole)?,
            bundle,
        })
    }

    /// The language it reads.
    pub fn code(&self) -> &str {
        &self.code
    }

    fn main_outputs(&self) -> Result<MainOutputs, String> {
        Ok(MainOutputs {
            conditioning: output_name(&self.main, 0)?,
            end: output_name(&self.main, 1)?,
        })
    }

    /// Hears the voice in `samples`, mono at [`SAMPLE_RATE`].
    pub fn hear(&self, samples: &[f32]) -> Result<Voice, ReadError> {
        let width = self.bundle.conditioning_dim;
        let audio = f32_value(vec![1, 1, samples.len()], samples.to_vec())?;
        let encoded = run_once(
            &self.encoder,
            vec![("audio".into(), audio.into())],
            |outputs| {
                let value = &outputs[0];
                let (_, data) = value
                    .try_extract_tensor::<f32>()
                    .map_err(|error| format!("quick voice: the voice: {error}"))?;
                Ok(data.to_vec())
            },
        )?;
        if encoded.is_empty() || encoded.len() % width != 0 {
            return Err(ReadError::Other(
                "quick voice: the voice came out the wrong shape".into(),
            ));
        }
        let mut frames = Vec::with_capacity(encoded.len() + width);
        if let Some(start) = &self.start_of_voice {
            frames.extend_from_slice(start);
        }
        frames.extend_from_slice(&encoded);
        let slots = &self.bundle.flow_lm_state_manifest;
        let mut state = State::fresh(slots)?;
        self.prompt(&mut state, frames)?;
        Ok(Voice {
            held: state.hold()?,
        })
    }

    /// Runs the language model over `frames` of conditioning, `[T, width]`
    /// laid flat, with no speech: the prompt it then writes after.
    fn prompt(&self, state: &mut State, frames: Vec<f32>) -> Result<(), ReadError> {
        let width = self.bundle.conditioning_dim;
        let slots = &self.bundle.flow_lm_state_manifest;
        let mut inputs: Vec<Fed> = vec![
            (
                "sequence".into(),
                f32_value(vec![1, 0, self.bundle.latent_dim], Vec::new())?.into(),
            ),
            (
                "text_embeddings".into(),
                f32_value(vec![1, frames.len() / width, width], frames)?.into(),
            ),
        ];
        state.feed(slots, &mut inputs)?;
        run_once(&self.main, inputs, |outputs| state.take(slots, outputs))
    }

    /// Reads `text` in `voice` as mono samples at [`SAMPLE_RATE`].
    /// `progress` is told how far it is, `0..=1`, after each piece;
    /// `cancel` is looked at every frame.
    pub fn speak(
        &self,
        text: &str,
        voice: &Voice,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Vec<f32>, ReadError> {
        let pieces = self.pieces(text)?;
        let total: usize = pieces
            .iter()
            .map(|(ids, _)| ids.len())
            .sum::<usize>()
            .max(1);
        let names = self.main_outputs()?;
        let mut frames: Vec<f32> = Vec::new();
        let mut done = 0usize;
        let mut noise = Noise::seeded();
        for (ids, after_end) in &pieces {
            if cancel.load(Ordering::Relaxed) {
                return Err(ReadError::Cancelled);
            }
            let written = self.write(ids, *after_end, voice, &names, &mut noise, cancel)?;
            frames.extend_from_slice(&written);
            done += ids.len();
            progress(done as f32 / total as f32);
        }
        self.decode(&frames, cancel)
    }

    /// The text in pieces of at most the bundle's tokens, each ending at a
    /// sentence where one fits and at a clause where none does, as tokens,
    /// with the frames each is let run past its end.
    fn pieces(&self, text: &str) -> Result<Vec<(Vec<i64>, usize)>, String> {
        let limit = self.bundle.max_token_per_chunk.max(8);
        let mut pieces: Vec<(Vec<i64>, usize)> = Vec::new();
        let mut current = String::new();
        let mut current_ids: Vec<i64> = Vec::new();
        for sentence in clauses(text, limit, &|piece| {
            self.words
                .ids(&self.prepared(piece))
                .map(|ids| ids.len())
                .unwrap_or(0)
        }) {
            let joined = if current.is_empty() {
                sentence.clone()
            } else {
                format!("{current} {sentence}")
            };
            let ids = self.words.ids(&self.prepared(&joined))?;
            if ids.len() > limit && !current.is_empty() {
                pieces.push((std::mem::take(&mut current_ids), self.after_end(&current)));
                current = sentence.clone();
                current_ids = self.words.ids(&self.prepared(&sentence))?;
            } else {
                current = joined;
                current_ids = ids;
            }
        }
        if !current.is_empty() {
            pieces.push((current_ids, self.after_end(&current)));
        }
        pieces.retain(|(ids, _)| !ids.is_empty());
        if pieces.is_empty() {
            return Err("nothing to say: the text is empty".into());
        }
        Ok(pieces)
    }

    /// A piece as the model was taught to read one: on one line, starting
    /// with a capital and ending with a stop.
    fn prepared(&self, text: &str) -> String {
        let mut text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if self.bundle.remove_semicolons {
            text = text.replace(';', ",");
        }
        let mut chars = text.chars();
        if let Some(first) = chars.next() {
            text = first.to_uppercase().chain(chars).collect();
        }
        if text.chars().last().is_some_and(char::is_alphanumeric) {
            text.push('.');
        }
        if self.bundle.pad_with_spaces_for_short_inputs && text.split_whitespace().count() < 5 {
            text = format!("        {text}");
        }
        text
    }

    /// Frames a piece is let run past where the model says it ends: a
    /// short one ends abruptly otherwise.
    fn after_end(&self, text: &str) -> usize {
        self.bundle
            .model_recommended_frames_after_eos
            .unwrap_or_else(|| {
                let guess = if text.split_whitespace().count() <= 4 {
                    3
                } else {
                    1
                };
                guess + 2
            })
    }

    /// Writes one piece's frames.
    fn write(
        &self,
        ids: &[i64],
        after_end: usize,
        voice: &Voice,
        names: &MainOutputs,
        noise: &mut Noise,
        cancel: &AtomicBool,
    ) -> Result<Vec<f32>, ReadError> {
        let slots = &self.bundle.flow_lm_state_manifest;
        let latent = self.bundle.latent_dim;
        let width = self.bundle.conditioning_dim;
        let mut state = State::from_held(&voice.held)?;

        let tokens = Tensor::from_array((vec![1usize, ids.len()], ids.to_vec()))
            .map_err(|error| format!("quick voice: {error}"))?
            .into_dyn();
        let embedded = run_once(
            &self.text,
            vec![("token_ids".into(), tokens.into())],
            |outputs| {
                let (_, data) = outputs[0]
                    .try_extract_tensor::<f32>()
                    .map_err(|error| format!("quick voice: the words: {error}"))?;
                Ok(data.to_vec())
            },
        )?;
        self.prompt(&mut state, embedded)?;

        let limit =
            ((ids.len() as f64 / TOKENS_A_SECOND + SPARE_SECONDS) * FRAME_RATE).ceil() as usize;
        let spread = TEMPERATURE.sqrt();
        let mut previous = vec![f32::NAN; latent];
        let mut written: Vec<f32> = Vec::new();
        let mut ended: Option<usize> = None;
        for step in 0..limit {
            if cancel.load(Ordering::Relaxed) {
                return Err(ReadError::Cancelled);
            }
            let mut inputs: Vec<Fed> = vec![
                (
                    "sequence".into(),
                    f32_value(vec![1, 1, latent], std::mem::take(&mut previous))?.into(),
                ),
                (
                    "text_embeddings".into(),
                    f32_value(vec![1, 0, width], Vec::new())?.into(),
                ),
            ];
            state.feed(slots, &mut inputs)?;
            let (conditioning, end) = run_once(&self.main, inputs, |outputs| {
                let (_, conditioning) = take_f32(outputs, &names.conditioning)?;
                let (_, end) = take_f32(outputs, &names.end)?;
                state.take(slots, outputs)?;
                Ok((
                    conditioning,
                    end.first().copied().unwrap_or(f32::NEG_INFINITY),
                ))
            })?;
            if ended.is_none() && end > END_LOGIT {
                ended = Some(step);
            }
            if ended.is_some_and(|at| step >= at + after_end) {
                break;
            }
            let mut x: Vec<f32> = (0..latent).map(|_| noise.normal() * spread).collect();
            let flow = run_once(
                &self.flow,
                vec![
                    (
                        "c".into(),
                        f32_value(vec![1, conditioning.len()], conditioning)?.into(),
                    ),
                    ("s".into(), f32_value(vec![1, 1], vec![0.0])?.into()),
                    ("t".into(), f32_value(vec![1, 1], vec![1.0])?.into()),
                    ("x".into(), f32_value(vec![1, latent], x.clone())?.into()),
                ],
                |outputs| {
                    let (_, flow) = outputs[0]
                        .try_extract_tensor::<f32>()
                        .map_err(|error| format!("quick voice: the flow: {error}"))?;
                    Ok(flow.to_vec())
                },
            )?;
            for (value, step) in x.iter_mut().zip(&flow) {
                *value += step;
            }
            written.extend_from_slice(&x);
            previous = x;
            if step + 1 == limit && ended.is_none() {
                log::warn!(
                    "quick voice: no end in {limit} frames for {} tokens - the piece was cut",
                    ids.len()
                );
            }
        }
        Ok(written)
    }

    /// The decoder over every frame written: sound.
    fn decode(&self, frames: &[f32], cancel: &AtomicBool) -> Result<Vec<f32>, ReadError> {
        let latent = self.bundle.latent_dim;
        let slots = taken(&self.decoder, &self.bundle.mimi_state_manifest)?;
        let mut state = State::fresh(&slots)?;
        let mut samples = Vec::with_capacity(frames.len() / latent * 1920);
        for chunk in frames.chunks(DECODE_FRAMES * latent) {
            if cancel.load(Ordering::Relaxed) {
                return Err(ReadError::Cancelled);
            }
            let mut inputs: Vec<Fed> = vec![(
                "latent".into(),
                f32_value(vec![1, chunk.len() / latent, latent], chunk.to_vec())?.into(),
            )];
            state.feed(&slots, &mut inputs)?;
            let sound = run_once(&self.decoder, inputs, |outputs| {
                let (_, sound) = outputs[0]
                    .try_extract_tensor::<f32>()
                    .map_err(|error| format!("quick voice: the sound: {error}"))?;
                let sound = sound.to_vec();
                state.take(&slots, outputs)?;
                Ok(sound)
            })?;
            samples.extend_from_slice(&sound);
        }
        Ok(samples)
    }
}

/// `text` in sentences, and a sentence longer than `limit` tokens (as
/// `count` counts them) in its clauses: where a piece may end.
fn clauses(text: &str, limit: usize, count: &dyn Fn(&str) -> usize) -> Vec<String> {
    let mut out = Vec::new();
    for sentence in split_after(text, &['.', '!', '?', '\u{2026}', '\n']) {
        if count(&sentence) <= limit {
            out.push(sentence);
            continue;
        }
        out.extend(split_after(&sentence, &[',', ';', ':']));
    }
    out
}

/// `text` cut after each run of `marks`, trimmed, the empty pieces gone.
fn split_after(text: &str, marks: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_marks = false;
    for c in text.chars() {
        let mark = marks.contains(&c);
        if in_marks && !mark {
            out.push(std::mem::take(&mut current));
        }
        in_marks = mark;
        current.push(c);
    }
    out.push(current);
    out.into_iter()
        .map(|piece| piece.trim().to_owned())
        .filter(|piece| !piece.is_empty())
        .collect()
}

/// Where the model's files live under the speech models' folder.
pub fn dir_in(models: &Path) -> PathBuf {
    models.join(ID)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_the_same_eight_files_with_digests() {
        for language in LANGUAGES {
            let names: Vec<&str> = files(language.code)
                .map(|file| file.local.split('/').nth(1).unwrap_or(""))
                .collect();
            assert_eq!(names.len(), 8, "{}", language.code);
            for role in [
                "bundle.json",
                "tokenizer.model",
                "bos_before_voice.npy",
                "text_conditioner.onnx",
                "mimi_encoder.onnx",
                "flow_lm_flow_int8.onnx",
                "mimi_decoder_int8.onnx",
            ] {
                assert!(names.contains(&role), "{}: {role}", language.code);
            }
            assert!(language_model(language.code).is_ok(), "{}", language.code);
            for file in files(language.code) {
                assert_eq!(file.sha256.len(), 64, "{}", file.id);
                assert!(file.upstream.contains("/resolve/"), "{}", file.id);
                assert!(file.id.starts_with("pocket-tts-"), "{}", file.id);
            }
        }
        assert_eq!(files(FIRST).map(|file| file.bytes).sum::<u64>(), BYTES);
        let ids: std::collections::HashSet<_> = FILES.iter().map(|file| file.id).collect();
        assert_eq!(ids.len(), FILES.len());
    }

    #[test]
    fn a_protobuf_is_read_field_by_field() {
        // Field 1, a message holding field 1 "ab" and field 2 the float
        // 0.5; then field 2, a varint, skipped.
        let mut inner = vec![0x0a, 2, b'a', b'b', 0x15];
        inner.extend_from_slice(&0.5f32.to_le_bytes());
        let mut bytes = vec![0x0a, inner.len() as u8];
        bytes.extend_from_slice(&inner);
        bytes.extend_from_slice(&[0x10, 0x96, 0x01]);
        assert_eq!(spm_pieces(&bytes).unwrap(), vec![("ab".to_owned(), 0.5)]);
        assert!(spm_pieces(&[0x0a, 9, 1]).is_err(), "cut short");
    }

    #[test]
    fn a_npy_header_is_skipped_to_its_numbers() {
        let header = "{'descr': '<f4', 'fortran_order': False, 'shape': (1, 2), }";
        let mut bytes = b"\x93NUMPY\x01\x00".to_vec();
        bytes.extend_from_slice(&(header.len() as u16).to_le_bytes());
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&1.5f32.to_le_bytes());
        bytes.extend_from_slice(&(-2.0f32).to_le_bytes());
        assert_eq!(npy_f32(&bytes).unwrap(), vec![1.5, -2.0]);
    }

    #[test]
    fn text_is_cut_at_sentences_and_long_ones_at_clauses() {
        let words = |piece: &str| piece.split_whitespace().count();
        assert_eq!(
            clauses("One two. Three four!  Five?", 10, &words),
            vec!["One two.", "Three four!", "Five?"]
        );
        assert_eq!(
            clauses("a b c, d e f; g h", 4, &words),
            vec!["a b c,", "d e f;", "g h"]
        );
        assert_eq!(
            split_after("Wait... what?", &['.', '?']),
            vec!["Wait...", "what?"]
        );
    }

    #[test]
    fn noise_is_spread_like_a_normal() {
        let mut noise = Noise(12345);
        let draws: Vec<f32> = (0..20_000).map(|_| noise.normal()).collect();
        let mean = draws.iter().sum::<f32>() / draws.len() as f32;
        let var = draws.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / draws.len() as f32;
        assert!(mean.abs() < 0.03, "{mean}");
        assert!((var - 1.0).abs() < 0.05, "{var}");
    }

    /// A read with the real model, where `CONCAT_POCKET_DIR` names a folder
    /// holding `en/` (or the language `CONCAT_POCKET_LANG` names): written
    /// to `$CONCAT_POCKET_OUT` when it is set.
    #[test]
    #[ignore = "needs the model's files"]
    fn a_read_comes_out_as_speech() {
        let Ok(dir) = std::env::var("CONCAT_POCKET_DIR") else {
            return;
        };
        let code = std::env::var("CONCAT_POCKET_LANG").unwrap_or_else(|_| "en".to_owned());
        let pocket = Pocket::open(Path::new(&dir), &code, &mut || {}).expect("opens");
        let reference = std::env::var("CONCAT_POCKET_VOICE").expect("a voice recording");
        let options = concat_media::AudioOptions {
            duration: Some(10.0),
            rate: SAMPLE_RATE,
            channels: 1,
            format: concat_media::SampleFormat::F32,
            ..Default::default()
        };
        let samples = concat_media::AudioDecoder::open(Path::new(&reference), &options)
            .expect("the voice opens")
            .collect_f32()
            .expect("the voice reads");
        let started = std::time::Instant::now();
        let voice = pocket.hear(&samples).expect("hears");
        let heard = started.elapsed().as_secs_f32();
        let text = std::env::var("CONCAT_POCKET_TEXT").unwrap_or_else(|_| {
            "Hello there. My name is Elizabeth, and I read books aloud for anyone \
             who wants to listen."
                .to_owned()
        });
        let text = text.as_str();
        let spoken = pocket
            .speak(text, &voice, &AtomicBool::new(false), &mut |_| {})
            .expect("speaks");
        let seconds = spoken.len() as f32 / SAMPLE_RATE as f32;
        let took = started.elapsed().as_secs_f32() - heard;
        eprintln!("heard the voice in {heard:.2}s; wrote {seconds:.2}s of speech in {took:.2}s");
        assert!(seconds > 3.0 && seconds < 20.0, "{seconds}");
        let peak = spoken.iter().fold(0.0f32, |peak, x| peak.max(x.abs()));
        assert!(peak > 0.05 && peak.is_finite(), "{peak}");
        let out = std::env::var("CONCAT_POCKET_OUT").unwrap_or_else(|_| {
            std::env::temp_dir()
                .join("pocket-read.wav")
                .display()
                .to_string()
        });
        std::fs::write(&out, crate::tts::wav_bytes(&spoken, SAMPLE_RATE)).unwrap();
        // Heard back, where a transcription model is named: the words
        // read are the words written.
        if let Ok(whisper) = std::env::var("CONCAT_WHISPER_MODEL") {
            let heard = hear_back(Path::new(&whisper), Path::new(&out), &code);
            eprintln!("heard back: {heard}");
            let heard = heard.to_lowercase();
            // The words checked are the default text's.
            if std::env::var("CONCAT_POCKET_TEXT").is_ok() {
                return;
            }
            for word in ["hello", "elizabeth", "books", "aloud", "anyone", "listen"] {
                assert!(heard.contains(word), "{word} missing from {heard:?}");
            }
        }
    }

    fn hear_back(model: &Path, wav: &Path, code: &str) -> String {
        use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};
        let options = concat_media::AudioOptions {
            rate: 16_000,
            channels: 1,
            format: concat_media::SampleFormat::F32,
            ..Default::default()
        };
        let samples = concat_media::AudioDecoder::open(wav, &options)
            .expect("the read opens")
            .collect_f32()
            .expect("the read decodes");
        // Half a second of quiet first: the transcriber misses a first
        // word that starts on the first sample.
        let samples = [vec![0.0; 8_000], samples].concat();
        let context = WhisperContext::new_with_params(model, WhisperContextParameters::default())
            .expect("whisper loads");
        let mut state = context.create_state().expect("a state");
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some(code));
        params.set_print_progress(false);
        params.set_print_realtime(false);
        state.full(params, &samples).expect("whisper runs");
        state
            .as_iter()
            .filter_map(|segment| segment.to_str_lossy().ok().map(|text| text.into_owned()))
            .collect::<Vec<_>>()
            .join(" ")
    }
}
