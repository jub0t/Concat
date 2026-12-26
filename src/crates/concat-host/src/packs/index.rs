// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The library's index: which packs there are, at which versions, and
//! which packages have been taken back, signed where no server can sign.
//!
//! The Hub hands the app one document, an envelope of two signed texts:
//!
//! - **the keys**, signed by a root key whose public half is compiled in
//!   ([`ROOTS`]): the working keys that may sign an index today;
//! - **the index**, signed by one of those working keys: the packs, each
//!   with the versions on offer newest first, and the packages recalled.
//!
//! Both signatures are made on the publisher's own computer. A Hub that
//! has been broken into, or anything between it and the app, can serve an
//! old envelope or none, and cannot make a new one: a pack reaches a
//! person's effects only when its digest stands in an index a working key
//! signed, and a working key only when the root says so. A working key
//! that is lost is replaced by a later keys text; the root never leaves
//! the place it is kept.
//!
//! The two texts each count upward (`serial`), and the app keeps the
//! highest of each it has seen ([`super::Kept`]): an envelope older than
//! that is refused, so a pack that was withdrawn cannot be handed out
//! again. An index also runs out (`expires`): one past its date still
//! says what is recalled, and offers nothing new.
//!
//! Nothing here fetches, and nothing here writes: [`verify`] is bytes in,
//! an [`Index`] out.

use base64::Engine;
use concat_effects::Recall;
use serde::Deserialize;

/// The root keys this build takes a keys text from: the raw public halves,
/// base64. More than one only while a root is being replaced.
pub const ROOTS: &[&str] = &["+55riMivteG72XntKi436Xvgp9ycbTv2w2heeqm4Qr8="];

/// The edition of the keys text and of the index this build reads.
const FORMAT: u32 = 1;

/// What is signed is the text behind one of these, so a keys text can
/// never be passed off as an index, nor the other way about.
const KEYS_CONTEXT: &str = "concat-library-keys-v1\n";
const INDEX_CONTEXT: &str = "concat-library-index-v1\n";

/// The edition of a pack's catalogue this build reads (its `format`).
pub const PACK_FORMAT: u32 = 2;

/// What this build's engine can give a package beyond a picture, a time
/// and its knobs. A version of a pack that needs one not named here is
/// not for this build.
///
/// `text`: a package may be a text preset, and the pack name its fonts.
pub const ABILITIES: &[&str] = &["text"];

#[derive(Deserialize)]
struct Envelope {
    keys: Signed,
    index: SignedBy,
}

#[derive(Deserialize)]
struct Signed {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
struct SignedBy {
    payload: String,
    signature: String,
    key: String,
}

#[derive(Deserialize)]
struct Keys {
    format: u32,
    serial: u64,
    keys: Vec<Working>,
}

#[derive(Deserialize)]
struct Working {
    id: String,
    ed25519: String,
}

/// The index, as signed.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Index {
    format: u32,
    /// Counts upward with every index published.
    pub serial: u64,
    /// When it was signed, in seconds since 1970.
    #[serde(default)]
    pub issued: u64,
    /// When it stops offering anything new, in seconds since 1970.
    pub expires: u64,
    /// The packs, in the order their packages take an id two of them hold.
    #[serde(default)]
    pub packs: Vec<Pack>,
    /// The packages taken back.
    #[serde(default)]
    pub recalled: Vec<Recall>,
}

/// One pack of the index.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Pack {
    /// The pack's name for good.
    pub slug: String,
    /// The versions on offer, newest first.
    #[serde(default)]
    pub versions: Vec<Offered>,
}

/// One version of a pack.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Offered {
    /// Changes when the pack's contents do.
    pub version: String,
    /// How many in a hundred apps it is offered to.
    pub share: u8,
    /// What an app must be able to do to take it.
    #[serde(default)]
    pub needs: Needs,
    /// Where its document is.
    pub manifest: String,
    /// The SHA-256 of that document, in hex.
    pub sha256: String,
    /// The document's length.
    pub bytes: u64,
}

/// What a version of a pack asks of the app that takes it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Needs {
    /// The pack format its document is in.
    #[serde(default)]
    pub pack: u32,
    /// The newest package format among its packages.
    #[serde(default)]
    pub package: u32,
    /// What its packages ask of the engine; see [`ABILITIES`].
    #[serde(default)]
    pub abilities: Vec<String>,
}

