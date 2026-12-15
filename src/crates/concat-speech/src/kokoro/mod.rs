// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Many voices in eight languages: Kokoro-82M v1.0 on ONNX Runtime.
//!
//! hexgrad's 82-million-parameter model (Apache-2.0; credited in
//! THIRD_PARTY_NOTICES.md), as the full-precision export onnx-community
//! publishes, with its 54 voices: each a table of 510 style vectors, one
//! per length of input. The network reads phonemes, not letters, and
//! everything that turns text into them is ours:
//!
//! 1. **Phonemes** ([`phonemize`]): per language, text normalised (numbers,
//!    dates, money said in words) and written in the symbols the model was
//!    trained on. English looks words up in two pronouncing dictionaries
//!    (US and British, Apache-2.0, downloaded with the model) and spells
//!    the rest out by rule; Spanish, Italian, Portuguese and Hindi are
//!    regular enough to be spelt by rule alone.
//! 2. **Pieces** ([`pieces`]): the phonemes cut at sentences, and inside a
//!    long sentence at its clauses, into pieces of at most [`MAX_TOKENS`]
//!    symbols - the model's context - and of a few dozen at least, where
//!    a short piece is joined to the next, since a voice is weakest on a
//!    handful of sounds.
//! 3. **Synthesis**: each piece's symbols as the model's ids, between the
//!    pad id at either end, the voice's style vector for that length, and
//!    the rate; 24 kHz samples out, the pieces joined.
//!
//! The model runs on the CPU, at full precision. CoreML will not compile
//! its graph (its dimensions are unbounded). The smaller exports were
//! tried and lost: the half-precision one is as fast but turns some
//! sentences into silence (its sums overflow), and the 8-bit one, at 92
//! MB, is three times slower on an ARM CPU and under x86 emulation alike,
//! and further from the full model's sound.

pub mod en;
pub mod es;
pub mod hi;
pub mod it;
pub mod pt;
pub mod text;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use concat_core::Halt;
use concat_infer::ort::value::Tensor;
use concat_infer::{Model, Options};
use serde::{Deserialize, Serialize};

use crate::DownloadProgress;
use crate::tts::ReadError;

/// The model's id, as Settings and a request name it.
pub const ID: &str = "kokoro-82m-v1.0";

/// The rate it speaks at.
pub const SAMPLE_RATE: u32 = 24_000;

/// The most phonemes one run takes: 512 ids, less the pad at each end.
pub const MAX_TOKENS: usize = 510;

/// The language a voice speaks, and so which spelling rules read its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Language {
    /// American English.
    EnglishUs,
    /// British English.
    EnglishGb,
    /// Castilian Spanish.
    Spanish,
    /// French of France.
    French,
    /// Hindi, written in Devanagari.
    Hindi,
    /// Italian.
    Italian,
    /// Japanese.
    Japanese,
    /// Mandarin Chinese.
    Chinese,
    /// Brazilian Portuguese.
    Portuguese,
}

impl Language {
    /// Every language, in the order the voice list groups them.
    pub const ALL: [Language; 9] = [
        Language::EnglishUs,
        Language::EnglishGb,
        Language::Spanish,
        Language::French,
        Language::Hindi,
        Language::Italian,
        Language::Japanese,
        Language::Chinese,
        Language::Portuguese,
    ];

    /// Its code: BCP 47, as the interface's locales are named.
    pub fn code(self) -> &'static str {
        match self {
            Language::EnglishUs => "en-US",
            Language::EnglishGb => "en-GB",
            Language::Spanish => "es",
            Language::French => "fr",
            Language::Hindi => "hi",
            Language::Italian => "it",
            Language::Japanese => "ja",
            Language::Chinese => "zh",
            Language::Portuguese => "pt-BR",
        }
    }

    /// Whether it is English, of either side.
    pub fn is_english(self) -> bool {
        matches!(self, Language::EnglishUs | Language::EnglishGb)
    }

    /// Whether this build can read it: the languages whose spelling rules
    /// are written.
    pub fn readable(self) -> bool {
        !matches!(
            self,
            Language::French | Language::Japanese | Language::Chinese
        )
    }

    /// The language a locale's people would most likely want read: the
    /// interface's, where a voice speaks it.
    pub fn for_locale(locale: &str) -> Option<Language> {
        let lower = locale.to_ascii_lowercase();
        let base = lower.split(['-', '_']).next().unwrap_or_default();
        Some(match base {
            "en" if lower.ends_with("gb") || lower.ends_with("uk") => Language::EnglishGb,
            "en" => Language::EnglishUs,
            "es" => Language::Spanish,
            "fr" => Language::French,
            "hi" => Language::Hindi,
            "it" => Language::Italian,
            "ja" => Language::Japanese,
            "zh" => Language::Chinese,
            "pt" => Language::Portuguese,
            _ => return None,
        })
    }
}

/// One of the model's voices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Voice {
    /// What a request names it by.
    pub id: i32,
    /// Its name as the model card gives it: the language's letter, the
    /// gender's, and a name - `af_heart` is Heart, American, female.
    pub name: &'static str,
    /// The language it speaks.
    pub language: Language,
    /// A woman's voice, as the model card says; a man's otherwise.
    pub female: bool,
}

/// The 54 voices of the model card, in its order.
pub const VOICES: &[Voice] = &[
    Voice {
        id: 0,
        name: "af_alloy",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 1,
        name: "af_aoede",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 2,
        name: "af_bella",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 3,
        name: "af_heart",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 4,
        name: "af_jessica",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 5,
        name: "af_kore",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 6,
        name: "af_nicole",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 7,
        name: "af_nova",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 8,
        name: "af_river",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 9,
        name: "af_sarah",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 10,
        name: "af_sky",
        language: Language::EnglishUs,
        female: true,
    },
    Voice {
        id: 11,
        name: "am_adam",
        language: Language::EnglishUs,
        female: false,
    },
    Voice {
        id: 12,
        name: "am_echo",
        language: Language::EnglishUs,
        female: false,
    },
    Voice {
        id: 13,
        name: "am_eric",
        language: Language::EnglishUs,
        female: false,
    },
    Voice {
        id: 14,
        name: "am_fenrir",
        language: Language::EnglishUs,
        female: false,
    },
    Voice {
        id: 15,
        name: "am_liam",
        language: Language::EnglishUs,
        female: false,
    },
    Voice {
        id: 16,
        name: "am_michael",
        language: Language::EnglishUs,
        female: false,
    },
    Voice {
        id: 17,
        name: "am_onyx",
        language: Language::EnglishUs,
        female: false,
    },
    Voice {
        id: 18,
        name: "am_puck",
        language: Language::EnglishUs,
        female: false,
    },
    Voice {
        id: 19,
        name: "am_santa",
        language: Language::EnglishUs,
        female: false,
    },
    Voice {
        id: 20,
        name: "bf_alice",
        language: Language::EnglishGb,
        female: true,
    },
    Voice {
        id: 21,
        name: "bf_emma",
        language: Language::EnglishGb,
        female: true,
    },
    Voice {
        id: 22,
        name: "bf_isabella",
        language: Language::EnglishGb,
        female: true,
    },
    Voice {
        id: 23,
        name: "bf_lily",
        language: Language::EnglishGb,
        female: true,
    },
    Voice {
        id: 24,
        name: "bm_daniel",
        language: Language::EnglishGb,
        female: false,
    },
    Voice {
        id: 25,
        name: "bm_fable",
        language: Language::EnglishGb,
        female: false,
    },
    Voice {
        id: 26,
        name: "bm_george",
        language: Language::EnglishGb,
        female: false,
    },
    Voice {
        id: 27,
        name: "bm_lewis",
        language: Language::EnglishGb,
        female: false,
    },
    Voice {
        id: 28,
        name: "ef_dora",
        language: Language::Spanish,
        female: true,
    },
    Voice {
        id: 29,
        name: "em_alex",
        language: Language::Spanish,
        female: false,
    },
    Voice {
        id: 30,
        name: "em_santa",
        language: Language::Spanish,
        female: false,
    },
    Voice {
        id: 31,
        name: "ff_siwis",
        language: Language::French,
        female: true,
    },
    Voice {
        id: 32,
        name: "hf_alpha",
        language: Language::Hindi,
        female: true,
    },
    Voice {
        id: 33,
        name: "hf_beta",
        language: Language::Hindi,
        female: true,
    },
    Voice {
        id: 34,
        name: "hm_omega",
        language: Language::Hindi,
        female: false,
    },
    Voice {
        id: 35,
        name: "hm_psi",
        language: Language::Hindi,
        female: false,
    },
    Voice {
        id: 36,
        name: "if_sara",
        language: Language::Italian,
        female: true,
    },
    Voice {
        id: 37,
        name: "im_nicola",
        language: Language::Italian,
        female: false,
    },
    Voice {
        id: 38,
        name: "jf_alpha",
        language: Language::Japanese,
        female: true,
    },
    Voice {
        id: 39,
        name: "jf_gongitsune",
        language: Language::Japanese,
        female: true,
    },
    Voice {
        id: 40,
        name: "jf_nezumi",
        language: Language::Japanese,
        female: true,
    },
    Voice {
        id: 41,
        name: "jf_tebukuro",
        language: Language::Japanese,
        female: true,
    },
    Voice {
        id: 42,
        name: "jm_kumo",
        language: Language::Japanese,
        female: false,
    },
    Voice {
        id: 43,
        name: "pf_dora",
        language: Language::Portuguese,
        female: true,
    },
    Voice {
        id: 44,
        name: "pm_alex",
        language: Language::Portuguese,
        female: false,
    },
    Voice {
        id: 45,
        name: "pm_santa",
        language: Language::Portuguese,
        female: false,
    },
    Voice {
        id: 46,
        name: "zf_xiaobei",
        language: Language::Chinese,
        female: true,
    },
    Voice {
        id: 47,
        name: "zf_xiaoni",
        language: Language::Chinese,
        female: true,
    },
    Voice {
        id: 48,
        name: "zf_xiaoxiao",
        language: Language::Chinese,
        female: true,
    },
    Voice {
        id: 49,
        name: "zf_xiaoyi",
        language: Language::Chinese,
        female: true,
    },
    Voice {
        id: 50,
        name: "zm_yunjian",
        language: Language::Chinese,
        female: false,
    },
    Voice {
        id: 51,
        name: "zm_yunxi",
        language: Language::Chinese,
        female: false,
    },
    Voice {
        id: 52,
        name: "zm_yunxia",
        language: Language::Chinese,
        female: false,
    },
    Voice {
        id: 53,
        name: "zm_yunyang",
        language: Language::Chinese,
        female: false,
    },
];

