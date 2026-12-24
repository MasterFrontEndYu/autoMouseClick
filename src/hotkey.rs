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
#[cfg(windows)]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use cpui::{Waker, t};

use crate::config::KeyCombo;

/// How long stopping an old listener may wait before the UI gives up and detaches it.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// How long starting a new listener may wait for it to report ready before aborting it.
#[cfg(windows)]
const START_TIMEOUT: Duration = Duration::from_secs(1);

pub struct HotkeyService {
    requested: Option<KeyCombo>,
    /// The key that was registered before `rebind(None)` suspended global hotkeys for
    /// recording. Remembered so a failed custom registration can still restore the key that
    /// worked before recording started; cleared once any key registers successfully.
    suspended: Option<KeyCombo>,
    active: Option<Active>,
    /// Listeners that did not exit within the stop timeout. Until their `running` flag clears,
    /// they may still own their registration, so the same combination must not be rebound yet.
    stalled: Vec<StalledListener>,
    waker: Waker,
}

struct Active {
    combo: KeyCombo,
    #[cfg(windows)]
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    /// Cleared by the listener after it unregisters and just before it exits. The flag lets the
    /// UI notice an unexpected exit immediately, without waiting for the OS thread to finish.
    running: Arc<AtomicBool>,
    /// This listener's own queue; replacing the listener also disconnects the old queue so a
    /// detached listener cannot deliver a late press to the new selection.
    presses: Receiver<()>,
}

