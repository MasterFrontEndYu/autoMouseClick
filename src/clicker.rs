//! The clicking engine, kept separate from the immediate-mode interface.
//!
//! A click job runs on its own thread so the UI can still draw and respond to Stop while a
//! long job is in progress. Cancellation is a dropped channel: the worker blocks in
//! `recv_timeout`, so both the wait between clicks and a very long schedule wait wake up at once.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpui::{Date, Time, Waker};

use crate::config::{ClickConfig, ScriptMode};
use crate::mouse_input::{self, MouseButton, WHEEL_DELTA};
use crate::script::{Script, Step};

/// Time given to move the pointer away after Start is clicked. The global hotkey skips it.
pub const BUTTON_START_DELAY: Duration = Duration::from_secs(3);

/// Windows' 0.8–1.2 interval multiplier for Random jitter.
const JITTER_MIN: f64 = 0.8;
const JITTER_SPAN: f64 = 0.4;

/// A snapshot of everything a worker needs. Changing the controls after Start does not alter
/// the job that is already running.
#[derive(Debug, Clone)]
pub struct ClickTask {
    pub mode: ScriptMode,
    pub interval: Duration,
    pub count: u32,
    pub random_jitter: bool,
    pub schedule: Option<(Date, Time)>,
    pub program_path: String,
    /// Present only for [`ScriptMode::Custom`]. The script is loaded and parsed before the
    /// worker starts, so a bad file cannot leave a half-finished job behind.
    pub script: Option<Script>,
    start_delay: Duration,
}

impl ClickTask {
    /// Snapshots the form. For Custom scripts this also loads and validates the chosen file, so
    /// changing the form or the file afterwards cannot affect the job that is about to run.
    pub fn from_config(config: &ClickConfig) -> Result<Self, String> {
        let script = if config.script_mode == ScriptMode::Custom {
            let path = config.script_file.trim();
            if path.is_empty() {
                return Err("Choose a script file first.".to_owned());
            }
            Some(Script::load(path)?)
        } else {
            None
        };

        let task = Self {
            mode: config.script_mode,
            interval: Duration::from_millis(u64::from(config.interval)),
            count: config.click_count,
            random_jitter: config.random_jitter,
            schedule: config.trigger_date.zip(config.trigger_time),
            program_path: config.program_path.clone(),
            script,
            start_delay: Duration::ZERO,
        };
        task.validate()?;
        Ok(task)
    }

    pub fn validate(&self) -> Result<(), String> {
        match self.mode {
            ScriptMode::LeftClick
            | ScriptMode::RightClick
            | ScriptMode::ScrollUp
            | ScriptMode::ScrollDown => {
                if self.interval.is_zero() {
                    return Err("Interval must be greater than zero.".to_owned());
                }
                if self.count == 0 {
                    return Err("Click count must be greater than zero.".to_owned());
                }
                Ok(())
            }
            ScriptMode::LeftHold | ScriptMode::RightHold => Ok(()),
            ScriptMode::LaunchProgram => {
                if self.program_path.trim().is_empty() {
                    return Err("Choose a program to launch first.".to_owned());
                }
                Ok(())
            }
            ScriptMode::Custom => {
                if self.script.is_some() {
                    Ok(())
                } else {
                    Err("The custom script has not been loaded.".to_owned())
                }
            }
        }
    }
}

/// What a finished worker tells the interface thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobReport {
    /// Successful units of work: clicks/notches for built-in modes, or executed script
    /// commands (including waits and moves) for Custom.
    pub completed: u32,
    pub cancelled: bool,
    pub error: Option<String>,
}

impl JobReport {
    fn finished(completed: u32) -> Self {
        Self {
            completed,
            cancelled: false,
            error: None,
        }
    }

    fn cancelled(completed: u32) -> Self {
        Self {
            completed,
            cancelled: true,
            error: None,
        }
    }

    fn failed(completed: u32, error: impl Into<String>) -> Self {
        Self {
            completed,
            cancelled: false,
            error: Some(error.into()),
        }
    }
}

struct Job {
    /// Dropping this sender turns the worker's `recv_timeout` into a cancellation. It also
    /// wakes a worker sleeping on the next click or on a future scheduled time.
    cancel: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// Owns at most one click job. It lives on the UI thread; the worker is behind a channel and
/// a wake callback.
pub struct Automation {
    job: Option<Job>,
    events: Option<Receiver<JobReport>>,
    event_sender: Option<Sender<JobReport>>,
}

impl Default for Automation {
    fn default() -> Self {
        Self::new()
    }
}

impl Automation {
    pub fn new() -> Self {
        let (event_sender, events) = mpsc::channel();
        Self {
            job: None,
            events: Some(events),
            event_sender: Some(event_sender),
        }
    }

