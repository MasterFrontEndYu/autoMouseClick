//! Global Start/Stop hotkeys.
//!
//! `RegisterHotKey` attaches a hotkey to the calling *thread's* message queue, not to a window.
//! CPUI's event loop owns the UI thread, so the hotkey lives on a small listener thread that
//! polls its queue and wakes the app through a [`Waker`]. A new selection stops the old listener
//! (which unregisters its key) before a new one is created.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
#[cfg(windows)]
use std::thread;
use std::thread::JoinHandle;
#[cfg(windows)]
use std::time::Duration;

use cpui::Waker;

use crate::config::Hotkey;

pub struct HotkeyService {
    requested: Option<Hotkey>,
    presses: Receiver<Hotkey>,
    press_sender: Sender<Hotkey>,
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

    /// Makes `hotkey` the one that triggers Start/Stop. Rebinding is synchronous so an error can
    /// be shown immediately, and so the previous key is unregistered before the new one is tried.
    pub fn rebind(&mut self, hotkey: Hotkey) -> Result<(), String> {
        if self.requested == Some(hotkey) && self.active.is_some() {
            return Ok(());
        }

        self.stop_active();
        self.requested = Some(hotkey);

        #[cfg(windows)]
        {
            let active = spawn_listener(hotkey, self.waker.clone(), self.press_sender.clone())?;
            self.active = Some(active);
            Ok(())
        }

        #[cfg(not(windows))]
        {
            Err("Global hotkeys are currently implemented for Windows only.".to_owned())
        }
    }

    /// Returns every press received since the previous call. Called from the UI thread.
    pub fn take_presses(&self) -> Vec<Hotkey> {
        self.presses.try_iter().collect()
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
    hotkey: Hotkey,
    waker: Waker,
    press_sender: Sender<Hotkey>,
) -> Result<Active, String> {
    let (ready_sender, ready) = mpsc::channel::<Result<(), String>>();
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);

    let thread = thread::Builder::new()
        .name("auto-mouse-hotkey".to_owned())
        .spawn(move || listener(hotkey, waker, press_sender, thread_stop, ready_sender))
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
    hotkey: Hotkey,
    waker: Waker,
    press_sender: Sender<Hotkey>,
    stop: Arc<AtomicBool>,
    ready: Sender<Result<(), String>>,
) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY};

    // No modifier: F1–F12, Home and End are themselves global keys while the app runs.
    // MOD_NOREPEAT prevents one held key from toggling repeatedly.
    let registered = unsafe {
        RegisterHotKey(
            None,
            HOTKEY_ID,
            MOD_NOREPEAT,
            u32::from(virtual_key(hotkey).0),
        )
    };
    if let Err(error) = registered {
        let _ = ready.send(Err(format!(
            "Hotkey {} could not be registered (it may already be used by another app): {error}",
            hotkey.label()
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
                let _ = press_sender.send(hotkey);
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

#[cfg(windows)]
fn virtual_key(hotkey: Hotkey) -> windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_END, VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_F10, VK_F11,
        VK_F12, VK_HOME,
    };

    match hotkey {
        Hotkey::F1 => VK_F1,
        Hotkey::F2 => VK_F2,
        Hotkey::F3 => VK_F3,
        Hotkey::F4 => VK_F4,
        Hotkey::F5 => VK_F5,
        Hotkey::F6 => VK_F6,
        Hotkey::F7 => VK_F7,
        Hotkey::F8 => VK_F8,
        Hotkey::F9 => VK_F9,
        Hotkey::F10 => VK_F10,
        Hotkey::F11 => VK_F11,
        Hotkey::F12 => VK_F12,
        Hotkey::Home => VK_HOME,
        Hotkey::End => VK_END,
    }
}
