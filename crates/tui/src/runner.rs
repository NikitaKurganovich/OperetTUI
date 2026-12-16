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
use operettui_core::service::{Inventory, Target, VpnService};

/// Runtime knobs for the interactive runner, supplied by the composition root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunnerOptions {
    pub refresh_interval: Duration,
    pub log_level: u8,
}

const UI_TICK_INTERVAL: Duration = Duration::from_millis(500);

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
    let mut guard = TerminalGuard::new();
    let mut app = App::with_import_paths(Arc::new(LocalImportPaths));
    app.set_capabilities(vpn.capabilities());

    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<BackendEvent>();
    let mut active_log_task: Option<(operettui_core::domain::SessionId, JoinHandle<()>)> = None;

    let initial_cmds = {
        let mut cmds = vec![BackendCommand::FetchVersion];
        cmds.extend(app.tick(Instant::now()));
        cmds
    };
    dispatch_commands(
        initial_cmds,
        &vpn,
        &options,
        &event_tx,
        &mut active_log_task,
    );

    let mut term_events = EventStream::new();
    let mut refresh_ticker = tokio::time::interval(options.refresh_interval);
    refresh_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Skip immediate first tick since initial RefreshAll was already dispatched.
    refresh_ticker.tick().await;

    let mut ui_ticker = tokio::time::interval(UI_TICK_INTERVAL);
    ui_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    #[cfg(unix)]
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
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
                        dispatch_commands(cmds, &vpn, &options, &event_tx, &mut active_log_task);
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
                    dispatch_commands(cmds, &vpn, &options, &event_tx, &mut active_log_task);
                    needs_redraw = true;
                }
            }
            _ = refresh_ticker.tick() => {
                let cmds = app.tick(Instant::now());
                if !cmds.is_empty() {
                    dispatch_commands(cmds, &vpn, &options, &event_tx, &mut active_log_task);
                    needs_redraw = true;
                }
            }
            _ = ui_ticker.tick() => {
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

    if let Some((_, handle)) = active_log_task.take() {
        handle.abort();
    }

    Ok(())
}

#[cfg(unix)]
async fn wait_sigterm(signal: &mut tokio::signal::unix::Signal) {
    signal.recv().await;
}

#[cfg(not(unix))]
async fn wait_sigterm(_signal: &mut ()) {
    std::future::pending::<()>().await;
}

fn dispatch_commands(
    commands: Vec<BackendCommand>,
    vpn: &VpnService,
    options: &RunnerOptions,
    tx: &mpsc::UnboundedSender<BackendEvent>,
    active_log_task: &mut Option<(operettui_core::domain::SessionId, JoinHandle<()>)>,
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
                if let Some((current_path, handle)) = active_log_task.as_ref()
                    && session_id.as_ref() == Some(current_path)
                    && !handle.is_finished()
                {
                    continue;
                }

                if let Some((_, handle)) = active_log_task.take() {
                    handle.abort();
                }

                if let Some(id) = session_id {
                    let vpn = vpn.clone();
                    let tx = tx.clone();
                    let log_level = options.log_level;
                    let target_id = id.clone();
                    let handle = tokio::spawn(async move {
                        match vpn.stream_logs(&target_id, log_level).await {
                            Ok(mut stream) => {
                                let mut reason = None;
                                while let Some(result) = stream.next().await {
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
                                        break;
                                    }
                                }
                                let _ = tx.send(BackendEvent::LogStreamEnded {
                                    session_id: target_id,
                                    reason,
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(BackendEvent::LogStreamEnded {
                                    session_id: target_id,
                                    reason: Some(err.to_string()),
                                });
                            }
                        }
                    });
                    *active_log_task = Some((id, handle));
                }
            }
        }
    }
}
