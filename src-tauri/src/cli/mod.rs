//! CLI entry point + single-instance forwarding (plan P5-T6, spec Section 27).
//!
//! Architecture of the slice:
//!
//! * [`args`] parses strict CLI flags; **no flags** is a GUI launch.
//! * When an instance already runs, the CLI forwards the request over the
//!   loopback channel ([`CliTransport`]) served by that instance and prints
//!   its response - never a second monitoring loop.
//! * With no instance running, the operation executes HEADLESS: providers,
//!   stores, and the gate are wired exactly like the GUI setup but without a
//!   Tauri app or window, and the process exits after printing.
//! * Both paths share ONE executor ([`execute_request`]); optimization goes
//!   through `ManualRunner::run_as(EntryPoint::Cli, ...)` which routes into
//!   `evaluate_for_entry_point(Cli)` and the single `SafetyManager` gate.
//!   There is no separate CLI trim path and there are no bypass flags.
//!
//! Channel design (sefi-marked ceiling at [`LoopbackTransport`]): the GUI
//! hosts a localhost TCP server whose ephemeral port is published under the
//! app data dir. The plugin `tauri-plugin-single-instance` remains the GUI
//! duplicate guard (focus window + record forwarded argv) but cannot carry a
//! response back - its second instance exits before any reply could arrive -
//! so the request/response roundtrip uses this explicit channel instead.
//!
//! Exit codes live in [`output`] and are mapped in exactly one place per
//! path: forwarded responses carry the code the instance computed; local
//! outcomes go through `exit_code_for`; argument errors map to 2.

pub mod args;
pub mod output;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::clock::{Clock, SystemClock};
use crate::optimize::{
    EntryPoint, ManualRunError, ManualRunOutcome, ManualRunner, OptimizeContext,
};
use crate::platform::SystemProvider;
use args::{CliArgs, Command};
use output::{exit_code_for, render_human, render_json, CliPayload, Outcome};

/// Ephemeral-port file name under the app data dir (see module docs).
pub const PORT_FILE_NAME: &str = "cli-port";

/// Request size cap at the trust boundary - a CLI request is one tiny JSON
/// line; anything larger is refused, never buffered.
const MAX_REQUEST_BYTES: u64 = 64 * 1024;
/// Response cap for the reading side (reports can list many processes).
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
/// Connect/read budget for the forwarding roundtrip.
const ROUNDTRIP_TIMEOUT: Duration = Duration::from_secs(10);
/// `--processes` row cap: rows are working-set descending, so the tail of a
/// longer table is noise by definition.
const PROCESSES_TABLE_LIMIT: usize = 25;

// -- Wire envelope -----------------------------------------------------------

/// One forwarded command request. Deliberately tiny: the command kind only -
/// output formatting stays a property of the CALLING terminal (`--json`),
/// and no flag exists that could alter safety behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliRequest {
    /// Which operation the instance should run.
    pub command: Command,
}

/// The instance's answer: the mapped exit code plus the structured payload
/// (when one exists) as generic JSON so the envelope never couples to DTO
/// evolution across version mixes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CliResponse {
    /// Spec Section 27 exit code computed by the executing instance.
    pub exit_code: u8,
    /// Structured payload when the operation produced one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
}

/// Transport seam for forwarding. Tests inject mocks; production wires
/// [`LoopbackTransport`].
pub trait CliTransport {
    /// True when another SefiRAM instance currently serves the channel.
    fn instance_running(&self) -> bool;
    /// Send one request and wait for the instance's response.
    ///
    /// # Errors
    /// Any transport-level failure (stale port file, connection reset,
    /// unparsable reply). Callers fall back to headless execution.
    fn roundtrip(&self, request: &CliRequest, timeout: Duration) -> std::io::Result<CliResponse>;
}

/// Production transport: reads the published port and speaks the newline-
/// delimited JSON protocol over 127.0.0.1.
///
/// sefi: ceiling - loopback TCP + port file under the user's own app-data
/// directory (single-user trust boundary, same directory as the exclusion
/// store). Upgrade path: Windows named pipe via tokio behind this trait.
#[derive(Debug, Clone)]
pub struct LoopbackTransport {
    port_file: PathBuf,
}

impl LoopbackTransport {
    /// Transport bound to `data_dir/PORT_FILE_NAME`.
    #[must_use]
    pub fn new(data_dir: &Path) -> Self {
        Self {
            port_file: data_dir.join(PORT_FILE_NAME),
        }
    }

    fn read_port(&self) -> std::io::Result<u16> {
        let text = std::fs::read_to_string(&self.port_file)?;
        text.trim()
            .parse::<u16>()
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
    }
}

impl CliTransport for LoopbackTransport {
    fn instance_running(&self) -> bool {
        let Ok(port) = self.read_port() else {
            return false;
        };
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_ok()
    }

    fn roundtrip(&self, request: &CliRequest, timeout: Duration) -> std::io::Result<CliResponse> {
        let port = self.read_port()?;
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        write_request(&mut stream, request)?;
        read_response(BufReader::new(stream))
    }
}

/// Write one newline-terminated JSON request line.
fn write_request<W: std::io::Write>(stream: &mut W, request: &CliRequest) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(request)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    line.push(b'\n');
    stream.write_all(&line)
}