/// The voice a request names.
pub fn voice(id: i32) -> Option<&'static Voice> {
    VOICES.iter().find(|voice| voice.id == id)
}

/// The voice a language opens on: the one the model card grades best.
pub fn default_voice(language: Language) -> &'static Voice {
    let name = match language {
        Language::EnglishUs => "af_heart",
        Language::EnglishGb => "bf_emma",
        Language::Spanish => "ef_dora",
        Language::French => "ff_siwis",
        Language::Hindi => "hf_alpha",
        Language::Italian => "if_sara",
        Language::Japanese => "jf_alpha",
        Language::Chinese => "zf_xiaoxiao",
        Language::Portuguese => "pf_dora",
    };
    VOICES
        .iter()
        .find(|voice| voice.name == name)
        .unwrap_or(&VOICES[3])
}

// ── Files ────────────────────────────────────────────────────────────────

/// One file of the model, as the mirror and the table name it.
struct KnownModel {
    /// What the file is called on the mirror: the model's name and the
    /// file's own, so it never collides on the flat release.
    id: &'static str,
    /// Where it lives in the model's folder.
    local: &'static str,
    upstream: &'static str,
    bytes: u64,
    sha256: &'static str,
}

/// The onnx-community export and its voices, pinned to the Hugging Face
/// commit the digests were taken at, and the English pronouncing
/// dictionaries pinned to theirs. Largest last, so a torn download costs
/// the least.
const FILES: &[KnownModel] = &[
    KnownModel {
        id: "kokoro-82m-v1.0-af_alloy.bin",
        local: "voices/af_alloy.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_alloy.bin",
        bytes: 522_240,
        sha256: "c4a6b876047fd7fb472edf4ebd63cfac7c3b958a7cae7c106e8f038ca6308c45",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-af_aoede.bin",
        local: "voices/af_aoede.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_aoede.bin",
        bytes: 522_240,
        sha256: "4a004c33430762e2461eedb2013fad808ef4ab3121f5300f554476caf58d8361",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-af_bella.bin",
        local: "voices/af_bella.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_bella.bin",
        bytes: 522_240,
        sha256: "f69d836209b78eb8c66e75e3cda491e26ea838a3674257e9d4e5703cbaf55c8b",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-af_heart.bin",
        local: "voices/af_heart.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_heart.bin",
        bytes: 522_240,
        sha256: "d583ccff3cdca2f7fae535cb998ac07e9fcb90f09737b9a41fa2734ec44a8f0b",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-af_jessica.bin",
        local: "voices/af_jessica.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_jessica.bin",
        bytes: 522_240,
        sha256: "a240a5e3c15b43563d6e923bdca8ef5613a23471d9b77653694012435df23bd8",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-af_kore.bin",
        local: "voices/af_kore.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_kore.bin",
        bytes: 522_240,
        sha256: "9be5221b6a941c04b561959b8ff0b06e809444dcc4ab7e75a7b23606f691819e",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-af_nicole.bin",
        local: "voices/af_nicole.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_nicole.bin",
        bytes: 522_240,
        sha256: "cd2191ab31b914ed7b318416b0e4440fdf392ddad9106a060819aa600a64f59a",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-af_nova.bin",
        local: "voices/af_nova.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_nova.bin",
        bytes: 522_240,
        sha256: "18778272caa0d0eebaea251c35fd635f038434f9eee5e691d02a174bd328414f",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-af_river.bin",
        local: "voices/af_river.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_river.bin",
        bytes: 522_240,
        sha256: "00a2bcf82b1d86e8f19902ede58c65ccf6c0e43b44b7d74fad54e5d8933c9c30",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-af_sarah.bin",
        local: "voices/af_sarah.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_sarah.bin",
        bytes: 522_240,
        sha256: "4409fbc125afabacc615d94db5398d847006a737b0247d6892b7a9a0007a2f0a",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-af_sky.bin",
        local: "voices/af_sky.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_sky.bin",
        bytes: 522_240,
        sha256: "4435255c9744f3f31659e0d714ab7689bf65d9e77ec1cce060f083912614f0b9",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-am_adam.bin",
        local: "voices/am_adam.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/am_adam.bin",
        bytes: 522_240,
        sha256: "162b035ed91cfc48b6046982184c645f72edcdd1b82843347f605d7bf7b15716",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-am_echo.bin",
        local: "voices/am_echo.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/am_echo.bin",
        bytes: 522_240,
        sha256: "3968b92c3c4cd1c4416dbded36c13eaa388a90d5788d02a13e4d781f5f8cf3c3",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-am_eric.bin",
        local: "voices/am_eric.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/am_eric.bin",
        bytes: 522_240,
        sha256: "e8b5be17edd1e3636901ce7598baafe2dc8dd8ff707a0c23bf9e461add7e2832",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-am_fenrir.bin",
        local: "voices/am_fenrir.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/am_fenrir.bin",
        bytes: 522_240,
        sha256: "c27989f741f7ee34d273a39d8a595cc0837d35f5ced9a29b7cc162614616df43",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-am_liam.bin",
        local: "voices/am_liam.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/am_liam.bin",
        bytes: 522_240,
        sha256: "52403be32fd047c6a44517cb0bcd6b134f2a18baa73e70ef41651e0eab921ade",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-am_michael.bin",
        local: "voices/am_michael.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/am_michael.bin",
        bytes: 522_240,
        sha256: "1d1f21dd8da39c30705cd4c75d039d265e9bc4a2a93ed09bc9e1b1225eb95ba1",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-am_onyx.bin",
        local: "voices/am_onyx.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/am_onyx.bin",
        bytes: 522_240,
        sha256: "da5d135b424164916d75a68ffb4c2abce3d7d5ccc82dd1ee6cf447ce286145e6",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-am_puck.bin",
        local: "voices/am_puck.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/am_puck.bin",
        bytes: 522_240,
        sha256: "fcf73c989033e9233e0b98713eca600c8c74dcc1614b37009d5450ff4a2274a0",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-am_santa.bin",
        local: "voices/am_santa.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/am_santa.bin",
        bytes: 522_240,
        sha256: "61150cf726ab6c5ed7a99f90a304f91f5a72c00c592e89ec94e5df11c319227a",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-bf_alice.bin",
        local: "voices/bf_alice.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/bf_alice.bin",
        bytes: 522_240,
        sha256: "08afa6ba24da61ea5e8efa139e5aadc938d83f0a6da5a900adaf763ac1da5573",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-bf_emma.bin",
        local: "voices/bf_emma.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/bf_emma.bin",
        bytes: 522_240,
        sha256: "669fe0647f9dd04fcab92f1439a40eeb4c8b4ab1f82e4996fe3d918ce4a63b73",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-bf_isabella.bin",
        local: "voices/bf_isabella.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/bf_isabella.bin",
        bytes: 522_240,
        sha256: "3754352c4aaa46d17f27654ab7518d65b62ad6163a0f55a5f4330c2da2c4e94f",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-bf_lily.bin",
        local: "voices/bf_lily.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/bf_lily.bin",
        bytes: 522_240,
        sha256: "5e0ee32ebe64a467124976b14e69590746f1c4ce41a12b587a50c862edfea335",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-bm_daniel.bin",
        local: "voices/bm_daniel.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/bm_daniel.bin",
        bytes: 522_240,
        sha256: "6b3194bbceffb746733cbc22c8f593dd44e401a71d53895a2dca891bc595a1e8",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-bm_fable.bin",
        local: "voices/bm_fable.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/bm_fable.bin",
        bytes: 522_240,
        sha256: "f889083196807b4adb15e9204252165f503b8d33d3982e681c52443c49d798f1",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-bm_george.bin",
        local: "voices/bm_george.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/bm_george.bin",
        bytes: 522_240,
        sha256: "c4b235a4c1f2cd3b939fed08b899ce9385638b763f7b73a59616c4fc9bd6c9bc",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-bm_lewis.bin",
        local: "voices/bm_lewis.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/bm_lewis.bin",
        bytes: 522_240,
        sha256: "b8f671cef828c30e66fdf0b0756a76bba58f6bb3398cbbf27058642acbcedb97",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-ef_dora.bin",
        local: "voices/ef_dora.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/ef_dora.bin",
        bytes: 522_240,
        sha256: "f66ec66bd295acb18372e37008533a9a3228483ccd294e7538d5d9294ac9a532",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-em_alex.bin",
        local: "voices/em_alex.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/em_alex.bin",
        bytes: 522_240,
        sha256: "27809e9eafdcbcfff90a3016c697568676531de2a2c39cee29c96c7bd6b83e95",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-em_santa.bin",
        local: "voices/em_santa.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/em_santa.bin",
        bytes: 522_240,
        sha256: "ad43b774e1ca24d05c6161297d8aeb770ac3d29bb95daf516727af5f7d543683",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-ff_siwis.bin",
        local: "voices/ff_siwis.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/ff_siwis.bin",
        bytes: 522_240,
        sha256: "a35f5675ad08948e326ae75fd0ea16ba5d0042e4f76b5f3d1df77d0a48c54861",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-hf_alpha.bin",
        local: "voices/hf_alpha.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/hf_alpha.bin",
        bytes: 522_240,
        sha256: "040be6a4425411cc01fda5fd06693c76bfa78572632852bc8cda9c99232ffb56",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-hf_beta.bin",
        local: "voices/hf_beta.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/hf_beta.bin",
        bytes: 522_240,
        sha256: "cd83ae0bb9b2e4e4fb92b4973bd8d1822ca0036d3c498bf4fc89aa8e33917cc7",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-hm_omega.bin",
        local: "voices/hm_omega.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/hm_omega.bin",
        bytes: 522_240,
        sha256: "b02d9222d9ed00ce26b302173a862c2c93f96cc40b5c422b8d14910b9ff34137",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-hm_psi.bin",
        local: "voices/hm_psi.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/hm_psi.bin",
        bytes: 522_240,
        sha256: "644daf88ba8aeb7bd08950bbdcd4453bb280864e49dc4df93fabc6be32e03f37",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-if_sara.bin",
        local: "voices/if_sara.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/if_sara.bin",
        bytes: 522_240,
        sha256: "409b69248798fcdc2542330c76953d230710f19b057e59cb82fdc3c4cf71265c",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-im_nicola.bin",
        local: "voices/im_nicola.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/im_nicola.bin",
        bytes: 522_240,
        sha256: "bc578e510d52a96d6940d46f12e96d7b3df00905dbea075113226d100e6e1ab0",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-jf_alpha.bin",
        local: "voices/jf_alpha.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/jf_alpha.bin",
        bytes: 522_240,
        sha256: "56b479360aad9f367aeb8cef908f9201cf48b4555e488c5f4590c9dfcd978bb6",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-jf_gongitsune.bin",
        local: "voices/jf_gongitsune.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/jf_gongitsune.bin",
        bytes: 522_240,
        sha256: "0f1181f3772d27b7c12aaf4bcd71e31b186c4146e330d074a3dc64ee392af396",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-jf_nezumi.bin",
        local: "voices/jf_nezumi.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/jf_nezumi.bin",
        bytes: 522_240,
        sha256: "13cb71eebb0b48739d444558322aa35a8c9a489b80e1e631f14d2e6aea93026b",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-jf_tebukuro.bin",
        local: "voices/jf_tebukuro.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/jf_tebukuro.bin",
        bytes: 522_240,
        sha256: "29c6c0561b4288d59639677bebe7533c919743d5ea68d0d2ae992644beea6696",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-jm_kumo.bin",
        local: "voices/jm_kumo.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/jm_kumo.bin",
        bytes: 522_240,
        sha256: "09e959d239724c734d65661f06f14cdabcddfd476bfaaad905a937099ae9e64f",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-pf_dora.bin",
        local: "voices/pf_dora.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/pf_dora.bin",
        bytes: 522_240,
        sha256: "3da7b5b2d91847ebf5646f57631af6ececae3c29a89cd300f06edf9aa6cfe9ee",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-pm_alex.bin",
        local: "voices/pm_alex.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/pm_alex.bin",
        bytes: 522_240,
        sha256: "0175c753f59c54e7fd5a995bedef0c5ff2fb67e0043dd3dcb2ae74ec2acbeb2a",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-pm_santa.bin",
        local: "voices/pm_santa.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/pm_santa.bin",
        bytes: 522_240,
        sha256: "8b012db3185778afe2e45a62cbad69db73021774fe68dda634bcc748a982eede",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-zf_xiaobei.bin",
        local: "voices/zf_xiaobei.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/zf_xiaobei.bin",
        bytes: 522_240,
        sha256: "5dde6e1c9c4f12c8b327bc29c0cee361a23b52b952c04636858ba637ec66e640",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-zf_xiaoni.bin",
        local: "voices/zf_xiaoni.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/zf_xiaoni.bin",
        bytes: 522_240,
        sha256: "08892b62a39af0a615cd0581238db7e19e44c578e8fa0bfd0e586e93327d9cba",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-zf_xiaoxiao.bin",
        local: "voices/zf_xiaoxiao.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/zf_xiaoxiao.bin",
        bytes: 522_240,
        sha256: "03adb5d5e3ddd88b047954e974e651cb0a4b524c985057e5d872e962c7be1169",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-zf_xiaoyi.bin",
        local: "voices/zf_xiaoyi.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/zf_xiaoyi.bin",
        bytes: 522_240,
        sha256: "bc1555c5c486099196ac254bae5e0bb543c121952a3092f50b7d8724f1bc36b3",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-zm_yunjian.bin",
        local: "voices/zm_yunjian.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/zm_yunjian.bin",
        bytes: 522_240,
        sha256: "de48a00bdbf3649f07162269a2b6e0513604389bfac8a2e6c75cb34b323ad6fa",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-zm_yunxi.bin",
        local: "voices/zm_yunxi.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/zm_yunxi.bin",
        bytes: 522_240,
        sha256: "7243892fb4e560d47014090ddf010f8b8b790f3c6b029ff82b2ac06aa4e27c8b",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-zm_yunxia.bin",
        local: "voices/zm_yunxia.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/zm_yunxia.bin",
        bytes: 522_240,
        sha256: "6b2b8fc15b3df19a368daebe5c581c7fabf433ee5b8a17ffd6b3d723cff8936d",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-zm_yunyang.bin",
        local: "voices/zm_yunyang.bin",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/zm_yunyang.bin",
        bytes: 522_240,
        sha256: "261e2c89470534dbbcb8fd98b8fdc495ec94063d9bb6c8277f7be43cccba3f42",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-us_gold.json",
        local: "us_gold.json",
        upstream: "https://raw.githubusercontent.com/hexgrad/misaki/fba1236595f2d2bf21d414ba6e57d25256afada3/misaki/data/us_gold.json",
        bytes: 3_000_469,
        sha256: "dc414872a49a28ae6c141463d502fd945f3b2fde040484fdc47d00cc4612686f",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-us_silver.json",
        local: "us_silver.json",
        upstream: "https://raw.githubusercontent.com/hexgrad/misaki/fba1236595f2d2bf21d414ba6e57d25256afada3/misaki/data/us_silver.json",
        bytes: 3_099_517,
        sha256: "de8f67be911bb6c659187b4a65fd966b6a30e56350e0f790d763210b053ac475",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-gb_gold.json",
        local: "gb_gold.json",
        upstream: "https://raw.githubusercontent.com/hexgrad/misaki/fba1236595f2d2bf21d414ba6e57d25256afada3/misaki/data/gb_gold.json",
        bytes: 2_838_552,
        sha256: "29e62f4b60261c88f7f3c2c7811ca3825978948090b72d2b27d565b729282f71",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-gb_silver.json",
        local: "gb_silver.json",
        upstream: "https://raw.githubusercontent.com/hexgrad/misaki/fba1236595f2d2bf21d414ba6e57d25256afada3/misaki/data/gb_silver.json",
        bytes: 3_663_898,
        sha256: "48131e2d92ccc41655f4543e87e0f938e71463eb5a54be7f0693bb712ebb6bce",
    },
    KnownModel {
        id: "kokoro-82m-v1.0-model.onnx",
        local: "model.onnx",
        upstream: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/onnx/model.onnx",
        bytes: 325_532_232,
        sha256: "8fbea51ea711f2af382e88c833d9e288c6dc82ce5e98421ea61c058ce21a34cb",
    },
];

