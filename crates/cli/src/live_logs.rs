use std::future::Future;
use std::io::{ErrorKind, Write};

use futures::StreamExt as _;

use crate::error::{Error, Result};
use crate::headless::{ResolvedTarget, resolve_action_target, serialize_json};
use crate::output::{LogFragmentDto, LogRecordDto};
use operettui_core::domain::{LogEntry, SessionId};
use operettui_core::error::Error as CoreError;
use operettui_core::service::VpnService;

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
    pub log_level: u8,
    pub json: bool,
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

/// Streams live logs as NDJSON or raw lines until EOF, broken pipe, error, or cancellation.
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
    if !caps.live_logs {
        return Err(Error::Core(CoreError::UnsupportedOperation {
            operation: "logs".to_string(),
        }));
    }

    let backend = vpn.backend_name();
    let sel = vpn.selection_identity().as_str().to_string();

    tokio::pin!(cancel);

    let (session_id, mut stream) = tokio::select! {
        biased;
        sig = &mut cancel => return Ok(FollowExit::Cancelled(sig)),
        () = sink.closed() => return Ok(FollowExit::BrokenPipe),
        res = vpn.stream_logs_for(resolved.as_target(), req.log_level) => res?,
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
                let records = match format_log_records(
                    backend,
                    &sel,
                    session_id.as_str(),
                    &entry,
                    req.json,
                    sink.max_record_bytes(),
                ) {
                    Ok(records) => records,
                    Err(err) => {
                        stream.shutdown().await;
                        return Err(err);
                    }
                };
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
        empty_record.fragment = Some(LogFragmentDto::Middle);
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
                record.fragment = Some(if records.is_empty() {
                    LogFragmentDto::First
                } else {
                    LogFragmentDto::Middle
                });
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
        record.fragment = Some(LogFragmentDto::Last);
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;

    use super::*;
    use crate::cli::Commands;
    use crate::headless::execute_subcommand;
    use crate::headless::tests::NonLinuxBackend;
    use operettui_core::backend::{LogStream, VpnBackend};
    use operettui_core::domain::{
        ActionOutcome, BackendCapabilities, ConfigId, ConfigProfile, ImportConfigRequest,
        ImportedConfig, Session, SessionAction, SessionId, SessionStats,
    };
    use operettui_core::error::{Error as CoreError, Result as CoreResult};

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
        stream_items: Mutex<Vec<CoreResult<LogEntry>>>,
        stream_error_on_start: Option<String>,
        pend_after_items: bool,
        dropped: Arc<std::sync::atomic::AtomicBool>,
        shutdown_called: Arc<std::sync::atomic::AtomicBool>,
        started: Arc<tokio::sync::Notify>,
    }

    impl LogFakeBackend {
        fn new(caps: BackendCapabilities) -> Self {
            let mut base = NonLinuxBackend::sample();
            base.capabilities = caps;
            Self {
                base,
                stream_items: Mutex::new(Vec::new()),
                stream_error_on_start: None,
                pend_after_items: false,
                dropped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                shutdown_called: Arc::new(std::sync::atomic::AtomicBool::new(false)),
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
            let shutdown_called = self.shutdown_called.clone();
            self.started.notify_one();
            Ok(LogStream::with_shutdown(
                DropTrackingStream {
                    items,
                    dropped,
                    pend_after_items: self.pend_after_items,
                },
                move || async move {
                    shutdown_called.store(true, std::sync::atomic::Ordering::SeqCst);
                },
            ))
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

    struct TinyRecordSink;
    impl LogOutputSink for TinyRecordSink {
        fn max_record_bytes(&self) -> Option<usize> {
            Some(16)
        }

        fn write_line(&mut self, _line: &str) -> impl Future<Output = Result<bool>> {
            std::future::ready(Ok(true))
        }

        fn closed(&mut self) -> impl Future<Output = ()> {
            std::future::pending()
        }
    }

    #[tokio::test]
    async fn logs_follow_contracts() {
        // Non-follow logs command is rejected with unsupported_operation without touching backend.
        let backend = Arc::new(LogFakeBackend::new(BackendCapabilities::permissive()));
        let err = execute_subcommand(
            &VpnService::new(backend.clone()),
            Commands::Logs {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                follow: false,
                json: true,
            },
        )
        .await
        .expect_err("non-follow logs unsupported");
        assert_eq!(err.code(), "unsupported_operation");
        assert_eq!(
            *backend.base.calls.lock().expect("lock"),
            Vec::<String>::new()
        );

        // Stale --selection on non-follow logs returns stale_selection.
        let err = execute_subcommand(
            &VpnService::new(backend.clone()),
            Commands::Logs {
                target: None,
                id: Some("ses:1".to_string()),
                selection: Some("wrong-sel".to_string()),
                follow: false,
                json: true,
            },
        )
        .await
        .expect_err("stale selection must fail");
        assert_eq!(err.code(), "stale_selection");
        assert_eq!(
            *backend.base.calls.lock().expect("lock"),
            Vec::<String>::new()
        );

        // Follow clean EOF with NDJSON.
        backend
            .stream_items
            .lock()
            .expect("lock")
            .push(Ok(LogEntry {
                raw: "live line".to_string(),
                level: operettui_core::domain::LogLevel::Status,
            }));
        let mut buf = SyncLogSink(Vec::new());
        let exit = execute_logs_follow(
            &VpnService::new(backend.clone()),
            LogsFollowRequest {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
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
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["message"], "live line");
        assert_eq!(lines[0]["level"], "status");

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

    #[tokio::test]
    async fn logs_follow_awaits_stream_shutdown_on_mid_stream_format_error() {
        let backend = Arc::new(LogFakeBackend::new(BackendCapabilities::permissive()));
        let shutdown_called = backend.shutdown_called.clone();
        backend
            .stream_items
            .lock()
            .expect("lock")
            .push(Ok(LogEntry {
                raw: "this entry cannot fit in 16 bytes of NDJSON".to_string(),
                level: operettui_core::domain::LogLevel::Info,
            }));

        let err = execute_logs_follow(
            &VpnService::new(backend),
            LogsFollowRequest {
                target: Some("tun0".to_string()),
                id: None,
                selection: None,
                log_level: 4,
                json: true,
            },
            &mut TinyRecordSink,
            std::future::pending(),
        )
        .await
        .expect_err("format error must propagate");

        assert!(matches!(err, Error::OutputSerialization { .. }));
        assert!(shutdown_called.load(std::sync::atomic::Ordering::SeqCst));
    }

    struct SlowStartupBackend {
        base: NonLinuxBackend,
        pending_sessions: bool,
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
    async fn logs_follow_cancels_during_startup_lookup() {
        for pending_sessions in [true, false] {
            let backend = Arc::new(SlowStartupBackend {
                base: NonLinuxBackend::sample(),
                pending_sessions,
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
        let unbounded = format_log_records("fake", "sel", "ses1", &entry, true, None).unwrap();
        let value: serde_json::Value = serde_json::from_str(&unbounded[0]).unwrap();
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
        assert_ne!(text, "");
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
