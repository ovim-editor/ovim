//! Client-side DAP type definitions.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DapSource {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DapSourceBreakpoint {
    pub line: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hit_condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DapBreakpoint {
    #[serde(default)]
    pub id: Option<u64>,
    pub verified: bool,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub line: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DapThread {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DapStackFrame {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub source: Option<DapSourceResponse>,
    #[serde(default)]
    pub line: u64,
    #[serde(default)]
    pub column: u64,
    /// Whether standard DAP `restartFrame` (Drop Frame) can restart this frame.
    #[serde(default)]
    pub can_restart: Option<bool>,
}

/// One target returned by standard DAP `stepInTargets`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DapStepInTarget {
    pub id: u64,
    pub label: String,
    #[serde(default)]
    pub line: Option<u64>,
    #[serde(default)]
    pub column: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DapSourceResponse {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DapScope {
    pub name: String,
    pub variables_reference: u64,
    #[serde(default)]
    pub expensive: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DapVariable {
    pub name: String,
    pub value: String,
    #[serde(default, rename = "type")]
    pub type_: Option<String>,
    #[serde(default)]
    pub variables_reference: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DapCapabilities {
    #[serde(default)]
    pub supports_configuration_done_request: bool,
    #[serde(default)]
    pub supports_set_variable: bool,
    #[serde(default)]
    pub supports_conditional_breakpoints: bool,
    #[serde(default)]
    pub supports_terminate_request: bool,
    #[serde(default)]
    pub supports_log_points: bool,
    #[serde(default)]
    pub supports_hit_conditional_breakpoints: bool,
    /// Capability advertised by adapters that support Hot Code Replace
    /// (`redefineClasses` request, e.g. JVM JDWP debug adapters).
    #[serde(default)]
    pub supports_redefine_classes: bool,
    /// Standard DAP capability: adapter supports `restartFrame` (Drop Frame).
    #[serde(default)]
    pub supports_restart_frame: bool,
    /// Standard DAP capability: adapter supports `stepInTargets` (Smart Step Into).
    #[serde(default)]
    pub supports_step_in_targets_request: bool,
    /// Checkboxes the client may show for "break on exceptions".
    #[serde(default)]
    pub exception_breakpoint_filters: Vec<DapExceptionFilter>,
}

/// One entry of `exceptionBreakpointFilters` (e.g. "all", "uncaught").
#[derive(Debug, Clone, Deserialize)]
pub struct DapExceptionFilter {
    pub filter: String,
    pub label: String,
    #[serde(default)]
    pub default: Option<bool>,
}

/// Answer to `exceptionInfo`: what the debuggee threw.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DapExceptionInfo {
    #[serde(default)]
    pub exception_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub details: Option<DapExceptionDetails>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DapExceptionDetails {
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub type_name: Option<String>,
    #[serde(default)]
    pub full_type_name: Option<String>,
}

/// Answer to standard DAP `setVariable`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DapSetVariableResult {
    pub value: String,
    #[serde(default, rename = "type")]
    pub type_: Option<String>,
    #[serde(default)]
    pub variables_reference: u64,
}

/// Answer to capability-gated Hot Code Replace (`redefineClasses`).
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DapRedefineClassesResult {
    #[serde(default, alias = "changedClasses")]
    pub reloaded_classes: Vec<String>,
    #[serde(default)]
    pub not_loaded_classes: Vec<String>,
    #[serde(default)]
    pub failed_classes: Vec<String>,
    /// True when the currently paused stack frame belongs to a class that was
    /// just redefined, suggesting `restartFrame` to re-enter the updated method.
    #[serde(default)]
    pub active_frame_obsolete: bool,
    #[serde(default)]
    pub message: Option<String>,
}

impl DapExceptionInfo {
    /// `Type: message`, the way it is shown to the user.
    pub fn summary(&self) -> String {
        if let Some(description) = self.description.as_deref().filter(|d| !d.is_empty()) {
            return description.to_string();
        }
        let details = self.details.as_ref();
        let type_name = details
            .and_then(|d| d.full_type_name.as_deref().or(d.type_name.as_deref()))
            .filter(|t| !t.is_empty())
            .unwrap_or(&self.exception_id);
        match details.and_then(|d| d.message.as_deref()) {
            Some(message) if !message.is_empty() => format!("{type_name}: {message}"),
            _ => type_name.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_set_variable_and_redefine_classes_capabilities_and_results() {
        let caps: DapCapabilities = serde_json::from_value(serde_json::json!({
            "supportsSetVariable": true,
            "supportsRedefineClasses": true,
            "supportsHitConditionalBreakpoints": true,
            "supportsLogPoints": true,
            "supportsRestartFrame": true,
            "supportsStepInTargetsRequest": true
        }))
        .unwrap();
        assert!(caps.supports_set_variable);
        assert!(caps.supports_redefine_classes);
        assert!(caps.supports_hit_conditional_breakpoints);
        assert!(caps.supports_log_points);
        assert!(caps.supports_restart_frame);
        assert!(caps.supports_step_in_targets_request);

        let target: DapStepInTarget = serde_json::from_value(serde_json::json!({
            "id": 2,
            "label": "helper()",
            "line": 14,
            "column": 18
        }))
        .unwrap();
        assert_eq!(target.id, 2);
        assert_eq!(target.label, "helper()");

        let set_var: DapSetVariableResult = serde_json::from_value(serde_json::json!({
            "value": "42",
            "type": "int",
            "variablesReference": 0
        }))
        .unwrap();
        assert_eq!(set_var.value, "42");
        assert_eq!(set_var.type_.as_deref(), Some("int"));
        assert_eq!(set_var.variables_reference, 0);

        let hcr: DapRedefineClassesResult = serde_json::from_value(serde_json::json!({
            "reloadedClasses": ["com.example.App"],
            "failedClasses": [],
            "message": "Reloaded 1 class"
        }))
        .unwrap();
        assert_eq!(hcr.reloaded_classes, vec!["com.example.App".to_string()]);
        assert!(hcr.not_loaded_classes.is_empty());
        assert!(hcr.failed_classes.is_empty());
        assert_eq!(hcr.message.as_deref(), Some("Reloaded 1 class"));

        let hyperion_hcr: DapRedefineClassesResult = serde_json::from_value(serde_json::json!({
            "changedClasses": ["com.example.Service"],
            "notLoadedClasses": ["com.example.Unused"],
            "activeFrameObsolete": true,
            "message": "Hot Code Replace reloaded 1 class(es)"
        }))
        .unwrap();
        assert!(hyperion_hcr.active_frame_obsolete);
        assert_eq!(
            hyperion_hcr.reloaded_classes,
            vec!["com.example.Service".to_string()]
        );
        assert_eq!(
            hyperion_hcr.not_loaded_classes,
            vec!["com.example.Unused".to_string()]
        );
    }
}
