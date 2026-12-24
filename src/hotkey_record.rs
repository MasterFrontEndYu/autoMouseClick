//! Captures a custom global-hotkey combination from keyboard input.
//!
//! On Windows, Winit/CPUI can fail to deliver keys pressed with Ctrl+Alt together (the pair is
//! treated like AltGr by the Windows keyboard stack), so those combinations never reach CPUI's
//! `Input::shortcuts`. While recording, a tiny capture thread therefore installs a low-level
//! keyboard hook (`WH_KEYBOARD_LL`) and reads every main-key press with its modifier state.
//! A hook is used instead of polling `GetAsyncKeyState` so quick taps and a modifier released
//! right after the main key cannot slip between two polls. CPUI's per-frame shortcuts remain as a
//! fallback for input paths the hook cannot see (for example synthetic window messages).
//!
//! Pure modifier presses keep the recorder waiting for a main key. Escape or losing window
//! focus cancels and restores the previous hotkey; the caller removes the old global registration
//! while recording is active. A recorded combination needs Ctrl or Alt plus a supported main key,
//! so Shift-only combinations cannot capture ordinary typing.

#[cfg(windows)]
use std::cell::RefCell;
#[cfg(windows)]
use std::collections::HashSet;
#[cfg(windows)]
use std::sync::Arc;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpui::{Input, Key, KeyCode, Waker, t};

use crate::config::{Hotkey, KeyCombo, is_supported_hotkey_key, named_key_virtual_key};

/// How long stopping the capture thread may wait before the UI gives up and detaches it.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// How long starting a capture thread may wait for the hook to report ready.
#[cfg(windows)]
const START_TIMEOUT: Duration = Duration::from_secs(1);

/// A hint for the status line while recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecorderHint {
    #[default]
    None,
    NeedsModifier,
    UnsupportedKey,
}

/// Result of handling one frame's keyboard input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordEvent {
    /// Still waiting for a supported main key.
    None,
    /// A main key was pressed without Ctrl or Alt; recording continues.
    NeedsModifier,
    /// The key has no supported Windows virtual-key mapping in the active layout; recording
    /// continues.
    UnsupportedKey,
    /// Escape was pressed. Contains the hotkey that was selected before recording began.
    Cancelled(Hotkey),
    /// The Windows capture thread stopped unexpectedly. Contains the hotkey selected before
    /// recording began and a user-facing error.
    Interrupted(Hotkey, String),
    /// A complete combination was captured.
    Recorded(KeyCombo),
}

/// A real key transition reported by the Windows key-state poller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawKeyEvent {
    virtual_key: u16,
    ctrl: bool,
    alt: bool,
    shift: bool,
}

struct PollThread {
    #[cfg(windows)]
    thread_id: u32,
    #[cfg(windows)]
    running: Arc<AtomicBool>,
    /// Shared with the hook callback; clearing it immediately stops the hook from recording or
    /// swallowing keys, even if the capture thread cannot be joined and is left detached.
    #[cfg(windows)]
    capturing: Arc<AtomicBool>,
    /// The installed hook handle, shared with the capture thread so a timed-out capture thread
    /// can still be unhooked immediately from the UI thread.
    #[cfg(windows)]
    hook: Arc<AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

impl PollThread {
    #[cfg(windows)]
    fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
            && self
                .thread
                .as_ref()
                .is_some_and(|thread| !thread.is_finished())
    }

    fn stop(mut self) {
        #[cfg(windows)]
        {
            self.capturing.store(false, Ordering::Release);
        }
        #[cfg(windows)]
        if self.is_running() {
            use windows::Win32::Foundation::{LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;

            // SAFETY: posting a plain stop message to a live capture thread with a message queue
            // has no pointer preconditions; the queue exists before the thread reports ready.
            if let Err(error) = unsafe {
                PostThreadMessageW(self.thread_id, RECORDER_STOP_MESSAGE, WPARAM(0), LPARAM(0))
            } {
                eprintln!("Could not ask the key recorder to stop: {error}");
            }
        }
        if let Some(thread) = self.thread.take()
            && !crate::threading::join_with_timeout(thread, STOP_TIMEOUT)
        {
            // Never block the UI forever on a capture thread that failed to shut down; it is
            // detached and the hook is removed here instead of waiting for that thread to exit.
            eprintln!("The key recorder did not stop within {STOP_TIMEOUT:?}; detaching it");
            #[cfg(windows)]
            unhook_installed(&self.hook);
        }
    }
}

#[derive(Default)]
pub struct HotkeyRecorder {
    /// `Some(previous)` exactly while recording. `previous` is restored when Escape cancels.
    previous: Option<Hotkey>,
    hint: RecorderHint,
    raw_events: Option<Receiver<RawKeyEvent>>,
    poller: Option<PollThread>,
}

impl Drop for HotkeyRecorder {
    fn drop(&mut self) {
        self.stop_listener();
    }
}

impl HotkeyRecorder {
    pub fn is_recording(&self) -> bool {
        self.previous.is_some()
    }

    pub fn hint(&self) -> RecorderHint {
        self.hint
    }

    /// Enters recording mode. `previous` is the selection to restore if the user presses Escape.
    /// A caller must first replace `RecordCustom` with a real selection before starting.
    pub fn start(&mut self, previous: Hotkey) {
        self.stop_listener();
        self.previous = Some(previous);
        self.hint = RecorderHint::None;
    }

