// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Signing Concat in to the Hub, and who the Hub says is signed in.
//!
//! Concat never sees a password. It asks the Hub for a code ([`Hub::ask`]),
//! the person approves that code in their browser, and Concat collects a
//! sign-in ([`Hub::answer`]) that it keeps in the system's own store for
//! secrets ([`Store`]) and sends with each request after. [`sign_in`] runs
//! the whole of it on a thread of its own and says how it went.
//!
//! Signing in is never needed to edit: everything on this computer works
//! without it. It is what lets the Hub know a person across their devices.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::net::{Failure, Trust};

/// Where the Hub is.
const HUB: &str = "https://concatapp.com";

/// Who Concat says it is when it asks for a code.
const CLIENT: &str = if cfg!(target_os = "android") {
    "concat-android"
} else {
    "concat-desktop"
};

/// The system Concat says it runs on.
const PLATFORM: &str = if cfg!(target_os = "android") {
    "android"
} else if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "macos"
} else {
    "linux"
};

/// The most a person's picture may weigh.
const MAX_PICTURE_BYTES: u64 = 4 * 1024 * 1024;

fn picture_folder(dirs: &crate::AppDirs) -> PathBuf {
    dirs.data.join("account")
}

/// Lets go of the picture kept of whoever was signed in.
pub fn forget_picture(dirs: &crate::AppDirs) {
    match std::fs::remove_dir_all(picture_folder(dirs)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            log::info!("account: the picture kept could not be removed: {error}");
        }
        _ => {}
    }
}

const CONNECT: Duration = Duration::from_secs(15);
const READ: Duration = Duration::from_secs(20);

/// The Hub, at an address.
#[derive(Clone, Debug)]
pub struct Hub {
    base: String,
}

impl Default for Hub {
    fn default() -> Self {
        Hub::new()
    }
}

impl Hub {
    /// The Hub itself, or the one `CONCAT_HUB` names: a copy on this
    /// machine, for whoever is building it.
    pub fn new() -> Hub {
        let base = std::env::var("CONCAT_HUB")
            .ok()
            .map(|base| base.trim().trim_end_matches('/').to_owned())
            .filter(|base| base.starts_with("http://") || base.starts_with("https://"))
            .unwrap_or_else(|| HUB.to_owned());
        Hub { base }
    }

    /// A Hub at `base`, with no slash at its end.
    pub fn at(base: &str) -> Hub {
        Hub {
            base: base.trim_end_matches('/').to_owned(),
        }
    }

    /// Where this Hub is, with no slash at its end.
    pub(crate) fn base(&self) -> &str {
        &self.base
    }

    /// The Studio, where things to edit with are made.
    pub fn studio_page(&self) -> String {
        format!("{}/studio", self.base)
    }

    /// The account's own settings: name, picture, password, devices.
    pub fn settings_page(&self) -> String {
        format!("{}/account", self.base)
    }

    /// The picture at `address`, a [`Person::picture`]: from the folder it
    /// is kept in, or fetched and kept there in place of the one before.
    /// Asked for with nothing that says who is asking. An address is one
    /// picture for good, so one that is here is not asked for again.
    pub fn picture(&self, dirs: &crate::AppDirs, address: &str) -> Result<Vec<u8>, String> {
        use sha2::{Digest, Sha256};
        use std::io::Read;

        let own = self.draws(address);
        if !own && !address.starts_with("https://") {
            return Err("its address is not one a picture is fetched from".to_owned());
        }
        let folder = picture_folder(dirs);
        let name: String = Sha256::digest(address.as_bytes())
            .iter()
            .take(16)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let place = folder.join(name);
        if let Ok(bytes) = std::fs::read(&place)
            && !bytes.is_empty()
        {
            return Ok(bytes);
        }
        let agent = agent();
        let response = crate::net::get(address, CONNECT, READ, Trust::System, &|request| {
            request.set("User-Agent", &agent)
        })
        .map_err(|failure| failure.cause.describe().to_string())?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(MAX_PICTURE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("it stopped part way: {error}"))?;
        if bytes.len() as u64 > MAX_PICTURE_BYTES {
            return Err(format!("it is over {MAX_PICTURE_BYTES} bytes"));
        }
        forget_picture(dirs);
        let part = folder.join("part");
        let kept = std::fs::create_dir_all(&folder)
            .and_then(|()| std::fs::write(&part, &bytes))
            .and_then(|()| std::fs::rename(&part, &place));
        if let Err(error) = kept {
            log::info!("account: the picture could not be kept: {error}");
        }
        Ok(bytes)
    }

    /// Whether `address` is on this Hub, which draws a picture for whoever
    /// has none of their own.
    pub fn draws(&self, address: &str) -> bool {
        address
            .strip_prefix(&self.base)
            .is_some_and(|rest| rest.starts_with('/'))
    }