struct StalledListener {
    combo: KeyCombo,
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
        Self {
            requested: None,
            suspended: None,
            active: None,
            stalled: Vec::new(),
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
        self.prune_stalled();
        if self.requested == combo && (combo.is_none() || self.active.is_some()) {
            return Ok(());
        }
        // Refuse a combination that a detached listener may still own before tearing down the
        // key that is currently working. The working listener must survive a rejected rebind.
        if let Some(combo) = combo
            && self.is_stalled(combo)
        {
            // Nothing is registered right now (for example after recording suspended the
            // previous key). Restore that suspended key so a rejected selection does not leave
            // the service without its working fallback.
            if self.active.is_none() {
                self.restore_fallback(self.suspended, combo);
            }
            return Err(t!("error-hotkey-listener-stuck", combo = combo.to_string()).to_string());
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
            match spawn_listener(combo, self.waker.clone()) {
                Ok(active) => {
                    self.active = Some(active);
                    self.requested = Some(combo);
                    self.suspended = None;
                    Ok(())
                }
                Err(error) => {
                    self.restore_fallback(fallback, combo);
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

    /// Tries to restore `fallback` after registering `attempted` failed. A fallback that is
    /// itself still owned by a detached listener is left alone.
    fn restore_fallback(&mut self, fallback: Option<KeyCombo>, attempted: KeyCombo) {
        let Some(fallback) = fallback else {
            return;
        };
        if fallback == attempted || self.is_stalled(fallback) {
            return;
        }
        #[cfg(windows)]
        if let Ok(active) = spawn_listener(fallback, self.waker.clone()) {
            self.active = Some(active);
            self.requested = Some(fallback);
            self.suspended = None;
        }
        #[cfg(not(windows))]
        let _ = fallback;
    }

    fn prune_stalled(&mut self) {
        self.stalled
            .retain(|stalled| stalled.running.load(Ordering::Acquire));
    }

    fn is_stalled(&self, combo: KeyCombo) -> bool {
        self.stalled
            .iter()
            .any(|stalled| stalled.running.load(Ordering::Acquire) && stalled.combo == combo)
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

    /// Returns how many hotkey presses arrived on the active listener since the previous call.
    /// Called from the UI thread.
    pub fn take_press_count(&self) -> usize {
        self.active
            .as_ref()
            .map_or(0, |active| active.presses.try_iter().count())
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
            let timed_out = active
                .thread
                .take()
                .is_some_and(|thread| !crate::threading::join_with_timeout(thread, STOP_TIMEOUT));
            if timed_out {
                // Never block the UI forever on a listener that failed to shut down; it is
                // detached and will unregister its key whenever it finally exits. Remember its
                // combination while it may still own the registration so it is not rebound.
                eprintln!("The hotkey listener did not stop within {STOP_TIMEOUT:?}; detaching it");
                if active.running.load(Ordering::Acquire) {
                    self.stalled.push(StalledListener {
                        combo: active.combo,
                        running: Arc::clone(&active.running),
                    });
                }
            }
            // Dropping `active` closes its press queue, so presses already queued by the old
            // listener cannot toggle a job after the selection changed, and a detached listener
            // can no longer deliver presses to the new active queue.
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

/// Releases the registration on every exit from the listener thread, including panics, and
/// clears the shared running flag so a stuck entry can never outlive its registration.
#[cfg(windows)]
struct ListenerGuard {
    running: Arc<AtomicBool>,
    waker: Waker,
    notify: bool,
    registered: bool,
}

#[cfg(windows)]
impl Drop for ListenerGuard {
    fn drop(&mut self) {
        if self.registered {
            use windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;

            // SAFETY: the guard is dropped on the listener thread that registered the key.
            unsafe {
                let _ = UnregisterHotKey(None, HOTKEY_ID);
            }
        }
        self.running.store(false, Ordering::Release);
        if self.notify {
            self.waker.wake();
        }
    }
}

#[cfg(windows)]
fn spawn_listener(combo: KeyCombo, waker: Waker) -> Result<Active, String> {
    let (ready_sender, ready) = mpsc::channel::<Result<u32, String>>();
    let (press_sender, presses) = mpsc::channel();
    let running = Arc::new(AtomicBool::new(true));
    let listener_running = Arc::clone(&running);
    let started_thread_id = Arc::new(AtomicU32::new(0));
    let listener_thread_id = Arc::clone(&started_thread_id);
    let canceled = Arc::new(AtomicBool::new(false));
    let listener_canceled = Arc::clone(&canceled);

    let thread = std::thread::Builder::new()
        .name("auto-mouse-hotkey".to_owned())
        .spawn(move || {
            listener(
                combo,
                waker,
                press_sender,
                ready_sender,
                listener_running,
                listener_thread_id,
                listener_canceled,
            )
        })
        .map_err(|error| t!("error-start-hotkey-thread", detail = error.to_string()).to_string())?;

    match ready.recv_timeout(START_TIMEOUT) {
        Ok(Ok(thread_id)) => Ok(Active {
            combo,
            thread_id,
            thread: Some(thread),
            running,
            presses,
        }),
        Ok(Err(error)) => {
            if !crate::threading::join_with_timeout(thread, START_TIMEOUT) {
                eprintln!("The hotkey listener did not exit after a failed start; detaching it");
            }
            Err(error)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            if !crate::threading::join_with_timeout(thread, START_TIMEOUT) {
                eprintln!("The hotkey listener did not report ready; detaching it");
            }
            Err(t!("error-hotkey-thread-stopped").to_string())
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // The listener may still register its key after this point. Ask it to exit and wake
            // its queue if it already has one, then never block the UI waiting for a stuck thread.
            canceled.store(true, Ordering::SeqCst);
            drop(ready);
            let thread_id = started_thread_id.load(Ordering::SeqCst);
            if thread_id != 0 {
                use windows::Win32::Foundation::{LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;

                // SAFETY: the listener creates its message queue before publishing its thread id,
                // and posting a plain stop message has no pointer preconditions.
                let _ =
                    unsafe { PostThreadMessageW(thread_id, STOP_MESSAGE, WPARAM(0), LPARAM(0)) };
            }
            if !crate::threading::join_with_timeout(thread, START_TIMEOUT) {
                eprintln!(
                    "The hotkey listener did not become ready within {START_TIMEOUT:?}; detaching it"
                );
            }
            Err(t!("error-hotkey-start-timeout").to_string())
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
    started_thread_id: Arc<AtomicU32>,
    canceled: Arc<AtomicBool>,
) {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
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

    let mut guard = ListenerGuard {
        running,
        waker: waker.clone(),
        notify: true,
        registered: false,
    };
    // SAFETY: GetCurrentThreadId has no preconditions.
    let thread_id = unsafe { GetCurrentThreadId() };
    started_thread_id.store(thread_id, Ordering::SeqCst);
    if canceled.load(Ordering::SeqCst) {
        guard.notify = false;
        return;
    }
    let registered =
        unsafe { RegisterHotKey(None, HOTKEY_ID, modifiers, u32::from(combo.virtual_key)) };
    if let Err(error) = registered {
        guard.notify = false;
        let _ = ready.send(Err(t!(
            "error-hotkey-register",
            combo = combo.to_string(),
            detail = error.to_string()
        )
        .to_string()));
        return;
    }
    guard.registered = true;

    if ready.send(Ok(thread_id)).is_err() {
        // The caller gave up waiting for this listener. Drop the guard to unregister the key.
        guard.notify = false;
        return;
    }

    loop {
        // SAFETY: `message` is a valid MSG and this thread owns its message queue.
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == 0 || result.0 == -1 {
            // WM_QUIT or a message retrieval error.
            break;
        }
        if message.message == STOP_MESSAGE {
            guard.notify = false;
            break;
        }
        if message.message == WM_HOTKEY && message.wParam.0 == HOTKEY_ID as usize {
            let _ = press_sender.send(());
            waker.wake();
        }
    }

    // Dropping the guard unregisters on this thread, clears the running flag and, for an
    // unexpected exit, wakes the UI so it can re-register the hotkey.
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
        let (_press_sender, presses) = mpsc::channel();
        service.requested = Some(combo);
        service.active = Some(Active {
            combo,
            thread_id: 0,
            thread: Some(thread),
            running: Arc::new(AtomicBool::new(true)),
            presses,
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
        let (_press_sender, presses) = mpsc::channel();
        service.requested = Some(combo);
        service.active = Some(Active {
            combo,
            thread_id: 0,
            thread: Some(thread),
            running: Arc::new(AtomicBool::new(false)),
            presses,
        });

        assert!(!service.has_active());
        done_sender.send(()).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn stopping_an_active_listener_discards_queued_presses() {
        let mut service = HotkeyService::new(Waker::new(|| {}));
        let thread = std::thread::spawn(|| {});
        let combo = KeyCombo {
            ctrl: true,
            alt: false,
            shift: false,
            virtual_key: 0x4B,
        };
        let (press_sender, presses) = mpsc::channel();
        service.active = Some(Active {
            combo,
            thread_id: 0,
            thread: Some(thread),
            running: Arc::new(AtomicBool::new(false)),
            presses,
        });
        press_sender.send(()).unwrap();

        service.stop_active();

        assert_eq!(service.take_press_count(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn a_stalled_listener_blocks_rebinding_its_combination_until_it_exits() {
        let _language = crate::i18n::test_support::english();
        let combo = KeyCombo {
            ctrl: true,
            alt: true,
            shift: true,
            virtual_key: 0x86, // F23
        };
        let mut service = HotkeyService::new(Waker::new(|| {}));
        let running = Arc::new(AtomicBool::new(true));
        service.stalled.push(StalledListener {
            combo,
            running: Arc::clone(&running),
        });

        assert!(service.rebind(Some(combo)).is_err());
        assert!(!service.has_active());

        running.store(false, Ordering::Release);
        service.prune_stalled();
        assert!(service.stalled.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_stalled_combination_does_not_tear_down_the_working_hotkey() {
        let _language = crate::i18n::test_support::english();
        let working = KeyCombo {
            ctrl: true,
            alt: false,
            shift: false,
            virtual_key: 0x4B,
        };
        let stalled = KeyCombo {
            ctrl: true,
            alt: true,
            shift: true,
            virtual_key: 0x86, // F23
        };
        let (release_sender, release_receiver) = mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = release_receiver.recv();
        });
        let running = Arc::new(AtomicBool::new(true));
        let (_press_sender, presses) = mpsc::channel();
        let mut service = HotkeyService::new(Waker::new(|| {}));
        service.requested = Some(working);
        service.active = Some(Active {
            combo: working,
            thread_id: 0,
            thread: Some(thread),
            running: Arc::clone(&running),
            presses,
        });
        service.stalled.push(StalledListener {
            combo: stalled,
            running: Arc::new(AtomicBool::new(true)),
        });

        assert!(service.rebind(Some(stalled)).is_err());
        assert_eq!(service.requested, Some(working));
        assert!(service.has_active());
        assert_eq!(service.active_combo(), Some(working));

        // Let the stand-in listener finish so dropping the service joins it immediately.
        let _ = release_sender.send(());
        while !service
            .active
            .as_ref()
            .is_some_and(|active| active.thread.as_ref().is_some_and(JoinHandle::is_finished))
        {
            std::thread::yield_now();
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_listener_guard_clears_state_and_wakes_when_the_thread_unwinds() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let running = Arc::new(AtomicBool::new(true));
        let woke = Arc::new(AtomicBool::new(false));
        let woke_flag = Arc::clone(&woke);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _guard = ListenerGuard {
                running: Arc::clone(&running),
                waker: Waker::new(move || woke_flag.store(true, Ordering::Release)),
                notify: true,
                registered: false,
            };
            panic!("simulated listener panic");
        }));

        assert!(result.is_err());
        assert!(!running.load(Ordering::Acquire));
        assert!(woke.load(Ordering::Acquire));
    }

    #[cfg(windows)]
    #[test]
    fn a_listener_guard_unregisters_a_real_hotkey_when_dropped() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
        };

        let modifiers = MOD_NOREPEAT | MOD_CONTROL | MOD_ALT | MOD_SHIFT;
        // F19 is unlikely to be taken by another application. If it is, there is nothing this
        // test can prove about unregistering it, so skip rather than fail unrelated runs.
        let Ok(()) = (unsafe { RegisterHotKey(None, HOTKEY_ID, modifiers, 0x82) }) else {
            return;
        };
        {
            let _guard = ListenerGuard {
                running: Arc::new(AtomicBool::new(true)),
                waker: Waker::new(|| {}),
                notify: false,
                registered: true,
            };
        }
        // Registering the same combination again only succeeds if the guard released it.
        let reused = unsafe { RegisterHotKey(None, HOTKEY_ID, modifiers, 0x82) };
        assert!(
            reused.is_ok(),
            "the listener guard should have unregistered its key"
        );
        if reused.is_ok() {
            // SAFETY: this thread registered the hotkey above.
            unsafe {
                let _ = UnregisterHotKey(None, HOTKEY_ID);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_stalled_recording_combination_restores_the_suspended_key() {
        let _language = crate::i18n::test_support::english();
        let previous = KeyCombo {
            ctrl: true,
            alt: true,
            shift: true,
            virtual_key: 0x84, // F21
        };
        let stalled = KeyCombo {
            ctrl: true,
            alt: true,
            shift: true,
            virtual_key: 0x85, // F22
        };
        let mut service = HotkeyService::new(Waker::new(|| {}));
        assert!(service.rebind(Some(previous)).is_ok());
        assert!(service.rebind(None).is_ok());
        assert_eq!(service.suspended, Some(previous));
        service.stalled.push(StalledListener {
            combo: stalled,
            running: Arc::new(AtomicBool::new(true)),
        });

        assert!(service.rebind(Some(stalled)).is_err());
        assert_eq!(service.active_combo(), Some(previous));
        assert!(service.suspended.is_none());
        assert!(service.is_stalled(stalled));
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
