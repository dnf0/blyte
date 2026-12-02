use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use blyte_agent::approval::{Approval, Approver};
use blyte_agent::redact::Redactor;
use blyte_agent::tools::{McpToolAccess, ToolOutcome};
use blyte_provider::ToolSpec;
use serde::Serialize;
use serde_json::{json, Value};

use super::client::McpClient;
use super::config::{
    add_user_server, load_config_file, load_configured_servers, remove_user_server,
    save_config_file, trust_store_path, user_config_path, ApprovalPolicy, ConfiguredServer,
    EnvLookup, OAuthClientConfig, ProjectTrustStore, ServerConfig, ServerSource, ServerTransport,
    TransportKind,
};
use super::oauth::{
    logout_server as oauth_logout_server, prepare_oauth_flow_with_config,
    refresh_access_token_with_config, resolve_bearer_token_with_config, McpAuthStore,
    DEFAULT_CALLBACK_TIMEOUT, DEFAULT_OAUTH_HTTP_TIMEOUT,
};
use super::protocol::{McpError, Tool, ToolCallResult};

const BUILTIN_TOOL_NAMES: &[&str] = &[
    "read",
    "write",
    "edit",
    "bash",
    "glob",
    "grep",
    "blyte",
    "surfaces",
    "tell",
    "publish",
    "land",
    "dispatch",
    MCP_LOAD_TOOLS_NAME,
];

pub const MCP_LOAD_TOOLS_NAME: &str = "mcp_load_tools";
pub const DEFERRED_TOOL_COUNT_THRESHOLD: usize = 10;
pub const DEFERRED_SCHEMA_BYTES_THRESHOLD: usize = 16 * 1024;
pub const MAX_LOADED_DEFERRED_TOOLS: usize = 16;
pub const MAX_QUERY_ACTIVATIONS: usize = 8;
const MAX_CATALOG_CHARS: usize = 6 * 1024;
const SUMMARY_DESC_MAX_CHARS: usize = 140;

const APPROVAL_ARGS_DISPLAY_MAX_CHARS: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "message", rename_all = "snake_case")]
pub enum ServerStatus {
    Connected,
    NeedsAuth,
    Disabled,
    UntrustedProject,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct McpToolInfo {
    pub server: String,
    pub name: String,
    pub exposed_name: String,
    pub description: Option<String>,
    pub input_schema: Value,
    pub read_only_hint: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpOAuthSnapshot {
    pub client_id: Option<String>,
    pub has_client_secret: bool,
    pub callback_port: Option<u16>,
    pub scopes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default)]
pub struct OAuthConfigPatch {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub clear_client_secret: bool,
    pub callback_port: Option<u16>,
    pub scopes: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct McpServerSnapshot {
    pub name: String,
    pub transport: String,
    pub target: String,
    pub source: ServerSource,
    pub enabled: bool,
    pub trusted: bool,
    pub approval: ApprovalPolicy,
    pub status: ServerStatus,
    pub tools: Vec<McpToolInfo>,
    pub auth_in_progress: bool,
    pub oauth: Option<McpOAuthSnapshot>,
}

struct ManagedServer {
    configured: ConfiguredServer,
    status: ServerStatus,
    client: Option<Arc<Mutex<McpClient>>>,
    tools: Vec<McpToolInfo>,
    last_www_authenticate: Option<String>,
    auth_in_progress: bool,
    generation: u64,
}

impl ManagedServer {
    fn from_configured(configured: ConfiguredServer) -> Self {
        let status = initial_status(&configured);
        Self {
            configured,
            status,
            client: None,
            tools: Vec::new(),
            last_www_authenticate: None,
            auth_in_progress: false,
            generation: 0,
        }
    }

    fn is_live_connected(&self) -> bool {
        self.configured.enabled
            && self.configured.trusted
            && matches!(self.status, ServerStatus::Connected)
            && self.client.is_some()
    }

    fn clear_connection(&mut self, status: ServerStatus) -> Option<Arc<Mutex<McpClient>>> {
        let old = self.client.take();
        self.tools.clear();
        self.status = status;
        old
    }

    fn snapshot(&self) -> McpServerSnapshot {
        let oauth = self
            .configured
            .config
            .oauth
            .as_ref()
            .map(|o| McpOAuthSnapshot {
                client_id: o.client_id.clone(),
                has_client_secret: o
                    .client_secret
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()),
                callback_port: o.callback_port,
                scopes: o.scopes.clone(),
            });
        McpServerSnapshot {
            name: self.configured.name.clone(),
            transport: self.configured.transport_kind.as_str().to_string(),
            target: self.configured.config.target_display(),
            source: self.configured.source,
            enabled: self.configured.enabled,
            trusted: self.configured.trusted,
            approval: self.configured.approval,
            status: self.status.clone(),
            tools: if self.is_live_connected() {
                self.tools.clone()
            } else {
                Vec::new()
            },
            auth_in_progress: self.auth_in_progress,
            oauth,
        }
    }
}

fn initial_status(configured: &ConfiguredServer) -> ServerStatus {
    if !configured.enabled {
        ServerStatus::Disabled
    } else if !configured.trusted {
        ServerStatus::UntrustedProject
    } else {
        ServerStatus::Error("disconnected".to_string())
    }
}

struct ManagerState {
    servers: BTreeMap<String, ManagedServer>,
    loaded_tools: Vec<String>,
}

impl ManagerState {
    fn live_tool_stats(&self) -> (usize, usize) {
        let mut count = 0usize;
        let mut bytes = 0usize;
        for srv in self.servers.values() {
            if !srv.is_live_connected() {
                continue;
            }
            for tool in &srv.tools {
                count += 1;
                bytes += tool.description.as_deref().map_or(0, str::len);
                bytes += serde_json::to_vec(&tool.input_schema).map_or(0, |v| v.len());
            }
        }
        (count, bytes)
    }

    fn should_defer_tools(&self) -> bool {
        let (count, bytes) = self.live_tool_stats();
        count > DEFERRED_TOOL_COUNT_THRESHOLD || bytes > DEFERRED_SCHEMA_BYTES_THRESHOLD
    }

    fn prune_loaded_tools(&mut self) {
        let live: HashSet<&str> = self
            .servers
            .values()
            .filter(|srv| srv.is_live_connected())
            .flat_map(|srv| srv.tools.iter().map(|t| t.exposed_name.as_str()))
            .collect();
        self.loaded_tools
            .retain(|name| live.contains(name.as_str()));
    }

    fn activate_loaded_tool(&mut self, exposed_name: &str) {
        self.loaded_tools
            .retain(|existing| existing != exposed_name);
        self.loaded_tools.push(exposed_name.to_string());
        while self.loaded_tools.len() > MAX_LOADED_DEFERRED_TOOLS {
            self.loaded_tools.remove(0);
        }
    }
}

pub struct McpManager {
    user_config_path: PathBuf,
    project_root: Option<PathBuf>,
    trust_store_path: PathBuf,
    auth_store_path: PathBuf,
    env_lookup: Option<EnvLookup>,
    http_timeout: Duration,
    callback_timeout: Duration,
    state: Mutex<ManagerState>,
}

impl McpManager {
    pub fn new(
        user_config_path: PathBuf,
        project_root: Option<PathBuf>,
        trust_store_path: PathBuf,
        auth_store_path: PathBuf,
    ) -> Result<Self, String> {
        let configured = load_configured_servers(
            &user_config_path,
            project_root.as_deref(),
            &trust_store_path,
        )
        .map_err(|e| e.to_string())?;
        let mut servers = BTreeMap::new();
        for srv in configured {
            servers.insert(srv.name.clone(), ManagedServer::from_configured(srv));
        }
        Ok(Self {
            user_config_path,
            project_root,
            trust_store_path,
            auth_store_path,
            env_lookup: None,
            http_timeout: DEFAULT_OAUTH_HTTP_TIMEOUT,
            callback_timeout: DEFAULT_CALLBACK_TIMEOUT,
            state: Mutex::new(ManagerState {
                servers,
                loaded_tools: Vec::new(),
            }),
        })
    }

    pub fn from_default_paths(project_root: Option<&Path>) -> Result<Self, String> {
        let user_path = user_config_path().map_err(|e| e.to_string())?;
        let trust_path = trust_store_path().map_err(|e| e.to_string())?;
        let auth_path = McpAuthStore::default_path().map_err(|e| e.to_string())?;
        Self::new(
            user_path,
            project_root.map(Path::to_path_buf),
            trust_path,
            auth_path,
        )
    }

