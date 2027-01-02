//! Interactive Ratatui event loop with batched redraws, mtime-cached config
//! watching, concurrent refresh, and graceful log task shutdown.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crossterm::event::{self, Event};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::backend::{Backend, Target};
use crate::config::load_config;
use crate::error::Result;
use crate::tui::app::{App, BackendCommand, BackendEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunnerOptions {
    pub refresh_interval: Duration,
    pub log_level: u8,
}

const UI_TICK_INTERVAL: Duration = Duration::from_millis(500);
const LOG_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

struct TerminalGuard(ratatui::DefaultTerminal);
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        ratatui::restore();
    }
}

/// Watches `config.toml` via cheap `stat()` metadata caching instead of re-reading,
/// re-parsing TOML, and computing SHA-256 on every tick.
struct ConfigWatcher {
    path: PathBuf,
    startup_identity: String,
    last_stat: Option<(SystemTime, u64)>,
}

enum SelectionCheck {
    Unchanged,
    Changed(String),
}

impl ConfigWatcher {
    fn new(path: PathBuf, startup_identity: String) -> Self {
        let last_stat = stat_stamp(&path);
        Self {
            path,
            startup_identity,
            last_stat,
        }
    }

    fn check(&mut self) -> SelectionCheck {
        let current = stat_stamp(&self.path);
        if current == self.last_stat {
            return SelectionCheck::Unchanged;
        }
        self.last_stat = current;
        match load_config(&self.path) {
            Ok(cfg) if cfg.selection_identity == self.startup_identity => SelectionCheck::Unchanged,
            Ok(cfg) => SelectionCheck::Changed(format!(
                "Active backend changed to `{}`. Polling and logs stopped; restart OperetTUI to use the new backend.",
                cfg.kind
            )),
            Err(err) => SelectionCheck::Changed(format!(
                "Backend configuration is invalid: {err}. Polling and logs stopped; fix config and restart OperetTUI."
            )),
        }
    }
}

fn stat_stamp(path: &PathBuf) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

struct ActiveLogTask {
    session_id: String,
    stop_tx: Option<oneshot::Sender<()>>,
    handle: JoinHandle<()>,
}

#[derive(Default)]
struct LogTaskManager {
    active: Option<ActiveLogTask>,
    retiring: Vec<JoinHandle<()>>,
}

impl LogTaskManager {
    fn reap_finished(&mut self) {
        self.retiring.retain(|h| !h.is_finished());
    }

    fn stop_active(&mut self) {
        self.reap_finished();
        if let Some(mut task) = self.active.take() {
            if let Some(tx) = task.stop_tx.take() {
                let _ = tx.send(());
            }
            if !task.handle.is_finished() {
                self.retiring.push(task.handle);
            }
        }
    }

    async fn shutdown_all(&mut self, timeout: Duration) {
        self.stop_active();
        let handles = std::mem::take(&mut self.retiring);
        if handles.is_empty() {
            return;
        }
        let _ = tokio::time::timeout(timeout, async move {
            for h in handles {
                let _ = h.await;
            }
        })
        .await;
    }
}

