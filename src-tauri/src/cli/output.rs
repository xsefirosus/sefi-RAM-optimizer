//! CLI output layer (plan P5-T6, spec Section 27): exit codes + rendering.
//!
//! ONE typed [`CliPayload`] per operation feeds BOTH renderers — human text
//! and `--json` — so the two formats can never disagree about facts. Payload
//! variants reuse the exact wire DTOs the GUI already serves
//! (`OptimizationReportDto`, platform plain-data types) instead of inventing
//! parallel shapes; `Deserialize` is derived so a forwarded response can be
//! reconstructed into the same typed view on the CLI side of the pipe.
//!
//! Exit codes are spec Section 27 verbatim and defined exactly once here:
//! `0` success, `1` operation failed, `2` invalid arguments,
//! `3` insufficient privileges.

use serde::{Deserialize, Serialize};

use crate::commands::HealthSummaryWire;
use crate::optimize::OptimizationReportDto;
use crate::platform::types::{MemorySnapshot, ProcessSnapshot, SystemInfo};

// ── Exit codes (spec Section 27, single definition site) ────────────────────

/// Success.
pub const EXIT_OK: u8 = 0;
/// Operation failed.
pub const EXIT_FAILURE: u8 = 1;
/// Invalid arguments.
pub const EXIT_USAGE: u8 = 2;
/// Insufficient privileges.
pub const EXIT_PRIVILEGES: u8 = 3;

/// What an executed operation produced, before exit-code mapping.
///
/// `Failure` may still carry a structured payload (e.g. the optimize-busy
/// status) alongside its message; the printer shows both honestly.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The operation ran; print the payload; exit 0.
    Success(CliPayload),
    /// The operation did not complete; exit 1.
    Failure {
        /// Optional structured detail worth printing even in failure.
        payload: Option<CliPayload>,
        /// Human reason line (stderr).
        message: String,
    },
    /// The OS refused the work because this process lacks privilege; exit 3.
    InsufficientPrivileges { message: String },
}

/// Map an operation outcome onto the spec Section 27 exit code. Pure.
#[must_use]
pub fn exit_code_for(outcome: &Outcome) -> u8 {
    match outcome {
        Outcome::Success(_) => EXIT_OK,
        Outcome::Failure { .. } => EXIT_FAILURE,
        Outcome::InsufficientPrivileges { .. } => EXIT_PRIVILEGES,
    }
}

/// Machine-readable payload for every command, internally tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CliPayload {
    /// One-glance status (`--status`).
    Status {
        /// SefiRAM package version.
        version: String,
        /// Whether THIS process runs with an administrator token.
        elevated: bool,
        /// Static host description from the provider.
        info: SystemInfo,
        /// Live memory sample from the provider.
        snapshot: MemorySnapshot,
    },
    /// Detailed memory metrics (`--memory`); platform type doubles as wire.
    Memory(MemorySnapshot),
    /// Process table rows, working-set descending (`--processes`).
    Processes {
        /// Working-set descending, pid-asc tie-break, capped 25.
        processes: Vec<ProcessSnapshot>,
    },
    /// Full manual-run receipt (`--optimize`); the SAME Section 17 DTO the
    /// GUI result screen renders.
    Optimize(OptimizationReportDto),
    /// Run refused by the run-level cooldown gate — structured busy value,
    /// not an error shape.
    OptimizeBusy {
        /// `GlobalBlockReason::label()` vocabulary.
        reason: String,
        /// Whole seconds until the binding deadline (ceil).
        retry_after_secs: u64,
    },
    /// Host diagnostics (`--diagnostics`): static info + live health score
    /// through the dashboard's own mapping.
    Diagnostics {
        /// SefiRAM package version.
        version: String,
        /// Static host description from the provider.
        info: SystemInfo,
        /// Health summary wire (same mapping the dashboard uses).
        health: HealthSummaryWire,
    },
}

