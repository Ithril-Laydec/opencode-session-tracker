use std::{
    future::Future,
    io,
    path::Path,
    process::Command as ProcessCommand,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self as std_mpsc, Receiver as StdReceiver, SyncSender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::json;
use tokio::{
    sync::mpsc::{self, error::TrySendError, Receiver, Sender},
    time::MissedTickBehavior,
};

use crate::{
    actor::{
        Actor, ActorError, Command, InventoryRequest, PublisherHandling, RuntimeMetrics, Timestamp,
    },
    collectors::{
        proc::{AdapterError, LinuxProc},
        CollectorOutcome, CommandRunner, LivenessCollector,
    },
    config::{fresh_generation, Config},
    ipc::{IpcConfig, IpcServer, PublisherGate},
    rpc::{ReplyEnvelope, RpcRequest},
    snapshot::write_atomic,
    store::{Store, StoreError},
};

pub const ACTOR_QUEUE_CAPACITY: usize = 1_024;
const INVENTORY_BRIDGE_CAPACITY: usize = 128;
const RPC_RESPONSE_DEADLINE: Duration = Duration::from_secs(2);
const SNAPSHOT_RETRY_SECONDS: [u64; 3] = [1, 2, 5];
const SNAPSHOT_RETRY_SUSTAINED_SECONDS: u64 = 60;

pub trait SnapshotWriter {
    fn write(&mut self, path: &Path, snapshot: &crate::snapshot::Snapshot) -> io::Result<()>;
}

pub struct AtomicSnapshotWriter;

impl SnapshotWriter for AtomicSnapshotWriter {
    fn write(&mut self, path: &Path, snapshot: &crate::snapshot::Snapshot) -> io::Result<()> {
        write_atomic(path, snapshot)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SnapshotRetryState {
    consecutive_failures: u64,
    next_attempt_at: Option<u64>,
}

impl SnapshotRetryState {
    pub fn should_attempt(&self, now: u64) -> bool {
        self.next_attempt_at.is_none_or(|next| now >= next)
    }

    pub fn record_failure(&mut self, now: u64) {
        let delay = SNAPSHOT_RETRY_SECONDS
            .get(self.consecutive_failures as usize)
            .copied()
            .unwrap_or(SNAPSHOT_RETRY_SUSTAINED_SECONDS);
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.next_attempt_at = Some(now.saturating_add(delay));
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.next_attempt_at = None;
    }

    pub fn next_attempt_at(&self) -> Option<u64> {
        self.next_attempt_at
    }
}

pub struct SnapshotPublisher<W> {
    writer: W,
    metrics: RuntimeMetrics,
    retry: SnapshotRetryState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotPublishOutcome {
    Published,
    Deferred,
    Failed,
}

impl<W> SnapshotPublisher<W>
where
    W: SnapshotWriter,
{
    pub fn new(writer: W, metrics: RuntimeMetrics) -> Self {
        Self {
            writer,
            metrics,
            retry: SnapshotRetryState::default(),
        }
    }

    pub fn publish(
        &mut self,
        path: &Path,
        snapshot: &crate::snapshot::Snapshot,
        now: u64,
    ) -> SnapshotPublishOutcome {
        if !self.retry.should_attempt(now) {
            return SnapshotPublishOutcome::Deferred;
        }
        match self.writer.write(path, snapshot) {
            Ok(()) => {
                self.retry.record_success();
                self.metrics.record_snapshot_success();
                SnapshotPublishOutcome::Published
            }
            Err(_) => {
                self.retry.record_failure(now);
                self.metrics.record_snapshot_failure();
                SnapshotPublishOutcome::Failed
            }
        }
    }

    pub fn retry_state(&self) -> &SnapshotRetryState {
        &self.retry
    }
}

#[derive(Clone)]
pub struct CommandSender {
    sender: Sender<Command>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueResult {
    Accepted,
    Dropped,
    QueueFull,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReconciliationRequest {
    pub full: bool,
    pub inventory: bool,
    pub liveness: bool,
}

#[derive(Default)]
pub struct ReconciliationSchedule {
    last_tick: Option<u64>,
    last_inventory: Option<u64>,
    last_liveness: Option<u64>,
}

impl ReconciliationSchedule {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn due(&mut self, now: u64) -> ReconciliationRequest {
        let full = self
            .last_tick
            .is_none_or(|last_tick| now.saturating_sub(last_tick) > 2);
        let inventory = full
            || self
                .last_inventory
                .is_none_or(|last_inventory| now.saturating_sub(last_inventory) >= 2);
        let liveness = full
            || self
                .last_liveness
                .is_none_or(|last_liveness| now.saturating_sub(last_liveness) >= 1);
        self.last_tick = Some(now);
        if inventory {
            self.last_inventory = Some(now);
        }
        if liveness {
            self.last_liveness = Some(now);
        }
        ReconciliationRequest {
            full,
            inventory,
            liveness,
        }
    }
}

pub fn command_channel() -> (CommandSender, Receiver<Command>) {
    let (sender, receiver) = mpsc::channel(ACTOR_QUEUE_CAPACITY);
    (CommandSender { sender }, receiver)
}

impl CommandSender {
    pub fn submit_publisher(&self, command: Command) -> QueueResult {
        match self.sender.try_send(command) {
            Ok(()) => QueueResult::Accepted,
            Err(TrySendError::Full(_)) | Err(TrySendError::Closed(_)) => QueueResult::Dropped,
        }
    }

    pub fn submit_request(&self, command: Command) -> QueueResult {
        match self.sender.try_send(command) {
            Ok(()) => QueueResult::Accepted,
            Err(TrySendError::Full(_)) | Err(TrySendError::Closed(_)) => QueueResult::QueueFull,
        }
    }
}

pub trait Clock {
    fn now(&self) -> Timestamp;
}

pub trait LivenessSource: Clone + Send + 'static {
    fn collect(
        &self,
        binding: &crate::domain::BindingId,
    ) -> CollectorOutcome<crate::domain::Location>;
}

pub trait InventoryRequester {
    fn request(&self, requests: &[InventoryRequest]);

    fn synchronize(&self, _requests: &[InventoryRequest]) {}
}

#[derive(Clone)]
struct ManagedInventoryRequester {
    pending: Arc<Mutex<Vec<InventoryRequest>>>,
    wakeups: SyncSender<()>,
}

struct ManagedInventoryBridge {
    pending: Arc<Mutex<Vec<InventoryRequest>>>,
    wakeups: StdReceiver<()>,
}

fn managed_inventory_bridge() -> (ManagedInventoryRequester, ManagedInventoryBridge) {
    let pending = Arc::new(Mutex::new(Vec::new()));
    let (wakeups, received_wakeups) = std_mpsc::sync_channel(1);
    (
        ManagedInventoryRequester {
            pending: Arc::clone(&pending),
            wakeups,
        },
        ManagedInventoryBridge {
            pending,
            wakeups: received_wakeups,
        },
    )
}

impl InventoryRequester for ManagedInventoryRequester {
    fn request(&self, requests: &[InventoryRequest]) {
        let Ok(mut pending) = self.pending.try_lock() else {
            return;
        };
        let mut added = false;
        for request in requests {
            if pending.contains(request) {
                continue;
            }
            if pending.len() == INVENTORY_BRIDGE_CAPACITY {
                break;
            }
            pending.push(request.clone());
            added = true;
        }
        drop(pending);
        if added {
            let _ = self.wakeups.try_send(());
        }
    }

    fn synchronize(&self, requests: &[InventoryRequest]) {
        let Ok(mut pending) = self.pending.try_lock() else {
            return;
        };
        pending.retain(|request| requests.contains(request));
    }
}

impl ManagedInventoryBridge {
    fn inventory_requested_for(&mut self, message: &crate::ipc::PublisherEnvelope) -> bool {
        while self.wakeups.try_recv().is_ok() {}
        let Some(kitty) = &message.kitty else {
            return false;
        };
        let Ok(pending) = self.pending.lock() else {
            return false;
        };
        pending.iter().any(|request| {
            request.source.id == message.publisher.id
                && request.source.generation == message.publisher.generation
                && request.binding.session_id == message.session_id
                && request.binding.opencode.boot_id == message.opencode.boot_id
                && request.binding.opencode.pid == message.opencode.pid
                && request.binding.opencode.starttime_ticks == message.opencode.starttime_ticks
                && request.binding.kitty.boot_id == kitty.boot_id
                && request.binding.kitty.pid == kitty.pid
                && request.binding.kitty.starttime_ticks == kitty.starttime_ticks
        })
    }
}

#[derive(Clone, Copy)]
struct DiscardingInventoryRequester;

impl InventoryRequester for DiscardingInventoryRequester {
    fn request(&self, _requests: &[InventoryRequest]) {}
}

#[derive(Clone, Copy)]
struct NoopLivenessSource;

impl LivenessSource for NoopLivenessSource {
    fn collect(
        &self,
        _binding: &crate::domain::BindingId,
    ) -> CollectorOutcome<crate::domain::Location> {
        CollectorOutcome::TransientError
    }
}

#[derive(Clone, Copy)]
struct SystemLivenessSource;

impl LivenessSource for SystemLivenessSource {
    fn collect(
        &self,
        binding: &crate::domain::BindingId,
    ) -> CollectorOutcome<crate::domain::Location> {
        let proc = LinuxProc;
        let runner = SystemCommandRunner;
        LivenessCollector::new(&proc, &runner).collect(binding)
    }
}

struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(&self, program: &str, args: &[String]) -> Result<String, AdapterError> {
        let output = ProcessCommand::new(program)
            .args(args)
            .output()
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    AdapterError::Missing
                } else {
                    AdapterError::Unavailable
                }
            })?;
        if !(output.status.success() || (program == "xdotool" && output.status.code() == Some(1))) {
            return Err(AdapterError::Unavailable);
        }
        String::from_utf8(output.stdout).map_err(|_| AdapterError::Unavailable)
    }
}

pub struct SystemClock {
    started: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp {
            monotonic_seconds: self.started.elapsed().as_secs(),
            unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .try_into()
                .unwrap_or(i64::MAX),
        }
    }
}

