use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MAX_LINE_BYTES: usize = 65_536;
pub const PROTOCOL_VERSION: u8 = 1;

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct PublisherIdentity {
    pub id: String,
    pub generation: String,
    pub seq: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProcessDto {
    pub boot_id: String,
    pub pid: u32,
    pub starttime_ticks: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PublisherKind {
    Hello,
    Event,
    Inventory,
    Goodbye,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PublisherEnvelope {
    #[serde(rename = "v")]
    pub version: u8,
    pub kind: PublisherKind,
    pub request_id: String,
    pub publisher: PublisherIdentity,
    pub opencode: ProcessDto,
    pub kitty: Option<ProcessDto>,
    pub session_id: String,
    pub profile: String,
    pub cwd: String,
    pub payload: Value,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EventPayload {
    pub name: EventName,
    pub session_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum EventName {
    #[serde(rename = "session.status")]
    SessionStatus,
    #[serde(rename = "session.created")]
    SessionCreated,
    #[serde(rename = "session.updated")]
    SessionUpdated,
    #[serde(rename = "session.deleted")]
    SessionDeleted,
    #[serde(rename = "permission.asked")]
    PermissionAsked,
    #[serde(rename = "question.asked")]
    QuestionAsked,
    #[serde(rename = "question.v2.asked")]
    QuestionV2Asked,
    #[serde(rename = "message.updated")]
    MessageUpdated,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryPayload {
    pub sessions: Vec<InventorySession>,
    pub pending_permissions: Vec<String>,
    pub pending_questions: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InventorySession {
    pub id: String,
    pub parent_id: Option<String>,
    pub status: InventoryStatus,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub cost: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InventoryStatus {
    Idle,
    Busy,
    Retry,
    Other,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoodbyePayload {
    pub disable_restore: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolError {
    pub code: &'static str,
    pub message: String,
}

impl PublisherEnvelope {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.version != PROTOCOL_VERSION {
            return Err(ProtocolError::version());
        }
        if !is_uuid_v4(&self.request_id)
            || !is_uuid_v4(&self.publisher.id)
            || !is_uuid_v4(&self.publisher.generation)
            || self.publisher.seq == 0
            || self.session_id.is_empty()
            || self.profile.is_empty()
            || self.cwd.is_empty()
        {
            return Err(ProtocolError::invalid(
                "publisher identity and session fields are required",
            ));
        }
        validate_process(&self.opencode)?;
        if let Some(kitty) = &self.kitty {
            validate_process(kitty)?;
        }
        match self.kind {
            PublisherKind::Hello => serde_json::from_value::<EmptyPayload>(self.payload.clone())
                .map_err(|_| ProtocolError::invalid("hello payload must be empty"))
                .map(|_| ()),
            PublisherKind::Event => serde_json::from_value::<EventPayload>(self.payload.clone())
                .map_err(|_| ProtocolError::invalid("invalid event payload"))
                .and_then(|event| {
                    (!event.session_id.is_empty())
                        .then_some(())
                        .ok_or_else(|| ProtocolError::invalid("event session_id is required"))
                }),
            PublisherKind::Inventory => {
                serde_json::from_value::<InventoryPayload>(self.payload.clone())
                    .map_err(|_| ProtocolError::invalid("invalid inventory payload"))
                    .and_then(validate_inventory)
            }
            PublisherKind::Goodbye => {
                serde_json::from_value::<GoodbyePayload>(self.payload.clone())
                    .map_err(|_| ProtocolError::invalid("goodbye must disable restore"))
                    .and_then(|goodbye| {
                        goodbye
                            .disable_restore
                            .then_some(())
                            .ok_or_else(|| ProtocolError::invalid("goodbye must disable restore"))
                    })
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyPayload {}

fn validate_process(process: &ProcessDto) -> Result<(), ProtocolError> {
    (is_uuid_v4(&process.boot_id) && process.pid > 0 && process.starttime_ticks > 0)
        .then_some(())
        .ok_or_else(|| ProtocolError::invalid("invalid process incarnation"))
}

fn validate_inventory(inventory: InventoryPayload) -> Result<(), ProtocolError> {
    let valid_session = |session: &InventorySession| {
        !session.id.is_empty()
            && session
                .parent_id
                .as_deref()
                .is_none_or(|parent| !parent.is_empty())
            && session
                .cost
                .is_none_or(|cost| cost.is_finite() && cost >= 0.0)
    };
    (inventory.sessions.iter().all(valid_session)
        && inventory
            .pending_permissions
            .iter()
            .all(|id| !id.is_empty())
        && inventory.pending_questions.iter().all(|id| !id.is_empty()))
    .then_some(())
    .ok_or_else(|| ProtocolError::invalid("invalid inventory session metadata"))
}

fn is_uuid_v4(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            matches!(index, 8 | 13 | 18 | 23) && byte == b'-'
                || !matches!(index, 8 | 13 | 18 | 23) && byte.is_ascii_hexdigit()
        })
        && value.as_bytes()[14] == b'4'
        && matches!(
            value.as_bytes()[19],
            b'8' | b'9' | b'a' | b'b' | b'A' | b'B'
        )
}

impl ProtocolError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: "INVALID_MESSAGE",
            message: message.into(),
        }
    }

    pub fn version() -> Self {
        Self {
            code: "UNSUPPORTED_VERSION",
            message: "unsupported protocol version".into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ReplyEnvelope {
    #[serde(rename = "v")]
    pub version: u8,
    pub kind: String,
    pub request_id: String,
    pub ok: bool,
    pub data: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ReplyError>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ReplyError {
    pub code: String,
    pub message: String,
}

impl ReplyEnvelope {
    pub fn accepted(request_id: impl Into<String>, data: Value) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            kind: "reply".into(),
            request_id: request_id.into(),
            ok: true,
            data,
            error: None,
        }
    }

    pub fn rejected(
        request_id: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            kind: "reply".into(),
            request_id: request_id.into(),
            ok: false,
            data: json!({}),
            error: Some(ReplyError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Deadlines {
    pub connect: Duration,
    pub write: Duration,
    pub read: Duration,
}

#[derive(Clone, Debug)]
pub struct IpcConfig {
    pub socket_path: SocketPath,
    pub max_line_bytes: usize,
    pub publisher_deadlines: Deadlines,
}

impl IpcConfig {
    pub fn for_runtime(runtime_dir: impl AsRef<Path>) -> Self {
        Self {
            socket_path: SocketPath::from_runtime(runtime_dir),
            max_line_bytes: MAX_LINE_BYTES,
            publisher_deadlines: Deadlines {
                connect: Duration::from_millis(100),
                write: Duration::from_millis(100),
                read: Duration::from_millis(150),
            },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SocketPath {
    runtime_dir: PathBuf,
    socket: PathBuf,
}

impl SocketPath {
    pub fn from_runtime(runtime_dir: impl AsRef<Path>) -> Self {
        let runtime_dir = runtime_dir.as_ref().to_path_buf();
        Self {
            socket: runtime_dir.join("reconciler.sock"),
            runtime_dir,
        }
    }

    pub fn as_path(&self) -> &Path {
        &self.socket
    }

    fn prepare_runtime_dir(&self) -> io::Result<()> {
        fs::create_dir_all(&self.runtime_dir)?;
        fs::set_permissions(&self.runtime_dir, fs::Permissions::from_mode(0o700))
    }
}

pub struct IpcServer {
    listener: UnixListener,
    config: IpcConfig,
}

impl IpcServer {
    pub fn bind(config: IpcConfig) -> io::Result<Self> {
        config.socket_path.prepare_runtime_dir()?;
        let listener = UnixListener::bind(config.socket_path.as_path())?;
        fs::set_permissions(
            config.socket_path.as_path(),
            fs::Permissions::from_mode(0o600),
        )?;
        Ok(Self { listener, config })
    }

    pub fn serve_publisher(&self, publishers: &mut PublisherGate) -> io::Result<()> {
        let (mut stream, _) = self.listener.accept()?;
        stream.set_read_timeout(Some(self.config.publisher_deadlines.read))?;
        stream.set_write_timeout(Some(self.config.publisher_deadlines.write))?;
        let reply = match read_line(&mut stream, self.config.max_line_bytes) {
            Ok(line) => match serde_json::from_slice::<PublisherEnvelope>(&line) {
                Ok(message) => {
                    let request_id = message.request_id.clone();
                    match message.validate() {
                        Ok(()) => match publishers.accept(&message) {
                            GateResult::Accepted => {
                                ReplyEnvelope::accepted(request_id, json!({"deduplicated": false}))
                            }
                            GateResult::Duplicate => {
                                ReplyEnvelope::accepted(request_id, json!({"deduplicated": true}))
                            }
                            GateResult::StaleSource => ReplyEnvelope::rejected(
                                request_id,
                                "STALE_SOURCE",
                                "publisher must send hello before observations",
                            ),
                        },
                        Err(error) => {
                            ReplyEnvelope::rejected(request_id, error.code, error.message)
                        }
                    }
                }
                Err(_) => ReplyEnvelope::rejected(
                    "",
                    "INVALID_MESSAGE",
                    "message must be one JSON object",
                ),
            },
            Err(ReadLineError::TooLarge) => ReplyEnvelope::rejected(
                "",
                "MESSAGE_TOO_LARGE",
                "NDJSON line exceeds the configured maximum",
            ),
            Err(ReadLineError::Unterminated) => ReplyEnvelope::rejected(
                "",
                "INVALID_MESSAGE",
                "NDJSON line must end with a newline",
            ),
            Err(ReadLineError::Io(error)) => return Err(error),
        };
        write_reply(&mut stream, &reply)
    }
}

fn write_reply(stream: &mut UnixStream, reply: &ReplyEnvelope) -> io::Result<()> {
    let mut encoded = serde_json::to_vec(reply).expect("reply DTO is serializable");
    encoded.push(b'\n');
    stream.write_all(&encoded)
}

enum ReadLineError {
    TooLarge,
    Unterminated,
    Io(io::Error),
}

fn read_line(stream: &mut UnixStream, maximum: usize) -> Result<Vec<u8>, ReadLineError> {
    let mut line = Vec::with_capacity(maximum.min(1024));
    let mut byte = [0];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => {
                return if line.is_empty() {
                    Ok(line)
                } else {
                    Err(ReadLineError::Unterminated)
                }
            }
            Ok(_) => {
                line.push(byte[0]);
                if line.len() > maximum {
                    return Err(ReadLineError::TooLarge);
                }
                if byte[0] == b'\n' {
                    return Ok(line);
                }
            }
            Err(error) => return Err(ReadLineError::Io(error)),
        }
    }
}

enum GateResult {
    Accepted,
    Duplicate,
    StaleSource,
}

#[derive(Default)]
pub struct PublisherGate {
    largest_sequence: HashMap<PublisherIdentity, u64>,
    greeted: HashMap<PublisherIdentity, ()>,
}

impl PublisherGate {
    fn accept(&mut self, message: &PublisherEnvelope) -> GateResult {
        let source = PublisherIdentity {
            id: message.publisher.id.clone(),
            generation: message.publisher.generation.clone(),
            seq: 0,
        };
        if message.kind != PublisherKind::Hello && !self.greeted.contains_key(&source) {
            return GateResult::StaleSource;
        }
        let largest = self.largest_sequence.entry(source.clone()).or_default();
        if message.publisher.seq <= *largest {
            return GateResult::Duplicate;
        }
        *largest = message.publisher.seq;
        if message.kind == PublisherKind::Hello {
            self.greeted.insert(source, ());
        }
        GateResult::Accepted
    }
}
