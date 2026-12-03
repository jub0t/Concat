// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The one API, and the queue every caller stands in.
//!
//! [`Api`] is not thread-safe, and this is where that is honoured: it
//! lives on one thread, made there and dropped there, and a [`Hub::call`]
//! from any other thread is a message to it and a wait for the answer. A
//! transport thread blocks in `call` for as long as the method takes,
//! which is what it would do anyway; the long ones are jobs and return at
//! once.
//!
//! Events leave the other way. The API's sink is a fan-out over every
//! [`Subscriber`] a transport registered, called on the job's thread; a
//! subscriber that can no longer deliver says so by returning false and is
//! forgotten.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use concat_api::{Api, ApiError, ErrorCode, Event, EventSink, Request, Response, Stopper};

/// A way to hand an event to one caller. Returns false once the caller is
/// gone, after which it is dropped.
pub type Subscriber = Arc<dyn Fn(&Event) -> bool + Send + Sync>;

/// One call waiting its turn, or word that a caller has gone.
enum Task {
    Call {
        request: Request,
        respond: Box<dyn FnOnce(Response) + Send>,
        /// The connection it came from, for the API to tell callers apart
        /// (see [`Api::set_caller`]); none for a caller in this process.
        caller: Option<u64>,
    },
    /// The connection has ended: what it held open in the window is let
    /// go ([`Api::caller_gone`]).
    Gone(u64),
}

/// The API's front door, shared by every transport. Cheap to clone.
#[derive(Clone)]
pub struct Hub {
    tasks: Arc<Mutex<Option<Sender<Task>>>>,
    subscribers: Arc<Mutex<Vec<Subscriber>>>,
}

impl Hub {
    /// Starts the API's thread. `make` runs on it, given the sink; if it
    /// fails, so does this.
    pub(crate) fn start(
        make: impl FnOnce(EventSink) -> Result<Api, String> + Send + 'static,
    ) -> Result<(Hub, JoinHandle<()>, Stopper), String> {
        let (tasks, queue) = mpsc::channel::<Task>();
        let subscribers: Arc<Mutex<Vec<Subscriber>>> = Arc::new(Mutex::new(Vec::new()));
        let sink: EventSink = {
            let subscribers = Arc::clone(&subscribers);
            Arc::new(move |event: Event| {
                // Called with the list unlocked: a caller slow to take an
                // event holds up the job's thread and nobody's subscribe.
                let listening: Vec<Subscriber> = match subscribers.lock() {
                    Ok(list) => list.clone(),
                    Err(_) => return,
                };
                let gone: Vec<&Subscriber> = listening
                    .iter()
                    .filter(|subscriber| !subscriber(&event))
                    .collect();
                if !gone.is_empty()
                    && let Ok(mut list) = subscribers.lock()
                {
                    list.retain(|kept| !gone.iter().any(|left| Arc::ptr_eq(kept, left)));
                }
            })
        };
        let (made, ready) = mpsc::channel::<Result<Stopper, String>>();
        let thread = std::thread::Builder::new()
            .name("concat api".to_owned())
            .spawn(move || {
                let mut api = match make(sink) {
                    Ok(api) => {
                        let _ = made.send(Ok(api.stopper()));
                        api
                    }
                    Err(error) => {
                        let _ = made.send(Err(error));
                        return;
                    }
                };
                for task in queue {
                    let (request, respond, caller) = match task {
                        Task::Call {
                            request,
                            respond,
                            caller,
                        } => (request, respond, caller),
                        Task::Gone(caller) => {
                            api.caller_gone(caller);
                            continue;
                        }
                    };
                    api.set_caller(caller);
                    // A panic in one method is that caller's error, not the
                    // end of the thread every later caller waits on. The
                    // documents a method had half-edited stay as they are,
                    // which is what a crash of the whole window would have
                    // left on disk anyway. Only where panics unwind: the
                    // CLI's server and the tests, not the window built
                    // with `--profile app`, which aborts on any panic.
                    let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        api.dispatch(request)
                    }))
                    .unwrap_or_else(|panic| {
                        let what = panic
                            .downcast_ref::<&str>()
                            .map(|text| (*text).to_owned())
                            .or_else(|| panic.downcast_ref::<String>().cloned())
                            .unwrap_or_else(|| "an unknown panic".to_owned());
                        Response::Error(ApiError::new(
                            ErrorCode::Failed,
                            format!("the method failed inside the server: {what}"),
                        ))
                    });
                    respond(response);
                }
                api.finish();
            })
            .map_err(|error| format!("could not start the API's thread: {error}"))?;
        let stopper = ready
            .recv()
            .unwrap_or_else(|_| Err("the API's thread ended before it began".to_owned()))?;
        Ok((
            Hub {
                tasks: Arc::new(Mutex::new(Some(tasks))),
                subscribers,
            },
            thread,
            stopper,
        ))
    }

    /// Runs one request on the API's thread and waits for its response.
    pub fn call(&self, request: Request) -> Response {
        self.call_from(None, request)
    }

    /// [`Hub::call`] for connection `caller`.
    pub(crate) fn call_from(&self, caller: Option<u64>, request: Request) -> Response {
        let gone = || {
            Response::Error(ApiError::new(
                ErrorCode::Failed,
                "the server is shutting down",
            ))
        };
        let (answer, wait) = mpsc::channel::<Response>();
        let task = Task::Call {
            request,
            respond: Box::new(move |response| {
                let _ = answer.send(response);
            }),
            caller,
        };
        let sent = match self.tasks.lock() {
            Ok(tasks) => tasks.as_ref().is_some_and(|tasks| tasks.send(task).is_ok()),
            Err(_) => false,
        };
        if !sent {
            return gone();
        }
        wait.recv().unwrap_or_else(|_| gone())
    }

    /// Connection `caller` has ended. Queued behind its last call, so
    /// that call is answered first; not waited for.
    pub(crate) fn caller_gone(&self, caller: u64) {
        if let Ok(tasks) = self.tasks.lock()
            && let Some(tasks) = tasks.as_ref()
        {
            let _ = tasks.send(Task::Gone(caller));
        }
    }

    /// Registers a way to hand events to one caller.
    pub fn subscribe(&self, subscriber: Subscriber) {
        if let Ok(mut subscribers) = self.subscribers.lock() {
            subscribers.push(subscriber);
        }
    }

    /// Forgets a subscriber at once, for a caller that has hung up: the
    /// fan-out would only notice at the next event, which may be never.
    pub fn unsubscribe(&self, subscriber: &Subscriber) {
        if let Ok(mut subscribers) = self.subscribers.lock() {
            subscribers.retain(|kept| !Arc::ptr_eq(kept, subscriber));
        }
    }

    /// How many callers are receiving events.
    pub fn subscribers(&self) -> usize {
        self.subscribers.lock().map(|list| list.len()).unwrap_or(0)
    }

    /// Ends the queue. Calls after this are refused, and the API's thread
    /// finishes its jobs and returns.
    pub(crate) fn close(&self) {
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.take();
        }
    }
}
