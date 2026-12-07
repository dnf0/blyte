//! MCP server configuration (`mcpServers` JSON), `${ENV_VAR}` expansion, and project trust tracking.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Default transport kind for an MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
#[value(rename_all = "lowercase")]
pub enum TransportKind {
    Stdio,
    #[serde(alias = "streamable-http", alias = "streamable_http")]
    Http,
}

impl TransportKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
        }
    }
}

impl fmt::Display for TransportKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Tool approval policy for an MCP server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicy {
    #[default]
    #[value(name = "read_only")]
    ReadOnly,
    #[value(name = "auto")]
    Auto,
    #[value(name = "ask")]
    Ask,
}

impl ApprovalPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Auto => "auto",
            Self::Ask => "ask",
        }
    }
}

impl fmt::Display for ApprovalPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Per-tool approval override for an individual MCP tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
#[value(rename_all = "lowercase")]
pub enum ToolApprovalMode {
    Auto,
    Ask,
    Deny,
}

impl ToolApprovalMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }
}

impl fmt::Display for ToolApprovalMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Origin of a configured MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerSource {
    User,
    Project,
}

impl ServerSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

impl fmt::Display for ServerSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn default_enabled() -> bool {
    true
}

/// Optional pre-registered OAuth 2.1 client settings for a remote HTTP MCP server.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthClientConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
}

impl fmt::Debug for OAuthClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthClientConfig")
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("callback_port", &self.callback_port)
            .field("scopes", &self.scopes)
            .finish()
    }
}

/// Environment-expanded OAuth 2.1 client settings ready for an OAuth flow.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ResolvedOAuthClientConfig {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub callback_port: Option<u16>,
    pub scopes: Option<Vec<String>>,
}

impl fmt::Debug for ResolvedOAuthClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedOAuthClientConfig")
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("callback_port", &self.callback_port)
            .field("scopes", &self.scopes)
            .finish()
    }
}

impl OAuthClientConfig {
    /// Returns true when no OAuth client fields are set.
    pub fn is_empty(&self) -> bool {
        self.client_id
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
            && self
                .client_secret
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && self.callback_port.is_none()
            && self
                .scopes
                .as_ref()
                .is_none_or(|scopes| scopes.iter().all(|s| s.trim().is_empty()))
    }

    /// Validates OAuth client settings for `server_name`.
    pub fn validate(&self, server_name: &str) -> Result<(), McpConfigError> {
        if self.callback_port == Some(0) {
            return Err(McpConfigError::InvalidServer {
                name: server_name.to_string(),
                reason: "oauth.callback_port must be between 1 and 65535".to_string(),
            });
        }
        Ok(())
    }