    /// Enters recording mode using the real OS key state as well as CPUI's keyboard input.
    /// Used by the window; [`Self::start`] is the input-only version for the unit tests.
    /// If the OS poller thread cannot start, recording is rolled back and the error is returned.
    pub fn start_with_capture(&mut self, previous: Hotkey, waker: Waker) -> Result<(), String> {
        self.start(previous);

        #[cfg(windows)]
        {
            let (sender, receiver) = mpsc::channel();
            match spawn_key_poller(sender, waker) {
                Ok(poller) => {
                    self.raw_events = Some(receiver);
                    self.poller = Some(poller);
                }
                Err(error) => {
                    self.finish();
                    return Err(error);
                }
            }
        }
        #[cfg(not(windows))]
        let _ = waker;
        Ok(())
    }

    /// Cancels an active recording and returns the selection to restore, if any. Used when the
    /// window loses focus so shortcuts typed in other applications are not captured.
    pub fn cancel(&mut self) -> Option<Hotkey> {
        let previous = self.previous?;
        self.finish();
        Some(previous)
    }

    fn stop_listener(&mut self) {
        if let Some(poller) = self.poller.take() {
            poller.stop();
        }
        self.raw_events = None;
    }

    /// Leaves recording mode. Stops the Windows poller before dropping the receiver.
    fn finish(&mut self) {
        self.stop_listener();
        self.previous = None;
        self.hint = RecorderHint::None;
    }

    /// Handles the key presses of one frame. Only call this when recording was already active at
    /// the start of the frame, so the click that selected Custom cannot itself be captured.
    pub fn handle_input(&mut self, input: &Input) -> RecordEvent {
        let Some(previous) = self.previous else {
            return RecordEvent::None;
        };

        #[cfg(windows)]
        if self
            .poller
            .as_ref()
            .is_some_and(|poller| !poller.is_running())
        {
            self.finish();
            return RecordEvent::Interrupted(
                previous,
                t!("error-recorder-interrupted").to_string(),
            );
        }

        // Real key state first: this is the path that catches Ctrl+Alt+key combinations CPUI does
        // not report. Keep the last non-terminal hint if a queued plain key is followed by another
        // key before the next frame.
        let raw_events: Vec<RawKeyEvent> = self
            .raw_events
            .as_ref()
            .map(|events| events.try_iter().collect())
            .unwrap_or_default();
        let mut raw_hint = None;
        for raw in raw_events {
            if raw.virtual_key == VK_ESCAPE {
                self.finish();
                return RecordEvent::Cancelled(previous);
            }

            if !raw.ctrl && !raw.alt {
                self.hint = RecorderHint::NeedsModifier;
                raw_hint = Some(RecordEvent::NeedsModifier);
                continue;
            }

            let combo = KeyCombo {
                ctrl: raw.ctrl,
                alt: raw.alt,
                shift: raw.shift,
                virtual_key: raw.virtual_key,
            };
            if !combo.is_valid() {
                self.hint = RecorderHint::UnsupportedKey;
                raw_hint = Some(RecordEvent::UnsupportedKey);
                continue;
            }
            self.finish();
            return RecordEvent::Recorded(combo);
        }
        if let Some(event) = raw_hint {
            return event;
        }

        // The first non-modifier press of the frame decides the outcome. Pure modifier presses
        // arrive without a CPUI Shortcut (they only update the modifier flags), so the first
        // shortcut here is a real main key.
        let Some(shortcut) = input.shortcuts.first() else {
            return RecordEvent::None;
        };

        // Escape always cancels, with or without modifiers.
        if matches!(shortcut.key, KeyCode::Named(Key::Escape)) {
            self.finish();
            return RecordEvent::Cancelled(previous);
        }

        let modifiers = shortcut.mods;
        if !modifiers.ctrl && !modifiers.alt {
            self.hint = RecorderHint::NeedsModifier;
            return RecordEvent::NeedsModifier;
        }

        let Some(virtual_key) =
            virtual_key(shortcut.key).filter(|virtual_key| is_supported_hotkey_key(*virtual_key))
        else {
            self.hint = RecorderHint::UnsupportedKey;
            return RecordEvent::UnsupportedKey;
        };

        let combo = KeyCombo {
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            shift: modifiers.shift,
            virtual_key,
        };
        self.finish();
        RecordEvent::Recorded(combo)
    }
}

const VK_ESCAPE: u16 = 0x1B;

#[cfg(windows)]
const RECORDER_STOP_MESSAGE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 2;

/// Handed to the low-level hook callback on the capture thread. The callback has no user-data
/// pointer, so the current thread stores its sink here while the hook is installed.
#[cfg(windows)]
struct HookSink {
    sender: Sender<RawKeyEvent>,
    waker: Waker,
    process_id: u32,
    modifiers: ModifierState,
    capturing: Arc<AtomicBool>,
    presses: PressTracker,
}

/// Keeps the physical key-down state separately from the keys whose events this recorder has
/// swallowed. A modifier held before recording started has already delivered its original
/// key-down to the window; its auto-repeat key-downs must therefore neither be recorded nor make
/// the later key-up disappear.
#[cfg(windows)]
#[derive(Debug, Default)]
struct PressTracker {
    down: HashSet<u16>,
    swallowed: HashSet<u16>,
}

#[cfg(windows)]
impl PressTracker {
    fn new(down: HashSet<u16>) -> Self {
        Self {
            down,
            swallowed: HashSet::new(),
        }
    }

