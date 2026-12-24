//! Local wall-clock fields, shared by the scheduler and the startup trigger default.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalNow {
    pub(crate) year: i32,
    pub(crate) month: u8,
    pub(crate) day: u8,
    pub(crate) hour: u8,
    pub(crate) minute: u8,
    pub(crate) second: u8,
    pub(crate) millis: u16,
}

#[cfg(windows)]
pub(crate) fn local_now() -> Option<LocalNow> {
    use windows::Win32::System::SystemInformation::GetLocalTime;

    // SAFETY: GetLocalTime writes a SYSTEMTIME and has no other preconditions.
    let now = unsafe { GetLocalTime() };
    Some(LocalNow {
        year: i32::from(now.wYear),
        month: now.wMonth as u8,
        day: now.wDay as u8,
        hour: now.wHour as u8,
        minute: now.wMinute as u8,
        second: now.wSecond as u8,
        millis: now.wMilliseconds,
    })
}

#[cfg(not(windows))]
pub(crate) fn local_now() -> Option<LocalNow> {
    None
}
