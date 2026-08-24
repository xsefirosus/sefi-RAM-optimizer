//! Real-host registry roundtrip for plan P5-T4 (spec Section 21).
//!
//! HARD-STOP slice: this is the test evidence that the single permitted
//! registry exception behaves exactly as specified —
//!
//! * enable → our entry EXISTS under `HKCU\...\CurrentVersion\Run`
//!   (read independently via `winreg`, not through the writer);
//! * re-enable → identical content, still one entry (startup idempotence);
//! * disable → entry FULLY removed;
//! * nothing is ever written under HKLM for our entries;
//! * a blind delete of an absent value errors, which is precisely why
//!   [`sefiram_lib::autostart::op_for`] guards toggle-off.
//!
//! Entries are scoped to OUR OWN app namespace but use throwaway
//! `sefiram_p5t4_*` value names so a real user opt-in on this machine can
//! never be clobbered by `cargo test`; an RAII guard removes them even when
//! assertions fail. The production path uses the plugin-managed
//! `AutoLaunchManager` whose engine is this same auto-launch type with
//! app name `sefiram` and path = current executable.

#![cfg(windows)]

use std::env::current_exe;

use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE};
use winreg::RegKey;

const RUN_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// Independent reader: does the Run key hold `name` right now, and with
/// what data? Reads go straight to the OS so they can never agree with the
/// writer by construction.
fn run_value(name: &str) -> Option<String> {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_PATH)
        .ok()?
        .get_value::<String, _>(name)
        .ok()
}

/// Independent reader over HKLM — must stay absent for our names forever.
fn hklm_run_value(name: &str) -> Option<String> {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(RUN_PATH)
        .ok()?
        .get_value::<String, _>(name)
        .ok()
}

/// Whether the Task Manager StartupApproved marker exists for `name`.
fn approved_marker_present(name: &str) -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(APPROVED_PATH)
        .ok()
        .map(|key| key.get_raw_value(name).is_ok())
        .unwrap_or(false)
}

/// Unique per-run throwaway value name in OUR namespace.
fn unique_name(tag: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("sefiram_p5t4_{tag}_{}_{nanos}", std::process::id())
}

/// Best-effort cleanup of both possible locations, even on failed asserts.
struct EntryGuard {
    name: String,
}

impl EntryGuard {
    fn new(name: String) -> Self {
        Self { name }
    }
}

impl Drop for EntryGuard {
    fn drop(&mut self) {
        if let Ok(key) =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_PATH, KEY_SET_VALUE)
        {
            let _ = key.delete_value(&self.name);
        }
        if let Ok(key) =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(APPROVED_PATH, KEY_SET_VALUE)
        {
            let _ = key.delete_value(&self.name);
        }
    }
}

/// Build the exact engine tauri-plugin-autostart drives: app_name + current
/// executable path (mirroring the plugin's setup), no extra args.
fn autolaunch(name: &str) -> auto_launch::AutoLaunch {
    let exe = current_exe().expect("current_exe readable");
    auto_launch::AutoLaunchBuilder::new()
        .set_app_name(name)
        .set_app_path(&exe.display().to_string())
        .build()
        .expect("AutoLaunch builds")
}

#[test]
fn enable_then_disable_roundtrips_our_entry_in_hkcu_only() {
    let name = unique_name("roundtrip");
    let _guard = EntryGuard::new(name.clone());
    let al = autolaunch(&name);

    // Precondition: absent before we touch anything.
    assert_eq!(run_value(&name), None, "test entry must start absent");
    assert!(!approved_marker_present(&name));

    // ENABLE → present, references OUR binary.
    al.enable().expect("enable writes the Run value");
    let value = run_value(&name).expect("entry must exist after enable");
    let exe = current_exe().expect("current_exe readable");
    let exe_str = exe.display().to_string();
    assert!(
        value.starts_with(&exe_str),
        "entry must reference our own binary; got {value:?}"
    );
    assert!(
        approved_marker_present(&name),
        "enable also marks Task Manager state"
    );

    // Never HKLM — spec Section 21 "Only under HKCU. Never HKLM."
    assert_eq!(
        hklm_run_value(&name),
        None,
        "our operations must never write HKLM"
    );

    // Re-enable → idempotent overwrite, content stable, still one entry.
    al.enable().expect("re-enable");
    assert_eq!(
        run_value(&name).as_deref(),
        Some(value.as_str()),
        "re-enable must overwrite with identical content"
    );

    // DISABLE → fully removed (the launch mechanism is gone).
    al.disable().expect("disable removes the Run value");
    assert_eq!(
        run_value(&name),
        None,
        "toggle-off must fully remove the entry"
    );

    // A second disable errors at the auto-launch layer (delete of an absent
    // value fails) — documented proof of WHY sefiram_lib::autostart probes
    // before deleting instead of calling disable blindly.
    assert!(
        al.disable().is_err(),
        "delete-of-absent must fail; the policy layer's probe-guard exists for this"
    );

    // The orphaned StartupApproved marker (if any) carries no launch effect
    // without a Run entry — SECURITY.md documents this nuance. Cleanup is
    // the guard's job either way.
}

#[test]
fn startup_reapplication_is_idempotent_against_the_real_registry() {
    // Simulates the lib.rs boot sequence: read desired=true from settings
    // while the entry already exists → op_for says Write → enable again →
    // registry converges to exactly the same single entry. Then the OFF
    // path: desired=false while absent → Nothing → zero registry calls.
    use sefiram_lib::autostart::{op_for, AutostartOp};

    let name = unique_name("boot");
    let _guard = EntryGuard::new(name.clone());
    let al = autolaunch(&name);

    // Boot 1: preference true, registry absent → Write creates it.
    let present = run_value(&name).is_some();
    match op_for(true, present) {
        AutostartOp::Write => al.enable().expect("boot enable"),
        other => panic!("expected Write on first boot, got {other:?}"),
    }
    let after_boot1 = run_value(&name).expect("entry after boot 1");

    // Boot 2 (restart): preference still true, registry now present →
    // op_for(true, true) == Write → enable again → byte-identical outcome.
    let present = run_value(&name).is_some();
    assert!(present, "entry survives to the second boot");
    match op_for(true, present) {
        AutostartOp::Write => al.enable().expect("idempotent boot re-write"),
        other => panic!("expected Write on restart, got {other:?}"),
    }
    assert_eq!(
        run_value(&name).as_deref(),
        Some(after_boot1.as_str()),
        "restart re-application must be a no-op at the registry level"
    );

    // Toggle-off while absent → Nothing → no registry call, still absent.
    al.disable().expect("cleanup enable-state");
    let present = run_value(&name).is_some();
    assert!(!present);
    match op_for(false, present) {
        AutostartOp::Nothing => {} // no plugin call happens on this arm
        other => panic!("expected Nothing for off-and-absent, got {other:?}"),
    }
    assert_eq!(run_value(&name), None, "off-and-absent stays absent");
}
