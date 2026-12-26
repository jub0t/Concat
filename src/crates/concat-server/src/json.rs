// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! JSON-RPC lines on a socket: the stdin transport, for several callers at
//! once.
//!
//! A connection's first line is `{"jsonrpc": "2.0", "id": 1, "method":
//! "auth", "params": {"token": "..."}}`, with the server's token. Anything
//! else first, or the wrong token, is answered with an `unauthorized` error
//! and the connection is closed. `auth` is the transport's word, not the
//! API's: it never reaches the hub. The wire after it is exactly what
//! `concat-cli api` reads and writes; see `concat_api::rpc`.
//!
//! A caller that has not presented its token yet holds as little as it
//! can: one thread and the socket it arrived on, for at most
//! [`AUTH_TIMEOUT`] all told - however slowly it dribbles its line in -
//! and at most [`MAX_PENDING`] of them wait at once. Only a caller that is
//! in takes one of the [`MAX_CONNECTIONS`] seats, gets the handles a stop
//! needs to reach it, and is subscribed to events; all three are given
//! back the moment it hangs up, not when the server stops. An address
//! that keeps presenting wrong tokens waits longer each time (see
//! [`crate::throttle`]). The accept loop backs off when accepting fails -
//! out of file descriptors, say - instead of spinning on the error.
//!
//! Once in, a connection is two threads: one reads lines and answers each
//! through the [`Hub`], one writes whatever is put in the connection's
//! outbox - responses and events alike - so a job's event from another
//! thread never interleaves with a response half-written. The outbox is
//! bounded and a write gives up after [`WRITE_TIMEOUT`], so a caller that
//! stops reading is hung up on rather than holding anything up.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use concat_api::rpc::{Call, Id, Message};
use concat_api::{ApiError, Done, ErrorCode, Reply, Response};
use serde_json::Value;

use crate::throttle::{Peer, Throttle};
use crate::{Connections, Hub, Key, Subscriber, token};

/// The longest line a caller may send once it is in: a document-sized
/// edit fits, a buffer grown to whatever arrives does not.
pub const MAX_LINE: usize = 4 * 1024 * 1024;
/// The longest first line: the `auth` call is a few dozen bytes.
pub const MAX_AUTH_LINE: usize = 4 * 1024;
/// How long a caller has, in all, to present its token before the
/// connection is closed.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
/// How many callers may be in at once; the next to present its token is
/// refused with `busy` and closed.
pub const MAX_CONNECTIONS: usize = 64;
/// How many connections may be waiting to present their token at once;
/// one more is refused with `busy` as it arrives.
pub const MAX_PENDING: usize = 32;
/// How long one write to a caller may take before the caller is taken to
/// have stopped reading and is hung up on.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// How many lines may wait for a caller that is not reading them before
/// the connection is closed rather than the queue grown.
const OUTBOX_LINES: usize = 256;
/// The accept loop's first and longest pause after a failed accept.
const BACKOFF_FIRST: Duration = Duration::from_millis(10);
const BACKOFF_LONGEST: Duration = Duration::from_secs(1);

/// What the JSON transport needs of a stream: TCP and a Unix socket alike.
pub(crate) trait Socket: Read + Write + Send + Sized + 'static {
    fn duplicate(&self) -> std::io::Result<Self>;
    fn hang_up(&self);
    fn read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()>;
    fn write_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()>;
    fn peer(&self) -> Peer;
}

impl Socket for TcpStream {
    fn duplicate(&self) -> std::io::Result<Self> {
        self.try_clone()
    }
    fn hang_up(&self) {
        let _ = self.shutdown(Shutdown::Both);
        #[cfg(windows)]
        call_off_reads(self);
    }
    fn read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.set_read_timeout(timeout)
    }
    fn write_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.set_write_timeout(timeout)
    }
    fn peer(&self) -> Peer {
        self.peer_addr()
            .map(|address| Peer::Ip(address.ip()))
            .unwrap_or(Peer::Local)
    }
}

/// Ends a read already waiting on `stream`. On Windows a shutdown refuses
/// the reads that come after it and leaves the one under way waiting for
/// the other end, so a caller that kept its side open kept its thread, its
/// seat and its place among the subscribers for as long as it liked. The
/// read called off comes back as interrupted, is tried again, and is then
/// refused by the shutdown before it.
#[cfg(windows)]
fn call_off_reads(stream: &TcpStream) {
    use std::os::windows::io::AsRawSocket;
    let handle = stream.as_raw_socket() as windows_sys::Win32::Foundation::HANDLE;
    // SAFETY: the handle is `stream`'s own, open for as long as it is
    // borrowed, and a null overlapped names every request on it.
    unsafe {
        windows_sys::Win32::System::IO::CancelIoEx(handle, std::ptr::null());
    }
}

#[cfg(unix)]
impl Socket for std::os::unix::net::UnixStream {
    fn duplicate(&self) -> std::io::Result<Self> {
        self.try_clone()
    }
    fn hang_up(&self) {
        let _ = self.shutdown(Shutdown::Both);
    }
    fn read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.set_read_timeout(timeout)
    }
    fn write_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.set_write_timeout(timeout)
    }
    fn peer(&self) -> Peer {
        Peer::Local
    }
}