pub async fn run_until_shutdown<C, F>(
    actor: Actor,
    receiver: Receiver<Command>,
    clock: &C,
    snapshot_path: &Path,
    shutdown: F,
) -> Result<(), ServiceError>
where
    C: Clock,
    F: Future<Output = ()>,
{
    let mut actor = run_until_shutdown_with_liveness(
        actor,
        receiver,
        clock,
        snapshot_path,
        NoopLivenessSource,
        DiscardingInventoryRequester,
        shutdown,
    )
    .await?;
    let mut snapshots = SnapshotPublisher::new(AtomicSnapshotWriter, actor.metrics());
    write_snapshot(&mut actor, &mut snapshots, snapshot_path, clock.now())
}

async fn run_until_shutdown_with_liveness<C, L, R, F>(
    mut actor: Actor,
    mut receiver: Receiver<Command>,
    clock: &C,
    snapshot_path: &Path,
    liveness: L,
    inventory: R,
    shutdown: F,
) -> Result<Actor, ServiceError>
where
    C: Clock,
    L: LivenessSource,
    R: InventoryRequester,
    F: Future<Output = ()>,
{
    let mut schedule = ReconciliationSchedule::new();
    let mut snapshots = SnapshotPublisher::new(AtomicSnapshotWriter, actor.metrics());
    let initial = clock.now();
    reconcile_due(
        &mut actor,
        liveness.clone(),
        &inventory,
        schedule.due(initial.monotonic_seconds),
        initial,
    )
    .await?;
    write_snapshot(&mut actor, &mut snapshots, snapshot_path, initial)?;

    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            command = receiver.recv() => match command {
                Some(command) => {
                    let now = clock.now();
                    if let Command::PublisherAwait { message, reply } = command {
                        let outcome = match actor.handle_publisher_for_response(message, now) {
                            Ok(outcome) => outcome,
                            Err(error) => return Err(ServiceError::Actor(error)),
                        };
                        inventory.synchronize(actor.inventory_requests());
                        let _ = reply.send(outcome);
                    } else {
                        match actor.handle(command, now) {
                            Ok(()) | Err(ActorError::StaleSource) => {}
                            Err(error) => return Err(ServiceError::Actor(error)),
                        }
                        inventory.synchronize(actor.inventory_requests());
                    }
                    write_snapshot(&mut actor, &mut snapshots, snapshot_path, now)?;
                }
                None => break,
            },
            _ = tick.tick() => {
                let now = clock.now();
                let due = schedule.due(now.monotonic_seconds);
                reconcile_due(&mut actor, liveness.clone(), &inventory, due, now).await?;
                write_snapshot(&mut actor, &mut snapshots, snapshot_path, now)?;
            },
        }
    }
    Ok(actor)
}