    pub fn empty_in(base_dir: &Path) -> Self {
        Self {
            user_config_path: base_dir.join("mcp.json"),
            project_root: None,
            trust_store_path: base_dir.join("mcp-trust.json"),
            auth_store_path: base_dir.join("mcp-auth.json"),
            env_lookup: None,
            http_timeout: DEFAULT_OAUTH_HTTP_TIMEOUT,
            callback_timeout: DEFAULT_CALLBACK_TIMEOUT,
            state: Mutex::new(ManagerState {
                servers: BTreeMap::new(),
                loaded_tools: Vec::new(),
            }),
        }
    }

    pub fn with_env_lookup(mut self, lookup: EnvLookup) -> Self {
        self.env_lookup = Some(lookup);
        self
    }

    pub fn with_timeouts(mut self, http_timeout: Duration, callback_timeout: Duration) -> Self {
        self.http_timeout = http_timeout;
        self.callback_timeout = callback_timeout;
        self
    }

    pub fn auth_store_path(&self) -> &Path {
        &self.auth_store_path
    }

    pub fn user_config_path(&self) -> &Path {
        &self.user_config_path
    }

    pub fn trust_store_path(&self) -> &Path {
        &self.trust_store_path
    }

    fn configured_secret_pairs(&self) -> Vec<(String, String)> {
        let mut extra_pairs = Vec::new();
        if let Ok(guard) = self.state.lock() {
            let lookup = self.resolve_env_lookup().ok();
            for (name, srv) in &guard.servers {
                for (k, v) in &srv.configured.config.headers {
                    if !v.is_empty() {
                        extra_pairs.push((format!("MCP_HEADER_{name}_{k}"), v.clone()));
                    }
                    if let Some(ref env_lookup) = lookup {
                        if let Ok(expanded) = crate::mcp::config::expand_env_vars(v, env_lookup) {
                            if !expanded.is_empty() {
                                extra_pairs.push((format!("MCP_HEADER_EXP_{name}_{k}"), expanded));
                            }
                        }
                    }
                }
                for (k, v) in &srv.configured.config.env {
                    if !v.is_empty() {
                        extra_pairs.push((format!("MCP_ENV_{name}_{k}"), v.clone()));
                    }
                    if let Some(ref env_lookup) = lookup {
                        if let Ok(expanded) = crate::mcp::config::expand_env_vars(v, env_lookup) {
                            if !expanded.is_empty() {
                                extra_pairs.push((format!("MCP_ENV_EXP_{name}_{k}"), expanded));
                            }
                        }
                    }
                }
                if let Some(secret) = srv
                    .configured
                    .config
                    .oauth
                    .as_ref()
                    .and_then(|o| o.client_secret.as_deref())
                {
                    if !secret.is_empty() && !secret.contains("${") {
                        extra_pairs.push((format!("MCP_OAUTH_SECRET_{name}"), secret.to_string()));
                    }
                    if let Some(ref env_lookup) = lookup {
                        if let Ok(expanded) =
                            crate::mcp::config::expand_env_vars(secret, env_lookup)
                        {
                            if !expanded.is_empty() {
                                extra_pairs
                                    .push((format!("MCP_OAUTH_SECRET_EXP_{name}"), expanded));
                            }
                        }
                    }
                }
            }
        }
        extra_pairs
    }

    pub fn redact_text(&self, text: &str, root: &Path) -> String {
        let mut redacted = match apply_all_redactors(text, root, &self.auth_store_path) {
            Ok(redacted) => redacted,
            Err(e) => return format!("[redacted: {e}]"),
        };
        let extra_pairs = self.configured_secret_pairs();
        if !extra_pairs.is_empty() {
            redacted = Redactor::from_pairs(extra_pairs).apply(&redacted);
        }
        redacted
    }

    pub fn connect_all_in_background(self: &Arc<Self>) {
        let names: Vec<String> = {
            let guard = self.lock_state().unwrap_or_else(|e| panic!("{e}"));
            guard
                .servers
                .values()
                .filter(|s| s.configured.enabled && s.configured.trusted)
                .map(|s| s.configured.name.clone())
                .collect()
        };
        for name in names {
            let manager = Arc::clone(self);
            std::thread::spawn(move || {
                let _ = manager.connect_server(&name);
            });
        }
    }

    pub fn connect_all(&self) {
        let names: Vec<String> = {
            let guard = self.lock_state().unwrap_or_else(|e| panic!("{e}"));
            guard
                .servers
                .values()
                .filter(|s| s.configured.enabled && s.configured.trusted)
                .map(|s| s.configured.name.clone())
                .collect()
        };
        for name in names {
            let _ = self.connect_server(&name);
        }
    }

    pub fn list_servers(&self) -> Vec<McpServerSnapshot> {
        let guard = self.lock_state().unwrap_or_else(|e| panic!("{e}"));
        guard
            .servers
            .values()
            .map(ManagedServer::snapshot)
            .collect()
    }

    pub fn get_server(&self, name: &str) -> Option<McpServerSnapshot> {
        let guard = self.lock_state().unwrap_or_else(|e| panic!("{e}"));
        guard.servers.get(name).map(ManagedServer::snapshot)
    }

    pub fn list_tools(&self) -> Vec<McpToolInfo> {
        let guard = self.lock_state().unwrap_or_else(|e| panic!("{e}"));
        let mut out = Vec::new();
        for srv in guard.servers.values() {
            if srv.is_live_connected() {
                out.extend(srv.tools.iter().cloned());
            }
        }
        out
    }

    pub fn connect_server(&self, name: &str) -> Result<McpServerSnapshot, String> {
        let (configured, generation) = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            if !srv.configured.enabled {
                srv.generation = srv.generation.wrapping_add(1);
                srv.auth_in_progress = false;
                srv.client = None;
                srv.tools.clear();
                srv.status = ServerStatus::Disabled;
                let snapshot = srv.snapshot();
                guard.prune_loaded_tools();
                return Ok(snapshot);
            }
            if !srv.configured.trusted {
                srv.generation = srv.generation.wrapping_add(1);
                srv.auth_in_progress = false;
                srv.client = None;
                srv.tools.clear();
                srv.status = ServerStatus::UntrustedProject;
                let snapshot = srv.snapshot();
                guard.prune_loaded_tools();
                return Ok(snapshot);
            }
            srv.generation = srv.generation.wrapping_add(1);
            srv.auth_in_progress = false;
            (srv.configured.clone(), srv.generation)
        };

        let outcome = self.establish_connection(&configured);

        let mut guard = self.lock_state()?;
        let existing = existing_exposed_names(&guard.servers, name);
        let Some(srv) = guard.servers.get_mut(name) else {
            return Err(format!("MCP server '{name}' not found"));
        };
        if srv.generation != generation {
            return Ok(srv.snapshot());
        }
        match outcome {
            Ok((client, defs)) => {
                srv.client = Some(Arc::new(Mutex::new(client)));
                srv.status = ServerStatus::Connected;
                srv.last_www_authenticate = None;
                let assigned = assign_exposed_names(&srv.configured.name, &defs, &existing);
                srv.tools = assigned;
            }
            Err(ConnectFailure::NeedsAuth(www_auth)) => {
                srv.client = None;
                srv.tools.clear();
                srv.status = ServerStatus::NeedsAuth;
                srv.last_www_authenticate = www_auth;
            }
            Err(ConnectFailure::Error(msg)) => {
                srv.client = None;
                srv.tools.clear();
                srv.status = ServerStatus::Error(msg);
            }
        }
        let snapshot = srv.snapshot();
        guard.prune_loaded_tools();
        Ok(snapshot)
    }

    pub fn reconnect_server(&self, name: &str) -> Result<McpServerSnapshot, String> {
        let _ = self.disconnect_server(name)?;
        self.connect_server(name)
    }

    pub fn disconnect_server(&self, name: &str) -> Result<McpServerSnapshot, String> {
        let (old_client, snapshot) = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            srv.generation = srv.generation.wrapping_add(1);
            srv.auth_in_progress = false;
            let old = srv.client.take();
            srv.tools.clear();
            srv.status = if !srv.configured.enabled {
                ServerStatus::Disabled
            } else if !srv.configured.trusted {
                ServerStatus::UntrustedProject
            } else {
                ServerStatus::Error("disconnected".to_string())
            };
            let snapshot = srv.snapshot();
            guard.prune_loaded_tools();
            (old, snapshot)
        };
        drop(old_client);
        Ok(snapshot)
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<McpServerSnapshot, String> {
        let source = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            srv.configured.enabled = enabled;
            srv.configured.config.enabled = enabled;
            srv.configured.source
        };

