// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Live mode (#337) as the API sees it: requests naming the project the
//! window has open, run on the window's session while its switch is on,
//! refused as before while it is off. The window here is a stand-in that
//! keeps a session behind a lock, the way the real one keeps it on its
//! event loop.

use std::sync::atomic::{AtomicBool, Ordering};

use concat_host::session::SCRIPT;

use super::*;

/// The window as the API sees it: a session it alone edits, the switch on
/// its Automation page, and whether it is showing that a script is
/// editing.
struct WindowStandIn {
    session: Mutex<Session>,
    live: AtomicBool,
    attached: Mutex<Vec<String>>,
}

impl WindowStandIn {
    /// Opens `path` as the window does, claiming it in `open`.
    fn open(path: &str, open: &OpenProjects, live: bool) -> Arc<WindowStandIn> {
        open.claim(path, Holder::Window).expect("the window has it");
        let info = projects::open(path).expect("a project");
        Arc::new(WindowStandIn {
            session: Mutex::new(Session::open_info(&info).expect("opens")),
            live: AtomicBool::new(live),
            attached: Mutex::new(Vec::new()),
        })
    }

    fn session(&self) -> std::sync::MutexGuard<'_, Session> {
        self.session.lock().expect("session")
    }

    fn lanes(&self) -> usize {
        lanes(&self.session().document())
    }

    fn attached(&self) -> Vec<String> {
        self.attached.lock().expect("attached").clone()
    }

    /// Runs `body` on the window's session while it is still the project
    /// asked about and the switch is still on.
    fn with(
        &self,
        path: &str,
        body: impl FnOnce(&mut Session) -> Result<Option<AnyId>, ApiError>,
    ) -> Result<Lent, ApiError> {
        let mut session = self.session();
        if key_of(session.path()) != key_of(path) || !self.live() {
            return Err(not_open(path));
        }
        let created = body(&mut session)?;
        Ok(Lent {
            session: session.snapshot(),
            can_undo: session.can_undo_from(SCRIPT),
            can_redo: session.can_redo_from(SCRIPT),
            created,
        })
    }
}

impl WindowLink for WindowStandIn {
    fn live(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }
    fn read(&self, path: &str) -> Result<Lent, ApiError> {
        self.with(path, |_| Ok(None))
    }
    fn apply(&self, path: &str, command: DocCommand) -> Result<Lent, ApiError> {
        self.with(path, |session| {
            let change = session.apply_from(SCRIPT, &command).map_err(refused)?;
            Ok(change.applied.created)
        })
    }
    fn step(&self, path: &str, back: bool) -> Result<Lent, ApiError> {
        self.with(path, |session| {
            if back {
                session.undo_from(SCRIPT)
            } else {
                session.redo_from(SCRIPT)
            }
            .map_err(refused)?;
            Ok(None)
        })
    }
    fn save(&self, path: &str) -> Result<(), ApiError> {
        self.with(path, |session| {
            session.save(None).map_err(ApiError::failed)?;
            Ok(None)
        })
        .map(drop)
    }
    fn attach(&self, path: &str) {
        self.attached.lock().expect("attached").push(key_of(path));
    }
    fn detach(&self, path: &str) {
        self.attached
            .lock()
            .expect("attached")
            .retain(|key| *key != key_of(path));
    }
}

fn scratch_api() -> (Api, tempfile::TempDir) {
    let scratch = tempfile::tempdir().expect("scratch");
    let dirs = AppDirs {
        config: scratch.path().join("config"),
        data: scratch.path().join("data"),
    };
    let api = Api::with_dirs(dirs, Arc::new(|_event: Event| {}));
    (api, scratch)
}

fn answered(response: Response) -> Reply {
    match response {
        Response::Result(reply) => reply,
        Response::Error(error) => panic!("refused: {error}"),
    }
}

fn error(response: Response) -> ApiError {
    match response {
        Response::Error(error) => error,
        Response::Result(_) => panic!("answered, not refused"),
    }
}

fn shown(response: Response) -> EditorView {
    match answered(response) {
        Reply::View(view) => *view,
        _ => panic!("not a view"),
    }
}

fn lanes(document: &Model) -> usize {
    let showing = document.view.showing.expect("a timeline shows");
    document.lanes.index().of(showing).count()
}

fn add_track(path: &str) -> Request {
    Request::EditApply {
        path: path.to_owned(),
        command: Box::new(Command::AddTrack { bottom: false }),
    }
}

/// A project made through `api` and closed again, then opened by a window
/// that shares its register with `api`, its switch `live`.
fn handed_to_window(
    live: bool,
) -> (
    Api,
    tempfile::TempDir,
    String,
    OpenProjects,
    Arc<WindowStandIn>,
) {
    let (mut api, scratch) = scratch_api();
    answered(api.dispatch(Request::ProjectCreate {
        location: scratch.path().to_string_lossy().into_owned(),
        name: "Live".to_owned(),
        video: None,
    }));
    let path = scratch.path().join("Live").to_string_lossy().into_owned();
    answered(api.dispatch(Request::ProjectClose {
        path: path.clone(),
        save: true,
    }));
    let open = OpenProjects::default();
    api.share_open_projects(open.clone());
    let window = WindowStandIn::open(&path, &open, live);
    api.share_window(Arc::clone(&window) as Arc<dyn WindowLink>);
    (api, scratch, path, open, window)
}