/// What every connection of one server shares.
#[derive(Clone)]
pub(crate) struct Door {
    pub(crate) hub: Hub,
    /// Read at each handshake, so a token changed while the server runs
    /// holds from the next caller on.
    pub(crate) token: Key,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) connections: Connections,
    pub(crate) seats: Arc<AtomicUsize>,
    pub(crate) pending: Arc<AtomicUsize>,
    pub(crate) throttle: Arc<Throttle>,
    pub(crate) next_id: Arc<AtomicU64>,
}

/// One of a counted number of places, given back when dropped.
struct Place(Arc<AtomicUsize>);

impl Place {
    fn take(count: &Arc<AtomicUsize>, cap: usize) -> Option<Place> {
        let mut taken = count.load(Ordering::SeqCst);
        loop {
            if taken >= cap {
                return None;
            }
            match count.compare_exchange(taken, taken + 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return Some(Place(Arc::clone(count))),
                Err(now) => taken = now,
            }
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A connection's entry in the server's registry of ways to close it,
/// taken out when the connection ends.
struct Registered {
    connections: Connections,
    id: u64,
}

impl Drop for Registered {
    fn drop(&mut self) {
        if let Ok(mut connections) = self.connections.lock() {
            connections.remove(&self.id);
        }
    }
}

/// Writes one refusal and lets the socket go. Best effort: the line is
/// small enough for the socket's buffer, and the write may not wait.
fn refuse(mut stream: impl Socket, id: Option<Id>, code: ErrorCode, why: String) {
    let _ = stream.write_timeout(Some(Duration::from_millis(500)));
    let line = Message::Reply {
        id,
        response: Response::Error(ApiError::new(code, why)),
    }
    .to_json();
    let _ = writeln!(stream, "{line}");
    let _ = stream.flush();
    stream.hang_up();
}

/// Accepts JSON-RPC connections on `listener` until `stop` is set.
pub(crate) fn serve_tcp(listener: TcpListener, door: Door) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("concat json accept".to_owned())
        .spawn(move || accept_loop(|| listener.accept().map(|(stream, _)| stream), door))
}

/// Accepts JSON-RPC connections on a Unix socket until `stop` is set.
#[cfg(unix)]
pub(crate) fn serve_unix(
    listener: std::os::unix::net::UnixListener,
    door: Door,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("concat socket accept".to_owned())
        .spawn(move || accept_loop(|| listener.accept().map(|(stream, _)| stream), door))
}

/// Takes connections until the server stops. A failed accept - the
/// process out of descriptors, the peer gone before it was taken - is
/// waited out, longer each time it repeats, so the loop never spins.
fn accept_loop<S: Socket>(mut accept: impl FnMut() -> std::io::Result<S>, door: Door) {
    let mut backoff = Duration::ZERO;
    loop {
        let accepted = accept();
        if door.stop.load(Ordering::SeqCst) {
            break;
        }
        match accepted {
            Ok(stream) => {
                backoff = Duration::ZERO;
                admit(stream, &door);
            }
            Err(_) => {
                backoff = (backoff * 2).clamp(BACKOFF_FIRST, BACKOFF_LONGEST);
                std::thread::sleep(backoff);
            }
        }
    }
}

/// Lets one connection wait for its token, if it may.
fn admit<S: Socket>(stream: S, door: &Door) {
    let peer = stream.peer();
    if let Some(wait) = door.throttle.wait(peer) {
        refuse(
            stream,
            None,
            ErrorCode::Unauthorized,
            format!(
                "too many wrong tokens from this address: try again in {} s",
                wait.as_secs().max(1)
            ),
        );
        return;
    }
    let Some(pending) = Place::take(&door.pending, MAX_PENDING) else {
        refuse(
            stream,
            None,
            ErrorCode::Busy,
            format!("{MAX_PENDING} connections are waiting to present a token already"),
        );
        return;
    };
    let id = door.next_id.fetch_add(1, Ordering::SeqCst);
    let door = door.clone();
    // A thread that could not be started drops the stream with the
    // closure, which closes it.
    let _ = std::thread::Builder::new()
        .name(format!("concat json {id}"))
        .spawn(move || connection(stream, door, id, peer, pending));
}

/// One caller, start to end: the handshake, then a call per line.
fn connection<S: Socket>(mut stream: S, door: Door, id: u64, peer: Peer, pending: Place) {
    let deadline = Instant::now() + AUTH_TIMEOUT;
    let Some((first, rest)) = first_line(&mut stream, deadline) else {
        // Silent, too slow, too long, or gone: the socket closes as it
        // drops, and nothing else was ever held for it.
        return;
    };
    let (call, outcome) = handshake(&first, &crate::current(&door.token));
    if let Err(error) = outcome {
        door.throttle.failed(peer);
        refuse(stream, call, error.code, error.message);
        return;
    }
    door.throttle.succeeded(peer);
    drop(pending);
    let Some(_seat) = Place::take(&door.seats, MAX_CONNECTIONS) else {
        refuse(
            stream,
            call,
            ErrorCode::Busy,
            format!("{MAX_CONNECTIONS} callers are connected already"),
        );
        return;
    };
    if door.stop.load(Ordering::SeqCst) {
        return;
    }
    // In: the handles the rest needs. A stop reaches the reader through
    // the registry; the writer has its own handle, and its own timeout.
    let (Ok(writer), Ok(closer)) = (stream.duplicate(), stream.duplicate()) else {
        return;
    };
    // The handshake's deadline is over: a caller in may stay quiet as long
    // as it likes. One that stops taking its lines may not.
    if stream.read_timeout(None).is_err() || writer.write_timeout(Some(WRITE_TIMEOUT)).is_err() {
        return;
    }
    let Some(outbox) = Outbox::start(writer, id) else {
        return;
    };
    let _registered = match door.connections.lock() {
        Ok(mut connections) => {
            let caller = Caller {
                outbox: outbox.clone(),
                hang_up: Box::new(move || closer.hang_up()),
            };
            // A stop that took everyone already would never come back for
            // a caller let in after it, so it goes as one a moment earlier
            // does when it finds the stop flag set: no reply, closed.
            if let Err(turned_away) = connections.enter(id, caller) {
                (turned_away.hang_up)();
                return;
            }
            Registered {
                connections: Arc::clone(&door.connections),
                id,
            }
        }
        Err(_) => return,
    };
    outbox.send(Message::Reply {
        id: call,
        response: Response::Result(Reply::Done(Done {})),
    });

    // Events reach this caller from here on: the outbox is shared with the
    // hub's fan-out, which drops it once a send fails.
    let events = outbox.clone();
    let subscriber: Subscriber = Arc::new(move |event| events.send(Message::Event(event.clone())));
    door.hub.subscribe(Arc::clone(&subscriber));

    let mut reader = BufReader::new(std::io::Cursor::new(rest).chain(stream));
    while let Some(line) = read_line(&mut reader, MAX_LINE) {
        if line.trim().is_empty() {
            continue;
        }
        let (id, response) = match Call::parse(&line) {
            Ok(call) => (call.id, door.hub.call_from(Some(id), call.request)),
            Err((id, error)) => (id, Response::Error(error)),
        };
        if !outbox.send(Message::Reply { id, response }) {
            break;
        }
    }
    door.hub.unsubscribe(&subscriber);
    door.hub.caller_gone(id);
    outbox.close();
    // The caller sees EOF even where its own end is still open.
    reader.into_inner().into_inner().1.hang_up();
}

/// The first line that is not blank, read before `deadline` - a deadline
/// for the whole line, not for each read, so a caller cannot keep a
/// handshake open by sending a byte at a time. The bytes that arrived
/// after the line come back with it, for the reader that follows.
fn first_line<S: Socket>(stream: &mut S, deadline: Instant) -> Option<(String, Vec<u8>)> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        while let Some(end) = buffer.iter().position(|&byte| byte == b'\n') {
            let rest = buffer.split_off(end + 1);
            let line = String::from_utf8(std::mem::take(&mut buffer)).ok()?;
            let line = line.trim_end_matches(['\r', '\n']);
            if !line.trim().is_empty() {
                return Some((line.to_owned(), rest));
            }
            buffer = rest;
        }
        if buffer.len() > MAX_AUTH_LINE {
            return None;
        }
        let left = deadline.checked_duration_since(Instant::now())?;
        if left.is_zero() {
            return None;
        }
        stream.read_timeout(Some(left)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// One line of at most `cap` bytes, its newline taken off. `None` at the
/// end of the stream, on a read error, and for a line over the cap, which
/// ends the connection: the buffer grows to the cap and no further,
/// whatever the caller sends.
fn read_line(reader: &mut impl BufRead, cap: usize) -> Option<String> {
    let mut line = String::new();
    match std::io::Read::take(&mut *reader, cap as u64 + 1).read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) if line.len() > cap && !line.ends_with('\n') => None,
        Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_owned()),
    }
}

