//! Provider error taxonomy for the [`crate::platform`] seam.
//!
//! Wire format (contract with `src/lib/types.ts`, asserted by tests):
//! externally tagged with `rename_all = "camelCase"` — unit variants serialize
//! as bare strings (`"accessDenied"`) and the OS-code variant as a one-key
//! object (`{"os":87}`) carrying the raw Win32 error code.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Every failure mode a `SystemProvider` implementation may surface
/// (spec Sections 4 and 7). Variants are exactly the six named by plan task
/// P1-T1; nothing else may be added without a matching TS mirror update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(rename_all = "camelCase")]
pub enum ProviderError {
    /// The caller lacks permission to inspect or act on the target.
    #[error("access denied")]
    AccessDenied,
    /// The target process terminated before or during the operation.
    #[error("process gone")]
    ProcessGone,
    /// A stale or otherwise invalid handle was rejected by the OS.
    #[error("invalid handle")]
    InvalidHandle,
    /// The platform or current build does not support the requested metric.
    #[error("unsupported on this platform")]
    Unsupported,
    /// A performance counter could not be read (PDH path since P2-T2;
    /// graceful degradation normally prefers a per-field `Option::None`
    /// over failing the whole call with this variant).
    #[error("performance counter unavailable")]
    CounterUnavailable,
    /// Raw Win32 error code from an API failure with no mapped variant above.
    #[error("os error {0}")]
    Os(u32),
}