    /// Expands `${ENV_VAR}` references in `client_id` and `client_secret`.
    pub fn resolve(
        &self,
        server_name: &str,
        env_lookup: &EnvLookup,
    ) -> Result<ResolvedOAuthClientConfig, McpConfigError> {
        let client_id = match self.client_id.as_deref() {
            Some(raw) if !raw.trim().is_empty() => {
                let expanded = expand_env_vars(raw.trim(), env_lookup)
                    .map_err(|err| err.with_context(server_name, "oauth.client_id"))?;
                let trimmed = expanded.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            _ => None,
        };
        let client_secret = match self.client_secret.as_deref() {
            Some(raw) if !raw.trim().is_empty() => {
                let expanded = expand_env_vars(raw.trim(), env_lookup)
                    .map_err(|err| err.with_context(server_name, "oauth.client_secret"))?;
                let trimmed = expanded.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            _ => None,
        };
        let scopes = self
            .scopes
            .as_ref()
            .map(|items| {
                items
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect::<Vec<_>>()
            })
            .filter(|items| !items.is_empty());
        Ok(ResolvedOAuthClientConfig {
            client_id,
            client_secret,
            callback_port: self.callback_port,
            scopes,
        })
    }
}

/// Standard `mcpServers.<name>` entry compatible with Claude Code / Cursor configs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "type")]
    pub transport: Option<TransportKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthClientConfig>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub approval: ApprovalPolicy,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_approvals: BTreeMap<String, ToolApprovalMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

impl ServerConfig {
    /// Creates a new stdio server configuration.
    pub fn stdio(
        command: impl Into<String>,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        approval: ApprovalPolicy,
    ) -> Self {
        Self {
            transport: Some(TransportKind::Stdio),
            command: Some(command.into()),
            args,
            env,
            url: None,
            headers: BTreeMap::new(),
            oauth: None,
            enabled: true,
            approval,
            tool_approvals: BTreeMap::new(),
            timeout_secs: None,
        }
    }

    /// Creates a new Streamable HTTP server configuration.
    pub fn http(
        url: impl Into<String>,
        headers: BTreeMap<String, String>,
        approval: ApprovalPolicy,
    ) -> Self {
        Self {
            transport: Some(TransportKind::Http),
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some(url.into()),
            headers,
            oauth: None,
            enabled: true,
            approval,
            tool_approvals: BTreeMap::new(),
            timeout_secs: None,
        }
    }

    /// Returns the configured per-server `tools/call` timeout, falling back to `default`.
    pub fn tool_call_timeout_or(&self, default: std::time::Duration) -> std::time::Duration {
        self.timeout_secs
            .map(std::time::Duration::from_secs)
            .unwrap_or(default)
    }

    /// Infers and validates the transport kind for this server entry.
    pub fn resolve_transport_kind(
        &self,
        server_name: &str,
    ) -> Result<TransportKind, McpConfigError> {
        let has_command = self
            .command
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty());
        let has_url = self.url.as_deref().is_some_and(|u| !u.trim().is_empty());

        let kind = match self.transport {
            Some(TransportKind::Stdio) => {
                if !has_command {
                    return Err(McpConfigError::InvalidServer {
                        name: server_name.to_string(),
                        reason: "stdio server must specify a non-empty 'command'".to_string(),
                    });
                }
                if has_url {
                    return Err(McpConfigError::InvalidServer {
                        name: server_name.to_string(),
                        reason: "stdio server cannot also specify 'url'".to_string(),
                    });
                }
                TransportKind::Stdio
            }
            Some(TransportKind::Http) => {
                if !has_url {
                    return Err(McpConfigError::InvalidServer {
                        name: server_name.to_string(),
                        reason: "http server must specify a non-empty 'url'".to_string(),
                    });
                }
                if has_command {
                    return Err(McpConfigError::InvalidServer {
                        name: server_name.to_string(),
                        reason: "http server cannot also specify 'command'".to_string(),
                    });
                }
                TransportKind::Http
            }
            None => match (has_command, has_url) {
                (true, true) => {
                    return Err(McpConfigError::InvalidServer {
                        name: server_name.to_string(),
                        reason: "server specifies both 'command' and 'url'; remove one or set 'transport'".to_string(),
                    });
                }
                (true, false) => TransportKind::Stdio,
                (false, true) => TransportKind::Http,
                (false, false) => {
                    return Err(McpConfigError::InvalidServer {
                        name: server_name.to_string(),
                        reason: "server must specify either 'command' or 'url'".to_string(),
                    });
                }
            },
        };

        if kind == TransportKind::Http {
            let url = self.url.as_deref().unwrap_or("");
            if !url.starts_with("http://") && !url.starts_with("https://") {
                return Err(McpConfigError::InvalidServer {
                    name: server_name.to_string(),
                    reason: format!("http server url must start with http:// or https://: {url}"),
                });
            }
            if let Some(oauth) = &self.oauth {
                if oauth.callback_port == Some(0) {
                    return Err(McpConfigError::InvalidServer {
                        name: server_name.to_string(),
                        reason: "oauth.callback_port must be between 1 and 65535".to_string(),
                    });
                }
            }
        } else if self.oauth.as_ref().is_some_and(|o| !o.is_empty()) {
            return Err(McpConfigError::InvalidServer {
                name: server_name.to_string(),
                reason: "stdio server cannot specify 'oauth'".to_string(),
            });
        }

        if self.timeout_secs == Some(0) {
            return Err(McpConfigError::InvalidServer {
                name: server_name.to_string(),
                reason: "timeout_secs must be greater than 0".to_string(),
            });
        }

        Ok(kind)
    }

    /// Computes a deterministic SHA-256 fingerprint of the server's executable definition and approval policy.
    pub fn trust_fingerprint(&self) -> String {
        let mut hasher = Sha256::new();
        let update_str = |h: &mut Sha256, s: &str| {
            h.update((s.len() as u64).to_be_bytes());
            h.update(s.as_bytes());
        };
        let update_opt_str = |h: &mut Sha256, opt: Option<&str>| match opt {
            Some(s) => {
                h.update([1u8]);
                update_str(h, s);
            }
            None => h.update([0u8]),
        };

        update_opt_str(&mut hasher, self.transport.map(|t| t.as_str()));
        update_opt_str(&mut hasher, self.command.as_deref());
        hasher.update((self.args.len() as u64).to_be_bytes());
        for arg in &self.args {
            update_str(&mut hasher, arg);
        }
        hasher.update((self.env.len() as u64).to_be_bytes());
        for (k, v) in &self.env {
            update_str(&mut hasher, k);
            update_str(&mut hasher, v);
        }
        update_opt_str(&mut hasher, self.url.as_deref());
        hasher.update((self.headers.len() as u64).to_be_bytes());
        for (k, v) in &self.headers {
            update_str(&mut hasher, k);
            update_str(&mut hasher, v);
        }
        update_str(&mut hasher, self.approval.as_str());
        if let Some(oauth) = &self.oauth {
            if !oauth.is_empty() {
                hasher.update([1u8]);
                update_opt_str(&mut hasher, oauth.client_id.as_deref());
                update_opt_str(&mut hasher, oauth.client_secret.as_deref());
                match oauth.callback_port {
                    Some(port) => {
                        hasher.update([1u8]);
                        hasher.update(port.to_be_bytes());
                    }
                    None => hasher.update([0u8]),
                }
                match &oauth.scopes {
                    Some(scopes) => {
                        hasher.update([1u8]);
                        hasher.update((scopes.len() as u64).to_be_bytes());
                        for scope in scopes {
                            update_str(&mut hasher, scope);
                        }
                    }
                    None => hasher.update([0u8]),
                }
            }
        }
        if !self.tool_approvals.is_empty() {
            hasher.update(b"tool_approvals");
            hasher.update((self.tool_approvals.len() as u64).to_be_bytes());
            for (tool_name, mode) in &self.tool_approvals {
                update_str(&mut hasher, tool_name);
                update_str(&mut hasher, mode.as_str());
            }
        }

        let digest = hasher.finalize();
        format!("{digest:x}")
    }

    /// Short display target (URL for HTTP, command + args for stdio).
    pub fn target_display(&self) -> String {
        if let Some(url) = &self.url {
            return url.clone();
        }
        if let Some(cmd) = &self.command {
            if self.args.is_empty() {
                return cmd.clone();
            }
            return format!("{cmd} {}", self.args.join(" "));
        }
        String::new()
    }
}

/// Top-level `mcp.json` / `.mcp.json` file format.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigFile {
    #[serde(rename = "mcpServers", default)]
    pub mcp_servers: BTreeMap<String, ServerConfig>,
}