/// Reads the first line as the `auth` call and checks its token, in
/// constant time.
fn handshake(line: &str, token: &str) -> (Option<Id>, Result<(), ApiError>) {
    let refuse = |id: Option<Id>, why: &str| {
        (
            id,
            Err(ApiError::new(ErrorCode::Unauthorized, why.to_owned())),
        )
    };
    let Ok(Value::Object(mut object)) = serde_json::from_str::<Value>(line) else {
        return refuse(None, "the first line is the auth call");
    };
    let id = object.remove("id");
    if object.get("method").and_then(Value::as_str) != Some("auth") {
        return refuse(id, "the first line is the auth call");
    }
    let presented = object
        .get("params")
        .and_then(|params| params.get("token"))
        .or_else(|| object.get("token"))
        .and_then(Value::as_str);
    if token::matches(presented.unwrap_or_default().as_bytes(), token.as_bytes()) {
        (id, Ok(()))
    } else {
        refuse(id, "wrong token")
    }
}

/// The connection's one writer: a queue and the thread that drains it.
#[derive(Clone)]
struct Outbox {
    queue: Arc<Mutex<Option<SyncSender<Message>>>>,
    writer: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl Outbox {
    /// `None` when no thread could be started for it.
    fn start<S: Socket>(mut writer: S, id: u64) -> Option<Outbox> {
        // Bounded: a caller that stops reading is hung up on at the cap,
        // not kept in memory line by line.
        let (queue, messages) = mpsc::sync_channel::<Message>(OUTBOX_LINES);
        let thread = std::thread::Builder::new()
            .name(format!("concat json {id} out"))
            .spawn(move || {
                for message in messages {
                    if writeln!(writer, "{}", message.to_json()).is_err() || writer.flush().is_err()
                    {
                        // Gone, or stalled past the write timeout: hang up
                        // so the reader ends too, and drop the queue so
                        // every later send says the caller is gone.
                        writer.hang_up();
                        break;
                    }
                }
            })
            .ok()?;
        Some(Outbox {
            queue: Arc::new(Mutex::new(Some(queue))),
            writer: Arc::new(Mutex::new(Some(thread))),
        })
    }

    /// Queues one line. False once the caller is gone.
    fn send(&self, message: Message) -> bool {
        match self.queue.lock() {
            Ok(queue) => queue
                .as_ref()
                .is_some_and(|queue| queue.try_send(message).is_ok()),
            Err(_) => false,
        }
    }

    /// Ends the queue and waits for the writer to finish what is left, so
    /// the last reply is on the wire when this returns - or the write
    /// timeout has given up on it.
    fn close(&self) {
        self.end();
        let thread = self.writer.lock().ok().and_then(|mut writer| writer.take());
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    /// Ends the queue: nothing more is taken, and the writer stops once it
    /// has written what is already in it.
    fn end(&self) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.take();
        }
    }