    pub fn is_active(&self) -> bool {
        self.job.is_some()
    }

    /// Starts a job. `delay` is zero for the hotkey and three seconds for the button.
    pub fn start(
        &mut self,
        config: &ClickConfig,
        waker: Waker,
        delay: Duration,
    ) -> Result<(), String> {
        if self.job.is_some() {
            return Err("A click job is already running.".to_owned());
        }

        let mut task = ClickTask::from_config(config)?;
        task.start_delay = delay;

        let (cancel, cancel_rx) = mpsc::channel::<()>();
        let events = self
            .event_sender
            .as_ref()
            .ok_or_else(|| "The click engine is unavailable.".to_owned())?
            .clone();
        let worker_waker = waker.clone();
        let thread = thread::Builder::new()
            .name("auto-mouse-click".to_owned())
            .spawn(move || {
                let report = execute(task, &cancel_rx);
                // If the interface was dropped, there is nobody left to notify.
                let _ = events.send(report);
                worker_waker.wake();
            })
            .map_err(|error| format!("Could not start the click thread: {error}"))?;

        self.job = Some(Job {
            cancel: Some(cancel),
            thread: Some(thread),
        });
        // The button was drawn before it was clicked; wake once so it is redrawn as Stop.
        waker.wake();
        Ok(())
    }

    /// Asks the worker to stop. The job stays active until its final report is collected, so a
    /// second Start cannot overlap a worker that is still releasing a held button.
    pub fn stop(&mut self) {
        if let Some(job) = self.job.as_mut() {
            job.cancel.take();
        }
    }