/// Render a payload for humans (plain text lines on stdout).
///
/// Deterministic: equal payloads render byte-identically, so tests can pin
/// exact lines. Bytes render as whole GiB with one decimal (GB-style labels,
/// dashboard precedent); raw byte counts stay visible in the process table.
#[must_use]
pub fn render_human(payload: &CliPayload) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let gib = |bytes: u64| format!("{:.1} GiB", bytes as f64 / GIB);

    match payload {
        CliPayload::Status {
            version,
            elevated,
            info,
            snapshot,
        } => {
            let mut lines = vec![
                format!("SefiRAM {version}"),
                format!(
                    "Host: Windows {} (build {}) {}",
                    info.windows_version, info.build_number, info.architecture
                ),
                format!(
                    "RAM: total {} available {}",
                    gib(info.total_ram_bytes),
                    gib(snapshot.available_physical_bytes)
                ),
                format!("Elevated: {}", yes_no(*elevated)),
                format!(
                    "Pressure: {} commit {} / {}",
                    pressure_label(snapshot),
                    gib(snapshot.commit_usage_bytes),
                    gib(snapshot.commit_limit_bytes)
                ),
                String::from("Tip: --memory for details, --diagnostics for the health score."),
            ];
            lines.push(String::new());
            lines.join("\n")
        }
        CliPayload::Memory(snap) => {
            let mut lines = vec![
                String::from("Memory snapshot"),
                format!(
                    "Physical: used {} / total {}",
                    gib(snap.used_physical_bytes),
                    gib(snap.total_physical_bytes)
                ),
                format!("Available: {}", gib(snap.available_physical_bytes)),
                format!(
                    "Commit: {} / {} ({})",
                    gib(snap.commit_usage_bytes),
                    gib(snap.commit_limit_bytes),
                    snap.commit_percentage
                        .map(|pct| format!("{pct:.1}%"))
                        .unwrap_or_else(|| String::from("no reading"))
                ),
            ];
            if let Some(paged) = snap.paged_pool_bytes {
                lines.push(format!(
                    "Pools: paged {} nonpaged {}",
                    gib(paged),
                    snap.nonpaged_pool_bytes.map(gib).unwrap_or_default()
                ));
            }
            lines.push(format!("Pressure: {}", pressure_label(snap)));
            lines.push(String::new());
            lines.join("\n")
        }
        CliPayload::Processes { processes: rows } => {
            let mut lines = vec![format!("Processes ({} shown):", rows.len())];
            lines.push(format!(
                "{:>7}  {:<24} {:>12} {:>8}",
                "PID", "NAME", "WORKING SET", "CPU%"
            ));
            for row in rows {
                let ws = row
                    .working_set_bytes
                    .map(|b| b.to_string())
                    .unwrap_or_else(|| String::from("-"));
                let cpu = row
                    .cpu_percent
                    .map(|c| format!("{c:.1}"))
                    .unwrap_or_else(|| String::from("-"));
                let denied = if row.access_denied {
                    " [access denied]"
                } else {
                    ""
                };
                lines.push(format!(
                    "{:>7}  {:<24} {:>12} {:>8}{}",
                    row.pid, row.name, ws, cpu, denied
                ));
            }
            lines.push(String::new());
            lines.join("\n")
        }
        CliPayload::Optimize(report) => {
            let mut lines = vec![
                format!(
                    "Optimize run: before pressure {} after pressure {}",
                    report.before.pressure, report.after.pressure
                ),
                format!(
                    "Available RAM: {} -> {}",
                    gib(report.before.available_bytes),
                    gib(report.after.available_bytes)
                ),
                format!(
                    "Commit: {} -> {}",
                    gib(report.before.commit_bytes),
                    gib(report.after.commit_bytes)
                ),
                format!(
                    "Optimized: {} processes, sustained recovery {} bytes",
                    report.optimized_count, report.sustained_recovered_bytes
                ),
                format!("Honest outcome: {}", report.honest_outcome),
            ];
            for row in &report.optimized {
                lines.push(format!(
                    "  trimmed pid {} {} -> {} ({}, recovered {} bytes)",
                    row.pid,
                    row.name,
                    gib(row.timeline.t30),
                    row.outcome,
                    row.recovered_bytes
                ));
            }
            if !report.skipped.is_empty() {
                lines.push(format!("Skipped: {}", report.skipped.len()));
                for row in &report.skipped {
                    lines.push(format!(
                        "  skipped pid {} {}: {}",
                        row.pid, row.reason, row.detail
                    ));
                }
            }
            lines.push(String::new());
            lines.join("\n")
        }
        CliPayload::OptimizeBusy {
            reason,
            retry_after_secs,
        } => {
            let lines = [
                String::from("Optimize did not run: another run is cooling down."),
                format!("Reason: {reason}; retry after {retry_after_secs}s."),
                String::new(),
            ];
            lines.join("\n")
        }
        CliPayload::Diagnostics {
            version,
            info,
            health,
        } => {
            let factors = health
                .factors
                .iter()
                .map(|f| format!("  {}: contribution {:.2}", f.kind, f.contribution))
                .collect::<Vec<_>>();
            let mut lines = vec![
                format!("Diagnostics for SefiRAM {version}"),
                format!(
                    "Windows {} build {} on {} ({} cores)",
                    info.windows_version, info.build_number, info.architecture, info.logical_cores
                ),
                format!("Elevated: {}", yes_no(info.elevated)),
                format!("Health score: {} ({})", health.score, health.category),
                String::from("Factors:"),
            ];
            lines.extend(factors);
            lines.push(String::new());
            lines.join("\n")
        }
    }
}

