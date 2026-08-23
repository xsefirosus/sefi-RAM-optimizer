//! Architectural guard for P2-T1: `intelligence/thresholds.rs` must be the single
//! source of tunable constants for `intelligence/` and `optimize/`.
//!
//! The gate is deliberately narrow: only `thresholds.rs` may define `pub const`
//! inside those two directories. Any other `pub const` there is a drift that
//! defeats the determinism guarantee (spec Section 8). The test walks the
//! source tree so the rule holds for every future phase, not just today's
//! snapshot.

use std::fs;
use std::path::{Path, PathBuf};

fn collect_rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_rust_files(&path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

#[test]
fn only_thresholds_rs_may_define_pub_const_in_intelligence_and_optimize() -> std::io::Result<()> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");

    let intelligence_dir = src_dir.join("intelligence");
    let optimize_dir = src_dir.join("optimize");

    let mut files = Vec::new();
    if intelligence_dir.exists() {
        collect_rust_files(&intelligence_dir, &mut files)?;
    }
    if optimize_dir.exists() {
        collect_rust_files(&optimize_dir, &mut files)?;
    }

    // Nothing to check yet (dirs may not exist) is still a pass — the rule
    // holds vacuously. The second test pins that thresholds.rs itself exists.
    let mut violations = Vec::new();
    for path in &files {
        if path.ends_with(Path::new("thresholds.rs")) {
            continue;
        }
        let content = fs::read_to_string(path)?;
        for (idx, line) in content.lines().enumerate() {
            // Conservative matcher: any `pub const` outside thresholds is a
            // leak. Comments are not special-cased — mentioning `pub const`
            // outside thresholds would both violate and confuse the rule, so a
            // doc reword is cheaper than a false negative.
            let trimmed = line.trim_start();
            if trimmed.starts_with("pub const ") || trimmed.contains(" pub const ") {
                violations.push(format!("{}:{}: {}", path.display(), idx + 1, line.trim()));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "single-source rule violated (P2-T1): only intelligence/thresholds.rs may \
         define `pub const` for intelligence/optimize — found stray constants:\n{}",
        violations.join("\n")
    );
    Ok(())
}

#[test]
fn thresholds_rs_exists_and_defines_constants() -> std::io::Result<()> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let thresholds = manifest_dir.join("src/intelligence/thresholds.rs");
    let content = fs::read_to_string(&thresholds)?;
    let const_count = content.lines().filter(|l| l.contains("pub const ")).count();
    assert!(
        const_count >= 50,
        "thresholds.rs must define at least 50 pub const values, found {const_count}"
    );
    // Spot-check a few mandated groups.
    for needle in [
        "PRESSURE_AVAILABLE_MB_CRITICAL",
        "HYSTERESIS_ESCALATE_SECS",
        "HEALTH_WEIGHT_MEMORY_PRESSURE",
        "GROWTH_MIN_WINDOW_MINUTES",
        "COOLDOWN_PER_PROCESS_SECS",
        "CANDIDATE_WEIGHT_WORKING_SET",
        "NOTIFY_COOLDOWN_HIGH_PRESSURE_SECS",
        "ANALYZER_REVERT_THRESHOLD_RATIO",
        "HISTORY_TIER1_DURATION_SECS",
        "TRAY_TOOLTIP_THROTTLE_SECS",
    ] {
        assert!(
            content.contains(needle),
            "thresholds.rs missing mandated constant {needle}"
        );
    }
    Ok(())
}
