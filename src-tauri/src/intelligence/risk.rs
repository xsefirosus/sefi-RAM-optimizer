//! Process risk classification (plan P2-T5, spec Section 10).
//!
//! One pure function: [`classify_risk(&RiskSignals) -> RiskLevel`]. The
//! verdict combines **five strong protecting signals** collected by the
//! platform layer (spec Section 10):
//!
//! 1. Executable path resides under `%SystemRoot%` (which includes
//!    `%SystemRoot%\System32`).
//! 2. Process token is a service account (`SYSTEM`, `LOCAL SERVICE`,
//!    `NETWORK SERVICE`) — matched by well-known SID, immune to locale.
//! 3. `IsProcessCritical` returns true.
//! 4. PPL heuristic: opening the process fails even with
//!    `PROCESS_QUERY_LIMITED_INFORMATION` (protected-process-light targets
//!    reject every handle level, even elevated).
//! 5. Session 0 membership (the services session).
//!
//! **Any single strong signal → [`RiskLevel::Protected`]** (spec Section 10).
//!
//! Name matching alone **never** protects (spec Section 10: "Do not rely on
//! process names alone"). A process whose image name matches one of the
//! spec Section 10 critical-Windows names but which carries *no* protecting
//! signal is a spoof candidate and classifies [`RiskLevel::HighRisk`] — e.g.
//! `svchost.exe` in `C:\Users\x\Downloads\` is NOT protected but IS high
//! risk, while real `System32\svchost.exe` is PROTECTED (its *path* signal
//! protects it, never its name).
//!
//! Insufficient evidence → [`RiskLevel::Unknown`], and [`effective_risk`]
//! maps `Unknown → HighRisk` so optimization decisions fail closed
//! (spec Section 10: "`UNKNOWN` must be treated as `HIGH_RISK` ... Fail
//! closed, never open").
//!
//! Honesty rules inherited from the platform layer: a signal that could not
//! be observed is `None`/absent and contributes nothing. Absence of evidence
//! of danger is never read as proof of safety, which is why
//! [`RiskLevel::Safe`] is deliberately unreachable from the current signal
//! set: nothing collected today constitutes positive proof of safety.
//! Upgrade path (`sefi:`): when Authenticode verification lands (spec
//! Section 5), a verified-Microsoft publisher signal may add an affirmative
//! safety rule producing `Safe`.

use crate::intelligence::thresholds::RISK_PROTECTED_PROCESS_NAMES;

/// Process risk classification (spec Section 10 vocabulary).
///
/// There is deliberately **no derived total order**: `Unknown` is not a point
/// on the safe-to-protected scale, it is the absence of a verdict, resolved
/// only through [`effective_risk`] at optimization-decision time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum RiskLevel {
    /// Affirmatively proven safe. Not produced by the current signal set
    /// (see module docs); reserved so consumers can match exhaustively.
    Safe,
    /// Ordinary user-mode application: inspectable, non-service account,
    /// not critical, executable outside `%SystemRoot%`, user session.
    LowRisk,
    /// Partially inspected: some benign evidence exists but identity gaps
    /// remain (e.g. path unresolvable). Eligible only with extra caution.
    ModerateRisk,
    /// Spoof-shaped (critical-system image name without protecting evidence)
    /// or the fail-closed reading of [`RiskLevel::Unknown`].
    HighRisk,
    /// At least one strong protecting signal fired. Never optimize.
    Protected,
    /// Could not gather enough evidence to judge. Treated as
    /// [`RiskLevel::HighRisk`] by [`effective_risk`] — fail closed.
    #[default]
    Unknown,
}

impl RiskLevel {
    /// Uppercase wire/display label matching the spec Section 10 state list.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            RiskLevel::Safe => "SAFE",
            RiskLevel::LowRisk => "LOW_RISK",
            RiskLevel::ModerateRisk => "MODERATE_RISK",
            RiskLevel::HighRisk => "HIGH_RISK",
            RiskLevel::Protected => "PROTECTED",
            RiskLevel::Unknown => "UNKNOWN",
        }
    }
}

