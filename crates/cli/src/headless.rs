use std::collections::BTreeMap;
use std::future::Future;
use std::io::{ErrorKind, Write};

use futures::StreamExt as _;

use crate::cli::{Commands, ConfigCommands};
use crate::error::{Error, Result};
use crate::output::{
    CommandOutcome, ConfigProfileDto, ConfigsListDto, LogHistoryDto, LogRecordDto, SessionDto,
    SessionStatsDto, SessionsListDto, StatsReportDto, StatusSnapshot as StatusSnapshotDto,
};
use crate::update::UpdateOptions;
use operettui_core::domain::{
    ConfigId, ImportConfigRequest, LogEntry, SelectionIdentity, SessionAction, SessionId,
    SessionStatusKind,
};
use operettui_core::error::Error as CoreError;
use operettui_core::service::{StatusSnapshot, Target, VpnService};

const DEFAULT_LOG_HISTORY_LINES: usize = 100;

/// Termination signal that cancelled a live `logs --follow` session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelSignal {
    SigInt,
    SigTerm,
}

/// Normal termination reason returned by [`execute_logs_follow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowExit {
    CleanEof,
    BrokenPipe,
    Cancelled(CancelSignal),
}

/// Parameters for streaming live logs through [`execute_logs_follow`].
#[derive(Debug, Clone)]
pub struct LogsFollowRequest {
    pub target: Option<String>,
    pub id: Option<String>,
    pub selection: Option<String>,
    pub lines: Option<usize>,
    pub log_level: u8,
    pub json: bool,
}

enum ResolvedTarget<Id> {
    Id(Id),
    AliasOrId(String),
}

impl<Id> ResolvedTarget<Id> {
    fn as_target(&self) -> Target<'_, Id> {
        match self {
            Self::Id(id) => Target::Id(id),
            Self::AliasOrId(raw) => Target::AliasOrId(raw),
        }
    }
}

fn resolve_action_target<Id: From<String>>(
    vpn: &VpnService,
    target: Option<&str>,
    id: Option<&str>,
    selection: Option<&str>,
) -> Result<ResolvedTarget<Id>> {
    match (target, id, selection) {
        (_, Some(raw_id), Some(raw_selection)) => {
            if raw_selection.trim().is_empty() {
                return Err(Error::InvalidInput(
                    "selection identity must not be empty".to_string(),
                ));
            }
            if raw_id.trim().is_empty() {
                return Err(Error::InvalidInput(
                    "target ID must not be empty".to_string(),
                ));
            }
            vpn.verify_selection(&SelectionIdentity::new(raw_selection))?;
            Ok(ResolvedTarget::Id(Id::from(raw_id.to_string())))
        }
        (_, Some(_), None) => Err(Error::InvalidInput("--id requires --selection".to_string())),
        (_, None, Some(_)) => Err(Error::InvalidInput("--selection requires --id".to_string())),
        (Some(raw_target), None, None) => Ok(ResolvedTarget::AliasOrId(raw_target.to_string())),
        (None, None, None) => Err(Error::InvalidInput(
            "target or --selection/--id is required".to_string(),
        )),
    }
}