        if source == ServerSource::User {
            let mut file = load_config_file(&self.user_config_path).map_err(|e| e.to_string())?;
            if let Some(entry) = file.mcp_servers.get_mut(name) {
                entry.enabled = enabled;
                save_config_file(&self.user_config_path, &file).map_err(|e| e.to_string())?;
            }
        }

        if enabled {
            self.connect_server(name)
        } else {
            self.disconnect_server(name)
        }
    }

    pub fn set_approval_policy(
        &self,
        name: &str,
        policy: ApprovalPolicy,
    ) -> Result<McpServerSnapshot, String> {
        let (source, snapshot) = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            srv.configured.approval = policy;
            srv.configured.config.approval = policy;
            (srv.configured.source, srv.snapshot())
        };

        if source == ServerSource::User {
            let mut file = load_config_file(&self.user_config_path).map_err(|e| e.to_string())?;
            if let Some(entry) = file.mcp_servers.get_mut(name) {
                entry.approval = policy;
                save_config_file(&self.user_config_path, &file).map_err(|e| e.to_string())?;
            }
        }
        Ok(snapshot)
    }

    pub fn trust_project_server(&self, name: &str) -> Result<McpServerSnapshot, String> {
        let project_root = self
            .project_root
            .as_deref()
            .ok_or_else(|| "no project root configured for this surface".to_string())?;
        let config = {
            let guard = self.lock_state()?;
            let Some(srv) = guard.servers.get(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            if srv.configured.source != ServerSource::Project {
                return Ok(srv.snapshot());
            }
            srv.configured.config.clone()
        };

        let mut trust_store =
            ProjectTrustStore::load(&self.trust_store_path).map_err(|e| e.to_string())?;
        trust_store
            .trust(project_root, name, &config)
            .map_err(|e| e.to_string())?;
        trust_store
            .save(&self.trust_store_path)
            .map_err(|e| e.to_string())?;

        let should_connect = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            srv.configured.trusted = true;
            srv.configured.enabled
        };

        if should_connect {
            self.connect_server(name)
        } else {
            self.get_server(name)
                .ok_or_else(|| format!("MCP server '{name}' not found"))
        }
    }

    pub fn add_server(
        &self,
        name: &str,
        config: ServerConfig,
        replace: bool,
    ) -> Result<McpServerSnapshot, String> {
        add_user_server(&self.user_config_path, name, config, replace)
            .map_err(|e| e.to_string())?;
        self.reload_config()?;
        let guard = self.lock_state()?;
        guard
            .servers
            .get(name)
            .map(ManagedServer::snapshot)
            .ok_or_else(|| format!("MCP server '{name}' not found after reload"))
    }

    pub fn remove_server(&self, name: &str) -> Result<(), String> {
        remove_user_server(&self.user_config_path, name).map_err(|e| e.to_string())?;
        let _ = oauth_logout_server(&self.auth_store_path, name);
        let old_client = {
            let mut guard = self.lock_state()?;
            let old = guard.servers.remove(name).and_then(|s| s.client);
            guard.prune_loaded_tools();
            old
        };
        drop(old_client);
        Ok(())
    }

    pub fn logout_server(&self, name: &str) -> Result<McpServerSnapshot, String> {
        let is_http = {
            let guard = self.lock_state()?;
            let Some(srv) = guard.servers.get(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            srv.configured.transport_kind == TransportKind::Http
        };
        if !is_http {
            return Err(format!(
                "MCP server '{name}' uses stdio transport and does not use OAuth authentication"
            ));
        }
        oauth_logout_server(&self.auth_store_path, name).map_err(|e| e.to_string())?;
        let (old_client, snapshot) = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            srv.generation = srv.generation.wrapping_add(1);
            srv.auth_in_progress = false;
            let old = srv.client.take();
            srv.tools.clear();
            srv.status = if !srv.configured.enabled {
                ServerStatus::Disabled
            } else if !srv.configured.trusted {
                ServerStatus::UntrustedProject
            } else {
                ServerStatus::NeedsAuth
            };
            let snapshot = srv.snapshot();
            guard.prune_loaded_tools();
            (old, snapshot)
        };
        drop(old_client);
        Ok(snapshot)
    }

    pub fn reload_config(&self) -> Result<Vec<McpServerSnapshot>, String> {
        let configured = load_configured_servers(
            &self.user_config_path,
            self.project_root.as_deref(),
            &self.trust_store_path,
        )
        .map_err(|e| e.to_string())?;

        let mut old_clients = Vec::new();
        let mut to_connect = Vec::new();

        {
            let mut guard = self.lock_state()?;
            let mut next = BTreeMap::new();
            for srv in configured {
                let name = srv.name.clone();
                let mut next_generation = 0u64;
                if let Some(mut existing) = guard.servers.remove(&name) {
                    if existing.configured == srv {
                        next.insert(name, existing);
                        continue;
                    }
                    next_generation = existing.generation.wrapping_add(1);
                    if let Some(c) = existing.client.take() {
                        old_clients.push(c);
                    }
                }
                let should_connect = srv.enabled && srv.trusted;
                let mut managed = ManagedServer::from_configured(srv);
                managed.generation = next_generation;
                next.insert(name.clone(), managed);
                if should_connect {
                    to_connect.push(name);
                }
            }
            for (_, mut removed) in std::mem::take(&mut guard.servers) {
                if let Some(c) = removed.client.take() {
                    old_clients.push(c);
                }
            }
            guard.servers = next;
            guard.prune_loaded_tools();
        }
        drop(old_clients);

        for name in to_connect {
            let _ = self.connect_server(&name);
        }
        let guard = self.lock_state()?;
        Ok(guard
            .servers
            .values()
            .map(ManagedServer::snapshot)
            .collect())
    }

    pub fn update_server_oauth(
        &self,
        name: &str,
        patch: OAuthConfigPatch,
    ) -> Result<McpServerSnapshot, String> {
        let (old_client, should_connect, should_logout) = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            if srv.configured.transport_kind != TransportKind::Http {
                return Err(format!(
                    "MCP server '{name}' uses stdio transport and does not support OAuth"
                ));
            }
            if srv.configured.source != ServerSource::User {
                return Err(format!(
                    "MCP server '{name}' is defined in project .mcp.json; edit that file to update OAuth settings"
                ));
            }

            let existing_oauth = srv.configured.config.oauth.clone();
            let existing_client_id = existing_oauth.as_ref().and_then(|o| o.client_id.clone());
            let existing_secret = existing_oauth
                .as_ref()
                .and_then(|o| o.client_secret.clone());

            let next_client_id = patch
                .client_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let next_secret = if patch.clear_client_secret {
                None
            } else if let Some(secret) = patch
                .client_secret
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                Some(secret)
            } else {
                existing_secret
            };
            let next_scopes = patch.scopes.and_then(|list| {
                let cleaned: Vec<String> = list
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if cleaned.is_empty() {
                    None
                } else {
                    Some(cleaned)
                }
            });

            let candidate = OAuthClientConfig {
                client_id: next_client_id.clone(),
                client_secret: next_secret,
                callback_port: patch.callback_port,
                scopes: next_scopes,
            };
            let next_oauth = if candidate.is_empty() {
                None
            } else {
                candidate.validate(name).map_err(|e| e.to_string())?;
                Some(candidate)
            };

            let mut file = load_config_file(&self.user_config_path).map_err(|e| e.to_string())?;
            let entry = file
                .mcp_servers
                .get_mut(name)
                .ok_or_else(|| format!("MCP server '{name}' not found in user config"))?;
            entry.oauth = next_oauth.clone();
            save_config_file(&self.user_config_path, &file).map_err(|e| e.to_string())?;

            let should_logout = existing_client_id != next_client_id || patch.clear_client_secret;
            srv.configured.config.oauth = next_oauth;
            srv.generation = srv.generation.wrapping_add(1);
            srv.auth_in_progress = false;
            let next_status = initial_status(&srv.configured);
            let old = srv.clear_connection(next_status);
            let should_connect = srv.configured.enabled && srv.configured.trusted;
            guard.prune_loaded_tools();
            (old, should_connect, should_logout)
        };
        drop(old_client);

        if should_logout {
            oauth_logout_server(&self.auth_store_path, name).map_err(|e| e.to_string())?;
        }

        if should_connect {
            self.connect_server(name)
        } else {
            self.get_server(name)
                .ok_or_else(|| format!("MCP server '{name}' not found"))
        }
    }

    pub fn start_oauth(self: &Arc<Self>, name: &str) -> Result<String, String> {
        let (server_url, www_auth, resolved_oauth, auth_generation) = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            if srv.configured.transport_kind != TransportKind::Http {
                return Err(format!(
                    "MCP server '{name}' uses stdio transport and does not support OAuth"
                ));
            }
            if !srv.configured.trusted {
                return Err(format!(
                    "MCP server '{name}' is an untrusted project server; trust it before authenticating"
                ));
            }
            if srv.auth_in_progress {
                return Err(format!(
                    "OAuth authentication is already in progress for MCP server '{name}'"
                ));
            }
            let lookup = self.resolve_env_lookup()?;
            let url = match srv
                .configured
                .resolve_transport(&lookup)
                .map_err(|e| e.to_string())?
            {
                ServerTransport::Http { url, .. } => url,
                ServerTransport::Stdio { .. } => {
                    return Err(format!(
                        "MCP server '{name}' uses stdio transport and does not support OAuth"
                    ));
                }
            };
            let resolved_oauth = srv
                .configured
                .resolve_oauth(&lookup)
                .map_err(|e| e.to_string())?;
            srv.generation = srv.generation.wrapping_add(1);
            srv.auth_in_progress = true;
            (
                url,
                srv.last_www_authenticate.clone(),
                resolved_oauth,
                srv.generation,
            )
        };

        let pending = match prepare_oauth_flow_with_config(
            &self.auth_store_path,
            name,
            &server_url,
            www_auth.as_deref(),
            resolved_oauth.as_ref(),
            self.http_timeout,
        ) {
            Ok(p) => p,
            Err(e) => {
                if let Ok(mut guard) = self.lock_state() {
                    if let Some(srv) = guard.servers.get_mut(name) {
                        if srv.generation == auth_generation {
                            srv.auth_in_progress = false;
                        }
                    }
                }
                return Err(e.to_string());
            }
        };

        let authorize_url = pending.authorize_url().to_string();

        let manager = Arc::clone(self);
        let server_name = name.to_string();
        let callback_timeout = self.callback_timeout;
        std::thread::spawn(move || {
            let result = pending.complete(callback_timeout);
            let (still_current, dropped_client) = {
                let Ok(mut guard) = manager.lock_state() else {
                    return;
                };
                match guard.servers.get_mut(&server_name) {
                    Some(srv) if srv.generation == auth_generation => {
                        srv.auth_in_progress = false;
                        let old = if let Err(ref err) = result {
                            if srv.configured.enabled && srv.configured.trusted {
                                srv.clear_connection(ServerStatus::Error(err.to_string()))
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        guard.prune_loaded_tools();
                        (true, old)
                    }
                    _ => (false, None),
                }
            };
            drop(dropped_client);
            if still_current && result.is_ok() {
                let _ = manager.connect_server(&server_name);
            }
        });

        Ok(authorize_url)
    }

    pub fn tool_access(
        self: &Arc<Self>,
        approver: Option<Arc<dyn Approver>>,
    ) -> Arc<dyn McpToolAccess> {
        Arc::new(SurfaceMcpTools {
            manager: Arc::clone(self),
            approver,
        })
    }

    fn resolve_env_lookup(&self) -> Result<EnvLookup, String> {
        match &self.env_lookup {
            Some(lookup) => Ok(lookup.clone()),
            None => EnvLookup::from_system().map_err(|e| e.to_string()),
        }
    }

    fn establish_connection(
        &self,
        configured: &ConfiguredServer,
    ) -> Result<(McpClient, Vec<Tool>), ConnectFailure> {
        let lookup = self.resolve_env_lookup().map_err(ConnectFailure::Error)?;
        let resolved = configured
            .resolve_transport(&lookup)
            .map_err(|e| ConnectFailure::Error(e.to_string()))?;
        let resolved_oauth = configured
            .resolve_oauth(&lookup)
            .map_err(|e| ConnectFailure::Error(e.to_string()))?;

        let mut bearer = None;
        let http_target = match &resolved {
            ServerTransport::Http { url, headers } if !has_authorization_header(headers) => {
                bearer = resolve_bearer_token_with_config(
                    &self.auth_store_path,
                    &configured.name,
                    url,
                    resolved_oauth.as_ref(),
                    self.http_timeout,
                )
                .ok()
                .flatten();
                Some(url.clone())
            }
            _ => None,
        };

        match connect_and_list(configured, &lookup, bearer, self.http_timeout) {
            Ok(res) => Ok(res),
            Err(McpError::NeedsAuth {
                www_authenticate, ..
            }) => {
                if let Some(url) = http_target {
                    if let Ok(refreshed) = refresh_access_token_with_config(
                        &self.auth_store_path,
                        &configured.name,
                        &url,
                        www_authenticate.as_deref(),
                        resolved_oauth.as_ref(),
                        self.http_timeout,
                    ) {
                        if let Some(new_token) = refreshed.access_token {
                            match connect_and_list(
                                configured,
                                &lookup,
                                Some(new_token),
                                self.http_timeout,
                            ) {
                                Ok(res) => return Ok(res),
                                Err(McpError::NeedsAuth {
                                    www_authenticate: retry_hdr,
                                    ..
                                }) => {
                                    return Err(ConnectFailure::NeedsAuth(retry_hdr));
                                }
                                Err(e) => return Err(ConnectFailure::Error(e.to_string())),
                            }
                        }
                    }
                }
                Err(ConnectFailure::NeedsAuth(www_authenticate))
            }
            Err(e) => Err(ConnectFailure::Error(e.to_string())),
        }
    }

    pub fn is_deferred_mode(&self) -> bool {
        let guard = self.lock_state().unwrap_or_else(|e| panic!("{e}"));
        guard.should_defer_tools()
    }

    pub fn loaded_tool_names(&self) -> Vec<String> {
        let guard = self.lock_state().unwrap_or_else(|e| panic!("{e}"));
        let mut names = guard.loaded_tools.clone();
        names.sort();
        names
    }

    pub fn tool_specs(&self) -> Vec<ToolSpec> {
        let guard = self.lock_state().unwrap_or_else(|e| panic!("{e}"));
        if !guard.should_defer_tools() {
            let mut specs = Vec::new();
            for srv in guard.servers.values() {
                if !srv.is_live_connected() {
                    continue;
                }
                for tool in &srv.tools {
                    specs.push(build_mcp_tool_spec(tool));
                }
            }
            specs.sort_by(|a, b| a.name.cmp(&b.name));
            return specs;
        }

        let mut specs = Vec::with_capacity(1 + guard.loaded_tools.len());
        specs.push(build_load_tools_spec(&guard));

        let loaded: HashSet<&str> = guard.loaded_tools.iter().map(String::as_str).collect();
        let mut loaded_specs = Vec::new();
        for srv in guard.servers.values() {
            if !srv.is_live_connected() {
                continue;
            }
            for tool in &srv.tools {
                if loaded.contains(tool.exposed_name.as_str()) {
                    loaded_specs.push(build_mcp_tool_spec(tool));
                }
            }
        }
        loaded_specs.sort_by(|a, b| a.name.cmp(&b.name));
        specs.extend(loaded_specs);
        specs
    }

    fn execute_load_tools(&self, args: &Value, root: &Path) -> ToolOutcome {
        let empty_map = serde_json::Map::new();
        let obj = match args {
            Value::Object(map) => map,
            Value::Null => &empty_map,
            _ => return ToolOutcome::err("mcp_load_tools expects a JSON object"),
        };

        let server_filter = match obj.get("server") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            Some(_) => return ToolOutcome::err("mcp_load_tools: 'server' must be a string"),
        };

        let mut requested_names: Vec<String> = Vec::new();
        match obj.get("names") {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) => {
                for item in items {
                    let Some(s) = item.as_str() else {
                        return ToolOutcome::err(
                            "mcp_load_tools: 'names' must be an array of strings",
                        );
                    };
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        requested_names.push(trimmed.to_string());
                    }
                }
            }
            Some(_) => {
                return ToolOutcome::err("mcp_load_tools: 'names' must be an array of strings");
            }
        }

        let raw_query = match obj.get("query") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.trim().to_string(),
            Some(_) => return ToolOutcome::err("mcp_load_tools: 'query' must be a string"),
        };
        let query_terms: Vec<String> = raw_query
            .split_whitespace()
            .map(|term| term.to_ascii_lowercase())
            .collect();

        if requested_names.is_empty() && query_terms.is_empty() && server_filter.is_none() {
            return ToolOutcome::err(
                "mcp_load_tools requires at least one of 'names', 'query', or 'server'",
            );
        }

        let mut guard = match self.lock_state() {
            Ok(g) => g,
            Err(e) => return ToolOutcome::err(e),
        };
        guard.prune_loaded_tools();

        let connected_servers: Vec<String> = guard
            .servers
            .values()
            .filter(|srv| srv.is_live_connected())
            .map(|srv| srv.configured.name.clone())
            .collect();

        if connected_servers.is_empty() {
            return ToolOutcome::ok("No connected MCP servers are available.");
        }

        if let Some(ref filter) = server_filter {
            let has_live_match = connected_servers
                .iter()
                .any(|name| server_matches_filter(name, filter));
            if !has_live_match {
                if let Some(srv) = guard
                    .servers
                    .values()
                    .find(|srv| server_matches_filter(&srv.configured.name, filter))
                {
                    let msg = unavailable_server_message(srv);
                    drop(guard);
                    return self.redact_outcome(ToolOutcome::err(msg), root);
                }
                return ToolOutcome::err(format!(
                    "MCP server '{filter}' is not connected. Connected servers: {}",
                    connected_servers.join(", ")
                ));
            }
        }

        let mut candidates: Vec<(McpToolInfo, ApprovalPolicy)> = Vec::new();
        for srv in guard.servers.values() {
            if !srv.is_live_connected() {
                continue;
            }
            if let Some(ref filter) = server_filter {
                if !server_matches_filter(&srv.configured.name, filter) {
                    continue;
                }
            }
            for tool in &srv.tools {
                candidates.push((tool.clone(), srv.configured.approval));
            }
        }
        candidates.sort_by(|a, b| a.0.exposed_name.cmp(&b.0.exposed_name));

        let mut selected: Vec<(McpToolInfo, ApprovalPolicy)> = Vec::new();
        let mut selected_names: HashSet<String> = HashSet::new();
        let mut not_found: Vec<String> = Vec::new();

        for req_name in &requested_names {
            let matched_indices = find_matching_tools_by_name(&candidates, req_name);
            if matched_indices.is_empty() {
                not_found.push(req_name.clone());
            } else {
                for idx in matched_indices {
                    let (ref tool, policy) = candidates[idx];
                    if selected_names.insert(tool.exposed_name.clone()) {
                        selected.push((tool.clone(), policy));
                    }
                }
            }
        }

        let mut truncated_matches = 0usize;
        if !query_terms.is_empty() || (requested_names.is_empty() && server_filter.is_some()) {
            let mut scored: Vec<(u8, usize)> = Vec::new();
            for (idx, (tool, _)) in candidates.iter().enumerate() {
                if selected_names.contains(&tool.exposed_name) {
                    continue;
                }
                if query_terms.is_empty() {
                    scored.push((0, idx));
                    continue;
                }
                let name_haystack = format!("{} {} {}", tool.server, tool.exposed_name, tool.name)
                    .to_ascii_lowercase();
                let full_haystack = format!(
                    "{} {}",
                    name_haystack,
                    tool.description
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                );
                if query_terms.iter().all(|t| full_haystack.contains(t)) {
                    let rank = if tool.exposed_name.eq_ignore_ascii_case(&raw_query)
                        || tool.name.eq_ignore_ascii_case(&raw_query)
                    {
                        0
                    } else if query_terms.iter().all(|t| name_haystack.contains(t)) {
                        1
                    } else {
                        2
                    };
                    scored.push((rank, idx));
                }
            }
            scored.sort_by(|a, b| {
                a.0.cmp(&b.0).then_with(|| {
                    candidates[a.1]
                        .0
                        .exposed_name
                        .cmp(&candidates[b.1].0.exposed_name)
                })
            });
            truncated_matches = scored.len().saturating_sub(MAX_QUERY_ACTIVATIONS);
            for (_, idx) in scored.into_iter().take(MAX_QUERY_ACTIVATIONS) {
                let (ref tool, policy) = candidates[idx];
                if selected_names.insert(tool.exposed_name.clone()) {
                    selected.push((tool.clone(), policy));
                }
            }
        }

        let prev_loaded = guard.loaded_tools.clone();
        for (tool, _) in &selected {
            guard.activate_loaded_tool(&tool.exposed_name);
        }
        let active_set: HashSet<&str> = guard.loaded_tools.iter().map(String::as_str).collect();
        let evicted: Vec<String> = prev_loaded
            .into_iter()
            .filter(|name| !active_set.contains(name.as_str()))
            .collect();
        let active_count = guard.loaded_tools.len();
        let active_selected: Vec<(McpToolInfo, ApprovalPolicy)> = selected
            .into_iter()
            .filter(|(tool, _)| active_set.contains(tool.exposed_name.as_str()))
            .collect();
        let dropped_from_request = selected_names.len().saturating_sub(active_selected.len());
        drop(guard);

        let mut lines = Vec::new();
        if active_selected.is_empty() {
            lines.push("No MCP tools were activated.".to_string());
        } else {
            lines.push(format!("Activated {} MCP tool(s):", active_selected.len()));
            let mut sorted_summary = active_selected;
            sorted_summary.sort_by(|a, b| a.0.exposed_name.cmp(&b.0.exposed_name));
            for (tool, policy) in &sorted_summary {
                lines.push(format!(
                    "- {} (server: {}, {}): {}",
                    tool.exposed_name,
                    tool.server,
                    approval_note(*policy, tool.read_only_hint),
                    first_line_summary(tool.description.as_deref())
                ));
            }
        }
        if !not_found.is_empty() {
            lines.push(format!("Not found: {}", not_found.join(", ")));
        }
        if truncated_matches > 0 {
            lines.push(format!(
                "Additional matches truncated: {truncated_matches} more tool(s) matched (limit is {MAX_QUERY_ACTIVATIONS} per search). Refine 'query' or pass exact 'names'."
            ));
        }
        if dropped_from_request > 0 {
            lines.push(format!(
                "LRU cap reached ({MAX_LOADED_DEFERRED_TOOLS} active tools max): {dropped_from_request} earlier requested tool(s) were evicted."
            ));
        }
        if !evicted.is_empty() {
            lines.push(format!(
                "Evicted from active set (LRU): {}",
                evicted.join(", ")
            ));
        }
        lines.push(format!(
            "Active deferred MCP tools: {active_count}/{MAX_LOADED_DEFERRED_TOOLS}. Full schemas are available on the next step."
        ));

        self.redact_outcome(ToolOutcome::ok(lines.join("\n")), root)
    }

    pub fn is_exposed_tool_parallel_safe(&self, exposed_name: &str) -> bool {
        if exposed_name == MCP_LOAD_TOOLS_NAME {
            return false;
        }
        let Ok(guard) = self.lock_state() else {
            return false;
        };
        for srv in guard.servers.values() {
            if !srv.is_live_connected() || srv.client.is_none() {
                continue;
            }
            if let Some(tool) = srv.tools.iter().find(|t| t.exposed_name == exposed_name) {
                let requires_approval = match srv.configured.approval {
                    ApprovalPolicy::Auto => false,
                    ApprovalPolicy::ReadOnly => tool.read_only_hint != Some(true),
                    ApprovalPolicy::Ask => true,
                };
                return !requires_approval && tool.read_only_hint == Some(true);
            }
        }
        false
    }

    pub fn execute_exposed_tool(
        &self,
        exposed_name: &str,
        args: &Value,
        root: &Path,
        approver: Option<&Arc<dyn Approver>>,
    ) -> Option<ToolOutcome> {
        if exposed_name == MCP_LOAD_TOOLS_NAME {
            return Some(self.execute_load_tools(args, root));
        }

        enum ExposedLookup {
            Connected(
                Box<ConfiguredServer>,
                Arc<Mutex<McpClient>>,
                McpToolInfo,
                u64,
            ),
            Unavailable(ToolOutcome),
            Unknown,
        }

        let lookup = {
            let guard = match self.lock_state() {
                Ok(g) => g,
                Err(e) => return Some(ToolOutcome::err(e)),
            };
            let mut hit = ExposedLookup::Unknown;
            for srv in guard.servers.values() {
                if !srv.is_live_connected() {
                    continue;
                }
                let Some(ref client) = srv.client else {
                    continue;
                };
                if let Some(tool) = srv.tools.iter().find(|t| t.exposed_name == exposed_name) {
                    hit = ExposedLookup::Connected(
                        Box::new(srv.configured.clone()),
                        Arc::clone(client),
                        tool.clone(),
                        srv.generation,
                    );
                    break;
                }
            }
            if matches!(hit, ExposedLookup::Unknown) {
                if let Some(server_seg) = exposed_name
                    .strip_prefix("mcp__")
                    .and_then(|rest| rest.split_once("__"))
                    .map(|(seg, _)| seg)
                {
                    for srv in guard.servers.values() {
                        if sanitize_name_segment(&srv.configured.name) == server_seg
                            && !srv.is_live_connected()
                        {
                            hit = ExposedLookup::Unavailable(ToolOutcome::err(
                                unavailable_server_message(srv),
                            ));
                            break;
                        }
                    }
                }
            }
            hit
        };

        let (configured, client, tool, generation) = match lookup {
            ExposedLookup::Connected(c, cl, t, g) => (c, cl, t, g),
            ExposedLookup::Unavailable(outcome) => {
                return Some(self.redact_outcome(outcome, root));
            }
            ExposedLookup::Unknown => return None,
        };

        let requires_approval = match configured.approval {
            ApprovalPolicy::Auto => false,
            ApprovalPolicy::ReadOnly => tool.read_only_hint != Some(true),
            ApprovalPolicy::Ask => true,
        };

        if requires_approval {
            if let Some(started_by) = blyte_agent::tools::blyte_started_by() {
                return Some(ToolOutcome::err(format!(
                    "cannot run MCP tool '{}/{}' that requires approval during a turn started by another surface ({started_by})",
                    tool.server, tool.name
                )));
            }
            let Some(approver) = approver else {
                return Some(ToolOutcome::err(format!(
                    "MCP tool '{}/{}' requires user approval, but no interactive approver is available",
                    tool.server, tool.name
                )));
            };
            let extra_pairs = self.configured_secret_pairs();
            let args_summary = match format_args_for_approval_with_extra(
                args,
                root,
                &self.auth_store_path,
                &extra_pairs,
            ) {
                Ok(summary) => summary,
                Err(e) => return Some(ToolOutcome::err(e)),
            };
            let command = format!("mcp {}/{} {}", tool.server, tool.name, args_summary);
            let reason = format!(
                "MCP tool '{}' on server '{}' requires approval (policy: {})",
                tool.name, tool.server, configured.approval
            );
            if approver.ask(&command, &reason) != Approval::Approved {
                return Some(ToolOutcome::err(format!(
                    "MCP tool '{}/{}' was denied by user",
                    tool.server, tool.name
                )));
            }
        }

        let call_result = {
            let mut client_guard = match client.lock() {
                Ok(g) => g,
                Err(_) => {
                    return Some(ToolOutcome::err(format!(
                        "MCP client lock for server '{}' is poisoned",
                        configured.name
                    )));
                }
            };
            client_guard.call_tool(&tool.name, args.clone())
        };
        let call_result = match call_result {
            Ok(res) => Ok(res),
            Err(McpError::NeedsAuth {
                www_authenticate, ..
            }) => self.retry_call_after_refresh(
                &configured,
                generation,
                &tool.name,
                args,
                www_authenticate,
            ),
            Err(e) => Err(e),
        };

        let raw_outcome = match call_result {
            Ok(res) => format_tool_call_result(&res),
            Err(McpError::NeedsAuth { .. }) => ToolOutcome::err(format!(
                "MCP server '{}' requires authentication; run `blyte mcp auth {}` or authenticate in Integrations",
                tool.server, tool.server
            )),
            Err(e) => ToolOutcome::err(format!("MCP tool '{}/{}' failed: {e}", tool.server, tool.name)),
        };

        Some(self.redact_outcome(raw_outcome, root))
    }

    fn redact_outcome(&self, mut outcome: ToolOutcome, root: &Path) -> ToolOutcome {
        let extra_pairs = self.configured_secret_pairs();
        match apply_all_redactors_with_extra(
            &outcome.content,
            root,
            &self.auth_store_path,
            &extra_pairs,
        ) {
            Ok(redacted) => {
                outcome.content = redacted;
                outcome
            }
            Err(e) => ToolOutcome::err(e),
        }
    }

    fn retry_call_after_refresh(
        &self,
        configured: &ConfiguredServer,
        generation: u64,
        tool_name: &str,
        args: &Value,
        www_authenticate: Option<String>,
    ) -> Result<ToolCallResult, McpError> {
        if configured.transport_kind == TransportKind::Http {
            if let Ok(lookup) = self.resolve_env_lookup() {
                if let Ok(ServerTransport::Http { url, headers }) =
                    configured.resolve_transport(&lookup)
                {
                    let resolved_oauth = configured.resolve_oauth(&lookup).ok().flatten();
                    if !has_authorization_header(&headers) {
                        if let Ok(refreshed) = refresh_access_token_with_config(
                            &self.auth_store_path,
                            &configured.name,
                            &url,
                            www_authenticate.as_deref(),
                            resolved_oauth.as_ref(),
                            self.http_timeout,
                        ) {
                            if let Some(new_token) = refreshed.access_token {
                                if let Ok((mut new_client, _)) = McpClient::connect_server(
                                    configured,
                                    &lookup,
                                    Some(new_token),
                                    self.http_timeout,
                                ) {
                                    let retry = new_client.call_tool(tool_name, args.clone());
                                    match retry {
                                        Err(McpError::NeedsAuth {
                                            www_authenticate: retry_www_auth,
                                            status,
                                        }) => {
                                            let mut guard =
                                                self.lock_state().map_err(McpError::Protocol)?;
                                            if let Some(srv) =
                                                guard.servers.get_mut(&configured.name)
                                            {
                                                if srv.generation == generation
                                                    && srv.configured.enabled
                                                    && srv.configured.trusted
                                                {
                                                    srv.client = None;
                                                    srv.tools.clear();
                                                    srv.status = ServerStatus::NeedsAuth;
                                                    srv.last_www_authenticate =
                                                        retry_www_auth.clone();
                                                }
                                            }
                                            guard.prune_loaded_tools();
                                            return Err(McpError::NeedsAuth {
                                                www_authenticate: retry_www_auth,
                                                status,
                                            });
                                        }
                                        other => {
                                            let new_arc = Arc::new(Mutex::new(new_client));
                                            let mut guard =
                                                self.lock_state().map_err(McpError::Protocol)?;
                                            if let Some(srv) =
                                                guard.servers.get_mut(&configured.name)
                                            {
                                                if srv.generation == generation
                                                    && srv.configured.enabled
                                                    && srv.configured.trusted
                                                {
                                                    srv.client = Some(new_arc);
                                                    srv.status = ServerStatus::Connected;
                                                    srv.last_www_authenticate = None;
                                                }
                                            }
                                            return other;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut guard = self.lock_state().map_err(McpError::Protocol)?;
        if let Some(srv) = guard.servers.get_mut(&configured.name) {
            if srv.generation == generation && srv.configured.enabled && srv.configured.trusted {
                srv.client = None;
                srv.tools.clear();
                srv.status = ServerStatus::NeedsAuth;
                srv.last_www_authenticate = www_authenticate.clone();
            }
        }
        guard.prune_loaded_tools();
        Err(McpError::NeedsAuth {
            www_authenticate,
            status: 401,
        })
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, ManagerState>, String> {
        self.state
            .lock()
            .map_err(|_| "MCP manager state lock is poisoned".to_string())
    }
}

struct SurfaceMcpTools {
    manager: Arc<McpManager>,
    approver: Option<Arc<dyn Approver>>,
}

impl McpToolAccess for SurfaceMcpTools {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        self.manager.tool_specs()
    }

    fn execute(&self, name: &str, args: &Value, root: &Path) -> Option<ToolOutcome> {
        self.manager
            .execute_exposed_tool(name, args, root, self.approver.as_ref())
    }

    fn is_parallel_safe(&self, name: &str) -> bool {
        self.manager.is_exposed_tool_parallel_safe(name)
    }
}

fn build_mcp_tool_spec(tool: &McpToolInfo) -> ToolSpec {
    let desc = match tool.description.as_deref() {
        Some(text) if !text.is_empty() => format!("[MCP: {}] {text}", tool.server),
        _ => format!("MCP tool '{}' from server '{}'.", tool.name, tool.server),
    };
    ToolSpec {
        name: tool.exposed_name.clone(),
        description: desc,
        parameters: tool.input_schema.clone(),
    }
}

fn build_load_tools_spec(state: &ManagerState) -> ToolSpec {
    ToolSpec {
        name: MCP_LOAD_TOOLS_NAME.to_string(),
        description: build_compact_catalog(state),
        parameters: json!({
            "type": "object",
            "properties": {
                "names": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Exact exposed MCP tool names (e.g. 'mcp__slack__slack_send_message') or short tool names (e.g. 'slack_send_message') to activate."
                },
                "query": {
                    "type": "string",
                    "description": "Case-insensitive whitespace-separated search terms matched against server name, exposed name, raw tool name, and description."
                },
                "server": {
                    "type": "string",
                    "description": "Optional MCP server name filter (e.g. 'notion' or 'slack')."
                }
            }
        }),
    }
}

fn build_compact_catalog(state: &ManagerState) -> String {
    let mut live_servers: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut total_tools = 0usize;
    for srv in state.servers.values() {
        if !srv.is_live_connected() {
            continue;
        }
        let mut names: Vec<&str> = srv.tools.iter().map(|t| t.exposed_name.as_str()).collect();
        names.sort_unstable();
        total_tools += names.len();
        live_servers.push((srv.configured.name.as_str(), names));
    }

    let server_word = if live_servers.len() == 1 {
        "server"
    } else {
        "servers"
    };
    let tool_word = if total_tools == 1 { "tool" } else { "tools" };
    let mut out = format!(
        "Load full JSON schemas for deferred MCP tools so they can be called in the next step. \
         Pass `names` (exact exposed names or short tool names), `query` (search terms), and/or \
         `server` to activate matching tools (up to {MAX_QUERY_ACTIVATIONS} per search, \
         {MAX_LOADED_DEFERRED_TOOLS} active at once).\n\n\
         Available MCP servers ({} {server_word}, {total_tools} {tool_word}):",
        live_servers.len()
    );

    let mut remaining_budget = MAX_CATALOG_CHARS.saturating_sub(out.len());
    for (idx, (server_name, tool_names)) in live_servers.iter().enumerate() {
        let servers_left = live_servers.len() - idx;
        let server_budget = remaining_budget / servers_left;
        let count = tool_names.len();
        let count_word = if count == 1 { "tool" } else { "tools" };
        let mut line = format!("\n- {server_name} ({count} {count_word})");
        if !tool_names.is_empty() {
            line.push_str(": ");
            let mut shown = 0usize;
            for (i, name) in tool_names.iter().enumerate() {
                let sep = if shown == 0 { "" } else { ", " };
                let remaining_after = tool_names.len() - (i + 1);
                let reserve = if remaining_after > 0 {
                    format!(", ... (+{remaining_after} more; search with server=\"{server_name}\")")
                        .len()
                } else {
                    0
                };
                if line.len() + sep.len() + name.len() + reserve <= server_budget {
                    line.push_str(sep);
                    line.push_str(name);
                    shown += 1;
                } else {
                    break;
                }
            }
            if shown < tool_names.len() {
                let omitted = tool_names.len() - shown;
                if shown > 0 {
                    line.push_str(&format!(
                        ", ... (+{omitted} more; search with server=\"{server_name}\")"
                    ));
                } else {
                    line.push_str(&format!(
                        "(+{omitted} tools; search with server=\"{server_name}\")"
                    ));
                }
            }
        }
        remaining_budget = remaining_budget.saturating_sub(line.len());
        out.push_str(&line);
    }

    out
}

fn unavailable_server_message(srv: &ManagedServer) -> String {
    match &srv.status {
        ServerStatus::NeedsAuth => format!(
            "MCP server '{}' requires authentication; run `blyte mcp auth {}` or authenticate in Integrations",
            srv.configured.name, srv.configured.name
        ),
        ServerStatus::Disabled => format!("MCP server '{}' is disabled", srv.configured.name),
        ServerStatus::UntrustedProject => format!(
            "MCP server '{}' is an untrusted project server; trust it in Integrations or via `blyte mcp trust {}`",
            srv.configured.name, srv.configured.name
        ),
        ServerStatus::Error(err) => {
            format!("MCP server '{}' is not connected: {err}", srv.configured.name)
        }
        ServerStatus::Connected => {
            format!("MCP server '{}' is not connected", srv.configured.name)
        }
    }
}

fn server_matches_filter(server_name: &str, filter: &str) -> bool {
    server_name.eq_ignore_ascii_case(filter)
        || sanitize_name_segment(server_name).eq_ignore_ascii_case(filter)
}

fn find_matching_tools_by_name(
    candidates: &[(McpToolInfo, ApprovalPolicy)],
    req_name: &str,
) -> Vec<usize> {
    let exact_exposed: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, (tool, _))| tool.exposed_name == req_name)
        .map(|(i, _)| i)
        .collect();
    if !exact_exposed.is_empty() {
        return exact_exposed;
    }

    let ci_exposed: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, (tool, _))| tool.exposed_name.eq_ignore_ascii_case(req_name))
        .map(|(i, _)| i)
        .collect();
    if !ci_exposed.is_empty() {
        return ci_exposed;
    }

    let exact_raw: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, (tool, _))| tool.name == req_name)
        .map(|(i, _)| i)
        .collect();
    if !exact_raw.is_empty() {
        return exact_raw;
    }

    candidates
        .iter()
        .enumerate()
        .filter(|(_, (tool, _))| {
            tool.name.eq_ignore_ascii_case(req_name)
                || sanitize_name_segment(&tool.name).eq_ignore_ascii_case(req_name)
        })
        .map(|(i, _)| i)
        .collect()
}

fn approval_note(policy: ApprovalPolicy, read_only_hint: Option<bool>) -> &'static str {
    let requires_approval = match policy {
        ApprovalPolicy::Auto => false,
        ApprovalPolicy::ReadOnly => read_only_hint != Some(true),
        ApprovalPolicy::Ask => true,
    };
    if requires_approval {
        "requires approval"
    } else if read_only_hint == Some(true) {
        "read-only, auto-run"
    } else {
        "auto-run"
    }
}

