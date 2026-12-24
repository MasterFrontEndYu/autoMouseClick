//! Global Start/Stop hotkeys.
//!
//! `RegisterHotKey` attaches a hotkey to the calling *thread's* message queue, not to a window.
//! CPUI's event loop owns the UI thread, so the hotkey lives on a small listener thread that
//! polls its queue and wakes the app through a [`Waker`]. A new selection stops the old listener
//! (which unregisters its key) before a new one is created.
//!
//! The service accepts any [`KeyCombo`], so presets and user-recorded combinations go through
//! the same registration path. Passing `None` suspends it while the interface is recording.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
#[cfg(windows)]
use std::thread;
use std::thread::JoinHandle;
#[cfg(windows)]
use std::time::Duration;

use cpui::Waker;

use crate::config::KeyCombo;

pub struct HotkeyService {
    requested: Option<KeyCombo>,
    presses: Receiver<()>,
    press_sender: Sender<()>,
    active: Option<Active>,
    waker: Waker,
}

struct Active {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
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
    /// unregistered before the new one is tried.
    pub fn rebind(&mut self, combo: Option<KeyCombo>) -> Result<(), String> {
        if self.requested == combo && (combo.is_none() || self.active.is_some()) {
            return Ok(());
        }

        self.stop_active();
        self.requested = combo;

        let Some(combo) = combo else {
            return Ok(());
        };

        #[cfg(windows)]
        {
            let active = spawn_listener(combo, self.waker.clone(), self.press_sender.clone())?;
            self.active = Some(active);
            Ok(())
        }

        #[cfg(not(windows))]
        {
            let _ = combo;
            Err("Global hotkeys are currently implemented for Windows only.".to_owned())
        }
    }

    /// Returns how many hotkey presses arrived since the previous call. Called from the UI thread.
    pub fn take_press_count(&self) -> usize {
        self.presses.try_iter().count()
    }

    fn stop_active(&mut self) {
        if let Some(mut active) = self.active.take() {
            active.stop.store(true, Ordering::Release);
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
fn spawn_listener(
    combo: KeyCombo,
    waker: Waker,
    press_sender: Sender<()>,
) -> Result<Active, String> {
    let (ready_sender, ready) = mpsc::channel::<Result<(), String>>();
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);

    let thread = thread::Builder::new()
        .name("auto-mouse-hotkey".to_owned())
        .spawn(move || listener(combo, waker, press_sender, thread_stop, ready_sender))
        .map_err(|error| format!("Could not start the hotkey thread: {error}"))?;

    match ready.recv() {
        Ok(Ok(())) => Ok(Active {
            stop,
            thread: Some(thread),
        }),
        Ok(Err(error)) => {
            let _ = thread.join();
            Err(error)
        }
        Err(_) => {
            let _ = thread.join();
            Err("The hotkey thread stopped before registering its key.".to_owned())
        }
    }
}

#[cfg(windows)]
fn listener(
    combo: KeyCombo,
    waker: Waker,
    press_sender: Sender<()>,
    stop: Arc<AtomicBool>,
    ready: Sender<Result<(), String>>,
) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
        UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY};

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

    let registered =
        unsafe { RegisterHotKey(None, HOTKEY_ID, modifiers, u32::from(combo.virtual_key)) };
    if let Err(error) = registered {
        let _ = ready.send(Err(format!(
            "Hotkey {combo} could not be registered (it may already be used by another app): {error}"
        )));
        return;
    }
    let _ = ready.send(Ok(()));

    let mut message = MSG::default();
    while !stop.load(Ordering::Acquire) {
        let mut handled = false;
        loop {
            // SAFETY: `message` is a valid MSG for the duration of the call and this thread
            // owns its message queue (RegisterHotKey created it above).
            let available = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) };
            if available.0 == 0 {
                break;
            }
            handled = true;
            if message.message == WM_HOTKEY && message.wParam.0 == HOTKEY_ID as usize {
                let _ = press_sender.send(());
                waker.wake();
            }
        }
        if !handled {
            // Polling keeps the listener independent of CPUI's event loop. 15 ms is below what
            // a person notices and costs effectively no CPU while the app sits idle.
            thread::sleep(Duration::from_millis(15));
        }
    }

    // Unregister from the same thread that registered, before the thread ends.
    unsafe {
        let _ = UnregisterHotKey(None, HOTKEY_ID);
    }
}
