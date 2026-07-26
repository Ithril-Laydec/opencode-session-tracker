use std::{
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

#[cfg(target_os = "linux")]
use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};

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
    Detach,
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoodbyePayload {
    pub disable_restore: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DetachReason {
    GenericDispose,
    LegacyGoodbye,
}

impl DetachReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GenericDispose => "generic_dispose",
            Self::LegacyGoodbye => "legacy_goodbye",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DetachPayload {
    pub reason: DetachReason,
}

impl PublisherEnvelope {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if matches!(self.kind, PublisherKind::Hello) {
            return Err(ProtocolError::invalid("obsolete publisher hello"));
        }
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
        if matches!(
            self.kind,
            PublisherKind::Event | PublisherKind::Detach | PublisherKind::Goodbye
        ) && self.kitty.is_none()
        {
            return Err(ProtocolError::invalid(
                "event and goodbye require a Kitty incarnation",
            ));
        }
        match self.kind {
            PublisherKind::Hello => serde_json::from_value::<EmptyPayload>(self.payload.clone())
                .map_err(|_| ProtocolError::invalid("hello payload must be empty"))
                .map(|_| ()),
            PublisherKind::Event => serde_json::from_value::<EventPayload>(self.payload.clone())
                .map_err(|_| ProtocolError::invalid("invalid event payload"))
                .and_then(|event| {
                    if !is_relevant_event_name(&event.name) {
                        return Err(ProtocolError::invalid("invalid relevant event"));
                    }
                    validate_event_shape(&event, &self.session_id)
                }),
            PublisherKind::Detach => serde_json::from_value::<DetachPayload>(self.payload.clone())
                .map_err(|_| ProtocolError::invalid("invalid detach payload"))
                .and_then(|detach| {
                    (detach.reason == DetachReason::GenericDispose)
                        .then_some(())
                        .ok_or_else(|| ProtocolError::invalid("invalid publisher detach reason"))
                }),
            PublisherKind::Goodbye => {
                serde_json::from_value::<GoodbyePayload>(self.payload.clone())
                    .map_err(|_| ProtocolError::invalid("invalid legacy goodbye payload"))
                    .map(|_| ())
            }
        }
    }
}

/// Validates the source-backed EventV2 shapes before the publisher gate can
/// reserve a sequence. IDs mirror the compatible OpenCode 1.18 schemas:
/// SessionID, PermissionID, and QuestionID brand strings beginning with
/// `ses`, `per`, and `que`; their default generators emit `ses_...`, `per_...`,
/// and `que_...` respectively.
pub fn validate_event_shape(
    event: &EventPayload,
    envelope_session_id: &str,
) -> Result<(), ProtocolError> {
    if !is_session_id(envelope_session_id) || event.session_id != envelope_session_id {
        return Err(ProtocolError::invalid(
            "event session ID does not match envelope",
        ));
    }
    let object = event
        .payload
        .as_object()
        .ok_or_else(|| ProtocolError::invalid("event properties must be an object"))?;
    let session_id =
        |value: Option<&Value>| value.and_then(Value::as_str) == Some(envelope_session_id);
    match event.name.as_str() {
        "session.created" | "session.updated" | "session.deleted" => {
            let info = object
                .get("info")
                .and_then(Value::as_object)
                .ok_or_else(|| ProtocolError::invalid("session event info is required"))?;
            if !info
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(is_session_id)
                || info.get("id").and_then(Value::as_str) != Some(envelope_session_id)
            {
                return Err(ProtocolError::invalid(
                    "session info ID does not match envelope",
                ));
            }
        }
        "session.status" => {
            if !session_id(object.get("sessionID")) {
                return Err(ProtocolError::invalid("invalid session status session ID"));
            }
            let status = object
                .get("status")
                .and_then(Value::as_object)
                .ok_or_else(|| ProtocolError::invalid("invalid session status"))?;
            match status.get("type").and_then(Value::as_str) {
                Some("busy" | "idle") => {}
                Some("retry")
                    if status.get("attempt").and_then(Value::as_u64).is_some()
                        && status.get("message").and_then(Value::as_str).is_some()
                        && status.get("next").and_then(Value::as_u64).is_some() => {}
                _ => return Err(ProtocolError::invalid("invalid session status")),
            }
        }
        "session.idle" => {
            if !session_id(object.get("sessionID")) {
                return Err(ProtocolError::invalid("invalid session idle session ID"));
            }
        }
        "permission.asked" => {
            if !session_id(object.get("sessionID"))
                || !object
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(is_permission_id)
                || object.get("permission").and_then(Value::as_str).is_none()
                || !array_of_strings(object.get("patterns"))
                || !object.get("metadata").is_some_and(Value::is_object)
                || !array_of_strings(object.get("always"))
                || !optional_tool(object.get("tool"))
            {
                return Err(ProtocolError::invalid("invalid permission request"));
            }
        }
        "permission.replied" => {
            if !session_id(object.get("sessionID"))
                || !object
                    .get("requestID")
                    .and_then(Value::as_str)
                    .is_some_and(is_permission_id)
                || !matches!(
                    object.get("reply").and_then(Value::as_str),
                    Some("once" | "always" | "reject")
                )
                || object
                    .get("message")
                    .is_some_and(|value| value.as_str().is_none())
            {
                return Err(ProtocolError::invalid("invalid permission reply"));
            }
        }
        "question.asked" => {
            if !session_id(object.get("sessionID"))
                || !object
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(is_question_id)
                || !object.get("questions").is_some_and(valid_questions)
                || !optional_question_tool(object.get("tool"))
            {
                return Err(ProtocolError::invalid("invalid question request"));
            }
        }
        "question.replied" => {
            if !session_id(object.get("sessionID"))
                || !object
                    .get("requestID")
                    .and_then(Value::as_str)
                    .is_some_and(is_question_id)
                || !object.get("answers").is_some_and(valid_answers)
            {
                return Err(ProtocolError::invalid("invalid question reply"));
            }
        }
        "question.rejected" => {
            if !session_id(object.get("sessionID"))
                || !object
                    .get("requestID")
                    .and_then(Value::as_str)
                    .is_some_and(is_question_id)
            {
                return Err(ProtocolError::invalid("invalid question rejection"));
            }
        }
        _ => return Err(ProtocolError::invalid("invalid relevant event")),
    }
    Ok(())
}

