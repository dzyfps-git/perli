//! Perli can stay after its last window closes: hidden, with its tabs ready, so the next Win+E or
//! folder shows at once in place of a start from nothing. Only the Perli that holds the door
//! (see `launch`) rests, as that is the one later starts reach.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Manager, State, WebviewWindow};
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};

use crate::{default_app, launch, mini, session, Closing, Start};

#[derive(Default)]
pub struct Resting {
    /// This Perli holds the door.
    door: AtomicBool,
    /// The mark other Perlis see while this one rests, as a handle.
    mark: Mutex<Option<isize>>,
}

/// What became of a wish to rest.
#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum Rest {
    /// Hidden and ready. A window that showed one folder in passing gets the saved tabs, as a
    /// start from nothing would have.
    Resting { session: Option<String> },
    /// Another Perli rests already, so this one can go.
    Taken,
    /// Not wanted, or another window still holds the door.
    No,
}

fn mark_name() -> HSTRING {
    HSTRING::from(format!(r"Local\perli-resting-{}", std::env::var("USERNAME").unwrap_or_default()))
}

fn another_rests() -> bool {
    unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &mark_name()) }
        .map(|handle| unsafe {
            let _ = CloseHandle(handle);
        })
        .is_ok()
}

/// Answers the door from now on.
pub fn answer(app: &AppHandle, door: launch::Door) {
    app.state::<Resting>().door.store(true, Ordering::SeqCst);
    let asked = app.clone();
    door.listen(move |ask| crate::deliver(&asked, ask));
}

/// Hides the last window in place of closing it. `wanted` is the user's own choice; with none,
/// Perli rests while it is the default file manager. `request` is the close it answers.
#[tauri::command]
pub async fn rest(
    request: u64,
    wanted: Option<bool>,
    window: WebviewWindow,
    resting: State<'_, Resting>,
    closing: State<'_, Closing>,
    start: State<'_, Start>,
) -> Result<Rest, String> {
    if !wanted.unwrap_or_else(default_app::is_on) {
        return Ok(Rest::No);
    }
    let app = window.app_handle();
    if !resting.door.load(Ordering::SeqCst) {
        let Some(door) = launch::Door::claim() else {
            return Ok(if another_rests() { Rest::Taken } else { Rest::No });
        };
        answer(app, door);
    }
    closing.hold(request);
    if let Some(film) = app.get_webview_window(mini::LABEL) {
        let _ = film.destroy();
    }
    window.hide().map_err(|error| error.to_string())?;
    let mark = unsafe { CreateMutexW(None, false, &mark_name()) }.ok().map(|mark| mark.0 as isize);
    *resting.mark.lock().unwrap() = mark;
    Ok(Rest::Resting { session: start.settle_down() })
}

/// The window is about to show again.
pub fn wake(resting: &Resting) {
    if let Some(mark) = resting.mark.lock().unwrap().take() {
        let _ = unsafe { CloseHandle(HANDLE(mark as _)) };
    }
}

impl Start {
    /// A start on one folder keeps no tabs. Once it rests it is the first window like any other:
    /// it keeps them from now on, and gives the ones saved. None when it kept its own already.
    fn settle_down(&self) -> Option<String> {
        let mut own = self.own.lock().unwrap();
        if own.is_some() {
            return None;
        }
        *own = session::first_file();
        Some(session::read().unwrap_or_default())
    }
}
