//! Live `logs --follow` streaming with NDJSON pipe-atomic splitting and clean cancellation.

use std::future::Future;
use std::io::{ErrorKind, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::backend::Backend;
use crate::cli::RequiredTarget;
use crate::commands::resolve_target;
use crate::error::{Error, Result};
use crate::model::{LogEntry, LogFragment, LogRecord};

#[cfg(any(target_os = "linux", target_os = "android"))]
pub const ATOMIC_PIPE_RECORD_BYTES: usize = 4096;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
pub const ATOMIC_PIPE_RECORD_BYTES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelSignal {
    SigInt,
    SigTerm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowExit {
    CleanEof,
    BrokenPipe,
    Cancelled(CancelSignal),
}

struct WriteReq {
    payload: Vec<u8>,
    reply: tokio::sync::oneshot::Sender<std::io::Result<bool>>,
}

/// Non-blocking stdout sink backed by a standalone OS thread (so a stalled pipe never
/// blocks Tokio runtime exit on SIGTERM) plus `rustix::event::poll` hangup detection on Unix pipes.
pub struct StdoutSink {
    tx: std::sync::mpsc::Sender<WriteReq>,
    max_record_bytes: Option<usize>,
    closed_rx: tokio::sync::watch::Receiver<bool>,
    hangup_stop: Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
}

impl Drop for StdoutSink {
    fn drop(&mut self) {
        if let Some((stop, handle)) = self.hangup_stop.take() {
            stop.store(true, Ordering::Release);
            let _ = handle.join();
        }
    }
}

impl StdoutSink {
    pub fn from_stdout() -> Result<Self> {
        let (closed_tx, closed_rx) = tokio::sync::watch::channel(false);

        #[cfg(unix)]
        let (writer_res, max_record_bytes, hangup_stop) = {
            use std::os::unix::io::AsFd as _;
            let mut max_record_bytes = None;
            let mut hangup_stop = None;
            let writer_res = if let Ok(fd) = std::io::stdout().as_fd().try_clone_to_owned() {
                let is_fifo = rustix::fs::fstat(&fd).is_ok_and(|st| {
                    rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::Fifo
                });
                if is_fifo {
                    max_record_bytes = Some(ATOMIC_PIPE_RECORD_BYTES);
                    if let Ok(watch_fd) = fd.try_clone() {
                        let stop = Arc::new(AtomicBool::new(false));
                        let stop_bg = Arc::clone(&stop);
                        if let Ok(handle) = std::thread::Builder::new()
                            .name("operettui-pipe-hangup".into())
                            .spawn(move || watch_pipe_hangup(&watch_fd, &stop_bg, &closed_tx))
                        {
                            hangup_stop = Some((stop, handle));
                        }
                    }
                }
                spawn_writer(std::fs::File::from(fd))
            } else {
                spawn_writer(std::io::stdout())
            };
            (writer_res, max_record_bytes, hangup_stop)
        };
        #[cfg(not(unix))]
        let (writer_res, max_record_bytes, hangup_stop) = {
            let _ = closed_tx;
            (spawn_writer(std::io::stdout()), None, None)
        };

        Ok(Self {
            tx: writer_res?,
            max_record_bytes,
            closed_rx,
            hangup_stop,
        })
    }

    async fn write_line(&self, line: &str) -> Result<bool> {
        let mut payload = Vec::with_capacity(line.len() + 1);
        payload.extend_from_slice(line.as_bytes());
        payload.push(b'\n');
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        if self
            .tx
            .send(WriteReq {
                payload,
                reply: reply_tx,
            })
            .is_err()
        {
            return Ok(false);
        }
        match reply_rx.await {
            Ok(Ok(keep)) => Ok(keep),
            Ok(Err(err)) => Err(Error::Io(err)),
            Err(_) => Ok(false),
        }
    }

    async fn closed(&mut self) {
        if self.closed_rx.wait_for(|&closed| closed).await.is_err() {
            // No monitor (or a failed monitor) is not evidence of a closed pipe.
            std::future::pending::<()>().await;
        }
    }
}

fn spawn_writer<W: Write + Send + 'static>(
    mut writer: W,
) -> std::io::Result<std::sync::mpsc::Sender<WriteReq>> {
    let (tx, rx) = std::sync::mpsc::channel::<WriteReq>();
    std::thread::Builder::new()
        .name("operettui-log-writer".into())
        .spawn(move || {
            while let Ok(req) = rx.recv() {
                let res = write_all_checked(&mut writer, &req.payload, &req.reply);
                let ok = matches!(res, Ok(true));
                let _ = req.reply.send(res);
                if !ok {
                    break;
                }
            }
        })?;
    Ok(tx)
}

fn write_all_checked<W: Write>(
    writer: &mut W,
    mut buf: &[u8],
    reply: &tokio::sync::oneshot::Sender<std::io::Result<bool>>,
) -> std::io::Result<bool> {
    while !buf.is_empty() {
        match writer.write(buf) {
            Ok(0) => return Err(std::io::Error::from(ErrorKind::WriteZero)),
            Ok(n) => buf = &buf[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::BrokenPipe => return Ok(false),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if reply.is_closed() {
                    return Ok(false);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => return Err(e),
        }
    }
    loop {
        match writer.flush() {
            Ok(()) => return Ok(true),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::BrokenPipe => return Ok(false),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if reply.is_closed() {
                    return Ok(false);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(unix)]
fn watch_pipe_hangup(
    pipe_fd: &std::os::unix::io::OwnedFd,
    stop: &AtomicBool,
    closed_tx: &tokio::sync::watch::Sender<bool>,
) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    // On Linux, `poll` reports `POLLERR` on a closed pipe even with `events = 0`, so we can
    // block in `poll` directly. On macOS/BSD (XNU implements `poll` over `kqueue`), passing
    // `events = 0` registers no filter and never observes write-end `POLLHUP`; polling with
    // `POLLOUT` and zero timeout triggers `EVFILT_WRITE` / `EV_EOF` -> `POLLHUP`.
    #[cfg(target_os = "linux")]
    let (flags, timeout) = (
        PollFlags::empty(),
        Timespec {
            tv_sec: 0,
            tv_nsec: 25_000_000,
        },
    );
    #[cfg(not(target_os = "linux"))]
    let (flags, timeout) = (
        PollFlags::OUT,
        Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        },
    );

    while !stop.load(Ordering::Acquire) {
        let mut fds = [PollFd::new(pipe_fd, flags)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(n) if n > 0 => {
                let revents = fds[0].revents();
                if revents.intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL) {
                    let _ = closed_tx.send(true);
                    return;
                }
            }
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(_) => return,
        }
        #[cfg(not(target_os = "linux"))]
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// Streams live logs until EOF, broken pipe, error, or cancellation signal.
pub async fn execute_logs_follow<C>(
    backend: &Backend,
    selector: &RequiredTarget,
    log_level: u8,
    json: bool,
    cancel: C,
) -> Result<FollowExit>
where
    C: Future<Output = CancelSignal>,
{
    let target = resolve_target(
        backend,
        selector.target.as_deref(),
        selector.id.as_deref(),
        selector.selection.as_deref(),
    )?;
    if !backend.capabilities().live_logs {
        return Err(Error::UnsupportedOperation("logs".into()));
    }

    let mut sink = StdoutSink::from_stdout()?;
    let sel = backend.selection_identity();
    let backend_name = backend.backend_name();
    tokio::pin!(cancel);

    let (session_id, mut stream) = tokio::select! {
        biased;
        sig = &mut cancel => return Ok(FollowExit::Cancelled(sig)),
        () = sink.closed() => return Ok(FollowExit::BrokenPipe),
        res = backend.stream_logs_for(target.as_target(), log_level) => res?,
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
            item = stream.recv() => item,
        };

        match maybe_item {
            Some(Ok(entry)) => {
                let records = match format_log_records(
                    backend_name,
                    sel,
                    &session_id,
                    &entry,
                    json,
                    sink.max_record_bytes,
                ) {
                    Ok(r) => r,
                    Err(err) => {
                        stream.shutdown().await;
                        return Err(err);
                    }
                };
                for line in records {
                    let res = tokio::select! {
                        biased;
                        sig = &mut cancel => {
                            stream.shutdown().await;
                            return Ok(FollowExit::Cancelled(sig));
                        }
                        r = sink.write_line(&line) => r,
                    };
                    match res {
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
                return Err(err);
            }
            None => {
                stream.shutdown().await;
                return Ok(FollowExit::CleanEof);
            }
        }
    }
}

/// Formats one log entry into one or more lines respecting `max_record_bytes` (`PIPE_BUF`).
pub fn format_log_records(
    backend: &str,
    selection_identity: &str,
    session: &str,
    entry: &LogEntry,
    json: bool,
    max_record_bytes: Option<usize>,
) -> Result<Vec<String>> {
    let encode = |message: &str, fragment: Option<LogFragment>| -> Result<String> {
        if !json {
            return Ok(message.to_string());
        }
        serde_json::to_string(&LogRecord {
            record_type: "log",
            backend,
            selection_identity,
            session,
            level: entry.level,
            message,
            fragment,
        })
        .map_err(|e| Error::OutputSerialization {
            context: "logs NDJSON".into(),
            message: e.to_string(),
        })
    };

    let single = encode(&entry.raw, None)?;
    let Some(max_bytes) = max_record_bytes else {
        return Ok(vec![single]);
    };
    if single.len() < max_bytes {
        return Ok(vec![single]);
    }

    let overhead = if json {
        encode("", Some(LogFragment::Middle))?.len() + 1
    } else {
        1
    };
    if overhead >= max_bytes {
        return Err(Error::OutputSerialization {
            context: "logs".into(),
            message: format!("record metadata exceeds atomic pipe limit ({max_bytes} bytes)"),
        });
    }
    let budget = max_bytes - overhead;
    let char_cost = |ch: char| -> usize {
        if json {
            match ch {
                '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
                c if (c as u32) < 0x20 => 6,
                c => c.len_utf8(),
            }
        } else {
            ch.len_utf8()
        }
    };

    let mut chunks = Vec::new();
    let mut start = 0;
    let mut used = 0;
    for (idx, ch) in entry.raw.char_indices() {
        let cost = char_cost(ch);
        if cost > budget {
            return Err(Error::OutputSerialization {
                context: "logs".into(),
                message: format!("character exceeds remaining pipe budget ({budget} bytes)"),
            });
        }
        if used + cost > budget && idx > start {
            chunks.push(&entry.raw[start..idx]);
            start = idx;
            used = 0;
        }
        used += cost;
    }
    chunks.push(&entry.raw[start..]);

    let last_idx = chunks.len() - 1;
    let mut out = Vec::with_capacity(chunks.len());
    for (i, chunk) in chunks.into_iter().enumerate() {
        let frag = if !json {
            None
        } else if i == 0 {
            Some(LogFragment::First)
        } else if i == last_idx {
            Some(LogFragment::Last)
        } else {
            Some(LogFragment::Middle)
        };
        out.push(encode(chunk, frag)?);
    }
    Ok(out)
}