/// Runs the interactive Ratatui event loop until quit or termination signal.
pub async fn run(options: RunnerOptions, backend: Backend, config_path: PathBuf) -> Result<()> {
    let mut guard = TerminalGuard(ratatui::init());
    let mut app = App::new();
    app.set_capabilities(backend.capabilities());
    let mut watcher = ConfigWatcher::new(config_path, backend.selection_identity().to_string());

    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<BackendEvent>();
    let mut log_tasks = LogTaskManager::default();

    // Crossterm key/resize reader on a dedicated stoppable thread (avoids `futures` / `event-stream`).
    let term_stop = Arc::new(AtomicBool::new(false));
    let (term_tx, mut term_rx) = mpsc::unbounded_channel::<std::io::Result<Event>>();
    let term_stop_bg = Arc::clone(&term_stop);
    let term_thread = std::thread::Builder::new()
        .name("operettui-term-input".into())
        .spawn(move || {
            while !term_stop_bg.load(Ordering::Relaxed) {
                match event::poll(Duration::from_millis(50)) {
                    Ok(true) => {
                        if term_tx.send(event::read()).is_err() {
                            break;
                        }
                    }
                    Ok(false) => {}
                    Err(err) => {
                        let _ = term_tx.send(Err(err));
                        break;
                    }
                }
            }
        })?;

    let loop_result: Result<()> = async {
        let mut initial = vec![BackendCommand::FetchVersion];
        if !backend.is_dbus_mode() {
            initial.push(BackendCommand::ProbeCapabilities);
        }
        initial.extend(app.tick(Instant::now()));
        dispatch_checked(&mut app, initial, &backend, &options, &event_tx, &mut log_tasks, &mut watcher);

        let mut refresh_ticker = tokio::time::interval(options.refresh_interval);
        refresh_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        refresh_ticker.tick().await;

        let mut ui_ticker = tokio::time::interval(UI_TICK_INTERVAL);
        ui_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        #[cfg(unix)]
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let sigterm_fut = async move {
            #[cfg(unix)]
            {
                sigterm.recv().await;
            }
            #[cfg(not(unix))]
            {
                std::future::pending::<()>().await;
            }
        };
        tokio::pin!(sigterm_fut);

        guard.0.draw(|f| crate::tui::ui::render(f, &app))?;

        loop {
            if app.should_quit() {
                break;
            }
            let mut needs_redraw = false;

            tokio::select! {
                maybe_term = term_rx.recv() => {
                    if let Some(ev) = maybe_term {
                        needs_redraw |= handle_term_event(&ev?, &mut app, &backend, &options, &event_tx, &mut log_tasks, &mut watcher);
                        // Coalesce burst key/resize events before drawing.
                        while let Ok(ev) = term_rx.try_recv() {
                            if app.should_quit() { break; }
                            needs_redraw |= handle_term_event(&ev?, &mut app, &backend, &options, &event_tx, &mut log_tasks, &mut watcher);
                        }
                    } else {
                        app.should_quit = true;
                    }
                }
                maybe_ev = event_rx.recv() => {
                    if let Some(ev) = maybe_ev {
                        let now = Instant::now();
                        let cmds = app.apply_backend_event(ev, now);
                        dispatch_checked(&mut app, cmds, &backend, &options, &event_tx, &mut log_tasks, &mut watcher);
                        // Coalesce log bursts into a single redraw!
                        while let Ok(ev) = event_rx.try_recv() {
                            let cmds = app.apply_backend_event(ev, now);
                            dispatch_checked(&mut app, cmds, &backend, &options, &event_tx, &mut log_tasks, &mut watcher);
                        }
                        needs_redraw = true;
                    }
                }
                _ = refresh_ticker.tick() => {
                    let now = Instant::now();
                    let cmds = app.tick(now);
                    if !cmds.is_empty() {
                        if dispatch_checked(&mut app, cmds, &backend, &options, &event_tx, &mut log_tasks, &mut watcher) {
                            needs_redraw = true;
                        }
                    } else if !app.is_selection_changed() && check_watcher(&mut app, &mut watcher, &mut log_tasks, now) {
                        needs_redraw = true;
                    }
                }
                _ = ui_ticker.tick() => {
                    log_tasks.reap_finished();
                    if app.expire_toast(Instant::now()) {
                        needs_redraw = true;
                    }
                }
                _ = tokio::signal::ctrl_c() => app.should_quit = true,
                () = &mut sigterm_fut => app.should_quit = true,
            }

            if app.should_quit() {
                break;
            }
            if needs_redraw {
                guard.0.draw(|f| crate::tui::ui::render(f, &app))?;
            }
        }
        Ok(())
    }
    .await;

    term_stop.store(true, Ordering::Relaxed);
    drop(guard);
    log_tasks.shutdown_all(LOG_SHUTDOWN_TIMEOUT).await;
    let _ = term_thread.join();
    loop_result
}

#[allow(clippy::too_many_arguments)]
fn handle_term_event(
    ev: &Event,
    app: &mut App,
    backend: &Backend,
    options: &RunnerOptions,
    tx: &mpsc::UnboundedSender<BackendEvent>,
    log_tasks: &mut LogTaskManager,
    watcher: &mut ConfigWatcher,
) -> bool {
    match ev {
        Event::Key(key) => {
            let cmds = app.handle_key(*key);
            dispatch_checked(app, cmds, backend, options, tx, log_tasks, watcher);
            true
        }
        Event::Resize(_, _) => true,
        _ => false,
    }
}

fn check_watcher(
    app: &mut App,
    watcher: &mut ConfigWatcher,
    log_tasks: &mut LogTaskManager,
    now: Instant,
) -> bool {
    match watcher.check() {
        SelectionCheck::Unchanged => false,
        SelectionCheck::Changed(msg) => {
            log_tasks.stop_active();
            let _ = app.mark_selection_changed(msg, now);
            true
        }
    }
}

