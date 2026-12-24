//! Global Start/Stop hotkeys.
//!
//! `RegisterHotKey` attaches a hotkey to the calling *thread's* message queue, not to a window.
//! CPUI's event loop owns the UI thread, so the hotkey lives on a small listener thread that
//! waits on its message queue and wakes the app through a [`Waker`]. A new selection stops the
//! old listener (which unregisters its key) before a new one is created.
//!
//! The service accepts any [`KeyCombo`], so presets and user-recorded combinations go through
//! the same registration path. Passing `None` suspends it while the interface is recording.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use cpui::{Waker, t};

use crate::config::KeyCombo;

/// How long stopping an old listener may wait before the UI gives up and detaches it.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

pub struct HotkeyService {
    requested: Option<KeyCombo>,
    /// The key that was registered before `rebind(None)` suspended global hotkeys for
    /// recording. Remembered so a failed custom registration can still restore the key that
    /// worked before recording started; cleared once any key registers successfully.
    suspended: Option<KeyCombo>,
    presses: Receiver<()>,
    press_sender: Sender<()>,
    active: Option<Active>,
    waker: Waker,
}

struct Active {
    #[cfg(windows)]
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    /// Cleared by the listener after it unregisters and just before it exits. The flag lets the
    /// UI notice an unexpected exit immediately, without waiting for the OS thread to finish.
    running: Arc<AtomicBool>,
}

impl Active {
    /// The listener owns the registration on its own thread and unregisters it before leaving.
    /// A finished thread therefore means the key is no longer registered.
    fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
            && self
                .thread
                .as_ref()
                .is_some_and(|thread| !thread.is_finished())
    }
}