/// Per-process evidence collected by the platform layer, consumed purely
/// here. Plain primitives only — no platform types cross this seam.
///
/// Every `Option` field is `None` exactly when the corresponding OS query
/// did not succeed; absence contributes nothing and is never read as a
/// negative answer (platform honesty rule inherited from P2-T2/P2-T3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RiskSignals {
    /// Image name without directory, e.g. `"svchost.exe"` (case preserved;
    /// comparison lowercases). `None` when even the Toolhelp snapshot could
    /// not supply one.
    pub image_name: Option<String>,
    /// Full executable path from `QueryFullProcessImageNameW`; `None` when
    /// unresolvable (access denied / vanished mid-query).
    pub executable_path: Option<String>,
    /// `%SystemRoot%` of the running OS (e.g. `C:\Windows`), used to
    /// evaluate the path-under-root protecting signal. `None` only if the
    /// environment variable is absent (degrades that one signal).
    pub system_root: Option<String>,
    /// Token is `SYSTEM`, `LOCAL SERVICE`, or `NETWORK SERVICE`
    /// (well-known SIDs S-1-5-18/19/20). `None` when the token could not be
    /// opened or read.
    pub service_account: Option<bool>,
    /// `IsProcessCritical` verdict; `None` when the call failed.
    pub is_critical: Option<bool>,
    /// Session-0 membership (`ProcessIdToSessionId == 0`). `None` when the
    /// session id could not be read.
    pub session_zero: Option<bool>,
    /// PPL heuristic (spec Section 10): opening the process failed with
    /// access denied even at `PROCESS_QUERY_LIMITED_INFORMATION`. Not an
    /// `Option`: the probe itself either ran and was denied (`true`), ran
    /// and succeeded / failed for another reason (`false`), or the whole
    /// collection returned an error instead of signals.
    ///
    /// Honesty note: open-denied is not *proof* of PPL — a locked-down DACL
    /// on a non-PPL process produces the same observable. The spec's own
    /// remedy for exactly this ambiguity is fail-closed classification as
    /// protected ("classify as PROTECTED, do not retry").
    pub ppl_open_denied: bool,
}

/// Classify one evidence bundle into a [`RiskLevel`] (pure, deterministic).
///
/// Decision order (each rule only runs when the previous did not fire):
///
/// 1. **Any single strong signal** → `Protected` (spec Section 10).
/// 2. **Insufficient context evidence** — no executable path, no account,
///    no critical verdict, no session id — → `Unknown`. The image name does
///    not count as evidence (spoofable), so a name-only row is honestly
///    unknown rather than graded on its name.
/// 3. **Spoof shape** — image name matches a spec Section 10
///    critical-Windows name while nothing protects the process — →
///    `HighRisk`. Never `Protected`: the name alone must not protect.
/// 4. **Affirmatively ordinary** — inspectable path outside `%SystemRoot%`,
///    non-service account, not critical, non-zero session — → `LowRisk`.
/// 5. Otherwise some evidence exists but gaps remain → `ModerateRisk`.
#[must_use]
pub fn classify_risk(signals: &RiskSignals) -> RiskLevel {
    // Rule 1: any single strong signal protects (spec Section 10).
    let path_protects = match (&signals.executable_path, &signals.system_root) {
        (Some(path), Some(root)) => path_is_under(path, root),
        _ => false,
    };
    if signals.ppl_open_denied
        || path_protects
        || signals.service_account == Some(true)
        || signals.is_critical == Some(true)
        || signals.session_zero == Some(true)
    {
        return RiskLevel::Protected;
    }

    // Rule 2: insufficient context evidence → Unknown. The image name is
    // deliberately not evidence (spoofable), so a name-only row stays
    // honestly unknown instead of being graded on its name.
    let any_evidence = signals.executable_path.is_some()
        || signals.service_account.is_some()
        || signals.is_critical.is_some()
        || signals.session_zero.is_some();
    if !any_evidence {
        return RiskLevel::Unknown;
    }

    // Rule 3: spoof shape — critical-system name, nothing protecting.
    // Caps at HighRisk; a name must never protect and never be ignored.
    if signals
        .image_name
        .as_deref()
        .is_some_and(matches_protected_name)
    {
        return RiskLevel::HighRisk;
    }

    // Rule 4: affirmatively ordinary application on every inspected axis.
    if signals.executable_path.is_some()
        && signals.service_account == Some(false)
        && signals.is_critical == Some(false)
        && signals.session_zero == Some(false)
    {
        return RiskLevel::LowRisk;
    }

    // Rule 5: real evidence exists but identity gaps remain.
    RiskLevel::ModerateRisk
}

/// Resolve a [`RiskLevel`] to the level optimization decisions must honor.
///
/// Spec Section 10: "`UNKNOWN` must be treated as `HIGH_RISK` for
/// optimization purposes. Fail closed, never open." Every other level maps
/// to itself; in particular [`RiskLevel::Protected`] stays protected and can
/// never be downgraded by this function.
#[must_use]
pub fn effective_risk(level: RiskLevel) -> RiskLevel {
    match level {
        RiskLevel::Unknown => RiskLevel::HighRisk,
        resolved => resolved,
    }
}

