use serde::{de::Error as _, Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::fmt;

pub const VERSION: u16 = 1;
pub const MAX_FRAME_BYTES: usize = 256 * 1024;
pub const MAX_ARGUMENT_BYTES: usize = 32 * 1024;
pub const MAX_PAGE_BYTES: usize = 128 * 1024;
pub const MAX_EVENTS: usize = 128;
pub const MAX_WAIT_MS: u16 = 1000;
pub const MAX_CAPABILITIES: usize = 128;

/// An opaque identifier. Its value correlates a request or selects a generation;
/// it never grants access by itself.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize)]
#[serde(transparent)]
pub struct Id(String);

impl Id {
    pub fn new(value: impl Into<String>) -> Result<Self, BridgeError> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 128
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
        {
            return Err(BridgeError::invalid("invalid bridge identifier"));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

impl fmt::Display for Id {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A lossless wire counter, serialized as a canonical decimal string even when
/// the value fits in a JavaScript number. Numeric JSON is deliberately rejected.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Counter(pub u64);

impl Serialize for Counter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for Counter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        if value.is_empty()
            || value.len() > 20
            || (value.len() > 1 && value.starts_with('0'))
            || !value.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(D::Error::custom(
                "counter must be a canonical decimal string",
            ));
        }
        value.parse::<u64>().map(Self).map_err(D::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    UnsupportedVersion,
    Denied,
    Closed,
    Unavailable,
    StaleGeneration,
    InvalidCursor,
    TooLarge,
    Conflict,
    Internal,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    #[default]
    None,
    MayHaveOccurred,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BridgeError {
    pub code: ErrorCode,
    pub message: String,
    pub effect: Effect,
}

impl BridgeError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        let mut message = message.into();
        if message.len() > 1024 {
            let mut end = 1024;
            while !message.is_char_boundary(end) {
                end -= 1;
            }
            message.truncate(end);
        }
        Self {
            code,
            message,
            effect: Effect::None,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
    }

    pub fn uncertain(mut self) -> Self {
        self.effect = Effect::MayHaveOccurred;
        self
    }
}

impl fmt::Display for BridgeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for BridgeError {}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u16,
    /// Correlation only. Commands must not be retried merely because this ID is
    /// unchanged; each native command owns any stronger idempotency contract.
    pub id: Id,
    pub operation: Operation,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Capabilities {},
    State {
        generation: Id,
        resource: Id,
        #[serde(default = "empty_object")]
        query: Value,
    },
    Events {
        generation: Id,
        /// None starts at the live boundary. A caller must explicitly supply a
        /// cursor to read retained events; no previous process is ever opened.
        /// A bounded wait can still report a gap if a burst evicts events after
        /// that live boundary was captured.
        #[serde(default)]
        cursor: Option<Counter>,
        #[serde(default = "default_limit")]
        limit: u16,
        #[serde(default)]
        wait_ms: u16,
    },
    Command {
        generation: Id,
        command: Id,
        #[serde(default = "empty_object")]
        arguments: Value,
    },
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

fn default_limit() -> u16 {
    64
}

impl Operation {
    pub fn generation(&self) -> Option<&Id> {
        match self {
            Self::Capabilities {} => None,
            Self::State { generation, .. }
            | Self::Events { generation, .. }
            | Self::Command { generation, .. } => Some(generation),
        }
    }

    pub fn is_command(&self) -> bool {
        matches!(self, Self::Command { .. })
    }
}

impl Request {
    pub fn validate(&self) -> Result<(), BridgeError> {
        if self.version != VERSION {
            return Err(BridgeError::new(
                ErrorCode::UnsupportedVersion,
                "unsupported zbridge protocol version",
            ));
        }
        match &self.operation {
            Operation::State {
                query: arguments, ..
            }
            | Operation::Command { arguments, .. } => {
                if !arguments.is_object() {
                    return Err(BridgeError::invalid("arguments must be a JSON object"));
                }
                crate::encoded_len(arguments, MAX_ARGUMENT_BYTES)?;
            }
            Operation::Events { limit, wait_ms, .. } => {
                if *limit == 0 || usize::from(*limit) > MAX_EVENTS || *wait_ms > MAX_WAIT_MS {
                    return Err(BridgeError::invalid(
                        "invalid event page limit or wait duration",
                    ));
                }
            }
            Operation::Capabilities {} => {}
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Observe,
    Control,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub id: Id,
    pub schema_version: u16,
    pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub id: Id,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub application: Id,
    pub mode: Mode,
    pub resources: Vec<Resource>,
    pub commands: Vec<Command>,
    pub events: bool,
    pub max_frame_bytes: u32,
    pub max_event_page_bytes: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub resource: Id,
    pub schema_version: u16,
    /// Omitted when the host cannot supply an atomic revision for this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<Counter>,
    pub value: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub sequence: Counter,
    pub topic: Id,
    /// Host-produced data. Its contents never confer command authority.
    pub value: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventPage {
    pub events: Vec<Event>,
    pub start_cursor: Counter,
    pub next_cursor: Counter,
    pub live_cursor: Counter,
    pub retention_gap: bool,
    pub has_more: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandResult {
    pub command: Id,
    /// The native receipt is preserved. Receiving a receipt does not imply that
    /// an asynchronous task, external worker or process finished.
    pub value: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ResponseBody {
    Capabilities(Capabilities),
    State(State),
    Events(EventPage),
    Command(CommandResult),
    Error(BridgeError),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub version: u16,
    pub id: Id,
    pub generation: Option<Id>,
    pub body: ResponseBody,
}
