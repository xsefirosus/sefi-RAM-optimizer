//! Real-host verification of plan P1-T4: `WindowsProvider::system_info`
//! against the live Windows installation (runs on THIS Windows build host;
//! headless — no GUI is launched anywhere here).
//!
//! Every assertion compares the provider against an *independent* source:
//! `reg.exe`, `std::thread::available_parallelism`,
//! `GetPhysicallyInstalledSystemMemory`, and the success/failure of the
//! token-elevation query itself.
#![cfg(windows)]

use std::process::{Command, Stdio};
use std::sync::Arc;

use sefiram_lib::platform::types::SystemInfo;
use sefiram_lib::platform::SystemProvider;
use sefiram_lib::platform::WindowsProvider;

/// Shared fixture: one provider behind the trait-object seam later phases
/// will actually consume (`Arc<dyn SystemProvider>` app state, P0-T2).
fn provider() -> Arc<dyn SystemProvider> {
    Arc::new(WindowsProvider::new())
}

fn system_info() -> SystemInfo {
    provider()
        .system_info()
        .expect("system_info must succeed on this Windows host")
}

/// Runs `reg.exe query <path> /v <value>` detached from any window
/// (CREATE_NO_WINDOW keeps the test run headless) and returns stdout.
fn reg_query(path: &str, value: &str) -> String {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = Command::new("reg")
        .args(["query", path, "/v", value])
        .creation_flags(CREATE_NO_WINDOW)
        .stderr(Stdio::inherit())
        .output()
        .expect("reg.exe must be available on every Windows host");
    assert!(
        output.status.success(),
        "reg.exe query failed for {path}\\{value}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn system_info_works_through_dyn_trait_object() {
    // The seam itself: consumers depend on `dyn SystemProvider`, so the
    // contract must hold through the trait object, not just the concrete type.
    let info = system_info();
    assert!(
        !info.windows_version.is_empty(),
        "version string must be present"
    );
    assert!(
        info.total_ram_bytes > 0,
        "a real host always reports total RAM"
    );
    assert!(
        !info.cpu_model.is_empty(),
        "CPU model must be present or 'Unknown'"
    );
    assert!(
        info.architecture == "x86_64"
            || info.architecture == "arm64"
            || info.architecture == "x86"
            || info.architecture == "unknown"
    );
}

#[test]
fn build_number_matches_independent_reg_query_output() {
    let info = system_info();
    let stdout = reg_query(
        r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
    );
    // reg.exe prints: "... CurrentBuildNumber    REG_SZ    26200".
    let reported = stdout
        .lines()
        .find(|line| line.contains("CurrentBuildNumber"))
        .and_then(|line| line.split_whitespace().next_back())
        .and_then(|token| token.parse::<u32>().ok())
        .expect("reg.exe output must carry a numeric CurrentBuildNumber");
    assert_eq!(
        info.build_number, reported,
        "provider build number must equal the registry value reg.exe shows"
    );
    // Task-Manager parity: the full version string embeds the same build.
    assert!(
        info.windows_version
            .contains(&info.build_number.to_string()),
        "version string {} must embed build {}",
        info.windows_version,
        info.build_number
    );
}

#[test]
fn total_ram_consistent_with_physically_installed_memory() {
    use windows::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory;

    let info = system_info();
    let mut installed_kib: u64 = 0;
    unsafe { GetPhysicallyInstalledSystemMemory(&mut installed_kib) }
        .expect("GetPhysicallyInstalledSystemMemory must succeed");
    let installed_bytes = installed_kib * 1024;

    // Tolerance justification: GlobalMemoryStatusEx reports *usable* physical
    // memory, while GetPhysicallyInstalledSystemMemory reports the
    // SMBIOS-declared module total. The gap is NOT only SMBIOS rounding:
    // measured on this very host during P1-T4, installed = 17179869184 B
    // (16 GiB exactly) vs usable = 16366567424 B — a 775.6 MiB (~4.7%) gap
    // that Task Manager labels "hardware reserved" (AMD Ryzen 7 7735HS APU,
    // firmware carving RAM for the Radeon iGPU). The ceiling therefore allows
    // up to 1/8 of installed memory (firmware + iGPU reservations scale with
    // module size) yet stays orders of magnitude below any real defect these
    // assertions exist to catch (a units or wrong-API bug would diverge by
    // 1024x, and usable > installed is physically impossible).
    const MAX_RESERVATION_FRACTION: u64 = 8;
    assert!(
        installed_bytes >= info.total_ram_bytes,
        "usable RAM ({}) cannot exceed installed RAM ({})",
        info.total_ram_bytes,
        installed_bytes
    );
    let reservation = installed_bytes - info.total_ram_bytes;
    assert!(
        reservation <= installed_bytes / MAX_RESERVATION_FRACTION,
        "RAM sources disagree beyond hardware-reservation tolerance: \
         usable={} installed={} reserved={}",
        info.total_ram_bytes,
        installed_bytes,
        reservation
    );
}

#[test]
fn logical_cores_match_available_parallelism() {
    let info = system_info();
    let parallelism =
        std::thread::available_parallelism().expect("available_parallelism must succeed");

    // Documented divergence cases, none applicable on this host class:
    // - >64 logical processors across multiple processor groups:
    //   GetNativeSystemInfo counts only the calling process's group.
    // - Process affinity/CPU limits shrink available_parallelism below the
    //   hardware core count.
    // If this ever fires on such a machine, the honest fix is reporting both
    // numbers, not loosening the assert.
    assert_eq!(
        info.logical_cores,
        parallelism.get() as u32,
        "logical cores from GetNativeSystemInfo must match std's parallelism probe"
    );
}

#[test]
fn elevation_probe_succeeds_and_reports_a_boolean() {
    // Deliberately NO true/false assertion: elevation is machine-dependent
    // (plan P1-T4). What must hold is that the OpenProcessToken +
    // GetTokenInformation(TokenElevation) chain completes without error and
    // yields a well-formed bool field — which is exactly what a successful
    // system_info() proves.
    let info = system_info();
    let _reported: bool = info.elevated;
}

#[test]
fn pagefile_entries_have_non_empty_paths_and_sane_sizes() {
    let info = system_info();
    for pagefile in &info.pagefiles {
        assert!(
            !pagefile.path.is_empty(),
            "pagefile path must never be empty"
        );
        // Sizes are Option<u64>, hence non-negative by construction; what can
        // genuinely be wrong is an inverted or zero explicit configuration.
        if let (Some(min_mib), Some(max_mib)) = (pagefile.min_size_mb, pagefile.max_size_mb) {
            assert!(
                min_mib > 0 && max_mib >= min_mib,
                "explicit pagefile bounds must satisfy 0 < min <= max, got {min_mib}..{max_mib}"
            );
        }
    }
}
