//! Backend registry and composition-root factory wiring.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use operettui_backend_openvpn3::cli_backend::CliBackend;
use operettui_cli::error::{Error as CliError, Result as CliResult};
use operettui_core::backend::VpnBackend;
use operettui_core::domain::SelectionIdentity;
use operettui_core::service::VpnService;

use crate::config::{
    BackendSelectionConfig, DEFAULT_BACKEND_KIND, DEFAULT_OPENVPN3_EXECUTABLE, LoadedConfig,
    normalize_cli_executable_for_storage, resolve_executable_path, validate_executable_value,
    write_backend_selection,
};

/// Fully validated and resolved backend specification.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedBackendSpec {
    pub kind: String,
    pub configured_executable: PathBuf,
    pub resolved_executable: PathBuf,
    pub extra: BTreeMap<String, toml::Value>,
}

/// Factory for validating and constructing a single VPN backend adapter.
pub trait BackendFactory: Send + Sync {
    fn kind(&self) -> &'static str;
    fn default_executable(&self) -> PathBuf;
    fn validate_config(
        &self,
        config: &BackendSelectionConfig,
        config_dir: &Path,
    ) -> CliResult<ResolvedBackendSpec>;
    fn build(&self, spec: &ResolvedBackendSpec) -> CliResult<Arc<dyn VpnBackend>>;
    /// Optional lightweight identity calculation without instantiating subprocess runners.
    fn selection_identity(&self, spec: &ResolvedBackendSpec) -> CliResult<SelectionIdentity> {
        Ok(self.build(spec)?.selection_identity())
    }
}

/// Production factory for the `openvpn3-linux` CLI backend.
#[derive(Debug, Default)]
pub struct OpenVpn3LinuxFactory;

impl BackendFactory for OpenVpn3LinuxFactory {
    fn kind(&self) -> &'static str {
        DEFAULT_BACKEND_KIND
    }

    fn default_executable(&self) -> PathBuf {
        PathBuf::from(DEFAULT_OPENVPN3_EXECUTABLE)
    }

    fn validate_config(
        &self,
        config: &BackendSelectionConfig,
        config_dir: &Path,
    ) -> CliResult<ResolvedBackendSpec> {
        if let Some(key) = config.extra.keys().next() {
            return Err(CliError::InvalidConfig(format!(
                "unknown setting `{key}` in [backend] for backend `{}`",
                self.kind()
            )));
        }
        let configured_executable = config
            .executable
            .clone()
            .unwrap_or_else(|| self.default_executable());
        validate_executable_value(&configured_executable, "backend.executable")?;
        let resolved_executable = resolve_executable_path(&configured_executable, config_dir);
        Ok(ResolvedBackendSpec {
            kind: self.kind().to_string(),
            configured_executable,
            resolved_executable,
            extra: BTreeMap::new(),
        })
    }

    fn build(&self, spec: &ResolvedBackendSpec) -> CliResult<Arc<dyn VpnBackend>> {
        Ok(Arc::new(CliBackend::new(&spec.resolved_executable)))
    }
}

/// Registry mapping backend kind identifiers to their factories.
#[derive(Default)]
pub struct BackendRegistry {
    factories: BTreeMap<&'static str, Arc<dyn BackendFactory>>,
}

impl BackendRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a backend factory under its kind identifier.
    pub fn register(&mut self, factory: Arc<dyn BackendFactory>) {
        self.factories.insert(factory.kind(), factory);
    }

    /// Builds the production registry containing only compiled-in backends.
    #[must_use]
    pub fn production() -> Self {
        let mut registry = Self::new();
        registry.register(Arc::new(OpenVpn3LinuxFactory));
        registry
    }

    /// Returns all registered backend kind identifiers in sorted order.
    #[must_use]
    pub fn available_kinds(&self) -> Vec<&'static str> {
        self.factories.keys().copied().collect()
    }

    /// Validates and resolves the active backend specification from `loaded`.
    pub fn resolve(&self, loaded: &LoadedConfig) -> CliResult<ResolvedBackendSpec> {
        let factory = self.factory_for_config(&loaded.backend.kind)?;
        let config_dir = loaded
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        factory.validate_config(&loaded.backend, config_dir)
    }

    /// Computes the active selection identity without keeping an adapter alive.
    pub fn selection_identity_for(
        &self,
        loaded: &LoadedConfig,
    ) -> CliResult<(ResolvedBackendSpec, SelectionIdentity)> {
        let factory = self.factory_for_config(&loaded.backend.kind)?;
        let spec = self.resolve(loaded)?;
        let identity = factory.selection_identity(&spec)?;
        Ok((spec, identity))
    }

    /// Resolves and constructs only the active backend adapter.
    pub fn build_active(
        &self,
        loaded: &LoadedConfig,
    ) -> CliResult<(ResolvedBackendSpec, VpnService)> {
        let factory = self.factory_for_config(&loaded.backend.kind)?;
        let config_dir = loaded
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let spec = factory.validate_config(&loaded.backend, config_dir)?;
        let backend = factory.build(&spec)?;
        Ok((spec, VpnService::new(backend)))
    }

    /// Validates a new backend selection, persists it atomically, and builds only the new adapter.
    pub fn validate_and_save_selection(
        &self,
        config_path: &Path,
        kind: &str,
        executable: Option<PathBuf>,
        cwd: &Path,
    ) -> CliResult<(LoadedConfig, ResolvedBackendSpec, VpnService)> {
        let Some(factory) = self.factories.get(kind).cloned() else {
            return Err(CliError::InvalidInput(format!(
                "unknown backend `{kind}` (available: {})",
                self.available_kinds().join(", ")
            )));
        };

        let normalized_exe = match executable {
            Some(exe) => Some(normalize_cli_executable_for_storage(&exe, cwd)?),
            None => None,
        };

        let selection = BackendSelectionConfig {
            kind: kind.to_string(),
            executable: normalized_exe,
            extra: BTreeMap::new(),
        };
        let config_dir = config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let _ = factory.validate_config(&selection, config_dir)?;

        let loaded = write_backend_selection(config_path, &selection)?;
        let (spec, vpn) = self.build_active(&loaded)?;
        Ok((loaded, spec, vpn))
    }

    fn factory_for_config(&self, kind: &str) -> CliResult<Arc<dyn BackendFactory>> {
        self.factories.get(kind).cloned().ok_or_else(|| {
            CliError::InvalidConfig(format!(
                "unknown backend `{kind}` (available: {})",
                self.available_kinds().join(", ")
            ))
        })
    }
}