    /// Records a key-down and returns `(is_a_new_press, should_swallow)`. An auto-repeat is never
    /// a new press. While recording it is still swallowed so the interface stays inert; after
    /// recording ends only repeats of a key whose original key-down was swallowed stay swallowed.
    fn press(&mut self, virtual_key: u16, capturing: bool, ours: bool) -> (bool, bool) {
        if !self.down.insert(virtual_key) {
            return (
                false,
                ours && (capturing || self.swallowed.contains(&virtual_key)),
            );
        }
        if capturing {
            self.swallowed.insert(virtual_key);
            (true, true)
        } else {
            (true, false)
        }
    }

    /// Records a key-up and returns whether it belongs to a key-down this recorder swallowed.
    fn release(&mut self, virtual_key: u16, ours: bool) -> bool {
        self.down.remove(&virtual_key);
        self.swallowed.remove(&virtual_key) && ours
    }
}

/// Tracks physical modifier transitions in the hook thread. Low-level keyboard hooks run before
/// the asynchronous key state is guaranteed to be updated for the current event, so maintaining
/// the state from the hook's own keydown/keyup stream avoids stale modifier reads.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, Default)]
struct ModifierState {
    left_ctrl: bool,
    right_ctrl: bool,
    generic_ctrl: bool,
    left_alt: bool,
    right_alt: bool,
    generic_alt: bool,
    left_shift: bool,
    right_shift: bool,
    generic_shift: bool,
}

#[cfg(windows)]
impl ModifierState {
    /// Reads the physical modifier state once when the hook is installed so a modifier already
    /// held before recording started is included in the first captured combination. Subsequent
    /// events are maintained by [`Self::update`] from the hook's own key stream.
    fn from_os() -> Self {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

        Self::from_query(|virtual_key| {
            // SAFETY: GetAsyncKeyState takes a plain virtual-key code.
            unsafe { (GetAsyncKeyState(i32::from(virtual_key)) as u16) & 0x8000 != 0 }
        })
    }

    /// Seeds the state from the OS. Only the physical left/right modifier codes are read:
    /// `GetAsyncKeyState(VK_CONTROL)` answers for either side, and seeding the generic flag from
    /// it would leave that flag stuck once the hook's side-specific key-up arrives.
    fn from_query(mut down: impl FnMut(u16) -> bool) -> Self {
        Self {
            left_ctrl: down(0xA2),   // VK_LCONTROL
            right_ctrl: down(0xA3),  // VK_RCONTROL
            generic_ctrl: false,     // only set by a generic hook event
            left_alt: down(0xA4),    // VK_LMENU
            right_alt: down(0xA5),   // VK_RMENU
            generic_alt: false,      // only set by a generic hook event
            left_shift: down(0xA0),  // VK_LSHIFT
            right_shift: down(0xA1), // VK_RSHIFT
            generic_shift: false,    // only set by a generic hook event
        }
    }

    fn update(&mut self, virtual_key: u16, down: bool) {
        match virtual_key {
            0x11 => self.generic_ctrl = down,  // VK_CONTROL
            0xA2 => self.left_ctrl = down,     // VK_LCONTROL
            0xA3 => self.right_ctrl = down,    // VK_RCONTROL
            0x12 => self.generic_alt = down,   // VK_MENU
            0xA4 => self.left_alt = down,      // VK_LMENU
            0xA5 => self.right_alt = down,     // VK_RMENU
            0x10 => self.generic_shift = down, // VK_SHIFT
            0xA0 => self.left_shift = down,    // VK_LSHIFT
            0xA1 => self.right_shift = down,   // VK_RSHIFT
            _ => {}
        }
    }

    fn ctrl(self) -> bool {
        self.left_ctrl || self.right_ctrl || self.generic_ctrl
    }

    fn alt(self) -> bool {
        self.left_alt || self.right_alt || self.generic_alt
    }

    fn shift(self) -> bool {
        self.left_shift || self.right_shift || self.generic_shift
    }
}

#[cfg(windows)]
thread_local! {
    static HOOK_SINK: RefCell<Option<HookSink>> = const { RefCell::new(None) };
}

/// Marks the capture thread alive while `capture_keys` runs. Dropping the guard clears the
/// running flag and wakes the UI even if the thread unwinds after reporting ready, so recording
/// cannot stay stuck waiting for a dead thread. A clean stop disables the wake-up.
#[cfg(windows)]
struct RunningGuard {
    running: Arc<AtomicBool>,
    capturing: Arc<AtomicBool>,
    waker: Waker,
    notify: bool,
}

#[cfg(windows)]
impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.capturing.store(false, Ordering::Release);
        self.running.store(false, Ordering::Release);
        if self.notify {
            self.waker.wake();
        }
    }
}

/// Main keys the hook reports to the recorder. Every non-modifier key is reported so unsupported
/// keys can produce the "key not supported" hint; modifier keys themselves never become a
/// recorded "main key".
#[cfg(windows)]
fn is_reportable_virtual_key(virtual_key: u16) -> bool {
    !matches!(
        virtual_key,
        0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0x5D | 0xA0..=0xA5
    )
}

/// The keys that are physically down when the hook is installed. A key already held at that
/// moment already delivered its key-down earlier, so its first repeat must not be mistaken for a
/// new press.
#[cfg(windows)]
fn keys_down_at_start() -> HashSet<u16> {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

    // 0x01..=0x07 are mouse buttons, which never arrive through this keyboard hook.
    (0x08..=0xFEu16)
        .filter(|&virtual_key| {
            // SAFETY: GetAsyncKeyState takes a plain virtual-key code.
            unsafe { (GetAsyncKeyState(i32::from(virtual_key)) as u16) & 0x8000 != 0 }
        })
        .collect()
}

