//! A long-lived ACP connection to one agent process, for interactive sessions.
//! Requests are multiplexed by ID; `session/update` notifications and
//! `session/request_permission` requests arrive on a channel.
use crate::process_tree::ProcessTree;
use hmesh_adapters::acp::{self, Incoming};
use hmesh_adapters::{JsonlDecoder, framing::MAX_ACP_FRAME_BYTES};
use hmesh_core::{ErrorCode, MeshError, Result};
use serde_json::Value;
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::{mpsc, oneshot},
};

/// What the agent sends without being asked.
#[derive(Debug)]
pub enum AgentMessage {
    /// `session/update` params.
    Update(Value),
    /// `session/request_permission`: the JSON-RPC ID to answer and its params.
    Permission { id: Value, params: Value },
    /// The process closed its output.
    Exited,
    /// Queued behind everything received so far; answered by the consumer.
    Barrier {
        end_turn: bool,
        done: oneshot::Sender<()>,
    },
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>>>;

pub struct AcpConnection {
    writer: mpsc::UnboundedSender<Vec<u8>>,
    events: mpsc::UnboundedSender<AgentMessage>,
    pending: Pending,
    next_id: AtomicU64,
    alive: Arc<AtomicBool>,
    child: tokio::sync::Mutex<Child>,
    pid: u32,
    tree: Mutex<Option<ProcessTree>>,
    shutdown_proven: AtomicBool,
    /// The agent's `initialize` result.
    pub initialize: Value,
}

fn failure(message: impl Into<String>) -> MeshError {
    MeshError::new(ErrorCode::AgentUnavailable, message)
}
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);

impl AcpConnection {
    /// Spawn the agent, run `initialize`, and start routing its messages.
    pub async fn start(
        command: Command,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<AgentMessage>)> {
        Self::start_observed(command, |_| Ok(()), std::future::pending()).await
    }