fn is_session_id(value: &str) -> bool {
    value.starts_with("ses") && value.len() > 3
}
fn is_permission_id(value: &str) -> bool {
    value.starts_with("per") && value.len() > 3
}
fn is_question_id(value: &str) -> bool {
    value.starts_with("que") && value.len() > 3
}
fn array_of_strings(value: Option<&Value>) -> bool {
    value.is_some_and(|value| {
        value
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string))
    })
}
fn optional_tool(value: Option<&Value>) -> bool {
    value.is_none()
        || value.is_some_and(|value| {
            value.as_object().is_some_and(|tool| {
                tool.get("messageID").and_then(Value::as_str).is_some()
                    && tool.get("callID").and_then(Value::as_str).is_some()
            })
        })
}
fn optional_question_tool(value: Option<&Value>) -> bool {
    optional_tool(value)
}
fn valid_questions(value: &Value) -> bool {
    value.as_array().is_some_and(|questions| {
        questions.iter().all(|question| {
            let Some(question) = question.as_object() else {
                return false;
            };
            question.get("question").and_then(Value::as_str).is_some()
                && question.get("header").and_then(Value::as_str).is_some()
                && question.get("options").is_some_and(|options| {
                    options.as_array().is_some_and(|options| {
                        options.iter().all(|option| {
                            let Some(option) = option.as_object() else {
                                return false;
                            };
                            option.get("label").and_then(Value::as_str).is_some()
                                && option.get("description").and_then(Value::as_str).is_some()
                        })
                    })
                })
                && question.get("multiple").is_none_or(Value::is_boolean)
                && question.get("custom").is_none_or(Value::is_boolean)
        })
    })
}
fn valid_answers(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|answers| answers.iter().all(|answer| array_of_strings(Some(answer))))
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
            | "question.asked"
            | "question.replied"
            | "question.rejected"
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
    invalid_publisher_messages: AtomicU64,
}

