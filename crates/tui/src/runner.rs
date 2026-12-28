use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{Event, EventStream};
use futures::StreamExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::app::App;

use crate::app::action::{BackendCommand, BackendEvent};
use crate::error::Result;
use crate::input::map_key_event;
use crate::paths::LocalImportPaths;
use crate::ports::{SelectionStatus, SelectionWatcherPort, StaticSelectionWatcher};
use operettui_core::domain::SelectionIdentity;
use operettui_core::service::{Inventory, Target, VpnService};

/// Runtime knobs for the interactive runner, supplied by the composition root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunnerOptions {
    pub refresh_interval: Duration,
    pub log_level: u8,
}

const UI_TICK_INTERVAL: Duration = Duration::from_millis(500);
const LOG_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

struct TerminalGuard {
    terminal: ratatui::DefaultTerminal,
}

impl TerminalGuard {
    fn new() -> Self {
        Self {
            terminal: ratatui::init(),
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        ratatui::restore();
    }
}

/// Runs the interactive Ratatui event loop until the user quits or a termination signal arrives.
pub async fn run(options: RunnerOptions, vpn: VpnService) -> Result<()> {
    run_with_watcher(options, vpn, Arc::new(StaticSelectionWatcher)).await
}

struct ActiveLogTask {
    session_id: operettui_core::domain::SessionId,
    stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
    handle: JoinHandle<()>,
}

impl ActiveLogTask {
    fn signal_stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }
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

    fn is_active_for(&self, session_id: &operettui_core::domain::SessionId) -> bool {
        self.active.as_ref().is_some_and(|current| {
            &current.session_id == session_id && !current.handle.is_finished()
        })
    }

    fn stop_active(&mut self) {
        self.reap_finished();
        if let Some(mut task) = self.active.take() {
            task.signal_stop();
            if !task.handle.is_finished() {
                self.retiring.push(task.handle);
            }
        }
    }

    fn replace(&mut self, task: ActiveLogTask) {
        self.stop_active();
        self.active = Some(task);
    }

    async fn shutdown_all(&mut self, timeout: Duration) {
        self.stop_active();
        let handles = std::mem::take(&mut self.retiring);
        if !handles.is_empty() {
            let _ = tokio::time::timeout(timeout, futures::future::join_all(handles)).await;
        }
    }
}