fn first_line_summary(description: Option<&str>) -> String {
    let Some(line) = description.and_then(|d| d.lines().map(str::trim).find(|l| !l.is_empty()))
    else {
        return "No description.".to_string();
    };
    if line.chars().count() <= SUMMARY_DESC_MAX_CHARS {
        line.to_string()
    } else {
        let prefix: String = line.chars().take(SUMMARY_DESC_MAX_CHARS - 3).collect();
        format!("{prefix}...")
    }
}

enum ConnectFailure {
    NeedsAuth(Option<String>),
    Error(String),
}

fn connect_and_list(
    configured: &ConfiguredServer,
    lookup: &EnvLookup,
    bearer_token: Option<String>,
    timeout: Duration,
) -> Result<(McpClient, Vec<Tool>), McpError> {
    let (mut client, _) = McpClient::connect_server(configured, lookup, bearer_token, timeout)?;
    let tools = client.list_tools()?;
    Ok((client, tools))
}

fn has_authorization_header(headers: &BTreeMap<String, String>) -> bool {
    headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("authorization"))
}

fn existing_exposed_names(
    servers: &BTreeMap<String, ManagedServer>,
    exclude_server: &str,
) -> HashSet<String> {
    let mut set: HashSet<String> = BUILTIN_TOOL_NAMES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    for (name, srv) in servers {
        if name == exclude_server {
            continue;
        }
        for t in &srv.tools {
            set.insert(t.exposed_name.clone());
        }
    }
    set
}

