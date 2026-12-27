use crate::registry::Lease;
use agentdrome_contracts::Fault;
use serde::Serialize;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Failure {
    Busy,
    Waiting,
    Revoked,
    Timeout,
    Dropped,
    Cancelled,
    Forbidden,
    Invalid,
    Protocol,
    Unavailable,
    PluginError,
    Internal,
}

impl Failure {
    pub(super) const ALL: [Self; 12] = [
        Self::Busy,
        Self::Waiting,
        Self::Revoked,
        Self::Timeout,
        Self::Dropped,
        Self::Cancelled,
        Self::Forbidden,
        Self::Invalid,
        Self::Protocol,
        Self::Unavailable,
        Self::PluginError,
        Self::Internal,
    ];

    // Only the lease's own fixed denial counts as a withdrawal. A later
    // authorization change must not reclassify an independent refusal.
    pub(super) fn classify(fault: &Fault, lease: &Lease) -> Self {
        match fault.code.as_str() {
            "busy" | "cordis_busy" => Self::Busy,
            "conflict" | "unavailable" | "cordis_stale_generation" | "cordis_invalid_state" => {
                Self::Waiting
            }
            "forbidden"
                if lease
                    .check()
                    .is_err_and(|denied| denied.message == fault.message) =>
            {
                Self::Revoked
            }
            "forbidden" => Self::Forbidden,
            "timeout" | "plugin_timeout" | "cordis_timeout" => Self::Timeout,
            "cancelled" | "cordis_cancelled" => Self::Cancelled,
            "invalid_request"
            | "size_limit"
            | "cordis_size_limit"
            | "cordis_invalid_request"
            | "cordis_invalid_params" => Self::Invalid,
            "plugin_protocol"
            | "cordis_protocol"
            | "cordis_parse_error"
            | "cordis_method_not_found"
            | "cordis_identity_mismatch"
            | "cordis_capability_mismatch"
            | "cordis_entry_mismatch" => Self::Protocol,
            "plugin_unavailable"
            | "cordis_unavailable"
            | "cordis_runtime_invalid"
            | "cordis_incompatible_runtime"
            | "cordis_startup_failed"
            | "cordis_node_missing"
            | "cordis_node_version"
            | "cordis_entry_invalid"
            | "cordis_cleanup_failed" => Self::Unavailable,
            "plugin_error" | "cordis_invoke_failed" => Self::PluginError,
            _ => Self::Internal,
        }
    }
}
