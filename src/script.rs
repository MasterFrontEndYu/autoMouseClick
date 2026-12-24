//! Parser and in-memory model for MouseClickTool's `.msck` scripts.
//!
//! A script is a UTF-8 text file with one command per line. Timing is part of the script
//! (`delay` and `repeat`), so a custom script does not use the interval, count or random
//! jitter controls from the main window. The parser is deliberately separate from the worker:
//! a script is read and fully validated before a job starts, and the worker only executes the
//! parsed [`Step`] tree.

use std::fs;
use std::time::Duration;

use cpui::t;

use crate::mouse_input::{MouseButton, WHEEL_DELTA};

/// Refuse to load a script larger than this. A script is a short list of commands, not a data
/// file, and the limit keeps a mistaken selection (or a huge text file) from stalling the UI
/// while it is read.
pub const MAX_SCRIPT_BYTES: u64 = 1024 * 1024;

/// Maximum number of commands and `repeat` blocks in one script. This prevents a pathological
/// file from consuming an unbounded amount of memory before the job even starts.
const MAX_STEPS: usize = 10_000;
const MAX_REPEAT_DEPTH: usize = 16;
const MAX_REPEAT_TIMES: u32 = 1_000_000;

/// One executable command. `Repeat` owns its body, so the parser turns the flat text into a
/// tree and the worker never needs to understand source lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Delay(Duration),
    MoveTo { x: i32, y: i32 },
    Click(MouseButton),
    Press(MouseButton),
    Release(MouseButton),
    Scroll { up: bool, notches: u32 },
    Repeat { times: u32, body: Vec<Step> },
}

/// A parsed script. The parser guarantees at least one top-level step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    steps: Vec<Step>,
}

impl Script {
    /// Parses `.msck` source. Errors include the 1-based source line whenever they can.
    pub fn parse(source: &str) -> Result<Self, String> {
        // A BOM is common in files saved by Windows editors and is not part of the first command.
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        let mut root = Vec::new();
        let mut open_repeats: Vec<Frame> = Vec::new();
        let mut node_count = 0usize;

        for (index, raw_line) in source.lines().enumerate() {
            let line_number = index + 1;
            let line = raw_line
                .split_once('#')
                .map_or(raw_line, |(before, _)| before)
                .trim();
            if line.is_empty() {
                continue;
            }

            let parts: Vec<&str> = line.split_whitespace().collect();
            let command = parts[0];
            if command.eq_ignore_ascii_case("repeat") {
                expect_arity(&parts, 2, line_number)?;
                let times = parse_number::<u32>(parts[1], line_number, "script-what-repeat-count")?;
                if times == 0 {
                    return Err(line_error(
                        line_number,
                        t!("script-repeat-too-small").to_string(),
                    ));
                }
                if times > MAX_REPEAT_TIMES {
                    return Err(line_error(
                        line_number,
                        t!("script-repeat-too-large", max = MAX_REPEAT_TIMES).to_string(),
                    ));
                }
                if open_repeats.len() >= MAX_REPEAT_DEPTH {
                    return Err(line_error(
                        line_number,
                        t!("script-repeat-too-deep", depth = MAX_REPEAT_DEPTH).to_string(),
                    ));
                }
                open_repeats.push(Frame {
                    times,
                    line: line_number,
                    steps: Vec::new(),
                });
                continue;
            }

            if command.eq_ignore_ascii_case("end") {
                expect_arity(&parts, 1, line_number)?;
                let Some(frame) = open_repeats.pop() else {
                    return Err(line_error(
                        line_number,
                        t!("script-end-no-repeat").to_string(),
                    ));
                };
                if frame.steps.is_empty() {
                    return Err(line_error(
                        frame.line,
                        t!("script-repeat-empty").to_string(),
                    ));
                }
                add_step(
                    &mut root,
                    &mut open_repeats,
                    Step::Repeat {
                        times: frame.times,
                        body: frame.steps,
                    },
                    &mut node_count,
                    line_number,
                )?;
                continue;
            }

            let step = parse_command(&parts, line_number)?;
            add_step(
                &mut root,
                &mut open_repeats,
                step,
                &mut node_count,
                line_number,
            )?;
        }

        if let Some(frame) = open_repeats.last() {
            return Err(line_error(
                frame.line,
                t!("script-repeat-missing-end").to_string(),
            ));
        }
        if root.is_empty() {
            return Err(t!("script-no-commands").to_string());
        }
        Ok(Self { steps: root })
    }

