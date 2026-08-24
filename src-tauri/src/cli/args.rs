//! CLI argument parsing (plan P5-T6, spec Section 27).
//!
//! The five command flags map 1:1 to the spec block
//! (`--status/--memory/--processes/--optimize/--diagnostics`) plus `--json`
//! on every one of them. Rules:
//!
//! * **No flags at all** (or only the P5-T5 relaunch marker) is a GUI launch,
//!   never an argument error — a double-clicked shortcut must keep opening
//!   the window. That case returns [`Ok(None)`].
//! * Any other invocation is strict CLI intent: exactly ONE command flag is
//!   required, unknown tokens are rejected, two-or-more commands are
//!   rejected. Every rejection is an [`ArgsError`] which the dispatcher maps
//!   to exit code **2** (invalid arguments).
//!
//! Parsing is pure over its input iterator: no environment reads, no I/O.

use clap::Parser;

/// One SefiRAM operation addressable from the shell (spec Section 27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Command {
    /// One-glance system status.
    Status,
    /// Detailed memory metrics.
    Memory,
    /// Process table snapshot.
    Processes,
    /// Run one manual optimization pass through the shared gate.
    Optimize,
    /// Host diagnostics: platform info + health score.
    Diagnostics,
}

impl Command {
    /// Long flag spelling of this command, for usage messages.
    #[must_use]
    pub fn flag(self) -> &'static str {
        match self {
            Command::Status => "--status",
            Command::Memory => "--memory",
            Command::Processes => "--processes",
            Command::Optimize => "--optimize",
            Command::Diagnostics => "--diagnostics",
        }
    }

    /// Every command flag, in spec order. Single definition site so the
    /// "exactly one" validation can never drift from the parser below.
    pub const ALL: [Command; 5] = [
        Command::Status,
        Command::Memory,
        Command::Processes,
        Command::Optimize,
        Command::Diagnostics,
    ];
}

/// A validated CLI invocation: what to do and how to print it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliArgs {
    /// Which operation to run (exactly one, enforced at parse time).
    pub command: Command,
    /// `--json`: machine-readable output instead of human text.
    pub json: bool,
}

/// Invalid command-line arguments (spec Section 27 exit code 2).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ArgsError(pub String);

/// Raw clap surface: five booleans + the output switch. Validation lives in
/// [`parse`] so its error messages stay house-shaped and testable without
/// clap's internals.
#[derive(Parser)]
#[command(
    name = "sefiram",
    disable_help_flag = true,
    disable_version_flag = true
)]
struct Flags {
    #[arg(long)]
    status: bool,
    #[arg(long)]
    memory: bool,
    #[arg(long)]
    processes: bool,
    #[arg(long)]
    optimize: bool,
    #[arg(long)]
    diagnostics: bool,
    #[arg(long)]
    json: bool,
}

/// Parse a full argument vector INCLUDING the program name at position 0
/// (the shape `std::env::args` produces). Returns:
///
/// * `Ok(None)` — not a CLI invocation; start the GUI.
/// * `Ok(Some(args))` — run this command.
/// * `Err(ArgsError)` — invalid arguments; print and exit 2.
pub fn parse<I>(argv: I) -> Result<Option<CliArgs>, ArgsError>
where
    I: IntoIterator<Item = String>,
{
    let args: Vec<String> = argv.into_iter().skip(1).collect();

    // GUI launches: bare executable or the elevated-relaunch handover from
    // P5-T5. Anything else is CLI intent and gets strict validation.
    if args.is_empty() || args == [crate::platform::RELAUNCH_ARG.to_owned()] {
        return Ok(None);
    }

    // clap's try_parse_from follows the argv convention: element 0 is the
    // binary name and is skipped internally. Re-add a synthetic one so every
    // real token after our own skip(1) lands in the parser.
    let mut clap_args = vec![String::from("sefiram")];
    clap_args.extend(args.iter().cloned());
    let flags = Flags::try_parse_from(clap_args).map_err(|err| ArgsError(err.to_string()))?;

    let mut chosen: Option<Command> = None;
    let mut duplicate = false;
    let candidates = [
        (flags.status, Command::Status),
        (flags.memory, Command::Memory),
        (flags.processes, Command::Processes),
        (flags.optimize, Command::Optimize),
        (flags.diagnostics, Command::Diagnostics),
    ];
    for (set, command) in candidates {
        if set && chosen.replace(command).is_some() {
            duplicate = true;
        }
    }
    if duplicate {
        return Err(ArgsError(String::from(
            "exactly one command flag is allowed \
             (--status/--memory/--processes/--optimize/--diagnostics)",
        )));
    }
    match chosen {
        Some(command) => Ok(Some(CliArgs {
            command,
            json: flags.json,
        })),
        None => Err(ArgsError(format!(
            "missing command flag; one of {} is required",
            Command::ALL
                .iter()
                .map(|c| c.flag())
                .collect::<Vec<_>>()
                .join("/")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        std::iter::once("sefiram".to_owned())
            .chain(items.iter().map(|s| (*s).to_owned()))
            .collect()
    }

    // ── Valid invocations ────────────────────────────────────────────────────

    #[test]
    fn each_command_flag_parses_alone() {
        let pairs = [
            ("--status", Command::Status),
            ("--memory", Command::Memory),
            ("--processes", Command::Processes),
            ("--optimize", Command::Optimize),
            ("--diagnostics", Command::Diagnostics),
        ];
        for (flag, command) in pairs {
            let parsed = parse(argv(&[flag])).expect("valid invocation");
            assert_eq!(
                parsed,
                Some(CliArgs {
                    command,
                    json: false
                }),
                "{flag} must select {command:?}"
            );
        }
    }

    #[test]
    fn json_combines_with_every_command() {
        for command in Command::ALL {
            let parsed = parse(argv(&[command.flag(), "--json"])).expect("valid invocation");
            assert_eq!(
                parsed,
                Some(CliArgs {
                    command,
                    json: true
                })
            );
        }
    }

    // ── GUI launches are never argument errors ──────────────────────────────

    #[test]
    fn empty_argv_is_a_gui_launch() {
        assert_eq!(parse(argv(&[])).expect("bare launch"), None);
    }

    #[test]
    fn relaunch_marker_alone_is_a_gui_launch() {
        let parsed = parse(argv(&[crate::platform::RELAUNCH_ARG])).expect("relaunch");
        assert_eq!(parsed, None, "elevated relaunch opens the window");
    }

    // ── Invalid arguments ───────────────────────────────────────────────────

    #[test]
    fn two_command_flags_are_rejected() {
        let err = parse(argv(&["--status", "--memory"])).expect_err("two commands");
        assert!(err.to_string().contains("exactly one"), "{err}");
    }

    #[test]
    fn unknown_flag_is_rejected() {
        let err = parse(argv(&["--frobnicate"])).expect_err("unknown flag");
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn positional_argument_is_rejected() {
        let err = parse(argv(&["--status", "extra"])).expect_err("positional junk");
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn json_without_any_command_is_rejected() {
        let err = parse(argv(&["--json"])).expect_err("missing command");
        assert!(
            err.to_string().contains("--status"),
            "usage message names the command flags: {err}"
        );
    }

    #[test]
    fn every_command_flag_string_is_unique_and_dash_prefixed() {
        let mut flags: Vec<&str> = Command::ALL.iter().map(|c| c.flag()).collect();
        let count = flags.len();
        flags.sort_unstable();
        flags.dedup();
        assert_eq!(flags.len(), count);
        assert!(flags.iter().all(|f| f.starts_with("--")));
    }
}