/// Startup handoff from the capture thread to the UI thread. The shared fields let the UI
/// cancel a startup that missed its deadline even if the thread has not reported its id yet.
#[cfg(windows)]
struct CaptureStart {
    ready: Sender<Result<u32, String>>,
    running: Arc<AtomicBool>,
    capturing: Arc<AtomicBool>,
    hook: Arc<AtomicUsize>,
    thread_id: Arc<AtomicU32>,
    canceled: Arc<AtomicBool>,
}

#[cfg(windows)]
struct HookGuard {
    slot: Arc<AtomicUsize>,
}

#[cfg(windows)]
impl HookGuard {
    fn new(slot: Arc<AtomicUsize>, hook: windows::Win32::UI::WindowsAndMessaging::HHOOK) -> Self {
        slot.store(hook.0 as usize, Ordering::Release);
        Self { slot }
    }
}

#[cfg(windows)]
impl Drop for HookGuard {
    fn drop(&mut self) {
        unhook_installed(&self.slot);
    }
}

/// Removes the installed keyboard hook, taking ownership of the handle atomically so the capture
/// thread and the UI thread cannot both unhook it. `UnhookWindowsHookEx` may be called from any
/// thread, so a timed-out capture thread can still release its hook promptly.
#[cfg(windows)]
fn unhook_installed(slot: &AtomicUsize) {
    use windows::Win32::UI::WindowsAndMessaging::{HHOOK, UnhookWindowsHookEx};

    let raw = slot.swap(0, Ordering::AcqRel);
    if raw != 0 {
        // SAFETY: the handle came from SetWindowsHookExW and the swap guarantees one unhook.
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(raw as *mut core::ffi::c_void));
        }
    }
}

#[cfg(windows)]
fn spawn_key_poller(sender: Sender<RawKeyEvent>, waker: Waker) -> Result<PollThread, String> {
    let (ready_sender, ready) = mpsc::channel::<Result<u32, String>>();
    let running = Arc::new(AtomicBool::new(true));
    let capturing = Arc::new(AtomicBool::new(true));
    let hook = Arc::new(AtomicUsize::new(0));
    let thread_id = Arc::new(AtomicU32::new(0));
    let canceled = Arc::new(AtomicBool::new(false));
    let start = CaptureStart {
        ready: ready_sender,
        running: Arc::clone(&running),
        capturing: Arc::clone(&capturing),
        hook: Arc::clone(&hook),
        thread_id: Arc::clone(&thread_id),
        canceled: Arc::clone(&canceled),
    };
    let thread = thread::Builder::new()
        .name("auto-mouse-key-recording".to_owned())
        .spawn(move || capture_keys(sender, waker, start))
        .map_err(|error| {
            t!("error-start-recorder-thread", detail = error.to_string()).to_string()
        })?;

    match ready.recv_timeout(START_TIMEOUT) {
        Ok(Ok(thread_id)) => Ok(PollThread {
            thread_id,
            running,
            capturing,
            hook,
            thread: Some(thread),
        }),
        Ok(Err(error)) => {
            if !crate::threading::join_with_timeout(thread, START_TIMEOUT) {
                eprintln!("The key recorder did not exit after a failed start; detaching it");
            }
            Err(error)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            if !crate::threading::join_with_timeout(thread, START_TIMEOUT) {
                eprintln!("The key recorder did not report ready; detaching it");
            }
            Err(t!("error-recorder-thread-stopped").to_string())
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // The hook may still be installed by a thread that missed the deadline. Stop it from
            // recording, wake its queue if it has one, and unhook immediately instead of leaving
            // a low-level hook behind if the thread is stuck.
            canceled.store(true, Ordering::SeqCst);
            drop(ready);
            let thread_id = thread_id.load(Ordering::SeqCst);
            if thread_id != 0 {
                use windows::Win32::Foundation::{LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;

                // SAFETY: the capture thread creates its message queue before publishing its id,
                // and posting a plain stop message has no pointer preconditions.
                let _ = unsafe {
                    PostThreadMessageW(thread_id, RECORDER_STOP_MESSAGE, WPARAM(0), LPARAM(0))
                };
            }
            capturing.store(false, Ordering::Release);
            unhook_installed(&hook);
            if !crate::threading::join_with_timeout(thread, START_TIMEOUT) {
                eprintln!(
                    "The key recorder did not become ready within {START_TIMEOUT:?}; detaching it"
                );
            }
            Err(t!("error-recorder-start-timeout").to_string())
        }
    }
}

#[cfg(windows)]
fn capture_keys(sender: Sender<RawKeyEvent>, waker: Waker, start: CaptureStart) {
    use windows::Win32::Foundation::HINSTANCE;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, SetWindowsHookExW, WH_KEYBOARD_LL,
    };

    let CaptureStart {
        ready,
        running,
        capturing,
        hook: hook_slot,
        thread_id: started_thread_id,
        canceled,
    } = start;

    // Create the thread's message queue first so the hook can deliver callbacks immediately and
    // the UI can post the stop message as soon as the thread reports its id.
    let mut message = MSG::default();
    // SAFETY: `message` is valid for the call and no window is needed to create a thread queue.
    unsafe {
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
    }

    let mut guard = RunningGuard {
        running,
        capturing: Arc::clone(&capturing),
        waker: waker.clone(),
        notify: true,
    };
    // SAFETY: GetCurrentThreadId has no preconditions.
    let thread_id = unsafe { GetCurrentThreadId() };
    started_thread_id.store(thread_id, Ordering::SeqCst);
    if canceled.load(Ordering::SeqCst) {
        // The UI gave up before the capture thread reached this point.
        guard.notify = false;
        return;
    }
    // SAFETY: GetCurrentProcessId has no preconditions.
    let process_id = unsafe { GetCurrentProcessId() };
    HOOK_SINK.with(|sink| {
        *sink.borrow_mut() = Some(HookSink {
            sender,
            waker,
            process_id,
            modifiers: ModifierState::from_os(),
            capturing,
            presses: PressTracker::new(keys_down_at_start()),
        });
    });

    let installed = unsafe { GetModuleHandleW(None) }.and_then(|module| {
        // SAFETY: the callback lives in this module and the thread owns a message queue.
        unsafe {
            SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(keyboard_hook),
                Some(HINSTANCE(module.0)),
                0,
            )
        }
    });
    let hook = match installed {
        Ok(hook) => hook,
        Err(error) => {
            HOOK_SINK.with(|sink| *sink.borrow_mut() = None);
            let _ = ready.send(Err(t!(
                "error-install-key-hook",
                detail = error.to_string()
            )
            .to_string()));
            return;
        }
    };
    let _hook_guard = HookGuard::new(hook_slot, hook);

    if ready.send(Ok(thread_id)).is_err() {
        // The UI gave up while the hook was being installed. Drop the guard to remove it.
        HOOK_SINK.with(|sink| *sink.borrow_mut() = None);
        guard.notify = false;
        return;
    }

    loop {
        // SAFETY: `message` is a valid MSG and this thread owns the queue the hook posts to.
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == 0 || result.0 == -1 {
            break;
        }
        if message.message == RECORDER_STOP_MESSAGE {
            guard.notify = false;
            break;
        }
    }

    HOOK_SINK.with(|sink| *sink.borrow_mut() = None);
    // Dropping the hook guard removes the hook. The running guard clears the running flag and,
    // on an unexpected exit, wakes the UI so recording ends immediately and shows an error.
}

