//! Captures a custom global-hotkey combination from keyboard input.
//!
//! On Windows, Winit/CPUI can fail to deliver keys pressed with Ctrl+Alt together (the pair is
//! treated like AltGr by the Windows keyboard stack), so those combinations never reach CPUI's
//! `Input::shortcuts`. While recording, a small poller therefore reads the real key state with
//! `GetAsyncKeyState`. CPUI's per-frame shortcuts remain as a fallback for input paths the poller
//! cannot see (for example synthetic window messages).
//!
//! Pure modifier presses keep the recorder waiting for a main key. Escape or losing window
//! focus cancels and restores the previous hotkey; the caller removes the old global registration
//! while recording is active. A recorded combination needs Ctrl or Alt plus a supported main key,
//! so Shift-only combinations cannot capture ordinary typing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
#[cfg(windows)]
use std::time::Duration;

use cpui::{Input, Key, KeyCode, Waker, t};

use crate::config::{Hotkey, KeyCombo, is_supported_hotkey_key, named_key_virtual_key};

/// A hint for the status line while recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecorderHint {
    #[default]
    None,
    NeedsModifier,
    UnsupportedKey,
}

/// Result of handling one frame's keyboard input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl PollThread {
    fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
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

/// Virtual keys the recorder can display and register. The poller only looks at these codes, so
/// modifier keys themselves never become a recorded "main key".
#[cfg(windows)]
fn recordable_virtual_keys() -> Vec<u16> {
    let mut keys: Vec<u16> = (0..=u16::from(u8::MAX))
        .filter(|virtual_key| is_supported_hotkey_key(*virtual_key))
        .collect();
    keys.push(VK_ESCAPE);
    keys
}

#[cfg(windows)]
fn spawn_key_poller(sender: Sender<RawKeyEvent>, waker: Waker) -> Result<PollThread, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let thread = thread::Builder::new()
        .name("auto-mouse-key-recording".to_owned())
        .spawn(move || {
            use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

            let state = |virtual_key: u16| -> u16 {
                // SAFETY: GetAsyncKeyState takes a plain virtual-key code.
                unsafe { GetAsyncKeyState(i32::from(virtual_key)) as u16 }
            };
            let down = |virtual_key: u16| state(virtual_key) & 0x8000 != 0;

            let keys = recordable_virtual_keys();
            // Keys already held when recording starts are not a new press; wait for a transition.
            // The baseline call also consumes any "pressed since last call" bit from before
            // recording started.
            let mut was_down = [false; 256];
            for &virtual_key in &keys {
                was_down[usize::from(virtual_key)] = down(virtual_key);
            }

            while !thread_stop.load(Ordering::Acquire) {
                for &virtual_key in &keys {
                    let key_state = state(virtual_key);
                    let index = usize::from(virtual_key);
                    let is_down = key_state & 0x8000 != 0;
                    // The low bit is set when the key was pressed since the previous call, so
                    // even a tap released between two polls is still reported.
                    let pressed_since = key_state & 0x0001 != 0;
                    let newly_pressed = pressed_since || (is_down && !was_down[index]);
                    was_down[index] = is_down;
                    if !newly_pressed {
                        continue;
                    }

                    let event = RawKeyEvent {
                        virtual_key,
                        ctrl: down(0x11),  // VK_CONTROL
                        alt: down(0x12),   // VK_MENU
                        shift: down(0x10), // VK_SHIFT
                    };
                    let _ = sender.send(event);
                    waker.wake();
                    if virtual_key == VK_ESCAPE {
                        return;
                    }
                }
                // Polling only runs while the user is recording a combination.
                thread::sleep(Duration::from_millis(5));
            }
        })
        .map_err(|error| {
            t!("error-start-recorder-thread", detail = error.to_string()).to_string()
        })?;

    Ok(PollThread {
        stop,
        thread: Some(thread),
    })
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
        let keys = recordable_virtual_keys();
        assert!(keys.contains(&0x4B)); // K
        assert!(keys.contains(&VK_ESCAPE));
        for modifier in [0x10, 0x11, 0x12, 0x5B, 0x5C] {
            assert!(!keys.contains(&modifier));
        }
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