pub trait PeerCredentialSource {
    fn peer_pid(&self, stream: &UnixStream) -> io::Result<u32>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LinuxPeerCredentials;

impl PeerCredentialSource for LinuxPeerCredentials {
    fn peer_pid(&self, stream: &UnixStream) -> io::Result<u32> {
        #[cfg(target_os = "linux")]
        {
            let credentials = getsockopt(stream, PeerCredentials)
                .map_err(|error| io::Error::from_raw_os_error(error as i32))?;
            u32::try_from(credentials.pid()).map_err(|_| {
                io::Error::new(io::ErrorKind::PermissionDenied, "Unix peer PID is invalid")
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = stream;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unix peer PID authentication requires Linux",
            ))
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FixedPeerCredentials {
    pid: u32,
}

impl FixedPeerCredentials {
    pub fn new(pid: u32) -> Self {
        Self { pid }
    }
}

impl PeerCredentialSource for FixedPeerCredentials {
    fn peer_pid(&self, _stream: &UnixStream) -> io::Result<u32> {
        Ok(self.pid)
    }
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
            invalid_publisher_messages: AtomicU64::new(0),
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

    pub fn take_invalid_publisher_messages(&self) -> u64 {
        self.invalid_publisher_messages.swap(0, Ordering::Relaxed)
    }

    pub fn serve_publisher(&self, state: &mut ()) -> io::Result<()> {
        self.serve_publisher_with(state, |message| {
            ReplyEnvelope::accepted(message.request_id, json!({"deduplicated": false}))
        })
    }

    pub fn serve_publisher_with(
        &self,
        state: &mut (),
        accept: impl FnMut(PublisherEnvelope) -> ReplyEnvelope,
    ) -> io::Result<()> {
        self.serve_message_with(state, accept, |request_id| {
            ReplyEnvelope::rejected(
                request_id,
                "INVALID_MESSAGE",
                "RPC requests are unavailable on this listener",
            )
        })
    }

    pub fn serve_message_with(
        &self,
        state: &mut (),
        accept_publisher: impl FnMut(PublisherEnvelope) -> ReplyEnvelope,
        mut accept_status: impl FnMut(String) -> ReplyEnvelope,
    ) -> io::Result<()> {
        self.serve_message_with_requests(state, accept_publisher, move |request| {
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
        state: &mut (),
        accept_publisher: impl FnMut(PublisherEnvelope) -> ReplyEnvelope,
        accept_request: impl FnMut(RpcRequest) -> ReplyEnvelope,
    ) -> io::Result<()> {
        self.serve_message_with_requests_using(
            state,
            &LinuxPeerCredentials,
            accept_publisher,
            accept_request,
        )
    }

    pub fn serve_message_with_requests_using(
        &self,
        _state: &mut (),
        peer_credentials: &impl PeerCredentialSource,
        mut accept_publisher: impl FnMut(PublisherEnvelope) -> ReplyEnvelope,
        mut accept_request: impl FnMut(RpcRequest) -> ReplyEnvelope,
    ) -> io::Result<()> {
        let (mut stream, _) = self.listener.accept()?;
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(self.config.publisher_deadlines.read))?;
        stream.set_write_timeout(Some(self.config.publisher_deadlines.write))?;
        let mut publisher_message = false;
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
                Ok(value) => {
                    publisher_message = true;
                    match serde_json::from_value::<PublisherEnvelope>(value) {
                        Ok(message) => {
                            publisher_message = true;
                            let request_id = message.request_id.clone();
                            match message.validate() {
                                Ok(())
                                    if peer_credentials.peer_pid(&stream)?
                                        == message.opencode.pid =>
                                {
                                    // Publisher traffic is one-way. The callback's
                                    // result is retained only for compatibility with
                                    // the RPC-shaped test seam and is never written.
                                    accept_publisher(message)
                                }
                                Ok(()) => {
                                    self.invalid_publisher_messages
                                        .fetch_add(1, Ordering::Relaxed);
                                    ReplyEnvelope::rejected(
                                        request_id,
                                        "INVALID_MESSAGE",
                                        "publisher OpenCode PID does not match Unix peer",
                                    )
                                }
                                Err(error) => {
                                    self.invalid_publisher_messages
                                        .fetch_add(1, Ordering::Relaxed);
                                    ReplyEnvelope::rejected(request_id, error.code, error.message)
                                }
                            }
                        }
                        Err(_) => {
                            self.invalid_publisher_messages
                                .fetch_add(1, Ordering::Relaxed);
                            ReplyEnvelope::rejected(
                                "",
                                "INVALID_MESSAGE",
                                "message must be one JSON object",
                            )
                        }
                    }
                }
                Err(_) => {
                    publisher_message = true;
                    self.invalid_publisher_messages
                        .fetch_add(1, Ordering::Relaxed);
                    ReplyEnvelope::rejected(
                        "",
                        "INVALID_MESSAGE",
                        "message must be one JSON object",
                    )
                }
            },
            Err(ReadLineError::TooLarge) => {
                publisher_message = true;
                self.invalid_publisher_messages
                    .fetch_add(1, Ordering::Relaxed);
                ReplyEnvelope::rejected(
                    "",
                    "MESSAGE_TOO_LARGE",
                    "NDJSON line exceeds the configured maximum",
                )
            }
            Err(ReadLineError::Unterminated) => {
                publisher_message = true;
                self.invalid_publisher_messages
                    .fetch_add(1, Ordering::Relaxed);
                ReplyEnvelope::rejected(
                    "",
                    "INVALID_MESSAGE",
                    "NDJSON line must end with a newline",
                )
            }
            Err(ReadLineError::Io(_)) => return Ok(()),
        };
        if publisher_message {
            return Ok(());
        }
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