pub fn sanitize_name_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_underscore = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_underscore = false;
        } else if !prev_underscore {
            out.push('_');
            prev_underscore = true;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "tool".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn format_exposed_tool_name(
    server_name: &str,
    tool_name: &str,
    used: &mut HashSet<String>,
) -> String {
    let base = format!(
        "mcp__{}__{}",
        sanitize_name_segment(server_name),
        sanitize_name_segment(tool_name)
    );
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{base}_{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn assign_exposed_names(
    server_name: &str,
    defs: &[Tool],
    other_used: &HashSet<String>,
) -> Vec<McpToolInfo> {
    let mut used = other_used.clone();
    let mut out = Vec::with_capacity(defs.len());
    for def in defs {
        let exposed_name = format_exposed_tool_name(server_name, &def.name, &mut used);
        let input_schema = if def.input_schema.is_object() {
            def.input_schema.clone()
        } else {
            json!({ "type": "object", "properties": {} })
        };
        out.push(McpToolInfo {
            server: server_name.to_string(),
            name: def.name.clone(),
            exposed_name,
            description: def.description.clone(),
            input_schema,
            read_only_hint: def.annotations.as_ref().and_then(|a| a.read_only_hint),
        });
    }
    out
}

fn format_tool_call_result(result: &ToolCallResult) -> ToolOutcome {
    let rendered = result.text_content();
    let text = if rendered.is_empty() {
        if result.is_error {
            "MCP tool returned an error with no output".to_string()
        } else {
            "(no output)".to_string()
        }
    } else {
        rendered
    };
    if result.is_error {
        ToolOutcome::err(text)
    } else {
        ToolOutcome::ok(text)
    }
}

fn apply_all_redactors(text: &str, root: &Path, auth_store_path: &Path) -> Result<String, String> {
    apply_all_redactors_with_extra(text, root, auth_store_path, &[])
}

fn apply_all_redactors_with_extra(
    text: &str,
    root: &Path,
    auth_store_path: &Path,
    extra_pairs: &[(String, String)],
) -> Result<String, String> {
    let mut redacted = Redactor::for_root(root)
        .map_err(|e| format!("failed to initialize secret redactor: {e}"))?
        .apply(text);
    if let Ok(store) = McpAuthStore::load(auth_store_path) {
        let pairs = store.secret_pairs();
        if !pairs.is_empty() {
            redacted = Redactor::from_pairs(pairs).apply(&redacted);
        }
    }
    if !extra_pairs.is_empty() {
        redacted = Redactor::from_pairs(extra_pairs.to_vec()).apply(&redacted);
    }
    Ok(redacted)
}

#[cfg(test)]
fn redact_outcome(mut outcome: ToolOutcome, root: &Path, auth_store_path: &Path) -> ToolOutcome {
    match apply_all_redactors_with_extra(&outcome.content, root, auth_store_path, &[]) {
        Ok(redacted) => {
            outcome.content = redacted;
            outcome
        }
        Err(e) => ToolOutcome::err(e),
    }
}

#[cfg(test)]
fn format_args_for_approval<T: Serialize + ?Sized>(
    args: &T,
    root: &Path,
    auth_store_path: &Path,
) -> Result<String, String> {
    format_args_for_approval_with_extra(args, root, auth_store_path, &[])
}

fn format_args_for_approval_with_extra<T: Serialize + ?Sized>(
    args: &T,
    root: &Path,
    auth_store_path: &Path,
    extra_pairs: &[(String, String)],
) -> Result<String, String> {
    let compact = serde_json::to_string(args)
        .map_err(|e| format!("failed to serialize MCP tool arguments for approval: {e}"))?;
    let redacted = apply_all_redactors_with_extra(&compact, root, auth_store_path, extra_pairs)?;
    if redacted.chars().count() <= APPROVAL_ARGS_DISPLAY_MAX_CHARS {
        Ok(redacted)
    } else {
        let truncated: String = redacted
            .chars()
            .take(APPROVAL_ARGS_DISPLAY_MAX_CHARS)
            .collect();
        Ok(format!("{truncated}..."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gemini's `functionDeclarations[].parameters` is an OpenAPI subset: it rejects the whole
    /// request with 400 "Unknown name \"additionalProperties\"" if the schema carries that key.
    #[test]
    fn load_tools_schema_has_no_additional_properties() {
        let state = ManagerState {
            servers: BTreeMap::new(),
            loaded_tools: Vec::new(),
        };
        let spec = build_load_tools_spec(&state);
        let text = serde_json::to_string(&spec.parameters).unwrap();
        assert!(
            !text.contains("additionalProperties"),
            "mcp_load_tools parameters must not use additionalProperties: {text}"
        );
    }
    use std::panic::{catch_unwind, AssertUnwindSafe};

    struct FailingSerialize;

    impl Serialize for FailingSerialize {
        fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("cannot serialize args"))
        }
    }

    #[test]
    fn format_args_for_approval_returns_error_on_serialization_failure() {
        let td = tempfile::tempdir().unwrap();
        let err = format_args_for_approval(
            &FailingSerialize,
            td.path(),
            &td.path().join("mcp-auth.json"),
        )
        .unwrap_err();
        assert!(
            err.contains("failed to serialize MCP tool arguments"),
            "expected serialization error, got: {err}"
        );
    }

    #[test]
    fn poisoned_manager_state_lock_fails_with_error() {
        let td = tempfile::tempdir().unwrap();
        let manager = McpManager::new(
            td.path().join("mcp.json"),
            None,
            td.path().join("mcp-trust.json"),
            td.path().join("mcp-auth.json"),
        )
        .unwrap();

        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = manager.state.lock().unwrap();
            panic!("poison state mutex");
        }));

        let err = manager.connect_server("any").unwrap_err();
        assert!(
            err.contains("MCP manager state lock is poisoned"),
            "expected poisoned state lock error, got: {err}"
        );

        let outcome = manager
            .execute_exposed_tool("mcp__any__tool", &json!({}), td.path(), None)
            .expect("poisoned state lock should return an error outcome");
        assert!(outcome.is_error);
        assert!(
            outcome
                .content
                .contains("MCP manager state lock is poisoned"),
            "expected poisoned state lock outcome, got: {}",
            outcome.content
        );
    }

    #[test]
    fn poisoned_client_lock_fails_with_error() {
        let td = tempfile::tempdir().unwrap();
        let cfg_path = td.path().join("mcp.json");
        let server_cfg = ServerConfig::http(
            "http://127.0.0.1:1/mcp",
            BTreeMap::new(),
            ApprovalPolicy::Auto,
        );
        add_user_server(&cfg_path, "demo", server_cfg, false).unwrap();

        let manager = McpManager::new(
            cfg_path,
            None,
            td.path().join("mcp-trust.json"),
            td.path().join("mcp-auth.json"),
        )
        .unwrap();

        let client = McpClient::new(crate::mcp::http::StreamableHttpTransport::new(
            "http://127.0.0.1:1/mcp",
            BTreeMap::new(),
            None,
        ));
        let client_arc = Arc::new(Mutex::new(client));
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = client_arc.lock().unwrap();
            panic!("poison client mutex");
        }));

        {
            let mut guard = manager.state.lock().unwrap();
            let srv = guard.servers.get_mut("demo").unwrap();
            srv.client = Some(client_arc);
            srv.status = ServerStatus::Connected;
            srv.tools = vec![McpToolInfo {
                server: "demo".to_string(),
                name: "ping".to_string(),
                exposed_name: "mcp__demo__ping".to_string(),
                description: None,
                input_schema: json!({ "type": "object", "properties": {} }),
                read_only_hint: Some(true),
            }];
        }

        let outcome = manager
            .execute_exposed_tool("mcp__demo__ping", &json!({}), td.path(), None)
            .expect("poisoned client lock should return an error outcome");
        assert!(outcome.is_error);
        assert!(
            outcome
                .content
                .contains("MCP client lock for server 'demo' is poisoned"),
            "expected poisoned client lock error, got: {}",
            outcome.content
        );
    }

    #[test]
    fn apply_all_redactors_fails_closed_when_project_redactor_errors() {
        let td = tempfile::tempdir().unwrap();
        std::fs::create_dir(td.path().join(".env")).unwrap();
        let auth_store = td.path().join("mcp-auth.json");
        let secret = "super-sensitive-payload-12345";

        let err = apply_all_redactors(secret, td.path(), &auth_store)
            .expect_err("unreadable .env should fail closed");
        assert!(
            err.contains("secret redactor"),
            "expected redactor error, got: {err}"
        );
        assert!(!err.contains(secret));

        let outcome = redact_outcome(ToolOutcome::ok(secret), td.path(), &auth_store);
        assert!(outcome.is_error);
        assert!(!outcome.content.contains(secret));

        let approval_err = format_args_for_approval(
            &serde_json::json!({ "token": secret }),
            td.path(),
            &auth_store,
        )
        .expect_err("approval args formatting should fail closed");
        assert!(!approval_err.contains(secret));

        let manager = McpManager::new(
            td.path().join("mcp.json"),
            Some(td.path().to_path_buf()),
            td.path().join("mcp-trust.json"),
            auth_store,
        )
        .unwrap();
        let redacted_text = manager.redact_text(secret, td.path());
        assert!(!redacted_text.contains(secret));
        assert!(redacted_text.contains("redacted"));
    }
}