    /// Reads and parses a script file. The returned message is suitable for the UI toast.
    pub fn load(path: &str) -> Result<Self, String> {
        let metadata = fs::metadata(path).map_err(|error| {
            t!(
                "script-open-failed",
                path = path,
                detail = error.to_string()
            )
            .to_string()
        })?;
        if !metadata.is_file() {
            return Err(t!("script-not-a-file", path = path).to_string());
        }
        if metadata.len() > MAX_SCRIPT_BYTES {
            return Err(t!(
                "script-too-large",
                path = path,
                bytes = metadata.len(),
                max = MAX_SCRIPT_BYTES
            )
            .to_string());
        }
        let source = fs::read_to_string(path).map_err(|error| {
            t!(
                "script-read-failed",
                path = path,
                detail = error.to_string()
            )
            .to_string()
        })?;
        Self::parse(&source)
            .map_err(|error| t!("script-with-path", path = path, error = error).to_string())
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Checks button down/up state through every command, including all repeated iterations, so
    /// a state error is reported before any input is injected. Only four held-button states are
    /// possible; once a repeat revisits one, all later iterations follow the same safe cycle.
    pub fn validate_button_state(&self) -> Result<(), String> {
        let mut state = HeldState::default();
        validate_steps(&self.steps, &mut state)?;
        if state.any() {
            Err(t!("error-script-ends-held").to_string())
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct HeldState(u8);

impl HeldState {
    const LEFT: u8 = 1;
    const RIGHT: u8 = 2;

    const fn bit(button: MouseButton) -> u8 {
        match button {
            MouseButton::Left => Self::LEFT,
            MouseButton::Right => Self::RIGHT,
        }
    }

    const fn is_held(self, button: MouseButton) -> bool {
        self.0 & Self::bit(button) != 0
    }

    fn set(&mut self, button: MouseButton, held: bool) {
        if held {
            self.0 |= Self::bit(button);
        } else {
            self.0 &= !Self::bit(button);
        }
    }

    const fn any(self) -> bool {
        self.0 != 0
    }
}

fn validate_steps(steps: &[Step], state: &mut HeldState) -> Result<(), String> {
    for step in steps {
        match step {
            Step::Delay(_) | Step::MoveTo { .. } | Step::Scroll { .. } => {}
            Step::Click(button) => {
                if state.is_held(*button) {
                    let name = button_name(*button);
                    return Err(t!(
                        "error-click-while-held",
                        click = format!("{name}_click"),
                        button = button_word(*button),
                        up = format!("{name}_up")
                    )
                    .to_string());
                }
            }
            Step::Press(button) => {
                if state.is_held(*button) {
                    return Err(t!(
                        "error-press-already-held",
                        down = format!("{}_down", button_name(*button)),
                        button = button_word(*button)
                    )
                    .to_string());
                }
                state.set(*button, true);
            }
            Step::Release(button) => {
                if !state.is_held(*button) {
                    return Err(t!(
                        "error-release-without-press",
                        up = format!("{}_up", button_name(*button)),
                        down = format!("{}_down", button_name(*button))
                    )
                    .to_string());
                }
                state.set(*button, false);
            }
            Step::Repeat { times, body } => {
                // Each iteration is a deterministic transition over at most four states. Once a
                // state repeats, skip whole cycles, then simulate the remainder so the state left
                // for the commands after this repeat is exact.
                let mut first_seen: [Option<u32>; 4] = [None; 4];
                let mut iteration = 0u32;
                while iteration < *times {
                    let index = usize::from(state.0);
                    if let Some(first) = first_seen[index] {
                        let cycle = (iteration - first) as usize;
                        let remaining = ((*times - iteration) as usize) % cycle;
                        for _ in 0..remaining {
                            validate_steps(body, state)?;
                        }
                        break;
                    }
                    first_seen[index] = Some(iteration);
                    validate_steps(body, state)?;
                    iteration += 1;
                }
            }
        }
    }
    Ok(())
}

fn button_name(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
    }
}

fn button_word(button: MouseButton) -> String {
    match button {
        MouseButton::Left => t!("button-left").to_string(),
        MouseButton::Right => t!("button-right").to_string(),
    }
}

struct Frame {
    times: u32,
    /// Line of the `repeat` command, used when this block is left unclosed.
    line: usize,
    steps: Vec<Step>,
}

fn parse_command(parts: &[&str], line_number: usize) -> Result<Step, String> {
    let command = parts[0].to_ascii_lowercase();
    match command.as_str() {
        "delay" => {
            expect_arity(parts, 2, line_number)?;
            let millis = parse_number::<u64>(parts[1], line_number, "script-what-delay")?;
            Ok(Step::Delay(Duration::from_millis(millis)))
        }
        "move" => {
            expect_arity(parts, 3, line_number)?;
            Ok(Step::MoveTo {
                x: parse_number::<i32>(parts[1], line_number, "script-what-x")?,
                y: parse_number::<i32>(parts[2], line_number, "script-what-y")?,
            })
        }
        "left_click" => {
            expect_arity(parts, 1, line_number)?;
            Ok(Step::Click(MouseButton::Left))
        }
        "right_click" => {
            expect_arity(parts, 1, line_number)?;
            Ok(Step::Click(MouseButton::Right))
        }
        "left_down" => {
            expect_arity(parts, 1, line_number)?;
            Ok(Step::Press(MouseButton::Left))
        }
        "left_up" => {
            expect_arity(parts, 1, line_number)?;
            Ok(Step::Release(MouseButton::Left))
        }
        "right_down" => {
            expect_arity(parts, 1, line_number)?;
            Ok(Step::Press(MouseButton::Right))
        }
        "right_up" => {
            expect_arity(parts, 1, line_number)?;
            Ok(Step::Release(MouseButton::Right))
        }
        "scroll_up" | "scroll_down" => {
            expect_arity(parts, 2, line_number)?;
            let notches = parse_number::<u32>(parts[1], line_number, "script-what-scroll-amount")?;
            if notches == 0 {
                return Err(line_error(
                    line_number,
                    t!("script-scroll-needs-notch", command = command).to_string(),
                ));
            }
            // The run loop multiplies notches by WHEEL_DELTA in an i32. Reject an amount that
            // could overflow it here, where the error can still point at the offending line.
            if notches > (i32::MAX / WHEEL_DELTA) as u32 {
                return Err(line_error(
                    line_number,
                    t!("script-scroll-too-large").to_string(),
                ));
            }
            Ok(Step::Scroll {
                up: command == "scroll_up",
                notches,
            })
        }
        _ => Err(line_error(
            line_number,
            t!("script-unknown-command", command = parts[0]).to_string(),
        )),
    }
}

fn add_step(
    root: &mut Vec<Step>,
    open_repeats: &mut [Frame],
    step: Step,
    node_count: &mut usize,
    line_number: usize,
) -> Result<(), String> {
    *node_count += 1;
    if *node_count > MAX_STEPS {
        return Err(line_error(
            line_number,
            t!("script-too-many-steps", max = MAX_STEPS).to_string(),
        ));
    }
    if let Some(frame) = open_repeats.last_mut() {
        frame.steps.push(step);
    } else {
        root.push(step);
    }
    Ok(())
}

fn expect_arity(parts: &[&str], expected: usize, line_number: usize) -> Result<(), String> {
    if parts.len() == expected {
        return Ok(());
    }
    let supplied = parts.len() - 1;
    let wanted = expected - 1;
    Err(line_error(
        line_number,
        t!(
            "script-expects-args",
            command = parts[0],
            wanted = wanted,
            supplied = supplied
        )
        .to_string(),
    ))
}

fn parse_number<T: std::str::FromStr>(
    token: &str,
    line_number: usize,
    what_key: &str,
) -> Result<T, String> {
    token.parse::<T>().map_err(|_| {
        let what = t!(what_key).to_string();
        line_error(
            line_number,
            t!("script-invalid-number", what = what, token = token).to_string(),
        )
    })
}

fn line_error(line_number: usize, message: impl std::fmt::Display) -> String {
    let message = message.to_string();
    t!("script-line-error", line = line_number, message = message).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_whole_command_set_and_nested_repeats() {
        let source = concat!(
            "\u{feff}# a comment on its own line\r\n",
            "move -10 20   # trailing comments are allowed\r\n",
            "left_click\r\n",
            "right_click\r\n",
            "delay 150\r\n",
            "scroll_up 2\r\n",
            "scroll_down 3\r\n",
            "left_down\r\n",
            "left_up\r\n",
            "right_down\r\n",
            "right_up\r\n",
            "REPEAT 2\r\n",
            "  left_click\r\n",
            "  repeat 3\r\n",
            "    delay 5\r\n",
            "  end\r\n",
            "end\r\n",
        );

        let script = Script::parse(source).expect("script should parse");
        assert_eq!(
            script.steps(),
            &[
                Step::MoveTo { x: -10, y: 20 },
                Step::Click(MouseButton::Left),
                Step::Click(MouseButton::Right),
                Step::Delay(Duration::from_millis(150)),
                Step::Scroll {
                    up: true,
                    notches: 2,
                },
                Step::Scroll {
                    up: false,
                    notches: 3,
                },
                Step::Press(MouseButton::Left),
                Step::Release(MouseButton::Left),
                Step::Press(MouseButton::Right),
                Step::Release(MouseButton::Right),
                Step::Repeat {
                    times: 2,
                    body: vec![
                        Step::Click(MouseButton::Left),
                        Step::Repeat {
                            times: 3,
                            body: vec![Step::Delay(Duration::from_millis(5))],
                        },
                    ],
                },
            ]
        );
    }

    #[test]
    fn blank_and_comment_only_scripts_are_rejected() {
        let _language = crate::i18n::test_support::english();
        assert_eq!(
            Script::parse(" \n# only a comment\n\r\n").unwrap_err(),
            "the script has no commands"
        );
        assert_eq!(Script::parse("").unwrap_err(), "the script has no commands");
    }

    #[test]
    fn errors_name_the_offending_line() {
        let _language = crate::i18n::test_support::english();
        assert_eq!(
            Script::parse("left_click\njump 5").unwrap_err(),
            "line 2: unknown command \"jump\" (expected delay, move, left_click, right_click, \
             left_down, left_up, right_down, right_up, scroll_up, scroll_down, repeat or end)"
        );
        assert_eq!(
            Script::parse("delay nope").unwrap_err(),
            "line 1: invalid delay \"nope\""
        );
        assert_eq!(
            Script::parse("move 10").unwrap_err(),
            "line 1: move expects 2 arguments, got 1"
        );
        assert_eq!(
            Script::parse("left_click now").unwrap_err(),
            "line 1: left_click expects 0 arguments, got 1"
        );
        assert_eq!(
            Script::parse("scroll_up 0").unwrap_err(),
            "line 1: scroll_up needs at least one wheel notch"
        );
        assert_eq!(
            Script::parse("scroll_down 999999999").unwrap_err(),
            "line 1: scroll amount is too large"
        );
    }

    #[test]
    fn repeat_blocks_must_be_well_formed() {
        let _language = crate::i18n::test_support::english();
        assert_eq!(
            Script::parse("repeat 2\nleft_click").unwrap_err(),
            "line 1: repeat is missing its matching end"
        );
        assert_eq!(
            Script::parse("left_click\nend").unwrap_err(),
            "line 2: end has no matching repeat"
        );
        assert_eq!(
            Script::parse("repeat 2\nend").unwrap_err(),
            "line 1: repeat has an empty body; put at least one command before end"
        );
        assert_eq!(
            Script::parse("repeat 0\nleft_click\nend").unwrap_err(),
            "line 1: repeat count must be at least 1"
        );
        assert_eq!(
            Script::parse("repeat 1000001\nleft_click\nend").unwrap_err(),
            "line 1: repeat count must not exceed 1000000"
        );
    }

    #[test]
    fn nesting_depth_is_limited() {
        let _language = crate::i18n::test_support::english();
        let mut source = String::new();
        for _ in 0..=MAX_REPEAT_DEPTH {
            source.push_str("repeat 1\n");
        }
        source.push_str("left_click\n");
        for _ in 0..=MAX_REPEAT_DEPTH {
            source.push_str("end\n");
        }

        assert_eq!(
            Script::parse(&source).unwrap_err(),
            format!(
                "line {}: repeat blocks are nested too deeply (maximum {MAX_REPEAT_DEPTH})",
                MAX_REPEAT_DEPTH + 1
            )
        );
    }

    #[test]
    fn command_names_are_case_insensitive() {
        let script = Script::parse("LEFT_CLICK\nDelay 20\nScroll_Up 1").unwrap();
        assert_eq!(
            script.steps(),
            &[
                Step::Click(MouseButton::Left),
                Step::Delay(Duration::from_millis(20)),
                Step::Scroll {
                    up: true,
                    notches: 1,
                },
            ]
        );
    }

    #[test]
    fn button_state_errors_are_rejected_before_execution() {
        let _language = crate::i18n::test_support::english();
        for (source, expected) in [
            (
                "left_down\nleft_down",
                "left_down cannot run while the left button is already held.",
            ),
            (
                "left_down\nleft_click",
                "left_click cannot run while the left button is held. Release it with left_up first.",
            ),
            ("left_up", "left_up has no matching left_down."),
            (
                "left_down\nright_down",
                "The script ended with a mouse button still held. Add the matching left_up or right_up.",
            ),
            (
                "repeat 1000000\n  left_down\nend",
                "left_down cannot run while the left button is already held.",
            ),
            (
                "repeat 5\n  left_down\n  left_up\nend\nleft_up",
                "left_up has no matching left_down.",
            ),
        ] {
            let script = Script::parse(source).expect("syntax should still parse");
            assert_eq!(
                script.validate_button_state().unwrap_err(),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn button_state_validation_accepts_matched_and_nested_repeats() {
        let _language = crate::i18n::test_support::english();
        for source in [
            "left_down\nleft_up",
            "left_down\nright_down\nright_up\nleft_up",
            "repeat 1000000\n  delay 0\nend",
            "repeat 3\n  left_down\n  repeat 2\n    right_down\n    right_up\n  end\n  left_up\nend",
            "repeat 5\n  right_click\nend\nright_down\nright_up",
        ] {
            let script = Script::parse(source).expect("syntax should parse");
            assert!(script.validate_button_state().is_ok(), "{source}");
        }
    }

    #[test]
    fn bundled_example_scripts_parse() {
        assert!(Script::parse(include_str!("../scripts/click-and-scroll.msck")).is_ok());
        assert!(Script::parse(include_str!("../scripts/drag.msck")).is_ok());
    }

    #[test]
    fn load_reports_missing_files_in_readable_language() {
        let _language = crate::i18n::test_support::english();
        let path = std::env::temp_dir().join("mouseclicktool-script-that-does-not-exist.msck");
        let error = Script::load(path.to_str().unwrap()).unwrap_err();
        assert!(error.starts_with("Could not open script"), "{error}");
    }

    #[test]
    fn load_reads_utf8_files_and_prefixes_parse_errors_with_the_path() {
        let _language = crate::i18n::test_support::english();
        let unique = format!(
            "mouseclicktool-script-test-{}-{}.msck",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let valid = std::env::temp_dir().join(format!("{unique}.valid"));
        fs::write(&valid, "left_click\n").unwrap();
        let parsed = Script::load(valid.to_str().unwrap()).unwrap();
        assert_eq!(parsed.steps(), &[Step::Click(MouseButton::Left)]);
        let _ = fs::remove_file(valid);

        let invalid = std::env::temp_dir().join(format!("{unique}.invalid"));
        fs::write(&invalid, "left_click\nfly away\n").unwrap();
        let error = Script::load(invalid.to_str().unwrap()).unwrap_err();
        assert!(error.starts_with("Script \""), "{error}");
        assert!(error.contains("line 2: unknown command"), "{error}");
        let _ = fs::remove_file(invalid);
    }
}