    /// Whether the writer has stopped: the queue written out after
    /// [`Outbox::end`], or the caller given up on.
    fn written(&self) -> bool {
        self.writer
            .lock()
            .map(|writer| writer.as_ref().is_none_or(JoinHandle::is_finished))
            .unwrap_or(true)
    }
}

/// What a stop needs of a caller who is in: its outbox, to let out what
/// is queued for it, and a way to hang up on it from another thread.
pub(crate) struct Caller {
    outbox: Outbox,
    hang_up: Box<dyn Fn() + Send>,
}

/// How often a stop looks whether the callers' writers are done.
const DRAIN_LOOK: Duration = Duration::from_millis(2);

/// Hangs up on `callers`, all of them together. With `drain` each is first
/// let have what is queued for it: every queue ended at once, so nothing
/// new joins it, then every writer waited for against the one moment, so
/// a stop with many callers that stopped reading waits no longer than a
/// stop with one. Past it, or without `drain`, the sockets are shut on
/// whatever was still queued. Either way the caller reads the end of the
/// stream, and its own reader then ends and takes it out. Whether every
/// queue was written out.
pub(crate) fn hang_up(callers: Vec<Caller>, drain: Option<Instant>) -> bool {
    let mut written = true;
    if let Some(until) = drain {
        for caller in &callers {
            caller.outbox.end();
        }
        while !callers.iter().all(|caller| caller.outbox.written()) {
            if Instant::now() >= until {
                written = false;
                break;
            }
            std::thread::sleep(DRAIN_LOOK);
        }
    }
    for caller in &callers {
        // A writer still blocked on a caller that stopped reading fails
        // its write here and ends.
        (caller.hang_up)();
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{TOKEN, eventually, server, server_and_sink};
    use crate::throttle::FREE_FAILURES;

    /// A client on `server`: a line in, a line out.
    struct Client {
        reader: BufReader<TcpStream>,
        writer: TcpStream,
    }

    impl Client {
        /// A connection with the server's token presented, ready to call.
        fn connect(server: &crate::Server) -> Client {
            let mut client = Client::reach(server);
            let welcomed = client.auth(&server.token());
            assert_eq!(welcomed["result"], serde_json::json!({}), "{welcomed}");
            client
        }

        /// A connection with nothing said yet.
        fn reach(server: &crate::Server) -> Client {
            let stream =
                TcpStream::connect(server.json_addr().expect("listening")).expect("connects");
            stream
                .set_read_timeout(Some(Duration::from_secs(30)))
                .expect("a timeout");
            Client {
                reader: BufReader::new(stream.try_clone().expect("clone")),
                writer: stream,
            }
        }

        fn auth(&mut self, token: &str) -> Value {
            self.ask(
                &serde_json::json!({
                    "jsonrpc": "2.0", "id": 0, "method": "auth", "params": { "token": token },
                })
                .to_string(),
            )
        }

        fn ask(&mut self, line: &str) -> Value {
            writeln!(self.writer, "{line}").expect("writes");
            self.read()
        }

        fn read(&mut self) -> Value {
            let mut reply = String::new();
            self.reader.read_line(&mut reply).expect("reads");
            serde_json::from_str(&reply).unwrap_or_else(|_| panic!("a JSON line: {reply:?}"))
        }

        /// Whether the server has hung up: EOF, or a reset.
        fn closed(&mut self) -> bool {
            let mut after = String::new();
            matches!(self.reader.read_line(&mut after), Ok(0) | Err(_))
        }

        /// Sends `call` and reads up to the reply that carries its id,
        /// past any event a job sent first.
        fn call(&mut self, call: &Value) -> Value {
            writeln!(self.writer, "{call}").expect("writes");
            loop {
                let line = self.read();
                if line.get("id") == call.get("id") {
                    return line;
                }
            }
        }

        /// Every line still to come, up to the end of the stream.
        fn rest(&mut self) -> Vec<Value> {
            let mut lines = Vec::new();
            loop {
                let mut line = String::new();
                match self.reader.read_line(&mut line) {
                    Ok(0) => return lines,
                    Ok(_) => lines.push(
                        serde_json::from_str(&line)
                            .unwrap_or_else(|_| panic!("a JSON line: {line:?}")),
                    ),
                    Err(error) => panic!("no end of the stream: {error}"),
                }
            }
        }
    }

    /// A project of one long title in `scratch`, through `client`, and an
    /// export of it under way: its job, once its first frame is reported.
    fn exporting(client: &mut Client, scratch: &std::path::Path) -> String {
        let location = scratch.to_string_lossy().into_owned();
        let created = client.call(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "project.create",
            "params": {
                "location": location, "name": "Long",
                "video": { "width": 320, "height": 180, "rateNum": 30, "rateDen": 1 },
            },
        }));
        assert!(created["result"]["project"].is_object(), "{created}");
        let path = scratch.join("Long").to_string_lossy().into_owned();
        let titled = client.call(&serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "edit.apply",
            "params": {
                "path": path,
                "command": {
                    "op": "addTextClip", "start": 0.0, "duration": 600.0, "above": true,
                    "style": { "content": "Long", "background": "#202020ff" },
                },
            },
        }));
        assert!(titled.get("result").is_some(), "{titled}");
        let output = scratch.join("long.mp4").to_string_lossy().into_owned();
        let started = client.call(&serde_json::json!({
            "jsonrpc": "2.0", "id": 3, "method": "export.run",
            "params": { "path": path, "output": output, "preset": "ultrafast" },
        }));
        let job = started["result"]["job"]
            .as_str()
            .unwrap_or_else(|| panic!("a job: {started}"))
            .to_owned();
        loop {
            let event = client.read();
            assert_ne!(event["method"], "export.failed", "{event}");
            assert_ne!(event["method"], "export.done", "too short: {event}");
            if event["method"] == "export.progress" && event["params"]["job"] == job.as_str() {
                return job;
            }
        }
    }

    /// Whether `lines` hold `job`'s end as cancelled, and nothing after it
    /// for that job.
    fn ends_cancelled(lines: &[Value], job: &str) -> bool {
        let last = lines.iter().rev().find(|line| line["params"]["job"] == job);
        last.is_some_and(|line| {
            line["method"] == "export.failed" && line["params"]["error"]["code"] == "cancelled"
        })
    }

    /// The names in `folder` that are an export's half-written files.
    fn temporaries(folder: &std::path::Path) -> Vec<String> {
        std::fs::read_dir(folder)
            .expect("a folder")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".concat-"))
            .collect()
    }

    #[test]
    fn a_line_over_the_cap_ends_the_connection() {
        let (server, _scratch) = server(None);
        let mut client = Client::connect(&server);
        let long = "a".repeat(MAX_LINE + 2);
        // The write may fail part way once the server hangs up; that is
        // the point.
        let _ = writeln!(client.writer, "{long}");
        assert!(client.closed(), "closed without an answer");
        server.stop();
    }

    #[test]
    fn a_full_house_refuses_the_next_caller() {
        let (server, _scratch) = server(None);
        let seated: Vec<Client> = (0..MAX_CONNECTIONS)
            .map(|_| Client::connect(&server))
            .collect();
        assert_eq!(server.connections(), MAX_CONNECTIONS);
        let mut late = Client::reach(&server);
        let refused = late.auth(&server.token());
        assert_eq!(refused["error"]["data"]["code"], "busy", "{refused}");
        assert!(late.closed());
        drop(seated);
        // A seat given back is taken again.
        assert!(
            eventually(|| server.connections() == 0),
            "the seats come back"
        );
        let _back = Client::connect(&server);
        server.stop();
    }

    #[test]
    fn a_silent_connection_is_dropped_at_the_deadline_and_holds_no_seat() {
        let (server, _scratch) = server(None);
        let started = Instant::now();
        let mut silent = Client::reach(&server);
        // Waiting callers are not seated callers.
        let mut talker = Client::connect(&server);
        assert_eq!(server.connections(), 1);
        assert!(silent.closed(), "hung up on");
        let waited = started.elapsed();
        assert!(
            waited >= AUTH_TIMEOUT - Duration::from_millis(100)
                && waited < AUTH_TIMEOUT + Duration::from_secs(3),
            "after {waited:?}"
        );
        let reply = talker.ask(r#"{"jsonrpc":"2.0","id":1,"method":"version"}"#);
        assert_eq!(reply["id"], 1);
        server.stop();
    }

    #[test]
    fn a_dribbled_token_does_not_stretch_the_deadline() {
        let (server, _scratch) = server(None);
        let mut slow = Client::reach(&server);
        let started = Instant::now();
        // A byte every half second resets a per-read timeout forever; the
        // deadline is for the whole line.
        let mut hung_up = false;
        while started.elapsed() < AUTH_TIMEOUT + Duration::from_secs(3) {
            if slow.writer.write_all(b" ").is_err() {
                hung_up = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        assert!(hung_up || slow.closed(), "still open after the deadline");
        assert!(started.elapsed() < AUTH_TIMEOUT + Duration::from_secs(3));
        server.stop();
    }

    #[test]
    fn waiting_connections_are_capped_and_a_closed_one_leaves_nothing_behind() {
        let (server, _scratch) = server(None);
        let waiting: Vec<Client> = (0..MAX_PENDING).map(|_| Client::reach(&server)).collect();
        assert!(eventually(|| server.pending() == MAX_PENDING));
        let mut over = Client::reach(&server);
        let refused = over.read();
        assert_eq!(refused["error"]["data"]["code"], "busy", "{refused}");
        drop(waiting);
        // Each waiting thread sees its caller go and gives its place back.
        assert!(eventually(|| server.pending() == 0), "{}", server.pending());
        // In and out again: nothing stays registered for a stop to find.
        for _ in 0..8 {
            let client = Client::connect(&server);
            drop(client);
        }
        assert!(eventually(
            || server.registered() == 0 && server.connections() == 0
        ));
        assert_eq!(server.hub().subscribers(), 0, "nobody left subscribed");
        server.stop();
    }

    #[test]
    fn wrong_tokens_are_throttled_and_the_right_one_clears_it() {
        let (server, _scratch) = server(None);
        for _ in 0..=FREE_FAILURES {
            let mut wrong = Client::reach(&server);
            let refused = wrong.auth("not the token at all, no");
            assert_eq!(refused["error"]["data"]["code"], "unauthorized");
            assert_eq!(refused["error"]["message"], "wrong token");
        }
        // Now even the right token waits: the refusal comes as the
        // connection is taken, before a token is read.
        let mut early = Client::reach(&server);
        let refused = early.read();
        assert_eq!(refused["error"]["data"]["code"], "unauthorized");
        assert!(
            refused["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("try again")),
            "{refused}"
        );
        std::thread::sleep(crate::throttle::FIRST_WAIT + Duration::from_millis(100));
        let mut right = Client::connect(&server);
        let reply = right.ask(r#"{"jsonrpc":"2.0","id":2,"method":"version"}"#);
        assert_eq!(reply["id"], 2);
        // A clean slate: one more wrong token is forgiven again.
        let mut slip = Client::reach(&server);
        assert_eq!(
            slip.auth("still not it, sorry")["error"]["message"],
            "wrong token"
        );
        let _ = Client::connect(&server);
        server.stop();
    }

    #[test]
    fn a_call_over_tcp_is_answered_with_its_id() {
        let (server, _scratch) = server(None);
        let mut client = Client::connect(&server);
        let reply = client.ask(r#"{"jsonrpc":"2.0","id":41,"method":"version"}"#);
        assert_eq!(reply["id"], 41);
        assert_eq!(reply["result"]["apiVersion"], concat_api::API_VERSION);
        assert_eq!(
            reply["result"]["capabilities"],
            serde_json::json!(["events", "captions", "models", "speech", "json-rpc"]),
            "the transport listening is named"
        );
        let refused = client
            .ask(r#"{"jsonrpc":"2.0","id":42,"method":"project.get","params":{"path":"/none"}}"#);
        assert_eq!(refused["error"]["data"]["code"], "notOpen");
        server.stop();
    }

    #[test]
    fn the_auth_line_and_the_first_call_may_arrive_together() {
        let (server, _scratch) = server(None);
        let mut client = Client::reach(&server);
        write!(
            client.writer,
            "\n{}\n{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"version\"}}\n",
            serde_json::json!({
                "jsonrpc": "2.0", "id": 0, "method": "auth", "params": { "token": server.token() },
            }),
        )
        .expect("writes");
        assert_eq!(client.read()["result"], serde_json::json!({}));
        assert_eq!(client.read()["id"], 1);
        server.stop();
    }

    #[test]
    fn two_callers_share_one_api() {
        let (server, scratch) = server(None);
        // Built as JSON rather than pasted into it: a Windows path's
        // backslashes are escapes in a JSON string.
        let location = scratch.path().to_string_lossy().into_owned();
        let shared = scratch.path().join("Shared").to_string_lossy().into_owned();
        let mut first = Client::connect(&server);
        let mut second = Client::connect(&server);
        let created = first.ask(
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "project.create",
                "params": { "location": location, "name": "Shared" },
            })
            .to_string(),
        );
        assert!(created["result"]["project"].is_object(), "{created}");
        let seen = second.ask(
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "project.get",
                "params": { "path": shared },
            })
            .to_string(),
        );
        assert!(seen["result"]["project"].is_object(), "{seen}");
        assert_eq!(server.connections(), 2);
        server.stop();
    }

    #[test]
    fn a_token_is_presented_first_or_the_connection_ends() {
        let (server, _scratch) = server(Some(TOKEN));
        let mut silent = Client::reach(&server);
        let refused = silent.ask(r#"{"jsonrpc":"2.0","id":1,"method":"version"}"#);
        assert_eq!(refused["error"]["data"]["code"], "unauthorized");
        assert_eq!(refused["id"], 1, "the refusal names the call");
        assert!(silent.closed());

        let mut wrong = Client::reach(&server);
        let refused = wrong.auth(&TOKEN[1..]);
        assert_eq!(refused["error"]["data"]["code"], "unauthorized");
        assert!(wrong.closed());

        let mut right = Client::reach(&server);
        assert_eq!(right.auth(TOKEN)["result"], serde_json::json!({}));
        let reply = right.ask(r#"{"jsonrpc":"2.0","id":2,"method":"version"}"#);
        assert_eq!(reply["id"], 2);
        assert_eq!(server.connections(), 1);
        server.stop();
    }

    #[test]
    fn a_minted_token_is_required_on_loopback_too() {
        let (server, _scratch) = server(None);
        let mut silent = Client::reach(&server);
        let refused = silent.ask(r#"{"jsonrpc":"2.0","id":1,"method":"version"}"#);
        assert_eq!(refused["error"]["data"]["code"], "unauthorized");

        let mut right = Client::connect(&server);
        let reply = right.ask(r#"{"jsonrpc":"2.0","id":2,"method":"version"}"#);
        assert_eq!(reply["result"]["apiVersion"], concat_api::API_VERSION);
        server.stop();
    }

    #[test]
    fn a_stop_reaches_connected_callers() {
        let (server, _scratch) = server(None);
        let mut client = Client::connect(&server);
        server.stop();
        assert!(client.closed());
    }

    #[test]
    fn what_was_queued_for_a_caller_goes_out_before_a_stop_hangs_up() {
        let (server, events, _scratch) = server_and_sink();
        let mut client = Client::connect(&server);
        assert!(eventually(|| server.hub().subscribers() == 1));
        // Fewer than the outbox holds, raised while the caller reads
        // nothing.
        for frame in 0..200 {
            events(concat_api::Event::ExportProgress {
                job: "j1".to_owned(),
                path: "/p".to_owned(),
                frame,
                total: 200,
                stage: "rendering".to_owned(),
            });
        }
        server.stop();
        let lines = client.rest();
        assert_eq!(lines.len(), 200, "every one, then the end");
        for (frame, line) in lines.iter().enumerate() {
            assert_eq!(line["method"], "export.progress", "{line}");
            assert_eq!(line["params"]["frame"], frame, "in order");
        }
    }

    #[test]
    fn a_stop_cancels_an_export_and_its_caller_hears_so_before_the_end() {
        let (server, scratch) = server(None);
        let mut client = Client::connect(&server);
        let job = exporting(&mut client, scratch.path());
        server.stop();
        let lines = client.rest();
        assert!(ends_cancelled(&lines, &job), "{lines:?}");
        assert_eq!(temporaries(scratch.path()), Vec::<String>::new());
    }

    #[test]
    fn a_detached_stop_returns_at_once_and_its_caller_still_hears_the_export_end() {
        let (server, scratch) = server(None);
        let address = server.json_addr().expect("listening");
        let mut client = Client::connect(&server);
        let job = exporting(&mut client, scratch.path());
        let started = Instant::now();
        server.stop_detached();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(2), "{took:?}");
        // Free while the caller is still connected, waiting on its job.
        let again = TcpListener::bind(address);
        assert!(again.is_ok(), "{again:?}");
        drop(again);
        let lines = client.rest();
        assert!(ends_cancelled(&lines, &job), "{lines:?}");
        assert_eq!(temporaries(scratch.path()), Vec::<String>::new());
    }

    #[test]
    fn after_a_stop_the_address_is_free_and_nobody_is_in() {
        let (server, _scratch) = server(None);
        let address = server.json_addr().expect("listening");
        let hub = server.hub().clone();
        let roster = Arc::clone(&server.connections);
        let mut callers: Vec<Client> = (0..3).map(|_| Client::connect(&server)).collect();
        assert!(eventually(|| hub.subscribers() == 3));
        server.stop();
        assert!(TcpListener::bind(address).is_ok(), "the address is free");
        assert_eq!(roster.lock().expect("the roster").len(), 0, "nobody in");
        for caller in &mut callers {
            assert!(caller.closed());
        }
        assert!(eventually(|| hub.subscribers() == 0), "nobody subscribed");
    }

    #[test]
    fn a_call_after_the_queue_has_ended_is_answered_not_dropped() {
        let (mut server, _scratch) = server(None);
        let mut client = Client::connect(&server);
        // The first half of every stop: the queue ends, the caller stays.
        server.close_doors();
        let reply = client.ask(r#"{"jsonrpc":"2.0","id":5,"method":"version"}"#);
        assert_eq!(reply["id"], 5);
        assert_eq!(reply["error"]["data"]["code"], "failed", "{reply}");
        assert_eq!(reply["error"]["message"], "the server is shutting down");
        server.stop();
        assert!(client.closed());
    }

    #[test]
    fn a_stop_with_a_patience_gives_up_on_a_job_that_will_not_end() {
        let (mut server, _scratch) = server(None);
        let mut client = Client::connect(&server);
        // In the API thread's place, one waiting on a job that ignores its
        // cancel.
        let (release, held) = mpsc::channel::<()>();
        let stuck = std::thread::spawn(move || {
            let _ = held.recv();
        });
        let api = server.dispatcher.replace(stuck).expect("the API's thread");
        let patience = Duration::from_millis(500);
        let started = Instant::now();
        assert!(!server.stop_within(patience), "says it did not all end");
        let took = started.elapsed();
        assert!(
            took >= patience && took < patience + Duration::from_secs(2),
            "{took:?}"
        );
        assert!(client.closed(), "hung up on all the same");
        drop(release);
        // The real one ended when its queue did.
        let _ = api.join();
    }

    #[test]
    fn a_stop_within_a_patience_says_when_everything_ended() {
        let (server, _scratch) = server(None);
        let mut client = Client::connect(&server);
        assert!(server.stop_within(Duration::from_secs(10)));
        assert!(client.closed());
    }

    /// A caller that has stopped reading, with a write timeout longer than
    /// any test: a write waits until the socket is hung up on.
    #[derive(Clone, Default)]
    struct Stalled(Arc<(Mutex<bool>, std::sync::Condvar)>);

    impl Read for Stalled {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Ok(0)
        }
    }

    impl Write for Stalled {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            let (gone, wake) = &*self.0;
            let mut gone = gone.lock().expect("unpoisoned");
            while !*gone {
                gone = wake.wait(gone).expect("unpoisoned");
            }
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Socket for Stalled {
        fn duplicate(&self) -> std::io::Result<Self> {
            Ok(self.clone())
        }
        fn hang_up(&self) {
            let (gone, wake) = &*self.0;
            *gone.lock().expect("unpoisoned") = true;
            wake.notify_all();
        }
        fn read_timeout(&self, _: Option<Duration>) -> std::io::Result<()> {
            Ok(())
        }
        fn write_timeout(&self, _: Option<Duration>) -> std::io::Result<()> {
            Ok(())
        }
        fn peer(&self) -> Peer {
            Peer::Local
        }
    }

    #[test]
    fn callers_that_stopped_reading_are_waited_for_together_not_in_turn() {
        let sockets: Vec<Stalled> = (0..3).map(|_| Stalled::default()).collect();
        let callers: Vec<Caller> = sockets
            .iter()
            .zip(1..)
            .map(|(socket, id)| {
                let outbox = Outbox::start(socket.clone(), id).expect("a writer");
                assert!(outbox.send(Message::Reply {
                    id: None,
                    response: Response::Result(Reply::Done(Done {})),
                }));
                let closer = socket.clone();
                Caller {
                    outbox,
                    hang_up: Box::new(move || closer.hang_up()),
                }
            })
            .collect();
        let outboxes: Vec<Outbox> = callers.iter().map(|caller| caller.outbox.clone()).collect();
        let patience = Duration::from_millis(400);
        let started = Instant::now();
        assert!(!hang_up(callers, Some(started + patience)), "none written");
        let took = started.elapsed();
        assert!(
            took >= patience && took < patience * 2,
            "one patience for all three, not one each: {took:?}"
        );
        // Hung up on, each writer's write fails and the writer ends.
        assert!(eventually(|| outboxes.iter().all(Outbox::written)));
    }

    /// Callers still presenting their token, or just let in, when a stop
    /// comes: none is left connected to a server that has gone.
    #[test]
    fn nobody_is_left_connected_when_a_stop_meets_callers_coming_in() {
        for round in 0..8 {
            let (server, _scratch) = server(None);
            let address = server.json_addr().expect("listening");
            let token = server.token();
            let comers: Vec<JoinHandle<bool>> = (0..8)
                .map(|_| {
                    let token = token.clone();
                    std::thread::spawn(move || {
                        let Ok(mut stream) = TcpStream::connect(address) else {
                            return true;
                        };
                        let auth = serde_json::json!({
                            "jsonrpc": "2.0", "id": 0, "method": "auth",
                            "params": { "token": token },
                        });
                        let _ = writeln!(stream, "{auth}");
                        // Refused on a socket already reset: ended.
                        if stream
                            .set_read_timeout(Some(Duration::from_secs(5)))
                            .is_err()
                        {
                            return true;
                        }
                        let mut reader = BufReader::new(stream);
                        loop {
                            let mut line = String::new();
                            match reader.read_line(&mut line) {
                                Ok(0) => return true,
                                Ok(_) => {}
                                Err(error) => {
                                    return !matches!(
                                        error.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    );
                                }
                            }
                        }
                    })
                })
                .collect();
            std::thread::sleep(Duration::from_millis(round));
            server.stop();
            for comer in comers {
                assert!(comer.join().expect("a comer"), "one left connected");
            }
        }
    }
}