/// Read one newline-terminated JSON response line (bounded).
fn read_response<R: BufRead>(mut reader: R) -> std::io::Result<CliResponse> {
    let mut line = String::new();
    (&mut reader)
        .take(MAX_RESPONSE_BYTES)
        .read_line(&mut line)?;
    if line.trim().is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "empty CLI response",
        ));
    }
    serde_json::from_str(line.trim())
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

/// Serve exactly one connection with `executor`: read one bounded request
/// line, execute, answer one bounded response line. Errors become honest
/// failure envelopes - the server never panics on hostile bytes.
pub fn handle_one_connection(stream: TcpStream, executor: Executor) {
    let served = serve_safely(stream, &executor);
    if let Err(err) = served {
        tracing::warn!(error = %err, "CLI connection handling failed");
    }
}

fn serve_safely(stream: TcpStream, executor: &Executor) -> std::io::Result<()> {
    let mut stream = stream;
    stream.set_read_timeout(Some(ROUNDTRIP_TIMEOUT))?;
    stream.set_write_timeout(Some(ROUNDTRIP_TIMEOUT))?;

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    (&mut reader).take(MAX_REQUEST_BYTES).read_line(&mut line)?;
    let request: CliRequest = match serde_json::from_str(line.trim()) {
        Ok(req) => req,
        Err(err) => {
            tracing::warn!(error = %err, "unparsable CLI request");
            return respond(
                &mut stream,
                &CliResponse {
                    exit_code: output::EXIT_USAGE,
                    payload: None,
                },
            );
        }
    };
    let outcome = executor(&request);
    let response = CliResponse {
        exit_code: exit_code_for(&outcome),
        payload: serialize_payload(&outcome),
    };
    respond(&mut stream, &response)
}

fn respond(stream: &mut TcpStream, response: &CliResponse) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(response)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    line.push(b'\n');
    stream.write_all(&line)
}

fn serialize_payload(outcome: &Outcome) -> Option<serde_json::Value> {
    let payload = match outcome {
        Outcome::Success(payload) => Some(payload),
        Outcome::Failure { payload, .. } => payload.as_ref(),
        Outcome::InsufficientPrivileges { .. } => None,
    }?;
    serde_json::to_value(payload).ok()
}

/// Shared executor signature: dispatch over provider-backed state.
pub type Executor = Arc<dyn Fn(&CliRequest) -> Outcome + Send + Sync>;

/// Everything an executor needs. The GUI server fills it from managed state;
/// headless mode builds it from the same stores under the same data dir.
pub struct OpContext {
    /// The ONE provider seam (same instance the sampler uses when served).
    pub provider: Arc<dyn SystemProvider>,
    /// Manual runner for `--optimize`; `None` degrades optimize to failure
    /// honestly instead of panicking (e.g. store open failed headless).
    pub optimize: Option<Arc<ManualRunner>>,
    /// Exclusion store for enumerate-view filtering (`Ignore` hides rows from
    /// `--processes`, mirroring the GUI list contract). Optimization-side
    /// enforcement never depends on this field - the gate matches paths
    /// itself inside `SafetyManager::evaluate`.
    pub exclusions: Option<Arc<crate::persistence::ExclusionStore>>,
}

/// Execute one request against `ctx`. THE single operation route shared by
/// the headless CLI and the in-instance server.
pub fn execute_request(request: &CliRequest, ctx: &OpContext) -> Outcome {
    match request.command {
        Command::Status => status_outcome(ctx),
        Command::Memory => memory_outcome(ctx),
        Command::Processes => processes_outcome(ctx),
        Command::Optimize => optimize_outcome(ctx),
        Command::Diagnostics => diagnostics_outcome(ctx),
    }
}

/// Snapshot read with the read-side taxonomy applied; the `Outcome` is boxed
/// because it rides in the error slot (clippy result_large_err).
fn provider_snapshot(
    ctx: &OpContext,
) -> Result<crate::platform::types::MemorySnapshot, Box<Outcome>> {
    ctx.provider
        .memory_snapshot()
        .map_err(|err| Box::new(read_error_outcome(err)))
}

/// Read-side privilege taxonomy: an OS access-denied on a READ is exit 3
/// just like on a trim â€” the process lacks the privilege to answer at all.
fn read_error_outcome(err: crate::platform::error::ProviderError) -> Outcome {
    use crate::platform::error::ProviderError as Err;
    if matches!(err, Err::AccessDenied) {
        Outcome::InsufficientPrivileges {
            message: format!("the operating system denied access: {err}"),
        }
    } else {
        Outcome::Failure {
            payload: None,
            message: format!("operation failed: {err}"),
        }
    }
}

fn status_outcome(ctx: &OpContext) -> Outcome {
    let info = match ctx.provider.system_info() {
        Ok(info) => info,
        Err(err) => return read_error_outcome(err),
    };
    let snapshot = match provider_snapshot(ctx) {
        Ok(snapshot) => snapshot,
        Err(outcome) => return *outcome,
    };
    Outcome::Success(CliPayload::Status {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        elevated: info.elevated,
        snapshot,
        info,
    })
}