/// Resolved, environment-expanded transport configuration ready to connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

/// A validated MCP server loaded from user or project configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredServer {
    pub name: String,
    pub source: ServerSource,
    pub source_path: PathBuf,
    pub enabled: bool,
    pub approval: ApprovalPolicy,
    pub trusted: bool,
    pub transport_kind: TransportKind,
    pub config: ServerConfig,
}

impl ConfiguredServer {
    /// Expands `${ENV_VAR}` references in `env` or `headers` and returns the concrete transport.
    pub fn resolve_transport(
        &self,
        env_lookup: &EnvLookup,
    ) -> Result<ServerTransport, McpConfigError> {
        match self.transport_kind {
            TransportKind::Stdio => {
                let command =
                    self.config
                        .command
                        .clone()
                        .ok_or_else(|| McpConfigError::InvalidServer {
                            name: self.name.clone(),
                            reason: "stdio server missing 'command'".to_string(),
                        })?;
                let mut expanded_env = BTreeMap::new();
                for (k, v) in &self.config.env {
                    let expanded = expand_env_vars(v, env_lookup)
                        .map_err(|err| err.with_context(&self.name, &format!("env.{k}")))?;
                    expanded_env.insert(k.clone(), expanded);
                }
                Ok(ServerTransport::Stdio {
                    command,
                    args: self.config.args.clone(),
                    env: expanded_env,
                })
            }
            TransportKind::Http => {
                let url = self
                    .config
                    .url
                    .clone()
                    .ok_or_else(|| McpConfigError::InvalidServer {
                        name: self.name.clone(),
                        reason: "http server missing 'url'".to_string(),
                    })?;
                let mut expanded_headers = BTreeMap::new();
                for (k, v) in &self.config.headers {
                    let expanded = expand_env_vars(v, env_lookup)
                        .map_err(|err| err.with_context(&self.name, &format!("headers.{k}")))?;
                    expanded_headers.insert(k.clone(), expanded);
                }
                Ok(ServerTransport::Http {
                    url,
                    headers: expanded_headers,
                })
            }
        }
    }

    /// Expands `${ENV_VAR}` references in configured OAuth client settings, if any.
    pub fn resolve_oauth(
        &self,
        env_lookup: &EnvLookup,
    ) -> Result<Option<ResolvedOAuthClientConfig>, McpConfigError> {
        match &self.config.oauth {
            Some(oauth) if !oauth.is_empty() => Ok(Some(oauth.resolve(&self.name, env_lookup)?)),
            _ => Ok(None),
        }
    }
}

/// Errors returned while loading, validating, expanding, or saving MCP configuration.
#[derive(Debug)]
pub enum McpConfigError {
    ConfigDirUnavailable,
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        message: String,
    },
    InvalidServer {
        name: String,
        reason: String,
    },
    MissingEnvVar {
        server: Option<String>,
        field: Option<String>,
        var: String,
    },
    InvalidEnvSyntax {
        server: Option<String>,
        field: Option<String>,
        detail: String,
    },
    EnvFile(String),
    DuplicateServer(String),
    ServerNotFound(String),
}

impl McpConfigError {
    fn with_context(self, server: &str, field: &str) -> Self {
        match self {
            Self::MissingEnvVar { var, .. } => Self::MissingEnvVar {
                server: Some(server.to_string()),
                field: Some(field.to_string()),
                var,
            },
            Self::InvalidEnvSyntax { detail, .. } => Self::InvalidEnvSyntax {
                server: Some(server.to_string()),
                field: Some(field.to_string()),
                detail,
            },
            other => other,
        }
    }
}

