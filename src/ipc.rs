use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::rpc::{ProtocolError, ReplyEnvelope, RpcOperation, RpcRequest, MAX_REPLY_BYTES};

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
    pub name: String,
    pub session_id: String,
    pub payload: Value,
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
                    (is_relevant_event_name(&event.name) && !event.session_id.is_empty())
                        .then_some(())
                        .ok_or_else(|| ProtocolError::invalid("invalid relevant event"))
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

fn is_relevant_event_name(name: &str) -> bool {
    matches!(
        name,
        "session.created"
            | "session.updated"
            | "session.deleted"
            | "session.status"
            | "session.idle"
            | "permission.asked"
            | "permission.replied"
            | "permission.v2.asked"
            | "permission.v2.replied"
            | "question.asked"
            | "question.replied"
            | "question.rejected"
            | "question.v2.asked"
            | "question.v2.replied"
            | "question.v2.rejected"
    )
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
    recoverable_reply_failures: AtomicU64,
}

pub trait SocketConnector {
    fn connect(&self, socket_path: &Path) -> io::Result<UnixStream>;
}

#[derive(Clone, Default)]
pub struct UnixSocketConnector;

impl SocketConnector for UnixSocketConnector {
    fn connect(&self, socket_path: &Path) -> io::Result<UnixStream> {
        UnixStream::connect(socket_path)
    }
}

pub struct IpcClient<C = UnixSocketConnector> {
    config: IpcConfig,
    connector: C,
}

impl IpcClient<UnixSocketConnector> {
    pub fn new(config: IpcConfig) -> Self {
        Self::with_connector(config, UnixSocketConnector)
    }
}

impl<C> IpcClient<C> {
    pub fn with_connector(config: IpcConfig, connector: C) -> Self {
        Self { config, connector }
    }

    pub fn read_reply(&self, stream: &mut UnixStream) -> io::Result<ReplyEnvelope> {
        stream.set_read_timeout(Some(self.config.publisher_deadlines.read))?;
        let line = read_line(stream, self.config.max_line_bytes).map_err(ReadLineError::into_io)?;
        serde_json::from_slice(&line)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub fn write_line(&self, stream: &mut UnixStream, line: &[u8]) -> io::Result<()> {
        stream.set_write_timeout(Some(self.config.publisher_deadlines.write))?;
        stream.write_all(line)
    }
}

impl<C> IpcClient<C>
where
    C: SocketConnector + Clone + Send + 'static,
{
    pub fn connect(&self) -> io::Result<UnixStream> {
        let path = self.config.socket_path.as_path().to_path_buf();
        let connector = self.connector.clone();
        let stream = connect_before_deadline(self.config.publisher_deadlines.connect, move || {
            connector.connect(&path)
        })?;
        stream.set_read_timeout(Some(self.config.publisher_deadlines.read))?;
        stream.set_write_timeout(Some(self.config.publisher_deadlines.write))?;
        Ok(stream)
    }
}

fn connect_before_deadline<T: Send + 'static>(
    deadline: Duration,
    connect: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = sender.send(connect());
    });
    receiver
        .recv_timeout(deadline)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => {
                io::Error::new(io::ErrorKind::TimedOut, "Unix socket connect timed out")
            }
            mpsc::RecvTimeoutError::Disconnected => io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Unix socket connector exited",
            ),
        })?
}

fn probe_status(config: &IpcConfig) -> bool {
    let path = config.socket_path.as_path().to_path_buf();
    let Ok(mut stream) = connect_before_deadline(Duration::from_millis(200), move || {
        UnixStream::connect(path)
    }) else {
        return false;
    };
    let timeout = Duration::from_millis(200);
    if stream.set_read_timeout(Some(timeout)).is_err()
        || stream.set_write_timeout(Some(timeout)).is_err()
    {
        return false;
    }
    let request = b"{\"v\":1,\"kind\":\"request\",\"request_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"op\":\"status\",\"args\":{}}\n";
    if stream.write_all(request).is_err() {
        return false;
    }
    let Ok(line) = read_line(&mut stream, config.max_line_bytes) else {
        return false;
    };
    matches!(
        serde_json::from_slice::<ReplyEnvelope>(&line),
        Ok(reply) if reply.version == PROTOCOL_VERSION && reply.kind == "reply" && reply.ok
    )
}