/// Executes a headless CLI subcommand and formats the output string.
pub async fn execute_subcommand(vpn: &VpnService, command: Commands) -> Result<String> {
    match command {
        Commands::Status { json, no_stats } => {
            let snapshot = vpn.status(!no_stats).await?;
            if json {
                serialize_json(&StatusSnapshotDto::from(&snapshot))
            } else {
                Ok(format_status_text(&snapshot))
            }
        }
        Commands::Configs { json } => execute_list_configs(vpn, json).await,
        Commands::Sessions { json } => execute_list_sessions(vpn, json).await,
        Commands::Stats {
            target,
            id,
            selection,
            json,
        } => {
            execute_stats(
                vpn,
                target.as_deref(),
                id.as_deref(),
                selection.as_deref(),
                json,
            )
            .await
        }
        Commands::Logs {
            target,
            id,
            selection,
            follow,
            lines,
            json,
        } => {
            if follow {
                return Err(Error::InvalidInput(
                    "live log streaming must be executed through execute_logs_follow".to_string(),
                ));
            }
            let resolved: ResolvedTarget<SessionId> =
                resolve_action_target(vpn, target.as_deref(), id.as_deref(), selection.as_deref())?;
            let (session_id, entries) = vpn
                .log_history_for(
                    resolved.as_target(),
                    lines.unwrap_or(DEFAULT_LOG_HISTORY_LINES),
                )
                .await?;
            if json {
                let backend = vpn.backend_name();
                let sel = vpn.selection_identity().as_str().to_string();
                let session = session_id.as_str().to_string();
                let dto = LogHistoryDto {
                    backend: backend.to_string(),
                    selection_identity: sel.clone(),
                    session: session.clone(),
                    entries: entries
                        .iter()
                        .map(|entry| {
                            LogRecordDto::log(backend, sel.as_str(), session.as_str(), entry)
                        })
                        .collect(),
                };
                serialize_json(&dto)
            } else {
                Ok(entries
                    .into_iter()
                    .map(|entry| entry.raw)
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
        }
        Commands::Connect {
            target,
            id,
            selection,
            json,
        } => {
            let resolved: ResolvedTarget<ConfigId> =
                resolve_action_target(vpn, target.as_deref(), id.as_deref(), selection.as_deref())?;
            let (config_id, outcome) = vpn.start_session(resolved.as_target()).await?;
            let message = outcome.message;
            format_outcome("connect", config_id.as_str().to_string(), message, json)
        }
        Commands::Disconnect {
            target,
            id,
            selection,
            json,
        } => {
            run_manage_subcommand(
                vpn,
                target.as_deref(),
                id.as_deref(),
                selection.as_deref(),
                SessionAction::Disconnect,
                json,
            )
            .await
        }
        Commands::Pause {
            target,
            id,
            selection,
            json,
        } => {
            run_manage_subcommand(
                vpn,
                target.as_deref(),
                id.as_deref(),
                selection.as_deref(),
                SessionAction::Pause,
                json,
            )
            .await
        }
        Commands::Resume {
            target,
            id,
            selection,
            json,
        } => {
            run_manage_subcommand(
                vpn,
                target.as_deref(),
                id.as_deref(),
                selection.as_deref(),
                SessionAction::Resume,
                json,
            )
            .await
        }
        Commands::Restart {
            target,
            id,
            selection,
            json,
        } => {
            run_manage_subcommand(
                vpn,
                target.as_deref(),
                id.as_deref(),
                selection.as_deref(),
                SessionAction::Restart,
                json,
            )
            .await
        }
        Commands::Backend { .. } => Err(Error::InvalidInput(
            "backend commands must be executed through the CLI entrypoint".to_string(),
        )),
        Commands::Config { command } => execute_config_subcommand(vpn, command).await,
        Commands::Update {
            check,
            repo,
            git_ref,
            force,
            with_omarchy,
            git_bin,
            json,
        } => {
            crate::update::execute_update(UpdateOptions {
                check_only: check,
                repo,
                git_ref,
                force,
                with_omarchy,
                git_bin,
                json,
            })
            .await
        }
    }
}

/// Atomic POSIX pipe write limit (including trailing `\n`).
#[cfg(unix)]
#[cfg(any(target_os = "linux", target_os = "android"))]
pub const ATOMIC_PIPE_RECORD_BYTES: usize = 4096;
/// Atomic POSIX pipe write limit (including trailing `\n`).
#[cfg(unix)]
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub const ATOMIC_PIPE_RECORD_BYTES: usize = 512;

/// Output sink for streaming `logs --follow` records with cancellable writes
/// and independent hangup detection.
pub trait LogOutputSink {
    /// Maximum byte length (including trailing `\n`) of a single emitted record
    /// so Unix pipe writes remain atomic (`<= PIPE_BUF`). `None` means unbounded.
    fn max_record_bytes(&self) -> Option<usize> {
        None
    }

    /// Writes a single formatted line and returns `Ok(false)` on broken pipe.
    fn write_line(&mut self, line: &str) -> impl Future<Output = Result<bool>>;

    /// Resolves when the consumer end has closed, even if no records are emitted.
    fn closed(&mut self) -> impl Future<Output = ()>;
}

/// Synchronous [`LogOutputSink`] adapter for buffers, files, and non-pipe streams.
pub struct SyncLogSink<W>(pub W);

impl<W: Write> LogOutputSink for SyncLogSink<W> {
    fn write_line(&mut self, line: &str) -> impl Future<Output = Result<bool>> {
        std::future::ready(
            match writeln!(self.0, "{line}").and_then(|()| self.0.flush()) {
                Ok(()) => Ok(true),
                Err(err) if err.kind() == ErrorKind::BrokenPipe => Ok(false),
                Err(err) => Err(Error::Io(err)),
            },
        )
    }

    fn closed(&mut self) -> impl Future<Output = ()> {
        std::future::pending()
    }
}

struct WriteRequest {
    payload: Vec<u8>,
    reply: tokio::sync::oneshot::Sender<std::io::Result<bool>>,
}

fn write_payload_all<W: Write>(
    writer: &mut W,
    payload: &[u8],
    reply: &tokio::sync::oneshot::Sender<std::io::Result<bool>>,
) -> std::io::Result<bool> {
    let mut written = 0;
    while written < payload.len() {
        match writer.write(&payload[written..]) {
            Ok(0) => return Err(std::io::Error::from(ErrorKind::WriteZero)),
            Ok(n) => written += n,
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) if err.kind() == ErrorKind::BrokenPipe => return Ok(false),
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                if reply.is_closed() {
                    return Ok(false);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(err) => return Err(err),
        }
    }
    loop {
        match writer.flush() {
            Ok(()) => return Ok(true),
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) if err.kind() == ErrorKind::BrokenPipe => return Ok(false),
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                if reply.is_closed() {
                    return Ok(false);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(err) => return Err(err),
        }
    }
}

/// Cancellable [`LogOutputSink`] backed by a dedicated OS writer thread.
///
/// Using a standalone OS thread (rather than `spawn_blocking`) ensures that a
/// writer stalled on a full pipe or flow-controlled terminal never blocks Tokio
/// runtime shutdown or process exit on `SIGTERM`/`SIGINT`.
pub struct BackgroundLogWriter {
    tx: std::sync::mpsc::Sender<WriteRequest>,
}

impl BackgroundLogWriter {
    /// Spawns a dedicated writer thread owning `writer`.
    pub fn spawn<W: Write + Send + 'static>(mut writer: W) -> std::io::Result<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<WriteRequest>();
        std::thread::Builder::new()
            .name("operettui-log-writer".into())
            .spawn(move || {
                while let Ok(req) = rx.recv() {
                    let result = write_payload_all(&mut writer, &req.payload, &req.reply);
                    let keep_going = matches!(result, Ok(true));
                    let _ = req.reply.send(result);
                    if !keep_going {
                        break;
                    }
                }
            })?;
        Ok(Self { tx })
    }
}

impl LogOutputSink for BackgroundLogWriter {
    async fn write_line(&mut self, line: &str) -> Result<bool> {
        let mut payload = Vec::with_capacity(line.len() + 1);
        payload.extend_from_slice(line.as_bytes());
        payload.push(b'\n');
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        if self
            .tx
            .send(WriteRequest {
                payload,
                reply: reply_tx,
            })
            .is_err()
        {
            return Ok(false);
        }
        match reply_rx.await {
            Ok(Ok(keep_going)) => Ok(keep_going),
            Ok(Err(err)) => Err(Error::Io(err)),
            Err(_) => Ok(false),
        }
    }

    fn closed(&mut self) -> impl Future<Output = ()> {
        std::future::pending()
    }
}

#[cfg(unix)]
struct PipeHangupWatcher {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    waker: std::sync::Arc<mio::Waker>,
    join: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl Drop for PipeHangupWatcher {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = self.waker.wake();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(unix)]
fn spawn_pipe_hangup_watcher(
    pipe_fd: std::os::unix::io::OwnedFd,
) -> std::io::Result<(PipeHangupWatcher, tokio::sync::watch::Receiver<bool>)> {
    use std::os::unix::io::AsRawFd as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    const PIPE_TOKEN: mio::Token = mio::Token(0);
    const WAKE_TOKEN: mio::Token = mio::Token(1);

    let mut poll = mio::Poll::new()?;
    let waker = Arc::new(mio::Waker::new(poll.registry(), WAKE_TOKEN)?);
    let waker_keepalive = Arc::clone(&waker);
    let raw_fd = pipe_fd.as_raw_fd();
    poll.registry().register(
        &mut mio::unix::SourceFd(&raw_fd),
        PIPE_TOKEN,
        mio::Interest::WRITABLE,
    )?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let (closed_tx, closed_rx) = tokio::sync::watch::channel(false);

    let join = std::thread::Builder::new()
        .name("operettui-pipe-hangup".into())
        .spawn(move || {
            let mut events = mio::Events::with_capacity(8);
            loop {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                match poll.poll(&mut events, None) {
                    Ok(()) => {
                        if stop_flag.load(Ordering::Acquire) {
                            break;
                        }
                        let mut should_break = false;
                        for event in &events {
                            match event.token() {
                                WAKE_TOKEN => {
                                    should_break = true;
                                    break;
                                }
                                PIPE_TOKEN if event.is_write_closed() || event.is_error() => {
                                    let _ = closed_tx.send(true);
                                    should_break = true;
                                    break;
                                }
                                _ => {}
                            }
                        }
                        if should_break {
                            break;
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::Interrupted => {}
                    Err(_) => {
                        let _ = closed_tx.send(true);
                        break;
                    }
                }
            }
            let _ = poll
                .registry()
                .deregister(&mut mio::unix::SourceFd(&raw_fd));
            drop(poll);
            drop(waker_keepalive);
            drop(pipe_fd);
        })?;

    Ok((
        PipeHangupWatcher {
            stop,
            waker,
            join: Some(join),
        },
        closed_rx,
    ))
}

/// Unix pipe sink supporting atomic `PIPE_BUF` records, cancellable writes,
/// and quiet-pipe hangup detection without mutating `O_NONBLOCK`.
#[cfg(unix)]
pub struct UnixPipeSink {
    writer: BackgroundLogWriter,
    max_record_bytes: usize,
    hangup_watcher: Option<PipeHangupWatcher>,
    closed_rx: tokio::sync::watch::Receiver<bool>,
}

#[cfg(unix)]
impl UnixPipeSink {
    /// Wraps an owned Unix pipe file descriptor without changing its `O_NONBLOCK` flag.
    pub fn from_owned_fd(fd: std::os::unix::io::OwnedFd) -> std::io::Result<Self> {
        let st = rustix::fs::fstat(&fd)?;
        if rustix::fs::FileType::from_raw_mode(st.st_mode) != rustix::fs::FileType::Fifo {
            return Err(std::io::Error::from(ErrorKind::InvalidInput));
        }
        let watch_fd = fd.try_clone()?;
        let (hangup_watcher, closed_rx) = spawn_pipe_hangup_watcher(watch_fd)?;
        let writer = BackgroundLogWriter::spawn(std::fs::File::from(fd))?;
        Ok(Self {
            writer,
            max_record_bytes: ATOMIC_PIPE_RECORD_BYTES,
            hangup_watcher: Some(hangup_watcher),
            closed_rx,
        })
    }
}

#[cfg(unix)]
impl Drop for UnixPipeSink {
    fn drop(&mut self) {
        self.hangup_watcher.take();
    }
}

#[cfg(unix)]
impl LogOutputSink for UnixPipeSink {
    fn max_record_bytes(&self) -> Option<usize> {
        Some(self.max_record_bytes)
    }

    async fn write_line(&mut self, line: &str) -> Result<bool> {
        self.writer.write_line(line).await
    }

    async fn closed(&mut self) {
        let _ = self.closed_rx.wait_for(|&closed| closed).await;
    }
}

/// Process stdout sink that uses atomic pipe writes on Unix FIFOs and a
/// dedicated background writer thread for terminals, files, and Windows stdout.
pub enum StdoutLogSink {
    #[cfg(unix)]
    Pipe(UnixPipeSink),
    Background(BackgroundLogWriter),
    Sync(SyncLogSink<std::io::Stdout>),
}

impl StdoutLogSink {
    /// Selects a pipe sink for Unix FIFOs, a background OS writer thread for
    /// terminals/files/other descriptors, or synchronous stdout as a last resort.
    #[must_use]
    pub fn from_stdout() -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsFd as _;
            if let Ok(fd) = std::io::stdout().as_fd().try_clone_to_owned() {
                let is_fifo = rustix::fs::fstat(&fd).is_ok_and(|st| {
                    rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::Fifo
                });
                if is_fifo {
                    if let Ok(pipe) = UnixPipeSink::from_owned_fd(fd) {
                        return Self::Pipe(pipe);
                    }
                } else if let Ok(writer) = BackgroundLogWriter::spawn(std::fs::File::from(fd)) {
                    return Self::Background(writer);
                }
            }
        }
        if let Ok(writer) = BackgroundLogWriter::spawn(std::io::stdout()) {
            return Self::Background(writer);
        }
        Self::Sync(SyncLogSink(std::io::stdout()))
    }
}

impl LogOutputSink for StdoutLogSink {
    fn max_record_bytes(&self) -> Option<usize> {
        match self {
            #[cfg(unix)]
            Self::Pipe(pipe) => pipe.max_record_bytes(),
            Self::Background(writer) => writer.max_record_bytes(),
            Self::Sync(sync) => sync.max_record_bytes(),
        }
    }

    async fn write_line(&mut self, line: &str) -> Result<bool> {
        match self {
            #[cfg(unix)]
            Self::Pipe(pipe) => pipe.write_line(line).await,
            Self::Background(writer) => writer.write_line(line).await,
            Self::Sync(sync) => sync.write_line(line).await,
        }
    }

    async fn closed(&mut self) {
        match self {
            #[cfg(unix)]
            Self::Pipe(pipe) => pipe.closed().await,
            Self::Background(writer) => writer.closed().await,
            Self::Sync(sync) => sync.closed().await,
        }
    }
}

/// Streams live logs (and optional history prefix) as NDJSON or raw lines until EOF,
/// broken pipe, error, or cancellation.
pub async fn execute_logs_follow<S, C>(
    vpn: &VpnService,
    req: LogsFollowRequest,
    sink: &mut S,
    cancel: C,
) -> Result<FollowExit>
where
    S: LogOutputSink,
    C: Future<Output = CancelSignal>,
{
    let resolved: ResolvedTarget<SessionId> = resolve_action_target(
        vpn,
        req.target.as_deref(),
        req.id.as_deref(),
        req.selection.as_deref(),
    )?;

    let caps = vpn.capabilities();
    if req.lines.is_some() && !caps.log_history {
        return Err(Error::Core(CoreError::UnsupportedOperation {
            operation: "log-history".to_string(),
        }));
    }
    if !caps.live_logs {
        return Err(Error::Core(CoreError::UnsupportedOperation {
            operation: "logs".to_string(),
        }));
    }

    let backend = vpn.backend_name();
    let sel = vpn.selection_identity().as_str().to_string();

    tokio::pin!(cancel);

    let (session_id, mut stream) = if let Some(lines) = req.lines {
        let (resolved_id, entries) = tokio::select! {
            biased;
            sig = &mut cancel => return Ok(FollowExit::Cancelled(sig)),
            () = sink.closed() => return Ok(FollowExit::BrokenPipe),
            res = vpn.log_history_for(resolved.as_target(), lines) => res?,
        };
        for entry in &entries {
            for line in format_log_records(
                backend,
                &sel,
                resolved_id.as_str(),
                entry,
                req.json,
                sink.max_record_bytes(),
            )? {
                let keep_going = tokio::select! {
                    biased;
                    sig = &mut cancel => return Ok(FollowExit::Cancelled(sig)),
                    res = sink.write_line(&line) => res?,
                };
                if !keep_going {
                    return Ok(FollowExit::BrokenPipe);
                }
            }
        }
        let live = tokio::select! {
            biased;
            sig = &mut cancel => return Ok(FollowExit::Cancelled(sig)),
            () = sink.closed() => return Ok(FollowExit::BrokenPipe),
            res = vpn.stream_logs(&resolved_id, req.log_level) => res?,
        };
        (resolved_id, live)
    } else {
        tokio::select! {
            biased;
            sig = &mut cancel => return Ok(FollowExit::Cancelled(sig)),
            () = sink.closed() => return Ok(FollowExit::BrokenPipe),
            res = vpn.stream_logs_for(resolved.as_target(), req.log_level) => res?,
        }
    };

    loop {
        let maybe_item = tokio::select! {
            biased;
            sig = &mut cancel => {
                stream.shutdown().await;
                return Ok(FollowExit::Cancelled(sig));
            }
            () = sink.closed() => {
                stream.shutdown().await;
                return Ok(FollowExit::BrokenPipe);
            }
            item = stream.next() => item,
        };

        match maybe_item {
            Some(Ok(entry)) => {
                let records = format_log_records(
                    backend,
                    &sel,
                    session_id.as_str(),
                    &entry,
                    req.json,
                    sink.max_record_bytes(),
                )?;
                for line in records {
                    let write_res = tokio::select! {
                        biased;
                        sig = &mut cancel => {
                            stream.shutdown().await;
                            return Ok(FollowExit::Cancelled(sig));
                        }
                        res = sink.write_line(&line) => res,
                    };
                    match write_res {
                        Ok(true) => {}
                        Ok(false) => {
                            stream.shutdown().await;
                            return Ok(FollowExit::BrokenPipe);
                        }
                        Err(err) => {
                            stream.shutdown().await;
                            return Err(err);
                        }
                    }
                }
            }
            Some(Err(err)) => {
                stream.shutdown().await;
                return Err(Error::Core(err));
            }
            None => {
                stream.shutdown().await;
                return Ok(FollowExit::CleanEof);
            }
        }
    }
}

fn json_escaped_char_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        c if (c as u32) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

fn format_log_records(
    backend: &str,
    selection_identity: &str,
    session_id: &str,
    entry: &LogEntry,
    json: bool,
    max_record_bytes: Option<usize>,
) -> Result<Vec<String>> {
    let single = if json {
        serialize_json(&LogRecordDto::log(
            backend,
            selection_identity,
            session_id,
            entry,
        ))?
    } else {
        entry.raw.clone()
    };

    let Some(max_bytes) = max_record_bytes else {
        return Ok(vec![single]);
    };
    if single.len() < max_bytes {
        return Ok(vec![single]);
    }

    if json {
        let empty_entry = LogEntry {
            raw: String::new(),
            level: entry.level,
        };
        let mut empty_record =
            LogRecordDto::log(backend, selection_identity, session_id, &empty_entry);
        empty_record.fragment = Some("middle".to_string());
        let empty_len = serialize_json(&empty_record)?.len() + 1;
        if empty_len > max_bytes {
            return Err(Error::OutputSerialization {
                context: "logs NDJSON".to_string(),
                message: format!(
                    "log record metadata exceeds atomic pipe limit ({max_bytes} bytes)"
                ),
            });
        }
        let budget = max_bytes - empty_len;
        let mut records = Vec::new();
        let mut chunk_start = 0;
        let mut chunk_escaped_len = 0;
        for (idx, ch) in entry.raw.char_indices() {
            let escaped_len = json_escaped_char_len(ch);
            if escaped_len > budget {
                return Err(Error::OutputSerialization {
                    context: "logs NDJSON".to_string(),
                    message: format!(
                        "log character exceeds remaining atomic pipe budget ({budget} bytes)"
                    ),
                });
            }
            if chunk_escaped_len + escaped_len > budget && idx > chunk_start {
                let chunk_entry = LogEntry {
                    raw: entry.raw[chunk_start..idx].to_string(),
                    level: entry.level,
                };
                let mut record =
                    LogRecordDto::log(backend, selection_identity, session_id, &chunk_entry);
                record.fragment = Some(
                    if records.is_empty() {
                        "first"
                    } else {
                        "middle"
                    }
                    .to_string(),
                );
                let rec = serialize_json(&record)?;
                if rec.len() + 1 > max_bytes {
                    return Err(Error::OutputSerialization {
                        context: "logs NDJSON".to_string(),
                        message: format!(
                            "split log record exceeds atomic pipe limit ({max_bytes} bytes)"
                        ),
                    });
                }
                records.push(rec);
                chunk_start = idx;
                chunk_escaped_len = 0;
            }
            chunk_escaped_len += escaped_len;
        }
        let chunk_entry = LogEntry {
            raw: entry.raw[chunk_start..].to_string(),
            level: entry.level,
        };
        let mut record = LogRecordDto::log(backend, selection_identity, session_id, &chunk_entry);
        record.fragment = Some("last".to_string());
        let rec = serialize_json(&record)?;
        if rec.len() + 1 > max_bytes {
            return Err(Error::OutputSerialization {
                context: "logs NDJSON".to_string(),
                message: format!("split log record exceeds atomic pipe limit ({max_bytes} bytes)"),
            });
        }
        records.push(rec);
        Ok(records)
    } else {
        if max_bytes < 5 {
            return Err(Error::OutputSerialization {
                context: "logs plain".to_string(),
                message: format!("atomic pipe limit ({max_bytes} bytes) is too small"),
            });
        }
        let budget = max_bytes - 1;
        let mut records = Vec::new();
        let mut chunk_start = 0;
        let mut chunk_len = 0;
        for (idx, ch) in entry.raw.char_indices() {
            let ch_len = ch.len_utf8();
            if chunk_len + ch_len > budget && idx > chunk_start {
                records.push(entry.raw[chunk_start..idx].to_string());
                chunk_start = idx;
                chunk_len = 0;
            }
            chunk_len += ch_len;
        }
        records.push(entry.raw[chunk_start..].to_string());
        Ok(records)
    }
}

async fn execute_list_configs(vpn: &VpnService, json: bool) -> Result<String> {
    let configs = vpn.list_configs().await?;
    if json {
        let dto = ConfigsListDto {
            backend: vpn.backend_name().to_string(),
            selection_identity: vpn.selection_identity().as_str().to_string(),
            configs: configs.iter().map(ConfigProfileDto::from).collect(),
        };
        serialize_json(&dto)
    } else if configs.is_empty() {
        Ok("No configuration profiles found.".to_string())
    } else {
        let mut lines = Vec::with_capacity(configs.len());
        for cfg in &configs {
            let last_used = cfg.last_used.as_deref().unwrap_or("(never)");
            lines.push(format!(
                "{}  [last used: {last_used}]  ({})",
                cfg.name, cfg.id
            ));
        }
        Ok(lines.join("\n"))
    }
}

async fn execute_list_sessions(vpn: &VpnService, json: bool) -> Result<String> {
    let sessions = vpn.list_sessions().await?;
    let connected_count = sessions
        .iter()
        .filter(|s| s.status_kind == SessionStatusKind::Connected)
        .count();
    let paused_count = sessions
        .iter()
        .filter(|s| s.status_kind == SessionStatusKind::Paused)
        .count();
    if json {
        let dto = SessionsListDto {
            backend: vpn.backend_name().to_string(),
            selection_identity: vpn.selection_identity().as_str().to_string(),
            connected_count,
            paused_count,
            sessions: sessions.iter().map(SessionDto::from).collect(),
        };
        serialize_json(&dto)
    } else if sessions.is_empty() {
        Ok("No active sessions.".to_string())
    } else {
        let mut lines = Vec::with_capacity(sessions.len());
        for session in &sessions {
            let dev = session.device.as_deref().unwrap_or("-");
            let endpoint = session.connected_to.as_deref().unwrap_or("-");
            lines.push(format!(
                "{} [{}] ({dev}) {endpoint} :: {}",
                session.config_name,
                session.status_kind.label(),
                session.status
            ));
        }
        Ok(lines.join("\n"))
    }
}

async fn execute_stats(
    vpn: &VpnService,
    target: Option<&str>,
    id: Option<&str>,
    selection: Option<&str>,
    json: bool,
) -> Result<String> {
    let (stats, errors) = if target.is_some() || id.is_some() {
        let resolved: ResolvedTarget<SessionId> =
            resolve_action_target(vpn, target, id, selection)?;
        let (session_id, value) = vpn.session_stats_for(resolved.as_target()).await?;
        let mut stats = BTreeMap::new();
        stats.insert(session_id.to_string(), SessionStatsDto::from(&value));
        (stats, BTreeMap::new())
    } else {
        if let Some(raw_selection) = selection {
            if raw_selection.trim().is_empty() {
                return Err(Error::InvalidInput(
                    "selection identity must not be empty".to_string(),
                ));
            }
            vpn.verify_selection(&SelectionIdentity::new(raw_selection))?;
        }
        let report = vpn.all_session_stats().await?;
        let mut stats = BTreeMap::new();
        let mut errors = BTreeMap::new();
        for (session_id, result) in report {
            match result {
                Ok(value) => {
                    stats.insert(session_id.to_string(), SessionStatsDto::from(&value));
                }
                Err(err) => {
                    errors.insert(session_id.to_string(), err.to_string());
                }
            }
        }
        (stats, errors)
    };

    if json {
        let dto = StatsReportDto {
            backend: vpn.backend_name().to_string(),
            selection_identity: vpn.selection_identity().as_str().to_string(),
            stats,
            errors,
        };
        serialize_json(&dto)
    } else if stats.is_empty() && errors.is_empty() {
        Ok("No active sessions.".to_string())
    } else {
        let mut lines = Vec::new();
        for (session_id, entry) in &stats {
            lines.push(format!(
                "{session_id}: in={}B out={}B tun_in={}B tun_out={}B reconnects={}",
                entry.bytes_in,
                entry.bytes_out,
                entry.tun_bytes_in,
                entry.tun_bytes_out,
                entry.n_reconnect
            ));
        }
        for (session_id, err) in &errors {
            lines.push(format!("{session_id}: error: {err}"));
        }
        Ok(lines.join("\n"))
    }
}

async fn execute_config_subcommand(vpn: &VpnService, command: ConfigCommands) -> Result<String> {
    match command {
        ConfigCommands::List { json } => execute_list_configs(vpn, json).await,
        ConfigCommands::Import {
            file,
            name,
            ephemeral,
            tags,
            selection,
            json,
        } => {
            if let Some(raw_selection) = selection.as_deref() {
                if raw_selection.trim().is_empty() {
                    return Err(Error::InvalidInput(
                        "selection identity must not be empty".to_string(),
                    ));
                }
                vpn.verify_selection(&SelectionIdentity::new(raw_selection))?;
            }
            let req = ImportConfigRequest {
                file_path: file,
                name,
                persistent: !ephemeral,
                tags,
            };
            let imported = vpn.import_config(&req).await?;
            format_outcome(
                "config-import",
                imported.id.as_str().to_string(),
                format!("Imported configuration `{}`", imported.name),
                json,
            )
        }
        ConfigCommands::Remove {
            target,
            id,
            selection,
            json,
        } => {
            let resolved: ResolvedTarget<ConfigId> =
                resolve_action_target(vpn, target.as_deref(), id.as_deref(), selection.as_deref())?;
            let (config_id, outcome) = vpn.remove_config(resolved.as_target()).await?;
            let message = outcome.message;
            format_outcome(
                "config-remove",
                config_id.as_str().to_string(),
                message,
                json,
            )
        }
        ConfigCommands::Rename {
            target,
            new_name,
            id,
            selection,
            new_name_flag,
            json,
        } => {
            let resolved: ResolvedTarget<ConfigId> =
                resolve_action_target(vpn, target.as_deref(), id.as_deref(), selection.as_deref())?;
            let effective_name = new_name
                .or(new_name_flag)
                .ok_or_else(|| Error::InvalidInput("new profile name is required".to_string()))?;
            let (config_id, outcome) = vpn
                .rename_config(resolved.as_target(), &effective_name)
                .await?;
            let message = outcome.message;
            format_outcome(
                "config-rename",
                config_id.as_str().to_string(),
                message,
                json,
            )
        }
    }
}

async fn run_manage_subcommand(
    vpn: &VpnService,
    target: Option<&str>,
    id: Option<&str>,
    selection: Option<&str>,
    action: SessionAction,
    json: bool,
) -> Result<String> {
    let resolved: ResolvedTarget<SessionId> = resolve_action_target(vpn, target, id, selection)?;
    let (session_id, outcome) = vpn.manage_session(resolved.as_target(), action).await?;
    format_outcome(
        action.label(),
        session_id.to_string(),
        outcome.message,
        json,
    )
}

fn format_outcome(action: &str, target: String, message: String, json: bool) -> Result<String> {
    if json {
        let outcome = CommandOutcome {
            ok: true,
            action: action.to_string(),
            target,
            message,
        };
        serialize_json(&outcome)
    } else if message.is_empty() {
        Ok(format!("{action} succeeded: {target}"))
    } else {
        Ok(message)
    }
}

fn format_status_text(snapshot: &StatusSnapshot) -> String {
    let mut lines = Vec::new();
    let dto = StatusSnapshotDto::from(snapshot);
    let version = dto.version.as_deref().unwrap_or("unknown");
    lines.push(format!("Backend: {} ({version})", snapshot.backend));
    lines.push(format!("Selection: {}", dto.selection_identity));
    lines.push(if snapshot.inventory.configs.is_ok() {
        format!("Configs: {}", dto.configs.len())
    } else {
        "Configs: unavailable".to_string()
    });
    lines.push(if snapshot.inventory.sessions.is_ok() {
        format!(
            "Sessions: {} ({} connected, {} paused)",
            dto.sessions.len(),
            dto.connected_count,
            dto.paused_count
        )
    } else {
        "Sessions: unavailable".to_string()
    });
    for session in snapshot.inventory.sessions.iter().flatten() {
        let dev = session.device.as_deref().unwrap_or("-");
        let endpoint = session.connected_to.as_deref().unwrap_or("-");
        lines.push(format!(
            "  - {} [{}] ({dev}) {endpoint} :: {}",
            session.config_name,
            session.status_kind.label(),
            session.status
        ));
    }
    for err in &dto.errors {
        lines.push(format!("Error: {err}"));
    }
    lines.join("\n")
}

fn serialize_json<T: serde::Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|err| Error::OutputSerialization {
        context: "JSON output".to_string(),
        message: err.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;

    use super::*;
    use operettui_core::backend::{LogStream, VpnBackend};
    use operettui_core::domain::{
        ActionOutcome, BackendCapabilities, ConfigId, ConfigProfile, ImportedConfig, Session,
        SessionId, SessionStats, SessionStatusKind,
    };
    use operettui_core::error::{Error as CoreError, Result as CoreResult};

    struct NonLinuxBackend {
        missing: bool,
        fail_configs: bool,
        fail_stats: bool,
        configs: Vec<ConfigProfile>,
        sessions: Vec<Session>,
        capabilities: BackendCapabilities,
        calls: Mutex<Vec<String>>,
    }

    impl NonLinuxBackend {
        fn sample() -> Self {
            Self {
                missing: false,
                fail_configs: false,
                fail_stats: false,
                configs: vec![
                    ConfigProfile {
                        id: ConfigId::new("config:rack"),
                        name: "RackNerd".to_string(),
                        imported: None,
                        imported_tstamp: None,
                        last_used: None,
                        last_used_tstamp: None,
                        use_count: 1,
                        dco: false,
                        valid: true,
                        transfer_owner_session: false,
                        tags: Vec::new(),
                        acl: None,
                    },
                    ConfigProfile {
                        id: ConfigId::new("config:office"),
                        name: "Office".to_string(),
                        imported: None,
                        imported_tstamp: None,
                        last_used: None,
                        last_used_tstamp: None,
                        use_count: 0,
                        dco: true,
                        valid: true,
                        transfer_owner_session: false,
                        tags: Vec::new(),
                        acl: None,
                    },
                ],
                sessions: vec![Session {
                    id: SessionId::new("session:rack"),
                    config_name: "RackNerd".to_string(),
                    lookup_names: Vec::new(),
                    created: None,
                    pid: Some(1234),
                    owner: Some("user".to_string()),
                    device: Some("tun0".to_string()),
                    dco: None,
                    connected_to: Some("udp:1.2.3.4:1194".to_string()),
                    status: "Connection, Client connected".to_string(),
                    status_kind: SessionStatusKind::Connected,
                }],
                capabilities: BackendCapabilities::permissive(),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl VpnBackend for NonLinuxBackend {
        fn backend_name(&self) -> &'static str {
            "non-linux-fake"
        }

        fn capabilities(&self) -> BackendCapabilities {
            self.capabilities
        }

        fn parse_config_id(&self, target: &str) -> Option<ConfigId> {
            target.starts_with("config:").then(|| ConfigId::new(target))
        }

        fn parse_session_id(&self, target: &str) -> Option<SessionId> {
            target
                .starts_with("session:")
                .then(|| SessionId::new(target))
        }

        async fn version(&self) -> CoreResult<String> {
            if self.missing {
                return Err(CoreError::BackendUnavailable {
                    message: "fake backend unavailable".to_string(),
                });
            }
            Ok("FakeVPN/1.0".to_string())
        }

        async fn list_configs(&self) -> CoreResult<Vec<ConfigProfile>> {
            self.calls
                .lock()
                .expect("lock")
                .push("list-configs".to_string());
            if self.missing {
                return Err(CoreError::BackendUnavailable {
                    message: "fake backend unavailable".to_string(),
                });
            }
            if self.fail_configs {
                return Err(CoreError::BackendFailure {
                    message: "config lookup failed".to_string(),
                });
            }
            Ok(self.configs.clone())
        }

        async fn list_sessions(&self) -> CoreResult<Vec<Session>> {
            self.calls
                .lock()
                .expect("lock")
                .push("list-sessions".to_string());
            if self.missing {
                return Err(CoreError::BackendUnavailable {
                    message: "fake backend unavailable".to_string(),
                });
            }
            Ok(self.sessions.clone())
        }

        async fn session_stats(&self, session_id: &SessionId) -> CoreResult<SessionStats> {
            self.calls
                .lock()
                .expect("lock")
                .push(format!("stats:{}", session_id.as_str()));
            if self.fail_stats {
                return Err(CoreError::BackendFailure {
                    message: "stats lookup failed".to_string(),
                });
            }
            Ok(SessionStats {
                tun_bytes_in: 4096,
                tun_bytes_out: 2048,
                ..SessionStats::default()
            })
        }

        async fn start_session(&self, config_id: &ConfigId) -> CoreResult<ActionOutcome> {
            self.calls
                .lock()
                .expect("lock")
                .push(format!("start:{}", config_id.as_str()));
            Ok(ActionOutcome {
                message: "Started".to_string(),
            })
        }

        async fn manage_session(
            &self,
            session_id: &SessionId,
            action: SessionAction,
        ) -> CoreResult<ActionOutcome> {
            self.calls.lock().expect("lock").push(format!(
                "manage:{}:{}",
                session_id.as_str(),
                action.label()
            ));
            Ok(ActionOutcome {
                message: "Managed".to_string(),
            })
        }

        async fn stream_logs(
            &self,
            _session_id: &SessionId,
            _log_level: u8,
        ) -> CoreResult<LogStream> {
            unreachable!("not used in headless tests")
        }

        async fn import_config(&self, req: &ImportConfigRequest) -> CoreResult<ImportedConfig> {
            self.calls.lock().expect("lock").push(format!(
                "import:{}:{}:{}",
                req.file_path.display(),
                req.persistent,
                req.tags.join(",")
            ));
            let name = req.name.clone().unwrap_or_else(|| {
                req.file_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("imported")
                    .to_string()
            });
            Ok(ImportedConfig {
                id: ConfigId::new("config:new"),
                name,
            })
        }

        async fn remove_config(&self, config_id: &ConfigId) -> CoreResult<ActionOutcome> {
            self.calls
                .lock()
                .expect("lock")
                .push(format!("remove:{}", config_id.as_str()));
            Ok(ActionOutcome {
                message: "Removed".to_string(),
            })
        }

        async fn rename_config(
            &self,
            config_id: &ConfigId,
            new_name: &str,
        ) -> CoreResult<ActionOutcome> {
            self.calls
                .lock()
                .expect("lock")
                .push(format!("rename:{}:{new_name}", config_id.as_str()));
            Ok(ActionOutcome {
                message: "Renamed".to_string(),
            })
        }
    }

    #[tokio::test]
    async fn collects_status_with_and_without_stats() {
        let backend = Arc::new(NonLinuxBackend::sample());
        let vpn = VpnService::new(backend.clone());
        let snap = StatusSnapshotDto::from(&vpn.status(true).await.expect("status"));
        assert_eq!(snap.connected_count, 1);
        assert_eq!(snap.paused_count, 0);
        assert_eq!(snap.configs.len(), 2);
        assert_eq!(
            snap.stats.get("session:rack").map(|s| s.tun_bytes_in),
            Some(4096)
        );

        let snap_no_stats = StatusSnapshotDto::from(&vpn.status(false).await.expect("no stats"));
        assert_eq!(snap_no_stats.stats, BTreeMap::new());
    }

    #[tokio::test]
    async fn status_reports_inventory_and_stats_failures_independently() {
        let mut backend = NonLinuxBackend::sample();
        backend.fail_configs = true;
        backend.fail_stats = true;
        let vpn = VpnService::new(Arc::new(backend));
        let output = execute_subcommand(
            &vpn,
            Commands::Status {
                json: true,
                no_stats: false,
            },
        )
        .await
        .expect("partial status succeeds");
        let json: serde_json::Value = serde_json::from_str(&output).expect("status JSON");
        assert_eq!(json["configs"], serde_json::json!([]));
        assert_eq!(json["sessions"][0]["path"], "session:rack");
        assert_eq!(json["stats"], serde_json::json!({}));
        assert_eq!(json["observations"]["configs_available"], false);
        assert_eq!(json["observations"]["sessions_available"], true);
        assert_eq!(
            json["observations"]["stats_errors"]["session:rack"],
            "stats lookup failed"
        );
        assert_eq!(json["errors"], serde_json::json!(["config lookup failed"]));

        let text = format_status_text(&vpn.status(false).await.expect("partial status"));
        assert!(text.contains("Configs: unavailable"));
        assert!(text.contains("Sessions: 1 (1 connected, 0 paused)"));
    }

    #[tokio::test]
    async fn resolves_targets_and_reports_missing_or_ambiguous() {
        let mut backend = NonLinuxBackend::sample();
        let vpn = VpnService::new(Arc::new(NonLinuxBackend::sample()));
        assert_eq!(
            vpn.start_session(Target::AliasOrId("racknerd"))
                .await
                .expect("ci match")
                .0
                .as_str(),
            "config:rack"
        );
        assert_eq!(
            vpn.manage_session(Target::AliasOrId("tun0"), SessionAction::Disconnect)
                .await
                .expect("device match")
                .0
                .as_str(),
            "session:rack"
        );
        assert!(matches!(
            vpn.start_session(Target::AliasOrId("missing")).await,
            Err(CoreError::TargetNotFound { .. })
        ));

        backend.configs.push(ConfigProfile {
            id: ConfigId::new("config:office-copy"),
            name: "Office".to_string(),
            imported: None,
            imported_tstamp: None,
            last_used: None,
            last_used_tstamp: None,
            use_count: 0,
            dco: false,
            valid: true,
            transfer_owner_session: false,
            tags: Vec::new(),
            acl: None,
        });
        assert!(matches!(
            VpnService::new(Arc::new(backend))
                .start_session(Target::AliasOrId("Office"))
                .await,
            Err(CoreError::AmbiguousTarget { matches: 2, .. })
        ));
    }

    #[tokio::test]
    async fn explicit_opaque_ids_bypass_failed_listing() {
        let mut backend = NonLinuxBackend::sample();
        backend.missing = true;
        let backend = Arc::new(backend);
        let vpn = VpnService::new(backend.clone());

        let output = execute_subcommand(
            &vpn,
            Commands::Disconnect {
                target: Some("session:rack".to_string()),
                id: None,
                selection: None,
                json: true,
            },
        )
        .await
        .expect("explicit session ID does not require listing");
        let outcome: CommandOutcome = serde_json::from_str(&output).expect("valid JSON");
        assert_eq!(outcome.target, "session:rack");

        let output = execute_subcommand(
            &vpn,
            Commands::Connect {
                target: Some("config:office".to_string()),
                id: None,
                selection: None,
                json: true,
            },
        )
        .await
        .expect("explicit config ID does not require listing");
        let outcome: CommandOutcome = serde_json::from_str(&output).expect("valid JSON");
        assert_eq!(outcome.target, "config:office");

        let calls = backend.calls.lock().expect("calls lock");
        assert!(!calls.iter().any(|call| call.starts_with("list-")));
    }

    #[tokio::test]
    async fn opaque_ids_are_compared_before_trimming_aliases() {
        let mut backend = NonLinuxBackend::sample();
        backend.configs[1].id = ConfigId::new("office ");
        backend.sessions[0].id = SessionId::new(" session:rack ");
        let vpn = VpnService::new(Arc::new(backend));
        assert_eq!(
            vpn.start_session(Target::AliasOrId("office "))
                .await
                .expect("verbatim ID wins")
                .0
                .as_str(),
            "office "
        );
        assert_eq!(
            vpn.manage_session(
                Target::AliasOrId(" session:rack "),
                SessionAction::Disconnect
            )
            .await
            .expect("verbatim padded session ID wins")
            .0
            .as_str(),
            " session:rack "
        );
    }

    #[tokio::test]
    async fn unsupported_operations_fail_before_listing_or_dispatch() {
        let mut backend = NonLinuxBackend::sample();
        backend.capabilities = BackendCapabilities::none();
        let backend = Arc::new(backend);
        let vpn = VpnService::new(backend.clone());
        let commands = vec![
            Commands::Pause {
                target: Some("session:rack".to_string()),
                id: None,
                selection: None,
                json: false,
            },
            Commands::Restart {
                target: Some("session:rack".to_string()),
                id: None,
                selection: None,
                json: false,
            },
            Commands::Config {
                command: ConfigCommands::Import {
                    file: PathBuf::from("profile.ovpn"),
                    name: None,
                    ephemeral: false,
                    tags: Vec::new(),
                    selection: None,
                    json: false,
                },
            },
            Commands::Config {
                command: ConfigCommands::Remove {
                    target: Some("config:rack".to_string()),
                    id: None,
                    selection: None,
                    json: false,
                },
            },
            Commands::Config {
                command: ConfigCommands::Rename {
                    target: Some("config:rack".to_string()),
                    new_name: Some("New name".to_string()),
                    id: None,
                    selection: None,
                    new_name_flag: None,
                    json: false,
                },
            },
        ];

        for command in commands {
            let err = execute_subcommand(&vpn, command)
                .await
                .expect_err("unsupported operation must fail");
            assert!(matches!(
                err,
                Error::Core(CoreError::UnsupportedOperation { .. })
            ));
        }
        assert_eq!(
            *backend.calls.lock().expect("calls lock"),
            Vec::<String>::new()
        );

        let session_id = SessionId::new("session:already-selected");
        let config_id = ConfigId::new("config:already-selected");
        let request = ImportConfigRequest {
            file_path: PathBuf::from("profile.ovpn"),
            name: None,
            persistent: true,
            tags: Vec::new(),
        };
        for result in [
            vpn.manage_session(Target::Id(&session_id), SessionAction::Resume)
                .await
                .map(|_| ()),
            vpn.session_stats(&session_id).await.map(|_| ()),
            vpn.stream_logs(&session_id, 4).await.map(|_| ()),
            vpn.import_config(&request).await.map(|_| ()),
            vpn.remove_config(Target::Id(&config_id)).await.map(|_| ()),
            vpn.rename_config(Target::Id(&config_id), "Renamed")
                .await
                .map(|_| ()),
        ] {
            assert!(matches!(
                result,
                Err(CoreError::UnsupportedOperation { .. })
            ));
        }
        assert_eq!(
            *backend.calls.lock().expect("calls lock"),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn typed_ids_skip_discovery_and_stats_respect_capabilities() {
        let mut backend = NonLinuxBackend::sample();
        backend.capabilities.session_stats = false;
        let backend = Arc::new(backend);
        let vpn = VpnService::new(backend.clone());
        let id = ConfigId::new("opaque ID with spaces ");
        let (actual, _) = vpn.start_session(Target::Id(&id)).await.expect("start");
        assert_eq!(actual, id);
        assert_eq!(
            *backend.calls.lock().expect("calls lock"),
            vec!["start:opaque ID with spaces "]
        );
        let snapshot = vpn.status(true).await.expect("status");
        assert!(snapshot.stats.is_none());
        assert!(
            !backend
                .calls
                .lock()
                .expect("calls lock")
                .iter()
                .any(|call| call.starts_with("stats:"))
        );
    }

    #[tokio::test]
    async fn executes_headless_subcommands_and_handles_missing_binary() {
        let backend = Arc::new(NonLinuxBackend::sample());
        let vpn = VpnService::new(backend.clone());
        let out = execute_subcommand(
            &vpn,
            Commands::Connect {
                target: Some("Office".to_string()),
                id: None,
                selection: None,
                json: true,
            },
        )
        .await
        .expect("connect json");
        let parsed: CommandOutcome = serde_json::from_str(&out).expect("valid json");
        assert!(parsed.ok);
        assert_eq!(parsed.action, "connect");
        assert_eq!(parsed.target, "config:office");

        let pause_out = execute_subcommand(
            &vpn,
            Commands::Pause {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                json: true,
            },
        )
        .await
        .expect("pause json");
        let pause_parsed: CommandOutcome = serde_json::from_str(&pause_out).expect("valid json");
        assert_eq!(pause_parsed.action, "pause");
        assert_eq!(pause_parsed.target, "session:rack");

        let mut missing_backend = NonLinuxBackend::sample();
        missing_backend.missing = true;
        let err = VpnService::new(Arc::new(missing_backend))
            .status(true)
            .await
            .expect_err("binary missing propagates");
        assert!(matches!(err, CoreError::BackendUnavailable { .. }));
    }

    #[tokio::test]
    async fn executes_config_import_remove_and_rename_subcommands() {
        let backend = Arc::new(NonLinuxBackend::sample());
        let vpn = VpnService::new(backend.clone());

        let import_out = execute_subcommand(
            &vpn,
            Commands::Config {
                command: ConfigCommands::Import {
                    file: std::path::PathBuf::from("/tmp/corp.ovpn"),
                    name: Some("CorpVPN".to_string()),
                    ephemeral: false,
                    tags: vec!["work".to_string()],
                    selection: None,
                    json: true,
                },
            },
        )
        .await
        .expect("import json");
        let parsed_import: CommandOutcome =
            serde_json::from_str(&import_out).expect("import outcome");
        assert!(parsed_import.ok);
        assert_eq!(parsed_import.action, "config-import");
        assert_eq!(parsed_import.target, "config:new");
        assert!(parsed_import.message.contains("CorpVPN"));

        let eph_out = execute_subcommand(
            &vpn,
            Commands::Config {
                command: ConfigCommands::Import {
                    file: std::path::PathBuf::from("/tmp/guest.ovpn"),
                    name: None,
                    ephemeral: true,
                    tags: Vec::new(),
                    selection: None,
                    json: false,
                },
            },
        )
        .await
        .expect("ephemeral import text");
        assert!(eph_out.contains("guest"));

        let remove_out = execute_subcommand(
            &vpn,
            Commands::Config {
                command: ConfigCommands::Remove {
                    target: Some("RackNerd".to_string()),
                    id: None,
                    selection: None,
                    json: true,
                },
            },
        )
        .await
        .expect("remove json");
        let parsed_remove: CommandOutcome =
            serde_json::from_str(&remove_out).expect("remove outcome");
        assert_eq!(parsed_remove.action, "config-remove");
        assert_eq!(parsed_remove.target, "config:rack");

        let rename_out = execute_subcommand(
            &vpn,
            Commands::Config {
                command: ConfigCommands::Rename {
                    target: Some("config:office".to_string()),
                    new_name: Some("HQ".to_string()),
                    id: None,
                    selection: None,
                    new_name_flag: None,
                    json: true,
                },
            },
        )
        .await
        .expect("rename json");
        let parsed_rename: CommandOutcome =
            serde_json::from_str(&rename_out).expect("rename outcome");
        assert_eq!(parsed_rename.action, "config-rename");
        assert_eq!(parsed_rename.target, "config:office");

        let calls = backend.calls.lock().expect("calls lock");
        assert!(calls.iter().any(|c| c == "import:/tmp/corp.ovpn:true:work"));
        assert!(calls.iter().any(|c| c == "import:/tmp/guest.ovpn:false:"));
        assert!(calls.iter().any(|c| c == "remove:config:rack"));
        assert!(calls.iter().any(|c| c == "rename:config:office:HQ"));
    }

    #[tokio::test]
    async fn status_json_includes_selection_identity() {
        let backend = Arc::new(NonLinuxBackend::sample());
        let vpn = VpnService::new(backend.clone());
        let expected = vpn.selection_identity().as_str().to_string();
        let output = execute_subcommand(
            &vpn,
            Commands::Status {
                json: true,
                no_stats: true,
            },
        )
        .await
        .expect("status json");
        let parsed: serde_json::Value = serde_json::from_str(&output).expect("valid json");
        assert_eq!(parsed["selection_identity"], expected);

        let text = format_status_text(&vpn.status(false).await.expect("status text"));
        assert!(text.contains(&format!("Selection: {expected}")));
    }

    #[tokio::test]
    async fn machine_actions_verify_selection_and_skip_listing() {
        let backend = Arc::new(NonLinuxBackend::sample());
        let vpn = VpnService::new(backend.clone());
        let sel = vpn.selection_identity().as_str().to_string();

        execute_subcommand(
            &vpn,
            Commands::Connect {
                target: None,
                id: Some("opaque cfg ".to_string()),
                selection: Some(sel.clone()),
                json: true,
            },
        )
        .await
        .expect("machine connect");
        execute_subcommand(
            &vpn,
            Commands::Disconnect {
                target: None,
                id: Some("opaque ses ".to_string()),
                selection: Some(sel.clone()),
                json: true,
            },
        )
        .await
        .expect("machine disconnect");
        execute_subcommand(
            &vpn,
            Commands::Pause {
                target: None,
                id: Some("ses:1".to_string()),
                selection: Some(sel.clone()),
                json: true,
            },
        )
        .await
        .expect("machine pause");
        execute_subcommand(
            &vpn,
            Commands::Resume {
                target: None,
                id: Some("ses:1".to_string()),
                selection: Some(sel.clone()),
                json: true,
            },
        )
        .await
        .expect("machine resume");
        execute_subcommand(
            &vpn,
            Commands::Restart {
                target: None,
                id: Some("ses:1".to_string()),
                selection: Some(sel.clone()),
                json: true,
            },
        )
        .await
        .expect("machine restart");
        execute_subcommand(
            &vpn,
            Commands::Config {
                command: ConfigCommands::Remove {
                    target: None,
                    id: Some("cfg:1".to_string()),
                    selection: Some(sel.clone()),
                    json: true,
                },
            },
        )
        .await
        .expect("machine remove");
        execute_subcommand(
            &vpn,
            Commands::Config {
                command: ConfigCommands::Rename {
                    target: None,
                    new_name: None,
                    id: Some("cfg:1".to_string()),
                    selection: Some(sel),
                    new_name_flag: Some("Renamed".to_string()),
                    json: true,
                },
            },
        )
        .await
        .expect("machine rename");

        let calls = backend.calls.lock().expect("calls lock");
        assert!(!calls.iter().any(|c| c.starts_with("list-")));
        assert!(calls.contains(&"start:opaque cfg ".to_string()));
        assert!(calls.contains(&"manage:opaque ses :disconnect".to_string()));
        assert!(calls.contains(&"manage:ses:1:pause".to_string()));
        assert!(calls.contains(&"manage:ses:1:resume".to_string()));
        assert!(calls.contains(&"manage:ses:1:restart".to_string()));
        assert!(calls.contains(&"remove:cfg:1".to_string()));
        assert!(calls.contains(&"rename:cfg:1:Renamed".to_string()));
    }

    #[tokio::test]
    async fn stale_selection_fails_before_capability_checks_and_dispatch() {
        let mut backend = NonLinuxBackend::sample();
        backend.capabilities = BackendCapabilities::none();
        let backend = Arc::new(backend);
        let vpn = VpnService::new(backend.clone());

        let commands = vec![
            Commands::Connect {
                target: None,
                id: Some("cfg:1".to_string()),
                selection: Some("wrong-sel".to_string()),
                json: true,
            },
            Commands::Pause {
                target: None,
                id: Some("ses:1".to_string()),
                selection: Some("wrong-sel".to_string()),
                json: true,
            },
            Commands::Stats {
                target: None,
                id: Some("ses:1".to_string()),
                selection: Some("wrong-sel".to_string()),
                json: true,
            },
            Commands::Stats {
                target: None,
                id: None,
                selection: Some("wrong-sel".to_string()),
                json: true,
            },
            Commands::Logs {
                target: None,
                id: Some("ses:1".to_string()),
                selection: Some("wrong-sel".to_string()),
                follow: false,
                lines: Some(10),
                json: true,
            },
            Commands::Config {
                command: ConfigCommands::Import {
                    file: PathBuf::from("profile.ovpn"),
                    name: None,
                    ephemeral: false,
                    tags: Vec::new(),
                    selection: Some("wrong-sel".to_string()),
                    json: true,
                },
            },
            Commands::Config {
                command: ConfigCommands::Remove {
                    target: None,
                    id: Some("cfg:1".to_string()),
                    selection: Some("wrong-sel".to_string()),
                    json: true,
                },
            },
            Commands::Config {
                command: ConfigCommands::Rename {
                    target: None,
                    new_name: None,
                    id: Some("cfg:1".to_string()),
                    selection: Some("wrong-sel".to_string()),
                    new_name_flag: Some("New".to_string()),
                    json: true,
                },
            },
        ];

        for cmd in commands {
            let err = execute_subcommand(&vpn, cmd)
                .await
                .expect_err("stale selection must fail");
            assert!(matches!(err, Error::Core(CoreError::StaleSelection { .. })));
            assert_eq!(err.code(), "stale_selection");
        }
        assert_eq!(
            *backend.calls.lock().expect("calls lock"),
            Vec::<String>::new()
        );
    }

    struct DropTrackingStream {
        items: std::collections::VecDeque<CoreResult<LogEntry>>,
        dropped: Arc<std::sync::atomic::AtomicBool>,
        pend_after_items: bool,
    }

    impl futures::Stream for DropTrackingStream {
        type Item = CoreResult<LogEntry>;

        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            if let Some(item) = self.items.pop_front() {
                std::task::Poll::Ready(Some(item))
            } else if self.pend_after_items {
                std::task::Poll::Pending
            } else {
                std::task::Poll::Ready(None)
            }
        }
    }

    impl Drop for DropTrackingStream {
        fn drop(&mut self) {
            self.dropped
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    struct LogFakeBackend {
        base: NonLinuxBackend,
        history: Vec<LogEntry>,
        stream_items: Mutex<Vec<CoreResult<LogEntry>>>,
        stream_error_on_start: Option<String>,
        pend_after_items: bool,
        dropped: Arc<std::sync::atomic::AtomicBool>,
        started: Arc<tokio::sync::Notify>,
    }

    impl LogFakeBackend {
        fn new(caps: BackendCapabilities) -> Self {
            let mut base = NonLinuxBackend::sample();
            base.capabilities = caps;
            Self {
                base,
                history: vec![LogEntry {
                    raw: "hist line".to_string(),
                    level: operettui_core::domain::LogLevel::Info,
                }],
                stream_items: Mutex::new(Vec::new()),
                stream_error_on_start: None,
                pend_after_items: false,
                dropped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                started: Arc::new(tokio::sync::Notify::new()),
            }
        }
    }

    #[async_trait]
    impl VpnBackend for LogFakeBackend {
        fn backend_name(&self) -> &'static str {
            self.base.backend_name()
        }
        fn capabilities(&self) -> BackendCapabilities {
            self.base.capabilities
        }
        async fn version(&self) -> CoreResult<String> {
            self.base.version().await
        }
        async fn list_configs(&self) -> CoreResult<Vec<ConfigProfile>> {
            self.base.list_configs().await
        }
        async fn list_sessions(&self) -> CoreResult<Vec<Session>> {
            self.base.list_sessions().await
        }
        async fn session_stats(&self, id: &SessionId) -> CoreResult<SessionStats> {
            self.base.session_stats(id).await
        }
        async fn start_session(&self, id: &ConfigId) -> CoreResult<ActionOutcome> {
            self.base.start_session(id).await
        }
        async fn manage_session(
            &self,
            id: &SessionId,
            action: SessionAction,
        ) -> CoreResult<ActionOutcome> {
            self.base.manage_session(id, action).await
        }
        async fn stream_logs(&self, id: &SessionId, _level: u8) -> CoreResult<LogStream> {
            self.base
                .calls
                .lock()
                .expect("lock")
                .push(format!("stream:{}", id.as_str()));
            if let Some(msg) = &self.stream_error_on_start {
                return Err(CoreError::BackendFailure {
                    message: msg.clone(),
                });
            }
            let items = self.stream_items.lock().expect("lock").drain(..).collect();
            let dropped = self.dropped.clone();
            let dropped_for_shutdown = self.dropped.clone();
            self.started.notify_one();
            Ok(LogStream::with_shutdown(
                DropTrackingStream {
                    items,
                    dropped,
                    pend_after_items: self.pend_after_items,
                },
                move || async move {
                    dropped_for_shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
                },
            ))
        }
        async fn log_history(&self, id: &SessionId, lines: usize) -> CoreResult<Vec<LogEntry>> {
            self.base
                .calls
                .lock()
                .expect("lock")
                .push(format!("history:{}:{lines}", id.as_str()));
            Ok(self.history.iter().take(lines).cloned().collect())
        }
        async fn import_config(&self, req: &ImportConfigRequest) -> CoreResult<ImportedConfig> {
            self.base.import_config(req).await
        }
        async fn remove_config(&self, id: &ConfigId) -> CoreResult<ActionOutcome> {
            self.base.remove_config(id).await
        }
        async fn rename_config(&self, id: &ConfigId, name: &str) -> CoreResult<ActionOutcome> {
            self.base.rename_config(id, name).await
        }
    }

    struct BrokenPipeWriter;
    impl Write for BrokenPipeWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from(ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn read_commands_emit_stable_finite_json_and_handle_partial_stats() {
        let mut backend = NonLinuxBackend::sample();
        backend.sessions.push(Session {
            id: SessionId::new("session:paused"),
            config_name: "PausedVPN".to_string(),
            lookup_names: Vec::new(),
            created: None,
            pid: None,
            owner: None,
            device: Some("tun1".to_string()),
            dco: None,
            connected_to: None,
            status: "Paused".to_string(),
            status_kind: SessionStatusKind::Paused,
        });
        backend.fail_stats = true;
        let vpn = VpnService::new(Arc::new(backend));

        let configs_out = execute_subcommand(&vpn, Commands::Configs { json: true })
            .await
            .expect("configs json");
        let list_out = execute_subcommand(
            &vpn,
            Commands::Config {
                command: ConfigCommands::List { json: true },
            },
        )
        .await
        .expect("config list json");
        assert_eq!(configs_out, list_out);
        let configs_json: ConfigsListDto = serde_json::from_str(&configs_out).expect("parse dto");
        assert_eq!(configs_json.configs.len(), 2);

        let sessions_out = execute_subcommand(&vpn, Commands::Sessions { json: true })
            .await
            .expect("sessions json");
        let sessions_json: SessionsListDto =
            serde_json::from_str(&sessions_out).expect("parse sessions");
        assert_eq!(sessions_json.connected_count, 1);
        assert_eq!(sessions_json.paused_count, 1);

        let stats_out = execute_subcommand(
            &vpn,
            Commands::Stats {
                target: None,
                id: None,
                selection: None,
                json: true,
            },
        )
        .await
        .expect("stats partial json");
        let stats_json: StatsReportDto = serde_json::from_str(&stats_out).expect("parse stats");
        assert_eq!(stats_json.stats, BTreeMap::new());
        assert_eq!(stats_json.errors.len(), 2);

        let mut no_stats = NonLinuxBackend::sample();
        no_stats.capabilities.session_stats = false;
        let err = execute_subcommand(
            &VpnService::new(Arc::new(no_stats)),
            Commands::Stats {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                json: true,
            },
        )
        .await
        .expect_err("stats disabled");
        assert_eq!(err.code(), "unsupported_operation");
    }

    #[tokio::test]
    async fn logs_history_and_follow_contracts() {
        // Finite history rejected when log_history is false.
        let no_history = Arc::new(LogFakeBackend::new(BackendCapabilities {
            log_history: false,
            ..BackendCapabilities::permissive()
        }));
        let err = execute_subcommand(
            &VpnService::new(no_history.clone()),
            Commands::Logs {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                follow: false,
                lines: Some(5),
                json: true,
            },
        )
        .await
        .expect_err("history unsupported");
        assert_eq!(err.code(), "unsupported_operation");

        // Finite history + follow with --lines when supported.
        let with_history = Arc::new(LogFakeBackend::new(BackendCapabilities::permissive()));
        let hist_out = execute_subcommand(
            &VpnService::new(with_history.clone()),
            Commands::Logs {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                follow: false,
                lines: Some(1),
                json: true,
            },
        )
        .await
        .expect("history json");
        let hist_dto: LogHistoryDto = serde_json::from_str(&hist_out).expect("history dto");
        assert_eq!(hist_dto.entries.len(), 1);
        assert_eq!(hist_dto.entries[0].record_type, "log");

        // Follow clean EOF with NDJSON + history prefix.
        with_history
            .stream_items
            .lock()
            .expect("lock")
            .push(Ok(LogEntry {
                raw: "live line".to_string(),
                level: operettui_core::domain::LogLevel::Status,
            }));
        let mut buf = SyncLogSink(Vec::new());
        let exit = execute_logs_follow(
            &VpnService::new(with_history.clone()),
            LogsFollowRequest {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                lines: Some(1),
                log_level: 4,
                json: true,
            },
            &mut buf,
            std::future::pending(),
        )
        .await
        .expect("follow eof");
        assert_eq!(exit, FollowExit::CleanEof);
        let text = String::from_utf8(buf.0).expect("utf8");
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).expect("ndjson"))
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["message"], "hist line");
        assert_eq!(lines[1]["message"], "live line");
        assert_eq!(lines[1]["level"], "status");

        // Startup failure produces empty stdout.
        let mut fail_start = LogFakeBackend::new(BackendCapabilities::permissive());
        fail_start.stream_error_on_start = Some("boom".to_string());
        let mut buf = SyncLogSink(Vec::new());
        let err = execute_logs_follow(
            &VpnService::new(Arc::new(fail_start)),
            LogsFollowRequest {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                lines: None,
                log_level: 4,
                json: true,
            },
            &mut buf,
            std::future::pending(),
        )
        .await
        .expect_err("startup fail");
        assert_eq!(err.code(), "backend_failure");
        assert_eq!(buf.0, Vec::<u8>::new());

        // Mid-stream failure preserves emitted records and returns Err.
        let fail_mid = Arc::new(LogFakeBackend::new(BackendCapabilities::permissive()));
        {
            let mut items = fail_mid.stream_items.lock().expect("lock");
            items.push(Ok(LogEntry {
                raw: "before err".to_string(),
                level: operettui_core::domain::LogLevel::Info,
            }));
            items.push(Err(CoreError::BackendFailure {
                message: "mid boom".to_string(),
            }));
        }
        let mut buf = SyncLogSink(Vec::new());
        let err = execute_logs_follow(
            &VpnService::new(fail_mid),
            LogsFollowRequest {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                lines: None,
                log_level: 4,
                json: true,
            },
            &mut buf,
            std::future::pending(),
        )
        .await
        .expect_err("mid fail");
        assert!(err.to_string().contains("mid boom"));
        assert_eq!(String::from_utf8(buf.0).expect("utf8").lines().count(), 1);

        // Cancellation drops the underlying stream and returns the signal.
        for sig in [CancelSignal::SigInt, CancelSignal::SigTerm] {
            let mut pend = LogFakeBackend::new(BackendCapabilities::permissive());
            pend.pend_after_items = true;
            let dropped = pend.dropped.clone();
            let started = pend.started.clone();
            let mut buf = SyncLogSink(Vec::new());
            let exit = execute_logs_follow(
                &VpnService::new(Arc::new(pend)),
                LogsFollowRequest {
                    target: Some("tun0".to_string()),
                    id: None,
                    selection: None,
                    lines: None,
                    log_level: 4,
                    json: false,
                },
                &mut buf,
                async move {
                    started.notified().await;
                    sig
                },
            )
            .await
            .expect("cancel ok");
            assert_eq!(exit, FollowExit::Cancelled(sig));
            assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
        }

        // Broken pipe stops cleanly and drops the underlying stream.
        let bp = Arc::new(LogFakeBackend::new(BackendCapabilities::permissive()));
        let dropped = bp.dropped.clone();
        bp.stream_items.lock().expect("lock").push(Ok(LogEntry {
            raw: "ignored".to_string(),
            level: operettui_core::domain::LogLevel::Plain,
        }));
        let exit = execute_logs_follow(
            &VpnService::new(bp),
            LogsFollowRequest {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                lines: None,
                log_level: 4,
                json: false,
            },
            &mut SyncLogSink(BrokenPipeWriter),
            std::future::pending(),
        )
        .await
        .expect("broken pipe ok");
        assert_eq!(exit, FollowExit::BrokenPipe);
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    struct SlowStartupBackend {
        base: NonLinuxBackend,
        pending_sessions: bool,
        pending_history: bool,
    }

    #[async_trait]
    impl VpnBackend for SlowStartupBackend {
        fn backend_name(&self) -> &'static str {
            self.base.backend_name()
        }
        fn capabilities(&self) -> BackendCapabilities {
            self.base.capabilities
        }
        async fn version(&self) -> CoreResult<String> {
            self.base.version().await
        }
        async fn list_configs(&self) -> CoreResult<Vec<ConfigProfile>> {
            self.base.list_configs().await
        }
        async fn list_sessions(&self) -> CoreResult<Vec<Session>> {
            if self.pending_sessions {
                std::future::pending().await
            } else {
                self.base.list_sessions().await
            }
        }
        async fn session_stats(&self, id: &SessionId) -> CoreResult<SessionStats> {
            self.base.session_stats(id).await
        }
        async fn start_session(&self, id: &ConfigId) -> CoreResult<ActionOutcome> {
            self.base.start_session(id).await
        }
        async fn manage_session(
            &self,
            id: &SessionId,
            action: SessionAction,
        ) -> CoreResult<ActionOutcome> {
            self.base.manage_session(id, action).await
        }
        async fn stream_logs(&self, _id: &SessionId, _level: u8) -> CoreResult<LogStream> {
            std::future::pending().await
        }
        async fn log_history(&self, _id: &SessionId, _lines: usize) -> CoreResult<Vec<LogEntry>> {
            if self.pending_history {
                std::future::pending().await
            } else {
                Ok(Vec::new())
            }
        }
        async fn import_config(&self, req: &ImportConfigRequest) -> CoreResult<ImportedConfig> {
            self.base.import_config(req).await
        }
        async fn remove_config(&self, id: &ConfigId) -> CoreResult<ActionOutcome> {
            self.base.remove_config(id).await
        }
        async fn rename_config(&self, id: &ConfigId, name: &str) -> CoreResult<ActionOutcome> {
            self.base.rename_config(id, name).await
        }
    }

    #[tokio::test]
    async fn logs_follow_cancels_during_startup_lookup_and_history() {
        for (pending_sessions, pending_history, lines) in [
            (true, false, None),
            (false, true, Some(10)),
            (false, false, None),
        ] {
            let backend = Arc::new(SlowStartupBackend {
                base: NonLinuxBackend::sample(),
                pending_sessions,
                pending_history,
            });
            let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                let _ = cancel_tx.send(CancelSignal::SigTerm);
            });
            let mut sink = SyncLogSink(Vec::new());
            let exit = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                execute_logs_follow(
                    &VpnService::new(backend),
                    LogsFollowRequest {
                        target: Some("tun0".to_string()),
                        id: None,
                        selection: None,
                        lines,
                        log_level: 4,
                        json: true,
                    },
                    &mut sink,
                    async move { cancel_rx.await.unwrap_or(CancelSignal::SigTerm) },
                ),
            )
            .await
            .expect("startup cancellation must not hang")
            .expect("cancel returns Ok");
            assert_eq!(exit, FollowExit::Cancelled(CancelSignal::SigTerm));
            assert_eq!(sink.0, Vec::<u8>::new());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_pipe_sink_cancels_when_pipe_fills_and_exits_on_quiet_hangup() {
        // 1. Slow consumer fills pipe buffer -> SIGTERM still cancels promptly.
        let (_rx_keep_open, tx) = std::io::pipe().expect("create pipe");
        let mut sink =
            UnixPipeSink::from_owned_fd(std::os::unix::io::OwnedFd::from(tx)).expect("pipe sink");
        let mut flood_backend = LogFakeBackend::new(BackendCapabilities::permissive());
        flood_backend.pend_after_items = true;
        let dropped = flood_backend.dropped.clone();
        {
            let big = "x".repeat(16 * 1024);
            let mut items = flood_backend.stream_items.lock().expect("lock");
            for _ in 0..64 {
                items.push(Ok(LogEntry {
                    raw: big.clone(),
                    level: operettui_core::domain::LogLevel::Info,
                }));
            }
        }
        let flood_backend = Arc::new(flood_backend);
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let _ = cancel_tx.send(CancelSignal::SigTerm);
        });
        let exit = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            execute_logs_follow(
                &VpnService::new(flood_backend),
                LogsFollowRequest {
                    target: Some("tun0".to_string()),
                    id: None,
                    selection: None,
                    lines: None,
                    log_level: 4,
                    json: false,
                },
                &mut sink,
                async move { cancel_rx.await.unwrap_or(CancelSignal::SigTerm) },
            ),
        )
        .await
        .expect("pipe fill cancellation must not block")
        .expect("cancel returns Ok");
        assert_eq!(exit, FollowExit::Cancelled(CancelSignal::SigTerm));
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));

        // 2. Quiet stream with consumer closing read end -> BrokenPipe promptly.
        let (rx, tx) = std::io::pipe().expect("create quiet pipe");
        let mut sink =
            UnixPipeSink::from_owned_fd(std::os::unix::io::OwnedFd::from(tx)).expect("pipe sink");
        let mut quiet_backend = LogFakeBackend::new(BackendCapabilities::permissive());
        quiet_backend.pend_after_items = true;
        let dropped = quiet_backend.dropped.clone();
        let quiet_backend = Arc::new(quiet_backend);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            drop(rx);
        });
        let exit = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            execute_logs_follow(
                &VpnService::new(quiet_backend),
                LogsFollowRequest {
                    target: Some("tun0".to_string()),
                    id: None,
                    selection: None,
                    lines: None,
                    log_level: 4,
                    json: false,
                },
                &mut sink,
                std::future::pending(),
            ),
        )
        .await
        .expect("quiet pipe hangup must return promptly")
        .expect("hangup returns Ok");
        assert_eq!(exit, FollowExit::BrokenPipe);
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn format_log_records_splits_oversized_json_and_plain_lines_atomically() {
        let max_bytes = 256;
        let raw = "quote:\" slash:\\ ctrl:\x01 utf8:é rocket:🚀 ".repeat(20);
        let entry = LogEntry {
            raw: raw.clone(),
            level: operettui_core::domain::LogLevel::Warn,
        };

        // JSON mode: every record + '\n' <= max_bytes and concatenating message matches raw.
        let json_records = format_log_records("fake", "sel", "ses1", &entry, true, Some(max_bytes))
            .expect("json split succeeds");
        assert!(json_records.len() > 1);
        let mut rebuilt = String::new();
        for (i, rec) in json_records.iter().enumerate() {
            let value: serde_json::Value = serde_json::from_str(rec).unwrap();
            let expected = if i == 0 {
                "first"
            } else if i + 1 == json_records.len() {
                "last"
            } else {
                "middle"
            };
            assert_eq!(value["fragment"], expected);
            assert_eq!(value["backend"], "fake");
            assert_eq!(value["selection_identity"], "sel");
            assert_eq!(value["session"], "ses1");
            assert_eq!(value["level"], "warn");
            assert!(rec.len() < max_bytes, "record exceeded limit");
            let dto: LogRecordDto = serde_json::from_str(rec).expect("valid LogRecordDto");
            assert_eq!(dto.record_type, "log");
            rebuilt.push_str(&dto.message);
        }
        assert_eq!(rebuilt, raw);

        let small = LogEntry {
            raw: "small".into(),
            level: entry.level,
        };
        let unsplit =
            format_log_records("fake", "sel", "ses1", &small, true, Some(max_bytes)).unwrap();
        let value: serde_json::Value = serde_json::from_str(&unsplit[0]).unwrap();
        assert!(value.get("fragment").is_none());
        let history = format_log_records("fake", "sel", "ses1", &entry, true, None).unwrap();
        let value: serde_json::Value = serde_json::from_str(&history[0]).unwrap();
        assert!(value.get("fragment").is_none());

        // Plain mode: every record + '\n' <= max_bytes and concatenating matches raw.
        let plain_records =
            format_log_records("fake", "sel", "ses1", &entry, false, Some(max_bytes))
                .expect("plain split succeeds");
        assert!(plain_records.len() > 1);
        let mut rebuilt_plain = String::new();
        for rec in &plain_records {
            assert!(rec.len() < max_bytes, "plain record exceeded limit");
            rebuilt_plain.push_str(rec);
        }
        assert_eq!(rebuilt_plain, raw);

        // Impossible metadata budget returns OutputSerialization error.
        let err = format_log_records("fake", "sel", "ses1", &entry, true, Some(16))
            .expect_err("metadata exceeds limit");
        assert!(matches!(err, Error::OutputSerialization { .. }));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_pipe_sink_flood_with_slow_reader_yields_only_valid_ndjson() {
        use std::io::Read as _;

        let (mut rx, tx) = std::io::pipe().expect("create pipe");
        let mut sink =
            UnixPipeSink::from_owned_fd(std::os::unix::io::OwnedFd::from(tx)).expect("pipe sink");
        let mut flood_backend = LogFakeBackend::new(BackendCapabilities::permissive());
        flood_backend.pend_after_items = true;
        {
            let big = "é🚀\"\\".repeat(4096);
            let mut items = flood_backend.stream_items.lock().expect("lock");
            for _ in 0..32 {
                items.push(Ok(LogEntry {
                    raw: big.clone(),
                    level: operettui_core::domain::LogLevel::Info,
                }));
            }
        }
        let flood_backend = Arc::new(flood_backend);
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
        let reader_handle = std::thread::spawn(move || {
            let mut initial = [0u8; 100];
            let initial_len = rx.read(&mut initial).expect("read initial chunk");
            std::thread::sleep(std::time::Duration::from_millis(80));
            let _ = cancel_tx.send(CancelSignal::SigTerm);
            let mut rest = Vec::new();
            let _ = rx.read_to_end(&mut rest);
            let mut all = initial[..initial_len].to_vec();
            all.extend_from_slice(&rest);
            all
        });

        let exit = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            execute_logs_follow(
                &VpnService::new(flood_backend),
                LogsFollowRequest {
                    target: Some("tun0".to_string()),
                    id: None,
                    selection: None,
                    lines: None,
                    log_level: 4,
                    json: true,
                },
                &mut sink,
                async move { cancel_rx.await.unwrap_or(CancelSignal::SigTerm) },
            ),
        )
        .await
        .expect("pipe flood must cancel promptly")
        .expect("cancel ok");
        assert_eq!(exit, FollowExit::Cancelled(CancelSignal::SigTerm));
        drop(sink);

        let drained = reader_handle.join().expect("reader thread joined");
        let text = String::from_utf8(drained).expect("valid utf8");
        assert!(!text.is_empty());
        assert!(text.ends_with('\n'));
        for line in text.lines() {
            let _dto: LogRecordDto = serde_json::from_str(line).expect("complete valid NDJSON");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_pipe_sink_never_mutates_o_nonblock_on_shared_pipe_description() {
        let (mut rx, tx) = std::io::pipe().expect("create pipe");
        let mut other_writer = tx.try_clone().expect("clone sibling writer");
        let is_nonblock = |fd: &std::io::PipeWriter| {
            rustix::fs::fcntl_getfl(fd)
                .expect("fcntl_getfl")
                .contains(rustix::fs::OFlags::NONBLOCK)
        };
        assert!(!is_nonblock(&other_writer));

        let mut sink =
            UnixPipeSink::from_owned_fd(std::os::unix::io::OwnedFd::from(tx)).expect("pipe sink");
        assert!(!is_nonblock(&other_writer));

        let chunk = "a".repeat(2048);
        for _ in 0..40 {
            let write_fut = sink.write_line(&chunk);
            if tokio::time::timeout(std::time::Duration::from_millis(20), write_fut)
                .await
                .is_err()
            {
                break;
            }
        }
        assert!(!is_nonblock(&other_writer));

        let writer_thread = std::thread::spawn(move || other_writer.write_all(b"sibling\n"));
        let mut buf = Vec::new();
        let drain_thread = std::thread::spawn(move || {
            use std::io::Read as _;
            let _ = rx.read_to_end(&mut buf);
            buf
        });
        drop(sink);
        writer_thread
            .join()
            .expect("writer thread joined")
            .expect("sibling blocking write succeeded");
        let drained = drain_thread.join().expect("drain thread joined");
        assert!(String::from_utf8_lossy(&drained).contains("sibling\n"));
    }

    #[tokio::test]
    async fn background_log_writer_cancels_promptly_while_terminal_write_is_stalled() {
        struct StalledTerminalWriter {
            gate: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
            entered: Arc<tokio::sync::Notify>,
            stalled_once: bool,
        }

        impl Write for StalledTerminalWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if !self.stalled_once {
                    self.stalled_once = true;
                    self.entered.notify_waiters();
                    let (lock, cvar) = &*self.gate;
                    let mut released = lock.lock().expect("lock gate");
                    while !*released {
                        released = cvar.wait(released).expect("wait gate");
                    }
                }
                Ok(buf.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let entered = Arc::new(tokio::sync::Notify::new());

        let mut sink = BackgroundLogWriter::spawn(StalledTerminalWriter {
            gate: Arc::clone(&gate),
            entered: Arc::clone(&entered),
            stalled_once: false,
        })
        .expect("spawn background writer");

        let mut backend = LogFakeBackend::new(BackendCapabilities::permissive());
        backend.pend_after_items = true;
        let dropped = backend.dropped.clone();
        backend
            .stream_items
            .lock()
            .expect("lock")
            .push(Ok(LogEntry {
                raw: "stall here".to_string(),
                level: operettui_core::domain::LogLevel::Info,
            }));
        let backend = Arc::new(backend);

        let exit = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            execute_logs_follow(
                &VpnService::new(backend),
                LogsFollowRequest {
                    target: Some("tun0".to_string()),
                    id: None,
                    selection: None,
                    lines: None,
                    log_level: 4,
                    json: false,
                },
                &mut sink,
                async move {
                    entered.notified().await;
                    CancelSignal::SigTerm
                },
            ),
        )
        .await
        .expect("must cancel while terminal write is stalled")
        .expect("cancel returns Ok");
        assert_eq!(exit, FollowExit::Cancelled(CancelSignal::SigTerm));
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));

        // Release gate so the writer thread exits cleanly.
        let (lock, cvar) = &*gate;
        *lock.lock().expect("lock gate") = true;
        cvar.notify_all();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pipe_hangup_watcher_detects_closed_reader_and_wakes_on_drop() {
        // 1. Reader dropped after watcher starts.
        let (rx, tx) = std::io::pipe().expect("std pipe");
        let (_watcher, mut closed_rx) =
            spawn_pipe_hangup_watcher(std::os::unix::io::OwnedFd::from(tx)).expect("spawn watcher");
        drop(rx);
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            closed_rx.wait_for(|&closed| closed),
        )
        .await
        .expect("watcher detects reader close")
        .expect("watch channel open");

        // 2. Reader already dropped before watcher starts.
        let (rx, tx) = std::io::pipe().expect("std pipe pre-closed");
        drop(rx);
        let (_watcher, mut closed_rx) =
            spawn_pipe_hangup_watcher(std::os::unix::io::OwnedFd::from(tx))
                .expect("spawn watcher on closed pipe");
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            closed_rx.wait_for(|&closed| closed),
        )
        .await
        .expect("watcher detects pre-closed reader")
        .expect("watch channel open");

        // 3. Watcher dropped while reader remains open -> task wakes and exits cleanly.
        let (_rx_keep_open, tx) = std::io::pipe().expect("std pipe live");
        let (watcher, mut closed_rx) =
            spawn_pipe_hangup_watcher(std::os::unix::io::OwnedFd::from(tx))
                .expect("spawn live watcher");
        drop(watcher);
        let changed = tokio::time::timeout(std::time::Duration::from_secs(2), closed_rx.changed())
            .await
            .expect("watcher exits promptly on drop");
        assert!(changed.is_err());
    }
}