impl fmt::Display for McpConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConfigDirUnavailable => {
                write!(f, "cannot determine blyte config directory (neither XDG_CONFIG_HOME nor HOME is set)")
            }
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Parse { path, message } => {
                write!(f, "failed to parse {}: {message}", path.display())
            }
            Self::InvalidServer { name, reason } => {
                write!(f, "invalid MCP server '{name}': {reason}")
            }
            Self::MissingEnvVar { server, field, var } => match (server, field) {
                (Some(s), Some(fld)) => write!(
                    f,
                    "MCP server '{s}' ({fld}) references missing environment variable '${{{var}}}'"
                ),
                _ => write!(f, "missing environment variable '${{{var}}}'"),
            },
            Self::InvalidEnvSyntax {
                server,
                field,
                detail,
            } => match (server, field) {
                (Some(s), Some(fld)) => {
                    write!(
                        f,
                        "MCP server '{s}' ({fld}) has invalid variable syntax: {detail}"
                    )
                }
                _ => write!(f, "invalid environment variable syntax: {detail}"),
            },
            Self::EnvFile(msg) => write!(f, "failed to load blyte env file: {msg}"),
            Self::DuplicateServer(name) => {
                write!(
                    f,
                    "MCP server '{name}' already exists (pass --replace to overwrite)"
                )
            }
            Self::ServerNotFound(name) => write!(f, "MCP server '{name}' not found"),
        }
    }
}

impl std::error::Error for McpConfigError {}

/// Source for `${ENV_VAR}` expansion combining process environment and blyte's env file.
#[derive(Debug, Clone, Default)]
pub struct EnvLookup {
    process_env: Option<BTreeMap<String, String>>,
    file_env: Arc<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EnvFileFingerprint {
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    mode: u32,
}

struct CachedEnvFile {
    path: PathBuf,
    fingerprint: EnvFileFingerprint,
    values: Arc<BTreeMap<String, String>>,
}

fn env_file_cache() -> &'static Mutex<Option<CachedEnvFile>> {
    static CACHE: OnceLock<Mutex<Option<CachedEnvFile>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn env_file_fingerprint(meta: &std::fs::Metadata) -> EnvFileFingerprint {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        EnvFileFingerprint {
            modified: meta.modified().ok(),
            len: meta.len(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
            ino: meta.ino(),
            mode: meta.mode(),
        }
    }
    #[cfg(not(unix))]
    {
        EnvFileFingerprint {
            modified: meta.modified().ok(),
            len: meta.len(),
        }
    }
}

impl EnvLookup {
    /// Builds an `EnvLookup` reading from the live process environment and blyte's default env file.
    pub fn from_system() -> Result<Self, McpConfigError> {
        let file_env = match crate::env_file::default_path() {
            Some(path) => read_env_file_map(&path)?,
            None => Arc::new(BTreeMap::new()),
        };
        Ok(Self {
            process_env: None,
            file_env,
        })
    }

    /// Builds an `EnvLookup` reading from live process environment and a specific env file path.
    pub fn from_process_and_file(env_file_path: &Path) -> Result<Self, McpConfigError> {
        let file_env = read_env_file_map(env_file_path)?;
        Ok(Self {
            process_env: None,
            file_env,
        })
    }

    /// Builds an isolated `EnvLookup` from explicit maps (useful for deterministic testing).
    pub fn from_maps(
        process_env: BTreeMap<String, String>,
        file_env: BTreeMap<String, String>,
    ) -> Self {
        Self {
            process_env: Some(process_env),
            file_env: Arc::new(file_env),
        }
    }

    /// Resolves a variable name: process environment takes precedence over env file.
    pub fn get(&self, name: &str) -> Option<String> {
        match &self.process_env {
            Some(map) => {
                if let Some(val) = map.get(name) {
                    return Some(val.clone());
                }
            }
            None => {
                if let Ok(val) = std::env::var(name) {
                    return Some(val);
                }
            }
        }
        self.file_env.get(name).cloned()
    }
}

fn read_env_file_map(path: &Path) -> Result<Arc<BTreeMap<String, String>>, McpConfigError> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Arc::new(BTreeMap::new())),
        Err(e) => {
            return Err(McpConfigError::Io {
                path: path.to_path_buf(),
                source: e,
            });
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(McpConfigError::EnvFile(format!(
                "{} can be read by other users, so it was not loaded; run: chmod 600 {}",
                path.display(),
                path.display()
            )));
        }
    }

    let fingerprint = env_file_fingerprint(&meta);
    if let Ok(guard) = env_file_cache().lock() {
        if let Some(entry) = guard.as_ref() {
            if entry.path == path && entry.fingerprint == fingerprint {
                return Ok(Arc::clone(&entry.values));
            }
        }
    }

    let text = std::fs::read_to_string(path).map_err(|source| McpConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut map = BTreeMap::new();
    for (k, v) in crate::env_file::parse(&text) {
        map.insert(k, v);
    }
    let values = Arc::new(map);
    if let Ok(mut guard) = env_file_cache().lock() {
        *guard = Some(CachedEnvFile {
            path: path.to_path_buf(),
            fingerprint,
            values: Arc::clone(&values),
        });
    }
    Ok(values)
}