    /// `address`, when it is a page of the Hub: what an answer sends the
    /// browser to is on the Hub or it is not opened.
    fn page(&self, address: String) -> Option<String> {
        (self.draws(&address) || Hub::at(HUB).draws(&address)).then_some(address)
    }

    /// Asks for a code to show the person.
    pub fn ask(&self) -> Result<Code, String> {
        #[derive(Deserialize)]
        struct Asked {
            device_code: String,
            user_code: String,
            verification_uri: String,
            verification_uri_complete: String,
            expires_in: u64,
            interval: u64,
        }
        let body = serde_json::json!({ "client_id": CLIENT, "platform": PLATFORM }).to_string();
        let url = format!("{}/api/auth/device/code", self.base);
        let asked: Asked = match self.post(&url, None, &body) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|error| format!("the Hub's code could not be read: {error}"))?,
            Err(Refusal::Said { status, body, .. }) => {
                return Err(format!(
                    "the Hub would not give a code ({status}): {}",
                    said(&body)
                ));
            }
            Err(Refusal::Unreached(why)) => return Err(why),
        };
        let (Some(page), Some(link)) = (
            self.page(asked.verification_uri),
            self.page(asked.verification_uri_complete),
        ) else {
            return Err("the Hub's code names a page that is not the Hub's".to_owned());
        };
        Ok(Code {
            device: asked.device_code,
            code: dashed(&asked.user_code),
            page,
            link,
            lasts: Duration::from_secs(asked.expires_in),
            every: Duration::from_secs(asked.interval.max(1)),
        })
    }

    /// Asks whether the person has answered `code` yet.
    pub fn answer(&self, code: &Code) -> Result<Answer, String> {
        #[derive(Deserialize)]
        struct Token {
            access_token: String,
        }
        let body = serde_json::json!({
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
            "device_code": code.device,
            "client_id": CLIENT,
        })
        .to_string();
        let url = format!("{}/api/auth/device/token", self.base);
        match self.post(&url, None, &body) {
            Ok(text) => serde_json::from_str::<Token>(&text)
                .map(|token| Answer::SignedIn(token.access_token))
                .map_err(|error| format!("the Hub's sign-in could not be read: {error}")),
            Err(Refusal::Said {
                status: 429, wait, ..
            }) => Ok(Answer::Later(wait.unwrap_or(code.every))),
            Err(Refusal::Said { status, body, .. }) => {
                let value: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                if status == 403 && value["code"] == "ACCOUNT_SUSPENDED" {
                    return Ok(Answer::Suspended);
                }
                match value["error"].as_str() {
                    Some("authorization_pending") => Ok(Answer::Waiting),
                    Some("slow_down") => Ok(Answer::Later(code.every + Duration::from_secs(5))),
                    Some("access_denied") => Ok(Answer::Denied),
                    Some("expired_token") => Ok(Answer::Expired),
                    Some("invalid_grant") => Ok(Answer::Refused),
                    _ => Err(format!(
                        "the Hub would not answer the code ({status}): {}",
                        said(&body)
                    )),
                }
            }
            Err(Refusal::Unreached(why)) => Err(why),
        }
    }

    /// Who `token` signs in, or `None` when it no longer signs anyone in:
    /// it ran out, or the person signed this app out on the Hub. An error
    /// is the Hub not answering, which says nothing about the sign-in.
    pub fn me(&self, token: &str) -> Result<Option<Person>, String> {
        #[derive(Deserialize)]
        struct Me {
            user: User,
            #[serde(default)]
            features: Vec<String>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct User {
            name: String,
            username: String,
            avatar_url: Option<String>,
            profile_url: String,
        }
        let url = format!("{}/api/app/v1/me", self.base);
        let agent = agent();
        let sent = crate::net::get(&url, CONNECT, READ, Trust::System, &|request| {
            request
                .set("User-Agent", &agent)
                .set("Authorization", &format!("Bearer {token}"))
        });
        match sent.map_err(refusal) {
            Ok(response) => {
                let text = response
                    .into_string()
                    .map_err(|error| format!("the Hub's answer could not be read: {error}"))?;
                let me: Me = serde_json::from_str(&text)
                    .map_err(|error| format!("the Hub's answer could not be read: {error}"))?;
                Ok(Some(Person {
                    name: me.user.name,
                    username: me.user.username,
                    picture: me.user.avatar_url,
                    profile: self.page(me.user.profile_url).unwrap_or_default(),
                    publishes: me.features.iter().any(|feature| feature == "publish"),
                }))
            }
            // Only the Hub's own word ends a sign-in. A 401 from something
            // standing in front of it - a gateway while the Hub is down, a
            // network's sign-in page - says nothing about this one, and
            // must not sign everybody out.
            Err(Refusal::Said {
                status: 401, body, ..
            }) if signed_out(&body) => Ok(None),
            Err(Refusal::Said { status, body, .. }) => Err(format!(
                "the Hub would not say who is signed in ({status}): {}",
                said(&body)
            )),
            Err(Refusal::Unreached(why)) => Err(why),
        }
    }

    /// Ends `token`'s sign-in on the Hub. One that already signs nobody in
    /// is ended as far as anyone can tell.
    pub fn sign_out(&self, token: &str) -> Result<(), String> {
        let url = format!("{}/api/app/v1/sign-out", self.base);
        match self.post(&url, Some(token), "") {
            Ok(_) | Err(Refusal::Said { status: 401, .. }) => Ok(()),
            Err(Refusal::Said { status, body, .. }) => Err(format!(
                "the Hub would not sign this app out ({status}): {}",
                said(&body)
            )),
            Err(Refusal::Unreached(why)) => Err(why),
        }
    }

    fn post(&self, url: &str, token: Option<&str>, body: &str) -> Result<String, Refusal> {
        let agent = agent();
        let bearer = token.map(|token| format!("Bearer {token}"));
        crate::net::post_json(
            url,
            CONNECT,
            READ,
            Trust::System,
            &|request| {
                let request = request.set("User-Agent", &agent);
                match &bearer {
                    Some(bearer) => request.set("Authorization", bearer),
                    None => request,
                }
            },
            body,
        )
        .map_err(refusal)?
        .into_string()
        .map_err(|error| Refusal::Unreached(format!("the Hub's answer could not be read: {error}")))
    }
}