/// An envelope whose signatures stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    /// The serial of the keys text.
    pub keys_serial: u64,
    /// The index.
    pub index: Index,
}

/// Reads an envelope, taking nothing from it that is not signed: the keys
/// by one of `roots` (raw public keys, base64), the index by one of those
/// keys.
pub fn verify(envelope: &[u8], roots: &[&str]) -> Result<Verified, String> {
    let envelope: Envelope = serde_json::from_slice(envelope)
        .map_err(|error| format!("the index could not be read: {error}"))?;

    let signature = decode(&envelope.keys.signature, "the keys' signature")?;
    let message = [KEYS_CONTEXT, &envelope.keys.payload].concat();
    let by_a_root = roots.iter().any(|root| {
        decode(root, "a root key").is_ok_and(|key| signed(&key, message.as_bytes(), &signature))
    });
    if !by_a_root {
        return Err("the keys are not signed by a root this build knows".to_owned());
    }
    let keys: Keys = serde_json::from_str(&envelope.keys.payload)
        .map_err(|error| format!("the keys could not be read: {error}"))?;
    if keys.format != FORMAT {
        return Err(format!(
            "the keys are of edition {}, and this build reads {FORMAT}",
            keys.format
        ));
    }

    let Some(working) = keys.keys.iter().find(|key| key.id == envelope.index.key) else {
        return Err(format!(
            "the index is signed by {:?}, which is not one of the keys",
            envelope.index.key
        ));
    };
    let key = decode(&working.ed25519, "a working key")?;
    let signature = decode(&envelope.index.signature, "the index's signature")?;
    let message = [INDEX_CONTEXT, &envelope.index.payload].concat();
    if !signed(&key, message.as_bytes(), &signature) {
        return Err("the index is not signed by the key it names".to_owned());
    }
    let index: Index = serde_json::from_str(&envelope.index.payload)
        .map_err(|error| format!("the index could not be read: {error}"))?;
    if index.format != FORMAT {
        return Err(format!(
            "the index is of edition {}, and this build reads {FORMAT}",
            index.format
        ));
    }
    Ok(Verified {
        keys_serial: keys.serial,
        index,
    })
}

fn decode(text: &str, what: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|_| format!("{what} is not base64"))
}

fn signed(key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(message, signature)
        .is_ok()
}

impl Pack {
    /// The version of the pack an app in `bucket` (`0..100`, the app's own
    /// for good) takes: the newest that is offered to it and that this
    /// build can read. None when there is none, and the pack is left as it
    /// is kept.
    pub fn offered(&self, bucket: u8) -> Option<&Offered> {
        self.versions
            .iter()
            .find(|version| version.share > bucket && version.needs.met())
    }
}