/// Expands all `${ENV_VAR}` placeholders in `input` using `lookup`.
/// Returns an error if syntax is malformed or any referenced variable is missing.
pub fn expand_env_vars(input: &str, lookup: &EnvLookup) -> Result<String, McpConfigError> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find("${") {
        out.push_str(&rest[..idx]);
        let after_open = &rest[idx + 2..];
        let Some(end) = after_open.find('}') else {
            return Err(McpConfigError::InvalidEnvSyntax {
                server: None,
                field: None,
                detail: format!("unclosed '${{' in '{input}'"),
            });
        };
        let var_name = &after_open[..end];
        if !is_valid_env_name(var_name) {
            return Err(McpConfigError::InvalidEnvSyntax {
                server: None,
                field: None,
                detail: format!("invalid environment variable name '${{{var_name}}}'"),
            });
        }
        let value = lookup
            .get(var_name)
            .ok_or_else(|| McpConfigError::MissingEnvVar {
                server: None,
                field: None,
                var: var_name.to_string(),
            })?;
        out.push_str(&value);
        rest = &after_open[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn is_valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Returns blyte's user configuration directory (`$XDG_CONFIG_HOME/blyte` or `~/.config/blyte`).
pub fn user_config_dir() -> Result<PathBuf, McpConfigError> {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
        return Ok(PathBuf::from(x).join("blyte"));
    }
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".config/blyte"))
        .ok_or(McpConfigError::ConfigDirUnavailable)
}

/// Returns the user-level MCP configuration file path (`<config_dir>/mcp.json`).
pub fn user_config_path() -> Result<PathBuf, McpConfigError> {
    Ok(user_config_dir()?.join("mcp.json"))
}

/// Returns the user-level project-server trust store path (`<config_dir>/mcp-trust.json`).
pub fn trust_store_path() -> Result<PathBuf, McpConfigError> {
    Ok(user_config_dir()?.join("mcp-trust.json"))
}

/// Returns the project-level `.mcp.json` path under `project_root`.
pub fn project_config_path(project_root: &Path) -> PathBuf {
    project_root.join(".mcp.json")
}

/// Loads a single `mcp.json` or `.mcp.json` file.
/// A missing file returns an empty configuration; unreadable or malformed files return an error.
pub fn load_config_file(path: &Path) -> Result<McpConfigFile, McpConfigError> {
    let text = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(McpConfigFile::default()),
        Err(source) => {
            return Err(McpConfigError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let parsed: McpConfigFile = serde_json::from_str(&text).map_err(|e| McpConfigError::Parse {
        path: path.to_path_buf(),
        message: e.to_string(),
    })?;
    for (name, cfg) in &parsed.mcp_servers {
        if name.trim().is_empty() {
            return Err(McpConfigError::InvalidServer {
                name: name.clone(),
                reason: "server name cannot be empty".to_string(),
            });
        }
        cfg.resolve_transport_kind(name)?;
    }
    Ok(parsed)
}

/// Writes `config` to `path` with mode `0600` on Unix, creating parent directories if needed.
pub fn save_config_file(path: &Path, config: &McpConfigFile) -> Result<(), McpConfigError> {
    let rendered = render_config_file(path, config)?;
    write_restricted_file(path, rendered.as_bytes())
}

/// Atomically loads, modifies, and persists an `mcp.json` file while holding its advisory lock.
pub fn modify_config_file<T, F>(path: &Path, f: F) -> Result<T, McpConfigError>
where
    F: FnOnce(&mut McpConfigFile) -> Result<(bool, T), McpConfigError>,
{
    with_config_file_lock(path, || {
        let mut config = load_config_file(path)?;
        let (dirty, out) = f(&mut config)?;
        if dirty {
            let rendered = render_config_file(path, &config)?;
            write_restricted_file_unlocked(path, rendered.as_bytes())?;
        }
        Ok(out)
    })
}

fn render_config_file(path: &Path, config: &McpConfigFile) -> Result<String, McpConfigError> {
    let mut rendered = serde_json::to_string_pretty(config).map_err(|e| McpConfigError::Parse {
        path: path.to_path_buf(),
        message: e.to_string(),
    })?;
    rendered.push('\n');
    Ok(rendered)
}

fn config_path_parts(path: &Path) -> Result<(&Path, &str), McpConfigError> {
    let parent = path.parent().ok_or_else(|| McpConfigError::Io {
        path: path.to_path_buf(),
        source: std::io::Error::new(
            ErrorKind::InvalidInput,
            "MCP config path has no parent directory",
        ),
    })?;
    let file_name =
        path.file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| McpConfigError::Io {
                path: path.to_path_buf(),
                source: std::io::Error::new(
                    ErrorKind::InvalidInput,
                    "MCP config path has missing or non-UTF-8 file name",
                ),
            })?;
    Ok((parent, file_name))
}

fn config_lock_mutex(lock_path: &Path) -> Result<Arc<Mutex<()>>, McpConfigError> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let registry = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = registry.lock().map_err(|_| McpConfigError::Io {
        path: lock_path.to_path_buf(),
        source: std::io::Error::other("MCP config file lock registry is poisoned"),
    })?;
    Ok(Arc::clone(
        map.entry(lock_path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    ))
}

#[cfg(unix)]
struct ConfigFileLock {
    file: std::fs::File,
}

#[cfg(unix)]
impl ConfigFileLock {
    fn acquire(parent: &Path, lock_path: &Path) -> Result<Self, McpConfigError> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        use std::os::unix::io::AsRawFd;

        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|source| McpConfigError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(lock_path)
            .map_err(|source| McpConfigError::Io {
                path: lock_path.to_path_buf(),
                source,
            })?;
        std::fs::set_permissions(lock_path, std::fs::Permissions::from_mode(0o600)).map_err(
            |source| McpConfigError::Io {
                path: lock_path.to_path_buf(),
                source,
            },
        )?;
        let fd = file.as_raw_fd();
        loop {
            // SAFETY: `fd` is a valid open file descriptor owned by `file`.
            let rc = unsafe { libc::flock(fd, libc::LOCK_EX) };
            if rc == 0 {
                return Ok(Self { file });
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(McpConfigError::Io {
                path: lock_path.to_path_buf(),
                source: err,
            });
        }
    }
}

#[cfg(unix)]
impl Drop for ConfigFileLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        // SAFETY: `self.file` is an open file descriptor owned by this guard.
        let _ = unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn resolve_lock_parent_dir(parent: &Path) -> Result<PathBuf, McpConfigError> {
    resolve_lock_parent_dir_with(parent, std::env::current_dir, |p| std::fs::canonicalize(p))
}

fn resolve_lock_parent_dir_with(
    parent: &Path,
    get_cwd: impl FnOnce() -> std::io::Result<PathBuf>,
    canonicalize: impl FnOnce(&Path) -> std::io::Result<PathBuf>,
) -> Result<PathBuf, McpConfigError> {
    if parent.as_os_str().is_empty() {
        get_cwd().map_err(|source| McpConfigError::Io {
            path: PathBuf::from("."),
            source: std::io::Error::new(
                source.kind(),
                format!(
                    "failed to determine current working directory for MCP config lock: {source}"
                ),
            ),
        })
    } else {
        canonicalize(parent).map_err(|source| McpConfigError::Io {
            path: parent.to_path_buf(),
            source: std::io::Error::new(
                source.kind(),
                format!(
                    "failed to canonicalize MCP config lock parent directory '{}': {source}",
                    parent.display()
                ),
            ),
        })
    }
}

fn unix_timestamp_nanos(now: SystemTime, path: &Path) -> Result<u128, McpConfigError> {
    now.duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .map_err(|source| McpConfigError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::other(format!(
                "system clock is before UNIX_EPOCH while generating temp file for '{}': {source}",
                path.display()
            )),
        })
}