fn memory_outcome(ctx: &OpContext) -> Outcome {
    match provider_snapshot(ctx) {
        Ok(snapshot) => Outcome::Success(CliPayload::Memory(snapshot)),
        Err(outcome) => *outcome,
    }
}

fn processes_outcome(ctx: &OpContext) -> Outcome {
    let mut rows = match ctx.provider.enumerate_processes() {
        Ok(rows) => rows,
        Err(err) => return read_error_outcome(err),
    };
    // Honor `Ignore` hiding in list views (spec Section 19), exactly like
    // the GUI enumerate view. Gate enforcement never depends on this.
    if let Some(store) = &ctx.exclusions {
        rows = store.filter_visible(rows);
    }
    // Working-set descending with pid tie-break (candidate-ranking
    // convention), biggest first; access-denied rows carry no metrics and
    // sink below every measured row while staying visible and labeled.
    rows.sort_by(|a, b| {
        b.working_set_bytes
            .unwrap_or(0)
            .cmp(&a.working_set_bytes.unwrap_or(0))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    rows.truncate(PROCESSES_TABLE_LIMIT);
    Outcome::Success(CliPayload::Processes { processes: rows })
}

fn optimize_outcome(ctx: &OpContext) -> Outcome {
    let Some(runner) = &ctx.optimize else {
        return Outcome::Failure {
            payload: None,
            message: String::from("optimize is unavailable: its stores could not be opened"),
        };
    };
    let optimize_ctx = OptimizeContext::from_thresholds(
        SystemClock.now_millis(),
        ctx.provider.foreground_pid(),
        ctx.provider.user_idle_millis(),
    );
    match runner.run_as(EntryPoint::Cli, None, &optimize_ctx) {
        Ok(ManualRunOutcome::Busy {
            reason,
            retry_after_secs,
        }) => Outcome::Failure {
            payload: Some(CliPayload::OptimizeBusy {
                reason,
                retry_after_secs,
            }),
            message: format!("optimize did not run: cooling down, retry after {retry_after_secs}s"),
        },
        Ok(ManualRunOutcome::Complete { report }) => classify_report(&report),
        Err(err) => classify_run_error(&err),
    }
}

fn diagnostics_outcome(ctx: &OpContext) -> Outcome {
    let info = match ctx.provider.system_info() {
        Ok(info) => info,
        Err(err) => return read_error_outcome(err),
    };
    let snapshot = match provider_snapshot(ctx) {
        Ok(snapshot) => snapshot,
        Err(outcome) => return *outcome,
    };
    // Same health mapping the dashboard serves (growth tracking needs the
    // sampler's history, which headless/one-shot contexts do not have â€”
    // reported honestly as not-flagged-here rather than fabricated).
    let health = crate::commands::health_summary_wire_from_snapshot(&snapshot, false);
    Outcome::Success(CliPayload::Diagnostics {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        info,
        health,
    })
}

// -- Outcome classification helpers (pure) -----------------------------------

/// Map a whole-run failure onto the privilege taxonomy: OS access-denied IS
/// insufficient privileges (exit 3); everything else is a plain failure.
#[must_use]
pub fn classify_run_error(err: &ManualRunError) -> Outcome {
    use crate::platform::error::ProviderError as Err;
    match err {
        ManualRunError::Snapshot(Err::AccessDenied) => Outcome::InsufficientPrivileges {
            message: String::from(
                "insufficient privileges: the operating system denied the readings \
                 this operation needs",
            ),
        },
        other => Outcome::Failure {
            payload: None,
            message: format!("optimize failed: {other}"),
        },
    }
}

/// Classify a completed run report. Zero successes where EVERY attempt was
/// refused by the OS with ACCESS_DENIED is the spec's insufficient-privileges
/// shape (task mandate); gate denials, cooldowns, reverts, and mixed cases
/// stay normal successful reports - the receipt already tells the truth.
#[must_use]
pub fn classify_report(report: &crate::optimize::OptimizationReportDto) -> Outcome {
    let nothing_optimized = report.optimized_count == 0 && report.optimized.is_empty();
    let every_attempt_os_denied = !report.skipped.is_empty()
        && report
            .skipped
            .iter()
            .all(|row| row.reason == "ACCESS_DENIED");
    if nothing_optimized && every_attempt_os_denied {
        return Outcome::InsufficientPrivileges {
            message: format!(
                "insufficient privileges: all {} trim attempts were denied by \
                 the operating system and none succeeded",
                report.skipped.len()
            ),
        };
    }
    Outcome::Success(CliPayload::Optimize(report.clone()))
}

// -- Dispatch ----------------------------------------------------------------

/// Which stream a printed line belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sink {
    /// stdout - operation output.
    Out,
    /// stderr - errors and usage.
    Err,
}

/// Resolve one parsed invocation against a transport plus a headless
/// executor. Returns the process exit code. Printing goes through the
/// injected sink so tests can capture it.
///
/// Order of preference (spec Section 27):
/// 1. Instance running -> forward, print its response, return its code.
/// 2. Forwarding attempt fails (stale port file, reset connection) ->
///    fall back to headless rather than dead-ending on our own litter.
/// 3. No instance -> headless execute, print, map via `exit_code_for`.
pub fn resolve(
    args: &CliArgs,
    transport: &dyn CliTransport,
    headless: &dyn Fn(&CliRequest) -> Outcome,
    out: &mut dyn FnMut(Sink, &str),
) -> u8 {
    let request = CliRequest {
        command: args.command,
    };

    if transport.instance_running() {
        match transport.roundtrip(&request, ROUNDTRIP_TIMEOUT) {
            Ok(response) => {
                print_response(&response, args.json, out);
                return response.exit_code;
            }
            Err(err) => {
                tracing::warn!(error = %err, "forwarding failed; running headless");
                out(
                    Sink::Err,
                    "note: could not reach the running instance; executing locally",
                );
            }
        }
    }

    let outcome = headless(&request);
    print_outcome(&outcome, args.json, out);
    exit_code_for(&outcome)
}

fn print_outcome(outcome: &Outcome, json: bool, out: &mut dyn FnMut(Sink, &str)) {
    match outcome {
        Outcome::Success(payload) => print_payload(payload, json, out),
        Outcome::Failure { payload, message } => {
            if let Some(payload) = payload {
                print_payload(payload, json, out);
            }
            out(Sink::Err, message);
        }
        Outcome::InsufficientPrivileges { message } => out(Sink::Err, message),
    }
}

fn print_response(response: &CliResponse, json: bool, out: &mut dyn FnMut(Sink, &str)) {
    let Some(value) = &response.payload else {
        if response.exit_code != output::EXIT_OK {
            out(Sink::Err, "the running instance reported a failure");
        }
        return;
    };
    // Reconstruct the typed view for human rendering; fall back to the raw
    // JSON when versions mix and the shape has drifted. Either way the
    // response is printed honestly, never swallowed.
    match serde_json::from_value::<CliPayload>(value.clone()) {
        Ok(payload) => print_payload(&payload, json, out),
        Err(_) => {
            let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
            out(Sink::Out, &text);
        }
    }
}

fn print_payload(payload: &CliPayload, json: bool, out: &mut dyn FnMut(Sink, &str)) {
    if json {
        match render_json(payload) {
            Ok(text) => out(Sink::Out, &text),
            Err(err) => out(Sink::Err, &format!("could not render output: {err}")),
        }
    } else {
        out(Sink::Out, &render_human(payload));
    }
}

// -- Server side (in-GUI) ----------------------------------------------------

/// Bind 127.0.0.1:0, publish the port under `port_path`, and serve requests
/// until the process exits. Best-effort startup: the returned error is logged
/// by the caller and the GUI keeps working without forwarding.
///
/// # Errors
/// Only socket bind / port-file write failures at startup.
pub fn spawn_server(executor: Executor, port_path: &Path) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    write_port_file(port_path, port)?;
    std::thread::Builder::new()
        .name(String::from("sefiram-cli-server"))
        .spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => handle_one_connection(stream, Arc::clone(&executor)),
                    Err(err) => tracing::warn!(error = %err, "CLI accept failed"),
                }
            }
        })
        .map(|_| ())
}