/// Whether `window` belongs to this process. A hook callback runs on the capture thread, but the
/// foreground window still identifies whether the user is interacting with this app.
#[cfg(windows)]
fn foreground_belongs_to_process(process_id: u32) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    // SAFETY: both calls take plain window handles and a valid out pointer.
    let window = unsafe { GetForegroundWindow() };
    if window.0.is_null() {
        return false;
    }
    let mut foreground_process = 0u32;
    // SAFETY: `foreground_process` is a valid pointer for the duration of the call.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut foreground_process));
    }
    foreground_process == process_id
}

/// Low-level keyboard hook callback. It reports each recordable main-key press together with the
/// modifier state at that exact moment, and swallows keyboard events while recording so system
/// shortcuts (Alt+F4, Alt+Tab, ...) and the app's own controls cannot react to the captured keys.
#[cfg(windows)]
unsafe extern "system" fn keyboard_hook(
    code: i32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, KBDLLHOOKSTRUCT, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    if code < 0 {
        // SAFETY: the documentation requires passing negative-code events to the next hook.
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let message = wparam.0 as u32;
    let key_down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
    let key_up = message == WM_KEYUP || message == WM_SYSKEYUP;
    if !key_down && !key_up {
        // SAFETY: forward non-key events unchanged.
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    // SAFETY: for a low-level keyboard hook with code >= 0, lparam points to a valid
    // KBDLLHOOKSTRUCT for the duration of this callback.
    let keyboard = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
    let virtual_key = u16::try_from(keyboard.vkCode).ok();

    // Once focus has moved to another application (mouse click on another window), never record
    // or swallow its keyboard input even if this frame has not yet cancelled the recording.
    // The shared `capturing` flag lets the UI stop swallowing immediately when recording ends,
    // even if a stuck capture thread has to be detached.
    let swallow = HOOK_SINK
        .try_with(|sink| {
            let Ok(mut sink) = sink.try_borrow_mut() else {
                return false;
            };
            let Some(sink) = sink.as_mut() else {
                return false;
            };
            let ours = foreground_belongs_to_process(sink.process_id);
            let capturing = ours && sink.capturing.load(Ordering::Acquire);
            let Some(virtual_key) = virtual_key else {
                return key_down && capturing;
            };

            // Track physical modifier transitions even while another app has focus, so a
            // modifier held or released outside this window does not leave a stale flag when
            // focus returns. Only keys pressed inside this app are reported as recordings.
            sink.modifiers.update(virtual_key, key_down);
            if key_down {
                let (is_new_press, swallow) = sink.presses.press(virtual_key, capturing, ours);
                if is_new_press && capturing && is_reportable_virtual_key(virtual_key) {
                    let event = RawKeyEvent {
                        virtual_key,
                        ctrl: sink.modifiers.ctrl(),
                        alt: sink.modifiers.alt(),
                        shift: sink.modifiers.shift(),
                    };
                    let _ = sink.sender.send(event);
                    sink.waker.wake();
                }
                swallow
            } else {
                // Only swallow the matching key-up for a key-down that was actually swallowed.
                // Keys already held before recording started keep their normal key-up, so the
                // foreground window cannot be left with a stuck modifier.
                sink.presses.release(virtual_key, ours)
            }
        })
        .unwrap_or(false);

    if swallow {
        // Swallow key events while recording, including modifier keys and matching key-ups, so
        // system shortcuts (Alt+F4, Alt+Tab, ...) and the app's controls cannot react.
        LRESULT(1)
    } else {
        // SAFETY: forward events for other applications unchanged.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

fn virtual_key(key: KeyCode) -> Option<u16> {
    match key {
        KeyCode::Char(ch) => character_virtual_key(ch),
        KeyCode::Named(key) => named_key_virtual_key(key),
    }
}

#[cfg(windows)]
fn character_virtual_key(ch: char) -> Option<u16> {
    use windows::Win32::UI::Input::KeyboardAndMouse::VkKeyScanW;

    // VkKeyScanW only knows characters representable in the current keyboard layout. It returns
    // -1 when the layout cannot type the character. The low byte is the virtual key; the high
    // byte describes shift states, which we already have from CPUI's actual modifier state.
    let code = u16::try_from(u32::from(ch)).ok()?;
    // SAFETY: VkKeyScanW has no pointer arguments or other preconditions.
    let scan = unsafe { VkKeyScanW(code) };
    if scan == -1 {
        None
    } else {
        Some((scan as u16) & 0x00FF)
    }
}

#[cfg(not(windows))]
fn character_virtual_key(ch: char) -> Option<u16> {
    if ch.is_ascii_alphanumeric() {
        Some(ch.to_ascii_uppercase() as u16)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::Shortcut;

    fn press(shortcuts: &[Shortcut]) -> Input {
        let mut input = Input::default();
        input.shortcuts.extend_from_slice(shortcuts);
        input
    }

    fn combo(ctrl: bool, alt: bool, shift: bool, virtual_key: u16) -> KeyCombo {
        KeyCombo {
            ctrl,
            alt,
            shift,
            virtual_key,
        }
    }

    #[test]
    fn captures_a_modified_letter_as_a_custom_combo_and_formats_it() {
        let mut recorder = HotkeyRecorder::default();
        recorder.start(Hotkey::F1);
        let input = press(&[Shortcut::new('k').ctrl().alt()]);

        let event = recorder.handle_input(&input);
        assert_eq!(event, RecordEvent::Recorded(combo(true, true, false, 0x4B)));
        let RecordEvent::Recorded(captured) = event else {
            unreachable!();
        };
        assert_eq!(captured.to_string(), "Ctrl+Alt+K");
        assert!(!recorder.is_recording());

        let shift = combo(false, true, true, 0x31);
        assert_eq!(shift.to_string(), "Alt+Shift+1");
    }

    #[test]
    fn captures_named_keys_such_as_function_keys() {
        let mut recorder = HotkeyRecorder::default();
        recorder.start(Hotkey::F1);
        let input = press(&[Shortcut::new(Key::F8).ctrl().shift()]);

        assert_eq!(
            recorder.handle_input(&input),
            RecordEvent::Recorded(combo(true, false, true, 0x77))
        );
    }

    #[test]
    fn a_plain_key_asks_for_a_modifier_and_keeps_recording() {
        let mut recorder = HotkeyRecorder::default();
        recorder.start(Hotkey::F1);
        let input = press(&[Shortcut::new('k')]);

        assert_eq!(recorder.handle_input(&input), RecordEvent::NeedsModifier);
        assert_eq!(recorder.hint(), RecorderHint::NeedsModifier);
        assert!(recorder.is_recording());

        let input = press(&[Shortcut::new('k').ctrl()]);
        assert_eq!(
            recorder.handle_input(&input),
            RecordEvent::Recorded(combo(true, false, false, 0x4B))
        );
    }

    #[test]
    fn escape_cancels_and_returns_the_selection_to_restore() {
        let previous = Hotkey::Custom(combo(true, false, false, 0x41));
        let mut recorder = HotkeyRecorder::default();
        recorder.start(previous);

        let event = recorder.handle_input(&press(&[Shortcut::new(Key::Escape)]));
        assert_eq!(event, RecordEvent::Cancelled(previous));
        assert!(!recorder.is_recording());
        assert_eq!(recorder.hint(), RecorderHint::None);
    }

    #[test]
    fn cancel_restores_the_previous_selection_and_stops_recording() {
        let previous = Hotkey::Custom(combo(true, false, false, 0x41));
        let mut recorder = HotkeyRecorder::default();
        recorder.start(previous);
        assert_eq!(recorder.cancel(), Some(previous));
        assert!(!recorder.is_recording());
        assert_eq!(recorder.hint(), RecorderHint::None);
        assert_eq!(recorder.cancel(), None);
    }

    #[test]
    fn shift_only_combinations_keep_recording_and_ask_for_ctrl_or_alt() {
        let mut recorder = HotkeyRecorder::default();
        recorder.start(Hotkey::F1);
        let input = press(&[Shortcut::new('K').shift()]);
        assert_eq!(recorder.handle_input(&input), RecordEvent::NeedsModifier);
        assert_eq!(recorder.hint(), RecorderHint::NeedsModifier);
        assert!(recorder.is_recording());

        let (sender, receiver) = mpsc::channel();
        recorder.raw_events = Some(receiver);
        sender
            .send(RawKeyEvent {
                virtual_key: 0x4B,
                ctrl: false,
                alt: false,
                shift: true,
            })
            .unwrap();
        assert_eq!(
            recorder.handle_input(&Input::default()),
            RecordEvent::NeedsModifier
        );
        assert!(recorder.is_recording());
    }

    #[test]
    fn raw_unsupported_main_keys_keep_recording() {
        let mut recorder = HotkeyRecorder::default();
        recorder.start(Hotkey::F1);
        let (sender, receiver) = mpsc::channel();
        recorder.raw_events = Some(receiver);
        sender
            .send(RawKeyEvent {
                virtual_key: 0x10, // Shift as a main key
                ctrl: true,
                alt: false,
                shift: false,
            })
            .unwrap();
        assert_eq!(
            recorder.handle_input(&Input::default()),
            RecordEvent::UnsupportedKey
        );
        assert_eq!(recorder.hint(), RecorderHint::UnsupportedKey);
        assert!(recorder.is_recording());

        // Numpad 5 is a real main key the hook reports, but it cannot be a hotkey's main key.
        sender
            .send(RawKeyEvent {
                virtual_key: 0x65,
                ctrl: true,
                alt: false,
                shift: false,
            })
            .unwrap();
        assert_eq!(
            recorder.handle_input(&Input::default()),
            RecordEvent::UnsupportedKey
        );
        assert!(recorder.is_recording());
    }

    #[test]
    fn input_is_ignored_when_the_recorder_is_idle() {
        let mut recorder = HotkeyRecorder::default();
        let input = press(&[Shortcut::new('k').ctrl()]);
        assert_eq!(recorder.handle_input(&input), RecordEvent::None);
        assert_eq!(recorder.hint(), RecorderHint::None);
    }

    #[test]
    fn raw_key_state_captures_ctrl_alt_even_with_empty_cpui_input() {
        let mut recorder = HotkeyRecorder::default();
        recorder.start(Hotkey::F1);
        let (sender, receiver) = mpsc::channel();
        recorder.raw_events = Some(receiver);
        sender
            .send(RawKeyEvent {
                virtual_key: 0x4B,
                ctrl: true,
                alt: true,
                shift: false,
            })
            .unwrap();

        // This is the situation reproduced with a real Ctrl+Alt+K press: the poller sees it,
        // while CPUI's Input has no shortcut and no text.
        let event = recorder.handle_input(&Input::default());
        assert_eq!(event, RecordEvent::Recorded(combo(true, true, false, 0x4B)));
        assert!(!recorder.is_recording());
    }

    #[test]
    fn raw_plain_key_keeps_recording_and_raw_escape_cancels() {
        let mut recorder = HotkeyRecorder::default();
        recorder.start(Hotkey::F1);
        let (sender, receiver) = mpsc::channel();
        recorder.raw_events = Some(receiver);

        sender
            .send(RawKeyEvent {
                virtual_key: 0x4B,
                ctrl: false,
                alt: false,
                shift: false,
            })
            .unwrap();
        assert_eq!(
            recorder.handle_input(&Input::default()),
            RecordEvent::NeedsModifier
        );
        assert!(recorder.is_recording());

        sender
            .send(RawKeyEvent {
                virtual_key: VK_ESCAPE,
                ctrl: false,
                alt: false,
                shift: false,
            })
            .unwrap();
        assert_eq!(
            recorder.handle_input(&Input::default()),
            RecordEvent::Cancelled(Hotkey::F1)
        );
        assert!(!recorder.is_recording());
    }

    #[cfg(windows)]
    #[test]
    fn key_poller_watches_main_keys_but_never_modifier_keys() {
        assert!(is_reportable_virtual_key(0x4B)); // K
        assert!(is_reportable_virtual_key(VK_ESCAPE));
        // Unsupported keys must still be reported so the UI can say they are not supported.
        assert!(is_reportable_virtual_key(0x2C)); // PrintScreen
        assert!(is_reportable_virtual_key(0x65)); // Numpad 5
        for modifier in [0x10, 0x11, 0x12, 0x5B, 0x5C] {
            assert!(!is_reportable_virtual_key(modifier));
        }
    }

    #[cfg(windows)]
    #[test]
    fn modifiers_held_at_start_are_cleared_by_their_physical_key_up() {
        // Nothing but the physical left Ctrl was down when the hook was installed. The old
        // snapshot also seeded the generic Ctrl flag, which the side-specific key-up never
        // cleared, so Ctrl stayed logically held for the rest of the recording.
        let mut modifiers = ModifierState::from_query(|virtual_key| virtual_key == 0xA2);
        assert!(modifiers.ctrl());
        assert!(!modifiers.alt() && !modifiers.shift());

        modifiers.update(0xA2, false); // VK_LCONTROL key-up from the hook
        assert!(!modifiers.ctrl());
    }

    #[cfg(windows)]
    #[test]
    fn every_seeded_modifier_is_cleared_when_all_of_its_physical_keys_are_released() {
        let mut modifiers = ModifierState::from_query(|_| true);
        assert!(modifiers.ctrl() && modifiers.alt() && modifiers.shift());
        for key in [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5] {
            modifiers.update(key, false);
        }
        assert!(!modifiers.ctrl() && !modifiers.alt() && !modifiers.shift());
    }

    #[cfg(windows)]
    #[test]
    fn auto_repeat_of_a_key_held_before_recording_is_not_treated_as_a_new_press() {
        let mut presses = PressTracker::new(HashSet::from([0xA2])); // left Ctrl held before start

        // Auto-repeat while recording: not a new press and swallowed so the interface stays
        // inert, but not remembered as a swallowed press: its real key-down already reached the
        // window, so its key-up is forwarded normally too.
        assert_eq!(presses.press(0xA2, true, true), (false, true));
        // Once recording ends the held key's repeats are forwarded again, keeping the stream
        // balanced for the window that saw the original key-down.
        assert_eq!(presses.press(0xA2, false, true), (false, false));
        assert!(!presses.release(0xA2, true));

        // A key pressed while recording is swallowed: repeats and the key-up pair with it.
        assert_eq!(presses.press(0x4B, true, true), (true, true));
        assert_eq!(presses.press(0x4B, true, true), (false, true));
        assert!(presses.release(0x4B, true));
    }

    #[cfg(windows)]
    #[test]
    fn repeats_of_a_key_swallowed_while_recording_stay_swallowed_after_recording_ends() {
        let mut presses = PressTracker::default();
        assert_eq!(presses.press(0x4B, true, true), (true, true));
        // The recording has ended but the key is still physically held.
        assert_eq!(presses.press(0x4B, false, true), (false, true));
        assert!(presses.release(0x4B, true));
        assert_eq!(presses.press(0x4B, false, true), (true, false));
    }

    #[cfg(windows)]
    #[test]
    fn capture_thread_installs_the_hook_and_stops_on_request() {
        let mut recorder = HotkeyRecorder::default();
        recorder
            .start_with_capture(Hotkey::F1, Waker::new(|| {}))
            .unwrap();
        assert!(recorder.is_recording());
        assert!(recorder.poller.is_some());
        let poller = recorder.poller.as_ref().unwrap();
        let capturing = Arc::clone(&poller.capturing);
        let hook = Arc::clone(&poller.hook);
        assert!(capturing.load(Ordering::Acquire));
        assert_ne!(hook.load(Ordering::Acquire), 0);

        // Cancelling finishes the recording, disables the hook immediately and joins the thread.
        assert_eq!(recorder.cancel(), Some(Hotkey::F1));
        assert!(!recorder.is_recording());
        assert!(recorder.poller.is_none());
        assert!(!capturing.load(Ordering::Acquire));
        assert_eq!(hook.load(Ordering::Acquire), 0);
    }

    #[cfg(windows)]
    #[test]
    fn modifier_state_follows_keydown_and_keyup_events() {
        let mut modifiers = ModifierState::default();
        modifiers.update(0xA2, true); // left Ctrl
        modifiers.update(0xA4, true); // left Alt
        assert!(modifiers.ctrl() && modifiers.alt() && !modifiers.shift());

        // Releasing a modifier does not clear another one.
        modifiers.update(0xA2, false);
        assert!(!modifiers.ctrl() && modifiers.alt());
        modifiers.update(0xA4, false);
        assert!(!modifiers.alt());

        // Generic and right-side codes are tracked too.
        modifiers.update(0x11, true);
        modifiers.update(0xA1, true);
        assert!(modifiers.ctrl() && modifiers.shift());
        modifiers.update(0x11, false);
        modifiers.update(0xA1, false);
        assert!(!modifiers.ctrl() && !modifiers.shift());
    }

    #[cfg(windows)]
    #[test]
    fn a_capture_thread_that_exited_reports_an_interruption() {
        let previous = Hotkey::F1;
        let mut recorder = HotkeyRecorder::default();
        recorder.start(previous);
        let thread = thread::spawn(|| {});
        while !thread.is_finished() {
            thread::yield_now();
        }
        recorder.poller = Some(PollThread {
            thread_id: 0,
            running: Arc::new(AtomicBool::new(false)),
            capturing: Arc::new(AtomicBool::new(false)),
            hook: Arc::new(AtomicUsize::new(0)),
            thread: Some(thread),
        });

        let event = recorder.handle_input(&Input::default());
        assert!(matches!(
            event,
            RecordEvent::Interrupted(hotkey, _) if hotkey == previous
        ));
        assert!(!recorder.is_recording());
        assert!(recorder.poller.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn an_unmappable_character_keeps_recording_and_reports_the_problem() {
        let mut recorder = HotkeyRecorder::default();
        recorder.start(Hotkey::F1);
        let input = press(&[Shortcut::new('\u{00E9}').ctrl()]);

        assert_eq!(recorder.handle_input(&input), RecordEvent::UnsupportedKey);
        assert_eq!(recorder.hint(), RecorderHint::UnsupportedKey);
        assert!(recorder.is_recording());
    }

    #[test]
    fn modifiers_are_recorded_independently_of_the_main_key() {
        let mut recorder = HotkeyRecorder::default();
        recorder.start(Hotkey::F1);
        let all = press(&[Shortcut::new('a').ctrl().alt().shift()]);
        assert_eq!(
            recorder.handle_input(&all),
            RecordEvent::Recorded(combo(true, true, true, 0x41))
        );
        assert_eq!(
            combo(true, true, true, 0x41).to_string(),
            "Ctrl+Alt+Shift+A"
        );
    }

    #[test]
    fn preset_hotkeys_resolve_to_their_virtual_keys() {
        assert_eq!(
            Hotkey::F1.key_combo(),
            Some(combo(false, false, false, 0x70))
        );
        assert_eq!(
            Hotkey::End.key_combo(),
            Some(combo(false, false, false, 0x23))
        );
        assert_eq!(Hotkey::RecordCustom.key_combo(), None);
        let custom = combo(true, false, false, 0x4B);
        assert_eq!(Hotkey::Custom(custom).key_combo(), Some(custom));
    }
}