fn with_config_file_lock<T, F>(path: &Path, f: F) -> Result<T, McpConfigError>
where
    F: FnOnce() -> Result<T, McpConfigError>,
{
    let (parent, file_name) = config_path_parts(path)?;
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent).map_err(|source| McpConfigError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let lock_name = format!(".{file_name}.lock");
    let lock_path = parent.join(&lock_name);
    let key_parent = resolve_lock_parent_dir(parent)?;
    let mutex = config_lock_mutex(&key_parent.join(&lock_name))?;
    let _in_process = mutex.lock().map_err(|_| McpConfigError::Io {
        path: lock_path.clone(),
        source: std::io::Error::other("MCP config file lock is poisoned"),
    })?;
    #[cfg(unix)]
    let _file_lock = ConfigFileLock::acquire(parent, &lock_path)?;
    f()
}

fn write_restricted_file(path: &Path, bytes: &[u8]) -> Result<(), McpConfigError> {
    with_config_file_lock(path, || write_restricted_file_unlocked(path, bytes))
}

fn write_restricted_file_unlocked(path: &Path, bytes: &[u8]) -> Result<(), McpConfigError> {
    let (parent, file_name) = config_path_parts(path)?;
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent).map_err(|source| McpConfigError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let nanos = unix_timestamp_nanos(SystemTime::now(), path)?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{nanos}.{seq}"));

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|source| McpConfigError::Io {
                path: tmp_path.clone(),
                source,
            })?;
        if let Err(source) = file.write_all(bytes).and_then(|()| file.flush()) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(McpConfigError::Io {
                path: tmp_path,
                source,
            });
        }
        if let Err(source) =
            std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))
        {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(McpConfigError::Io {
                path: tmp_path,
                source,
            });
        }
        if let Err(source) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(McpConfigError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(
            |source| McpConfigError::Io {
                path: path.to_path_buf(),
                source,
            },
        )?;
    }
    #[cfg(not(unix))]
    {
        if let Err(source) = std::fs::write(&tmp_path, bytes) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(McpConfigError::Io {
                path: tmp_path,
                source,
            });
        }
        if let Err(source) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(McpConfigError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    }

    Ok(())
}

/// Persistent record of explicitly approved project-level MCP servers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTrustStore {
    #[serde(default)]
    pub projects: BTreeMap<String, BTreeMap<String, String>>,
}