/// A request the Hub did not grant.
enum Refusal {
    /// The Hub answered, with a status that is not a yes.
    Said {
        status: u16,
        body: String,
        /// How long it asked to be left alone, when it said.
        wait: Option<Duration>,
    },
    /// No answer reached Concat; why, for a person.
    Unreached(String),
}

fn refusal(failure: Box<Failure>) -> Refusal {
    let Failure {
        error,
        cause,
        proxy,
    } = *failure;
    match error {
        ureq::Error::Status(status, response) => {
            let wait = response
                .header("X-Retry-After")
                .or_else(|| response.header("Retry-After"))
                .and_then(|seconds| seconds.trim().parse::<u64>().ok())
                .map(|seconds| Duration::from_secs(seconds.clamp(1, 600)));
            Refusal::Said {
                status,
                body: response.into_string().unwrap_or_default(),
                wait,
            }
        }
        other => {
            let through = proxy
                .map(|proxy| format!(" (through the proxy {proxy})"))
                .unwrap_or_default();
            Refusal::Unreached(format!(
                "the Hub did not answer: {}{through}: {other}",
                cause.describe()
            ))
        }
    }
}

/// Whether a 401's body is the Hub saying the sign-in no longer works.
fn signed_out(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body)
        .is_ok_and(|value| value["error"] == "invalid_token")
}

/// What the Hub said went wrong, out of a refusal's body.
fn said(body: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    ["error_description", "message", "error"]
        .iter()
        .find_map(|key| value[key].as_str())
        .map_or_else(|| body.chars().take(200).collect(), str::to_owned)
}

/// How Concat names itself to the Hub.
pub(crate) fn agent() -> String {
    format!("Concat/{}", env!("CARGO_PKG_VERSION"))
}

/// `ABCD2345` as it is shown, `ABCD-2345`.
fn dashed(code: &str) -> String {
    let code = code.trim();
    if code.len() == 8 && code.is_ascii() && !code.contains('-') {
        format!("{}-{}", &code[..4], &code[4..])
    } else {
        code.to_owned()
    }
}

/// A code waiting for the person's answer.
#[derive(Clone)]
pub struct Code {
    /// What Concat collects the sign-in with. Never shown, never logged.
    device: String,
    /// The code as the person reads it, `ABCD-2345`.
    pub code: String,
    /// The page to type the code into, for someone on another device.
    pub page: String,
    /// The same page with the code filled in, to open in the browser here.
    pub link: String,
    /// How long the code is good for.
    pub lasts: Duration,
    /// How long to leave between asking for the answer.
    pub every: Duration,
}

impl std::fmt::Debug for Code {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("Code")
            .field("code", &self.code)
            .field("page", &self.page)
            .finish_non_exhaustive()
    }
}

/// What the Hub says of a code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Not answered yet: ask again after the code's interval.
    Waiting,
    /// Ask again, but not before this long.
    Later(Duration),
    /// Approved: the sign-in, to keep and send.
    SignedIn(String),
    /// The person said no.
    Denied,
    /// The code's time ran out.
    Expired,
    /// The Hub does not know the code, or it was used already.
    Refused,
    /// The account is suspended.
    Suspended,
}