    /// Report a spawned process before ACP traffic, and clear the observation
    /// if failed initialization leaves a confirmed stopped process tree.
    pub async fn start_observed(
        mut command: Command,
        observe: impl Fn(Option<u32>) -> Result<()>,
        stopped: impl std::future::Future<Output = ()>,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<AgentMessage>)> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        ProcessTree::configure(&mut command);
        let mut child = command
            .spawn()
            .map_err(|e| failure(format!("the agent failed to start: {e}")))?;
        let pid = child
            .id()
            .ok_or_else(|| failure("the agent has no process ID"))?;
        let mut tree = ProcessTree::attach(&child).ok();
        if let Err(error) = observe(Some(pid)) {
            if let Some(tree) = &mut tree
                && super::stop_tree(tree, &mut child).await
            {
                let _ = observe(None);
            }
            return Err(error);
        }
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| failure("missing agent stdin"))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| failure("missing agent stdout"))?;
        let (writer, mut outbound) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(line) = outbound.recv().await {
                if stdin.write_all(&line).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let (events, receiver) = mpsc::unbounded_channel();
        let own_events = events.clone();
        {
            let pending = pending.clone();
            let alive = alive.clone();
            let writer = writer.clone();
            tokio::spawn(async move {
                let mut decoder = JsonlDecoder::new(MAX_ACP_FRAME_BYTES);
                let mut buffer = vec![0u8; 16384];
                'read: loop {
                    let read = match stdout.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let Ok(frames) = decoder.push(&buffer[..read]) else {
                        break;
                    };
                    for frame in frames {
                        match acp::classify(&frame) {
                            Some(Incoming::Response { id, result }) => {
                                let waiter = pending.lock().ok().and_then(|mut p| p.remove(&id));
                                if let Some(waiter) = waiter {
                                    let _ = waiter.send(result);
                                }
                            }
                            Some(Incoming::Notification { method, params }) => {
                                if method == "session/update"
                                    && events.send(AgentMessage::Update(params)).is_err()
                                {
                                    break 'read;
                                }
                            }
                            Some(Incoming::Request { id, method, params }) => {
                                if method == "session/request_permission" {
                                    if events
                                        .send(AgentMessage::Permission { id, params })
                                        .is_err()
                                    {
                                        break 'read;
                                    }
                                } else {
                                    let mut line = acp::method_not_found(&id, &method)
                                        .to_string()
                                        .into_bytes();
                                    line.push(b'\n');
                                    let _ = writer.send(line);
                                }
                            }
                            None => {}
                        }
                    }
                }
                alive.store(false, Ordering::SeqCst);
                if let Ok(mut waiting) = pending.lock() {
                    for (_, waiter) in waiting.drain() {
                        let _ = waiter.send(Err("the agent process exited".into()));
                    }
                }
                let _ = events.send(AgentMessage::Exited);
            });
        }
        let mut connection = Self {
            writer,
            events: own_events,
            pending,
            next_id: AtomicU64::new(1),
            alive,
            child: tokio::sync::Mutex::new(child),
            pid,
            tree: Mutex::new(tree),
            shutdown_proven: AtomicBool::new(false),
            initialize: Value::Null,
        };
        let id = connection.next_id.fetch_add(1, Ordering::SeqCst);
        let result = tokio::select! {
            biased;
            () = stopped => Err(failure("agent initialization was cancelled")),
            value = connection.call(id, acp::initialize_request(id), SETUP_TIMEOUT) => value,
        };
        let initialize = match result {
            Ok(value) => value,
            Err(error) => {
                if connection.shutdown_confirmed().await {
                    let _ = observe(None);
                }
                return Err(error);
            }
        };
        if initialize.get("protocolVersion").and_then(Value::as_u64) != Some(acp::PROTOCOL_VERSION)
        {
            if connection.shutdown_confirmed().await {
                let _ = observe(None);
            }
            return Err(MeshError::new(
                ErrorCode::AdapterNotSupported,
                "the agent does not speak ACP protocol version 1",
            ));
        }
        connection.initialize = initialize;
        Ok((Arc::new(connection), receiver))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn refresh_owned_processes(&self) {
        if let Ok(tree) = self.tree.lock()
            && let Some(tree) = tree.as_ref()
        {
            let _ = tree.refresh();
        }
    }
    /// Wait until the consumer has handled every message received so far.
    /// Responses overtake the notifications queued before them, so call this
    /// after a request returns and before reading state its updates build.
    pub async fn barrier(&self) {
        self.drain_updates(false, Duration::from_secs(10)).await;
    }
    /// Like `barrier`, waiting up to `limit`.
    pub async fn barrier_within(&self, limit: Duration) {
        self.drain_updates(false, limit).await;
    }
    /// Finish recording the turn, including any partial text held for redaction.
    /// The answer comes after everything queued before it: a turn with many
    /// large tool results can take the consumer well over ten seconds on a
    /// slow disk, and giving up early loses the answer. It returns as soon as
    /// the queue is through.
    pub async fn finish_turn(&self) {
        self.drain_updates(true, Duration::from_secs(60)).await;
    }
    async fn drain_updates(&self, end_turn: bool, limit: Duration) {
        let (done, wait) = oneshot::channel();
        if self
            .events
            .send(AgentMessage::Barrier { end_turn, done })
            .is_ok()
        {
            let _ = tokio::time::timeout(limit, wait).await;
        }
    }
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
    fn send(&self, frame: &Value) -> Result<()> {
        let mut line = frame.to_string().into_bytes();
        line.push(b'\n');
        self.writer
            .send(line)
            .map_err(|_| failure("the agent process is not running"))
    }
    fn queue(
        &self,
        id: u64,
        frame: &Value,
    ) -> Result<oneshot::Receiver<std::result::Result<Value, String>>> {
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| failure("connection state poisoned"))?
            .insert(id, sender);
        if let Err(error) = self.send(frame) {
            if let Ok(mut pending) = self.pending.lock() {
                pending.remove(&id);
            }
            return Err(error);
        }
        Ok(receiver)
    }
    async fn call(&self, id: u64, frame: Value, timeout: Duration) -> Result<Value> {
        let receiver = self.queue(id, &frame)?;
        let method = frame["method"].as_str().unwrap_or("a request");
        match tokio::time::timeout(timeout, response(receiver, method)).await {
            Ok(answer) => answer,
            Err(_) => {
                if let Ok(mut pending) = self.pending.lock() {
                    pending.remove(&id);
                }
                Err(failure(format!(
                    "the agent did not answer {method} within {} s",
                    timeout.as_secs()
                )))
            }
        }
    }
    fn id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }
    /// Create a session; returns its ID and the `session/new` result (which
    /// may list `configOptions`).
    pub async fn new_session(
        &self,
        cwd: &std::path::Path,
        mcp: &[Value],
    ) -> Result<(String, Value)> {
        let id = self.id();
        let result = self
            .call(id, acp::new_session_request(id, cwd, mcp), SETUP_TIMEOUT)
            .await?;
        let session = result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| failure("the agent created a session without an ID"))?;
        Ok((session, result))
    }
    /// One page of the agent's own sessions (`session/list`): the result
    /// holds `sessions` and, when more follow, `nextCursor`.
    pub async fn list_sessions(
        &self,
        cwd: Option<&std::path::Path>,
        cursor: Option<&str>,
    ) -> Result<Value> {
        let id = self.id();
        self.call(
            id,
            acp::list_sessions_request(id, cwd, cursor),
            SETUP_TIMEOUT,
        )
        .await
    }
    /// Restore the same session using the method advertised during initialization.
    pub async fn restore_session(
        &self,
        method: acp::SessionRestore,
        session: &str,
        cwd: &std::path::Path,
        mcp: &[Value],
    ) -> Result<Value> {
        let id = self.id();
        self.call(id, method.request(id, session, cwd, mcp), SETUP_TIMEOUT)
            .await
    }
    /// Change one session setting; returns the agent's full `configOptions`.
    pub async fn set_config_option(
        &self,
        session: &str,
        config_id: &str,
        value: &Value,
    ) -> Result<Value> {
        let id = self.id();
        let result = self
            .call(
                id,
                acp::set_config_option_request(id, session, config_id, value),
                SETUP_TIMEOUT,
            )
            .await?;
        Ok(result.get("configOptions").cloned().unwrap_or(Value::Null))
    }
    /// Send a prompt and wait for the turn to end.
    pub async fn prompt(&self, session: &str, text: &str) -> Result<Value> {
        self.queue_prompt(session, text)?.await
    }

    /// Queue the prompt immediately, before returning the future for its response.
    pub fn queue_prompt(
        &self,
        session: &str,
        text: &str,
    ) -> Result<impl Future<Output = Result<Value>> + use<>> {
        let id = self.id();
        Ok(response(
            self.queue(id, &acp::prompt_request(id, session, text))?,
            "session/prompt",
        ))
    }
    pub fn cancel(&self, session: &str) -> Result<()> {
        self.send(&acp::cancel_notification(session))
    }
    pub fn respond(&self, id: &Value, result: Value) -> Result<()> {
        self.send(&acp::result_response(id, result))
    }
    /// Stop the agent and everything it started.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_confirmed().await;
    }

    /// Like shutdown, but report success only after the tracked tree is gone.
    pub async fn shutdown_confirmed(&self) -> bool {
        let mut child = self.child.lock().await;
        if self.shutdown_proven.load(Ordering::SeqCst) {
            return true;
        }
        let mut tree = self.tree.lock().ok().and_then(|mut tree| tree.take());
        let stopped = if let Some(tree) = &mut tree {
            super::stop_tree(tree, &mut child).await
        } else {
            false
        };
        if !stopped {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
            if let Ok(mut kept) = self.tree.lock() {
                *kept = tree;
            }
        } else {
            self.shutdown_proven.store(true, Ordering::SeqCst);
        }
        self.alive.store(false, Ordering::SeqCst);
        stopped
    }
}

async fn response(
    receiver: oneshot::Receiver<std::result::Result<Value, String>>,
    method: &str,
) -> Result<Value> {
    receiver
        .await
        .map_err(|_| failure("the agent process exited"))?
        .map_err(|message| failure(format!("the agent rejected {method}: {message}")))
}