impl ProjectTrustStore {
    /// Loads the trust store from `path`. Missing file means no trusted project servers.
    pub fn load(path: &Path) -> Result<Self, McpConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(McpConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        serde_json::from_str(&text).map_err(|e| McpConfigError::Parse {
            path: path.to_path_buf(),
            message: e.to_string(),
        })
    }

    /// Saves the trust store to `path` with mode `0600` on Unix.
    pub fn save(&self, path: &Path) -> Result<(), McpConfigError> {
        let rendered = self.render(path)?;
        write_restricted_file(path, rendered.as_bytes())
    }

    /// Atomically loads, modifies, and persists the trust store while holding its advisory lock.
    pub fn modify<T, F>(path: &Path, f: F) -> Result<T, McpConfigError>
    where
        F: FnOnce(&mut Self) -> Result<(bool, T), McpConfigError>,
    {
        with_config_file_lock(path, || {
            let mut store = Self::load(path)?;
            let (dirty, out) = f(&mut store)?;
            if dirty {
                let rendered = store.render(path)?;
                write_restricted_file_unlocked(path, rendered.as_bytes())?;
            }
            Ok(out)
        })
    }

    fn render(&self, path: &Path) -> Result<String, McpConfigError> {
        let mut rendered =
            serde_json::to_string_pretty(self).map_err(|e| McpConfigError::Parse {
                path: path.to_path_buf(),
                message: e.to_string(),
            })?;
        rendered.push('\n');
        Ok(rendered)
    }

    /// Checks whether `server_name` in `project_root` is explicitly trusted for its current config.
    pub fn is_trusted(
        &self,
        project_root: &Path,
        server_name: &str,
        config: &ServerConfig,
    ) -> Result<bool, McpConfigError> {
        let key = project_key(project_root)?;
        let expected = config.trust_fingerprint();
        Ok(self
            .projects
            .get(&key)
            .and_then(|servers| servers.get(server_name))
            .is_some_and(|stored| stored == &expected))
    }

    /// Records explicit user approval for a project-level server's current configuration.
    pub fn trust(
        &mut self,
        project_root: &Path,
        server_name: &str,
        config: &ServerConfig,
    ) -> Result<(), McpConfigError> {
        let key = project_key(project_root)?;
        self.projects
            .entry(key)
            .or_default()
            .insert(server_name.to_string(), config.trust_fingerprint());
        Ok(())
    }

    /// Revokes trust for a project-level server.
    pub fn revoke(
        &mut self,
        project_root: &Path,
        server_name: &str,
    ) -> Result<bool, McpConfigError> {
        let key = project_key(project_root)?;
        let Some(servers) = self.projects.get_mut(&key) else {
            return Ok(false);
        };
        let removed = servers.remove(server_name).is_some();
        if servers.is_empty() {
            self.projects.remove(&key);
        }
        Ok(removed)
    }
}

fn project_key(project_root: &Path) -> Result<String, McpConfigError> {
    let canonical = std::fs::canonicalize(project_root).map_err(|source| McpConfigError::Io {
        path: project_root.to_path_buf(),
        source,
    })?;
    Ok(canonical.to_string_lossy().into_owned())
}

/// Loads all configured servers from user config and optional project `.mcp.json`,
/// tagging each with its source and trust status.
/// User servers are always trusted; project servers default to untrusted unless present
/// with a matching fingerprint in `trust_path`.
pub fn load_configured_servers(
    user_path: &Path,
    project_root: Option<&Path>,
    trust_path: &Path,
) -> Result<Vec<ConfiguredServer>, McpConfigError> {
    let user_file = load_config_file(user_path)?;
    let mut servers = Vec::new();
    let mut seen_names = std::collections::BTreeSet::new();

    for (name, config) in user_file.mcp_servers {
        let transport_kind = config.resolve_transport_kind(&name)?;
        seen_names.insert(name.clone());
        servers.push(ConfiguredServer {
            name,
            source: ServerSource::User,
            source_path: user_path.to_path_buf(),
            enabled: config.enabled,
            approval: config.approval,
            trusted: true,
            transport_kind,
            config,
        });
    }

    if let Some(root) = project_root {
        let proj_path = project_config_path(root);
        let proj_file = load_config_file(&proj_path)?;
        if !proj_file.mcp_servers.is_empty() {
            let trust_store = ProjectTrustStore::load(trust_path)?;
            for (name, config) in proj_file.mcp_servers {
                if seen_names.contains(&name) {
                    continue;
                }
                let transport_kind = config.resolve_transport_kind(&name)?;
                let trusted = trust_store.is_trusted(root, &name, &config)?;
                servers.push(ConfiguredServer {
                    name,
                    source: ServerSource::Project,
                    source_path: proj_path.clone(),
                    enabled: config.enabled,
                    approval: config.approval,
                    trusted,
                    transport_kind,
                    config,
                });
            }
        }
    }

    servers.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(servers)
}

