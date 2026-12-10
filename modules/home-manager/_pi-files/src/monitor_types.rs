use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Outcome {
    Exited {
        exit_code: Option<i32>,
        signal: Option<i32>,
    },
    Cancelled,
    TimedOut,
    OutputLimit,
    EventLimit,
    ConditionInputLimit,
    Interrupted,
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Completion {
    #[serde(flatten)]
    pub outcome: Outcome,
    pub elapsed_ms: u64,
    pub log_bytes: u64,
    pub log_complete: bool,
}

impl Completion {
    pub fn failed(message: String) -> Self {
        Self {
            outcome: Outcome::Failed {
                message: message.chars().take(1024).collect(),
            },
            elapsed_ms: 0,
            log_bytes: 0,
            log_complete: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Started,
    Ready,
    Failure,
    Recovered,
    NotReady,
    Completed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub sequence: u32,
    pub kind: EventKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<Stream>,
    pub log_offset: u64,
    pub preview: String,
    pub preview_lossy: bool,
    pub preview_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion: Option<Completion>,
}

impl Event {
    pub fn lifecycle(kind: EventKind, log_offset: u64) -> Self {
        Self {
            sequence: 0,
            kind,
            condition_id: None,
            active: None,
            stream: None,
            log_offset,
            preview: String::new(),
            preview_lossy: false,
            preview_truncated: false,
            completion: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConditionKind {
    Ready,
    Failure,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Literal,
    Regex,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    Stdout,
    Stderr,
    #[default]
    Either,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub id: String,
    pub kind: ConditionKind,
    pub pattern: String,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub stream: Stream,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub format_version: u32,
    pub id: String,
    pub owner: String,
    pub command_preview: String,
    pub created_ms: u64,
    pub conditions: Vec<Condition>,
}
