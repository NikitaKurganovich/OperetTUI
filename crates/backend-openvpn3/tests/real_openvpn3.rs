#![cfg(target_os = "linux")]

use operettui_backend_openvpn3::cli_backend::CliBackend;
use operettui_core::backend::VpnBackend;

#[tokio::test]
#[ignore = "requires live openvpn3-linux installation and D-Bus services"]
async fn real_openvpn3_read_only_smoke() {
    let backend = CliBackend::new("openvpn3");
    let probe = backend.probe().await;
    println!("probe: {probe:#?}");
    assert!(probe.installed, "openvpn3 must be installed");
    assert!(
        probe.runtime_ready,
        "openvpn3 D-Bus services must be ready: {:?}",
        probe.readiness_error
    );
    assert!(!probe.capabilities.log_history);

    let version = backend.version().await.expect("version");
    println!("version: {version}");
    assert!(!version.trim().is_empty());

    let configs = backend.list_configs().await.expect("list_configs");
    println!("configs count: {}", configs.len());

    let sessions = backend.list_sessions().await.expect("list_sessions");
    println!("sessions count: {}", sessions.len());
    if let Some(session) = sessions.first() {
        let stats = backend
            .session_stats(&session.id)
            .await
            .expect("session_stats");
        println!(
            "stats for {}: bytes_in={}, bytes_out={}, extra_keys={}",
            session.id,
            stats.bytes_in,
            stats.bytes_out,
            stats.extra.len()
        );
    }
}