/// Who is signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    /// Their name, as they wrote it.
    pub name: String,
    /// Their name on the Hub, as its addresses spell it.
    pub username: String,
    /// Their picture's address, when they have one.
    pub picture: Option<String>,
    /// Their page on the Hub.
    pub profile: String,
    /// Whether they may publish to the Hub's library.
    pub publishes: bool,
}

/// Where the sign-in is kept between launches: the system's own store for
/// secrets where it has one every machine can be counted on to run (the
/// Keychain on a Mac, Credential Manager on Windows), and elsewhere a file
/// only this account can read. Linux's secret service is not counted on: a
/// desktop without a keyring running has none, and a sign-in that works on
/// one Linux machine and not the next is worse than a file that is the
/// same on all of them.
#[derive(Clone, Debug)]
pub enum Store {
    /// The system's store.
    #[cfg(any(target_os = "macos", windows))]
    System,
    /// This file.
    File(PathBuf),
}

/// The name the sign-in is kept under in the system's store.
#[cfg(any(target_os = "macos", windows))]
const KEPT_AS: &str = "app.concat.editor.hub";

impl Store {
    /// The store for this machine; `dirs` is where the file goes on a
    /// system kept in one.
    pub fn system(dirs: &crate::AppDirs) -> Store {
        #[cfg(any(target_os = "macos", windows))]
        {
            let _ = dirs;
            Store::System
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            Store::File(dirs.config.join("hub-sign-in"))
        }
    }

    /// Keeps `token`, over any kept before.
    pub fn save(&self, token: &str) -> Result<(), String> {
        match self {
            #[cfg(any(target_os = "macos", windows))]
            Store::System => system::save(token),
            Store::File(path) => {
                if let Some(folder) = path.parent() {
                    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
                }
                write_private(path, token).map_err(|error| error.to_string())
            }
        }
    }

    /// The sign-in kept, if one is.
    pub fn load(&self) -> Option<String> {
        let token = match self {
            #[cfg(any(target_os = "macos", windows))]
            Store::System => system::load()?,
            Store::File(path) => std::fs::read_to_string(path).ok()?,
        };
        let token = token.trim();
        (!token.is_empty()).then(|| token.to_owned())
    }

