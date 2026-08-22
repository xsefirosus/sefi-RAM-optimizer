//! Architectural guard for the no-leak rule (plan P1-T2, spec Section 4):
//! nothing outside `src-tauri/src/platform/` may import or reference the
//! `windows` crate. The intelligence, optimization, monitor, and UI layers
//! must depend only on [`sefiram_lib::platform::SystemProvider`] and plain
//! data types. This test walks the source tree so the rule keeps holding in
//! every future phase, not just today's snapshot.

use std::fs;
use std::path::{Path, PathBuf};

/// Boundary violation when a source line contains `windows::` (any item path
/// through the `windows` crates) or the substring `use windows` (bare or
/// aliased imports such as `use windows as w;`).
///
/// Deliberately simple and conservative, per plan P1-T2. Documented choice:
/// comments and string literals are NOT skipped — mentioning a concrete
/// `windows::` path outside `platform/` counts as a violation, because false
/// positives cost a one-line doc reword while false negatives would defeat
/// the guard.
fn references_windows_crate(line: &str) -> bool {
    line.contains("windows::") || line.contains("use windows")
}

/// Recursively collects `.rs` files under `dir`, skipping any subtree rooted
/// at `skip_dir` (the platform directory).
fn collect_rust_files(dir: &Path, skip_dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            if path != skip_dir {
                collect_rust_files(&path, skip_dir, out)?;
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

#[test]
fn no_source_file_outside_platform_references_the_windows_crate() -> std::io::Result<()> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let platform_dir = src_dir.join("platform");

    let mut files = Vec::new();
    collect_rust_files(&src_dir, &platform_dir, &mut files)?;

    let mut violations = Vec::new();
    for path in &files {
        let content = fs::read_to_string(path)?;
        for (index, line) in content.lines().enumerate() {
            if references_windows_crate(line) {
                violations.push(format!("{}:{}: {}", path.display(), index + 1, line.trim()));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "no-leak rule violated (spec Section 4): `windows` crate referenced \
         outside src/platform/ — depend on SystemProvider instead:\n{}",
        violations.join("\n")
    );
    Ok(())
}

/// Self-check of the harness itself: the walker really scans the tree,
/// really excludes `platform/`, and the matcher flags the shapes we forbid
/// (so this guard cannot silently rot into a no-op).
#[test]
fn guard_harness_scans_sources_excludes_platform_and_flags_leak_shapes() -> std::io::Result<()> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let platform_dir = src_dir.join("platform");

    let mut files = Vec::new();
    collect_rust_files(&src_dir, &platform_dir, &mut files)?;

    assert!(!files.is_empty(), "no `.rs` files found under src/");
    for path in &files {
        assert!(
            path.extension().is_some_and(|ext| ext == "rs"),
            "walker collected a non-.rs file: {}",
            path.display()
        );
        assert!(
            !path.starts_with(&platform_dir),
            "`platform/` file leaked into the scan set: {}",
            path.display()
        );
    }

    // Matcher pins: every forbidden shape trips, ordinary prose does not.
    for leaky in [
        "use windows::core;",
        "let h: windows::HANDLE;",
        "    use windows as w;",
        "// see windows::Win32 docs",
    ] {
        assert!(
            references_windows_crate(leaky),
            "matcher missed a leak shape: {leaky}"
        );
    }
    for benign in [
        "Task Manager shows Windows 11 memory",
        r#"let key = "SOFTWARE\\Microsoft\\Windows NT";"#,
        "https://learn.microsoft.com/windows/win32/api/memoryapi/",
    ] {
        assert!(
            !references_windows_crate(benign),
            "matcher false-positived on: {benign}"
        );
    }
    Ok(())
}
