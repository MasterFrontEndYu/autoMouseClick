//! Global Start/Stop hotkeys.
//!
//! `RegisterHotKey` attaches a hotkey to the calling *thread's* message queue, not to a window.
//! CPUI's event loop owns the UI thread, so the hotkey lives on a small listener thread that
//! waits on its message queue and wakes the app through a [`Waker`]. A new selection stops the
//! old listener (which unregisters its key) before a new one is created.
//!
//! The service accepts any [`KeyCombo`], so presets and user-recorded combinations go through
//! the same registration path. Passing `None` suspends it while the interface is recording.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use cpui::{Waker, t};

use crate::config::KeyCombo;

pub struct HotkeyService {
    requested: Option<KeyCombo>,
    presses: Receiver<()>,
    press_sender: Sender<()>,
    active: Option<Active>,
    waker: Waker,
}

struct Active {
    #[cfg(windows)]
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Active {
    /// The listener owns the registration on its own thread and unregisters it before leaving.
    /// A finished thread therefore means the key is no longer registered.
    fn is_running(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
    }
}

impl HotkeyService {
    pub fn new(waker: Waker) -> Self {
        let (press_sender, presses) = mpsc::channel();
        Self {
            requested: None,
            presses,
            press_sender,
            active: None,
            waker,
        }
    }

    /// Makes `combo` the active global hotkey, or suspends global hotkeys when it is `None`.
    /// Rebinding is synchronous so an error can be shown immediately, and so the previous key is
    /// unregistered before the new one is tried. If the new key cannot be registered, the
    /// previously requested key is restored when possible.
    pub fn rebind(&mut self, combo: Option<KeyCombo>) -> Result<(), String> {
        // A listener can end without anyone asking it to (a message-loop error, for example).
        // Forget such a registration before the equality check below would mistake it for live.
        self.forget_finished_listener();
        if self.requested == combo && (combo.is_none() || self.active.is_some()) {
            return Ok(());
        }

        let previous = self.requested;
        self.stop_active();
        self.requested = None;

        let Some(combo) = combo else {
            return Ok(());
        };

        #[cfg(windows)]
        {
            match spawn_listener(combo, self.waker.clone(), self.press_sender.clone()) {
                Ok(active) => {
                    self.active = Some(active);
                    self.requested = Some(combo);
                    Ok(())
                }
                Err(error) => {
                    if let Some(previous) = previous
                        && previous != combo
                        && let Ok(active) =
                            spawn_listener(previous, self.waker.clone(), self.press_sender.clone())
                    {
                        self.active = Some(active);
                        self.requested = Some(previous);
                    }
                    Err(error)
                }
            }
        }

        #[cfg(not(windows))]
        {
            let _ = combo;
            Err(t!("error-hotkeys-windows-only").to_string())
        }
    }

    /// Whether a key is currently registered with Windows. Used by the UI to decide whether a
    /// failed rebind was automatically rolled back or still needs to be tried again.
    pub fn has_active(&self) -> bool {
        self.active.as_ref().is_some_and(Active::is_running)
    }

    /// Drops the handle of a listener that ended on its own. It unregisters its key before
    /// leaving, so nothing is active until a new listener is started.
    fn forget_finished_listener(&mut self) {
        if self
            .active
            .as_ref()
            .is_some_and(|active| !active.is_running())
        {
            self.active = None;
            self.requested = None;
        }
    }

    /// Returns how many hotkey presses arrived since the previous call. Called from the UI thread.
    pub fn take_press_count(&self) -> usize {
        self.presses.try_iter().count()
    }

