use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use blyte_agent::approval::{Approval, Approver};
use blyte_agent::redact::Redactor;
use blyte_agent::tools::{McpToolAccess, ToolOutcome};
use blyte_provider::ToolSpec;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::client::{McpClient, DEFAULT_TOOL_CALL_TIMEOUT};
use super::config::{
    add_user_server, load_config_file, load_configured_servers, modify_config_file,
    project_config_path, remove_user_server, trust_store_path, user_config_path, ApprovalPolicy,
    ConfiguredServer, EnvLookup, McpConfigFile, OAuthClientConfig, ProjectTrustStore, ServerConfig,
    ServerSource, ServerTransport, ToolApprovalMode, TransportKind,
};
use super::oauth::{
    logout_server as oauth_logout_server, prepare_oauth_flow_with_config,
    refresh_or_adopt_access_token_with_config, resolve_bearer_token_with_config, McpAuthStore,
    StoredServerAuth, DEFAULT_CALLBACK_TIMEOUT, DEFAULT_OAUTH_HTTP_TIMEOUT,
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
pub const DEFERRED_TOOL_COUNT_THRESHOLD: usize = 30;
pub const DEFERRED_SCHEMA_BYTES_THRESHOLD: usize = 48 * 1024;
pub const MAX_LOADED_DEFERRED_TOOLS: usize = 32;
pub const MAX_QUERY_ACTIVATIONS: usize = 16;
const MAX_CATALOG_CHARS: usize = 16 * 1024;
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
    pub tool_approvals: BTreeMap<String, ToolApprovalMode>,
    pub status: ServerStatus,
    pub tools: Vec<McpToolInfo>,
    pub auth_in_progress: bool,
    pub oauth: Option<McpOAuthSnapshot>,
}

struct ManagedServer {
    configured: ConfiguredServer,
    status: ServerStatus,
    client: Option<Arc<McpClient>>,
    active_bearer_token: Option<String>,
    tools: Vec<McpToolInfo>,
    tool_bytes: usize,
    tool_specs: Vec<ToolSpec>,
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
            active_bearer_token: None,
            tools: Vec::new(),
            tool_bytes: 0,
            tool_specs: Vec::new(),
            last_www_authenticate: None,
            auth_in_progress: false,
            generation: 0,
        }
    }

    fn set_tools(&mut self, tools: Vec<McpToolInfo>) {
        let mut total_bytes = 0usize;
        let mut specs = Vec::with_capacity(tools.len());
        for tool in &tools {
            total_bytes += tool.description.as_deref().map_or(0, str::len);
            total_bytes += serde_json::to_vec(&tool.input_schema).map_or(0, |v| v.len());
            specs.push(build_mcp_tool_spec(tool));
        }
        self.tools = tools;
        self.tool_bytes = total_bytes;
        self.tool_specs = specs;
    }

    fn clear_tools(&mut self) {
        self.tools.clear();
        self.tool_bytes = 0;
        self.tool_specs.clear();
    }

    fn is_live_connected(&self) -> bool {
        self.configured.enabled
            && self.configured.trusted
            && matches!(self.status, ServerStatus::Connected)
            && self.client.is_some()
    }

    fn clear_connection(&mut self, status: ServerStatus) -> Option<Arc<McpClient>> {
        let old = self.client.take();
        self.active_bearer_token = None;
        self.clear_tools();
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
            tool_approvals: self.configured.config.tool_approvals.clone(),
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
    cached_tool_specs: Option<Vec<ToolSpec>>,
}

impl ManagerState {
    fn invalidate_tool_specs(&mut self) {
        self.cached_tool_specs = None;
    }

    fn live_tool_stats(&self) -> (usize, usize) {
        let mut count = 0usize;
        let mut bytes = 0usize;
        for srv in self.servers.values() {
            if !srv.is_live_connected() {
                continue;
            }
            count += srv.tools.len();
            bytes += srv.tool_bytes;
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
        self.invalidate_tool_specs();
    }

    fn activate_loaded_tool(&mut self, exposed_name: &str) {
        self.loaded_tools
            .retain(|existing| existing != exposed_name);
        self.loaded_tools.push(exposed_name.to_string());
        while self.loaded_tools.len() > MAX_LOADED_DEFERRED_TOOLS {
            self.loaded_tools.remove(0);
        }
        self.invalidate_tool_specs();
    }

    fn compute_tool_specs(&self) -> Vec<ToolSpec> {
        let (count, bytes) = self.live_tool_stats();
        if count == 0 {
            return Vec::new();
        }
        let deferred =
            count > DEFERRED_TOOL_COUNT_THRESHOLD || bytes > DEFERRED_SCHEMA_BYTES_THRESHOLD;
        if !deferred {
            let mut specs = Vec::with_capacity(count);
            for srv in self.servers.values() {
                if !srv.is_live_connected() {
                    continue;
                }
                specs.extend(srv.tool_specs.iter().cloned());
            }
            specs.sort_by(|a, b| a.name.cmp(&b.name));
            return specs;
        }

        let mut specs = Vec::with_capacity(1 + self.loaded_tools.len());
        specs.push(build_load_tools_spec(self));

        let loaded: HashSet<&str> = self.loaded_tools.iter().map(String::as_str).collect();
        let mut loaded_specs = Vec::with_capacity(self.loaded_tools.len());
        for srv in self.servers.values() {
            if !srv.is_live_connected() {
                continue;
            }
            for (tool, spec) in srv.tools.iter().zip(srv.tool_specs.iter()) {
                if loaded.contains(tool.exposed_name.as_str()) {
                    loaded_specs.push(spec.clone());
                }
            }
        }
        loaded_specs.sort_by(|a, b| a.name.cmp(&b.name));
        specs.extend(loaded_specs);
        specs
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FileFingerprint {
    Missing,
    BrokenSymlink,
    Present {
        modified: Option<SystemTime>,
        len: u64,
        is_file: bool,
        #[cfg(unix)]
        ctime: i64,
        #[cfg(unix)]
        ctime_nsec: i64,
        #[cfg(unix)]
        ino: u64,
        #[cfg(unix)]
        mode: u32,
    },
    Error(std::io::ErrorKind),
}

fn fingerprint_path(path: &Path) -> FileFingerprint {
    match std::fs::metadata(path) {
        Ok(meta) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                FileFingerprint::Present {
                    modified: meta.modified().ok(),
                    len: meta.len(),
                    is_file: meta.is_file(),
                    ctime: meta.ctime(),
                    ctime_nsec: meta.ctime_nsec(),
                    ino: meta.ino(),
                    mode: meta.mode(),
                }
            }
            #[cfg(not(unix))]
            {
                FileFingerprint::Present {
                    modified: meta.modified().ok(),
                    len: meta.len(),
                    is_file: meta.is_file(),
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(path).is_ok() {
                FileFingerprint::BrokenSymlink
            } else {
                FileFingerprint::Missing
            }
        }
        Err(e) => FileFingerprint::Error(e.kind()),
    }
}

fn default_mcp_config_dir() -> Option<PathBuf> {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
        return Some(PathBuf::from(x).join("blyte"));
    }
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".config/blyte"))
}

fn find_git_marker(root: &Path) -> Option<(PathBuf, FileFingerprint)> {
    let mut dir = root;
    loop {
        let dot_git = dir.join(".git");
        if std::fs::symlink_metadata(&dot_git).is_ok() {
            let fp = fingerprint_path(&dot_git);
            return Some((dot_git, fp));
        }
        match dir.parent() {
            Some(p) if p != dir => dir = p,
            _ => return None,
        }
    }
}