/// The whole model's size, for the settings row.
pub const BYTES: u64 = 366_335_628;

/// Where it lives: beside the other voice models, in a folder of its own.
pub fn folder(data: &Path) -> PathBuf {
    data.join("tts-models").join(ID)
}

/// Whether every file is on disk, whole.
pub fn installed(dir: &Path) -> bool {
    FILES.iter().all(|file| {
        std::fs::metadata(dir.join(file.local)).is_ok_and(|meta| meta.len() == file.bytes)
    })
}

/// Fetches whatever of the model is not on disk yet into `dir`, file by
/// file, each to a `.part` renamed when whole and checked, reporting the
/// bytes of the whole as one download. Blocks: run it on its own thread.
pub fn download(
    dir: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<(), Halt> {
    concat_vision::runtime::ready()?;
    std::fs::create_dir_all(dir.join("voices"))
        .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    let mut before: u64 = 0;
    for file in FILES {
        let target = dir.join(file.local);
        if std::fs::metadata(&target).is_ok_and(|meta| meta.len() == file.bytes) {
            before += file.bytes;
            continue;
        }
        let partial = dir.join(format!("{}.part", file.local));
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
                    total: BYTES,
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
        received: BYTES,
        total: BYTES,
        unpacking: false,
        done: true,
    });
    Ok(())
}

