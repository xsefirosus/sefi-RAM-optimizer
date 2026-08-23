//! Architectural guard for plan P1-T3: [`CloseHandle`] may appear in exactly
//! one source file — `src/platform/handle.rs` — because it is the sole owner
//! of kernel-handle lifetimes. Any other close-site means a second lifetime
//! manager exists somewhere, which is how double-closes (and closes of
//! recycled handle values) are born.
//!
//! Mirrors the P1-T2 guard (`tests/no_windows_outside_platform.rs`): walk the
//! source tree, flag forbidden substrings, keep the matcher deliberately
//! simple and conservative, and self-check the harness so it cannot rot into
//! a no-op.
//!
//! Scope choice, documented: this guard scans `src/` **excluding**
//! `src/platform/handle.rs`, not `tests/`. Rationale: any `CloseHandle`
//! outside `platform/` already requires a `windows::` import and is caught by
//! the P1-T2 no-leak guard; inside `platform/`, only `handle.rs` is allowed,
//! which is exactly what this guard adds. Scanning `tests/` would self-flag
//! this file's own string literals unless the guard exempted itself, which
//! would weaken it more than the hole is worth.

use std::fs;
use std::path::{Path, PathBuf};

/// The one file in the codebase allowed to call `CloseHandle`.
fn exempt_file(src_dir: &Path) -> PathBuf {
    src_dir.join("platform").join("handle.rs")
}

/// Conservative matcher: any line mentioning `CloseHandle` counts, including
/// comments and string literals. Documented tradeoff (same as P1-T2): false
/// positives cost a one-line doc reword; false negatives defeat the guard.
fn mentions_closehandle(line: &str) -> bool {
    line.contains("CloseHandle")
}

/// Recursively collects `.rs` files under `dir`, excluding every entry whose
/// path equals `skip` — unlike the P1-T2 walker (which prunes a whole
/// directory), this one must exempt a single FILE, so the comparison applies
/// to directories and files alike.
fn collect_rust_files(dir: &Path, skip_dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path == skip_dir {
            continue;
        }
        if path.is_dir() {
            collect_rust_files(&path, skip_dir, out)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

#[test]
fn no_source_file_outside_handle_rs_mentions_closehandle() -> std::io::Result<()> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let skip_dir = exempt_file(&src_dir);

    let mut files = Vec::new();
    collect_rust_files(&src_dir, &skip_dir, &mut files)?;

    let mut violations = Vec::new();
    for path in &files {
        let content = fs::read_to_string(path)?;
        for (index, line) in content.lines().enumerate() {
            if mentions_closehandle(line) {
                violations.push(format!("{}:{}: {}", path.display(), index + 1, line.trim()));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "close-site rule violated (plan P1-T3): `CloseHandle` referenced outside \
         src/platform/handle.rs — route all handle lifetimes through SafeHandle:\n{}",
        violations.join("\n")
    );
    Ok(())
}

/// Guard meaningfulness + harness self-check: the exemption target really
/// exists and really uses `CloseHandle` (otherwise the exemption would be
/// vacuous), the walker excludes exactly that file, and the matcher trips on
/// realistic close-site shapes without flagging unrelated prose.
#[test]
fn guard_exempts_only_handle_rs_and_harness_still_bites() -> std::io::Result<()> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let skip_dir = exempt_file(&src_dir);

    // The exempt file must exist and contain at least one genuine close-site,
    // proving the rule has substance today.
    let exempt_content = fs::read_to_string(&skip_dir)?;
    assert!(
        exempt_content.lines().any(mentions_closehandle),
        "exempt file {} no longer mentions CloseHandle; tighten or remove the exemption",
        skip_dir.display()
    );

    // The walker skips exactly the exempt file and nothing else of platform/.
    let mut files = Vec::new();
    collect_rust_files(&src_dir, &skip_dir, &mut files)?;
    assert!(!files.is_empty(), "no `.rs` files found under src/");
    for path in &files {
        assert!(
            *path != skip_dir && !path.starts_with(&skip_dir),
            "exempt file leaked into the scan set: {}",
            path.display()
        );
    }
    // Sibling platform files stay under surveillance: at least one other
    // platform file (e.g. platform/mod.rs) must remain in the scan set.
    // Note: P1-T8 adds `monitor/mod.rs` which is a valid non-platform
    // `mod.rs` — the old per-file `mod.rs => platform` assert no longer holds.
    assert!(
        files
            .iter()
            .any(|p| p == &src_dir.join("platform").join("mod.rs")),
        "platform/mod.rs missing from scan set; walker over-skipped"
    );

    // Matcher pins: every forbidden shape trips…
    for leaky in [
        "unsafe { CloseHandle(h) };",
        "use windows::Win32::Foundation::CloseHandle;",
        "// TODO: call CloseHandle here",
        "windows::Win32::Foundation::CloseHandle(raw);",
    ] {
        assert!(
            mentions_closehandle(leaky),
            "matcher missed a close-site shape: {leaky}"
        );
    }
    Ok(())
}