/// Whether `path` resides under directory `root` (`%SystemRoot%` semantics).
///
/// Case-insensitive (Windows filesystem) and separator-normalizing
/// (`/` ≡ `\`). Requires a path-separator boundary after the root so
/// `C:\Windows-evikits\System32\x.exe` does NOT match root `C:\Windows`.
/// An empty or unusable input yields `false` (the signal simply cannot
/// fire); absolute paths are assumed, which is what the platform collector
/// supplies (`QueryFullProcessImageNameW` returns fully qualified Win32
/// paths and `%SystemRoot%` is absolute).
fn path_is_under(executable_path: &str, system_root: &str) -> bool {
    fn normalize(text: &str) -> String {
        text.trim().to_ascii_lowercase().replace('/', "\\")
    }
    let path = normalize(executable_path);
    let root = normalize(system_root);
    let root = root.trim_end_matches('\\');
    if path.is_empty() || root.is_empty() {
        return false;
    }
    if path == root {
        // A file path equal to the directory itself is unusable evidence,
        // not protection.
        return false;
    }
    path.starts_with(&format!("{root}\\"))
}

/// Whether an image name matches one of the spec Section 10
/// critical-Windows names, case-insensitively.
///
/// This is **suspicion, never protection**: callers use it only for the
/// spoof-shape rule, which caps at [`RiskLevel::HighRisk`].
fn matches_protected_name(image_name: &str) -> bool {
    let lowered = image_name.trim().to_ascii_lowercase();
    RISK_PROTECTED_PROCESS_NAMES
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(&lowered))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fully inspected, affirmatively ordinary user application.
    fn benign_full() -> RiskSignals {
        RiskSignals {
            image_name: Some("coolnotes.exe".into()),
            executable_path: Some(r"C:\Program Files\CoolNotes\coolnotes.exe".into()),
            system_root: Some(r"C:\Windows".into()),
            service_account: Some(false),
            is_critical: Some(false),
            session_zero: Some(false),
            ppl_open_denied: false,
        }
    }

    /// The plan's mandated spoof fixture: a critical-system image name in a
    /// user-writable location, otherwise fully inspectable and unremarkable.
    fn downloads_svchost() -> RiskSignals {
        RiskSignals {
            image_name: Some("svchost.exe".into()),
            executable_path: Some(r"C:\Users\x\Downloads\svchost.exe".into()),
            system_root: Some(r"C:\Windows".into()),
            service_account: Some(false),
            is_critical: Some(false),
            session_zero: Some(false),
            ppl_open_denied: false,
        }
    }

    /// The plan's mandated real-thing fixture: actual System32 svchost.exe,
    /// running as SYSTEM in session 0 — every corroborating signal present.
    fn system32_svchost() -> RiskSignals {
        RiskSignals {
            image_name: Some("svchost.exe".into()),
            executable_path: Some(r"C:\Windows\System32\svchost.exe".into()),
            system_root: Some(r"C:\Windows".into()),
            service_account: Some(true),
            is_critical: Some(false), // svchost itself is not IsProcessCritical
            session_zero: Some(true),
            ppl_open_denied: false,
        }
    }

    // ── Mandated scenarios (plan P2-T5) ──────────────────────────────────────

    /// Plan: "svchost.exe in C:\Users\x\Downloads\ is NOT protected but IS
    /// high risk."
    #[test]
    fn svchost_in_downloads_is_not_protected_but_high_risk() {
        let level = classify_risk(&downloads_svchost());
        assert_eq!(level, RiskLevel::HighRisk);
        assert_ne!(level, RiskLevel::Protected);
        // And optimization decisions must honor it as risk, fail-closed:
        assert_eq!(effective_risk(level), RiskLevel::HighRisk);
    }

    /// Plan: "Real System32\svchost.exe is PROTECTED." The protecting signal
    /// is its path under `%SystemRoot%\System32` (plus service account and
    /// session 0 corroborating) — never the name.
    #[test]
    fn real_system32_svchost_is_protected() {
        assert_eq!(classify_risk(&system32_svchost()), RiskLevel::Protected);
    }

    // ── Name alone NEVER protects ────────────────────────────────────────────

    /// Every critical-system image name from the spec list, placed in a
    /// user directory with fully benign context, must stay below Protected.
    #[test]
    fn protected_names_alone_never_protect_anywhere() {
        for name in RISK_PROTECTED_PROCESS_NAMES {
            let spoof = RiskSignals {
                image_name: Some((*name).to_owned()),
                executable_path: Some(format!(r"C:\Users\x\AppData\Local\Temp\{name}")),
                ..benign_full()
            };
            let level = classify_risk(&spoof);
            assert_eq!(
                level,
                RiskLevel::HighRisk,
                "name {name:?} must cap at HighRisk"
            );
            assert_ne!(
                effective_risk(level),
                RiskLevel::Protected,
                "name {name:?} must never protect"
            );
        }
    }

    /// Case variations of a spoofed name are still just suspicion.
    #[test]
    fn spoof_detection_is_case_insensitive() {
        let spoof = RiskSignals {
            image_name: Some("SvChOsT.EXE".into()),
            ..downloads_svchost()
        };
        assert_eq!(classify_risk(&spoof), RiskLevel::HighRisk);
    }

    // ── Insufficient evidence → Unknown ──────────────────────────────────────

    /// Zero context evidence (no path, no account, no critical verdict, no
    /// session) → Unknown, even when the open succeeded.
    #[test]
    fn missing_signals_classify_unknown() {
        let blind = RiskSignals::default();
        assert_eq!(classify_risk(&blind), RiskLevel::Unknown);
    }

    /// A name-only row (access-denied enumeration shape) is honestly
    /// Unknown — the spoof rule must not outrank evidence insufficiency.
    /// `effective_risk` still fails it closed to HighRisk downstream.
    #[test]
    fn name_only_row_is_unknown_not_graded_on_the_name() {
        let row = RiskSignals {
            image_name: Some("services.exe".into()),
            ..RiskSignals::default()
        };
        assert_eq!(classify_risk(&row), RiskLevel::Unknown);
        assert_eq!(effective_risk(RiskLevel::Unknown), RiskLevel::HighRisk);
    }

    /// One single observable (here: only the session id read) is already
    /// enough to leave Unknown — into ModerateRisk, since gaps remain.
    #[test]
    fn single_observable_leaves_unknown_into_moderate() {
        let partial = RiskSignals {
            session_zero: Some(false),
            ..RiskSignals::default()
        };
        assert_eq!(classify_risk(&partial), RiskLevel::ModerateRisk);
    }

    // ── Each strong signal alone triggers Protected ──────────────────────────

    /// Starting from fully-benign evidence, flipping exactly one strong
    /// signal at a time must always reach Protected.
    #[test]
    fn each_strong_signal_alone_triggers_protected() {
        let mut path_protects = benign_full();
        path_protects.executable_path = Some(r"C:\Windows\explorer.exe".into());
        assert_eq!(classify_risk(&path_protects), RiskLevel::Protected);

        let mut account_protects = benign_full();
        account_protects.service_account = Some(true);
        assert_eq!(classify_risk(&account_protects), RiskLevel::Protected);

        let mut critical_protects = benign_full();
        critical_protects.is_critical = Some(true);
        assert_eq!(classify_risk(&critical_protects), RiskLevel::Protected);

        let mut ppl_protects = benign_full();
        ppl_protects.ppl_open_denied = true;
        assert_eq!(classify_risk(&ppl_protects), RiskLevel::Protected);

        let mut session_protects = benign_full();
        session_protects.session_zero = Some(true);
        assert_eq!(classify_risk(&session_protects), RiskLevel::Protected);
    }

    /// PPL denial protects even with zero other evidence — the strongest
    /// fail-closed combination.
    #[test]
    fn ppl_denial_with_no_other_evidence_still_protects() {
        let denied = RiskSignals {
            ppl_open_denied: true,
            ..RiskSignals::default()
        };
        assert_eq!(classify_risk(&denied), RiskLevel::Protected);
    }

    // ── Grading of partially / fully benign evidence ─────────────────────────

    #[test]
    fn fully_inspected_benign_app_is_low_risk() {
        assert_eq!(classify_risk(&benign_full()), RiskLevel::LowRisk);
    }

    /// Path resolves outside `%SystemRoot%` but identity queries failed:
    /// some evidence, real gaps → ModerateRisk, not LowRisk.
    #[test]
    fn benign_path_with_identity_gaps_is_moderate() {
        let gappy = RiskSignals {
            service_account: None,
            is_critical: None,
            session_zero: None,
            ..benign_full()
        };
        assert_eq!(classify_risk(&gappy), RiskLevel::ModerateRisk);
    }

    /// An unusable/absent `%SystemRoot%` degrades only the path signal; the
    /// process is graded on what remains (never protected by that path).
    #[test]
    fn missing_system_root_degrades_only_the_path_signal() {
        let no_root = RiskSignals {
            system_root: None,
            ..system32_svchost()
        };
        // Still Protected here via service account + session 0...
        assert_eq!(classify_risk(&no_root), RiskLevel::Protected);

        // ...but the same path with no root reference and no other signals
        // cannot claim protection from the path.
        let only_path = RiskSignals {
            image_name: Some("mystery.exe".into()),
            executable_path: Some(r"C:\Windows\System32\mystery.exe".into()),
            system_root: None,
            service_account: None,
            is_critical: None,
            session_zero: None,
            ppl_open_denied: false,
        };
        assert_eq!(classify_risk(&only_path), RiskLevel::ModerateRisk);
    }

    // ── effective_risk: fail-closed mapping ──────────────────────────────────

    #[test]
    fn unknown_maps_to_high_risk_and_everything_else_is_identity() {
        assert_eq!(effective_risk(RiskLevel::Unknown), RiskLevel::HighRisk);
        for kept in [
            RiskLevel::Safe,
            RiskLevel::LowRisk,
            RiskLevel::ModerateRisk,
            RiskLevel::HighRisk,
            RiskLevel::Protected,
        ] {
            assert_eq!(
                effective_risk(kept),
                kept,
                "effective_risk must be identity for {kept:?}"
            );
        }
        // Protected can never be downgraded, and Unknown never resolves open.
        assert_eq!(
            effective_risk(effective_risk(RiskLevel::Unknown)),
            RiskLevel::HighRisk
        );
        assert_eq!(effective_risk(RiskLevel::Protected), RiskLevel::Protected);
    }

    // ── Path-under-root edge cases ───────────────────────────────────────────

    #[test]
    fn path_under_root_edges() {
        let root = r"C:\Windows";
        assert!(path_is_under(r"C:\Windows\explorer.exe", root));
        assert!(path_is_under(r"C:\Windows\System32\svchost.exe", root));
        // Case-insensitive and separator-normalizing:
        assert!(path_is_under(
            "c:/windows/system32/svchost.exe",
            "C:\\WINDOWS"
        ));
        assert!(path_is_under(
            r"C:\WINDOWS\system32\svchost.exe",
            r"c:\windows"
        ));
        // Prefix tricks must NOT match:
        assert!(!path_is_under(
            r"C:\Windows-evilkits\System32\svchost.exe",
            root
        ));
        assert!(!path_is_under(r"C:\WindowsOLD\x.exe", root));
        // Outside is outside:
        let outside = downloads_svchost().executable_path.unwrap_or_default();
        assert!(!path_is_under(&outside, root));
        // Degenerate inputs cannot fire the signal:
        assert!(!path_is_under("", root));
        assert!(!path_is_under(r"C:\Windows\System32\x.exe", ""));
        assert!(
            !path_is_under(root, root),
            "a directory path is not an exe under it"
        );
    }

    // ── Vocabulary / defaults / determinism ───────────────────────────────────

    #[test]
    fn labels_match_spec_section_10_vocabulary() {
        let pairs = [
            (RiskLevel::Safe, "SAFE"),
            (RiskLevel::LowRisk, "LOW_RISK"),
            (RiskLevel::ModerateRisk, "MODERATE_RISK"),
            (RiskLevel::HighRisk, "HIGH_RISK"),
            (RiskLevel::Protected, "PROTECTED"),
            (RiskLevel::Unknown, "UNKNOWN"),
        ];
        for (level, label) in pairs {
            assert_eq!(level.label(), label);
        }
    }

    /// Fail-closed default: an uninitialized verdict is Unknown, which
    /// `effective_risk` reads as HighRisk.
    #[test]
    fn default_level_is_unknown_fail_closed() {
        assert_eq!(RiskLevel::default(), RiskLevel::Unknown);
        assert_eq!(effective_risk(RiskLevel::default()), RiskLevel::HighRisk);
    }

    /// Determinism (spec Section 8): identical inputs, identical verdict.
    #[test]
    fn classification_is_deterministic() {
        for signals in [
            benign_full(),
            downloads_svchost(),
            system32_svchost(),
            RiskSignals::default(),
        ] {
            assert_eq!(classify_risk(&signals), classify_risk(&signals));
        }
    }
}