    /// Collects a finished worker, if there is one, and joins its thread. Call this in
    /// `App::update`, which is where the worker's waker brings us.
    pub fn poll(&mut self) -> Option<JobReport> {
        let events = self.events.as_ref()?;

        let mut last = None;
        while let Ok(report) = events.try_recv() {
            if let Some(mut job) = self.job.take() {
                drop(job.cancel.take());
                if let Some(thread) = job.thread.take() {
                    let _ = thread.join();
                }
            }
            last = Some(report);
        }
        last
    }
}

impl Drop for Automation {
    fn drop(&mut self) {
        if let Some(mut job) = self.job.take() {
            // Dropping the sender cancels, and joining gives a held button time to be released.
            drop(job.cancel.take());
            if let Some(thread) = job.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

fn execute(task: ClickTask, cancel: &Receiver<()>) -> JobReport {
    // A button start waits three seconds; a hotkey start has start_delay == zero.
    if !wait_for(cancel, task.start_delay) {
        return JobReport::cancelled(0);
    }

    // The schedule is absolute wall-clock time. Compute what remains after the countdown, so a
    // schedule that passed during those three seconds fires immediately.
    let schedule_wait = local_now()
        .map(|now| remaining_until(task.schedule, now))
        .unwrap_or(Duration::ZERO);
    if !wait_for(cancel, schedule_wait) {
        return JobReport::cancelled(0);
    }

    match task.mode {
        ScriptMode::LeftClick => run_repeated(Repeat::Click(MouseButton::Left), &task, cancel),
        ScriptMode::RightClick => run_repeated(Repeat::Click(MouseButton::Right), &task, cancel),
        ScriptMode::ScrollUp => run_repeated(Repeat::Wheel(WHEEL_DELTA), &task, cancel),
        ScriptMode::ScrollDown => run_repeated(Repeat::Wheel(-WHEEL_DELTA), &task, cancel),
        ScriptMode::LeftHold => run_hold(MouseButton::Left, cancel),
        ScriptMode::RightHold => run_hold(MouseButton::Right, cancel),
        ScriptMode::LaunchProgram => match launch_program(task.program_path.trim()) {
            Ok(()) => JobReport::finished(1),
            Err(error) => JobReport::failed(0, error),
        },
        ScriptMode::Custom => match task.script.as_ref() {
            Some(script) => run_script(script, cancel),
            None => JobReport::failed(0, "The custom script has not been loaded."),
        },
    }
}

enum Repeat {
    Click(MouseButton),
    Wheel(i32),
}

impl Repeat {
    fn send(&self) -> Result<(), String> {
        match self {
            Self::Click(button) => mouse_input::click(*button),
            Self::Wheel(delta) => mouse_input::wheel(*delta),
        }
    }
}

/// Normal clicks and wheel ticks: inject one event, then wait a (possibly jittered) interval.
/// A long press is not here: it holds until the user stops the job.
fn run_repeated(action: Repeat, task: &ClickTask, cancel: &Receiver<()>) -> JobReport {
    let mut rng = Rng::new();
    let mut completed = 0;

    for index in 0..task.count {
        if let Err(error) = action.send() {
            return JobReport::failed(completed, error);
        }
        completed += 1;

        // There is nothing left to wait for after the last click.
        if index + 1 < task.count {
            let delay = task.next_delay(&mut rng);
            if !wait_for(cancel, delay) {
                return JobReport::cancelled(completed);
            }
        }
    }

    JobReport::finished(completed)
}

/// Press and hold until stopped, then always release. Like the original tool, a long press runs
/// until Stop is pressed; the click count and interval do not apply to this mode.
fn run_hold(button: MouseButton, cancel: &Receiver<()>) -> JobReport {
    if let Err(error) = mouse_input::press(button) {
        return JobReport::failed(0, error);
    }

    // The controller cancels by dropping the sender; no value is ever sent on this channel.
    let _ = cancel.recv();

    match mouse_input::release(button) {
        Ok(()) => JobReport::cancelled(0),
        Err(error) => JobReport::failed(0, format!("Could not release the mouse button: {error}")),
    }
}

/// Runs a parsed custom script once, from top to bottom. Every script is self-timed through
/// its `delay` and `repeat` commands, so the form's interval, count and jitter are not used.
/// Cancellation is checked before every command and while waiting, which also covers loops
/// made only of instant actions such as clicks and moves.
fn run_script(script: &Script, cancel: &Receiver<()>) -> JobReport {
    let mut held = HeldButtons::default();
    let mut completed = 0u32;
    let outcome = run_steps(script.steps(), cancel, &mut held, &mut completed);

    let unfinished = held.any();
    let release_error = held.release_all().err();
    match outcome {
        Ok(()) => {
            if let Some(error) = release_error {
                JobReport::failed(
                    completed,
                    format!("Could not release a held mouse button: {error}"),
                )
            } else if unfinished {
                JobReport::failed(
                    completed,
                    "The script ended with a mouse button still held. Add the matching left_up or right_up.".to_owned(),
                )
            } else {
                JobReport::finished(completed)
            }
        }
        Err(ScriptStop::Cancelled) => JobReport {
            completed,
            cancelled: true,
            error: release_error
                .map(|error| format!("Could not release a held mouse button after Stop: {error}")),
        },
        Err(ScriptStop::Failed(error)) => {
            let error = match release_error {
                Some(release_error) => format!(
                    "{error} Also, a held mouse button could not be released: {release_error}"
                ),
                None => error,
            };
            JobReport::failed(completed, error)
        }
    }
}

enum ScriptStop {
    Cancelled,
    Failed(String),
}

fn run_steps(
    steps: &[Step],
    cancel: &Receiver<()>,
    held: &mut HeldButtons,
    completed: &mut u32,
) -> Result<(), ScriptStop> {
    for step in steps {
        if is_cancelled(cancel) {
            return Err(ScriptStop::Cancelled);
        }

        match step {
            Step::Delay(duration) => {
                if !wait_for(cancel, *duration) {
                    return Err(ScriptStop::Cancelled);
                }
            }
            Step::MoveTo { x, y } => {
                mouse_input::move_to(*x, *y).map_err(ScriptStop::Failed)?;
            }
            Step::Click(button) => {
                // A click sends both down and up. It would silently release a button held by
                // an earlier *_down command without updating that state, so reject the mix.
                if held.is_held(*button) {
                    return Err(ScriptStop::Failed(format!(
                        "{}_click cannot run while the {} button is held. Release it with {}_up first.",
                        button_name(*button),
                        button_name(*button),
                        button_name(*button),
                    )));
                }
                mouse_input::click(*button).map_err(ScriptStop::Failed)?;
            }
            Step::Press(button) => {
                held.press(*button).map_err(ScriptStop::Failed)?;
            }
            Step::Release(button) => {
                held.release(*button).map_err(ScriptStop::Failed)?;
            }
            Step::Scroll { up, notches } => {
                let notches = i32::try_from(*notches)
                    .map_err(|_| ScriptStop::Failed("Scroll amount is too large.".to_owned()))?;
                let delta = notches
                    .checked_mul(WHEEL_DELTA)
                    .ok_or_else(|| ScriptStop::Failed("Scroll amount is too large.".to_owned()))?;
                let delta = if *up { delta } else { -delta };
                mouse_input::wheel(delta).map_err(ScriptStop::Failed)?;
            }
            Step::Repeat { times, body } => {
                for _ in 0..*times {
                    if is_cancelled(cancel) {
                        return Err(ScriptStop::Cancelled);
                    }
                    run_steps(body, cancel, held, completed)?;
                }
                // A repeat block is structure, not a unit of work; its body updates the count.
                continue;
            }
        }
        *completed = (*completed).saturating_add(1);
    }
    Ok(())
}

fn is_cancelled(cancel: &Receiver<()>) -> bool {
    match cancel.try_recv() {
        Ok(()) | Err(mpsc::TryRecvError::Disconnected) => true,
        Err(mpsc::TryRecvError::Empty) => false,
    }
}

fn button_name(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
    }
}

/// Tracks buttons pressed by `*_down` so every exit path (normal end, cancellation or an input
/// error) releases them. Methods only change a flag after the corresponding Windows call
/// succeeds; `Drop` is the final safety net if the script thread unwinds.
#[derive(Default)]
struct HeldButtons {
    left: bool,
    right: bool,
}

impl HeldButtons {
    fn is_held(&self, button: MouseButton) -> bool {
        match button {
            MouseButton::Left => self.left,
            MouseButton::Right => self.right,
        }
    }

    fn set(&mut self, button: MouseButton, held: bool) {
        match button {
            MouseButton::Left => self.left = held,
            MouseButton::Right => self.right = held,
        }
    }

    fn any(&self) -> bool {
        self.left || self.right
    }

    fn press(&mut self, button: MouseButton) -> Result<(), String> {
        if self.is_held(button) {
            return Err(format!(
                "{}_down cannot run while the {} button is already held.",
                button_name(button),
                button_name(button)
            ));
        }
        mouse_input::press(button)?;
        self.set(button, true);
        Ok(())
    }

    fn release(&mut self, button: MouseButton) -> Result<(), String> {
        if !self.is_held(button) {
            return Err(format!(
                "{}_up has no matching {}_down.",
                button_name(button),
                button_name(button)
            ));
        }
        mouse_input::release(button)?;
        self.set(button, false);
        Ok(())
    }

    /// Releases anything still held. Both buttons are attempted even when one call fails, so a
    /// failure on one does not keep the other button down. The flag stays set on failure and
    /// `Drop` retries it.
    fn release_all(&mut self) -> Result<(), String> {
        let mut first_error = None;
        for button in [MouseButton::Left, MouseButton::Right] {
            if self.is_held(button) {
                match mouse_input::release(button) {
                    Ok(()) => self.set(button, false),
                    Err(error) => {
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

impl Drop for HeldButtons {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

impl ClickTask {
    fn next_delay(&self, rng: &mut Rng) -> Duration {
        if !self.random_jitter {
            return self.interval;
        }
        let factor = JITTER_MIN + rng.unit() * JITTER_SPAN;
        let millis = (self.interval.as_secs_f64() * 1000.0 * factor).round() as u64;
        Duration::from_millis(millis)
    }
}

/// Waits until `duration` has elapsed. Returns `true` on timeout and `false` when cancelled.
fn wait_for(cancel: &Receiver<()>, duration: Duration) -> bool {
    if duration.is_zero() {
        return true;
    }

    let Some(deadline) = Instant::now().checked_add(duration) else {
        // Only reachable for an extraordinarily distant schedule. Wake periodically so Stop
        // still works without ever overflowing the platform timer.
        loop {
            match cancel.recv_timeout(Duration::from_secs(3600)) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return false,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
    };

    loop {
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        match cancel.recv_timeout(deadline.saturating_duration_since(now)) {
            // `Ok` is not used by Automation::stop (it drops the sender), but treating it as
            // cancellation keeps the helper correct for any future caller.
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return false,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        }
    }
}

/// Small, seedable xorshift generator: enough for an interval jitter and no extra dependency.
struct Rng(u64);

impl Rng {
    fn new() -> Self {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);
        let seed = time ^ SEQUENCE.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
        Self(if seed == 0 {
            0xD1B5_4A32_D192_ED03
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in [0, 1).
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The date/time fields of the local clock, in the same calendar as CPUI's `Date` / `Time`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LocalNow {
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    millis: u16,
}

#[cfg(windows)]
fn local_now() -> Option<LocalNow> {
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
fn local_now() -> Option<LocalNow> {
    None
}

/// How long from the local wall-clock `now` until the configured minute. A time already in the
/// past (or a missing date/time) means "start now", matching the original tool's behaviour.
fn remaining_until(schedule: Option<(Date, Time)>, now: LocalNow) -> Duration {
    let Some((date, time)) = schedule else {
        return Duration::ZERO;
    };
    let Some(today) = Date::new(now.year, now.month, now.day) else {
        return Duration::ZERO;
    };

    let days = today.days_until(date);
    let now_millis = i64::from(now.hour) * 3_600_000
        + i64::from(now.minute) * 60_000
        + i64::from(now.second) * 1_000
        + i64::from(now.millis);
    let target_millis =
        days * 86_400_000 + i64::from(time.hour()) * 3_600_000 + i64::from(time.minute()) * 60_000;
    let remaining = target_millis - now_millis;

    if remaining > 0 {
        Duration::from_millis(remaining as u64)
    } else {
        Duration::ZERO
    }
}

#[cfg(windows)]
fn launch_program(path: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;

    let file: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();

    // ShellExecute handles .exe, .bat, .cmd, .com and shortcuts through the normal Windows
    // file association, which is exactly what the path picker offers.
    // SAFETY: both strings are NUL-terminated and live for the whole call; no window is needed.
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = result.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!(
            "Windows could not launch \"{path}\" (ShellExecuteW returned {code})."
        ))
    }
}

#[cfg(not(windows))]
fn launch_program(path: &str) -> Result<(), String> {
    let _ = path;
    Err("Launching a program is currently implemented for Windows only.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_now_at(year: i32, month: u8, day: u8, hour: u8, minute: u8) -> LocalNow {
        LocalNow {
            year,
            month,
            day,
            hour,
            minute,
            second: 0,
            millis: 0,
        }
    }

    #[test]
    fn jitter_stays_inside_the_original_eighty_to_one_twenty_percent_range() {
        let mut rng = Rng(0x1234_5678_9ABC_DEF0);
        let task = ClickTask {
            mode: ScriptMode::LeftClick,
            interval: Duration::from_millis(1000),
            count: 100,
            random_jitter: true,
            schedule: None,
            program_path: String::new(),
            script: None,
            start_delay: Duration::ZERO,
        };

        let mut saw_below = false;
        let mut saw_above = false;
        for _ in 0..10_000 {
            let delay = task.next_delay(&mut rng).as_millis() as u64;
            assert!((800..=1200).contains(&delay), "delay was {delay}ms");
            saw_below |= delay < 1000;
            saw_above |= delay > 1000;
        }
        assert!(saw_below && saw_above, "jitter should vary on both sides");
    }

    #[test]
    fn jitter_off_uses_the_exact_interval() {
        let mut rng = Rng(1);
        let task = ClickTask {
            mode: ScriptMode::LeftClick,
            interval: Duration::from_millis(37),
            count: 2,
            random_jitter: false,
            schedule: None,
            program_path: String::new(),
            script: None,
            start_delay: Duration::ZERO,
        };
        for _ in 0..10 {
            assert_eq!(task.next_delay(&mut rng), Duration::from_millis(37));
        }
    }

    #[test]
    fn scheduled_time_in_the_past_or_missing_starts_immediately() {
        let now = local_now_at(2026, 12, 24, 7, 30);
        assert_eq!(remaining_until(None, now), Duration::ZERO);
        assert_eq!(
            remaining_until(
                Some((Date::new(2026, 12, 24).unwrap(), Time::new(7, 30).unwrap())),
                now
            ),
            Duration::ZERO
        );
        assert_eq!(
            remaining_until(
                Some((Date::new(2026, 12, 24).unwrap(), Time::new(7, 29).unwrap())),
                now
            ),
            Duration::ZERO
        );
    }

    #[test]
    fn scheduled_time_waits_for_the_remaining_minutes_and_days() {
        let now = local_now_at(2026, 12, 24, 7, 30);
        let same_day = remaining_until(
            Some((Date::new(2026, 12, 24).unwrap(), Time::new(7, 31).unwrap())),
            now,
        );
        assert_eq!(same_day, Duration::from_secs(60));

        let next_day = remaining_until(
            Some((Date::new(2026, 12, 25).unwrap(), Time::new(7, 30).unwrap())),
            now,
        );
        assert_eq!(next_day, Duration::from_secs(24 * 60 * 60));
    }

    #[test]
    fn normal_click_modes_need_a_positive_interval_and_count() {
        let config = ClickConfig::default();
        let mut task = ClickTask::from_config(&config).unwrap();
        assert!(task.validate().is_ok());

        task.count = 0;
        assert!(task.validate().is_err());
        task.count = 1;
        task.interval = Duration::ZERO;
        assert!(task.validate().is_err());
    }

    #[test]
    fn program_launch_requires_a_path() {
        let mut config = ClickConfig {
            script_mode: ScriptMode::LaunchProgram,
            ..ClickConfig::default()
        };
        assert!(ClickTask::from_config(&config).is_err());
        config.program_path = "C:\\Windows\\notepad.exe".to_owned();
        assert!(ClickTask::from_config(&config).is_ok());
    }

    #[test]
    fn custom_scripts_need_a_path_and_a_parsed_script() {
        let mut config = ClickConfig {
            script_mode: ScriptMode::Custom,
            ..ClickConfig::default()
        };
        assert_eq!(
            ClickTask::from_config(&config).unwrap_err(),
            "Choose a script file first."
        );
        config.script_file = "a-script-that-does-not-exist.msck".to_owned();
        assert!(
            ClickTask::from_config(&config)
                .unwrap_err()
                .starts_with("Could not open script")
        );

        // A task built by hand (bypassing from_config) must still carry a parsed script.
        let mut task = ClickTask {
            mode: ScriptMode::Custom,
            interval: Duration::from_millis(500),
            count: 1,
            random_jitter: false,
            schedule: None,
            program_path: String::new(),
            script: None,
            start_delay: Duration::ZERO,
        };
        assert!(task.validate().is_err());
        task.script = Some(Script::parse("left_click").unwrap());
        assert!(task.validate().is_ok());
    }

    #[test]
    fn custom_scripts_are_snapshotted_from_the_chosen_file() {
        let path = std::env::temp_dir().join(format!(
            "mouseclicktool-clicker-script-test-{}-{}.msck",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, "delay 10\nleft_click\n").unwrap();
        let config = ClickConfig {
            script_mode: ScriptMode::Custom,
            script_file: path.to_string_lossy().into_owned(),
            // These controls do not affect a custom script; it still starts even with an
            // interval or count that would be invalid for the built-in click modes.
            interval: 0,
            click_count: 0,
            ..ClickConfig::default()
        };
        let task = ClickTask::from_config(&config).unwrap();
        assert_eq!(task.mode, ScriptMode::Custom);
        assert_eq!(
            task.script.unwrap().steps(),
            &[
                Step::Delay(Duration::from_millis(10)),
                Step::Click(MouseButton::Left)
            ]
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn script_loops_execute_and_count_their_nested_commands() {
        let script = Script::parse(concat!(
            "delay 0\n",
            "repeat 3\n",
            "  delay 0\n",
            "end\n",
            "repeat 2\n",
            "  repeat 2\n",
            "    delay 0\n",
            "  end\n",
            "end\n",
        ))
        .unwrap();
        let (_sender, cancel) = mpsc::channel::<()>();
        let mut held = HeldButtons::default();
        let mut completed = 0;

        let result = run_steps(script.steps(), &cancel, &mut held, &mut completed);

        assert!(result.is_ok());
        assert_eq!(completed, 1 + 3 + 2 * 2);
        assert!(!held.any());
    }

    #[test]
    fn cancelling_interrupts_a_script_delay_and_stops_further_steps() {
        let script = Script::parse("repeat 1000\n  delay 60000\n  delay 60000\nend").unwrap();
        let (sender, cancel) = mpsc::channel::<()>();
        let worker = thread::spawn(move || {
            let mut held = HeldButtons::default();
            let mut completed = 0;
            let result = run_steps(script.steps(), &cancel, &mut held, &mut completed);
            (matches!(result, Err(ScriptStop::Cancelled)), completed)
        });

        // Let the worker enter the first long delay, then drop the controller's sender just
        // like Automation::stop does. `recv_timeout` must wake at once, not after 60 seconds.
        thread::sleep(Duration::from_millis(20));
        drop(sender);
        let (cancelled, completed) = worker.join().unwrap();

        assert!(cancelled);
        assert_eq!(completed, 0);
    }

    #[test]
    fn a_disconnected_cancel_channel_is_observed_before_instant_steps() {
        let (sender, cancel) = mpsc::channel::<()>();
        assert!(!is_cancelled(&cancel));
        drop(sender);
        assert!(is_cancelled(&cancel));
    }
}