/// Atomic port publish (house tmp+rename convention).
fn write_port_file(path: &Path, port: u16) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, format!("{port}\n"))?;
    std::fs::rename(&tmp, path)
}

// -- Process entry glue ------------------------------------------------------

/// Entry decision for the process: run the CLI and exit with the returned
/// code, or proceed into the GUI.
#[must_use]
pub fn run_from_env() -> Option<i32> {
    let argv: Vec<String> = std::env::args().collect();
    match args::parse(argv) {
        Err(err) => {
            eprintln!("sefiram: {err}");
            Some(i32::from(output::EXIT_USAGE))
        }
        Ok(None) => None,
        Ok(Some(cli_args)) => {
            let transport = LoopbackTransport::new(&default_data_dir());
            let code = resolve(
                &cli_args,
                &transport,
                &|request| headless_execute(request, &default_data_dir()),
                &mut |sink, text| match sink {
                    Sink::Out => println!("{text}"),
                    Sink::Err => eprintln!("{text}"),
                },
            );
            Some(i32::from(code))
        }
    }
}

/// Build the SAME stack the GUI setup builds (provider seam, the three JSON
/// stores, one gate, one analyzer factory, one runner) without any Tauri
/// runtime, window, or sampler thread - then execute exactly one request.
///
/// A store that cannot open degrades ONLY the features that need it
/// (`--optimize` loses its gate inputs and refuses honestly; read-only
/// commands keep working) and logs loudly - a broken store must never turn
/// into silent over-optimization.
fn headless_execute(request: &CliRequest, data_dir: &Path) -> Outcome {
    #[cfg(windows)]
    let provider =
        Some(Arc::new(crate::platform::WindowsProvider::new()) as Arc<dyn SystemProvider>);
    #[cfg(not(windows))]
    let provider = {
        // Off-Windows hosts keep the mock fallback (lib.rs precedent); a
        // missing fixture is an honest failure, never a fabricated machine.
        crate::platform::mock::MockProvider::normal()
            .ok()
            .map(|mock| Arc::new(mock) as Arc<dyn SystemProvider>)
    };
    let Some(provider) = provider else {
        return Outcome::Failure {
            payload: None,
            message: String::from("no system provider available on this host"),
        };
    };

    let exclusions = crate::persistence::ExclusionStore::open(data_dir.join("exclusions.json"));
    let optimize = build_headless_runner(Arc::clone(&provider), data_dir);

    let ctx = OpContext {
        provider,
        optimize,
        exclusions: exclusions.ok().map(Arc::new),
    };
    execute_request(request, &ctx)
}

