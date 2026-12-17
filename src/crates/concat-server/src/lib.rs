// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The Concat API on a socket, for a caller that is another process: a
//! script, an editor plugin, a service on the same machine.
//!
//! One [`Hub`] owns the one [`Api`] on a thread of its own and serialises
//! every caller through it, the way the window's event loop does; the
//! transports are threads that read a call, hand it to the hub, and write
//! the response back. The transport is **JSON-RPC lines** over TCP or a
//! Unix socket: the stdin transport's protocol, one JSON object a line, so
//! what works in a pipe works on a socket unchanged. [`json`] is the whole
//! of it.
//!
//! Events - an export's progress, how it ended - go to every connected
//! caller; each names its job and its project, so a caller keeps the ones
//! it asked for.
//!
//! A server is a door into the machine, so the door is narrow. Every
//! connection presents a token before its first call, loopback included:
//! another user's process on the same machine reaches 127.0.0.1 as
//! easily as this one does. A server given no token mints one, 128 bits
//! from the operating system's randomness, that only the process that
//! started it knows; [`Server::token`] is how that process passes it on,
//! to a page or a terminal. A token that is given must pass
//! [`check_token`]: twenty characters at least, and not a repeated
//! pattern. It can be changed while the server runs ([`Server::set_token`]):
//! the next caller presents the new one, and a caller already in, with a
//! job of its own running, stays in. It is compared in constant time,
//! and an address that keeps presenting wrong ones waits longer each
//! time ([`throttle`]). The API writes only under the roots the server is
//! given - the user's home unless told otherwise ([`Config::roots`]) - and
//! a frame or an export is bounded in size. The JSON transport reads a
//! line of at most [`json::MAX_LINE`] bytes, gives a caller
//! [`json::AUTH_TIMEOUT`] to present its token, holds nothing for a caller
//! that has not, seats at most [`json::MAX_CONNECTIONS`] callers at once
//! and hangs up on one that stops reading its replies. There is no
//! encryption: a bind off loopback belongs behind something that provides
//! it, and [`is_exposed`] is how a front end says so.

pub mod client;
pub mod discovery;
mod hub;
pub mod json;
pub mod throttle;
mod token;

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use concat_api::{Api, EventSink, Stopper};

pub use hub::{Hub, Subscriber};
pub use token::{MIN_BITS as MIN_TOKEN_BITS, MIN_CHARS as MIN_TOKEN_CHARS};

/// A fresh token: 128 bits from the operating system's randomness, as 32
/// hex digits. What a front end offers when asked for a new one.
pub fn mint_token() -> Result<String, String> {
    token::mint()
}

/// Refuses a chosen token that is short or repetitive enough to guess;
/// the sentence says why. A minted token always passes.
pub fn check_token(token: &str) -> Result<(), String> {
    token::check(token)
}

/// Whether listening on `address` lets other machines in: anything but a
/// loopback address. A front end warns when this is true; the server
/// itself allows it, with a token, as a deliberate choice.
pub fn is_exposed(address: &SocketAddr) -> bool {
    !address.ip().is_loopback()
}

/// How long a stop waits on the connection that wakes a listener.
const WAKE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);

/// The address a local caller connects to for a listener bound to
/// `bound`: the same, except that the unspecified address is loopback.
pub fn loopback(bound: SocketAddr) -> SocketAddr {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    match bound.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), bound.port())
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), bound.port())
        }
        _ => bound,
    }
}

/// Where to listen, and who may connect.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// A TCP address for JSON-RPC lines.
    pub json: Option<SocketAddr>,
    /// A Unix socket path for JSON-RPC lines. Unix only; a file already
    /// there is replaced.
    pub socket: Option<PathBuf>,
    /// What every connection presents before its first call. `None` or
    /// empty means the server mints one at start, which only the process
    /// that started it can learn, through [`Server::token`]; that is the
    /// point, and it is why a bind off loopback needs no token set here
    /// to be safe to make. One that is set must pass [`check_token`].
    pub token: Option<String>,
    /// The folders the API may write under: a created project, an
    /// instantiated template, an export, a preview file. Empty means the
    /// user's home ([`home_root`]); to write anywhere, name `/`.
    pub roots: Vec<PathBuf>,
    /// Where to list the JSON-RPC address and the token while the server
    /// runs, for a program on this machine to find it - `concat --mcp`,
    /// started by an agent. See [`discovery`]; removed when the server
    /// stops. `None` lists nothing.
    pub discovery: Option<PathBuf>,
}