impl HotkeyService {
    pub fn new(waker: Waker) -> Self {
        let (press_sender, presses) = mpsc::channel();
        Self {
            requested: None,
            suspended: None,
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
        // While recording, `requested` is `None`, so remember the key that was active before
        // suspension as the fallback for a failed custom registration.
        let fallback = previous.or(self.suspended);

        let Some(combo) = combo else {
            if let Some(previous) = previous {
                self.suspended = Some(previous);
            }
            return Ok(());
        };

        #[cfg(windows)]
        {
            match spawn_listener(combo, self.waker.clone(), self.press_sender.clone()) {
                Ok(active) => {
                    self.active = Some(active);
                    self.requested = Some(combo);
                    self.suspended = None;
                    Ok(())
                }
                Err(error) => {
                    if let Some(fallback) = fallback
                        && fallback != combo
                        && let Ok(active) =
                            spawn_listener(fallback, self.waker.clone(), self.press_sender.clone())
                    {
                        self.active = Some(active);
                        self.requested = Some(fallback);
                        self.suspended = None;
                    }
                    Err(error)
                }
            }
        }

        #[cfg(not(windows))]
        {
            let _ = (combo, fallback);
            Err(t!("error-hotkeys-windows-only").to_string())
        }
    }

    /// Whether a key is currently registered with Windows. Used by the UI to decide whether a
    /// failed rebind was automatically rolled back or still needs to be tried again.
    pub fn has_active(&self) -> bool {
        self.active.as_ref().is_some_and(Active::is_running)
    }

    /// The combination currently registered with Windows, if any. When a rebind fails after a
    /// recording was suspended, this is the key the service restored, which can differ from the
    /// selection the form tried to register.
    pub fn active_combo(&self) -> Option<KeyCombo> {
        self.has_active().then_some(self.requested).flatten()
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
            if active.is_running() {
                use windows::Win32::Foundation::{LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;

                // SAFETY: posting a plain stop message to a live thread has no pointer
                // preconditions; the message queue exists before the thread reports ready.
                if let Err(error) = unsafe {
                    PostThreadMessageW(active.thread_id, STOP_MESSAGE, WPARAM(0), LPARAM(0))
                } {
                    eprintln!("Could not ask the hotkey listener to stop: {error}");
                }
            }
            if let Some(thread) = active.thread.take()
                && !crate::threading::join_with_timeout(thread, STOP_TIMEOUT)
            {
                // Never block the UI forever on a listener that failed to shut down; it is
                // detached and will unregister its key whenever it finally exits.
                eprintln!("The hotkey listener did not stop within {STOP_TIMEOUT:?}; detaching it");
            }
            // A deliberate rebind or recording stop discards presses already queued by the old
            // listener, so an old key cannot toggle a job after the selection changed.
            let _ = self.take_press_count();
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
    let running = Arc::new(AtomicBool::new(true));
    let listener_running = Arc::clone(&running);

    let thread = std::thread::Builder::new()
        .name("auto-mouse-hotkey".to_owned())
        .spawn(move || listener(combo, waker, press_sender, ready_sender, listener_running))
        .map_err(|error| t!("error-start-hotkey-thread", detail = error.to_string()).to_string())?;

    match ready.recv() {
        Ok(Ok(thread_id)) => Ok(Active {
            thread_id,
            thread: Some(thread),
            running,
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
    running: Arc<AtomicBool>,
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

    let mut stopped_cleanly = false;
    loop {
        // SAFETY: `message` is a valid MSG and this thread owns its message queue.
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == 0 || result.0 == -1 {
            // WM_QUIT or a message retrieval error.
            break;
        }
        if message.message == STOP_MESSAGE {
            stopped_cleanly = true;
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
    running.store(false, Ordering::Release);
    if !stopped_cleanly {
        // An unexpected exit leaves no global hotkey; wake the UI so it can re-register it
        // instead of waiting for an unrelated user event.
        waker.wake();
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
            running: Arc::new(AtomicBool::new(true)),
        });

        assert!(!service.has_active());
        service.forget_finished_listener();
        assert!(service.active.is_none());
        assert!(service.requested.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn a_listener_that_cleared_its_flag_is_not_active_before_its_thread_finishes() {
        let mut service = HotkeyService::new(Waker::new(|| {}));
        let (done_sender, done_receiver) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let _ = done_receiver.recv();
        });
        let combo = KeyCombo {
            ctrl: true,
            alt: false,
            shift: false,
            virtual_key: 0x4B,
        };
        service.requested = Some(combo);
        service.active = Some(Active {
            thread_id: 0,
            thread: Some(thread),
            running: Arc::new(AtomicBool::new(false)),
        });

        assert!(!service.has_active());
        done_sender.send(()).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn stopping_an_active_listener_discards_queued_presses() {
        let mut service = HotkeyService::new(Waker::new(|| {}));
        let thread = std::thread::spawn(|| {});
        service.active = Some(Active {
            thread_id: 0,
            thread: Some(thread),
            running: Arc::new(AtomicBool::new(false)),
        });
        service.press_sender.send(()).unwrap();

        service.stop_active();

        assert_eq!(service.take_press_count(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_registration_after_suspension_restores_the_previous_key() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
        };

        // Obscure function-key combinations keep the test away from keys another application
        // might register.
        let occupied = KeyCombo {
            ctrl: true,
            alt: true,
            shift: true,
            virtual_key: 0x86, // F23
        };
        let previous = KeyCombo {
            ctrl: true,
            alt: true,
            shift: true,
            virtual_key: 0x87, // F24
        };

        let (ready_sender, ready) = mpsc::channel();
        let (release_sender, release) = mpsc::channel::<()>();
        let blocker = std::thread::spawn(move || {
            let modifiers = MOD_NOREPEAT | MOD_CONTROL | MOD_ALT | MOD_SHIFT;
            // SAFETY: registering a hotkey on this thread's queue has no pointer preconditions.
            let registered = unsafe {
                RegisterHotKey(None, HOTKEY_ID, modifiers, u32::from(occupied.virtual_key))
            };
            let _ = ready_sender.send(registered.is_ok());
            if registered.is_ok() {
                let _ = release.recv();
                // SAFETY: unregistering the key from the thread that registered it.
                unsafe {
                    let _ = UnregisterHotKey(None, HOTKEY_ID);
                }
            }
        });
        assert!(
            ready.recv().expect("the blocker thread should start"),
            "the test combination should be free to occupy"
        );

        let mut service = HotkeyService::new(Waker::new(|| {}));
        assert!(service.rebind(Some(previous)).is_ok());
        assert_eq!(service.active_combo(), Some(previous));

        // Recording suspends global hotkeys, then the recorded combination turns out to be
        // taken. The key that worked before recording must come back.
        assert!(service.rebind(None).is_ok());
        assert!(!service.has_active());
        assert!(service.rebind(Some(occupied)).is_err());
        assert_eq!(service.active_combo(), Some(previous));

        drop(service);
        let _ = release_sender.send(());
        let _ = blocker.join();
    }
}