    /// Forgets the sign-in kept.
    pub fn forget(&self) {
        match self {
            #[cfg(any(target_os = "macos", windows))]
            Store::System => system::forget(),
            Store::File(path) => {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Writes `text` to `path` as a file only this account can read, from the
/// moment it exists.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        // A file that was already there keeps the mode it had.
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

#[cfg(target_os = "macos")]
mod system {
    use super::KEPT_AS;
    use security_framework::passwords;

    const ACCOUNT: &str = "sign-in";

    pub(super) fn save(token: &str) -> Result<(), String> {
        passwords::set_generic_password(KEPT_AS, ACCOUNT, token.as_bytes())
            .map_err(|error| format!("the Keychain would not keep the sign-in: {error}"))
    }

    pub(super) fn load() -> Option<String> {
        let bytes = passwords::get_generic_password(KEPT_AS, ACCOUNT).ok()?;
        String::from_utf8(bytes).ok()
    }

    pub(super) fn forget() {
        let _ = passwords::delete_generic_password(KEPT_AS, ACCOUNT);
    }
}

#[cfg(windows)]
mod system {
    use super::KEPT_AS;
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn save(token: &str) -> Result<(), String> {
        let mut target = wide(KEPT_AS);
        let mut user = wide("Concat");
        let mut blob = token.as_bytes().to_vec();
        let size = u32::try_from(blob.len()).map_err(|_| "the sign-in is too long".to_owned())?;
        // SAFETY: CREDENTIALW is plain data, and all-zero is its empty value.
        let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = target.as_mut_ptr();
        credential.UserName = user.as_mut_ptr();
        credential.CredentialBlobSize = size;
        credential.CredentialBlob = blob.as_mut_ptr();
        credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
        // SAFETY: every pointer in `credential` is to a buffer that outlives
        // the call, and the strings end in a zero.
        let kept = unsafe { CredWriteW(&credential, 0) };
        if kept == 0 {
            return Err(format!(
                "Windows would not keep the sign-in: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    pub(super) fn load() -> Option<String> {
        let target = wide(KEPT_AS);
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `target` ends in a zero and `found` is written only on
        // success, with a buffer CredFree releases.
        let read = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) };
        if read == 0 || found.is_null() {
            return None;
        }
        // SAFETY: on success `found` points at a credential whose blob is
        // `CredentialBlobSize` bytes; it is copied before the buffer goes.
        let token = unsafe {
            let credential = &*found;
            let bytes = if credential.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(
                    credential.CredentialBlob,
                    credential.CredentialBlobSize as usize,
                )
                .to_vec()
            };
            CredFree(found.cast());
            bytes
        };
        String::from_utf8(token).ok()
    }

    pub(super) fn forget() {
        let target = wide(KEPT_AS);
        // SAFETY: `target` ends in a zero.
        unsafe {
            CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0);
        }
    }
}

/// How a sign-in is going, as [`sign_in`] says it.
#[derive(Clone, Debug)]
pub enum Progress {
    /// The code to show, and the page to open.
    Code(Code),
    /// Signed in, as this person.
    SignedIn(Person),
    /// It ended without a sign-in.
    Ended(Ending),
}

/// Why a sign-in ended without one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    /// The person closed it here.
    Cancelled,
    /// The person said no on the Hub.
    Denied,
    /// Nobody answered before the code ran out.
    Expired,
    /// The account is suspended.
    Suspended,
    /// Something went wrong; what, for the log and for a person.
    Failed(String),
}

/// A sign-in under way. Dropping it cancels it.
pub struct SignIn {
    cancelled: Arc<AtomicBool>,
}

impl SignIn {
    /// Stops asking. [`Ending::Cancelled`] follows, unless it had ended.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Signs in on a thread of its own: asks for a code, says it, waits for the
/// person's answer, keeps the sign-in in `store` and says who it is. `said`
/// is called on that thread, with the code first and how it ended last.
pub fn sign_in(
    hub: Hub,
    store: Store,
    said: impl Fn(Progress) + Send + 'static,
) -> Result<SignIn, String> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    std::thread::Builder::new()
        .name("concat sign-in".to_owned())
        .spawn(move || {
            let ended = match run(&hub, &store, &flag, &said) {
                Ok(person) => Progress::SignedIn(person),
                Err(ending) => {
                    match &ending {
                        Ending::Failed(why) => log::warn!("account: the sign-in failed: {why}"),
                        other => log::info!("account: the sign-in ended: {other:?}"),
                    }
                    Progress::Ended(ending)
                }
            };
            said(ended);
        })
        .map_err(|error| format!("could not start the sign-in: {error}"))?;
    Ok(SignIn { cancelled })
}

fn run(
    hub: &Hub,
    store: &Store,
    cancelled: &AtomicBool,
    said: &dyn Fn(Progress),
) -> Result<Person, Ending> {
    let code = hub.ask().map_err(Ending::Failed)?;
    let until = Instant::now() + code.lasts;
    said(Progress::Code(code.clone()));
    let mut wait = code.every;
    // A network that drops one answer has not ended the sign-in: the code
    // is still good, and the person may be half way through approving it.
    let mut unanswered = 0;
    let token = loop {
        let asked_at = Instant::now() + wait;
        while Instant::now() < asked_at {
            if cancelled.load(Ordering::Relaxed) {
                return Err(Ending::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if Instant::now() >= until {
            return Err(Ending::Expired);
        }
        wait = code.every;
        match hub.answer(&code) {
            Ok(Answer::Waiting) => unanswered = 0,
            Ok(Answer::Later(longer)) => wait = longer,
            Ok(Answer::SignedIn(token)) => break token,
            Ok(Answer::Denied) => return Err(Ending::Denied),
            Ok(Answer::Expired) => return Err(Ending::Expired),
            Ok(Answer::Suspended) => return Err(Ending::Suspended),
            Ok(Answer::Refused) => {
                return Err(Ending::Failed(
                    "the Hub no longer knows the code".to_owned(),
                ));
            }
            Err(why) => {
                unanswered += 1;
                if unanswered >= 5 {
                    return Err(Ending::Failed(why));
                }
                log::info!("account: no answer about the code, asking again: {why}");
            }
        }
    };
    if cancelled.load(Ordering::Relaxed) {
        // Approved as it was closed here: the Hub is told it is not wanted.
        let _ = hub.sign_out(&token);
        return Err(Ending::Cancelled);
    }
    store.save(&token).map_err(Ending::Failed)?;
    match hub.me(&token) {
        Ok(Some(person)) => {
            log::info!("account: signed in to the Hub");
            Ok(person)
        }
        Ok(None) => {
            store.forget();
            Err(Ending::Failed(
                "the Hub gave a sign-in and then would not take it".to_owned(),
            ))
        }
        Err(why) => Err(Ending::Failed(why)),
    }
}

/// Who the kept sign-in is for, asked of the Hub: `Ok(None)` when nobody is
/// signed in, with a sign-in the Hub no longer takes forgotten. An error is
/// the Hub not answering; the sign-in is kept for the next try.
pub fn signed_in(hub: &Hub, store: &Store) -> Result<Option<Person>, String> {
    let Some(token) = store.load() else {
        return Ok(None);
    };
    let person = hub.me(&token)?;
    if person.is_none() {
        log::info!("account: the Hub no longer takes the kept sign-in; signed out");
        store.forget();
    }
    Ok(person)
}

/// Signs out: the sign-in is forgotten here whatever the Hub says, and the
/// Hub is told when it can be reached.
pub fn sign_out(hub: &Hub, store: &Store) {
    let Some(token) = store.load() else {
        return;
    };
    store.forget();
    if let Err(why) = hub.sign_out(&token) {
        log::info!("account: signed out here; the Hub was not told: {why}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::Mutex;
    use std::sync::mpsc;

    /// One request the stand-in Hub was sent.
    #[derive(Clone, Debug)]
    struct Asked {
        line: String,
        bearer: Option<String>,
        body: String,
    }

    /// A stand-in Hub: answers each request with the next of `answers`, a
    /// status, extra header lines and a body, and keeps what it was sent.
    fn hub(answers: Vec<(u16, &'static str, &'static str)>) -> (Hub, Arc<Mutex<Vec<Asked>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        std::thread::spawn(move || {
            for (status, headers, body) in answers {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let (mut length, mut bearer) = (0usize, None);
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
                        break;
                    }
                    let lower = header.to_ascii_lowercase();
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    if lower.starts_with("authorization:") {
                        bearer = header.split_once(':').map(|(_, v)| v.trim().to_owned());
                    }
                }
                let mut sent = vec![0; length];
                let _ = reader.read_exact(&mut sent);
                seen.lock().expect("the list").push(Asked {
                    line: line.trim().to_owned(),
                    bearer,
                    body: String::from_utf8_lossy(&sent).into_owned(),
                });
                let mut stream = reader.into_inner();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (Hub::at(&base), asked)
    }

    const CODE: &str = r#"{"device_code":"secret","user_code":"ABCD2345","verification_uri":"https://concatapp.com/device","verification_uri_complete":"https://concatapp.com/device?user_code=ABCD2345","expires_in":600,"interval":0}"#;
    const ME: &str = r#"{"user":{"id":"1","name":"Ada Lovelace","username":"ada","avatarUrl":null,"profileUrl":"https://concatapp.com/u/ada","later":1},"features":["marketplace","publish","new"],"session":{}}"#;

    fn store() -> (Store, tempfile::TempDir) {
        let folder = tempfile::tempdir().expect("a folder");
        (
            Store::File(folder.path().join("deep").join("hub-sign-in")),
            folder,
        )
    }

    #[test]
    fn a_code_is_asked_for_as_this_app_and_shown_with_its_dash() {
        let (hub, asked) = hub(vec![(200, "", CODE)]);
        let code = hub.ask().expect("a code");
        assert_eq!(code.code, "ABCD-2345");
        assert_eq!(code.link, "https://concatapp.com/device?user_code=ABCD2345");
        assert_eq!(code.lasts, Duration::from_secs(600));
        let asked = asked.lock().expect("the list");
        assert_eq!(asked[0].line, "POST /api/auth/device/code HTTP/1.1");
        let sent: serde_json::Value = serde_json::from_str(&asked[0].body).expect("json");
        assert_eq!(sent["client_id"], CLIENT);
        assert_eq!(sent["platform"], PLATFORM);
        assert!(!format!("{code:?}").contains("secret"));
    }

    #[test]
    fn each_answer_to_a_code_is_read_as_what_it_means() {
        let pending = r#"{"error":"authorization_pending"}"#;
        let (hub, asked) = hub(vec![
            (200, "", CODE),
            (400, "", pending),
            (400, "", r#"{"error":"slow_down"}"#),
            (429, "X-Retry-After: 7\r\n", r#"{"message":"slow"}"#),
            (400, "", r#"{"error":"access_denied"}"#),
            (400, "", r#"{"error":"expired_token"}"#),
            (400, "", r#"{"error":"invalid_grant"}"#),
            (403, "", r#"{"code":"ACCOUNT_SUSPENDED"}"#),
            (
                200,
                "",
                r#"{"access_token":"tok","token_type":"Bearer","expires_in":1}"#,
            ),
            (500, "", r#"{"message":"broken"}"#),
        ]);
        let code = hub.ask().expect("a code");
        assert_eq!(hub.answer(&code), Ok(Answer::Waiting));
        // The code's interval, never under a second, and five more.
        assert_eq!(hub.answer(&code), Ok(Answer::Later(Duration::from_secs(6))));
        assert_eq!(hub.answer(&code), Ok(Answer::Later(Duration::from_secs(7))));
        assert_eq!(hub.answer(&code), Ok(Answer::Denied));
        assert_eq!(hub.answer(&code), Ok(Answer::Expired));
        assert_eq!(hub.answer(&code), Ok(Answer::Refused));
        assert_eq!(hub.answer(&code), Ok(Answer::Suspended));
        assert_eq!(hub.answer(&code), Ok(Answer::SignedIn("tok".to_owned())));
        let failed = hub.answer(&code).expect_err("a failure");
        assert!(
            failed.contains("500") && failed.contains("broken"),
            "{failed}"
        );
        let asked = asked.lock().expect("the list");
        let sent: serde_json::Value = serde_json::from_str(&asked[1].body).expect("json");
        assert_eq!(sent["device_code"], "secret");
        assert_eq!(
            sent["grant_type"],
            "urn:ietf:params:oauth:grant-type:device_code"
        );
    }

    #[test]
    fn a_sign_in_runs_from_the_code_to_the_person_and_is_kept() {
        let (hub, asked) = hub(vec![
            (200, "", CODE),
            (400, "", r#"{"error":"authorization_pending"}"#),
            (200, "", r#"{"access_token":"tok"}"#),
            (200, "", ME),
        ]);
        let (store, _folder) = store();
        let (tx, rx) = mpsc::channel();
        let _running = sign_in(hub, store.clone(), move |progress| {
            let _ = tx.send(progress);
        })
        .expect("a thread");
        let wait = Duration::from_secs(20);
        assert!(
            matches!(rx.recv_timeout(wait), Ok(Progress::Code(code)) if code.code == "ABCD-2345")
        );
        let Ok(Progress::SignedIn(person)) = rx.recv_timeout(wait) else {
            panic!("no sign-in");
        };
        assert_eq!(person.name, "Ada Lovelace");
        assert_eq!(person.username, "ada");
        assert_eq!(person.picture, None);
        assert!(person.publishes);
        assert_eq!(store.load().as_deref(), Some("tok"));
        let asked = asked.lock().expect("the list");
        assert_eq!(asked[3].line, "GET /api/app/v1/me HTTP/1.1");
        assert_eq!(asked[3].bearer.as_deref(), Some("Bearer tok"));
    }

    #[test]
    fn only_a_page_of_the_hub_is_ever_opened() {
        let hub = Hub::at("http://127.0.0.1:1");
        for page in ["https://concatapp.com/device", "http://127.0.0.1:1/u/ada"] {
            assert_eq!(hub.page(page.to_owned()).as_deref(), Some(page));
        }
        for page in [
            "https://concatapp.com.other.site/device",
            "https://concatapp.com@other.site/device",
            "http://concatapp.com/device",
            "file:///Applications/Calculator.app",
            "u",
            "",
        ] {
            assert_eq!(hub.page(page.to_owned()), None, "{page}");
        }
    }

    #[test]
    fn a_denied_code_ends_the_sign_in_and_keeps_nothing() {
        let (hub, _) = hub(vec![
            (200, "", CODE),
            (400, "", r#"{"error":"access_denied"}"#),
        ]);
        let (store, _folder) = store();
        let (tx, rx) = mpsc::channel();
        let _running = sign_in(hub, store.clone(), move |progress| {
            let _ = tx.send(progress);
        })
        .expect("a thread");
        let wait = Duration::from_secs(20);
        assert!(matches!(rx.recv_timeout(wait), Ok(Progress::Code(_))));
        assert!(matches!(
            rx.recv_timeout(wait),
            Ok(Progress::Ended(Ending::Denied))
        ));
        assert_eq!(store.load(), None);
    }

    #[test]
    fn a_sign_in_closed_here_stops_asking() {
        let slow = r#"{"device_code":"secret","user_code":"ABCD2345","verification_uri":"https://concatapp.com/device","verification_uri_complete":"https://concatapp.com/device?user_code=ABCD2345","expires_in":600,"interval":30}"#;
        let (hub, asked) = hub(vec![(200, "", slow)]);
        let (store, _folder) = store();
        let (tx, rx) = mpsc::channel();
        let running = sign_in(hub, store, move |progress| {
            let _ = tx.send(progress);
        })
        .expect("a thread");
        let wait = Duration::from_secs(20);
        assert!(matches!(rx.recv_timeout(wait), Ok(Progress::Code(_))));
        running.cancel();
        assert!(matches!(
            rx.recv_timeout(wait),
            Ok(Progress::Ended(Ending::Cancelled))
        ));
        assert_eq!(asked.lock().expect("the list").len(), 1);
    }

    #[test]
    fn a_sign_in_the_hub_no_longer_takes_is_forgotten_and_one_it_cannot_be_asked_about_is_kept() {
        let (store, _folder) = store();
        store.save("old").expect("kept");
        let (gone, _) = hub(vec![(
            401,
            "",
            r#"{"error":"invalid_token","error_description":"Sign in again."}"#,
        )]);
        assert_eq!(signed_in(&gone, &store), Ok(None));
        assert_eq!(store.load(), None);

        store.save("good").expect("kept");
        let (down, _) = hub(vec![(503, "", "{}")]);
        assert!(signed_in(&down, &store).is_err());
        assert_eq!(store.load().as_deref(), Some("good"));

        let nobody = Hub::at("http://127.0.0.1:9");
        store.forget();
        assert_eq!(signed_in(&nobody, &store), Ok(None));
    }

    #[test]
    fn signing_out_forgets_here_and_tells_the_hub() {
        let (store, _folder) = store();
        store.save("tok").expect("kept");
        let (hub, asked) = hub(vec![(200, "", r#"{"signedOut":true}"#)]);
        sign_out(&hub, &store);
        assert_eq!(store.load(), None);
        // The Hub is told on this thread, so it has been by now.
        let asked = asked.lock().expect("the list");
        assert_eq!(asked[0].line, "POST /api/app/v1/sign-out HTTP/1.1");
        assert_eq!(asked[0].bearer.as_deref(), Some("Bearer tok"));
    }

    /// The Hub is not Concat's to count on: down, half up, or answering
    /// with a page that is not its own, every call comes back as an error
    /// to show, and nothing is forgotten on its say-so.
    #[test]
    fn a_hub_that_is_down_or_talks_nonsense_fails_the_call_and_keeps_the_sign_in() {
        let page = "<!doctype html><title>502 Bad Gateway</title>";
        let (store, _folder) = store();

        // Nothing listening at all.
        let nobody = Hub::at("http://127.0.0.1:9");
        assert!(nobody.ask().is_err());
        store.save("good").expect("kept");
        assert!(signed_in(&nobody, &store).is_err());
        assert_eq!(store.load().as_deref(), Some("good"));

        // A gateway's pages where the Hub's JSON should be, as a yes and
        // as every kind of no.
        let (hub, _) = hub(vec![
            (200, "", page),
            (200, "", CODE),
            (200, "", page),
            (502, "", page),
            (200, "", page),
            (401, "", page),
            (401, "", r#"{"message":"Sign in to the network"}"#),
            (403, "", page),
        ]);
        assert!(hub.ask().is_err());
        let code = hub.ask().expect("a code");
        assert!(hub.answer(&code).is_err());
        assert!(hub.answer(&code).is_err());
        for _ in 0..4 {
            assert!(signed_in(&hub, &store).is_err());
            assert_eq!(store.load().as_deref(), Some("good"));
        }

        // Signing out still signs out here when the Hub cannot be told.
        sign_out(&nobody, &store);
        assert_eq!(store.load(), None);
    }

    /// A sign-in under way gives up by itself when the Hub stops answering,
    /// with a reason, instead of waiting on it for the code's ten minutes.
    #[test]
    fn a_sign_in_ends_when_the_hub_goes_away_under_it() {
        // One answer, the code; after it nothing is listening.
        let (hub, _) = hub(vec![(200, "", CODE)]);
        let (store, _folder) = store();
        let (tx, rx) = mpsc::channel();
        let _running = sign_in(hub, store.clone(), move |progress| {
            let _ = tx.send(progress);
        })
        .expect("a thread");
        let wait = Duration::from_secs(60);
        assert!(matches!(rx.recv_timeout(wait), Ok(Progress::Code(_))));
        assert!(matches!(
            rx.recv_timeout(wait),
            Ok(Progress::Ended(Ending::Failed(_)))
        ));
        assert_eq!(store.load(), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_kept_is_readable_by_this_account_alone() {
        use std::os::unix::fs::PermissionsExt;
        let (store, _folder) = store();
        store.save("first").expect("kept");
        store.save("second").expect("kept again");
        #[cfg_attr(not(target_os = "macos"), allow(irrefutable_let_patterns))]
        let Store::File(path) = &store else {
            panic!("a file store");
        };
        let mode = std::fs::metadata(path)
            .expect("the file")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(store.load().as_deref(), Some("second"));
    }

    /// A picture kept is the one its address names, and an address that is
    /// not a picture's is never asked.
    #[test]
    fn a_picture_is_kept_by_its_address() {
        let root = std::env::temp_dir().join(format!("concat-picture-{}", std::process::id()));
        let dirs = crate::AppDirs::under(&root);
        let hub = Hub::at("http://127.0.0.1:9");
        for odd in ["file:///etc/passwd", "http://example.com/a.png", ""] {
            assert!(hub.picture(&dirs, odd).is_err(), "{odd}");
        }
        assert!(hub.draws("http://127.0.0.1:9/avatar/a.svg"));
        assert!(!hub.draws("http://127.0.0.1:99/avatar/a.svg"));
        // Nothing listens there, so only what is kept can answer.
        let address = "http://127.0.0.1:9/avatar/a.svg";
        assert!(hub.picture(&dirs, address).is_err());
        forget_picture(&dirs);
        let _ = std::fs::remove_dir_all(&root);
    }
}