/// Wire the manual runner exactly like lib.rs does, or `None` when a store
/// cannot be opened (the executor then refuses `--optimize` honestly).
fn build_headless_runner(
    provider: Arc<dyn SystemProvider>,
    data_dir: &Path,
) -> Option<Arc<ManualRunner>> {
    use crate::clock::ThreadSleeper;
    use crate::optimize::{
        AnalyzerFactory, BeforeAfterAnalyzer, CollectorRiskSource, GlobalCooldown,
        JsonFileCooldownTracker, JsonFileRevertHistory, SafetyManager,
    };

    let cooldowns = match JsonFileCooldownTracker::open(
        data_dir.join("cooldowns.json"),
        SystemClock.now_millis(),
    ) {
        Ok(cooldowns) => Arc::new(cooldowns),
        Err(err) => {
            tracing::warn!(error = %err, "headless cooldown store unavailable");
            return None;
        }
    };
    let reverts = match JsonFileRevertHistory::open(data_dir.join("revert-history.json")) {
        Ok(reverts) => Arc::new(reverts),
        Err(err) => {
            tracing::warn!(error = %err, "headless revert history unavailable");
            return None;
        }
    };
    let exclusions =
        match crate::persistence::ExclusionStore::open(data_dir.join("exclusions.json")) {
            Ok(store) => Arc::new(store),
            Err(err) => {
                tracing::warn!(error = %err, "headless exclusion store unavailable");
                return None;
            }
        };

    let safety = Arc::new(SafetyManager::new(
        Arc::new(CollectorRiskSource),
        Arc::clone(&cooldowns) as Arc<dyn crate::optimize::CooldownTracker>,
        Arc::clone(&exclusions) as Arc<dyn crate::optimize::ExclusionSet>,
        Arc::clone(&reverts) as Arc<dyn crate::optimize::RevertHistory>,
    ));
    let factory: AnalyzerFactory = {
        let provider = Arc::clone(&provider);
        let reverts: Arc<dyn crate::optimize::RevertHistoryStore> = reverts;
        Arc::new(move || {
            BeforeAfterAnalyzer::new(
                Arc::clone(&provider),
                Arc::clone(&reverts),
                Arc::new(SystemClock),
                Arc::new(ThreadSleeper),
            )
        })
    };
    Some(Arc::new(ManualRunner::new(
        provider,
        safety,
        factory,
        cooldowns,
        Arc::new(GlobalCooldown::new()),
    )))
}