pub async fn reconcile_due<L, R>(
    actor: &mut Actor,
    liveness: L,
    inventory: &R,
    due: ReconciliationRequest,
    now: Timestamp,
) -> Result<(), ServiceError>
where
    L: LivenessSource,
    R: InventoryRequester,
{
    if due.liveness {
        reconcile_liveness(actor, liveness, now).await?;
    }
    if due.inventory {
        actor
            .handle(Command::InventoryDue, now)
            .map_err(ServiceError::Actor)?;
        inventory.request(actor.inventory_requests());
    }
    actor
        .handle(Command::Tick, now)
        .map_err(ServiceError::Actor)?;
    inventory.synchronize(actor.inventory_requests());
    Ok(())
}

pub async fn reconcile_liveness<L>(
    actor: &mut Actor,
    source: L,
    now: Timestamp,
) -> Result<(), ServiceError>
where
    L: LivenessSource,
{
    let bindings = actor.liveness_candidates();
    let reports = tokio::task::spawn_blocking(move || {
        bindings
            .into_iter()
            .map(|binding| {
                let report = source.collect(&binding);
                (binding, report)
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(ServiceError::Task)?;
    for (binding, outcome) in reports {
        actor
            .handle(Command::Liveness { binding, outcome }, now)
            .map_err(ServiceError::Actor)?;
    }
    Ok(())
}

pub async fn run_daemon_until_shutdown<F>(config: Config, shutdown: F) -> Result<(), ServiceError>
where
    F: Future<Output = ()>,
{
    run_daemon_until_shutdown_with_liveness(config, SystemLivenessSource, shutdown).await
}

pub async fn run_daemon_until_shutdown_with_liveness<L, F>(
    config: Config,
    liveness: L,
    shutdown: F,
) -> Result<(), ServiceError>
where
    L: LivenessSource,
    F: Future<Output = ()>,
{
    if let Some(parent) = config.data_path.parent() {
        std::fs::create_dir_all(parent).map_err(ServiceError::Startup)?;
    }
    let clock = SystemClock::new();
    let metrics = RuntimeMetrics::default();
    let actor = Actor::restore_with_metrics(
        Store::open(&config.data_path, clock.now().unix_ms).map_err(ServiceError::Store)?,
        fresh_generation(),
        metrics.clone(),
    )
    .map_err(ServiceError::Actor)?;
    let (sender, receiver) = command_channel();
    let ipc = IpcServer::bind(IpcConfig::for_runtime(&config.runtime_dir))
        .map_err(ServiceError::Listener)?;
    ipc.set_nonblocking(true).map_err(ServiceError::Listener)?;
    let running = Arc::new(AtomicBool::new(true));
    let (inventory, inventory_bridge) = managed_inventory_bridge();
    let bridge = spawn_publisher_bridge(
        ipc,
        sender,
        inventory_bridge,
        Arc::clone(&running),
        metrics.clone(),
    );
    let result = run_until_shutdown_with_liveness(
        actor,
        receiver,
        &clock,
        &config.snapshot_path,
        liveness,
        inventory,
        shutdown,
    )
    .await;
    match result {
        Ok(mut actor) => {
            finish_bridge(running, bridge)?;
            let mut snapshots = SnapshotPublisher::new(AtomicSnapshotWriter, metrics);
            write_snapshot(
                &mut actor,
                &mut snapshots,
                &config.snapshot_path,
                clock.now(),
            )
        }
        Err(error) => {
            finish_bridge(running, bridge)?;
            Err(error)
        }
    }
}

#[cfg(unix)]
pub async fn run_daemon(config: Config) -> Result<(), ServiceError> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(ServiceError::Signal)?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .map_err(ServiceError::Signal)?;
    run_daemon_until_shutdown(config, async move {
        tokio::select! {
            _ = terminate.recv() => {},
            _ = interrupt.recv() => {},
        }
    })
    .await
}

#[cfg(not(unix))]
pub async fn run_daemon(config: Config) -> Result<(), ServiceError> {
    run_daemon_until_shutdown(config, std::future::pending()).await
}

fn spawn_publisher_bridge(
    ipc: IpcServer,
    sender: CommandSender,
    mut inventory: ManagedInventoryBridge,
    running: Arc<AtomicBool>,
    metrics: RuntimeMetrics,
) -> thread::JoinHandle<io::Result<IpcServer>> {
    thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        while running.load(Ordering::Acquire) {
            match ipc.serve_message_with_requests(
                &mut publishers,
                |message| dispatch_publisher(&sender, &mut inventory, message),
                |request| dispatch_rpc(&sender, request),
            ) {
                Ok(()) => {
                    metrics.record_ipc_reply_failures(ipc.take_recoverable_reply_failures());
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => return Err(error),
            }
        }
        Ok(ipc)
    })
}

fn dispatch_publisher(
    sender: &CommandSender,
    inventory: &mut ManagedInventoryBridge,
    message: crate::ipc::PublisherEnvelope,
) -> ReplyEnvelope {
    let request_id = message.request_id.clone();
    let (reply_sender, reply_receiver) = std_mpsc::channel();
    match sender.submit_publisher(Command::PublisherAwait {
        message: message.clone(),
        reply: reply_sender,
    }) {
        QueueResult::Accepted => match reply_receiver.recv_timeout(RPC_RESPONSE_DEADLINE) {
            Ok(PublisherHandling::Accepted) => ReplyEnvelope::accepted(
                request_id,
                json!({"inventory_requested": inventory.inventory_requested_for(&message)}),
            ),
            Ok(PublisherHandling::StaleSource) => ReplyEnvelope::rejected(
                request_id,
                "STALE_SOURCE",
                "publisher source is not active",
            ),
            Err(std_mpsc::RecvTimeoutError::Timeout | std_mpsc::RecvTimeoutError::Disconnected) => {
                ReplyEnvelope::rejected(
                    request_id,
                    "DAEMON_UNAVAILABLE",
                    "reconciler daemon did not complete the publisher message",
                )
            }
        },
        QueueResult::Dropped | QueueResult::QueueFull => {
            ReplyEnvelope::rejected(request_id, "QUEUE_FULL", "publisher command queue is full")
        }
    }
}

fn dispatch_rpc(sender: &CommandSender, request: RpcRequest) -> ReplyEnvelope {
    let request_id = request.request_id.clone();
    let (reply_sender, reply_receiver) = std_mpsc::channel();
    match sender.submit_request(Command::Rpc {
        request_id: request_id.clone(),
        operation: request.operation,
        reply: reply_sender,
    }) {
        QueueResult::Accepted => match reply_receiver.recv_timeout(RPC_RESPONSE_DEADLINE) {
            Ok(reply) => reply,
            Err(std_mpsc::RecvTimeoutError::Timeout | std_mpsc::RecvTimeoutError::Disconnected) => {
                ReplyEnvelope::rejected(
                    request_id,
                    "DAEMON_UNAVAILABLE",
                    "reconciler daemon did not complete the request",
                )
            }
        },
        QueueResult::QueueFull | QueueResult::Dropped => {
            ReplyEnvelope::rejected(request_id, "QUEUE_FULL", "request command queue is full")
        }
    }
}

fn finish_bridge(
    running: Arc<AtomicBool>,
    bridge: thread::JoinHandle<io::Result<IpcServer>>,
) -> Result<(), ServiceError> {
    running.store(false, Ordering::Release);
    let ipc = bridge
        .join()
        .map_err(|_| ServiceError::Bridge(io::Error::other("publisher bridge panicked")))?
        .map_err(ServiceError::Bridge)?;
    ipc.remove_socket().map_err(ServiceError::Listener)?;
    Ok(())
}

fn write_snapshot<W>(
    actor: &mut Actor,
    publisher: &mut SnapshotPublisher<W>,
    snapshot_path: &Path,
    now: Timestamp,
) -> Result<(), ServiceError>
where
    W: SnapshotWriter,
{
    let snapshot = actor.projection(now).map_err(ServiceError::Projection)?;
    let _ = publisher.publish(snapshot_path, &snapshot, now.monotonic_seconds);
    Ok(())
}

#[derive(Debug)]
pub enum ServiceError {
    Startup(std::io::Error),
    Actor(ActorError),
    Projection(ActorError),
    Store(StoreError),
    Listener(std::io::Error),
    Bridge(std::io::Error),
    Signal(std::io::Error),
    Task(tokio::task::JoinError),
}

impl From<ActorError> for ServiceError {
    fn from(error: ActorError) -> Self {
        Self::Actor(error)
    }
}

impl From<StoreError> for ServiceError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}
