//! Typed RPC parameter and result structs spoken over JSON-RPC 2.0 (`jsonrpc-core`)
//! between `spock daemon` and clients (`spock`, `spock mcp`, plugins).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PingInfo {
    pub pong: bool,
    pub version: String,
    pub pid: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusInfo {
    pub version: String,
    pub pid: u32,
    pub socket: String,
    pub uptime_ms: u64,
    pub requests_served: u64,
    pub prewarmed_count: u64,
    pub watched_dirs: Vec<String>,
    pub cached_models: Vec<CachedModelInfo>,
    pub active_sessions: usize,
    pub recent_violations: Vec<ViolationSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_rss_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_available_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedModelInfo {
    pub spec: String,
    pub model: String,
    pub hits: u64,
    pub compile_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViolationSummary {
    pub id: u64,
    pub source: String,
    pub spec: String,
    pub model: String,
    pub outcome: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchParams {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchResult {
    pub path: String,
    pub prewarmed: usize,
    pub watched_dirs: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckParams {
    pub spec: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub exact: bool,
    #[serde(default)]
    pub max_states: Option<u64>,
    #[serde(default)]
    pub max_memory_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckResult {
    pub spec: String,
    pub model: String,
    pub status: String,
    pub passed: bool,
    pub distinct_states: u64,
    pub generated_states: u64,
    pub depth: u32,
    pub elapsed_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProveParams {
    pub spec: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub solver: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProveResult {
    pub spec: String,
    pub model: String,
    pub verdict: String,
    pub proved: bool,
    pub solver: String,
    pub elapsed_ms: f64,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceCheckParams {
    pub spec: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub trace_path: Option<String>,
    pub ndjson: String,
    #[serde(default)]
    pub require_all_actions: bool,
    #[serde(default)]
    pub require_actions: Vec<String>,
    #[serde(default)]
    pub require_all_fields: bool,
    #[serde(default)]
    pub require_fields: Vec<String>,
    #[serde(default)]
    pub max_stutters: Option<usize>,
    #[serde(default)]
    pub max_states: Option<usize>,
    #[serde(default)]
    pub want_json_report: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceCheckResult {
    pub spec: String,
    pub model: String,
    pub outcome: String,
    pub passed: bool,
    pub exit_code: u8,
    pub matched: usize,
    pub cache_hit: bool,
    pub elapsed_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CoverageSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coverage_errors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
    /// Full RFD0003 JSON report when `want_json_report` is true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json_report: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoverageSummary {
    pub actions: Vec<String>,
    pub leaf_actions: Vec<String>,
    pub missing_actions: Vec<String>,
    pub observed_fields: Vec<String>,
    pub spec_fields: Vec<String>,
    pub missing_fields: Vec<String>,
    pub stutters: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceGenParams {
    pub spec: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub root: Option<String>,
    /// `"coverage"` (default), `"random"`, or `"bfs"`.
    #[serde(default)]
    pub strategy: Option<String>,
    #[serde(default)]
    pub count: Option<usize>,
    #[serde(default)]
    pub steps: Option<usize>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub max_states: Option<usize>,
    #[serde(default)]
    pub include_ghost: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratedTraceJson {
    pub events: Vec<Value>,
    pub ndjson: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceGenResult {
    pub spec: String,
    pub model: String,
    pub strategy: String,
    pub seed: u64,
    pub cache_hit: bool,
    pub elapsed_ms: f64,
    pub covered_actions: Vec<String>,
    pub total_leaf_actions: usize,
    pub distinct_states: usize,
    pub traces: Vec<GeneratedTraceJson>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionOpenParams {
    pub spec: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionOpenResult {
    pub session_id: String,
    pub spec: String,
    pub model: String,
    pub cache_hit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStepsParams {
    pub session_id: String,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub include_next_state: bool,
    #[serde(default)]
    pub include_ghost: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnabledStepInfo {
    pub action: String,
    pub args: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_state: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStepsResult {
    pub session_id: String,
    pub matched: usize,
    pub deadlock: bool,
    pub steps: Vec<EnabledStepInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionChooseParams {
    pub session_id: String,
    /// `"coverage"` (default) or `"random"`.
    #[serde(default)]
    pub strategy: Option<String>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub include_next_state: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionChooseResult {
    pub session_id: String,
    pub matched: usize,
    pub deadlock: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<EnabledStepInfo>,
    pub enabled_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionPushParams {
    pub session_id: String,
    pub event_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionPushResult {
    pub session_id: String,
    pub accepted: bool,
    pub matched: usize,
    pub candidate_states: usize,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionFinishParams {
    pub session_id: String,
    #[serde(default)]
    pub require_all_actions: bool,
    #[serde(default)]
    pub require_actions: Vec<String>,
    #[serde(default)]
    pub require_all_fields: bool,
    #[serde(default)]
    pub require_fields: Vec<String>,
    #[serde(default)]
    pub max_stutters: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionFinishResult {
    pub session_id: String,
    pub passed: bool,
    pub matched: usize,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CoverageSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coverage_errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub spec: String,
    pub model: String,
    pub matched: usize,
    pub status: String,
    pub age_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionHistoryEntry {
    pub step: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<Value>,
    pub state: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStateParams {
    pub session_id: String,
    #[serde(default)]
    pub include_history: bool,
    #[serde(default)]
    pub include_ghost: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStateResult {
    pub session_id: String,
    pub spec: String,
    pub model: String,
    pub matched: usize,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub initial_states: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<SessionHistoryEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub action_hits: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStepParams {
    pub session_id: String,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub args: Vec<Value>,
    #[serde(default)]
    pub choice: Option<usize>,
    #[serde(default)]
    pub include_ghost: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStepResult {
    pub session_id: String,
    pub matched: usize,
    pub accepted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<Value>,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub enabled_count: usize,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRewindParams {
    pub session_id: String,
    #[serde(default)]
    pub to_step: Option<usize>,
    #[serde(default)]
    pub steps_back: Option<usize>,
    #[serde(default)]
    pub include_ghost: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRewindResult {
    pub session_id: String,
    pub from_step: usize,
    pub to_step: usize,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEvalParams {
    pub session_id: String,
    pub expr: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEvalResult {
    pub session_id: String,
    pub matched: usize,
    pub expr: String,
    pub ty: String,
    pub value: Value,
    pub rendered: String,
}