impl IpcServer {
    pub fn bind(config: IpcConfig) -> io::Result<Self> {
        config.socket_path.prepare_runtime_dir()?;
        let listener = match UnixListener::bind(config.socket_path.as_path()) {
            Ok(listener) => listener,
            Err(bind_error) if bind_error.kind() == io::ErrorKind::AddrInUse => {
                if probe_status(&config) {
                    return Err(bind_error);
                }
                match fs::remove_file(config.socket_path.as_path()) {
                    Ok(()) => UnixListener::bind(config.socket_path.as_path())?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        UnixListener::bind(config.socket_path.as_path())?
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        fs::set_permissions(
            config.socket_path.as_path(),
            fs::Permissions::from_mode(0o600),
        )?;
        Ok(Self {
            listener,
            config,
            recoverable_reply_failures: AtomicU64::new(0),
        })
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.listener.set_nonblocking(nonblocking)
    }

    pub fn remove_socket(&self) -> io::Result<()> {
        match fs::remove_file(self.config.socket_path.as_path()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub fn recoverable_reply_failures(&self) -> u64 {
        self.recoverable_reply_failures.load(Ordering::Relaxed)
    }

    pub fn take_recoverable_reply_failures(&self) -> u64 {
        self.recoverable_reply_failures.swap(0, Ordering::Relaxed)
    }

    pub fn serve_publisher(&self, publishers: &mut PublisherGate) -> io::Result<()> {
        self.serve_publisher_with(publishers, |message| {
            ReplyEnvelope::accepted(message.request_id, json!({"deduplicated": false}))
        })
    }

    pub fn serve_publisher_with(
        &self,
        publishers: &mut PublisherGate,
        accept: impl FnMut(PublisherEnvelope) -> ReplyEnvelope,
    ) -> io::Result<()> {
        self.serve_message_with(publishers, accept, |request_id| {
            ReplyEnvelope::rejected(
                request_id,
                "INVALID_MESSAGE",
                "RPC requests are unavailable on this listener",
            )
        })
    }

    pub fn serve_message_with(
        &self,
        publishers: &mut PublisherGate,
        accept_publisher: impl FnMut(PublisherEnvelope) -> ReplyEnvelope,
        mut accept_status: impl FnMut(String) -> ReplyEnvelope,
    ) -> io::Result<()> {
        self.serve_message_with_requests(publishers, accept_publisher, move |request| {
            let request_id = request.request_id.clone();
            if matches!(request.operation, RpcOperation::Status {}) {
                accept_status(request_id)
            } else {
                ReplyEnvelope::rejected(
                    request_id,
                    "INVALID_MESSAGE",
                    "only status RPC is available on this listener",
                )
            }
        })
    }

    pub fn serve_message_with_requests(
        &self,
        publishers: &mut PublisherGate,
        mut accept_publisher: impl FnMut(PublisherEnvelope) -> ReplyEnvelope,
        mut accept_request: impl FnMut(RpcRequest) -> ReplyEnvelope,
    ) -> io::Result<()> {
        let (mut stream, _) = self.listener.accept()?;
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(self.config.publisher_deadlines.read))?;
        stream.set_write_timeout(Some(self.config.publisher_deadlines.write))?;
        let reply = match read_line(&mut stream, self.config.max_line_bytes) {
            Ok(line) => match serde_json::from_slice::<Value>(&line) {
                Ok(value) if value.get("kind").and_then(Value::as_str) == Some("request") => {
                    match serde_json::from_value::<RpcRequest>(value) {
                        Ok(request) => {
                            let request_id = request.request_id.clone();
                            match request.validate() {
                                Ok(()) => accept_request(request),
                                Err(error) => {
                                    ReplyEnvelope::rejected(request_id, error.code, error.message)
                                }
                            }
                        }
                        Err(_) => ReplyEnvelope::rejected(
                            "",
                            "INVALID_MESSAGE",
                            "message must be one valid request object",
                        ),
                    }
                }
                Ok(value) => match serde_json::from_value::<PublisherEnvelope>(value) {
                    Ok(message) => {
                        let request_id = message.request_id.clone();
                        match message.validate() {
                            Ok(()) => match publishers.accept(&message) {
                                GateResult::Accepted => accept_publisher(message),
                                GateResult::Duplicate => ReplyEnvelope::accepted(
                                    request_id,
                                    json!({"deduplicated": true}),
                                ),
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
        let reply = bounded_reply(reply);
        match write_reply(&mut stream, &reply) {
            Ok(()) => Ok(()),
            Err(error) if is_recoverable_reply_error(&error) => {
                self.recoverable_reply_failures
                    .fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

const SAFE_ERROR_REQUEST_ID: &str = "";

fn bounded_reply(reply: ReplyEnvelope) -> ReplyEnvelope {
    if reply_fits(&reply) {
        return reply;
    }

    let fallback = ReplyEnvelope::rejected(
        SAFE_ERROR_REQUEST_ID,
        "response-too-large",
        "reply exceeds the configured limit",
    );
    if reply_fits(&fallback) {
        return fallback;
    }

    let tiny = tiny_reply();
    debug_assert!(reply_fits(&tiny));
    tiny
}

fn tiny_reply() -> ReplyEnvelope {
    ReplyEnvelope {
        version: PROTOCOL_VERSION,
        kind: "reply".into(),
        request_id: SAFE_ERROR_REQUEST_ID.into(),
        ok: false,
        data: json!({}),
        error: None,
    }
}

fn reply_fits(reply: &ReplyEnvelope) -> bool {
    serde_json::to_vec(reply)
        .map(|encoded| encoded.len() < MAX_REPLY_BYTES)
        .unwrap_or(false)
}

fn write_reply(stream: &mut UnixStream, reply: &ReplyEnvelope) -> io::Result<()> {
    let mut encoded = serde_json::to_vec(reply).expect("reply DTO is serializable");
    encoded.push(b'\n');
    stream.write_all(&encoded)
}

pub fn is_recoverable_reply_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::NotConnected
    )
}

enum ReadLineError {
    TooLarge,
    Unterminated,
    Io(io::Error),
}

impl ReadLineError {
    fn into_io(self) -> io::Error {
        match self {
            Self::TooLarge => io::Error::new(io::ErrorKind::InvalidData, "NDJSON line too large"),
            Self::Unterminated => {
                io::Error::new(io::ErrorKind::InvalidData, "unterminated NDJSON line")
            }
            Self::Io(error) => error,
        }
    }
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
        if message.publisher.seq < *largest {
            return GateResult::StaleSource;
        }
        if message.publisher.seq == *largest {
            return GateResult::Duplicate;
        }
        *largest = message.publisher.seq;
        if message.kind == PublisherKind::Hello {
            self.greeted.insert(source, ());
        }
        GateResult::Accepted
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{bounded_reply, tiny_reply};
    use crate::rpc::{ReplyEnvelope, MAX_REPLY_BYTES};

    fn encoded_len(reply: &ReplyEnvelope) -> usize {
        serde_json::to_vec(reply).unwrap().len() + 1
    }

    #[test]
    fn bounded_reply_preserves_an_exact_frame_boundary() {
        let base = ReplyEnvelope::accepted("safe-request", json!({"payload": ""}));
        let exact = ReplyEnvelope::accepted(
            "safe-request",
            json!({"payload": "x".repeat(MAX_REPLY_BYTES - encoded_len(&base))}),
        );

        assert_eq!(encoded_len(&exact), MAX_REPLY_BYTES);
        assert_eq!(bounded_reply(exact.clone()), exact);
    }

    #[test]
    fn bounded_reply_replaces_a_malicious_request_id_with_a_rechecked_safe_error() {
        let reply = ReplyEnvelope::accepted("x".repeat(MAX_REPLY_BYTES * 2), json!({}));

        let bounded = bounded_reply(reply);

        assert_eq!(bounded.request_id, "");
        assert_eq!(bounded.error.as_ref().unwrap().code, "response-too-large");
        assert!(encoded_len(&bounded) <= MAX_REPLY_BYTES);
    }

    #[test]
    fn deterministic_tiny_reply_is_always_frame_safe() {
        let tiny = tiny_reply();

        assert_eq!(tiny.request_id, "");
        assert!(!tiny.ok);
        assert!(tiny.error.is_none());
        assert!(encoded_len(&tiny) <= MAX_REPLY_BYTES);
    }
}