/// Runs the interactive Ratatui event loop with an external backend selection watcher.
pub async fn run_with_watcher(
    options: RunnerOptions,
    vpn: VpnService,
    watcher: Arc<dyn SelectionWatcherPort>,
) -> Result<()> {
    let mut guard = TerminalGuard::new();
    let mut app = App::with_import_paths(Arc::new(LocalImportPaths));
    app.set_capabilities(vpn.capabilities());
    let startup_identity = vpn.selection_identity();

    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<BackendEvent>();
    let mut log_tasks = LogTaskManager::default();

    let loop_result: Result<()> = async {
        let initial_cmds = {
            let mut cmds = vec![
                BackendCommand::FetchVersion,
                BackendCommand::ProbeCapabilities,
            ];
            cmds.extend(app.tick(Instant::now()));
            cmds
        };
        dispatch_commands_checked(
            &mut app,
            initial_cmds,
            &vpn,
            &options,
            &event_tx,
            &mut log_tasks,
            watcher.as_ref(),
            &startup_identity,
            Instant::now(),
        );

        let mut term_events = EventStream::new();
        let mut refresh_ticker = tokio::time::interval(options.refresh_interval);
        refresh_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Skip immediate first tick since initial RefreshAll was already dispatched.
        refresh_ticker.tick().await;

        let mut ui_ticker = tokio::time::interval(UI_TICK_INTERVAL);
        ui_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        #[cfg(unix)]
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        #[cfg(not(unix))]
        let mut sigterm = ();

        guard
            .terminal
            .draw(|frame| crate::ui::render(frame, &app))?;

        loop {
            if app.should_quit() {
                break;
            }

            let mut needs_redraw = false;

            tokio::select! {
                maybe_term = term_events.next() => {
                    match maybe_term {
                        Some(Ok(Event::Key(key))) => {
                            let cmds = app.handle_key(map_key_event(key));
                            let _ = dispatch_commands_checked(
                                &mut app,
                                cmds,
                                &vpn,
                                &options,
                                &event_tx,
                                &mut log_tasks,
                                watcher.as_ref(),
                                &startup_identity,
                                Instant::now(),
                            );
                            needs_redraw = true;
                        }
                        Some(Ok(Event::Resize(_, _))) => {
                            needs_redraw = true;
                        }
                        Some(Ok(_)) => {}
                        Some(Err(err)) => {
                            return Err(err.into());
                        }
                        None => {
                            app.request_quit();
                        }
                    }
                }
                maybe_backend = event_rx.recv() => {
                    if let Some(event) = maybe_backend {
                        let cmds = app.apply_backend_event(event, Instant::now());
                        let _ = dispatch_commands_checked(
                            &mut app,
                            cmds,
                            &vpn,
                            &options,
                            &event_tx,
                            &mut log_tasks,
                            watcher.as_ref(),
                            &startup_identity,
                            Instant::now(),
                        );
                        needs_redraw = true;
                    }
                }
                _ = refresh_ticker.tick() => {
                    let now = Instant::now();
                    if app.selection_changed().is_none()
                        && handle_selection_status(
                            &mut app,
                            watcher.check_selection(&startup_identity),
                            &mut log_tasks,
                            now,
                        )
                    {
                        needs_redraw = true;
                    } else {
                        let cmds = app.tick(now);
                        if !cmds.is_empty() {
                            let changed = dispatch_commands_checked(
                                &mut app,
                                cmds,
                                &vpn,
                                &options,
                                &event_tx,
                                &mut log_tasks,
                                watcher.as_ref(),
                                &startup_identity,
                                now,
                            );
                            if changed || !app.should_quit() {
                                needs_redraw = true;
                            }
                        }
                    }
                }
                _ = ui_ticker.tick() => {
                    log_tasks.reap_finished();
                    let had_toast = app.toast().is_some();
                    app.expire_toast(Instant::now());
                    if had_toast && app.toast().is_none() {
                        needs_redraw = true;
                    }
                }
                _ = tokio::signal::ctrl_c() => {
                    app.request_quit();
                }
                () = wait_sigterm(&mut sigterm) => {
                    app.request_quit();
                }
            }

            if app.should_quit() {
                break;
            }

            if needs_redraw {
                guard
                    .terminal
                    .draw(|frame| crate::ui::render(frame, &app))?;
            }
        }

        Ok(())
    }
    .await;

    drop(guard);
    log_tasks.shutdown_all(LOG_SHUTDOWN_TIMEOUT).await;
    loop_result
}

#[cfg(unix)]
async fn wait_sigterm(signal: &mut tokio::signal::unix::Signal) {
    signal.recv().await;
}

#[cfg(not(unix))]
async fn wait_sigterm(_signal: &mut ()) {
    std::future::pending::<()>().await;
}

fn handle_selection_status(
    app: &mut App,
    status: SelectionStatus,
    log_tasks: &mut LogTaskManager,
    now: Instant,
) -> bool {
    let msg = match status {
        SelectionStatus::Unchanged => return false,
        SelectionStatus::Changed { backend_kind, .. } => format!(
            "Active backend changed to `{backend_kind}`. Polling and logs stopped; restart OperetTUI to use the new backend."
        ),
        SelectionStatus::Invalid { message } => format!(
            "Backend configuration is invalid: {message}. Polling and logs stopped; fix config and restart OperetTUI."
        ),
    };
    log_tasks.stop_active();
    let _ = app.mark_selection_changed(msg, now);
    true
}