/// The model's network.
const NETWORK: &str = "model.onnx";

/// On the CPU, every thread the machine allows: see the module's note.
const OPTIONS: Options = Options {
    accelerate: false,
    threads: None,
};

// ── Symbols ──────────────────────────────────────────────────────────────

/// The model's vocabulary: each phoneme symbol and its id, as its
/// tokenizer lists them. Id 0 is the pad that opens and closes a run.
const VOCAB: &[(char, i64)] = &[
    (';', 1),
    (':', 2),
    (',', 3),
    ('.', 4),
    ('!', 5),
    ('?', 6),
    ('—', 9),
    ('…', 10),
    ('"', 11),
    ('(', 12),
    (')', 13),
    ('“', 14),
    ('”', 15),
    (' ', 16),
    ('\u{0303}', 17),
    ('ʣ', 18),
    ('ʥ', 19),
    ('ʦ', 20),
    ('ʨ', 21),
    ('ᵝ', 22),
    ('ꭧ', 23),
    ('A', 24),
    ('I', 25),
    ('O', 31),
    ('Q', 33),
    ('S', 35),
    ('T', 36),
    ('W', 39),
    ('Y', 41),
    ('ᵊ', 42),
    ('a', 43),
    ('b', 44),
    ('c', 45),
    ('d', 46),
    ('e', 47),
    ('f', 48),
    ('h', 50),
    ('i', 51),
    ('j', 52),
    ('k', 53),
    ('l', 54),
    ('m', 55),
    ('n', 56),
    ('o', 57),
    ('p', 58),
    ('q', 59),
    ('r', 60),
    ('s', 61),
    ('t', 62),
    ('u', 63),
    ('v', 64),
    ('w', 65),
    ('x', 66),
    ('y', 67),
    ('z', 68),
    ('ɑ', 69),
    ('ɐ', 70),
    ('ɒ', 71),
    ('æ', 72),
    ('β', 75),
    ('ɔ', 76),
    ('ɕ', 77),
    ('ç', 78),
    ('ɖ', 80),
    ('ð', 81),
    ('ʤ', 82),
    ('ə', 83),
    ('ɚ', 85),
    ('ɛ', 86),
    ('ɜ', 87),
    ('ɟ', 90),
    ('ɡ', 92),
    ('ɥ', 99),
    ('ɨ', 101),
    ('ɪ', 102),
    ('ʝ', 103),
    ('ɯ', 110),
    ('ɰ', 111),
    ('ŋ', 112),
    ('ɳ', 113),
    ('ɲ', 114),
    ('ɴ', 115),
    ('ø', 116),
    ('ɸ', 118),
    ('θ', 119),
    ('œ', 120),
    ('ɹ', 123),
    ('ɾ', 125),
    ('ɻ', 126),
    ('ʁ', 128),
    ('ɽ', 129),
    ('ʂ', 130),
    ('ʃ', 131),
    ('ʈ', 132),
    ('ʧ', 133),
    ('ʊ', 135),
    ('ʋ', 136),
    ('ʌ', 138),
    ('ɣ', 139),
    ('ɤ', 140),
    ('χ', 142),
    ('ʎ', 143),
    ('ʒ', 147),
    ('ʔ', 148),
    ('ˈ', 156),
    ('ˌ', 157),
    ('ː', 158),
    ('ʰ', 162),
    ('ʲ', 164),
    ('↓', 169),
    ('→', 171),
    ('↗', 172),
    ('↘', 173),
    ('ᵻ', 177),
];

/// A phoneme's id; `None` for a symbol the model never learned, which is
/// dropped rather than read as something else.
fn symbol_id(symbol: char) -> Option<i64> {
    // `g` is written as the IPA's `ɡ` the model knows.
    let symbol = if symbol == 'g' { 'ɡ' } else { symbol };
    VOCAB
        .iter()
        .find(|(known, _)| *known == symbol)
        .map(|(_, id)| *id)
}