/// Adds or replaces a server entry in `user_path`.
pub fn add_user_server(
    user_path: &Path,
    name: &str,
    config: ServerConfig,
    replace: bool,
) -> Result<(), McpConfigError> {
    validate_server_name(name)?;
    config.resolve_transport_kind(name)?;
    modify_config_file(user_path, |file| {
        if !replace && file.mcp_servers.contains_key(name) {
            return Err(McpConfigError::DuplicateServer(name.to_string()));
        }
        file.mcp_servers.insert(name.to_string(), config);
        Ok((true, ()))
    })
}

/// Removes a server entry from `user_path`. Returns `ServerNotFound` if absent.
pub fn remove_user_server(user_path: &Path, name: &str) -> Result<(), McpConfigError> {
    modify_config_file(user_path, |file| {
        if file.mcp_servers.remove(name).is_none() {
            return Err(McpConfigError::ServerNotFound(name.to_string()));
        }
        Ok((true, ()))
    })
}

/// Validates a server name for `blyte mcp add`.
pub fn validate_server_name(name: &str) -> Result<(), McpConfigError> {
    if name.trim().is_empty() {
        return Err(McpConfigError::InvalidServer {
            name: name.to_string(),
            reason: "server name cannot be empty".to_string(),
        });
    }
    if name.chars().any(|c| c.is_whitespace()) {
        return Err(McpConfigError::InvalidServer {
            name: name.to_string(),
            reason: "server name cannot contain whitespace".to_string(),
        });
    }
    if name.contains("__") {
        return Err(McpConfigError::InvalidServer {
            name: name.to_string(),
            reason: "server name cannot contain '__'".to_string(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_add_user_server_preserves_all_entries_and_permissions() {
        let td = tempfile::tempdir().unwrap();
        let cfg_path = td.path().join("mcp.json");
        let workers = 16usize;

        std::thread::scope(|scope| {
            for idx in 0..workers {
                let path = cfg_path.clone();
                scope.spawn(move || {
                    let name = format!("srv-{idx:02}");
                    let cfg = ServerConfig::http(
                        format!("https://example.test/{idx}"),
                        BTreeMap::new(),
                        ApprovalPolicy::ReadOnly,
                    );
                    add_user_server(&path, &name, cfg, false).unwrap();
                });
            }
        });

        let loaded = load_config_file(&cfg_path).unwrap();
        assert_eq!(loaded.mcp_servers.len(), workers);
        for idx in 0..workers {
            assert!(loaded.mcp_servers.contains_key(&format!("srv-{idx:02}")));
        }

        let leftover_tmps: Vec<_> = std::fs::read_dir(td.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "unexpected leftover temp files: {leftover_tmps:?}"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn concurrent_project_trust_store_modify_preserves_all_entries_and_permissions() {
        let td = tempfile::tempdir().unwrap();
        let project_root = td.path().join("repo");
        std::fs::create_dir_all(&project_root).unwrap();
        let trust_path = td.path().join("mcp-trust.json");
        let workers = 16usize;

        std::thread::scope(|scope| {
            for idx in 0..workers {
                let tpath = trust_path.clone();
                let proot = project_root.clone();
                scope.spawn(move || {
                    let name = format!("proj-srv-{idx:02}");
                    let cfg = ServerConfig::http(
                        format!("https://project.test/{idx}"),
                        BTreeMap::new(),
                        ApprovalPolicy::ReadOnly,
                    );
                    ProjectTrustStore::modify(&tpath, |store| {
                        store.trust(&proot, &name, &cfg)?;
                        Ok((true, ()))
                    })
                    .unwrap();
                });
            }
        });

        let loaded = ProjectTrustStore::load(&trust_path).unwrap();
        for idx in 0..workers {
            let name = format!("proj-srv-{idx:02}");
            let cfg = ServerConfig::http(
                format!("https://project.test/{idx}"),
                BTreeMap::new(),
                ApprovalPolicy::ReadOnly,
            );
            assert!(loaded.is_trusted(&project_root, &name, &cfg).unwrap());
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&trust_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn resolve_lock_parent_dir_errors_when_current_dir_fails() {
        let err = resolve_lock_parent_dir_with(
            Path::new(""),
            || {
                Err(std::io::Error::new(
                    ErrorKind::NotFound,
                    "working directory removed",
                ))
            },
            |_| unreachable!("canonicalize should not be called for empty parent"),
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("current working directory") && msg.contains("working directory removed"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn resolve_lock_parent_dir_errors_when_canonicalize_fails() {
        let td = tempfile::tempdir().unwrap();
        let missing = td.path().join("does-not-exist");
        let err = resolve_lock_parent_dir(&missing).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("canonicalize") && msg.contains("does-not-exist"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn unix_timestamp_nanos_errors_when_clock_precedes_unix_epoch() {
        let before_epoch = UNIX_EPOCH - std::time::Duration::from_secs(1);
        let err = unix_timestamp_nanos(before_epoch, Path::new("/tmp/mcp.json")).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("UNIX_EPOCH") && msg.contains("/tmp/mcp.json"),
            "unexpected error: {msg}"
        );
    }
}
