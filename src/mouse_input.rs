//! Thin wrapper around Windows' `SendInput`.
//!
//! Everything here injects at the current cursor position: the control panel does not ask for
//! coordinates, and moving the mouse is deliberately not part of clicking.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
}

/// Sends a complete press + release pair in one `SendInput` call.
pub fn click(button: MouseButton) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
        };

        let (down, up) = match button {
            MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        };
        send(&[mouse_input(down, 0), mouse_input(up, 0)])
    }

    #[cfg(not(windows))]
    {
        let _ = button;
        Err("Mouse input is currently implemented for Windows only.".to_owned())
    }
}

/// Holds a mouse button down. The caller must always call [`release`] afterwards.
pub fn press(button: MouseButton) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_RIGHTDOWN,
        };

        let flag = match button {
            MouseButton::Left => MOUSEEVENTF_LEFTDOWN,
            MouseButton::Right => MOUSEEVENTF_RIGHTDOWN,
        };
        send(&[mouse_input(flag, 0)])
    }

    #[cfg(not(windows))]
    {
        let _ = button;
        Err("Mouse input is currently implemented for Windows only.".to_owned())
    }
}

/// Releases a button previously held with [`press`].
pub fn release(button: MouseButton) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTUP,
        };

        let flag = match button {
            MouseButton::Left => MOUSEEVENTF_LEFTUP,
            MouseButton::Right => MOUSEEVENTF_RIGHTUP,
        };
        send(&[mouse_input(flag, 0)])
    }

    #[cfg(not(windows))]
    {
        let _ = button;
        Err("Mouse input is currently implemented for Windows only.".to_owned())
    }
}

/// Turns the wheel by `delta`; one notch is `120` (`WHEEL_DELTA`), negative scrolls down.
pub fn wheel(delta: i32) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::MOUSEEVENTF_WHEEL;

        send(&[mouse_input(MOUSEEVENTF_WHEEL, delta)])
    }

    #[cfg(not(windows))]
    {
        let _ = delta;
        Err("Mouse input is currently implemented for Windows only.".to_owned())
    }
}

#[cfg(windows)]
fn mouse_input(
    flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
    mouse_data: i32,
) -> windows::Win32::UI::Input::KeyboardAndMouse::INPUT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_MOUSE, MOUSEINPUT};

    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: mouse_data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

#[cfg(windows)]
fn send(inputs: &[windows::Win32::UI::Input::KeyboardAndMouse::INPUT]) -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::SendInput;

    let expected = inputs.len();
    // SAFETY: `inputs` is a valid slice of initialized INPUT values for the duration of the call.
    let sent = unsafe {
        SendInput(
            inputs,
            std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::INPUT>() as i32,
        )
    };
    if sent as usize == expected {
        Ok(())
    } else {
        let error = std::io::Error::last_os_error();
        Err(format!(
            "SendInput injected {sent} of {expected} events: {error}"
        ))
    }
}