fn resolve_main_checkout_for_cache(
    root: &Path,
    git_dir_env: &Option<OsString>,
    git_marker: &Option<(PathBuf, FileFingerprint)>,
) -> Option<PathBuf> {
    if git_dir_env.is_none() {
        let (dot_git, fp) = git_marker.as_ref()?;
        if let FileFingerprint::Present { is_file: false, .. } = fp {
            let repo_root = dot_git.parent()?;
            return (repo_root != root).then(|| repo_root.to_path_buf());
        }
    }
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .current_dir(root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let common = PathBuf::from(trimmed);
    let main_root = common.parent()?.to_path_buf();
    (main_root != root).then_some(main_root)
}

struct CombinedRedactor {
    root_redactor: Redactor,
    mcp_redactor: Option<Redactor>,
}

impl CombinedRedactor {
    fn apply(&self, text: &str) -> String {
        let redacted = self.root_redactor.apply(text);
        match &self.mcp_redactor {
            Some(mcp) => mcp.apply(&redacted),
            None => redacted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RedactorCacheKey {
    root: PathBuf,
    config_generation: u64,
    env_file_path: Option<PathBuf>,
    env_file_fp: FileFingerprint,
    auth_store_fp: FileFingerprint,
    default_config_dir: Option<PathBuf>,
    default_env_fp: FileFingerprint,
    default_mcp_json_fp: FileFingerprint,
    default_auth_store_fp: FileFingerprint,
    repo_env_fp: FileFingerprint,
    repo_mcp_json_fp: FileFingerprint,
    git_dir_env: Option<OsString>,
    git_marker: Option<(PathBuf, FileFingerprint)>,
    main_checkout_fps: Option<(PathBuf, FileFingerprint, FileFingerprint)>,
}

struct CachedRedactorEntry {
    key: RedactorCacheKey,
    main_checkout: Option<PathBuf>,
    redactor: Arc<CombinedRedactor>,
}

struct CachedAuthPairs {
    fingerprint: FileFingerprint,
    pairs: Vec<(String, String)>,
}

#[derive(Default)]
struct RedactorCache {
    entries: HashMap<PathBuf, CachedRedactorEntry>,
    auth_pairs: Option<CachedAuthPairs>,
    #[cfg(test)]
    build_count: u64,
}

const MAX_CACHED_REDACTOR_ROOTS: usize = 16;

struct ServerSecretTemplate {
    name: String,
    headers: Vec<(String, String)>,
    env: Vec<(String, String)>,
    oauth_client_secret: Option<String>,
}

fn expand_secret_templates(
    templates: &[ServerSecretTemplate],
    lookup: Option<&EnvLookup>,
) -> Vec<(String, String)> {
    let mut extra_pairs = Vec::new();
    for tpl in templates {
        for (k, v) in &tpl.headers {
            if !v.is_empty() {
                extra_pairs.push((format!("MCP_HEADER_{}_{k}", tpl.name), v.clone()));
            }
            if let Some(env_lookup) = lookup {
                if let Ok(expanded) = crate::mcp::config::expand_env_vars(v, env_lookup) {
                    if !expanded.is_empty() {
                        extra_pairs.push((format!("MCP_HEADER_EXP_{}_{k}", tpl.name), expanded));
                    }
                }
            }
        }
        for (k, v) in &tpl.env {
            if !v.is_empty() {
                extra_pairs.push((format!("MCP_ENV_{}_{k}", tpl.name), v.clone()));
            }
            if let Some(env_lookup) = lookup {
                if let Ok(expanded) = crate::mcp::config::expand_env_vars(v, env_lookup) {
                    if !expanded.is_empty() {
                        extra_pairs.push((format!("MCP_ENV_EXP_{}_{k}", tpl.name), expanded));
                    }
                }
            }
        }
        if let Some(secret) = tpl.oauth_client_secret.as_deref() {
            if !secret.is_empty() && !secret.contains("${") {
                extra_pairs.push((format!("MCP_OAUTH_SECRET_{}", tpl.name), secret.to_string()));
            }
            if let Some(env_lookup) = lookup {
                if let Ok(expanded) = crate::mcp::config::expand_env_vars(secret, env_lookup) {
                    if !expanded.is_empty() {
                        extra_pairs.push((format!("MCP_OAUTH_SECRET_EXP_{}", tpl.name), expanded));
                    }
                }
            }
        }
    }
    extra_pairs
}

struct DiskSyncFingerprints {
    user_config_fp: FileFingerprint,
    auth_store_fp: FileFingerprint,
    last_auth_hashes: Option<BTreeMap<String, [u8; 32]>>,
}

pub struct McpManager {
    user_config_path: PathBuf,
    project_root: Option<PathBuf>,
    trust_store_path: PathBuf,
    auth_store_path: PathBuf,
    env_lookup: Option<EnvLookup>,
    http_timeout: Duration,
    tool_call_timeout: Duration,
    callback_timeout: Duration,
    config_generation: AtomicU64,
    redactor_cache: Mutex<RedactorCache>,
    disk_sync_fps: Mutex<DiskSyncFingerprints>,
    disk_sync_op_lock: Mutex<()>,
    state: Mutex<ManagerState>,
}

impl McpManager {
    pub fn new(
        user_config_path: PathBuf,
        project_root: Option<PathBuf>,
        trust_store_path: PathBuf,
        auth_store_path: PathBuf,
    ) -> Result<Self, String> {
        let user_config_fp = fingerprint_path(&user_config_path);
        let auth_store_fp = fingerprint_path(&auth_store_path);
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
            tool_call_timeout: DEFAULT_TOOL_CALL_TIMEOUT,
            callback_timeout: DEFAULT_CALLBACK_TIMEOUT,
            config_generation: AtomicU64::new(0),
            redactor_cache: Mutex::new(RedactorCache::default()),
            disk_sync_fps: Mutex::new(DiskSyncFingerprints {
                user_config_fp,
                auth_store_fp,
                last_auth_hashes: None,
            }),
            disk_sync_op_lock: Mutex::new(()),
            state: Mutex::new(ManagerState {
                servers,
                loaded_tools: Vec::new(),
                cached_tool_specs: None,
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
        let user_config_path = base_dir.join("mcp.json");
        let auth_store_path = base_dir.join("mcp-auth.json");
        let user_config_fp = fingerprint_path(&user_config_path);
        let auth_store_fp = fingerprint_path(&auth_store_path);
        Self {
            user_config_path,
            project_root: None,
            trust_store_path: base_dir.join("mcp-trust.json"),
            auth_store_path,
            env_lookup: None,
            http_timeout: DEFAULT_OAUTH_HTTP_TIMEOUT,
            tool_call_timeout: DEFAULT_TOOL_CALL_TIMEOUT,
            callback_timeout: DEFAULT_CALLBACK_TIMEOUT,
            config_generation: AtomicU64::new(0),
            redactor_cache: Mutex::new(RedactorCache::default()),
            disk_sync_fps: Mutex::new(DiskSyncFingerprints {
                user_config_fp,
                auth_store_fp,
                last_auth_hashes: None,
            }),
            disk_sync_op_lock: Mutex::new(()),
            state: Mutex::new(ManagerState {
                servers: BTreeMap::new(),
                loaded_tools: Vec::new(),
                cached_tool_specs: None,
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

    pub fn with_tool_call_timeout(mut self, tool_call_timeout: Duration) -> Self {
        self.tool_call_timeout = tool_call_timeout;
        self
    }

    pub fn auth_store_path(&self) -> &Path {
        &self.auth_store_path
    }

    fn bump_config_generation(&self) {
        self.config_generation.fetch_add(1, Ordering::Release);
    }

    fn build_redactor_cache_key(
        &self,
        root: &Path,
        config_generation: u64,
        main_checkout: Option<PathBuf>,
        git_dir_env: Option<OsString>,
        git_marker: Option<(PathBuf, FileFingerprint)>,
    ) -> RedactorCacheKey {
        let env_file_path = if self.env_lookup.is_some() {
            None
        } else {
            crate::env_file::default_path()
        };
        let env_file_fp = env_file_path
            .as_deref()
            .map(fingerprint_path)
            .unwrap_or(FileFingerprint::Missing);
        let auth_store_fp = fingerprint_path(&self.auth_store_path);
        let default_config_dir = default_mcp_config_dir();
        let (default_env_fp, default_mcp_json_fp, default_auth_store_fp) =
            match default_config_dir.as_deref() {
                Some(dir) => (
                    fingerprint_path(&dir.join("env")),
                    fingerprint_path(&dir.join("mcp.json")),
                    fingerprint_path(&dir.join("mcp-auth.json")),
                ),
                None => (
                    FileFingerprint::Missing,
                    FileFingerprint::Missing,
                    FileFingerprint::Missing,
                ),
            };
        let repo_env_fp = fingerprint_path(&root.join(".env"));
        let repo_mcp_json_fp = fingerprint_path(&root.join(".mcp.json"));
        let main_checkout_fps = main_checkout.map(|main_root| {
            let main_env_fp = fingerprint_path(&main_root.join(".env"));
            let main_mcp_fp = fingerprint_path(&main_root.join(".mcp.json"));
            (main_root, main_env_fp, main_mcp_fp)
        });
        RedactorCacheKey {
            root: root.to_path_buf(),
            config_generation,
            env_file_path,
            env_file_fp,
            auth_store_fp,
            default_config_dir,
            default_env_fp,
            default_mcp_json_fp,
            default_auth_store_fp,
            repo_env_fp,
            repo_mcp_json_fp,
            git_dir_env,
            git_marker,
            main_checkout_fps,
        }
    }

    fn snapshot_secret_templates(&self) -> (u64, Vec<ServerSecretTemplate>) {
        let Ok(guard) = self.state.lock() else {
            return (self.config_generation.load(Ordering::Acquire), Vec::new());
        };
        let gen = self.config_generation.load(Ordering::Acquire);
        let mut templates = Vec::with_capacity(guard.servers.len());
        for (name, srv) in &guard.servers {
            let headers = srv
                .configured
                .config
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let env = srv
                .configured
                .config
                .env
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let oauth_client_secret = srv
                .configured
                .config
                .oauth
                .as_ref()
                .and_then(|o| o.client_secret.clone());
            templates.push(ServerSecretTemplate {
                name: name.clone(),
                headers,
                env,
                oauth_client_secret,
            });
        }
        (gen, templates)
    }

    fn cached_auth_store_pairs(&self, auth_store_fp: &FileFingerprint) -> Vec<(String, String)> {
        if let Ok(cache) = self.redactor_cache.lock() {
            if let Some(cached) = cache.auth_pairs.as_ref() {
                if &cached.fingerprint == auth_store_fp {
                    return cached.pairs.clone();
                }
            }
        }
        let pairs = match McpAuthStore::load(&self.auth_store_path) {
            Ok(store) => store.secret_pairs(),
            Err(_) => Vec::new(),
        };
        if let Ok(mut cache) = self.redactor_cache.lock() {
            cache.auth_pairs = Some(CachedAuthPairs {
                fingerprint: auth_store_fp.clone(),
                pairs: pairs.clone(),
            });
        }
        pairs
    }

    fn combined_redactor(&self, root: &Path) -> Result<Arc<CombinedRedactor>, String> {
        let config_gen = self.config_generation.load(Ordering::Acquire);
        let git_dir_env = std::env::var_os("GIT_DIR");
        let git_marker = find_git_marker(root);

        let existing_main_checkout = self
            .redactor_cache
            .lock()
            .ok()
            .and_then(|cache| cache.entries.get(root).map(|e| e.main_checkout.clone()));

        if let Some(known_main_checkout) = existing_main_checkout {
            let probe_key = self.build_redactor_cache_key(
                root,
                config_gen,
                known_main_checkout,
                git_dir_env.clone(),
                git_marker.clone(),
            );
            if let Ok(cache) = self.redactor_cache.lock() {
                if let Some(entry) = cache.entries.get(root) {
                    if entry.key == probe_key {
                        return Ok(Arc::clone(&entry.redactor));
                    }
                }
            }
        }

        let main_checkout = resolve_main_checkout_for_cache(root, &git_dir_env, &git_marker);
        let (snapshot_gen, templates) = self.snapshot_secret_templates();
        let build_key = self.build_redactor_cache_key(
            root,
            snapshot_gen,
            main_checkout.clone(),
            git_dir_env,
            git_marker,
        );

        let lookup = self.resolve_env_lookup().ok();
        let mut mcp_pairs = self.cached_auth_store_pairs(&build_key.auth_store_fp);
        mcp_pairs.extend(expand_secret_templates(&templates, lookup.as_ref()));

        let root_redactor = Redactor::for_root(root)
            .map_err(|e| format!("failed to initialize secret redactor: {e}"))?;
        let mcp_redactor = if mcp_pairs.is_empty() {
            None
        } else {
            Some(Redactor::from_pairs(mcp_pairs))
        };
        let combined = Arc::new(CombinedRedactor {
            root_redactor,
            mcp_redactor,
        });

        if let Ok(mut cache) = self.redactor_cache.lock() {
            if !cache.entries.contains_key(root) && cache.entries.len() >= MAX_CACHED_REDACTOR_ROOTS
            {
                cache.entries.clear();
            }
            cache.entries.insert(
                root.to_path_buf(),
                CachedRedactorEntry {
                    key: build_key,
                    main_checkout,
                    redactor: Arc::clone(&combined),
                },
            );
            #[cfg(test)]
            {
                cache.build_count += 1;
            }
        }

        Ok(combined)
    }

    pub fn redact_text(&self, text: &str, root: &Path) -> String {
        match self.combined_redactor(root) {
            Ok(redactor) => redactor.apply(text),
            Err(e) => format!("[redacted: {e}]"),
        }
    }

    fn redact_outcome_cached(&self, mut outcome: ToolOutcome, root: &Path) -> ToolOutcome {
        match self.combined_redactor(root) {
            Ok(redactor) => {
                outcome.content = redactor.apply(&outcome.content);
                outcome
            }
            Err(e) => ToolOutcome::err(e),
        }
    }

    fn format_args_for_approval_cached<T: Serialize + ?Sized>(
        &self,
        args: &T,
        root: &Path,
    ) -> Result<String, String> {
        let compact = serde_json::to_string(args)
            .map_err(|e| format!("failed to serialize MCP tool arguments for approval: {e}"))?;
        let redactor = self.combined_redactor(root)?;
        let redacted = redactor.apply(&compact);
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
        self.connect_servers_parallel(&names);
    }

    fn connect_servers_parallel(&self, names: &[String]) {
        if names.len() <= 1 {
            for name in names {
                let _ = self.connect_server(name);
            }
            return;
        }
        std::thread::scope(|scope| {
            for name in names {
                scope.spawn(move || {
                    let _ = self.connect_server(name);
                });
            }
        });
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
        let early = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            if !srv.configured.enabled {
                srv.generation = srv.generation.wrapping_add(1);
                srv.auth_in_progress = false;
                let old = srv.clear_connection(ServerStatus::Disabled);
                let snapshot = srv.snapshot();
                guard.prune_loaded_tools();
                Err((old, snapshot))
            } else if !srv.configured.trusted {
                srv.generation = srv.generation.wrapping_add(1);
                srv.auth_in_progress = false;
                let old = srv.clear_connection(ServerStatus::UntrustedProject);
                let snapshot = srv.snapshot();
                guard.prune_loaded_tools();
                Err((old, snapshot))
            } else {
                srv.generation = srv.generation.wrapping_add(1);
                srv.auth_in_progress = false;
                Ok((srv.configured.clone(), srv.generation))
            }
        };
        let (configured, generation) = match early {
            Ok(pair) => pair,
            Err((old_client, snapshot)) => {
                drop(old_client);
                return Ok(snapshot);
            }
        };

        let mut outcome = Some(self.establish_connection(&configured));

        let (result, old_client) = {
            let mut guard = self.lock_state()?;
            let existing = existing_exposed_names(&guard.servers, name);
            let Some(srv) = guard.servers.get_mut(name) else {
                drop(guard);
                drop(outcome);
                return Err(format!("MCP server '{name}' not found"));
            };
            if srv.generation != generation {
                (Ok(srv.snapshot()), None)
            } else {
                let old = match outcome.take().unwrap() {
                    Ok((client, defs, used_bearer)) => {
                        let old = srv.client.replace(Arc::new(client));
                        srv.active_bearer_token = used_bearer;
                        srv.status = ServerStatus::Connected;
                        srv.last_www_authenticate = None;
                        let assigned = assign_exposed_names(&srv.configured.name, &defs, &existing);
                        srv.set_tools(assigned);
                        old
                    }
                    Err(ConnectFailure::NeedsAuth(www_auth)) => {
                        let old = srv.clear_connection(ServerStatus::NeedsAuth);
                        srv.last_www_authenticate = www_auth;
                        old
                    }
                    Err(ConnectFailure::Error(msg)) => {
                        srv.clear_connection(ServerStatus::Error(msg))
                    }
                };
                let snapshot = srv.snapshot();
                guard.prune_loaded_tools();
                (Ok(snapshot), old)
            }
        };
        drop(outcome);
        drop(old_client);
        result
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
            let next_status = if !srv.configured.enabled {
                ServerStatus::Disabled
            } else if !srv.configured.trusted {
                ServerStatus::UntrustedProject
            } else {
                ServerStatus::Error("disconnected".to_string())
            };
            let old = srv.clear_connection(next_status);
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
            let source = srv.configured.source;
            guard.invalidate_tool_specs();
            source
        };
        self.bump_config_generation();

        if source == ServerSource::User {
            modify_config_file(&self.user_config_path, |file| {
                if let Some(entry) = file.mcp_servers.get_mut(name) {
                    entry.enabled = enabled;
                    Ok((true, ()))
                } else {
                    Ok((false, ()))
                }
            })
            .map_err(|e| e.to_string())?;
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
        self.bump_config_generation();

        if source == ServerSource::User {
            modify_config_file(&self.user_config_path, |file| {
                if let Some(entry) = file.mcp_servers.get_mut(name) {
                    entry.approval = policy;
                    Ok((true, ()))
                } else {
                    Ok((false, ()))
                }
            })
            .map_err(|e| e.to_string())?;
        }
        Ok(snapshot)
    }

    /// Sets or removes (`None`) a per-tool approval override for `tool_name` on `server_name`.
    pub fn set_tool_approval(
        &self,
        server_name: &str,
        tool_name: &str,
        mode: Option<ToolApprovalMode>,
    ) -> Result<McpServerSnapshot, String> {
        if tool_name.trim().is_empty() {
            return Err("MCP tool name cannot be empty".to_string());
        }
        let source = {
            let guard = self.lock_state()?;
            let Some(srv) = guard.servers.get(server_name) else {
                return Err(format!("MCP server '{server_name}' not found"));
            };
            srv.configured.source
        };

        if source == ServerSource::User {
            modify_config_file(&self.user_config_path, |file| {
                if let Some(entry) = file.mcp_servers.get_mut(server_name) {
                    match mode {
                        Some(m) => {
                            entry.tool_approvals.insert(tool_name.to_string(), m);
                        }
                        None => {
                            entry.tool_approvals.remove(tool_name);
                        }
                    }
                    Ok((true, ()))
                } else {
                    Ok((false, ()))
                }
            })
            .map_err(|e| e.to_string())?;
        }

        let snapshot = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(server_name) else {
                return Err(format!("MCP server '{server_name}' not found"));
            };
            match mode {
                Some(m) => {
                    srv.configured
                        .config
                        .tool_approvals
                        .insert(tool_name.to_string(), m);
                }
                None => {
                    srv.configured.config.tool_approvals.remove(tool_name);
                }
            }
            srv.snapshot()
        };
        self.bump_config_generation();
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

        ProjectTrustStore::modify(&self.trust_store_path, |trust_store| {
            trust_store.trust(project_root, name, &config)?;
            Ok((true, ()))
        })
        .map_err(|e| e.to_string())?;

        let should_connect = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            srv.configured.trusted = true;
            let enabled = srv.configured.enabled;
            guard.invalidate_tool_specs();
            enabled
        };
        self.bump_config_generation();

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
        self.bump_config_generation();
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
            let next_status = if !srv.configured.enabled {
                ServerStatus::Disabled
            } else if !srv.configured.trusted {
                ServerStatus::UntrustedProject
            } else {
                ServerStatus::NeedsAuth
            };
            let old = srv.clear_connection(next_status);
            let snapshot = srv.snapshot();
            guard.prune_loaded_tools();
            (old, snapshot)
        };
        drop(old_client);
        Ok(snapshot)
    }

    pub fn reload_config(&self) -> Result<Vec<McpServerSnapshot>, String> {
        let loaded_user_config_fp = fingerprint_path(&self.user_config_path);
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
        if let Ok(mut fps) = self.disk_sync_fps.lock() {
            fps.user_config_fp = loaded_user_config_fp;
        }
        self.bump_config_generation();
        drop(old_clients);

        self.connect_servers_parallel(&to_connect);
        let guard = self.lock_state()?;
        Ok(guard
            .servers
            .values()
            .map(ManagedServer::snapshot)
            .collect())
    }

    /// Synchronizes user-level (`USER`) MCP definitions and OAuth credentials from disk
    /// when `mcp.json` or `mcp-auth.json` has changed on disk.
    ///
    /// Returns `Ok(false)` immediately with zero file reads or network calls if neither
    /// file's metadata fingerprint changed.
    pub fn sync_from_disk_if_changed(&self) -> Result<bool, String> {
        let cur_config_fp = fingerprint_path(&self.user_config_path);
        let cur_auth_fp = fingerprint_path(&self.auth_store_path);
        {
            let fps = self.lock_disk_sync_fps()?;
            if cur_config_fp == fps.user_config_fp && cur_auth_fp == fps.auth_store_fp {
                return Ok(false);
            }
        }

        let _sync_guard = self
            .disk_sync_op_lock
            .lock()
            .map_err(|_| "MCP disk sync lock is poisoned".to_string())?;

        let cur_config_fp = fingerprint_path(&self.user_config_path);
        let cur_auth_fp = fingerprint_path(&self.auth_store_path);
        let (config_changed, auth_changed, prev_auth_hashes) = {
            let fps = self.lock_disk_sync_fps()?;
            let cfg_changed = cur_config_fp != fps.user_config_fp;
            let auth_changed = cur_auth_fp != fps.auth_store_fp;
            if !cfg_changed && !auth_changed {
                return Ok(false);
            }
            (cfg_changed, auth_changed, fps.last_auth_hashes.clone())
        };

        let mut old_clients: Vec<Arc<McpClient>> = Vec::new();
        let mut to_connect: Vec<String> = Vec::new();

        if config_changed {
            let user_file = load_config_file(&self.user_config_path).map_err(|e| e.to_string())?;
            let mut user_servers: BTreeMap<String, ConfiguredServer> = BTreeMap::new();
            for (name, config) in user_file.mcp_servers {
                let transport_kind = config
                    .resolve_transport_kind(&name)
                    .map_err(|e| e.to_string())?;
                user_servers.insert(
                    name.clone(),
                    ConfiguredServer {
                        name,
                        source: ServerSource::User,
                        source_path: self.user_config_path.clone(),
                        enabled: config.enabled,
                        approval: config.approval,
                        trusted: true,
                        transport_kind,
                        config,
                    },
                );
            }

            let mut removed_user_names: Vec<String> = Vec::new();
            let mut any_config_change = false;
            {
                let mut guard = self.lock_state()?;
                let mut next = BTreeMap::new();
                for (name, mut existing) in std::mem::take(&mut guard.servers) {
                    if existing.configured.source == ServerSource::Project {
                        if user_servers.contains_key(&name) {
                            if let Some(c) = existing.client.take() {
                                old_clients.push(c);
                            }
                            any_config_change = true;
                        } else {
                            next.insert(name, existing);
                        }
                        continue;
                    }

                    if let Some(new_cfg) = user_servers.remove(&name) {
                        if existing.configured == new_cfg {
                            next.insert(name, existing);
                        } else if only_approval_policy_changed(&existing.configured, &new_cfg) {
                            existing.configured = new_cfg;
                            next.insert(name, existing);
                            any_config_change = true;
                        } else {
                            let next_gen = existing.generation.wrapping_add(1);
                            if let Some(c) = existing.client.take() {
                                old_clients.push(c);
                            }
                            let should_connect = new_cfg.enabled && new_cfg.trusted;
                            let mut managed = ManagedServer::from_configured(new_cfg);
                            managed.generation = next_gen;
                            next.insert(name.clone(), managed);
                            if should_connect {
                                to_connect.push(name);
                            }
                            any_config_change = true;
                        }
                    } else {
                        if let Some(c) = existing.client.take() {
                            old_clients.push(c);
                        }
                        removed_user_names.push(name);
                        any_config_change = true;
                    }
                }

                for (name, new_cfg) in user_servers {
                    let should_connect = new_cfg.enabled && new_cfg.trusted;
                    next.insert(name.clone(), ManagedServer::from_configured(new_cfg));
                    if should_connect {
                        to_connect.push(name);
                    }
                    any_config_change = true;
                }

                guard.servers = next;
                if any_config_change {
                    guard.prune_loaded_tools();
                }
            }

            if !removed_user_names.is_empty() {
                if let Some(ref root) = self.project_root {
                    let proj_path = project_config_path(root);
                    if let Ok(proj_file) = load_config_file(&proj_path) {
                        if !proj_file.mcp_servers.is_empty() {
                            if let Ok(trust_store) = ProjectTrustStore::load(&self.trust_store_path)
                            {
                                let restored = resolve_restored_project_servers(
                                    root,
                                    &proj_path,
                                    &proj_file,
                                    &trust_store,
                                    &removed_user_names,
                                )?;
                                if !restored.is_empty() {
                                    let mut guard = self.lock_state()?;
                                    for configured in restored {
                                        let name = configured.name.clone();
                                        if guard.servers.contains_key(&name) {
                                            continue;
                                        }
                                        let should_connect =
                                            configured.enabled && configured.trusted;
                                        guard.servers.insert(
                                            name.clone(),
                                            ManagedServer::from_configured(configured),
                                        );
                                        if should_connect {
                                            to_connect.push(name);
                                        }
                                        any_config_change = true;
                                    }
                                    if any_config_change {
                                        guard.prune_loaded_tools();
                                    }
                                }
                            }
                        }
                    }
                }
            }

            {
                let mut fps = self.lock_disk_sync_fps()?;
                fps.user_config_fp = cur_config_fp;
            }
            if any_config_change {
                self.bump_config_generation();
            }
        }

        if auth_changed {
            let auth_store =
                McpAuthStore::load(&self.auth_store_path).map_err(|e| e.to_string())?;
            let mut new_auth_hashes = BTreeMap::new();
            for (name, entry) in &auth_store.servers {
                new_auth_hashes.insert(name.clone(), auth_entry_hash(entry));
            }
            let env_lookup = self.resolve_env_lookup().ok();

            let mut any_auth_change = false;
            {
                let mut guard = self.lock_state()?;
                for (name, srv) in &mut guard.servers {
                    if srv.configured.source != ServerSource::User
                        || srv.configured.transport_kind != TransportKind::Http
                        || !srv.configured.enabled
                        || !srv.configured.trusted
                        || srv.auth_in_progress
                    {
                        continue;
                    }
                    if to_connect.iter().any(|n| n == name) {
                        continue;
                    }

                    let resolved_url = match env_lookup
                        .as_ref()
                        .and_then(|lookup| srv.configured.resolve_transport(lookup).ok())
                    {
                        Some(ServerTransport::Http { url, headers }) => {
                            if has_authorization_header(&headers) {
                                continue;
                            }
                            Some(url)
                        }
                        _ => srv.configured.config.url.clone(),
                    };

                    let is_reconnectable = matches!(srv.status, ServerStatus::NeedsAuth)
                        || matches!(&srv.status, ServerStatus::Error(msg) if msg == "disconnected");

                    if is_reconnectable {
                        let Some(entry) = auth_store.get(name) else {
                            continue;
                        };
                        if !has_usable_auth_credentials(entry) {
                            continue;
                        }
                        if resolved_url
                            .as_deref()
                            .is_some_and(|url| entry.server_url != url)
                        {
                            continue;
                        }
                        let entry_changed = prev_auth_hashes
                            .as_ref()
                            .is_none_or(|prev| prev.get(name) != new_auth_hashes.get(name));
                        if entry_changed {
                            to_connect.push(name.clone());
                        }
                    } else if srv.is_live_connected() && srv.active_bearer_token.is_some() {
                        let credentials_removed = auth_store
                            .get(name)
                            .is_none_or(|entry| !has_usable_auth_credentials(entry));
                        if credentials_removed {
                            srv.generation = srv.generation.wrapping_add(1);
                            if let Some(c) = srv.clear_connection(ServerStatus::NeedsAuth) {
                                old_clients.push(c);
                            }
                            any_auth_change = true;
                        }
                    }
                }
                if any_auth_change {
                    guard.prune_loaded_tools();
                }
            }

            {
                let mut fps = self.lock_disk_sync_fps()?;
                fps.auth_store_fp = cur_auth_fp;
                fps.last_auth_hashes = Some(new_auth_hashes);
            }
        }

        drop(old_clients);
        self.connect_servers_parallel(&to_connect);
        Ok(true)
    }

    pub fn update_server_oauth(
        &self,
        name: &str,
        patch: OAuthConfigPatch,
    ) -> Result<McpServerSnapshot, String> {
        let (next_oauth, should_logout) = {
            let guard = self.lock_state()?;
            let Some(srv) = guard.servers.get(name) else {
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
            let should_logout = existing_client_id != next_client_id || patch.clear_client_secret;
            (next_oauth, should_logout)
        };

        let found = modify_config_file(&self.user_config_path, |file| {
            if let Some(entry) = file.mcp_servers.get_mut(name) {
                entry.oauth = next_oauth.clone();
                Ok((true, true))
            } else {
                Ok((false, false))
            }
        })
        .map_err(|e| e.to_string())?;
        if !found {
            return Err(format!("MCP server '{name}' not found in user config"));
        }

        let (old_client, should_connect) = {
            let mut guard = self.lock_state()?;
            let Some(srv) = guard.servers.get_mut(name) else {
                return Err(format!("MCP server '{name}' not found"));
            };
            srv.configured.config.oauth = next_oauth;
            srv.generation = srv.generation.wrapping_add(1);
            srv.auth_in_progress = false;
            let next_status = initial_status(&srv.configured);
            let old = srv.clear_connection(next_status);
            let should_connect = srv.configured.enabled && srv.configured.trusted;
            guard.prune_loaded_tools();
            (old, should_connect)
        };
        self.bump_config_generation();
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
        let lookup = self.resolve_env_lookup()?;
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
    ) -> Result<(McpClient, Vec<Tool>, Option<String>), ConnectFailure> {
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

        let tool_call_timeout = configured
            .config
            .tool_call_timeout_or(self.tool_call_timeout);

        match connect_and_list(
            configured,
            &lookup,
            bearer.clone(),
            self.http_timeout,
            tool_call_timeout,
        ) {
            Ok((client, tools)) => Ok((client, tools, bearer)),
            Err(McpError::NeedsAuth {
                www_authenticate, ..
            }) => {
                if let Some(url) = http_target {
                    if let Ok(recovery) = refresh_or_adopt_access_token_with_config(
                        &self.auth_store_path,
                        &configured.name,
                        &url,
                        bearer.as_deref(),
                        www_authenticate.as_deref(),
                        resolved_oauth.as_ref(),
                        self.http_timeout,
                    ) {
                        if let Some(new_token) = recovery.auth.access_token {
                            match connect_and_list(
                                configured,
                                &lookup,
                                Some(new_token.clone()),
                                self.http_timeout,
                                tool_call_timeout,
                            ) {
                                Ok((client, tools)) => {
                                    return Ok((client, tools, Some(new_token)));
                                }
                                Err(McpError::NeedsAuth {
                                    www_authenticate: retry_hdr,
                                    ..
                                }) => {
                                    if recovery.adopted_from_disk {
                                        if let Ok(fallback) =
                                            refresh_or_adopt_access_token_with_config(
                                                &self.auth_store_path,
                                                &configured.name,
                                                &url,
                                                Some(&new_token),
                                                retry_hdr.as_deref(),
                                                resolved_oauth.as_ref(),
                                                self.http_timeout,
                                            )
                                        {
                                            if let Some(refreshed_token) =
                                                fallback.auth.access_token
                                            {
                                                if refreshed_token != new_token {
                                                    match connect_and_list(
                                                        configured,
                                                        &lookup,
                                                        Some(refreshed_token.clone()),
                                                        self.http_timeout,
                                                        tool_call_timeout,
                                                    ) {
                                                        Ok((client, tools)) => {
                                                            return Ok((
                                                                client,
                                                                tools,
                                                                Some(refreshed_token),
                                                            ));
                                                        }
                                                        Err(McpError::NeedsAuth {
                                                            www_authenticate: hdr2,
                                                            ..
                                                        }) => {
                                                            return Err(ConnectFailure::NeedsAuth(
                                                                hdr2,
                                                            ));
                                                        }
                                                        Err(e) => {
                                                            return Err(ConnectFailure::Error(
                                                                e.to_string(),
                                                            ));
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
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
        let _ = self.sync_from_disk_if_changed();
        let mut guard = self.lock_state().unwrap_or_else(|e| panic!("{e}"));
        if let Some(ref cached) = guard.cached_tool_specs {
            return cached.clone();
        }
        let specs = guard.compute_tool_specs();
        guard.cached_tool_specs = Some(specs.clone());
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
                    return self.redact_outcome_cached(ToolOutcome::err(msg), root);
                }
                return ToolOutcome::err(format!(
                    "MCP server '{filter}' is not connected. Connected servers: {}",
                    connected_servers.join(", ")
                ));
            }
        }

        let mut candidates: Vec<(McpToolInfo, EffectiveToolApproval)> = Vec::new();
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
                let effective = evaluate_tool_approval(
                    srv.configured.approval,
                    &srv.configured.config.tool_approvals,
                    &tool.name,
                    tool.read_only_hint,
                );
                candidates.push((tool.clone(), effective));
            }
        }
        candidates.sort_by(|a, b| a.0.exposed_name.cmp(&b.0.exposed_name));

        let mut selected: Vec<(McpToolInfo, EffectiveToolApproval)> = Vec::new();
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
        let active_selected: Vec<(McpToolInfo, EffectiveToolApproval)> = selected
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
            for (tool, effective) in &sorted_summary {
                lines.push(format!(
                    "- {} (server: {}, {}): {}",
                    tool.exposed_name,
                    tool.server,
                    approval_note(*effective, tool.read_only_hint),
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

        self.redact_outcome_cached(ToolOutcome::ok(lines.join("\n")), root)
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
                let effective = evaluate_tool_approval(
                    srv.configured.approval,
                    &srv.configured.config.tool_approvals,
                    &tool.name,
                    tool.read_only_hint,
                );
                return effective == EffectiveToolApproval::Auto
                    && tool.read_only_hint == Some(true);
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
        let _ = self.sync_from_disk_if_changed();
        if exposed_name == MCP_LOAD_TOOLS_NAME {
            return Some(self.execute_load_tools(args, root));
        }

        enum ExposedLookup {
            Connected(
                Box<ConfiguredServer>,
                Arc<McpClient>,
                Option<String>,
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
                        srv.active_bearer_token.clone(),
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

        let (configured, client, active_bearer_token, tool, generation) = match lookup {
            ExposedLookup::Connected(c, cl, tok, t, g) => (c, cl, tok, t, g),
            ExposedLookup::Unavailable(outcome) => {
                return Some(self.redact_outcome_cached(outcome, root));
            }
            ExposedLookup::Unknown => return None,
        };

        let effective = evaluate_tool_approval(
            configured.approval,
            &configured.config.tool_approvals,
            &tool.name,
            tool.read_only_hint,
        );

        match effective {
            EffectiveToolApproval::Deny => {
                return Some(ToolOutcome::err(format!(
                    "MCP tool '{}' on server '{}' is denied by per-tool approval policy",
                    tool.name, tool.server
                )));
            }
            EffectiveToolApproval::Ask => {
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
                let args_summary = match self.format_args_for_approval_cached(args, root) {
                    Ok(summary) => summary,
                    Err(e) => return Some(ToolOutcome::err(e)),
                };
                let policy_desc = if configured.config.tool_approvals.contains_key(&tool.name) {
                    "tool override 'ask'".to_string()
                } else {
                    configured.approval.to_string()
                };
                let details = blyte_agent::approval::McpToolDetails {
                    server: tool.server.clone(),
                    tool: tool.name.clone(),
                    args_summary,
                    policy: policy_desc,
                };
                if approver.ask_mcp_tool(&details) != Approval::Approved {
                    return Some(ToolOutcome::err(format!(
                        "MCP tool '{}/{}' was denied by user",
                        tool.server, tool.name
                    )));
                }
            }
            EffectiveToolApproval::Auto => {}
        }

        let call_result = client.call_tool(&tool.name, args.clone());
        let call_result = match call_result {
            Ok(res) => Ok(res),
            Err(McpError::NeedsAuth {
                www_authenticate,
                status,
            }) => self.retry_call_after_refresh(
                &configured,
                generation,
                active_bearer_token.as_deref(),
                &tool.name,
                args,
                www_authenticate,
                status,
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

        Some(self.redact_outcome_cached(raw_outcome, root))
    }

    fn install_refreshed_client(
        &self,
        server_name: &str,
        generation: u64,
        new_client: McpClient,
        new_token: String,
    ) -> Result<(), McpError> {
        let new_arc = Arc::new(new_client);
        let dropped = {
            let mut guard = self.lock_state().map_err(McpError::Protocol)?;
            if let Some(srv) = guard.servers.get_mut(server_name) {
                if srv.generation == generation && srv.configured.enabled && srv.configured.trusted
                {
                    let old = srv.client.replace(new_arc);
                    srv.active_bearer_token = Some(new_token);
                    srv.status = ServerStatus::Connected;
                    srv.last_www_authenticate = None;
                    old
                } else {
                    Some(new_arc)
                }
            } else {
                Some(new_arc)
            }
        };
        drop(dropped);
        Ok(())
    }

    fn mark_server_needs_auth(
        &self,
        server_name: &str,
        generation: u64,
        www_authenticate: Option<String>,
    ) -> Result<(), McpError> {
        let old_client = {
            let mut guard = self.lock_state().map_err(McpError::Protocol)?;
            let old = if let Some(srv) = guard.servers.get_mut(server_name) {
                if srv.generation == generation && srv.configured.enabled && srv.configured.trusted
                {
                    let old = srv.clear_connection(ServerStatus::NeedsAuth);
                    srv.last_www_authenticate = www_authenticate;
                    old
                } else {
                    None
                }
            } else {
                None
            };
            guard.prune_loaded_tools();
            old
        };
        drop(old_client);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn retry_call_after_refresh(
        &self,
        configured: &ConfiguredServer,
        generation: u64,
        failed_access_token: Option<&str>,
        tool_name: &str,
        args: &Value,
        www_authenticate: Option<String>,
        initial_status: u16,
    ) -> Result<ToolCallResult, McpError> {
        let mut final_www_authenticate = www_authenticate.clone();
        if configured.transport_kind == TransportKind::Http {
            if let Ok(lookup) = self.resolve_env_lookup() {
                if let Ok(ServerTransport::Http { url, headers }) =
                    configured.resolve_transport(&lookup)
                {
                    let resolved_oauth = configured.resolve_oauth(&lookup).ok().flatten();
                    if !has_authorization_header(&headers) {
                        if let Ok(recovery) = refresh_or_adopt_access_token_with_config(
                            &self.auth_store_path,
                            &configured.name,
                            &url,
                            failed_access_token,
                            www_authenticate.as_deref(),
                            resolved_oauth.as_ref(),
                            self.http_timeout,
                        ) {
                            let tool_call_timeout = configured
                                .config
                                .tool_call_timeout_or(self.tool_call_timeout);
                            if let Some(new_token) = recovery.auth.access_token {
                                match try_connect_and_call(
                                    configured,
                                    &lookup,
                                    new_token.clone(),
                                    tool_name,
                                    args,
                                    self.http_timeout,
                                    tool_call_timeout,
                                ) {
                                    Ok((new_client, outcome)) => {
                                        self.install_refreshed_client(
                                            &configured.name,
                                            generation,
                                            new_client,
                                            new_token,
                                        )?;
                                        return outcome;
                                    }
                                    Err(McpError::NeedsAuth {
                                        www_authenticate: retry_www_auth,
                                        status,
                                    }) => {
                                        final_www_authenticate = retry_www_auth.clone();
                                        if recovery.adopted_from_disk {
                                            if let Ok(fallback) =
                                                refresh_or_adopt_access_token_with_config(
                                                    &self.auth_store_path,
                                                    &configured.name,
                                                    &url,
                                                    Some(&new_token),
                                                    retry_www_auth.as_deref(),
                                                    resolved_oauth.as_ref(),
                                                    self.http_timeout,
                                                )
                                            {
                                                if let Some(refreshed_token) =
                                                    fallback.auth.access_token
                                                {
                                                    if refreshed_token != new_token {
                                                        match try_connect_and_call(
                                                            configured,
                                                            &lookup,
                                                            refreshed_token.clone(),
                                                            tool_name,
                                                            args,
                                                            self.http_timeout,
                                                            tool_call_timeout,
                                                        ) {
                                                            Ok((new_client, outcome)) => {
                                                                self.install_refreshed_client(
                                                                    &configured.name,
                                                                    generation,
                                                                    new_client,
                                                                    refreshed_token,
                                                                )?;
                                                                return outcome;
                                                            }
                                                            Err(McpError::NeedsAuth {
                                                                www_authenticate: hdr2,
                                                                status: st2,
                                                            }) => {
                                                                self.mark_server_needs_auth(
                                                                    &configured.name,
                                                                    generation,
                                                                    hdr2.clone(),
                                                                )?;
                                                                return Err(McpError::NeedsAuth {
                                                                    www_authenticate: hdr2,
                                                                    status: st2,
                                                                });
                                                            }
                                                            Err(other) => return Err(other),
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        self.mark_server_needs_auth(
                                            &configured.name,
                                            generation,
                                            final_www_authenticate.clone(),
                                        )?;
                                        return Err(McpError::NeedsAuth {
                                            www_authenticate: final_www_authenticate,
                                            status,
                                        });
                                    }
                                    Err(other) => return Err(other),
                                }
                            }
                        }
                    }
                }
            }
        }

        self.mark_server_needs_auth(&configured.name, generation, final_www_authenticate.clone())?;
        Err(McpError::NeedsAuth {
            www_authenticate: final_www_authenticate,
            status: initial_status,
        })
    }

    fn lock_disk_sync_fps(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, DiskSyncFingerprints>, String> {
        self.disk_sync_fps
            .lock()
            .map_err(|_| "MCP disk sync fingerprint lock is poisoned".to_string())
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EffectiveToolApproval {
    Auto,
    Ask,
    Deny,
}

fn evaluate_tool_approval(
    server_policy: ApprovalPolicy,
    tool_approvals: &BTreeMap<String, ToolApprovalMode>,
    tool_name: &str,
    read_only_hint: Option<bool>,
) -> EffectiveToolApproval {
    match tool_approvals.get(tool_name).copied() {
        Some(ToolApprovalMode::Deny) => EffectiveToolApproval::Deny,
        Some(ToolApprovalMode::Auto) => EffectiveToolApproval::Auto,
        Some(ToolApprovalMode::Ask) => EffectiveToolApproval::Ask,
        None => match server_policy {
            ApprovalPolicy::Auto => EffectiveToolApproval::Auto,
            ApprovalPolicy::ReadOnly => {
                if read_only_hint == Some(true) {
                    EffectiveToolApproval::Auto
                } else {
                    EffectiveToolApproval::Ask
                }
            }
            ApprovalPolicy::Ask => EffectiveToolApproval::Ask,
        },
    }
}

fn find_matching_tools_by_name(
    candidates: &[(McpToolInfo, EffectiveToolApproval)],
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

fn approval_note(effective: EffectiveToolApproval, read_only_hint: Option<bool>) -> &'static str {
    match effective {
        EffectiveToolApproval::Deny => "denied by policy",
        EffectiveToolApproval::Ask => "requires approval",
        EffectiveToolApproval::Auto => {
            if read_only_hint == Some(true) {
                "read-only, auto-run"
            } else {
                "auto-run"
            }
        }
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
    handshake_timeout: Duration,
    tool_call_timeout: Duration,
) -> Result<(McpClient, Vec<Tool>), McpError> {
    let (mut client, _) =
        McpClient::connect_server(configured, lookup, bearer_token, handshake_timeout)?;
    client.set_tool_call_timeout(tool_call_timeout);
    let tools = client.list_tools()?;
    Ok((client, tools))
}

fn try_connect_and_call(
    configured: &ConfiguredServer,
    lookup: &EnvLookup,
    bearer_token: String,
    tool_name: &str,
    args: &Value,
    handshake_timeout: Duration,
    tool_call_timeout: Duration,
) -> Result<(McpClient, Result<ToolCallResult, McpError>), McpError> {
    let (mut new_client, _) =
        McpClient::connect_server(configured, lookup, Some(bearer_token), handshake_timeout)?;
    new_client.set_tool_call_timeout(tool_call_timeout);
    match new_client.call_tool(tool_name, args.clone()) {
        Err(McpError::NeedsAuth {
            www_authenticate,
            status,
        }) => Err(McpError::NeedsAuth {
            www_authenticate,
            status,
        }),
        other => Ok((new_client, other)),
    }
}

fn resolve_restored_project_servers(
    root: &Path,
    proj_path: &Path,
    proj_file: &McpConfigFile,
    trust_store: &ProjectTrustStore,
    removed_user_names: &[String],
) -> Result<Vec<ConfiguredServer>, String> {
    let mut restored = Vec::new();
    for name in removed_user_names {
        let Some(cfg) = proj_file.mcp_servers.get(name) else {
            continue;
        };
        let Ok(transport_kind) = cfg.resolve_transport_kind(name) else {
            continue;
        };
        let trusted = trust_store
            .is_trusted(root, name, cfg)
            .map_err(|e| format!("failed to check project trust for MCP server '{name}': {e}"))?;
        restored.push(ConfiguredServer {
            name: name.clone(),
            source: ServerSource::Project,
            source_path: proj_path.to_path_buf(),
            enabled: cfg.enabled,
            approval: cfg.approval,
            trusted,
            transport_kind,
            config: cfg.clone(),
        });
    }
    Ok(restored)
}

fn only_approval_policy_changed(old: &ConfiguredServer, new: &ConfiguredServer) -> bool {
    old.name == new.name
        && old.source == new.source
        && old.source_path == new.source_path
        && old.enabled == new.enabled
        && old.trusted == new.trusted
        && old.transport_kind == new.transport_kind
        && old.config.transport == new.config.transport
        && old.config.command == new.config.command
        && old.config.args == new.config.args
        && old.config.env == new.config.env
        && old.config.url == new.config.url
        && old.config.headers == new.config.headers
        && old.config.oauth == new.config.oauth
        && old.config.enabled == new.config.enabled
        && old.config.timeout_secs == new.config.timeout_secs
}

fn has_usable_auth_credentials(entry: &StoredServerAuth) -> bool {
    entry
        .access_token
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty())
        || entry
            .refresh_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
}

fn auth_entry_hash(entry: &StoredServerAuth) -> [u8; 32] {
    let mut hasher = Sha256::new();
    let update_opt = |h: &mut Sha256, opt: Option<&str>| match opt {
        Some(s) => {
            h.update([1u8]);
            h.update((s.len() as u64).to_be_bytes());
            h.update(s.as_bytes());
        }
        None => h.update([0u8]),
    };
    update_opt(&mut hasher, Some(&entry.server_url));
    update_opt(&mut hasher, entry.authorization_server.as_deref());
    update_opt(&mut hasher, entry.token_endpoint.as_deref());
    update_opt(&mut hasher, entry.client_id.as_deref());
    update_opt(&mut hasher, entry.client_secret.as_deref());
    update_opt(&mut hasher, entry.redirect_uri.as_deref());
    update_opt(&mut hasher, entry.access_token.as_deref());
    update_opt(&mut hasher, entry.refresh_token.as_deref());
    update_opt(&mut hasher, entry.token_type.as_deref());
    update_opt(&mut hasher, entry.scope.as_deref());
    match entry.expires_at {
        Some(exp) => {
            hasher.update([1u8]);
            hasher.update(exp.to_be_bytes());
        }
        None => hasher.update([0u8]),
    }
    hasher.finalize().into()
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

#[cfg(test)]
fn apply_all_redactors(text: &str, root: &Path, auth_store_path: &Path) -> Result<String, String> {
    apply_all_redactors_with_extra(text, root, auth_store_path, &[])
}

#[cfg(test)]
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

#[cfg(test)]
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
            cached_tool_specs: None,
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
    fn poisoned_transport_returns_error_outcome() {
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

        struct PoisonedTransport;
        impl crate::mcp::client::McpTransport for PoisonedTransport {
            fn send_request(
                &self,
                _request_id: u64,
                _method: &str,
                _params: Option<Value>,
                _timeout: Duration,
            ) -> Result<Value, McpError> {
                Err(McpError::Protocol(
                    "MCP transport lock for server 'demo' is poisoned".to_string(),
                ))
            }

            fn send_notification(
                &self,
                _method: &str,
                _params: Option<Value>,
                _timeout: Duration,
            ) -> Result<(), McpError> {
                Ok(())
            }
        }

        let client_arc = Arc::new(McpClient::new(PoisonedTransport));

        {
            let mut guard = manager.state.lock().unwrap();
            let srv = guard.servers.get_mut("demo").unwrap();
            srv.client = Some(client_arc);
            srv.status = ServerStatus::Connected;
            srv.set_tools(vec![McpToolInfo {
                server: "demo".to_string(),
                name: "ping".to_string(),
                exposed_name: "mcp__demo__ping".to_string(),
                description: None,
                input_schema: json!({ "type": "object", "properties": {} }),
                read_only_hint: Some(true),
            }]);
            guard.invalidate_tool_specs();
        }

        let outcome = manager
            .execute_exposed_tool("mcp__demo__ping", &json!({}), td.path(), None)
            .expect("poisoned transport should return an error outcome");
        assert!(outcome.is_error);
        assert!(
            outcome.content.contains("poisoned"),
            "expected poisoned transport error, got: {}",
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

    #[test]
    fn redactor_cache_reuses_arc_and_invalidates_on_file_and_config_changes() {
        let td = tempfile::tempdir().unwrap();
        let repo = td.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join(".env"), "REPO_KEY=repo-secret-value-111111\n").unwrap();

        let cfg_path = td.path().join("mcp.json");
        let trust_path = td.path().join("mcp-trust.json");
        let auth_path = td.path().join("mcp-auth.json");

        let manager = McpManager::new(
            cfg_path.clone(),
            Some(repo.clone()),
            trust_path,
            auth_path.clone(),
        )
        .unwrap()
        .with_env_lookup(EnvLookup::from_maps(BTreeMap::new(), BTreeMap::new()));

        let r1 = manager.combined_redactor(&repo).unwrap();
        let r2 = manager.combined_redactor(&repo).unwrap();
        assert!(Arc::ptr_eq(&r1, &r2));
        let out = manager.redact_text("leak repo-secret-value-111111", &repo);
        assert!(!out.contains("repo-secret-value-111111"));

        std::fs::write(
            repo.join(".env"),
            "REPO_KEY=repo-secret-value-111111\nREPO_KEY_2=repo-secret-value-2222222\n",
        )
        .unwrap();
        let r3 = manager.combined_redactor(&repo).unwrap();
        assert!(!Arc::ptr_eq(&r2, &r3));
        let out = manager.redact_text("leak repo-secret-value-2222222", &repo);
        assert!(!out.contains("repo-secret-value-2222222"));

        let mut store = McpAuthStore::default();
        store.upsert(
            "remote",
            crate::mcp::oauth::StoredServerAuth {
                access_token: Some("auth-token-secret-333333".to_string()),
                refresh_token: Some("refresh-token-secret-444444".to_string()),
                ..Default::default()
            },
        );
        store.save(&auth_path).unwrap();
        let r4 = manager.combined_redactor(&repo).unwrap();
        assert!(!Arc::ptr_eq(&r3, &r4));
        let r5 = manager.combined_redactor(&repo).unwrap();
        assert!(Arc::ptr_eq(&r4, &r5));
        let out = manager.redact_text(
            "tokens auth-token-secret-333333 refresh-token-secret-444444",
            &repo,
        );
        assert!(!out.contains("auth-token-secret-333333"));
        assert!(!out.contains("refresh-token-secret-444444"));

        let mut headers = BTreeMap::new();
        headers.insert(
            "X-Api-Key".to_string(),
            "header-secret-value-555555".to_string(),
        );
        let mut cfg = ServerConfig::http("http://127.0.0.1:1/mcp", headers, ApprovalPolicy::Auto);
        cfg.enabled = false;
        let _ = manager.add_server("remote", cfg, true).unwrap();

        let r6 = manager.combined_redactor(&repo).unwrap();
        assert!(!Arc::ptr_eq(&r5, &r6));
        let out = manager.redact_text("hdr header-secret-value-555555", &repo);
        assert!(!out.contains("header-secret-value-555555"));
    }

    #[test]
    fn precomputed_tool_stats_and_cached_specs_track_connect_load_disconnect() {
        let td = tempfile::tempdir().unwrap();
        let cfg_path = td.path().join("mcp.json");
        let mut cfg_alpha = ServerConfig::http(
            "http://127.0.0.1:1/alpha",
            BTreeMap::new(),
            ApprovalPolicy::Auto,
        );
        cfg_alpha.enabled = true;
        let mut cfg_beta = ServerConfig::http(
            "http://127.0.0.1:1/beta",
            BTreeMap::new(),
            ApprovalPolicy::Auto,
        );
        cfg_beta.enabled = true;
        add_user_server(&cfg_path, "alpha", cfg_alpha, false).unwrap();
        add_user_server(&cfg_path, "beta", cfg_beta, false).unwrap();

        let manager = McpManager::new(
            cfg_path,
            None,
            td.path().join("mcp-trust.json"),
            td.path().join("mcp-auth.json"),
        )
        .unwrap();

        struct DummyTransport;
        impl crate::mcp::client::McpTransport for DummyTransport {
            fn send_request(
                &self,
                _request_id: u64,
                _method: &str,
                _params: Option<Value>,
                _timeout: Duration,
            ) -> Result<Value, McpError> {
                Ok(json!({}))
            }
            fn send_notification(
                &self,
                _method: &str,
                _params: Option<Value>,
                _timeout: Duration,
            ) -> Result<(), McpError> {
                Ok(())
            }
        }

        let alpha_tools = vec![
            McpToolInfo {
                server: "alpha".to_string(),
                name: "ping".to_string(),
                exposed_name: "mcp__alpha__ping".to_string(),
                description: Some("Ping".to_string()),
                input_schema: json!({ "type": "object", "properties": { "q": { "type": "string" } } }),
                read_only_hint: Some(true),
            },
            McpToolInfo {
                server: "alpha".to_string(),
                name: "pong".to_string(),
                exposed_name: "mcp__alpha__pong".to_string(),
                description: Some("Pong".to_string()),
                input_schema: json!({ "type": "object", "properties": {} }),
                read_only_hint: Some(true),
            },
        ];
        let alpha_expected_bytes: usize = alpha_tools
            .iter()
            .map(|t| {
                serde_json::to_vec(&t.input_schema).unwrap().len()
                    + t.description.as_deref().map_or(0, str::len)
            })
            .sum();

        {
            let mut guard = manager.state.lock().unwrap();
            let srv = guard.servers.get_mut("alpha").unwrap();
            srv.client = Some(Arc::new(McpClient::new(DummyTransport)));
            srv.status = ServerStatus::Connected;
            srv.set_tools(alpha_tools);
            guard.invalidate_tool_specs();
            assert_eq!(guard.live_tool_stats(), (2, alpha_expected_bytes));
        }

        let specs = manager.tool_specs();
        let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["mcp__alpha__ping", "mcp__alpha__pong"]);
        assert!(manager.state.lock().unwrap().cached_tool_specs.is_some());

        let big_desc = "x".repeat(DEFERRED_SCHEMA_BYTES_THRESHOLD + 128);
        let beta_tools = vec![McpToolInfo {
            server: "beta".to_string(),
            name: "huge".to_string(),
            exposed_name: "mcp__beta__huge".to_string(),
            description: Some("Huge".to_string()),
            input_schema: json!({
                "type": "object",
                "properties": { "payload": { "type": "string", "description": big_desc } }
            }),
            read_only_hint: Some(true),
        }];
        let beta_expected_bytes: usize = beta_tools
            .iter()
            .map(|t| {
                serde_json::to_vec(&t.input_schema).unwrap().len()
                    + t.description.as_deref().map_or(0, str::len)
            })
            .sum();

        {
            let mut guard = manager.state.lock().unwrap();
            let srv = guard.servers.get_mut("beta").unwrap();
            srv.client = Some(Arc::new(McpClient::new(DummyTransport)));
            srv.status = ServerStatus::Connected;
            srv.set_tools(beta_tools);
            guard.invalidate_tool_specs();
            assert_eq!(
                guard.live_tool_stats(),
                (3, alpha_expected_bytes + beta_expected_bytes)
            );
        }

        let deferred_specs = manager.tool_specs();
        let deferred_names: Vec<&str> = deferred_specs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(deferred_names, vec![MCP_LOAD_TOOLS_NAME]);

        let load_res = manager
            .execute_exposed_tool(
                MCP_LOAD_TOOLS_NAME,
                &json!({ "names": ["mcp__alpha__ping"] }),
                td.path(),
                None,
            )
            .unwrap();
        assert!(!load_res.is_error);

        let loaded_specs = manager.tool_specs();
        let loaded_names: Vec<&str> = loaded_specs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(loaded_names, vec![MCP_LOAD_TOOLS_NAME, "mcp__alpha__ping"]);

        let _ = manager.disconnect_server("beta").unwrap();
        {
            let guard = manager.state.lock().unwrap();
            assert_eq!(guard.live_tool_stats(), (2, alpha_expected_bytes));
        }
        let after_disconnect_specs = manager.tool_specs();
        let after_names: Vec<&str> = after_disconnect_specs
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(after_names, vec!["mcp__alpha__ping", "mcp__alpha__pong"]);
    }

    #[test]
    fn resolve_restored_project_servers_fails_when_project_trust_check_errors() {
        let td = tempfile::tempdir().unwrap();
        let existing_root = td.path().join("repo");
        std::fs::create_dir_all(&existing_root).unwrap();
        let missing_root = td.path().join("missing-repo");

        let cfg = ServerConfig::http(
            "http://127.0.0.1:1/mcp",
            BTreeMap::new(),
            ApprovalPolicy::ReadOnly,
        );
        let mut proj_file = McpConfigFile::default();
        proj_file
            .mcp_servers
            .insert("shared".to_string(), cfg.clone());
        let removed = vec!["shared".to_string()];

        let mut trust_store = ProjectTrustStore::default();
        let err = resolve_restored_project_servers(
            &missing_root,
            &missing_root.join(".mcp.json"),
            &proj_file,
            &trust_store,
            &removed,
        )
        .expect_err(
            "unreadable or missing project root must fail trust check instead of falling back",
        );
        assert!(
            err.contains("shared"),
            "expected error to name server 'shared', got: {err}"
        );
        assert!(
            err.contains(&missing_root.display().to_string()),
            "expected error to name missing project root '{}', got: {err}",
            missing_root.display()
        );

        let untrusted = resolve_restored_project_servers(
            &existing_root,
            &existing_root.join(".mcp.json"),
            &proj_file,
            &trust_store,
            &removed,
        )
        .unwrap();
        assert_eq!(untrusted.len(), 1);
        assert!(!untrusted[0].trusted);

        trust_store.trust(&existing_root, "shared", &cfg).unwrap();
        let trusted = resolve_restored_project_servers(
            &existing_root,
            &existing_root.join(".mcp.json"),
            &proj_file,
            &trust_store,
            &removed,
        )
        .unwrap();
        assert_eq!(trusted.len(), 1);
        assert!(trusted[0].trusted);
    }

    #[test]
    fn retry_call_after_refresh_propagates_non_auth_errors_without_marking_needs_auth() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for step in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut raw_buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw_buf.extend_from_slice(&chunk[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let headers = String::from_utf8_lossy(&raw_buf[..pos]);
                            for line in headers.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw_buf.len() >= end + content_len {
                            break;
                        }
                    }
                }
                let end = header_end.unwrap_or(raw_buf.len());
                let body = String::from_utf8_lossy(&raw_buf[end..]);
                let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let id = parsed.get("id").cloned().unwrap_or(json!(1));
                let method = parsed["method"].as_str().unwrap_or("");
                let resp = match (step, method) {
                    (0, "initialize") => {
                        let b = serde_json::to_string(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": crate::mcp::protocol::MCP_PROTOCOL_VERSION,
                                "capabilities": {},
                                "serverInfo": {"name": "mock", "version": "1"}
                            }
                        }))
                        .unwrap();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            b.len(),
                            b
                        )
                    }
                    (1, "notifications/initialized") => {
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string()
                    }
                    (2, "tools/list") => {
                        let b = serde_json::to_string(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [{
                                    "name": "echo",
                                    "description": "echo tool",
                                    "inputSchema": {"type": "object", "properties": {}},
                                    "annotations": {"readOnlyHint": true}
                                }]
                            }
                        }))
                        .unwrap();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            b.len(),
                            b
                        )
                    }
                    (3, "initialize") => {
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 14\r\nConnection: close\r\n\r\nupstream broke"
                            .to_string()
                    }
                    other => panic!("unexpected mock step {other:?}"),
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let td = tempfile::tempdir().unwrap();
        let user_path = td.path().join("mcp.json");
        let trust_path = td.path().join("mcp-trust.json");
        let auth_path = td.path().join("mcp-auth.json");
        let url = format!("http://127.0.0.1:{port}/mcp");
        add_user_server(
            &user_path,
            "remote",
            ServerConfig::http(&url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
            false,
        )
        .unwrap();

        let mut store = McpAuthStore::default();
        store.servers.insert(
            "remote".to_string(),
            StoredServerAuth {
                server_url: url.clone(),
                access_token: Some("old-token".to_string()),
                ..Default::default()
            },
        );
        store.save(&auth_path).unwrap();

        let manager = McpManager::new(user_path, None, trust_path, auth_path.clone()).unwrap();
        let snap = manager.connect_server("remote").unwrap();
        assert_eq!(snap.status, ServerStatus::Connected);

        let mut updated_store = McpAuthStore::default();
        updated_store.servers.insert(
            "remote".to_string(),
            StoredServerAuth {
                server_url: url,
                access_token: Some("fresh-disk-token".to_string()),
                ..Default::default()
            },
        );
        updated_store.save(&auth_path).unwrap();

        let (configured, generation) = {
            let guard = manager.state.lock().unwrap();
            let srv = guard.servers.get("remote").unwrap();
            (srv.configured.clone(), srv.generation)
        };
        let err = manager
            .retry_call_after_refresh(
                &configured,
                generation,
                Some("old-token"),
                "echo",
                &json!({}),
                Some("Bearer error=\"invalid_token\"".to_string()),
                401,
            )
            .unwrap_err();
        assert!(
            matches!(err, McpError::HttpStatus { status: 500, .. }),
            "expected HttpStatus(500) to propagate, got: {err:?}"
        );
        let after = manager.get_server("remote").unwrap();
        assert_eq!(
            after.status,
            ServerStatus::Connected,
            "non-auth retry failure must not flip server status to NeedsAuth"
        );
        server.join().unwrap();
    }
}