impl Needs {
    /// Whether this build can take a version that needs this.
    fn met(&self) -> bool {
        self.pack == PACK_FORMAT
            && self.package <= concat_effects::FORMAT
            && self
                .abilities
                .iter()
                .all(|ability| ABILITIES.contains(&ability.as_str()))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    /// A key made from one byte, so a test's keys are the same every run.
    pub fn key(seed: u8) -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).expect("a key")
    }

    pub fn public(key: &Ed25519KeyPair) -> String {
        base64::engine::general_purpose::STANDARD.encode(key.public_key().as_ref())
    }

    fn sign(key: &Ed25519KeyPair, context: &str, payload: &str) -> String {
        let message = [context, payload].concat();
        base64::engine::general_purpose::STANDARD.encode(key.sign(message.as_bytes()).as_ref())
    }

    /// An envelope: `keys` signed by `root`, `index` by `working` under
    /// the id `w1`.
    pub fn envelope(
        root: &Ed25519KeyPair,
        working: &Ed25519KeyPair,
        keys_serial: u64,
        index: &serde_json::Value,
    ) -> Vec<u8> {
        let keys = serde_json::json!({
            "format": 1,
            "serial": keys_serial,
            "keys": [{ "id": "w1", "ed25519": public(working) }],
        })
        .to_string();
        let index = index.to_string();
        serde_json::json!({
            "keys": { "signature": sign(root, KEYS_CONTEXT, &keys), "payload": keys },
            "index": { "signature": sign(working, INDEX_CONTEXT, &index), "payload": index, "key": "w1" },
        })
        .to_string()
        .into_bytes()
    }

    pub fn index(serial: u64, packs: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "format": 1,
            "serial": serial,
            "issued": 1,
            "expires": u32::MAX,
            "packs": packs,
            "recalled": [{ "id": "concat.gone" }, { "id": "concat.fixed", "version": 2 }],
            "something-newer": true,
        })
    }

    fn version(version: &str, share: u8, package: u32, abilities: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "version": version,
            "share": share,
            "needs": { "pack": PACK_FORMAT, "package": package, "abilities": abilities },
            "manifest": format!("https://example.test/{version}/pack.json"),
            "sha256": "00",
            "bytes": 1,
        })
    }

    /// What the root and a working key signed is read, with what it says.
    #[test]
    fn a_signed_envelope_is_read() {
        let (root, working) = (key(1), key(2));
        let packs = serde_json::json!([{ "slug": "one", "versions": [version("1", 100, 2, &[])] }]);
        let bytes = envelope(&root, &working, 3, &index(7, packs));
        let verified = verify(&bytes, &[&public(&key(9)), &public(&root)]).expect("it stands");
        assert_eq!((verified.keys_serial, verified.index.serial), (3, 7));
        assert_eq!(verified.index.packs[0].versions[0].version, "1");
        assert!(verified.index.recalled[0].names("concat.gone", 5));
        assert!(verified.index.recalled[1].names("concat.fixed", 2));
        assert!(!verified.index.recalled[1].names("concat.fixed", 3));
    }

    /// Nothing is taken from an envelope a signature of which does not
    /// stand: keys by another root, an index by a key the keys do not
    /// name, a text changed after it was signed, or one text signed as the
    /// other.
    #[test]
    fn an_envelope_that_is_not_signed_is_refused() {
        let (root, working, other) = (key(1), key(2), key(3));
        let roots = [public(&root)];
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        let plain = index(1, serde_json::json!([]));

        let by_another_root = envelope(&other, &working, 1, &plain);
        assert!(verify(&by_another_root, &roots).is_err());

        // The keys name `working`; the index is signed by `other`.
        let mut swapped: serde_json::Value =
            serde_json::from_slice(&envelope(&root, &working, 1, &plain)).expect("json");
        let theirs: serde_json::Value =
            serde_json::from_slice(&envelope(&root, &other, 1, &plain)).expect("json");
        swapped["index"] = theirs["index"].clone();
        assert!(verify(swapped.to_string().as_bytes(), &roots).is_err());

        let mut changed: serde_json::Value =
            serde_json::from_slice(&envelope(&root, &working, 1, &plain)).expect("json");
        let text = changed["index"]["payload"].as_str().expect("text");
        changed["index"]["payload"] = text.replace("\"serial\":1", "\"serial\":2").into();
        assert!(verify(changed.to_string().as_bytes(), &roots).is_err());

        // A root that signs an index's text as if it were keys.
        let text = plain.to_string();
        let crossed = serde_json::json!({
            "keys": { "signature": sign(&root, INDEX_CONTEXT, &text), "payload": text },
            "index": { "signature": sign(&working, INDEX_CONTEXT, &text), "payload": text, "key": "w1" },
        });
        assert!(verify(crossed.to_string().as_bytes(), &roots).is_err());
    }

    /// An app takes the newest version offered to its bucket that it can
    /// read: one for a tenth of apps is passed over by the rest, and one
    /// in a later package format or asking for something the engine does
    /// not have by every app of this build.
    #[test]
    fn the_version_taken_is_the_newest_offered_and_readable() {
        let later = concat_effects::FORMAT + 1;
        let pack: Pack = serde_json::from_value(serde_json::json!({
            "slug": "one",
            "versions": [
                version("5", 100, 2, &["something-new"]),
                version("4", 100, later, &[]),
                version("3", 10, 2, &[]),
                version("2", 100, 2, &[]),
            ],
        }))
        .expect("a pack");
        assert_eq!(pack.offered(0).expect("one").version, "3");
        assert_eq!(pack.offered(9).expect("one").version, "3");
        assert_eq!(pack.offered(10).expect("one").version, "2");
        assert_eq!(pack.offered(99).expect("one").version, "2");

        let none: Pack = serde_json::from_value(serde_json::json!({
            "slug": "one",
            "versions": [version("4", 100, later, &[])],
        }))
        .expect("a pack");
        assert!(none.offered(0).is_none());
    }

    /// The root compiled in is a key.
    #[test]
    fn the_roots_are_keys() {
        for root in ROOTS {
            assert_eq!(decode(root, "a root").expect("base64").len(), 32);
        }
    }
}