/// Where the API writes when told nothing else: the user's home folder,
/// or nowhere when the platform has none to name.
pub fn home_root() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(|home| vec![PathBuf::from(home)])
        .unwrap_or_default()
}

impl Config {
    /// Refuses a configuration this build or platform cannot serve, or a
    /// token too weak to stand in front of it.
    pub fn check(&self) -> Result<(), String> {
        #[cfg(not(unix))]
        if self.socket.is_some() {
            return Err("a Unix socket needs a Unix".to_owned());
        }
        if let Some(token) = self.token.as_deref().filter(|token| !token.is_empty()) {
            check_token(token)?;
        }
        Ok(())
    }
}

/// The token every door checks, shared by the doors and the server so
/// it can change while they stay open.
pub(crate) type Key = Arc<RwLock<String>>;

/// What `key` holds now. A poisoned lock still holds the last token
/// written: a writer that panicked was never halfway through a string.
pub(crate) fn current(key: &Key) -> String {
    key.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// A running server: its listeners and the hub behind them.
pub struct Server {
    hub: Hub,
    dispatcher: Option<JoinHandle<()>>,
    stopper: Stopper,
    json: Option<SocketAddr>,
    socket: Option<PathBuf>,
    token: Key,
    roots: Vec<PathBuf>,
    stop: Arc<AtomicBool>,
    listeners: Vec<JoinHandle<()>>,
    connections: Connections,
    seats: Arc<AtomicUsize>,
    pending: Arc<AtomicUsize>,
    /// The listing written for local callers, taken away at the stop.
    listing: Option<PathBuf>,
}

/// Every connection that is in, by number, with its way of being closed,
/// so a stop reaches the threads blocked reading them. A connection takes
/// itself out as it ends. A stop takes the rest out all at once and shuts
/// the roster in the same step, under the same lock a connection enters
/// by, so one that finishes its handshake a moment later is turned away
/// rather than let in to a server nobody will close again.
pub(crate) type Connections = Arc<Mutex<Roster>>;

/// The callers who are in, and whether a stop has taken them.
#[derive(Default)]
pub(crate) struct Roster {
    callers: BTreeMap<u64, json::Caller>,
    shut: bool,
}

impl Roster {
    /// Lets a caller in under its number; gives it back once a stop has
    /// shut the roster.
    pub(crate) fn enter(&mut self, id: u64, caller: json::Caller) -> Result<(), json::Caller> {
        if self.shut {
            return Err(caller);
        }
        self.callers.insert(id, caller);
        Ok(())
    }

    /// Takes a caller out as its connection ends. Nothing once a stop has
    /// taken it.
    pub(crate) fn remove(&mut self, id: &u64) {
        self.callers.remove(id);
    }

    /// How many callers are in.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.callers.len()
    }

    /// Every caller still in, and nobody let in after.
    fn shut(&mut self) -> Vec<json::Caller> {
        self.shut = true;
        std::mem::take(&mut self.callers).into_values().collect()
    }
}

/// How long a stop the window does not wait for - the Automation page's
/// switch, its new settings, a server dropped without a stop - gives the
/// jobs it cancelled to end and their callers to hear how, before it
/// hangs up regardless.
pub const STOP_PATIENCE: Duration = Duration::from_secs(10);

/// How often a stop looks whether what it waits for has ended.
const STOP_LOOK: Duration = Duration::from_millis(5);

/// What a stop does once its doors are closed: waits for the API's
/// thread - the calls already queued, then every job to its end and its
/// last event - until `deadline`, or for as long as that takes with none;
/// then hangs up on every caller, together. When the API's thread ended,
/// each caller is first let have what was queued for it, its jobs' ends
/// among it, for at most one write timeout and never past `deadline`;
/// when it did not, the callers are hung up on at once and the thread is
/// left to end by itself. Whether everything ended in time.
fn see_out(
    dispatcher: Option<JoinHandle<()>>,
    connections: &Connections,
    deadline: Option<Instant>,
) -> bool {
    let ended = dispatcher.is_none_or(|thread| joined(thread, deadline));
    let callers = shut(connections);
    if !ended {
        json::hang_up(callers, None);
        return false;
    }
    let drain = Instant::now() + json::WRITE_TIMEOUT;
    let drain = deadline.map_or(drain, |deadline| deadline.min(drain));
    json::hang_up(callers, Some(drain))
}