/// Phonemes as the model's ids, unknown symbols dropped.
pub fn ids(phonemes: &str) -> Vec<i64> {
    phonemes.chars().filter_map(symbol_id).collect()
}

// ── Phonemes ─────────────────────────────────────────────────────────────

/// What the spelling rules of some languages read from the model's folder:
/// the English pronouncing dictionaries, loaded on first use.
pub struct Lexicons {
    dir: PathBuf,
    us: std::sync::OnceLock<Result<en::Lexicon, String>>,
    gb: std::sync::OnceLock<Result<en::Lexicon, String>>,
}

impl Lexicons {
    /// The dictionaries in the model's folder `dir`, read when first asked.
    pub fn new(dir: &Path) -> Lexicons {
        Lexicons {
            dir: dir.to_owned(),
            us: std::sync::OnceLock::new(),
            gb: std::sync::OnceLock::new(),
        }
    }

    /// The English dictionary of one side.
    pub fn english(&self, british: bool) -> Result<&en::Lexicon, String> {
        let (cell, name) = if british {
            (&self.gb, "gb")
        } else {
            (&self.us, "us")
        };
        cell.get_or_init(|| en::Lexicon::load(&self.dir, name, british))
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// `text` in `language`'s phonemes, as the model was trained to read them.
pub fn phonemize(language: Language, text: &str, lexicons: &Lexicons) -> Result<String, String> {
    match language {
        Language::EnglishUs => Ok(lexicons.english(false)?.phonemize(text)),
        Language::EnglishGb => Ok(lexicons.english(true)?.phonemize(text)),
        Language::Spanish => Ok(es::phonemize(text)),
        Language::Italian => Ok(it::phonemize(text)),
        Language::Portuguese => Ok(pt::phonemize(text)),
        Language::Hindi => Ok(hi::phonemize(text)),
        other => Err(format!(
            "reading {} is not part of this build",
            other.code()
        )),
    }
}

/// Phonemes in pieces the model reads one at a time: sentences, joined
/// while they fit under `target` symbols, so no piece is a handful of
/// sounds; a sentence over [`MAX_TOKENS`] cut at its clauses, and a clause
/// still over it at its spaces.
pub fn pieces(phonemes: &str, target: usize) -> Vec<String> {
    let target = target.clamp(1, MAX_TOKENS);
    let mut out: Vec<String> = Vec::new();
    for sentence in split_after(phonemes, &['.', '!', '?', ';', '…', ':']) {
        for part in fit(&sentence) {
            let joined = out
                .last()
                .map_or(usize::MAX, |last| count(last) + 1 + count(&part));
            match out.last_mut() {
                Some(last) if joined <= target => {
                    last.push(' ');
                    last.push_str(&part);
                }
                _ => out.push(part),
            }
        }
    }
    out.retain(|piece| !ids(piece).is_empty());
    out
}

/// Symbols in `text`, as the model counts them.
fn count(text: &str) -> usize {
    text.chars().count()
}

/// `text` cut after each of `marks` that ends a word, each piece trimmed,
/// none empty.
fn split_after(text: &str, marks: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        current.push(c);
        if marks.contains(&c) && chars.peek().is_none_or(|next| next.is_whitespace()) {
            let piece = current.trim();
            if !piece.is_empty() {
                out.push(piece.to_owned());
            }
            current.clear();
        }
    }
    let piece = current.trim();
    if !piece.is_empty() {
        out.push(piece.to_owned());
    }
    out
}

/// A sentence in parts of at most [`MAX_TOKENS`]: at its commas and
/// dashes, and where a clause is still too long, at its spaces, joined
/// back while they fit.
fn fit(sentence: &str) -> Vec<String> {
    if count(sentence) <= MAX_TOKENS {
        return vec![sentence.to_owned()];
    }
    let mut out: Vec<String> = Vec::new();
    for clause in split_after(sentence, &[',', '—']) {
        let words: Vec<String> = if count(&clause) <= MAX_TOKENS {
            vec![clause]
        } else {
            clause
                .split_whitespace()
                .flat_map(|word| {
                    // A run of symbols with no space in it at all, cut
                    // where it must be.
                    let chars: Vec<char> = word.chars().collect();
                    chars
                        .chunks(MAX_TOKENS)
                        .map(|chunk| chunk.iter().collect::<String>())
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        for word in words {
            match out.last_mut() {
                Some(last) if count(last) + 1 + count(&word) <= MAX_TOKENS => {
                    last.push(' ');
                    last.push_str(&word);
                }
                _ => out.push(word),
            }
        }
    }
    out
}

// ── Synthesis ────────────────────────────────────────────────────────────

/// Style vectors per voice: one of 256 numbers for each length of input
/// up to [`MAX_TOKENS`].
const STYLE: usize = 256;

/// The voice's style vector for a run of `tokens` phonemes, read from its
/// table in `dir`.
fn style(dir: &Path, voice: &Voice, tokens: usize) -> Result<Vec<f32>, String> {
    let path = dir.join("voices").join(format!("{}.bin", voice.name));
    let bytes = std::fs::read(&path)
        .map_err(|error| format!("could not read the voice {}: {error}", path.display()))?;
    let rows = bytes.len() / (STYLE * 4);
    if rows == 0 {
        return Err(format!("the voice {} is empty", path.display()));
    }
    let row = tokens.saturating_sub(1).min(rows - 1);
    Ok(bytes[row * STYLE * 4..(row + 1) * STYLE * 4]
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect())
}

/// The pieces of a read take this many symbols where they can: well
/// inside the context, where the voices are at their best.
const PIECE: usize = 300;

/// The model, open, and its folder's dictionaries.
pub struct Kokoro {
    dir: PathBuf,
    model: concat_infer::Shared,
    lexicons: Lexicons,
}

fn lock(model: &concat_infer::Shared) -> Result<std::sync::MutexGuard<'_, Model>, String> {
    model
        .lock()
        .map_err(|_| "speech: the model is poisoned".to_owned())
}

impl Kokoro {
    /// Opens the model in `dir`, or finds it open from an earlier read in
    /// this process. `loading` is told when it is really being read in.
    pub fn open(dir: &Path, loading: &mut dyn FnMut()) -> Result<Kokoro, String> {
        if !installed(dir) {
            return Err("the many-voices model is not downloaded - see Settings > Speech".into());
        }
        let model = concat_infer::cached(&dir.join(NETWORK), OPTIONS, loading)?;
        Ok(Kokoro {
            dir: dir.to_owned(),
            model,
            lexicons: Lexicons::new(dir),
        })
    }

    /// The model in `dir` with another network in its place, for timing
    /// the exports against each other.
    #[cfg(test)]
    fn with_network(dir: &Path, network: &Path, options: Options) -> Result<Kokoro, String> {
        Ok(Kokoro {
            dir: dir.to_owned(),
            model: concat_infer::cached(network, options, &mut || {})?,
            lexicons: Lexicons::new(dir),
        })
    }

    /// The dictionaries the spelling rules read.
    pub fn lexicons(&self) -> &Lexicons {
        &self.lexicons
    }

    /// Reads `text` in `voice` at `speed` (1 is the voice's own), as 24 kHz
    /// mono samples. `progress` is told how far it is, `0..=1`, after each
    /// piece; `cancel` is looked at between pieces.
    pub fn speak(
        &self,
        text: &str,
        voice: &Voice,
        speed: f32,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Vec<f32>, ReadError> {
        if !voice.language.readable() {
            return Err(ReadError::Other(format!(
                "reading {} is not part of this build",
                voice.language.code()
            )));
        }
        let phonemes = phonemize(voice.language, text, &self.lexicons)?;
        log::debug!("tts: phonemes {phonemes:?}");
        self.speak_phonemes(&phonemes, voice, speed, cancel, progress)
    }

    /// Reads phonemes already written in the model's symbols.
    pub fn speak_phonemes(
        &self,
        phonemes: &str,
        voice: &Voice,
        speed: f32,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Vec<f32>, ReadError> {
        self.read(phonemes, voice, speed, cancel, progress, false)
            .map(|(samples, _)| samples)
    }

    /// [`Self::speak`], with each word read timed in the samples: the
    /// model says how long it holds each sound, so a word starts where its
    /// first sound does and ends where its last does - exact, not heard.
    /// Empty where the network does not say.
    pub fn speak_timed(
        &self,
        text: &str,
        voice: &Voice,
        speed: f32,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<(Vec<f32>, Vec<SpokenWord>), ReadError> {
        if !voice.language.readable() {
            return Err(ReadError::Other(format!(
                "reading {} is not part of this build",
                voice.language.code()
            )));
        }
        let phonemes = phonemize(voice.language, text, &self.lexicons)?;
        self.read(&phonemes, voice, speed, cancel, progress, true)
    }

    fn read(
        &self,
        phonemes: &str,
        voice: &Voice,
        speed: f32,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
        timed: bool,
    ) -> Result<(Vec<f32>, Vec<SpokenWord>), ReadError> {
        let mut words = Vec::new();
        let pieces = pieces(phonemes, PIECE);
        if pieces.is_empty() {
            return Err(ReadError::Other(
                "nothing in the text could be read aloud".into(),
            ));
        }
        let weights: Vec<usize> = pieces.iter().map(|piece| count(piece)).collect();
        let total = weights.iter().sum::<usize>().max(1) as f32;
        let speed = if speed.is_finite() {
            speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        let mut samples = Vec::new();
        let mut done = 0usize;
        for (piece, weight) in pieces.iter().zip(&weights) {
            if cancel.load(Ordering::Relaxed) {
                return Err(ReadError::Cancelled);
            }
            let tokens = ids(piece);
            let style = style(&self.dir, voice, tokens.len())?;
            let mut input = Vec::with_capacity(tokens.len() + 2);
            input.push(0);
            input.extend_from_slice(&tokens);
            input.push(0);
            let (spoken, held) = lock(&self.model)?
                .run(|session| {
                    let fail = |error: concat_infer::ort::Error| format!("speech: {error}");
                    let outputs = session
                        .run(concat_infer::ort::inputs![
                            "input_ids" => Tensor::from_array(([1usize, input.len()], input.clone()))
                                .map_err(fail)?,
                            "style" => Tensor::from_array(([1usize, STYLE], style.clone()))
                                .map_err(fail)?,
                            "speed" => Tensor::from_array(([1usize], vec![speed])).map_err(fail)?,
                        ])
                        .map_err(fail)?;
                    let samples = outputs[0]
                        .try_extract_tensor::<f32>()
                        .map_err(fail)?
                        .1
                        .to_vec();
                    // How long each symbol is held, in the network's own
                    // frames, where it says.
                    let held: Option<Vec<f64>> = timed
                        .then(|| outputs.get("duration"))
                        .flatten()
                        .and_then(|value| {
                            value
                                .try_extract_tensor::<i64>()
                                .map(|(_, d)| d.iter().map(|&x| x as f64).collect())
                                .or_else(|_| {
                                    value
                                        .try_extract_tensor::<f32>()
                                        .map(|(_, d)| d.iter().map(|&x| f64::from(x)).collect())
                                })
                                .ok()
                        });
                    Ok((samples, held))
                })
                .map_err(ReadError::Runtime)?;
            // A network that overflowed answers in NaNs: silence, said.
            if spoken.iter().any(|sample| !sample.is_finite()) {
                return Err(ReadError::Runtime(
                    "the model produced no sound for part of this text".into(),
                ));
            }
            if let Some(held) = held.filter(|held| held.len() == input.len()) {
                let at = samples.len() as f64 / f64::from(SAMPLE_RATE);
                words.extend(piece_words(piece, &held, spoken.len(), at));
            }
            samples.extend(spoken);
            done += weight;
            progress(done as f32 / total);
        }
        Ok((samples, words))
    }
}

/// A word read aloud, timed in what was read.
#[derive(Clone, Debug, PartialEq)]
pub struct SpokenWord {
    /// The word as the model's symbols spell it.
    pub phonemes: String,
    /// Seconds from the start of what was read.
    pub start: f64,
    /// Seconds from the start of what was read.
    pub end: f64,
}

/// The words of `piece`, read as `count` samples starting `at` seconds in,
/// where `held` is how long each symbol read was held - the pad either
/// side included, in the network's frames: a word is a run of symbols
/// between spaces and stops, from its first symbol's start to its last
/// one's end.
fn piece_words(piece: &str, held: &[f64], count: usize, at: f64) -> Vec<SpokenWord> {
    let total: f64 = held.iter().sum();
    if total <= 0.0 {
        return Vec::new();
    }
    let per = count as f64 / total / f64::from(SAMPLE_RATE);
    // Where each symbol starts, in seconds: symbol k is input k + 1.
    let mut starts = Vec::with_capacity(held.len() + 1);
    let mut sum = 0.0;
    for frames in held {
        starts.push(at + sum * per);
        sum += frames;
    }
    starts.push(at + sum * per);
    let parts = |c: char| c.is_whitespace() || ".,!?;:…—\"'()«»¿¡".contains(c);
    let mut words = Vec::new();
    let mut current: Option<(String, usize, usize)> = None;
    let mut index = 0usize;
    for c in piece.chars() {
        if symbol_id(c).is_none() {
            continue;
        }
        index += 1;
        if parts(c) {
            if let Some((phonemes, first, last)) = current.take() {
                words.push(SpokenWord {
                    phonemes,
                    start: starts[first],
                    end: starts[last + 1],
                });
            }
            continue;
        }
        match &mut current {
            Some((phonemes, _, last)) => {
                phonemes.push(c);
                *last = index;
            }
            None => current = Some((c.to_string(), index, index)),
        }
    }
    if let Some((phonemes, first, last)) = current {
        words.push(SpokenWord {
            phonemes,
            start: starts[first],
            end: starts[last + 1],
        });
    }
    words
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The installed model's folder: `CONCAT_KOKORO_DIR`, or the app's own
    /// data folder.
    pub(crate) fn installed_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("CONCAT_KOKORO_DIR") {
            return PathBuf::from(dir);
        }
        let dirs = concat_host::AppDirs::locate().expect("the app's folders");
        folder(&dirs.data)
    }

    /// The twenty-second paragraph's time with each network named in
    /// `CONCAT_KOKORO_NETWORKS` (comma-separated paths), on the CPU and on
    /// the accelerator.
    #[test]
    #[ignore = "needs the downloaded model and the exports to compare"]
    fn networks_timed() {
        let dir = installed_dir();
        let go = AtomicBool::new(false);
        let paragraph = PARAGRAPH;
        let networks = std::env::var("CONCAT_KOKORO_NETWORKS").unwrap_or_default();
        for network in networks.split(',').filter(|n| !n.is_empty()) {
            for accelerate in [false, true] {
                let options = Options {
                    accelerate,
                    threads: None,
                };
                let kokoro = match Kokoro::with_network(&dir, Path::new(network), options) {
                    Ok(kokoro) => kokoro,
                    Err(error) => {
                        println!("{network} accelerate={accelerate}: {error}");
                        continue;
                    }
                };
                let voice = default_voice(Language::EnglishUs);
                // Once to warm up, then timed.
                let _ = kokoro.speak("Hello there.", voice, 1.0, &go, &mut |_| {});
                for text in [
                    "The quick brown fox jumps over the lazy dog, and it costs $3.50 on March 3rd.",
                    "Hello there.",
                    "I'd rather have a cup of tea in the garden at half past four.",
                ] {
                    let samples = kokoro
                        .speak(text, voice, 1.0, &go, &mut |_| {})
                        .expect("read");
                    let nan = samples.iter().filter(|s| !s.is_finite()).count();
                    println!("  {} samples, {nan} not finite: {text}", samples.len());
                }
                let started = std::time::Instant::now();
                let samples = kokoro
                    .speak(paragraph, voice, 1.0, &go, &mut |_| {})
                    .expect("read");
                let took = started.elapsed().as_secs_f32();
                let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
                println!(
                    "{network} accelerate={accelerate} ({}): {seconds:.1} s in {took:.2} s, {:.1}x",
                    lock(&kokoro.model).expect("model").provider(),
                    seconds / took
                );
                let name = Path::new(network)
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                std::fs::write(
                    dir.join(format!("timed-{name}-{accelerate}.wav")),
                    crate::tts::wav_bytes(&samples, SAMPLE_RATE),
                )
                .expect("written");
            }
        }
    }

    /// What the fast captions model hears in a read, where this build has
    /// it and it hears the language: the read checked by ear, by another
    /// model.
    #[allow(unused_variables)]
    fn heard(wav: &Path, language: Language, seconds: f32) {
        #[cfg(feature = "parakeet")]
        {
            let code = language
                .code()
                .split('-')
                .next()
                .unwrap_or_default()
                .to_owned();
            if !crate::parakeet::covers(&code) {
                return;
            }
            let dirs = concat_host::AppDirs::locate().expect("the app's folders");
            if !crate::parakeet::installed(&dirs) {
                return;
            }
            let request = crate::transcribe::TranscribeRequest {
                mandarin_context: String::new(),
                path: wav.to_string_lossy().into_owned(),
                audio_stream: None,
                source_start: 0.0,
                window: f64::from(seconds),
                model_id: crate::parakeet::ID.to_owned(),
                language: Some(code),
            };
            let segments = crate::Transcriber::new()
                .transcribe(&dirs, &request, |_| {})
                .expect("heard");
            let text: Vec<String> = segments.into_iter().map(|segment| segment.text).collect();
            println!("  heard: {}", text.join(" ").replace('\n', " "));
        }
    }

    /// Twenty seconds of English.
    const PARAGRAPH: &str = "Every morning, the old lighthouse keeper climbed the spiral stairs \
        to watch the fishing boats leave the harbour. He had done this for forty years, \
        through storms and calm seas alike, and he knew each captain by the shape of \
        their sails. Today the water was still, and the sky was the colour of pearls.";

    /// How far each transcriber's word times are from when the words were
    /// said: a paragraph read by the model, which says exactly when each
    /// word starts, heard back by every transcriber installed (or those in
    /// `CONCAT_TIMING_MODELS`, comma-separated), each heard word matched
    /// to the word read and its start compared. Positive is late: the
    /// caption lights the word after it is said.
    #[test]
    #[ignore = "needs the downloaded models"]
    fn heard_words_are_timed_as_they_were_read() {
        let dir = installed_dir();
        // A network that says how long it holds each sound, where the one
        // downloaded does not: `CONCAT_TIMING_NETWORK`.
        let kokoro = match std::env::var_os("CONCAT_TIMING_NETWORK") {
            Some(network) => Kokoro::with_network(&dir, Path::new(&network), OPTIONS),
            None => Kokoro::open(&dir, &mut || {}),
        }
        .expect("installed");
        let go = AtomicBool::new(false);
        let voice = default_voice(Language::EnglishUs);
        let text = format!(
            "{PARAGRAPH} When the evening came, he lit the great lamp and sat by the window \
             with a cup of tea, listening to the waves break against the rocks below. \
             Nobody in the village could remember a night when the light had failed."
        );
        let (mut samples, read) = kokoro
            .speak_timed(&text, &voice, 1.0, &go, &mut |_| {})
            .expect("read");
        // Where the sound of a word after a pause begins, against where
        // the network says it put the word: the edge a listener hears.
        let hop = SAMPLE_RATE as usize / 200;
        let loud = |at: usize| {
            let piece = &samples[at.min(samples.len())..(at + 4 * hop).min(samples.len())];
            10.0 * (piece
                .iter()
                .map(|s| f64::from(*s) * f64::from(*s))
                .sum::<f64>()
                / piece.len().max(1) as f64
                + 1e-10)
                .log10()
        };
        let mut levels: Vec<f64> = (0..samples.len() / hop).map(|i| loud(i * hop)).collect();
        levels.sort_by(f64::total_cmp);
        let quiet = levels[levels.len() * 95 / 100] - 28.0;
        let rate = f64::from(SAMPLE_RATE);
        let edges: Vec<f64> = (1..read.len())
            .filter(|&r| read[r].start - read[r - 1].end >= 0.1)
            .filter_map(|r| {
                let from = ((read[r].start - 0.15) * rate) as usize;
                let to = ((read[r].start + 0.1) * rate) as usize;
                (from..to)
                    .step_by(hop)
                    .find(|&at| loud(at) >= quiet)
                    .map(|at| (at as f64 + 2.0 * hop as f64) / rate - read[r].start)
            })
            .collect();
        if !edges.is_empty() {
            println!(
                "sound begins {:+.0} ms from the network's mark, over {} words after a pause",
                edges.iter().sum::<f64>() / edges.len() as f64 * 1000.0,
                edges.len()
            );
        }
        // Room noise under the voice, so many decibels below it:
        // `CONCAT_TIMING_NOISE`.
        if let Some(below) = std::env::var("CONCAT_TIMING_NOISE")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
        {
            let power = samples
                .iter()
                .map(|s| f64::from(*s) * f64::from(*s))
                .sum::<f64>()
                / samples.len() as f64;
            let level = (power / 10f64.powf(below / 10.0)).sqrt() * 3f64.sqrt();
            let mut seed = 0x2545_f491_4f6c_dd1du64;
            for sample in &mut samples {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                *sample +=
                    ((seed >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) as f32 * level as f32;
            }
        }
        let said: Vec<String> = text.split_whitespace().map(normal).collect();
        assert!(
            !read.is_empty(),
            "the network says how long it holds each sound"
        );
        assert_eq!(read.len(), said.len(), "a timed word a word: {read:?}");
        let scratch = std::env::temp_dir().join(format!("concat-timing-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).expect("scratch");
        let wav = scratch.join("read.wav");
        std::fs::write(&wav, crate::tts::wav_bytes(&samples, SAMPLE_RATE)).expect("written");
        let dirs = concat_host::AppDirs::locate().expect("the app's folders");
        let models: Vec<String> = match std::env::var("CONCAT_TIMING_MODELS") {
            Ok(list) => list.split(',').map(str::to_owned).collect(),
            Err(_) => vec![
                crate::parakeet::ID.to_owned(),
                "tiny.en".to_owned(),
                "base.en".to_owned(),
                "small.en".to_owned(),
            ],
        };
        let transcriber = crate::transcribe::Transcriber::new();
        for model in models {
            let heard = transcriber.transcribe(
                &dirs,
                &crate::transcribe::TranscribeRequest {
                    mandarin_context: String::new(),
                    path: wav.to_string_lossy().into_owned(),
                    audio_stream: None,
                    source_start: 0.0,
                    window: samples.len() as f64 / f64::from(SAMPLE_RATE) + 1.0,
                    model_id: model.clone(),
                    language: None,
                },
                |_| {},
            );
            let Ok(heard) = heard else {
                println!("{model}: not heard ({:?})", heard.err());
                continue;
            };
            let words: Vec<(String, f64, f64)> = heard
                .iter()
                .flat_map(|segment| segment.words.iter())
                .map(|word| (normal(&word.text), word.start, word.end))
                .collect();
            let pairs = matched(
                &said,
                &words.iter().map(|w| w.0.clone()).collect::<Vec<_>>(),
            );
            let mut starts: Vec<f64> = pairs
                .iter()
                .map(|&(r, h)| words[h].1 - read[r].start)
                .collect();
            let mut ends: Vec<f64> = pairs
                .iter()
                .map(|&(r, h)| words[h].2 - read[r].end)
                .collect();
            let report = |name: &str, errors: &mut Vec<f64>| {
                if errors.is_empty() {
                    return;
                }
                let mean = errors.iter().sum::<f64>() / errors.len() as f64;
                errors.sort_by(f64::total_cmp);
                let median = errors[errors.len() / 2];
                let mut off: Vec<f64> = errors.iter().map(|e| e.abs()).collect();
                off.sort_by(f64::total_cmp);
                let p90 = off[(off.len() * 9 / 10).min(off.len() - 1)];
                let within = |s: f64| {
                    off.iter().filter(|e| **e <= s).count() as f64 / off.len() as f64 * 100.0
                };
                println!(
                    "  {name}: mean {:+5.0} ms  median {:+5.0} ms  p90 |{:4.0}| ms  within 50 ms {:3.0}%  100 ms {:3.0}%",
                    mean * 1000.0,
                    median * 1000.0,
                    p90 * 1000.0,
                    within(0.05),
                    within(0.1)
                );
            };
            println!("{model}: {} of {} words matched", pairs.len(), said.len());
            if std::env::var_os("CONCAT_TIMING_WORDS").is_some() {
                for &(r, h) in &pairs {
                    let gap = if r == 0 {
                        read[r].start
                    } else {
                        read[r].start - read[r - 1].end
                    };
                    println!(
                        "    {:<12} read {:6.2}-{:6.2}  heard {:6.2}-{:6.2}  start {:+5.0} ms  end {:+5.0} ms  pause before {:4.0} ms",
                        said[r],
                        read[r].start,
                        read[r].end,
                        words[h].1,
                        words[h].2,
                        (words[h].1 - read[r].start) * 1000.0,
                        (words[h].2 - read[r].end) * 1000.0,
                        gap * 1000.0
                    );
                }
            }
            report("start", &mut starts);
            report("end  ", &mut ends);
        }
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// A word as it is compared: lower case, letters and digits alone.
    fn normal(word: &str) -> String {
        word.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    }

    /// The pairs of `read` and `heard` words that the longest run of the
    /// same words in both order matches, by index.
    fn matched(read: &[String], heard: &[String]) -> Vec<(usize, usize)> {
        let (n, m) = (read.len(), heard.len());
        let mut best = vec![vec![0u32; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                best[i][j] = if read[i] == heard[j] && !read[i].is_empty() {
                    best[i + 1][j + 1] + 1
                } else {
                    best[i + 1][j].max(best[i][j + 1])
                };
            }
        }
        let (mut i, mut j, mut out) = (0, 0, Vec::new());
        while i < n && j < m {
            if read[i] == heard[j] && !read[i].is_empty() {
                out.push((i, j));
                i += 1;
                j += 1;
            } else if best[i + 1][j] >= best[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
        out
    }

    /// One sentence per language the build reads, with the real model,
    /// written beside the model as `check-<code>.wav` to be listened to,
    /// and the time a twenty-second English paragraph takes on the CPU.
    #[test]
    #[ignore = "needs the downloaded model"]
    fn every_language_reads_a_sentence() {
        let dir = installed_dir();
        let kokoro = Kokoro::open(&dir, &mut || {}).expect("installed");
        let go = AtomicBool::new(false);
        let sentences = [
            (
                Language::EnglishUs,
                "The quick brown fox jumps over the lazy dog, and it costs $3.50 on March 3rd.",
            ),
            (
                Language::EnglishGb,
                "I'd rather have a cup of tea in the garden at half past four.",
            ),
            (
                Language::Spanish,
                "Hola, ¿cómo estás? Hoy es un día muy bonito para pasear por la ciudad.",
            ),
            (
                Language::Italian,
                "Buongiorno, oggi andiamo al mercato a comprare la frutta e il pane.",
            ),
            (
                Language::Portuguese,
                "Bom dia! Hoje vamos ao parque com os nossos amigos às três horas.",
            ),
            (
                Language::Hindi,
                "नमस्ते, आज मौसम बहुत अच्छा है और हम बाज़ार जा रहे हैं।",
            ),
            (
                Language::French,
                "Bonjour, je voudrais un café et deux croissants, s'il vous plaît.",
            ),
            (Language::Chinese, "今天天气很好，我们一起去公园散步吧。"),
            (
                Language::Japanese,
                "今日はとても良い天気ですね。一緒に散歩しましょう。",
            ),
        ];
        for (language, text) in sentences {
            if !language.readable() {
                println!("{}: not read by this build", language.code());
                continue;
            }
            let voice = default_voice(language);
            let phonemes = phonemize(language, text, kokoro.lexicons()).expect("phonemes");
            println!("{}: {phonemes}", language.code());
            let samples = kokoro
                .speak(text, voice, 1.0, &go, &mut |_| {})
                .expect("read");
            let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
            assert!(seconds > 1.0, "{}: {seconds}", language.code());
            let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
            assert!(
                peak > 0.05,
                "{} is heard: {seconds} s, peak {peak}",
                language.code()
            );
            let wav = dir.join(format!("check-{}.wav", language.code()));
            std::fs::write(&wav, crate::tts::wav_bytes(&samples, SAMPLE_RATE)).expect("written");
            heard(&wav, language, seconds);
        }
        let paragraph = PARAGRAPH;
        let started = std::time::Instant::now();
        let samples = kokoro
            .speak(
                paragraph,
                default_voice(Language::EnglishUs),
                1.0,
                &go,
                &mut |_| {},
            )
            .expect("read");
        let took = started.elapsed().as_secs_f32();
        let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
        println!(
            "paragraph: {seconds:.1} s of speech in {took:.2} s ({:.1}x real time)",
            seconds / took
        );
        std::fs::write(
            dir.join("check-paragraph.wav"),
            crate::tts::wav_bytes(&samples, SAMPLE_RATE),
        )
        .expect("written");
    }

    #[test]
    fn the_voice_table_is_the_model_cards() {
        assert_eq!(VOICES.len(), 54);
        for (index, voice) in VOICES.iter().enumerate() {
            assert_eq!(voice.id, index as i32);
            assert_eq!(super::voice(voice.id), Some(voice));
            let prefix: Vec<char> = voice.name.chars().take(3).collect();
            assert_eq!(prefix[1] == 'f', voice.female, "{}", voice.name);
            assert_eq!(prefix[2], '_', "{}", voice.name);
            assert!(
                FILES
                    .iter()
                    .any(|file| file.local == format!("voices/{}.bin", voice.name)),
                "{} has a file",
                voice.name
            );
        }
        for language in Language::ALL {
            let voice = default_voice(language);
            assert_eq!(voice.language, language);
            assert!(VOICES.iter().filter(|v| v.language == language).count() >= 1);
        }
        assert_eq!(FILES.iter().map(|file| file.bytes).sum::<u64>(), BYTES);
    }

    #[test]
    fn every_symbol_has_one_id_and_unknown_ones_are_dropped() {
        let mut seen = std::collections::HashSet::new();
        for (symbol, id) in VOCAB {
            assert!(seen.insert(*id), "{symbol} {id}");
            assert!(*id > 0);
        }
        assert_eq!(ids("hˈɛloʊ"), vec![50, 156, 86, 54, 57, 135]);
        assert_eq!(ids("g"), ids("ɡ"));
        assert_eq!(ids("a😀b"), vec![43, 44]);
    }

    #[test]
    fn pieces_join_short_sentences_and_cut_long_ones() {
        assert_eq!(pieces("hˈI. ðˈɛɹ.", 300), vec!["hˈI. ðˈɛɹ."]);
        assert_eq!(pieces("ab. cd. ef.", 7), vec!["ab. cd.", "ef."]);
        let long = "ab, ".repeat(300);
        for piece in pieces(&long, 300) {
            assert!(count(&piece) <= MAX_TOKENS, "{}", count(&piece));
        }
        let word = "a".repeat(1_200);
        let cut = pieces(&word, 300);
        assert!(cut.iter().all(|piece| count(piece) <= MAX_TOKENS));
        assert_eq!(cut.iter().map(|piece| count(piece)).sum::<usize>(), 1_200);
        assert!(pieces("  ", 300).is_empty());
        assert!(pieces("...", 300).iter().all(|piece| !piece.is_empty()));
    }

    #[test]
    fn a_locale_picks_its_language() {
        assert_eq!(Language::for_locale("es"), Some(Language::Spanish));
        assert_eq!(Language::for_locale("pt-BR"), Some(Language::Portuguese));
        assert_eq!(Language::for_locale("zh-Hans"), Some(Language::Chinese));
        assert_eq!(Language::for_locale("en-GB"), Some(Language::EnglishGb));
        assert_eq!(Language::for_locale("en"), Some(Language::EnglishUs));
        assert_eq!(Language::for_locale("de"), None);
    }
}