#[allow(clippy::too_many_arguments)]
fn dispatch_commands_checked(
    app: &mut App,
    commands: Vec<BackendCommand>,
    vpn: &VpnService,
    options: &RunnerOptions,
    tx: &mpsc::UnboundedSender<BackendEvent>,
    log_tasks: &mut LogTaskManager,
    watcher: &dyn SelectionWatcherPort,
    startup_identity: &SelectionIdentity,
    now: Instant,
) -> bool {
    let needs_check = commands
        .iter()
        .any(|cmd| !matches!(cmd, BackendCommand::AttachLogs { session_id: None }));
    if needs_check {
        if app.selection_changed().is_some() {
            return false;
        }
        if handle_selection_status(
            app,
            watcher.check_selection(startup_identity),
            log_tasks,
            now,
        ) {
            return true;
        }
    }
    dispatch_commands(commands, vpn, options, tx, log_tasks);
    false
}

fn dispatch_commands(
    commands: Vec<BackendCommand>,
    vpn: &VpnService,
    options: &RunnerOptions,
    tx: &mpsc::UnboundedSender<BackendEvent>,
    log_tasks: &mut LogTaskManager,
) {
    for cmd in commands {
        match cmd {
            BackendCommand::FetchVersion => {
                let vpn = vpn.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let res = vpn.version().await;
                    let _ = tx.send(BackendEvent::VersionLoaded(res));
                });
            }
            BackendCommand::ProbeCapabilities => {
                let vpn = vpn.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let probe = vpn.probe().await;
                    let _ = tx.send(BackendEvent::CapabilitiesLoaded(probe.capabilities));
                });
            }
            BackendCommand::RefreshAll {
                selected_session_id,
            } => {
                let vpn = vpn.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let Inventory { configs, sessions } = vpn.inventory().await;
                    let stats = match (&selected_session_id, &sessions) {
                        (Some(id), Ok(list))
                            if vpn.capabilities().session_stats
                                && list.iter().any(|s| &s.id == id) =>
                        {
                            let res = vpn.session_stats(id).await;
                            Some((id.clone(), res))
                        }
                        _ => None,
                    };
                    let _ = tx.send(BackendEvent::SnapshotLoaded {
                        configs,
                        sessions,
                        stats,
                    });
                });
            }
            BackendCommand::StartSession {
                config_id,
                config_name,
            } => {
                let vpn = vpn.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let result = vpn
                        .start_session(Target::Id(&config_id))
                        .await
                        .map(|(_, outcome)| outcome);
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
                let vpn = vpn.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let verb = match action.label() {
                        "pause" => "Pause",
                        "resume" => "Resume",
                        "restart" => "Restart",
                        "disconnect" => "Disconnect",
                        other => other,
                    };
                    let result = vpn
                        .manage_session(Target::Id(&session_id), action)
                        .await
                        .map(|(_, outcome)| outcome);
                    let _ = tx.send(BackendEvent::ActionFinished {
                        description: format!("{verb} {config_name}"),
                        result,
                    });
                });
            }
            BackendCommand::ImportConfig { request } => {
                let vpn = vpn.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let result = vpn.import_config(&request).await;
                    if matches!(
                        &result,
                        Err(operettui_core::error::Error::UnsupportedOperation { .. })
                    ) {
                        let _ = tx.send(BackendEvent::CapabilitiesLoaded(vpn.capabilities()));
                    }
                    let _ = tx.send(BackendEvent::ConfigImported { result });
                });
            }
            BackendCommand::RemoveConfig {
                config_id,
                config_name,
            } => {
                let vpn = vpn.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let result = vpn
                        .remove_config(Target::Id(&config_id))
                        .await
                        .map(|(_, outcome)| outcome);
                    let _ = tx.send(BackendEvent::ActionFinished {
                        description: format!("Remove {config_name}"),
                        result,
                    });
                });
            }
            BackendCommand::AttachLogs { session_id } => {
                if session_id
                    .as_ref()
                    .is_some_and(|id| log_tasks.is_active_for(id))
                {
                    continue;
                }

                let Some(id) = session_id else {
                    log_tasks.stop_active();
                    continue;
                };

                let vpn = vpn.clone();
                let tx = tx.clone();
                let log_level = options.log_level;
                let target_id = id.clone();
                let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
                let handle = tokio::spawn(async move {
                    let stream_res = tokio::select! {
                        biased;
                        _ = &mut stop_rx => return,
                        res = vpn.stream_logs(&target_id, log_level) => res,
                    };
                    match stream_res {
                        Ok(mut stream) => {
                            let mut reason = None;
                            let mut stopped = false;
                            loop {
                                let maybe_result = tokio::select! {
                                    biased;
                                    _ = &mut stop_rx => {
                                        stopped = true;
                                        break;
                                    }
                                    next = stream.next() => next,
                                };
                                let Some(result) = maybe_result else {
                                    break;
                                };
                                let entry = match result {
                                    Ok(entry) => entry,
                                    Err(err) => {
                                        reason = Some(err.to_string());
                                        break;
                                    }
                                };
                                if tx
                                    .send(BackendEvent::LogReceived {
                                        session_id: target_id.clone(),
                                        entry,
                                    })
                                    .is_err()
                                {
                                    stopped = true;
                                    break;
                                }
                            }
                            stream.shutdown().await;
                            if !stopped {
                                let _ = tx.send(BackendEvent::LogStreamEnded {
                                    session_id: target_id,
                                    reason,
                                });
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(BackendEvent::LogStreamEnded {
                                session_id: target_id,
                                reason: Some(err.to_string()),
                            });
                        }
                    }
                });
                log_tasks.replace(ActiveLogTask {
                    session_id: id,
                    stop_tx: Some(stop_tx),
                    handle,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use operettui_core::backend::{LogStream, VpnBackend};
    use operettui_core::domain::{
        ActionOutcome, BackendCapabilities, ConfigId, ConfigProfile, ImportConfigRequest,
        ImportedConfig, Session, SessionAction, SessionId, SessionStats,
    };
    use operettui_core::error::Result as CoreResult;

    struct CountingBackend {
        calls: Arc<AtomicUsize>,
    }

    impl VpnBackend for CountingBackend {
        fn backend_name(&self) -> &'static str {
            "counting"
        }

        fn capabilities(&self) -> BackendCapabilities {
            BackendCapabilities::permissive()
        }

        fn version<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn std::future::Future<Output = CoreResult<String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok("v1".to_string()) })
        }

        fn list_configs<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<
            Box<
                dyn std::future::Future<Output = CoreResult<Vec<ConfigProfile>>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Vec::new()) })
        }

        fn list_sessions<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<Vec<Session>>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Vec::new()) })
        }

        fn session_stats<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _session_id: &'life1 SessionId,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<SessionStats>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(SessionStats::default()) })
        }

        fn start_session<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _config_id: &'life1 ConfigId,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<ActionOutcome>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(ActionOutcome {
                    message: "started".to_string(),
                })
            })
        }

        fn manage_session<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _session_id: &'life1 SessionId,
            _action: SessionAction,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<ActionOutcome>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(ActionOutcome {
                    message: "managed".to_string(),
                })
            })
        }

        fn stream_logs<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _session_id: &'life1 SessionId,
            _log_level: u8,
        ) -> Pin<Box<dyn std::future::Future<Output = CoreResult<LogStream>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(LogStream::new(futures::stream::empty())) })
        }

        fn import_config<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _req: &'life1 ImportConfigRequest,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<ImportedConfig>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(ImportedConfig {
                    id: ConfigId::new("/cfg/1"),
                    name: "cfg".to_string(),
                })
            })
        }

        fn remove_config<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _config_id: &'life1 ConfigId,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<ActionOutcome>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(ActionOutcome {
                    message: "removed".to_string(),
                })
            })
        }

        fn rename_config<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            _config_id: &'life1 ConfigId,
            _new_name: &'life2 str,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<ActionOutcome>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(ActionOutcome {
                    message: "renamed".to_string(),
                })
            })
        }
    }

    struct StubWatcher {
        status: Mutex<SelectionStatus>,
    }

    impl SelectionWatcherPort for StubWatcher {
        fn check_selection(&self, _startup_identity: &SelectionIdentity) -> SelectionStatus {
            self.status.lock().expect("lock status").clone()
        }
    }

    #[tokio::test]
    async fn dispatch_commands_checked_aborts_logs_and_skips_backend_on_changed() {
        let calls = Arc::new(AtomicUsize::new(0));
        let vpn = VpnService::new(Arc::new(CountingBackend {
            calls: Arc::clone(&calls),
        }));
        let startup_identity = vpn.selection_identity();
        let watcher = StubWatcher {
            status: Mutex::new(SelectionStatus::Changed {
                expected: startup_identity.clone(),
                actual: SelectionIdentity::new("v1:other"),
                backend_kind: "other".to_string(),
            }),
        };
        let options = RunnerOptions {
            refresh_interval: Duration::from_secs(1),
            log_level: 3,
        };
        let (tx, _rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let log_handle = tokio::spawn(async move {
            let _ = stop_rx.await;
        });
        let mut log_tasks = LogTaskManager {
            active: Some(ActiveLogTask {
                session_id: SessionId::new("/ses/1"),
                stop_tx: Some(stop_tx),
                handle: log_handle,
            }),
            retiring: Vec::new(),
        };
        let mut app = App::new();

        let cmds = vec![
            BackendCommand::RefreshAll {
                selected_session_id: None,
            },
            BackendCommand::StartSession {
                config_id: ConfigId::new("/cfg/1"),
                config_name: "Alpha".to_string(),
            },
            BackendCommand::ManageSession {
                session_id: SessionId::new("/ses/1"),
                config_name: "Alpha".to_string(),
                action: SessionAction::Pause,
            },
        ];

        let changed = dispatch_commands_checked(
            &mut app,
            cmds,
            &vpn,
            &options,
            &tx,
            &mut log_tasks,
            &watcher,
            &startup_identity,
            Instant::now(),
        );
        assert!(changed);
        assert!(log_tasks.active.is_none());
        assert!(
            app.selection_changed()
                .is_some_and(|m| m.contains("Active backend changed to `other`"))
        );
        tokio::task::yield_now().await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn dispatch_commands_checked_aborts_logs_and_skips_backend_on_invalid() {
        let calls = Arc::new(AtomicUsize::new(0));
        let vpn = VpnService::new(Arc::new(CountingBackend {
            calls: Arc::clone(&calls),
        }));
        let startup_identity = vpn.selection_identity();
        let watcher = StubWatcher {
            status: Mutex::new(SelectionStatus::Invalid {
                message: "parse error".to_string(),
            }),
        };
        let options = RunnerOptions {
            refresh_interval: Duration::from_secs(1),
            log_level: 3,
        };
        let (tx, _rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let log_handle = tokio::spawn(async move {
            let _ = stop_rx.await;
        });
        let mut log_tasks = LogTaskManager {
            active: Some(ActiveLogTask {
                session_id: SessionId::new("/ses/1"),
                stop_tx: Some(stop_tx),
                handle: log_handle,
            }),
            retiring: Vec::new(),
        };
        let mut app = App::new();

        let changed = dispatch_commands_checked(
            &mut app,
            vec![BackendCommand::RefreshAll {
                selected_session_id: None,
            }],
            &vpn,
            &options,
            &tx,
            &mut log_tasks,
            &watcher,
            &startup_identity,
            Instant::now(),
        );
        assert!(changed);
        assert!(log_tasks.active.is_none());
        assert!(
            app.selection_changed()
                .is_some_and(|m| m.contains("Backend configuration is invalid: parse error"))
        );
        tokio::task::yield_now().await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn probe_capabilities_updates_app_before_tagged_import() {
        struct ProbingBackend;

        impl VpnBackend for ProbingBackend {
            fn backend_name(&self) -> &'static str {
                "probing"
            }

            fn capabilities(&self) -> BackendCapabilities {
                BackendCapabilities::permissive()
            }

            fn probe<'life0, 'async_trait>(
                &'life0 self,
            ) -> Pin<
                Box<
                    dyn std::future::Future<Output = operettui_core::domain::BackendProbe>
                        + Send
                        + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                Self: 'async_trait,
            {
                let selection_identity = self.selection_identity();
                Box::pin(async move {
                    operettui_core::domain::BackendProbe {
                        backend: "probing",
                        selection_identity,
                        installed: true,
                        client_identity: Some("legacy".to_string()),
                        service_context: None,
                        runtime_ready: true,
                        readiness_error: None,
                        capabilities: BackendCapabilities {
                            import_tags: false,
                            ..BackendCapabilities::permissive()
                        },
                    }
                })
            }

            fn version<'life0, 'async_trait>(
                &'life0 self,
            ) -> Pin<Box<dyn std::future::Future<Output = CoreResult<String>> + Send + 'async_trait>>
            where
                'life0: 'async_trait,
                Self: 'async_trait,
            {
                Box::pin(async { Ok("legacy".to_string()) })
            }

            fn list_configs<'life0, 'async_trait>(
                &'life0 self,
            ) -> Pin<
                Box<
                    dyn std::future::Future<Output = CoreResult<Vec<ConfigProfile>>>
                        + Send
                        + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                Self: 'async_trait,
            {
                Box::pin(async { Ok(Vec::new()) })
            }

            fn list_sessions<'life0, 'async_trait>(
                &'life0 self,
            ) -> Pin<
                Box<
                    dyn std::future::Future<Output = CoreResult<Vec<Session>>>
                        + Send
                        + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                Self: 'async_trait,
            {
                Box::pin(async { Ok(Vec::new()) })
            }

            fn session_stats<'life0, 'life1, 'async_trait>(
                &'life0 self,
                _id: &'life1 SessionId,
            ) -> Pin<
                Box<
                    dyn std::future::Future<Output = CoreResult<SessionStats>>
                        + Send
                        + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                Self: 'async_trait,
            {
                Box::pin(async { Ok(SessionStats::default()) })
            }

            fn start_session<'life0, 'life1, 'async_trait>(
                &'life0 self,
                _id: &'life1 ConfigId,
            ) -> Pin<
                Box<
                    dyn std::future::Future<Output = CoreResult<ActionOutcome>>
                        + Send
                        + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                Self: 'async_trait,
            {
                unreachable!()
            }

            fn manage_session<'life0, 'life1, 'async_trait>(
                &'life0 self,
                _id: &'life1 SessionId,
                _action: SessionAction,
            ) -> Pin<
                Box<
                    dyn std::future::Future<Output = CoreResult<ActionOutcome>>
                        + Send
                        + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                Self: 'async_trait,
            {
                unreachable!()
            }

            fn stream_logs<'life0, 'life1, 'async_trait>(
                &'life0 self,
                _id: &'life1 SessionId,
                _level: u8,
            ) -> Pin<
                Box<dyn std::future::Future<Output = CoreResult<LogStream>> + Send + 'async_trait>,
            >
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                Self: 'async_trait,
            {
                Box::pin(async { Ok(LogStream::new(futures::stream::empty())) })
            }

            fn import_config<'life0, 'life1, 'async_trait>(
                &'life0 self,
                _req: &'life1 ImportConfigRequest,
            ) -> Pin<
                Box<
                    dyn std::future::Future<Output = CoreResult<ImportedConfig>>
                        + Send
                        + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                Self: 'async_trait,
            {
                unreachable!("import must be blocked by probed capability")
            }

            fn remove_config<'life0, 'life1, 'async_trait>(
                &'life0 self,
                _id: &'life1 ConfigId,
            ) -> Pin<
                Box<
                    dyn std::future::Future<Output = CoreResult<ActionOutcome>>
                        + Send
                        + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                Self: 'async_trait,
            {
                unreachable!()
            }

            fn rename_config<'life0, 'life1, 'life2, 'async_trait>(
                &'life0 self,
                _id: &'life1 ConfigId,
                _new_name: &'life2 str,
            ) -> Pin<
                Box<
                    dyn std::future::Future<Output = CoreResult<ActionOutcome>>
                        + Send
                        + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                'life2: 'async_trait,
                Self: 'async_trait,
            {
                unreachable!()
            }
        }

        #[derive(Debug)]
        struct AllowAllPaths;
        impl crate::ports::ImportPathPort for AllowAllPaths {
            fn home_dir(&self) -> Option<std::path::PathBuf> {
                None
            }
            fn resolve_path(&self, path: &std::path::Path) -> std::path::PathBuf {
                path.to_path_buf()
            }
            fn validate_import_file(
                &self,
                _path: &std::path::Path,
            ) -> std::result::Result<(), String> {
                Ok(())
            }
            fn complete_path(&self, _input: &str) -> std::result::Result<Vec<String>, String> {
                Ok(Vec::new())
            }
            fn path_is_dir(&self, _path: &std::path::Path) -> bool {
                false
            }
        }

        let vpn = VpnService::new(Arc::new(ProbingBackend));
        let mut app = App::with_import_paths(Arc::new(AllowAllPaths));
        app.set_capabilities(vpn.capabilities());
        assert!(app.capabilities().import_tags);

        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut log_tasks = LogTaskManager::default();
        let options = RunnerOptions {
            refresh_interval: Duration::from_secs(1),
            log_level: 3,
        };
        dispatch_commands(
            vec![BackendCommand::ProbeCapabilities],
            &vpn,
            &options,
            &tx,
            &mut log_tasks,
        );
        let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("probe event in time")
            .expect("probe event present");
        let _ = app.apply_backend_event(event, Instant::now());
        assert!(!app.capabilities().import_tags);

        let mut modal = crate::app::ImportModal::new();
        modal.file_path = "/tmp/test.ovpn".to_string();
        modal.tags = "corp".to_string();
        app.set_import_modal(Some(modal));
        let cmds = app.handle_key(crate::key::KeyEvent::new(
            crate::key::KeyCode::Enter,
            crate::key::KeyModifiers::NONE,
        ));
        assert_eq!(cmds, Vec::<BackendCommand>::new());
        assert!(
            app.import_modal()
                .and_then(|m| m.validation_error.as_deref())
                .is_some_and(|e| e.contains("--tag"))
        );
    }

    struct ShutdownHookBackend {
        a_done: Arc<std::sync::atomic::AtomicBool>,
        b_done: Arc<std::sync::atomic::AtomicBool>,
        a_started: tokio::sync::mpsc::UnboundedSender<()>,
        b_started: tokio::sync::mpsc::UnboundedSender<()>,
    }

    impl VpnBackend for ShutdownHookBackend {
        fn backend_name(&self) -> &'static str {
            "shutdown-hook"
        }

        fn capabilities(&self) -> BackendCapabilities {
            BackendCapabilities::permissive()
        }

        fn version<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn std::future::Future<Output = CoreResult<String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok("v1".to_string()) })
        }

        fn list_configs<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<
            Box<
                dyn std::future::Future<Output = CoreResult<Vec<ConfigProfile>>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn list_sessions<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<Vec<Session>>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn session_stats<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _id: &'life1 SessionId,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<SessionStats>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(SessionStats::default()) })
        }

        fn start_session<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _id: &'life1 ConfigId,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<ActionOutcome>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            unreachable!()
        }

        fn manage_session<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _id: &'life1 SessionId,
            _action: SessionAction,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<ActionOutcome>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            unreachable!()
        }

        fn stream_logs<'life0, 'life1, 'async_trait>(
            &'life0 self,
            session_id: &'life1 SessionId,
            _level: u8,
        ) -> Pin<Box<dyn std::future::Future<Output = CoreResult<LogStream>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            let is_a = session_id.as_str() == "/ses/a";
            let flag = if is_a {
                Arc::clone(&self.a_done)
            } else {
                Arc::clone(&self.b_done)
            };
            let started = if is_a {
                self.a_started.clone()
            } else {
                self.b_started.clone()
            };
            Box::pin(async move {
                let _ = started.send(());
                Ok(LogStream::with_shutdown(
                    futures::stream::pending(),
                    || async move {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        flag.store(true, Ordering::SeqCst);
                    },
                ))
            })
        }

        fn import_config<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _req: &'life1 ImportConfigRequest,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<ImportedConfig>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            unreachable!()
        }

        fn remove_config<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _id: &'life1 ConfigId,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<ActionOutcome>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            unreachable!()
        }

        fn rename_config<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            _id: &'life1 ConfigId,
            _new_name: &'life2 str,
        ) -> Pin<
            Box<dyn std::future::Future<Output = CoreResult<ActionOutcome>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn log_tasks_shutdown_all_awaits_retiring_and_active_after_session_switch() {
        let a_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let b_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (a_tx, mut a_rx) = mpsc::unbounded_channel();
        let (b_tx, mut b_rx) = mpsc::unbounded_channel();
        let vpn = VpnService::new(Arc::new(ShutdownHookBackend {
            a_done: Arc::clone(&a_done),
            b_done: Arc::clone(&b_done),
            a_started: a_tx,
            b_started: b_tx,
        }));
        let options = RunnerOptions {
            refresh_interval: Duration::from_secs(1),
            log_level: 3,
        };
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut log_tasks = LogTaskManager::default();

        dispatch_commands(
            vec![BackendCommand::AttachLogs {
                session_id: Some(SessionId::new("/ses/a")),
            }],
            &vpn,
            &options,
            &tx,
            &mut log_tasks,
        );
        a_rx.recv().await.expect("session A started");

        dispatch_commands(
            vec![BackendCommand::AttachLogs {
                session_id: Some(SessionId::new("/ses/b")),
            }],
            &vpn,
            &options,
            &tx,
            &mut log_tasks,
        );
        b_rx.recv().await.expect("session B started");

        assert_eq!(log_tasks.retiring.len(), 1);
        log_tasks.shutdown_all(Duration::from_secs(2)).await;
        assert!(
            a_done.load(Ordering::SeqCst),
            "session A shutdown must finish"
        );
        assert!(
            b_done.load(Ordering::SeqCst),
            "session B shutdown must finish"
        );
    }

    #[tokio::test]
    async fn selection_invalidation_retains_log_task_until_shutdown_all() {
        let a_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let b_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (a_tx, mut a_rx) = mpsc::unbounded_channel();
        let (b_tx, _b_rx) = mpsc::unbounded_channel();
        let vpn = VpnService::new(Arc::new(ShutdownHookBackend {
            a_done: Arc::clone(&a_done),
            b_done: Arc::clone(&b_done),
            a_started: a_tx,
            b_started: b_tx,
        }));
        let options = RunnerOptions {
            refresh_interval: Duration::from_secs(1),
            log_level: 3,
        };
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut log_tasks = LogTaskManager::default();
        let mut app = App::new();

        dispatch_commands(
            vec![BackendCommand::AttachLogs {
                session_id: Some(SessionId::new("/ses/a")),
            }],
            &vpn,
            &options,
            &tx,
            &mut log_tasks,
        );
        a_rx.recv().await.expect("session A started");

        let changed = handle_selection_status(
            &mut app,
            SelectionStatus::Invalid {
                message: "bad config".to_string(),
            },
            &mut log_tasks,
            Instant::now(),
        );
        assert!(changed);
        assert!(log_tasks.active.is_none());
        assert_eq!(log_tasks.retiring.len(), 1);

        log_tasks.shutdown_all(Duration::from_secs(2)).await;
        assert!(
            a_done.load(Ordering::SeqCst),
            "session A shutdown must finish"
        );
    }

    #[tokio::test]
    async fn log_tasks_shutdown_all_is_bounded_by_timeout() {
        let mut log_tasks = LogTaskManager::default();
        log_tasks.retiring.push(tokio::spawn(async {
            std::future::pending::<()>().await;
        }));

        let start = Instant::now();
        log_tasks.shutdown_all(Duration::from_millis(50)).await;
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}