/// Every caller still in, the roster shut behind them. A lock poisoned by
/// a panic elsewhere still holds a whole roster - a caller is put in or
/// taken out under it and nothing more - so the stop reaches everyone all
/// the same.
fn shut(connections: &Connections) -> Vec<json::Caller> {
    connections
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .shut()
}

/// Whether `thread` ended before `deadline`, joined if it did. With no
/// deadline, it is waited for until it ends.
fn joined(thread: JoinHandle<()>, deadline: Option<Instant>) -> bool {
    if let Some(deadline) = deadline {
        while !thread.is_finished() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(STOP_LOOK);
        }
    }
    let _ = thread.join();
    true
}

impl Server {
    /// Binds every address in `config` and starts serving. `make` builds
    /// the API on the hub's thread, given the sink its jobs report through;
    /// the transports listening are added to what its `version` reports.
    /// With no token in `config`, one is minted; [`Server::token`] is it.
    pub fn start(
        config: Config,
        make: impl FnOnce(EventSink) -> Result<Api, String> + Send + 'static,
    ) -> Result<Server, String> {
        config.check()?;
        let token = match config.token.filter(|token| !token.is_empty()) {
            Some(token) => token,
            None => token::mint()?,
        };
        let transports: Vec<&str> = [
            config.json.map(|_| "json-rpc"),
            config.socket.as_ref().map(|_| "unix-socket"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let roots = if config.roots.is_empty() {
            home_root()
        } else {
            config.roots.clone()
        };
        let confined = roots.clone();
        let (hub, dispatcher, stopper) = Hub::start(move |events| {
            let mut api = make(events)?;
            for transport in transports {
                api.add_capability(transport);
            }
            api.restrict_writes_to(confined);
            Ok(api)
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        let connections: Connections = Arc::default();
        let token: Key = Arc::new(RwLock::new(token));
        let door = json::Door {
            hub: hub.clone(),
            token: Arc::clone(&token),
            stop: Arc::clone(&stop),
            connections: Arc::clone(&connections),
            seats: Arc::new(AtomicUsize::new(0)),
            pending: Arc::new(AtomicUsize::new(0)),
            throttle: Arc::new(throttle::Throttle::default()),
            next_id: Arc::new(AtomicU64::new(1)),
        };
        // Built before the first bind, so a bind that fails drops a server
        // that shuts down what it had already started.
        let mut server = Server {
            hub,
            dispatcher: Some(dispatcher),
            stopper,
            json: None,
            socket: None,
            token,
            roots,
            stop: Arc::clone(&stop),
            listeners: Vec::new(),
            connections: Arc::clone(&connections),
            seats: Arc::clone(&door.seats),
            pending: Arc::clone(&door.pending),
            listing: None,
        };
        let could_not = |what: &str, error: &dyn std::fmt::Display| {
            format!("could not listen on {what}: {error}")
        };

        if let Some(address) = config.json {
            let listener = TcpListener::bind(address)
                .map_err(|error| could_not(&address.to_string(), &error))?;
            server.json = Some(
                listener
                    .local_addr()
                    .map_err(|error| could_not(&address.to_string(), &error))?,
            );
            server.listeners.push(
                json::serve_tcp(listener, door.clone())
                    .map_err(|error| could_not(&address.to_string(), &error))?,
            );
        }

        #[cfg(unix)]
        if let Some(path) = config.socket {
            let shown = path.display().to_string();
            let _ = std::fs::remove_file(&path);
            let listener = std::os::unix::net::UnixListener::bind(&path)
                .map_err(|error| could_not(&shown, &error))?;
            server.socket = Some(path);
            server.listeners.push(
                json::serve_unix(listener, door.clone())
                    .map_err(|error| could_not(&shown, &error))?,
            );
        }

        // Last, so nothing is listed that is not yet listening. A listing
        // that cannot be written costs the agent a way in, not the server.
        if let (Some(path), Some(address)) = (config.discovery, server.json)
            && discovery::write(&path, &discovery::Listing::new(address, &server.token())).is_ok()
        {
            server.listing = Some(path);
        }

        Ok(server)
    }

    /// The hub, for an embedder that calls the API from the same process.
    pub fn hub(&self) -> &Hub {
        &self.hub
    }

    /// The JSON-RPC address bound, port resolved.
    pub fn json_addr(&self) -> Option<SocketAddr> {
        self.json
    }

    /// The Unix socket path listened on.
    pub fn socket_path(&self) -> Option<&PathBuf> {
        self.socket.as_ref()
    }

    /// The token every connection presents: the one configured, or the
    /// one minted because none was. Whoever started the server shows or
    /// prints this so a caller can present it.
    pub fn token(&self) -> String {
        current(&self.token)
    }

    /// Changes the token while the server runs, with nothing stopped:
    /// every connection from now on presents `token`, or a minted one for
    /// `None` or empty, and the listing says the new one. A token that is
    /// given must pass [`check_token`]; one that does not changes nothing.
    ///
    /// Callers already in stay in, and their jobs run on: the token is
    /// what gets a caller through the door, and changing it is not
    /// hanging up on whoever is through. A stop is that.
    pub fn set_token(&self, token: Option<&str>) -> Result<(), String> {
        let token = match token.filter(|token| !token.is_empty()) {
            Some(token) => {
                check_token(token)?;
                token.to_owned()
            }
            None => token::mint()?,
        };
        token.clone_into(&mut self.token.write().unwrap_or_else(PoisonError::into_inner));
        // As at the start: a listing that cannot be written costs the
        // agent a way in, not the server.
        if let (Some(path), Some(address)) = (&self.listing, self.json) {
            let _ = discovery::write(path, &discovery::Listing::new(address, &token));
        }
        Ok(())
    }

    /// How many jobs callers started are running: what a stop would
    /// cancel. A front end asks the person before it stops any.
    pub fn running_jobs(&self) -> usize {
        self.stopper.running()
    }

    /// The folders the API writes under; empty when it may write anywhere.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// How many JSON callers are in: connected, with the token presented.
    pub fn connections(&self) -> usize {
        self.seats.load(Ordering::SeqCst)
    }

    /// How many JSON connections are waiting to present their token.
    pub fn pending(&self) -> usize {
        self.pending.load(Ordering::SeqCst)
    }

    /// How many connections a stop would have to close.
    #[cfg(test)]
    pub(crate) fn registered(&self) -> usize {
        self.connections.lock().map(|list| list.len()).unwrap_or(0)
    }

    /// Stops the server and returns once everything it started has ended:
    /// the listeners and connections closed, the API's own jobs cancelled
    /// and their threads finished, the API's thread gone.
    ///
    /// The jobs end before anyone is hung up, so a caller whose export the
    /// stop cancelled reads that export's `export.failed` before its
    /// connection closes; what was queued for each caller is let out first,
    /// for every caller at once, for at most [`json::WRITE_TIMEOUT`] in
    /// all. A job that will not stop keeps this waiting for it;
    /// [`Server::stop_within`] gives up on one.
    pub fn stop(mut self) {
        self.close_doors();
        self.finish(None);
    }

    /// [`Server::stop`] within `patience`, all told: past it, whatever has
    /// not ended is left to end by itself and every caller is hung up on
    /// at once, with no more read out to it. Whether everything ended in
    /// time - every job, the API's thread, every caller's last line.
    pub fn stop_within(mut self, patience: Duration) -> bool {
        let deadline = Instant::now() + patience;
        self.close_doors();
        self.finish(Some(deadline))
    }

    /// Stops the server without waiting for the API's thread: when this
    /// returns the listeners are closed - the address may be bound again
    /// at once - and the API's jobs are told to stop. The rest of
    /// [`Server::stop`] happens on a thread of its own within
    /// [`STOP_PATIENCE`]: the call in flight and the jobs' last frame
    /// waited for, then every caller, having heard how its jobs ended,
    /// hung up on. For a window, whose event loop must not wait on a
    /// render.
    pub fn stop_detached(mut self) {
        let deadline = Instant::now() + STOP_PATIENCE;
        self.close_doors();
        let dispatcher = self.dispatcher.take();
        let connections = Arc::clone(&self.connections);
        let reach = Arc::clone(&connections);
        let started = std::thread::Builder::new()
            .name("concat server stop".to_owned())
            .spawn(move || see_out(dispatcher, &connections, Some(deadline)));
        if started.is_err() {
            // Nothing to wait on the jobs with: the API's thread ends by
            // itself, and nobody is left connected to a server that has
            // gone.
            json::hang_up(shut(&reach), None);
        }
    }

    /// Everything a stop does that cannot keep the caller waiting long:
    /// the listeners joined, the jobs cancelled and the queue closed. The
    /// callers already in stay connected, for the end of their jobs.
    fn close_doors(&mut self) {
        self.close_listeners();
        // Told before the queue ends: once it has, the API's thread waits
        // for its jobs, and only a job already told gives up at its next
        // frame; one not yet told would render to its end first.
        self.stopper.cancel_all();
        self.hub.close();
    }

    /// Takes the server off the machine: nobody new reaches it, and the
    /// address or the socket's path is free again when this returns.
    fn close_listeners(&mut self) {
        // Unlisted first, so nobody new is sent to a door that is closing.
        if let Some(path) = self.listing.take() {
            discovery::remove(&path);
        }
        self.stop.store(true, Ordering::SeqCst);
        // A blocked accept wakes for a connection; make one - to loopback
        // when the bind was to every interface, which Windows refuses to
        // connect to and which would leave the join below waiting for ever.
        if let Some(address) = self.json {
            let _ = TcpStream::connect_timeout(&loopback(address), WAKE_PATIENCE);
        }
        #[cfg(unix)]
        if let Some(path) = &self.socket {
            let _ = std::os::unix::net::UnixStream::connect(path);
        }
        for thread in self.listeners.drain(..) {
            let _ = thread.join();
        }
        #[cfg(unix)]
        if let Some(path) = self.socket.take() {
            let _ = std::fs::remove_file(path);
        }
    }

    /// The rest of a stop once the doors are closed; see [`see_out`].
    fn finish(&mut self, deadline: Option<Instant>) -> bool {
        see_out(self.dispatcher.take(), &self.connections, deadline)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.dispatcher.is_some() {
            let deadline = Instant::now() + STOP_PATIENCE;
            self.close_doors();
            self.finish(Some(deadline));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use concat_api::AppDirs;

    /// A token strong enough to be accepted, for tests that choose one.
    pub(crate) const TOKEN: &str = "a test token, long and varied 7f3Q";

    /// A server over a scratch home, on loopback, on any free port.
    pub(crate) fn server(token: Option<&str>) -> (Server, tempfile::TempDir) {
        let scratch = tempfile::tempdir().expect("scratch");
        let dirs = AppDirs {
            config: scratch.path().join("config"),
            data: scratch.path().join("data"),
        };
        let config = Config {
            json: Some("127.0.0.1:0".parse().expect("an address")),
            token: token.map(str::to_owned),
            roots: vec![scratch.path().to_path_buf()],
            ..Config::default()
        };
        let server =
            Server::start(config, move |events| Ok(Api::with_dirs(dirs, events))).expect("starts");
        (server, scratch)
    }

    /// [`server`] with no token chosen, and the sink its API's jobs report
    /// through, for a test that raises events of its own.
    pub(crate) fn server_and_sink() -> (Server, EventSink, tempfile::TempDir) {
        let scratch = tempfile::tempdir().expect("scratch");
        let dirs = AppDirs {
            config: scratch.path().join("config"),
            data: scratch.path().join("data"),
        };
        let config = Config {
            json: Some("127.0.0.1:0".parse().expect("an address")),
            roots: vec![scratch.path().to_path_buf()],
            ..Config::default()
        };
        let (hand, handed) = std::sync::mpsc::channel::<EventSink>();
        let server = Server::start(config, move |events: EventSink| {
            let _ = hand.send(Arc::clone(&events));
            Ok(Api::with_dirs(dirs, events))
        })
        .expect("starts");
        let events = handed.recv().expect("the sink");
        (server, events, scratch)
    }

    /// Waits up to five seconds for `condition`.
    pub(crate) fn eventually(condition: impl Fn() -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if condition() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        condition()
    }

    #[test]
    fn a_server_keeps_the_token_it_is_given_and_mints_one_otherwise() {
        let (given, _scratch) = server(Some(TOKEN));
        assert_eq!(given.token(), TOKEN);
        let (minted, _scratch) = server(None);
        assert_eq!(minted.token().len(), 32);
        assert!(minted.token().bytes().all(|byte| byte.is_ascii_hexdigit()));
        let (empty, _scratch) = server(Some(""));
        assert_eq!(empty.token().len(), 32, "an empty token is no token");
        assert_ne!(empty.token(), minted.token());
    }

    #[test]
    fn a_weak_token_is_refused_before_anything_listens() {
        let scratch = tempfile::tempdir().expect("scratch");
        let dirs = AppDirs {
            config: scratch.path().join("config"),
            data: scratch.path().join("data"),
        };
        let config = Config {
            json: Some("127.0.0.1:0".parse().expect("an address")),
            token: Some("open sesame".to_owned()),
            ..Config::default()
        };
        let refused = Server::start(config, move |events| Ok(Api::with_dirs(dirs, events)));
        let Err(why) = refused else {
            panic!("a weak token was taken");
        };
        assert!(why.contains("at least"), "{why}");
    }

    #[test]
    fn exposure_is_anything_off_loopback() {
        let exposed = |text: &str| is_exposed(&text.parse().expect("an address"));
        assert!(!exposed("127.0.0.1:7420"));
        assert!(!exposed("[::1]:7420"));
        assert!(exposed("0.0.0.0:7420"));
        assert!(exposed("[::]:7420"));
        assert!(exposed("192.168.1.20:7420"));
    }

    #[test]
    fn a_server_stops_cleanly_with_nobody_connected() {
        let (server, _scratch) = server(None);
        assert!(server.json_addr().is_some());
        assert_eq!(server.connections(), 0);
        server.stop();
    }

    #[test]
    fn a_server_on_every_interface_stops_too() {
        let scratch = tempfile::tempdir().expect("scratch");
        let dirs = AppDirs {
            config: scratch.path().join("config"),
            data: scratch.path().join("data"),
        };
        let config = Config {
            json: Some("0.0.0.0:0".parse().expect("an address")),
            roots: vec![scratch.path().to_path_buf()],
            ..Config::default()
        };
        let server =
            Server::start(config, move |events| Ok(Api::with_dirs(dirs, events))).expect("starts");
        let bound = server.json_addr().expect("listening");
        assert!(is_exposed(&bound));
        assert!(loopback(bound).ip().is_loopback());
        server.stop();
    }

    #[test]
    fn a_server_lists_itself_while_it_runs() {
        let scratch = tempfile::tempdir().expect("scratch");
        let dirs = AppDirs {
            config: scratch.path().join("config"),
            data: scratch.path().join("data"),
        };
        let path = discovery::path_in(&dirs.config);
        let config = Config {
            json: Some("127.0.0.1:0".parse().expect("an address")),
            roots: vec![scratch.path().to_path_buf()],
            discovery: Some(path.clone()),
            ..Config::default()
        };
        let server =
            Server::start(config, move |events| Ok(Api::with_dirs(dirs, events))).expect("starts");
        let listing = discovery::read(&path).expect("reads").expect("listed");
        assert_eq!(Some(listing.address), server.json_addr());
        assert_eq!(listing.token, server.token());
        server.stop_detached();
        assert!(!path.exists(), "unlisted at the stop");
    }

    /// A token changed while the server runs holds from the next caller
    /// on; the caller already in keeps calling, and the listing follows.
    #[test]
    fn a_token_changes_live_and_the_caller_already_in_stays_in() {
        use crate::client::Client;
        use std::time::Duration;

        let scratch = tempfile::tempdir().expect("scratch");
        let dirs = AppDirs {
            config: scratch.path().join("config"),
            data: scratch.path().join("data"),
        };
        let path = discovery::path_in(&dirs.config);
        let config = Config {
            json: Some("127.0.0.1:0".parse().expect("an address")),
            token: Some(TOKEN.to_owned()),
            roots: vec![scratch.path().to_path_buf()],
            discovery: Some(path.clone()),
            ..Config::default()
        };
        let server =
            Server::start(config, move |events| Ok(Api::with_dirs(dirs, events))).expect("starts");
        let address = server.json_addr().expect("listening");
        let patience = Duration::from_secs(5);
        let mut early = Client::connect(address, TOKEN, patience).expect("in");

        assert!(server.set_token(Some("open sesame")).is_err(), "weak");
        assert_eq!(server.token(), TOKEN, "a refused token changes nothing");

        let next = "another test token, longer still 9kR";
        server.set_token(Some(next)).expect("taken");
        assert_eq!(server.token(), next);
        assert!(
            early.call(&concat_api::Request::Version).is_ok(),
            "the caller already in is not hung up"
        );
        assert!(
            Client::connect(address, TOKEN, patience).is_err(),
            "the old token no longer opens the door"
        );
        Client::connect(address, next, patience).expect("the new one does");
        let listing = discovery::read(&path).expect("reads").expect("listed");
        assert_eq!(listing.token, next);

        server.set_token(None).expect("minted");
        assert_eq!(server.token().len(), 32);
        assert_ne!(server.token(), next);
        assert_eq!(server.running_jobs(), 0);
        server.stop();
    }

    #[test]
    fn a_detached_stop_frees_the_address_at_once() {
        let (server, _scratch) = server(None);
        let address = server.json_addr().expect("listening");
        server.stop_detached();
        let again = TcpListener::bind(address);
        assert!(again.is_ok(), "{again:?}");
    }
}