fn dispatch_checked(
    app: &mut App,
    commands: Vec<BackendCommand>,
    backend: &Backend,
    options: &RunnerOptions,
    tx: &mpsc::UnboundedSender<BackendEvent>,
    log_tasks: &mut LogTaskManager,
    watcher: &mut ConfigWatcher,
) -> bool {
    let needs_check = commands
        .iter()
        .any(|c| !matches!(c, BackendCommand::AttachLogs { session_id: None }));
    if needs_check {
        if app.is_selection_changed() {
            return false;
        }
        if check_watcher(app, watcher, log_tasks, Instant::now()) {
            return true;
        }
    }

    for cmd in commands {
        let backend = backend.clone();
        let tx = tx.clone();
        match cmd {
            BackendCommand::FetchVersion => {
                tokio::spawn(async move {
                    let _ = tx.send(BackendEvent::VersionLoaded(backend.version().await));
                });
            }
            BackendCommand::ProbeCapabilities => {
                tokio::spawn(async move {
                    let probe = backend.probe().await;
                    let _ = tx.send(BackendEvent::CapabilitiesLoaded(probe.capabilities));
                });
            }
            BackendCommand::RefreshAll {
                selected_session_id,
            } => {
                tokio::spawn(async move {
                    let (configs, sessions, stats) =
                        backend.refresh_tui(selected_session_id.as_deref()).await;
                    let _ = tx.send(BackendEvent::SnapshotLoaded {
                        configs,
                        sessions,
                        stats,
                    });
                });
            }
            BackendCommand::FetchSessionStats { session_id } => {
                tokio::spawn(async move {
                    let result = backend.session_stats(&session_id).await;
                    let _ = tx.send(BackendEvent::StatsLoaded { session_id, result });
                });
            }
            BackendCommand::StartSession {
                config_id,
                config_name,
            } => {
                tokio::spawn(async move {
                    let result = backend
                        .start_session(Target::Id(&config_id))
                        .await
                        .map(|(_, m)| m);
                    let _ = tx.send(BackendEvent::ActionFinished {
                        description: format!("Start {config_name}"),
                        result,
                    });
                });
            }
            BackendCommand::ManageSession {
                session_id,
                config_name,
                action,
            } => {
                tokio::spawn(async move {
                    let result = backend
                        .manage_session(Target::Id(&session_id), action)
                        .await
                        .map(|(_, m)| m);
                    let _ = tx.send(BackendEvent::ActionFinished {
                        description: format!("{} {config_name}", action.title()),
                        result,
                    });
                });
            }
            BackendCommand::ImportConfig { request } => {
                tokio::spawn(async move {
                    let _ = tx.send(BackendEvent::ConfigImported {
                        result: backend.import_config(&request).await,
                    });
                });
            }
            BackendCommand::RemoveConfig {
                config_id,
                config_name,
            } => {
                tokio::spawn(async move {
                    let result = backend
                        .remove_config(Target::Id(&config_id))
                        .await
                        .map(|(_, m)| m);
                    let _ = tx.send(BackendEvent::ActionFinished {
                        description: format!("Remove {config_name}"),
                        result,
                    });
                });
            }
            BackendCommand::AttachLogs { session_id } => {
                if let Some(ref sid) = session_id
                    && log_tasks
                        .active
                        .as_ref()
                        .is_some_and(|a| &a.session_id == sid && !a.handle.is_finished())
                {
                    continue;
                }
                log_tasks.stop_active();
                if let Some(id) = session_id {
                    let level = options.log_level;
                    let (stop_tx, mut stop_rx) = oneshot::channel();
                    let target = id.clone();
                    let handle = tokio::spawn(async move {
                        match backend.stream_logs(&target, level) {
                            Ok(mut stream) => {
                                let mut reason = None;
                                loop {
                                    tokio::select! {
                                        biased;
                                        _ = &mut stop_rx => {
                                            stream.shutdown().await;
                                            return;
                                        }
                                        item = stream.recv() => match item {
                                            Some(Ok(entry)) => {
                                                if tx.send(BackendEvent::LogReceived { session_id: target.clone(), entry }).is_err() {
                                                    stream.shutdown().await;
                                                    return;
                                                }
                                            }
                                            Some(Err(err)) => {
                                                reason = Some(err.to_string());
                                                break;
                                            }
                                            None => break,
                                        }
                                    }
                                }
                                stream.shutdown().await;
                                let _ = tx.send(BackendEvent::LogStreamEnded {
                                    session_id: target,
                                    reason,
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(BackendEvent::LogStreamEnded {
                                    session_id: target,
                                    reason: Some(err.to_string()),
                                });
                            }
                        }
                    });
                    log_tasks.active = Some(ActiveLogTask {
                        session_id: id,
                        stop_tx: Some(stop_tx),
                        handle,
                    });
                }
            }
        }
    }
    false
}