#[test]
fn the_window_s_project_is_refused_as_before_while_its_switch_is_off() {
    let (mut api, _scratch, path, open, window) = handed_to_window(false);
    let refused = error(api.dispatch(Request::ProjectOpen { path: path.clone() }));
    assert_eq!(refused.code, ErrorCode::Refused);
    assert!(
        refused
            .message
            .contains("Let scripts edit the project that's open"),
        "and says where the switch is: {}",
        refused.message
    );
    let refused = error(api.dispatch(add_track(&path)));
    assert_eq!(refused.code, ErrorCode::NotOpen);
    assert!(
        !window.session().can_undo(),
        "the window's project untouched"
    );
    assert_eq!(open.holder(&path), Some(Holder::Window));
    assert!(window.attached().is_empty());
}

#[test]
fn edits_land_in_the_window_s_session_as_the_script_s_steps() {
    let (mut api, _scratch, path, open, window) = handed_to_window(true);
    let before = window.lanes();
    let opened = shown(api.dispatch(Request::ProjectOpen { path: path.clone() }));
    assert_eq!(lanes(&opened.document().expect("a document")), before);
    assert_eq!(window.attached(), vec![key_of(&path)], "the window says so");
    assert_eq!(open.holder(&path), Some(Holder::Window), "and keeps it");

    let edited = shown(api.dispatch(add_track(&path)));
    assert!(edited.created_id.is_some(), "the new lane's id comes back");
    assert!(edited.can_undo, "the script's own step");
    assert_eq!(window.lanes(), before + 1, "on the window's session");
    assert!(window.session().can_undo_from(SCRIPT));
    assert_eq!(
        lanes(
            &shown(api.dispatch(Request::ProjectGet { path: path.clone() }))
                .document()
                .expect("a document")
        ),
        before + 1,
        "and read back from there"
    );
}

#[test]
fn the_script_s_undo_never_takes_back_the_person_s_edit() {
    let (mut api, _scratch, path, _open, window) = handed_to_window(true);
    let before = window.lanes();
    answered(api.dispatch(add_track(&path)));
    window
        .session()
        .apply(&DocCommand::AddTrack { bottom: true })
        .expect("the person adds a lane after the script");
    let refused = error(api.dispatch(Request::EditUndo { path: path.clone() }));
    assert_eq!(refused.code, ErrorCode::Refused);
    assert!(refused.message.contains("not yours"), "{}", refused.message);
    assert_eq!(window.lanes(), before + 2, "both lanes still there");

    window
        .session()
        .undo()
        .expect("the person undoes their own");
    let undone = shown(api.dispatch(Request::EditUndo { path: path.clone() }));
    assert!(!undone.can_undo);
    assert_eq!(window.lanes(), before, "the script's own step, taken back");
}

#[test]
fn closing_the_window_s_project_leaves_it_open_there_and_saved() {
    let (mut api, _scratch, path, open, window) = handed_to_window(true);
    answered(api.dispatch(add_track(&path)));
    answered(api.dispatch(Request::ProjectClose {
        path: path.clone(),
        save: true,
    }));
    assert!(window.attached().is_empty(), "the script is done");
    assert_eq!(
        open.holder(&path),
        Some(Holder::Window),
        "the window keeps it"
    );
    let reopened = Session::open_info(&projects::open(&path).expect("a project"))
        .expect("opens from the disk");
    assert_eq!(
        lanes(&reopened.document()),
        window.lanes(),
        "saved as asked"
    );
}

#[test]
fn a_rename_of_the_window_s_project_is_the_window_s_to_make() {
    let (mut api, _scratch, path, _open, _window) = handed_to_window(true);
    let refused = error(api.dispatch(Request::ProjectSave {
        path: path.clone(),
        name: Some("Other".to_owned()),
    }));
    assert_eq!(refused.code, ErrorCode::Refused);
    answered(api.dispatch(Request::ProjectSave { path, name: None }));
}

#[test]
fn the_switch_turned_off_mid_session_refuses_the_next_call() {
    let (mut api, _scratch, path, _open, window) = handed_to_window(true);
    answered(api.dispatch(add_track(&path)));
    window.live.store(false, Ordering::Relaxed);
    let refused = error(api.dispatch(add_track(&path)));
    assert_eq!(refused.code, ErrorCode::NotOpen);
}

#[test]
fn an_api_that_goes_leaves_nothing_marked_as_being_edited() {
    let (mut api, _scratch, path, _open, window) = handed_to_window(true);
    answered(api.dispatch(add_track(&path)));
    assert_eq!(window.attached().len(), 1);
    drop(api);
    assert!(window.attached().is_empty());
}

#[test]
fn the_api_says_it_can_edit_the_window_s_project() {
    let (api, _scratch, _path, _open, _window) = handed_to_window(true);
    assert!(
        api.version()
            .capabilities
            .iter()
            .any(|name| name == "project.live")
    );
}

#[test]
fn a_caller_that_hangs_up_is_done_with_the_window_s_project_but_another_is_not() {
    let (mut api, _scratch, path, _open, window) = handed_to_window(true);
    api.set_caller(Some(1));
    answered(api.dispatch(add_track(&path)));
    api.set_caller(Some(2));
    answered(api.dispatch(Request::ProjectOpen { path: path.clone() }));
    assert_eq!(window.attached().len(), 1, "one bar for both");

    api.caller_gone(1);
    assert_eq!(
        window.attached().len(),
        1,
        "the second caller is still at it"
    );
    api.caller_gone(2);
    assert!(window.attached().is_empty(), "both gone, the bar goes");
}