fn yes_no(flag: bool) -> &'static str {
    if flag {
        "yes"
    } else {
        "no"
    }
}

fn pressure_label(snapshot: &MemorySnapshot) -> String {
    crate::intelligence::pressure::classify(&crate::intelligence::pressure::inputs_from_snapshot(
        snapshot,
    ))
    .label()
    .to_owned()
}

/// Render a payload as pretty JSON (the `--json` contract).
///
/// # Errors
/// Only when a payload cannot serialize, which the derive-based shapes make
/// practically unreachable; surfaced as an error string rather than panicked.
pub fn render_json(payload: &CliPayload) -> Result<String, String> {
    serde_json::to_string_pretty(payload).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> MemorySnapshot {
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
            paged_pool_bytes: Some(104_857_600),
            nonpaged_pool_bytes: Some(52_428_800),
            system_cache_bytes: None,
            page_faults_per_sec: None,
            hard_page_faults_per_sec: Some(2.0),
        }
    }

    // ── Exit-code mapping (pure) ─────────────────────────────────────────────

    #[test]
    fn success_maps_to_zero() {
        assert_eq!(
            exit_code_for(&Outcome::Success(CliPayload::Memory(sample_snapshot()))),
            0
        );
    }

    #[test]
    fn failure_maps_to_one_even_with_structured_payload() {
        let outcome = Outcome::Failure {
            payload: Some(CliPayload::OptimizeBusy {
                reason: "GLOBAL_COOLDOWN".into(),
                retry_after_secs: 42,
            }),
            message: "run is cooling down".into(),
        };
        assert_eq!(exit_code_for(&outcome), 1);
    }

    #[test]
    fn insufficient_privileges_maps_to_three() {
        assert_eq!(
            exit_code_for(&Outcome::InsufficientPrivileges {
                message: "access denied".into()
            }),
            3
        );
    }

    #[test]
    fn usage_constants_match_spec_section_27() {
        assert_eq!(EXIT_OK, 0);
        assert_eq!(EXIT_FAILURE, 1);
        assert_eq!(EXIT_USAGE, 2, "invalid arguments");
        assert_eq!(EXIT_PRIVILEGES, 3);
    }

    // ── JSON rendering ──────────────────────────────────────────────────────

    #[test]
    fn json_render_is_camel_case_tagged_and_parseable() -> Result<(), String> {
        let json = render_json(&CliPayload::Memory(sample_snapshot()))?;
        let value: serde_json::Value = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        assert_eq!(value["kind"], "memory", "{json}");
        assert!(
            value.get("availablePhysicalBytes").is_some(),
            "camelCase field names: {json}"
        );
        Ok(())
    }

    #[test]
    fn json_optimize_busy_keeps_structured_shape() -> Result<(), String> {
        let json = render_json(&CliPayload::OptimizeBusy {
            reason: "POST_RUN_FREEZE".into(),
            retry_after_secs: 7,
        })?;
        let value: serde_json::Value = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        assert_eq!(value["kind"], "optimizeBusy", "{json}");
        assert_eq!(value["reason"], "POST_RUN_FREEZE", "{json}");
        assert_eq!(value["retryAfterSecs"], 7, "{json}");
        Ok(())
    }

    #[test]
    fn json_processes_renders_kind_and_array_and_roundtrips() -> Result<(), String> {
        let row = ProcessSnapshot {
            pid: 123,
            name: "a.exe".into(),
            access_denied: false,
            executable_path: Some(r"C:\a.exe".into()),
            cpu_percent: Some(1.0),
            working_set_bytes: Some(1_024),
            private_bytes: None,
            commit_bytes: None,
            peak_working_set_bytes: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            page_fault_count: None,
            thread_count: None,
            handle_count: None,
            start_time_ms: None,
        };
        let payload = CliPayload::Processes {
            processes: vec![row.clone()],
        };
        let json = render_json(&payload)?;
        let value: serde_json::Value = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        assert_eq!(value["kind"], "processes", "{json}");
        assert!(
            value.get("processes").and_then(|v| v.as_array()).is_some(),
            "processes array: {json}"
        );
        assert_eq!(value["processes"][0]["pid"], 123, "{json}");
        // roundtrip via typed envelope
        let reparsed: CliPayload = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        assert_eq!(reparsed, payload, "roundtrip must preserve variant");
        Ok(())
    }

    // ── Human rendering ─────────────────────────────────────────────────────

    #[test]
    fn human_memory_renders_gib_facts() {
        let text = render_human(&CliPayload::Memory(sample_snapshot()));
        assert!(text.contains("Available"), "{text}");
        assert!(text.contains("3.5"), "3758096384 bytes ≈ 3.5 GiB: {text}");
        assert!(text.contains("Commit"), "{text}");
    }

    #[test]
    fn human_status_includes_version_and_pressure_line() {
        let info = SystemInfo {
            windows_version: "10.0.26200".into(),
            build_number: 26200,
            architecture: "x86_64".into(),
            total_ram_bytes: 17_179_869_184,
            cpu_model: "Test CPU".into(),
            logical_cores: 16,
            pagefiles: Vec::new(),
            elevated: true,
        };
        let text = render_human(&CliPayload::Status {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            elevated: true,
            info,
            snapshot: sample_snapshot(),
        });
        assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
        assert!(text.contains("Elevated:"), "{text}");
    }

    #[test]
    fn human_processes_lists_pid_name_and_working_set() {
        let row = ProcessSnapshot {
            pid: 7200,
            name: "photoshop.exe".into(),
            access_denied: false,
            executable_path: None,
            cpu_percent: Some(1.5),
            working_set_bytes: Some(1_610_612_736),
            private_bytes: None,
            commit_bytes: None,
            peak_working_set_bytes: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            page_fault_count: None,
            thread_count: None,
            handle_count: None,
            start_time_ms: None,
        };
        let text = render_human(&CliPayload::Processes {
            processes: vec![row],
        });
        assert!(text.contains("7200"), "{text}");
        assert!(text.contains("photoshop.exe"), "{text}");
        assert!(text.contains("1610612736"), "{text}");
    }

    #[test]
    fn human_access_denied_rows_are_labeled_not_hidden() {
        let mut row = ProcessSnapshot {
            pid: 9999,
            name: "secret.exe".into(),
            access_denied: true,
            executable_path: None,
            cpu_percent: None,
            working_set_bytes: None,
            private_bytes: None,
            commit_bytes: None,
            peak_working_set_bytes: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            page_fault_count: None,
            thread_count: None,
            handle_count: None,
            start_time_ms: None,
        };
        let text = render_human(&CliPayload::Processes {
            processes: vec![row.clone()],
        });
        assert!(text.contains("access denied"), "{text}");
        row.pid = 1;
    }

    #[test]
    fn human_optimize_reports_counts_and_honest_outcome() {
        let report = OptimizationReportDto {
            before: crate::optimize::MemoryReadingDto {
                available_bytes: 100,
                commit_bytes: 200,
                pressure: "HIGH".into(),
            },
            after: crate::optimize::MemoryReadingDto {
                available_bytes: 300,
                commit_bytes: 200,
                pressure: "NORMAL".into(),
            },
            optimized_count: 2,
            optimized: Vec::new(),
            skipped: Vec::new(),
            sustained_recovered_bytes: 1234,
            honest_outcome: String::from("minimal"),
        };
        let text = render_human(&CliPayload::Optimize(report));
        assert!(text.contains("minimal"), "{text}");
        assert!(text.contains("1234"), "{text}");
        assert!(text.contains('2'), "{text}");
    }
}