    fn stop_active(&mut self) {
        if let Some(mut active) = self.active.take() {
            #[cfg(windows)]
            {
                use windows::Win32::Foundation::{LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;

                // SAFETY: posting a plain stop message to a live thread has no pointer
                // preconditions; the message queue exists before the thread reports ready.
                unsafe {
                    let _ =
                        PostThreadMessageW(active.thread_id, STOP_MESSAGE, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(thread) = active.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

impl Drop for HotkeyService {
    fn drop(&mut self) {
        self.stop_active();
    }
}

#[cfg(windows)]
const HOTKEY_ID: i32 = 0x233;

#[cfg(windows)]
const STOP_MESSAGE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;

#[cfg(windows)]
fn spawn_listener(
    combo: KeyCombo,
    waker: Waker,
    press_sender: Sender<()>,
) -> Result<Active, String> {
    let (ready_sender, ready) = mpsc::channel::<Result<u32, String>>();

    let thread = std::thread::Builder::new()
        .name("auto-mouse-hotkey".to_owned())
        .spawn(move || listener(combo, waker, press_sender, ready_sender))
        .map_err(|error| t!("error-start-hotkey-thread", detail = error.to_string()).to_string())?;

    match ready.recv() {
        Ok(Ok(thread_id)) => Ok(Active {
            thread_id,
            thread: Some(thread),
        }),
        Ok(Err(error)) => {
            let _ = thread.join();
            Err(error)
        }
        Err(_) => {
            let _ = thread.join();
            Err(t!("error-hotkey-thread-stopped").to_string())
        }
    }
}

#[cfg(windows)]
fn listener(
    combo: KeyCombo,
    waker: Waker,
    press_sender: Sender<()>,
    ready: Sender<Result<u32, String>>,
) {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
        UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, WM_HOTKEY,
    };

    // MOD_NOREPEAT prevents one held key or held combination from toggling repeatedly.
    let mut modifiers = MOD_NOREPEAT;
    if combo.ctrl {
        modifiers |= MOD_CONTROL;
    }
    if combo.alt {
        modifiers |= MOD_ALT;
    }
    if combo.shift {
        modifiers |= MOD_SHIFT;
    }
    let modifiers: HOT_KEY_MODIFIERS = modifiers;

    // Create this thread's message queue before reporting the thread id, so the UI thread can
    // always post STOP_MESSAGE even if registration fails a moment later.
    let mut message = MSG::default();
    // SAFETY: `message` is valid for the call; no window is needed to create a thread queue.
    unsafe {
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
    }

    let registered =
        unsafe { RegisterHotKey(None, HOTKEY_ID, modifiers, u32::from(combo.virtual_key)) };
    if let Err(error) = registered {
        let _ = ready.send(Err(t!(
            "error-hotkey-register",
            combo = combo.to_string(),
            detail = error.to_string()
        )
        .to_string()));
        return;
    }

    // SAFETY: GetCurrentThreadId has no preconditions.
    let thread_id = unsafe { GetCurrentThreadId() };
    let _ = ready.send(Ok(thread_id));

    loop {
        // SAFETY: `message` is a valid MSG and this thread owns its message queue.
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == 0 || result.0 == -1 {
            // WM_QUIT or a message retrieval error.
            break;
        }
        if message.message == STOP_MESSAGE {
            break;
        }
        if message.message == WM_HOTKEY && message.wParam.0 == HOTKEY_ID as usize {
            let _ = press_sender.send(());
            waker.wake();
        }
    }

    // Unregister from the same thread that registered, before the thread ends.
    unsafe {
        let _ = UnregisterHotKey(None, HOTKEY_ID);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_finished_listener_is_not_mistaken_for_an_active_hotkey() {
        let mut service = HotkeyService::new(Waker::new(|| {}));
        let combo = KeyCombo {
            ctrl: true,
            alt: false,
            shift: false,
            virtual_key: 0x4B,
        };
        let thread = std::thread::spawn(|| {});
        while !thread.is_finished() {
            std::thread::yield_now();
        }
        service.requested = Some(combo);
        service.active = Some(Active {
            thread_id: 0,
            thread: Some(thread),
        });

        assert!(!service.has_active());
        service.forget_finished_listener();
        assert!(service.active.is_none());
        assert!(service.requested.is_none());
    }
}