/// App data dir replicated headless (no Tauri runtime): mirrors
/// `tauri::path().app_data_dir()` - `%APPDATA%/<identifier>` on Windows, XDG
/// data home elsewhere. sefi: ceiling - duplicates the Tauri convention by
/// constant; upgrade = shared config-derived helper if the identifier ever
/// becomes configurable.
#[must_use]
pub fn default_data_dir() -> PathBuf {
    const IDENTIFIER: &str = "com.mary-rose.sefiram";
    #[cfg(windows)]
    {
        match std::env::var("APPDATA") {
            Ok(appdata) => PathBuf::from(appdata).join(IDENTIFIER),
            Err(_) => PathBuf::from(IDENTIFIER),
        }
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(home).join(".local/share").join(IDENTIFIER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::clock::{ManualClock, StepSleeper};
    use crate::optimize::analyzer::{BeforeAfterAnalyzer, InMemoryRevertHistory};
    use crate::optimize::cooldown::{GlobalCooldown, JsonFileCooldownTracker};
    use crate::optimize::safety::{ExclusionMode, ExclusionSet, RiskSource, SafetyManager};
    use crate::optimize::{
        AnalyzerFactory, OptimizationReportDto, RevertHistoryStore, SkippedProcessDto,
    };
    use crate::platform::error::ProviderError;
    use crate::platform::mock::MockProvider;
    use crate::platform::types::{MemorySnapshot, ProcessSnapshot};

    const NOW: u64 = 1_700_001_000_000;
    const SLACK_PID: u32 = 5120;
    const SLACK_PATH: &str = r"C:\Users\Test\AppData\Local\slack\slack.exe";

    // -- Fixtures --------------------------------------------------------------

    fn temp_json(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sefiram_p5t6_{tag}_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ))
    }

    /// Every inspectable process grades LowRisk: these tests pin CLI wiring
    /// and exclusion enforcement, not risk classification (P2-T5's job).
    struct PermissiveLow;

    impl RiskSource for PermissiveLow {
        fn classify(&self, _snapshot: &ProcessSnapshot) -> crate::intelligence::risk::RiskLevel {
            crate::intelligence::risk::RiskLevel::LowRisk
        }
    }

    fn memory_snapshot() -> MemorySnapshot {
        MemorySnapshot {
            total_physical_bytes: 17_179_869_184,
            used_physical_bytes: 13_421_772_800,
            available_physical_bytes: 3_758_096_384,
            free_physical_bytes: None,
            active_bytes: None,
            standby_bytes: None,
            modified_bytes: None,
            zeroed_bytes: None,
            commit_usage_bytes: 10_737_418_240,
            commit_limit_bytes: 25_769_803_776,
            commit_percentage: Some(41.66),
            pagefile_usage_percentage: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            system_cache_bytes: None,
            page_faults_per_sec: None,
            hard_page_faults_per_sec: None,
        }
    }

    fn pressure_provider() -> Arc<dyn SystemProvider> {
        Arc::new(MockProvider::from_scenario("pressure_high_16gb").expect("scenario"))
    }

    type StorePair = (Arc<crate::persistence::ExclusionStore>, PathBuf);

    fn exclusion_store(tag: &str) -> StorePair {
        let path = temp_json(tag);
        let store =
            Arc::new(crate::persistence::ExclusionStore::open(path.clone()).expect("open store"));
        (store, path)
    }

    /// Full headless-style optimize stack over `provider`, mirroring lib.rs
    /// wiring but on virtual time (zero real sleeps).
    fn optimize_rig(
        provider: Arc<dyn SystemProvider>,
        exclusions: Arc<dyn ExclusionSet>,
    ) -> Arc<ManualRunner> {
        let cooldowns = Arc::new(
            JsonFileCooldownTracker::open(temp_json("cooldown"), NOW).expect("cooldown store"),
        );
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let safety = Arc::new(SafetyManager::new(
            Arc::new(PermissiveLow),
            Arc::clone(&cooldowns) as Arc<dyn crate::optimize::CooldownTracker>,
            exclusions,
            Arc::clone(&reverts) as Arc<dyn RevertHistoryStore>,
        ));
        let clock = Arc::new(ManualClock::new(NOW));
        let sleeper = Arc::new(StepSleeper::new(Arc::clone(&clock)));
        let factory: AnalyzerFactory = {
            let provider = Arc::clone(&provider);
            let reverts: Arc<dyn RevertHistoryStore> = reverts;
            let clock: Arc<dyn crate::clock::Clock> = clock;
            let sleeper: Arc<dyn crate::clock::Sleeper> = sleeper;
            Arc::new(move || {
                BeforeAfterAnalyzer::new(
                    Arc::clone(&provider),
                    Arc::clone(&reverts),
                    Arc::clone(&clock),
                    Arc::clone(&sleeper),
                )
            })
        };
        Arc::new(ManualRunner::new(
            provider,
            safety,
            factory,
            cooldowns,
            Arc::new(GlobalCooldown::new()),
        ))
    }

    /// Captured (stream, text) pairs from a `resolve` run.
    type Lines = Rc<RefCell<Vec<(Sink, String)>>>;

    fn capture() -> (Lines, impl FnMut(Sink, &str)) {
        let lines: Rc<RefCell<Vec<(Sink, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&lines);
        (lines, move |which: Sink, text: &str| {
            sink.borrow_mut().push((which, text.to_owned()));
        })
    }

    // -- Forwarding protocol with a mocked channel -----------------------------

    struct FakeTransport {
        running: bool,
        fail_roundtrip: bool,
        response: CliResponse,
        seen: std::sync::Mutex<Vec<Command>>,
    }

    impl Clone for FakeTransport {
        fn clone(&self) -> Self {
            Self {
                running: self.running,
                fail_roundtrip: self.fail_roundtrip,
                response: self.response.clone(),
                seen: std::sync::Mutex::new(
                    self.seen
                        .lock()
                        .map(|seen| seen.clone())
                        .unwrap_or_default(),
                ),
            }
        }
    }

    impl FakeTransport {
        fn serving(exit_code: u8, payload: Option<serde_json::Value>) -> Self {
            Self {
                running: true,
                fail_roundtrip: false,
                response: CliResponse { exit_code, payload },
                seen: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl CliTransport for FakeTransport {
        fn instance_running(&self) -> bool {
            self.running
        }

        fn roundtrip(
            &self,
            request: &CliRequest,
            _timeout: Duration,
        ) -> std::io::Result<CliResponse> {
            if let Ok(mut seen) = self.seen.lock() {
                seen.push(request.command);
            }
            if self.fail_roundtrip {
                return Err(std::io::Error::other("connection reset"));
            }
            Ok(self.response.clone())
        }
    }

    #[test]
    fn forward_when_instance_running_prints_response_and_skips_headless() {
        let forwarded = render_json(&CliPayload::Memory(memory_snapshot()))
            .map(|text| serde_json::from_str::<serde_json::Value>(&text).expect("value"))
            .expect("render");
        let transport = FakeTransport::serving(3, Some(forwarded));
        let headless_calls = Rc::new(RefCell::new(0u32));
        let (lines, mut out) = capture();

        let calls = Rc::clone(&headless_calls);
        let headless = move |_req: &CliRequest| -> Outcome {
            *calls.borrow_mut() += 1;
            Outcome::Success(CliPayload::Memory(memory_snapshot()))
        };
        let args = CliArgs {
            command: Command::Status,
            json: false,
        };
        let code = resolve(&args, &transport, &headless, &mut out);

        assert_eq!(code, 3, "forwarded response's own exit code is returned");
        assert_eq!(*headless_calls.borrow(), 0, "headless must not run");
        assert_eq!(*transport.seen.lock().unwrap(), vec![Command::Status]);
        assert!(
            !lines.borrow().is_empty(),
            "the forwarded payload is printed"
        );
    }

    #[test]
    fn transport_failure_falls_back_to_headless_execution() {
        let transport = FakeTransport::serving(0, None);
        let mut broken = transport.clone();
        broken.fail_roundtrip = true;
        let headless_calls = Rc::new(RefCell::new(0u32));
        let (lines, mut out) = capture();

        let calls = Rc::clone(&headless_calls);
        let headless = move |_req: &CliRequest| -> Outcome {
            *calls.borrow_mut() += 1;
            Outcome::InsufficientPrivileges {
                message: String::from("access denied by OS"),
            }
        };
        let args = CliArgs {
            command: Command::Optimize,
            json: false,
        };
        let code = resolve(&args, &broken, &headless, &mut out);

        assert_eq!(code, output::EXIT_PRIVILEGES);
        assert_eq!(*headless_calls.borrow(), 1, "fallback ran exactly once");
        assert!(
            lines
                .borrow()
                .iter()
                .any(|(sink, text)| *sink == Sink::Err && text.contains("denied")),
            "failure reason reaches stderr: {:?}",
            lines.borrow()
        );
    }

    #[test]
    fn json_flag_prints_json_lines_from_the_same_payload() {
        let no_instance = FakeTransport {
            running: false,
            fail_roundtrip: false,
            response: CliResponse {
                exit_code: 0,
                payload: None,
            },
            seen: std::sync::Mutex::new(Vec::new()),
        };
        let (lines, mut out) = capture();
        let headless = |_req: &CliRequest| -> Outcome {
            Outcome::Success(CliPayload::Memory(memory_snapshot()))
        };
        let args = CliArgs {
            command: Command::Memory,
            json: true,
        };
        let code = resolve(&args, &no_instance, &headless, &mut out);

        assert_eq!(code, 0);
        let printed = lines
            .borrow()
            .iter()
            .map(|(_, t)| t.clone())
            .collect::<String>();
        let value: serde_json::Value =
            serde_json::from_str(printed.trim()).expect("stdout is one JSON document");
        assert_eq!(value["kind"], "memory", "{printed}");
        assert!(value.get("availablePhysicalBytes").is_some(), "{printed}");
    }

    // -- Executor: exclusion honored via the CLI path against MockProvider ----

    #[test]
    fn cli_optimize_honors_never_optimize_exclusion_via_mock_provider() {
        let provider = pressure_provider();
        let (store, store_path) = exclusion_store("excl");
        store
            .set_mode(SLACK_PATH, ExclusionMode::NeverOptimize)
            .expect("exclude slack");

        let ctx = OpContext {
            provider: Arc::clone(&provider),
            optimize: Some(optimize_rig(provider, store)),
            exclusions: None,
        };
        let outcome = execute_request(
            &CliRequest {
                command: Command::Optimize,
            },
            &ctx,
        );

        match &outcome {
            Outcome::Success(CliPayload::Optimize(report)) => {
                let skip = report
                    .skipped
                    .iter()
                    .find(|row| row.pid == SLACK_PID)
                    .expect("slack reported as skipped");
                assert_eq!(skip.reason, "EXCLUDED", "gate refused via the CLI entry");
                assert!(
                    !report.optimized.iter().any(|row| row.pid == SLACK_PID),
                    "excluded target never trimmed"
                );
                assert_eq!(exit_code_for(&outcome), output::EXIT_OK);
            }
            other => panic!("expected optimize report payload, got {other:?}"),
        }

        let _ = std::fs::remove_file(store_path);
    }

    #[test]
    fn cli_optimize_without_runner_fails_honestly() {
        let ctx = OpContext {
            provider: pressure_provider(),
            optimize: None,
            exclusions: None,
        };
        let outcome = execute_request(
            &CliRequest {
                command: Command::Optimize,
            },
            &ctx,
        );
        match outcome {
            Outcome::Failure { message, .. } => {
                assert!(
                    message.contains("optimize"),
                    "honest reason names the operation: {message}"
                );
            }
            other => panic!("expected honest failure, got {other:?}"),
        }
    }

    fn skipped(pid: u32, reason: &str) -> SkippedProcessDto {
        SkippedProcessDto {
            pid,
            name: format!("proc{pid}.exe"),
            reason: reason.to_owned(),
            detail: String::new(),
        }
    }

    fn report_with(skips: Vec<SkippedProcessDto>, optimized_count: u32) -> OptimizationReportDto {
        OptimizationReportDto {
            before: crate::optimize::MemoryReadingDto {
                available_bytes: 1,
                commit_bytes: 2,
                pressure: String::from("NORMAL"),
            },
            after: crate::optimize::MemoryReadingDto {
                available_bytes: 3,
                commit_bytes: 4,
                pressure: String::from("NORMAL"),
            },
            optimized_count,
            optimized: Vec::new(),
            skipped: skips,
            sustained_recovered_bytes: 0,
            honest_outcome: String::from("minimal"),
        }
    }

    // -- Exit-code classification (pure) ---------------------------------------

    #[test]
    fn all_access_denied_attempts_with_zero_successes_is_privileges() {
        let report = report_with(
            vec![skipped(1, "ACCESS_DENIED"), skipped(2, "ACCESS_DENIED")],
            0,
        );
        match classify_report(&report) {
            Outcome::InsufficientPrivileges { message } => {
                assert!(!message.is_empty());
            }
            other => panic!("expected privileges classification, got {other:?}"),
        }
    }

    #[test]
    fn mixed_or_gate_denied_reports_stay_normal_successes() {
        let mixed = report_with(vec![skipped(1, "EXCLUDED"), skipped(2, "ACCESS_DENIED")], 0);
        assert!(matches!(classify_report(&mixed), Outcome::Success(_)));

        let gate_denied = report_with(vec![skipped(1, "PROTECTED")], 0);
        assert!(matches!(classify_report(&gate_denied), Outcome::Success(_)));

        let healthy = report_with(Vec::new(), 5);
        match classify_report(&healthy) {
            Outcome::Success(CliPayload::Optimize(_)) => {}
            other => panic!("report should ride inside the success payload: {other:?}"),
        }
    }

    #[test]
    fn snapshot_access_denied_is_insufficient_privileges_other_errors_fail() {
        let denied = ManualRunError::Snapshot(ProviderError::AccessDenied);
        assert!(matches!(
            classify_run_error(&denied),
            Outcome::InsufficientPrivileges { .. }
        ));
        let broken = ManualRunError::Snapshot(ProviderError::Unsupported);
        assert!(matches!(
            classify_run_error(&broken),
            Outcome::Failure { .. }
        ));
    }

    #[test]
    fn busy_run_is_a_failure_carrying_the_structured_status(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let provider = pressure_provider();
        let store_path = temp_json("busy");
        let empty_store = Arc::new(crate::persistence::ExclusionStore::open(
            store_path.clone(),
        )?);
        let runner = optimize_rig(Arc::clone(&provider), empty_store);
        let ctx = OpContext {
            provider: Arc::clone(&provider),
            optimize: Some(runner),
            exclusions: None,
        };

        let first = execute_request(
            &CliRequest {
                command: Command::Optimize,
            },
            &ctx,
        );
        assert!(matches!(first, Outcome::Success(_)), "{first:?}");

        let second = execute_request(
            &CliRequest {
                command: Command::Optimize,
            },
            &ctx,
        );
        match &second {
            Outcome::Failure {
                payload:
                    Some(CliPayload::OptimizeBusy {
                        retry_after_secs, ..
                    }),
                ..
            } => {
                assert!(*retry_after_secs > 0, "honest countdown");
            }
            other => panic!("expected structured busy failure, got {other:?}"),
        }
        assert_eq!(exit_code_for(&second), output::EXIT_FAILURE);
        let _ = std::fs::remove_file(store_path);
        Ok(())
    }

    // -- Wire protocol over a real loopback socket ------------------------------

    #[test]
    fn protocol_roundtrip_over_real_loopback_socket() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let addr = listener.local_addr().expect("addr");
        let exec: Executor =
            Arc::new(|_req| Outcome::Success(CliPayload::Memory(memory_snapshot())));
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            handle_one_connection(stream, exec);
        });

        let mut client = TcpStream::connect(addr).expect("connect");
        write_request(
            &mut client,
            &CliRequest {
                command: Command::Memory,
            },
        )
        .expect("write request");
        let response = read_response(BufReader::new(client)).expect("read response");
        server.join().expect("server thread clean");

        assert_eq!(response.exit_code, output::EXIT_OK);
        let payload = response.payload.expect("payload present");
        assert_eq!(payload["kind"], "memory");
    }

    #[test]
    fn unparsable_request_gets_usage_error_envelope() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let addr = listener.local_addr().expect("addr");
        let exec: Executor = Arc::new(|_req| -> Outcome {
            unreachable!("the executor must never see unparsable bytes")
        });
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            handle_one_connection(stream, exec);
        });

        let mut client = TcpStream::connect(addr).expect("connect");
        client.write_all(b"this is not json\n").expect("garbage");
        let response = read_response(BufReader::new(client)).expect("envelope");
        server.join().expect("server thread clean");

        assert_eq!(response.exit_code, output::EXIT_USAGE);
        assert!(response.payload.is_none());
    }

    // -- Port file + transport plumbing -----------------------------------------

    #[test]
    fn port_file_roundtrip_and_stale_detection() {
        let dir = temp_json("portdir").with_extension("d");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(PORT_FILE_NAME);
        write_port_file(&path, 45_123).expect("publish");

        let transport = LoopbackTransport::new(&dir);
        assert_eq!(transport.read_port().expect("parse"), 45_123);
        assert!(
            !transport.instance_running(),
            "nothing listens on that port"
        );

        // A corrupt port file reads as "no instance", never a crash.
        std::fs::write(&path, "not-a-port\n").expect("corrupt");
        assert!(!LoopbackTransport::new(&dir).instance_running());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn default_data_dir_ends_with_the_app_identifier() {
        let dir = default_data_dir();
        assert_eq!(
            dir.file_name().and_then(|name| name.to_str()),
            Some("com.mary-rose.sefiram"),
            "headless dir must match the GUI app_data_dir convention: {dir:?}"
        );
    }
}
