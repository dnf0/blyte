//! Layered configuration loading (`~/.config/blyte/config.toml`, `blyte.toml`, `--config`/`BLYTE_CONFIG`), gate detection, and rendering.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Environment variable pointing to an explicit caller-supplied config file.
pub const CONFIG_ENV: &str = "BLYTE_CONFIG";

/// Origin of the effective `[dispatch] gate` setting after merging config layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateOrigin {
    UserConfig,
    RepoConfig { from_main: bool },
    ExplicitConfig,
}

/// Result of loading and merging all applicable configuration layers.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    pub config: RepoConfig,
    pub any_loaded: bool,
    pub repo_from_main: bool,
    pub gate_origin: Option<GateOrigin>,
    pub gate_source_path: Option<PathBuf>,
    pub repo_raw_toml: Option<String>,
}

/// Default value for `[dispatch] fix_round`: enabled (`true`) is the intended default.
fn default_fix_round() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchConfig {
    pub gate: Option<String>,
    pub setup: Option<String>,
    pub base_check: Option<bool>,
    pub comments: Option<String>,
    /// Whether to run one fix round when the fresh review confirms fallbacks or raises concerns.
    /// Defaults to `true`.
    #[serde(default = "default_fix_round")]
    pub fix_round: bool,
    pub model: Option<String>,
    pub max_seconds: Option<u64>,
    pub max_turns: Option<u32>,
    pub max_cost: Option<f64>,
    pub fold_budget: Option<usize>,
    pub network: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub allow_read: Vec<String>,
}

impl Default for DispatchConfig {
    fn default() -> Self {
        Self {
            gate: None,
            setup: None,
            base_check: None,
            comments: None,
            fix_round: default_fix_round(),
            model: None,
            max_seconds: None,
            max_turns: None,
            max_cost: None,
            fold_budget: None,
            network: None,
            env: BTreeMap::new(),
            allow_read: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentMode {
    Gate,
    Review,
    Off,
}

/// Resolves `[dispatch] comments`, defaulting to [`CommentMode::Review`] when omitted.
pub fn comment_mode(value: Option<&str>) -> Result<CommentMode, String> {
    match value {
        None | Some("review") => Ok(CommentMode::Review),
        Some("gate") => Ok(CommentMode::Gate),
        Some("off") => Ok(CommentMode::Off),
        Some(value) => Err(format!(
            "blyte.toml: [dispatch] comments must be \"gate\", \"review\" or \"off\", not \"{value}\""
        )),
    }
}

#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewConfig {
    #[serde(default)]
    pub risky: Vec<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PublishApproval {
    #[default]
    Auto,
    Ask,
}

/// Direct-turn permission mode for a surface.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    serde::Serialize,
    serde::Deserialize,
    clap::ValueEnum,
)]
#[value(rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum PermissionMode {
    #[default]
    Ask,
    Trusted,
    Auto,
}

impl PermissionMode {
    /// Returns the canonical lowercase string name of this mode (`"ask"`, `"trusted"`, or `"auto"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Trusted => "trusted",
            Self::Auto => "auto",
        }
    }

    /// Encodes this mode as an integer for lock-free atomic storage (`0 = Ask`, `1 = Trusted`, `2 = Auto`).
    pub fn to_u8(self) -> u8 {
        match self {
            Self::Ask => 0,
            Self::Trusted => 1,
            Self::Auto => 2,
        }
    }

    /// Decodes an atomic integer back into a [`PermissionMode`], defaulting unknown values to `Ask`.
    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Trusted,
            2 => Self::Auto,
            _ => Self::Ask,
        }
    }
}

impl std::fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Default check timeout in seconds when `timeout_secs` is omitted on a custom auth check.
pub const DEFAULT_CUSTOM_AUTH_CHECK_TIMEOUT_SECS: u64 = 15;
/// Minimum allowed check timeout in seconds for a custom auth check.
pub const MIN_CUSTOM_AUTH_CHECK_TIMEOUT_SECS: u64 = 1;
/// Maximum allowed check timeout in seconds for a custom auth check.
pub const MAX_CUSTOM_AUTH_CHECK_TIMEOUT_SECS: u64 = 60;

/// Configuration for a custom CLI authentication check shown in the surface health banner.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomAuthCheckConfig {
    pub name: String,
    pub check: String,
    pub login: String,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

impl CustomAuthCheckConfig {
    /// Returns the effective check timeout in seconds, defaulting to 15s and clamped to `1..=60`.
    pub fn effective_timeout_secs(&self) -> u64 {
        self.timeout_secs
            .unwrap_or(DEFAULT_CUSTOM_AUTH_CHECK_TIMEOUT_SECS)
            .clamp(
                MIN_CUSTOM_AUTH_CHECK_TIMEOUT_SECS,
                MAX_CUSTOM_AUTH_CHECK_TIMEOUT_SECS,
            )
    }

    /// Returns the effective check timeout as a [`std::time::Duration`].
    pub fn effective_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.effective_timeout_secs())
    }
}

/// Advisory review flag categories that may be opted into via `[surface] auto_accept_flags`.
/// Hard security and integrity flags are never represented here and cannot be auto-accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AutoAcceptFlag {
    RefusedReads,
    Fallbacks,
    Comments,
    HostCommands,
    ModelReviewLow,
    ModelReviewMedium,
}

impl AutoAcceptFlag {
    /// All concrete advisory flag categories covered by the `"advisory"` alias.
    pub const ALL_ADVISORY: &'static [Self] = &[
        Self::RefusedReads,
        Self::Fallbacks,
        Self::Comments,
        Self::HostCommands,
        Self::ModelReviewLow,
        Self::ModelReviewMedium,
    ];

    /// Canonical configuration name for this advisory flag category.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RefusedReads => "refused_reads",
            Self::Fallbacks => "fallbacks",
            Self::Comments => "comments",
            Self::HostCommands => "host_commands",
            Self::ModelReviewLow => "model_review_low",
            Self::ModelReviewMedium => "model_review_medium",
        }
    }
}

/// Valid string values accepted in `[surface] auto_accept_flags`.
pub const VALID_AUTO_ACCEPT_FLAGS: &[&str] = &[
    "refused_reads",
    "fallbacks",
    "comments",
    "host_commands",
    "model_review_low",
    "model_review_medium",
    "advisory",
];

/// Expands configured `[surface] auto_accept_flags` entries (including the `"advisory"` alias)
/// into the deduplicated set of concrete [`AutoAcceptFlag`] categories, rejecting unknown or
/// unsupported names.
pub fn resolve_auto_accept_flags(
    entries: &[String],
) -> Result<std::collections::BTreeSet<AutoAcceptFlag>, String> {
    let mut resolved = std::collections::BTreeSet::new();
    for raw in entries {
        match raw.as_str() {
            "refused_reads" => {
                resolved.insert(AutoAcceptFlag::RefusedReads);
            }
            "fallbacks" => {
                resolved.insert(AutoAcceptFlag::Fallbacks);
            }
            "comments" => {
                resolved.insert(AutoAcceptFlag::Comments);
            }
            "host_commands" => {
                resolved.insert(AutoAcceptFlag::HostCommands);
            }
            "model_review_low" => {
                resolved.insert(AutoAcceptFlag::ModelReviewLow);
            }
            "model_review_medium" => {
                resolved.insert(AutoAcceptFlag::ModelReviewMedium);
            }
            "advisory" => {
                resolved.extend(AutoAcceptFlag::ALL_ADVISORY.iter().copied());
            }
            other => {
                return Err(format!(
                    "[surface] auto_accept_flags contains unknown or unsupported flag `{other}`; allowed values: {}",
                    VALID_AUTO_ACCEPT_FLAGS.join(", ")
                ));
            }
        }
    }
    Ok(resolved)
}

/// Origin of the effective auto-accept advisory flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoAcceptOrigin {
    /// Explicitly configured via `[surface] auto_accept_flags` (or empty when not in Auto mode).
    Configured,
    /// Implicitly defaulted to `"advisory"` because the surface is in Auto mode with
    /// `[surface] auto_accept_flags` unset.
    AutoModeDefault,
}

/// Effective auto-accept advisory flags together with their origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveAutoAcceptFlags {
    pub flags: std::collections::BTreeSet<AutoAcceptFlag>,
    pub origin: AutoAcceptOrigin,
}

fn deserialize_optional_auto_accept_flags<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Option<Vec<String>> = serde::Deserialize::deserialize(deserializer)?;
    if let Some(ref entries) = raw {
        resolve_auto_accept_flags(entries).map_err(serde::de::Error::custom)?;
    }
    Ok(raw)
}

/// Loads the repository's effective `[surface] auto_accept_flags` configuration together with its
/// origin.
///
/// When `is_auto_mode` is `Some(value)`, that live surface mode takes precedence over config;
/// when `None`, the configured `[surface]` effective permission mode is used (defaulting to
/// `false` when no config is present).
///
/// If `[surface] auto_accept_flags` was explicitly configured in any layer (including explicit
/// `[]` opt-out), that set is returned. Otherwise, when in Auto mode, the `"advisory"` set is
/// returned with [`AutoAcceptOrigin::AutoModeDefault`]; in Ask/Trusted mode, an empty set is
/// returned.
pub fn load_effective_auto_accept_flags_with_origin(
    root: &Path,
    is_auto_mode: Option<bool>,
) -> Result<EffectiveAutoAcceptFlags, String> {
    match load_with_fallback(root)? {
        Some((cfg, _)) => {
            let effective_auto = is_auto_mode
                .unwrap_or_else(|| cfg.surface.effective_permission_mode() == PermissionMode::Auto);
            cfg.surface.effective_auto_accept_flags(effective_auto)
        }
        None => SurfaceConfig::default().effective_auto_accept_flags(is_auto_mode.unwrap_or(false)),
    }
}

/// Loads the repository's effective `[surface] auto_accept_flags` set for the given Auto-mode
/// state.
///
/// When `[surface] auto_accept_flags` is explicitly configured in any layer (including `[]`),
/// that set is returned. When unset, returns all `"advisory"` categories in Auto mode and an
/// empty set otherwise.
pub fn load_effective_auto_accept_flags(
    root: &Path,
    is_auto_mode: bool,
) -> Result<std::collections::BTreeSet<AutoAcceptFlag>, String> {
    Ok(load_effective_auto_accept_flags_with_origin(root, Some(is_auto_mode))?.flags)
}

/// Loads the repository's effective `[surface] auto_accept_flags` configuration and resolves it
/// into concrete [`AutoAcceptFlag`] categories without Auto-mode defaulting. Returns an empty
/// set when no config is present.
pub fn load_auto_accept_flags(
    root: &Path,
) -> Result<std::collections::BTreeSet<AutoAcceptFlag>, String> {
    load_effective_auto_accept_flags(root, false)
}

fn default_true() -> bool {
    true
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSurfaceConfig {
    #[serde(default)]
    publish: PublishApproval,
    #[serde(default)]
    land_check: Option<String>,
    #[serde(default)]
    gh_user: Option<String>,
    #[serde(default)]
    gh_users: BTreeMap<String, String>,
    #[serde(default)]
    auth_checks: Vec<CustomAuthCheckConfig>,
    #[serde(default = "default_true")]
    web: bool,
    #[serde(default = "default_true")]
    browser: bool,
    #[serde(default = "default_true")]
    include_default_process: bool,
    #[serde(default)]
    yolo: bool,
    #[serde(default)]
    permission_mode: Option<PermissionMode>,
    #[serde(default, deserialize_with = "deserialize_optional_auto_accept_flags")]
    auto_accept_flags: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(from = "RawSurfaceConfig")]
pub struct SurfaceConfig {
    pub publish: PublishApproval,
    pub land_check: Option<String>,
    /// Optional GitHub CLI username used to resolve `GH_TOKEN` via `gh auth token --user <user>`
    /// when `GH_TOKEN` is not already set in the environment.
    pub gh_user: Option<String>,
    /// Optional mapping from lowercase GitHub repository owner to GitHub CLI username used to
    /// resolve `GH_TOKEN` via `gh auth token --user <user>` when `gh_user` and `GH_TOKEN` are unset.
    pub gh_users: BTreeMap<String, String>,
    pub auth_checks: Vec<CustomAuthCheckConfig>,
    pub web: bool,
    pub browser: bool,
    /// Whether to include blyte's built-in `process.md` workflow prompt in the conversation
    /// model's system prompt. Defaults to `true`.
    pub include_default_process: bool,
    /// Auto-approve unsandboxed commands, writes, MCP tools, publish, and land in this surface.
    pub yolo: bool,
    /// Structured direct-turn permission mode (`ask`, `trusted`, or `auto`). Overrides `yolo` when set.
    pub permission_mode: Option<PermissionMode>,
    /// Opt-in list of advisory review flag categories to auto-accept when a verified run has
    /// only flags covered by this list. Defaults to `"advisory"` in Auto mode when unset, or
    /// empty in Ask/Trusted mode.
    pub auto_accept_flags: Vec<String>,
    /// Whether `[surface] auto_accept_flags` was explicitly configured in any config layer
    /// (distinguishing an explicit `[]` opt-out from an unset default).
    pub auto_accept_flags_explicit: bool,
}

impl From<RawSurfaceConfig> for SurfaceConfig {
    fn from(raw: RawSurfaceConfig) -> Self {
        let (auto_accept_flags, auto_accept_flags_explicit) = match raw.auto_accept_flags {
            Some(flags) => (flags, true),
            None => (Vec::new(), false),
        };
        Self {
            publish: raw.publish,
            land_check: raw.land_check,
            gh_user: raw.gh_user,
            gh_users: raw.gh_users,
            auth_checks: raw.auth_checks,
            web: raw.web,
            browser: raw.browser,
            include_default_process: raw.include_default_process,
            yolo: raw.yolo,
            permission_mode: raw.permission_mode,
            auto_accept_flags,
            auto_accept_flags_explicit,
        }
    }
}

impl SurfaceConfig {
    /// Returns the effective permission mode from this configuration:
    /// `permission_mode` when set, otherwise `Auto` if `yolo` is true, else `Ask`.
    pub fn effective_permission_mode(&self) -> PermissionMode {
        self.permission_mode.unwrap_or(if self.yolo {
            PermissionMode::Auto
        } else {
            PermissionMode::Ask
        })
    }

    /// Returns the expanded set of concrete advisory flags configured for auto-acceptance.
    pub fn resolved_auto_accept_flags(
        &self,
    ) -> Result<std::collections::BTreeSet<AutoAcceptFlag>, String> {
        resolve_auto_accept_flags(&self.auto_accept_flags)
    }

    /// Returns the effective advisory flags and their origin for the given Auto-mode state.
    pub fn effective_auto_accept_flags(
        &self,
        is_auto_mode: bool,
    ) -> Result<EffectiveAutoAcceptFlags, String> {
        if self.auto_accept_flags_explicit || !self.auto_accept_flags.is_empty() {
            Ok(EffectiveAutoAcceptFlags {
                flags: resolve_auto_accept_flags(&self.auto_accept_flags)?,
                origin: AutoAcceptOrigin::Configured,
            })
        } else if is_auto_mode {
            Ok(EffectiveAutoAcceptFlags {
                flags: AutoAcceptFlag::ALL_ADVISORY.iter().copied().collect(),
                origin: AutoAcceptOrigin::AutoModeDefault,
            })
        } else {
            Ok(EffectiveAutoAcceptFlags {
                flags: std::collections::BTreeSet::new(),
                origin: AutoAcceptOrigin::Configured,
            })
        }
    }
}

impl Default for SurfaceConfig {
    fn default() -> Self {
        Self {
            publish: PublishApproval::default(),
            land_check: None,
            gh_user: None,
            gh_users: BTreeMap::new(),
            auth_checks: Vec::new(),
            web: true,
            browser: true,
            include_default_process: true,
            yolo: false,
            permission_mode: None,
            auto_accept_flags: Vec::new(),
            auto_accept_flags_explicit: false,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UserAuthChecksSurfaceSection {
    #[serde(default)]
    auth_checks: Vec<CustomAuthCheckConfig>,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UserAuthChecksFile {
    #[serde(default)]
    auth_checks: Vec<CustomAuthCheckConfig>,
    #[serde(default)]
    surface: UserAuthChecksSurfaceSection,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoConfig {
    #[serde(default)]
    pub dispatch: DispatchConfig,
    #[serde(default)]
    pub review: ReviewConfig,
    #[serde(default)]
    pub surface: SurfaceConfig,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialDispatchConfig {
    gate: Option<String>,
    setup: Option<String>,
    base_check: Option<bool>,
    comments: Option<String>,
    fix_round: Option<bool>,
    model: Option<String>,
    max_seconds: Option<u64>,
    max_turns: Option<u32>,
    max_cost: Option<f64>,
    fold_budget: Option<usize>,
    network: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    allow_read: Vec<String>,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialReviewConfig {
    #[serde(default)]
    risky: Vec<String>,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialSurfaceConfig {
    publish: Option<PublishApproval>,
    land_check: Option<String>,
    gh_user: Option<String>,
    #[serde(default)]
    gh_users: BTreeMap<String, String>,
    #[serde(default)]
    auth_checks: Vec<CustomAuthCheckConfig>,
    web: Option<bool>,
    browser: Option<bool>,
    include_default_process: Option<bool>,
    yolo: Option<bool>,
    #[serde(default)]
    permission_mode: Option<PermissionMode>,
    #[serde(default)]
    auto_accept_flags: Option<Vec<String>>,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialRepoConfig {
    #[serde(default)]
    dispatch: PartialDispatchConfig,
    #[serde(default)]
    review: PartialReviewConfig,
    #[serde(default)]
    surface: PartialSurfaceConfig,
}

fn apply_partial(target: &mut RepoConfig, layer: PartialRepoConfig) {
    if let Some(gate) = layer.dispatch.gate {
        target.dispatch.gate = Some(gate);
    }
    if let Some(setup) = layer.dispatch.setup {
        target.dispatch.setup = Some(setup);
    }
    if let Some(base_check) = layer.dispatch.base_check {
        target.dispatch.base_check = Some(base_check);
    }
    if let Some(comments) = layer.dispatch.comments {
        target.dispatch.comments = Some(comments);
    }
    if let Some(fix_round) = layer.dispatch.fix_round {
        target.dispatch.fix_round = fix_round;
    }
    if let Some(model) = layer.dispatch.model {
        target.dispatch.model = Some(model);
    }
    if let Some(max_seconds) = layer.dispatch.max_seconds {
        target.dispatch.max_seconds = Some(max_seconds);
    }
    if let Some(max_turns) = layer.dispatch.max_turns {
        target.dispatch.max_turns = Some(max_turns);
    }
    if let Some(max_cost) = layer.dispatch.max_cost {
        target.dispatch.max_cost = Some(max_cost);
    }
    if let Some(fold_budget) = layer.dispatch.fold_budget {
        target.dispatch.fold_budget = Some(fold_budget);
    }
    if let Some(network) = layer.dispatch.network {
        target.dispatch.network = Some(network);
    }
    for (name, value) in layer.dispatch.env {
        target.dispatch.env.insert(name, value);
    }
    for entry in layer.dispatch.allow_read {
        if !target.dispatch.allow_read.contains(&entry) {
            target.dispatch.allow_read.push(entry);
        }
    }

    for pattern in layer.review.risky {
        if !target.review.risky.contains(&pattern) {
            target.review.risky.push(pattern);
        }
    }

    if let Some(publish) = layer.surface.publish {
        target.surface.publish = publish;
    }
    if let Some(land_check) = layer.surface.land_check {
        target.surface.land_check = Some(land_check);
    }
    if let Some(gh_user) = layer.surface.gh_user {
        if gh_user.is_empty() {
            target.surface.gh_user = None;
        } else {
            target.surface.gh_user = Some(gh_user);
        }
    }
    for (owner, gh_user) in layer.surface.gh_users {
        if gh_user.is_empty() {
            target.surface.gh_users.remove(&owner);
        } else {
            target.surface.gh_users.insert(owner, gh_user);
        }
    }
    if !layer.surface.auth_checks.is_empty() {
        let existing = std::mem::take(&mut target.surface.auth_checks);
        target.surface.auth_checks = merge_auth_checks(existing, layer.surface.auth_checks);
    }
    if let Some(web) = layer.surface.web {
        target.surface.web = web;
    }
    if let Some(browser) = layer.surface.browser {
        target.surface.browser = browser;
    }
    if let Some(include_default_process) = layer.surface.include_default_process {
        target.surface.include_default_process = include_default_process;
    }
    if let Some(yolo) = layer.surface.yolo {
        target.surface.yolo = yolo;
    }
    if let Some(permission_mode) = layer.surface.permission_mode {
        target.surface.permission_mode = Some(permission_mode);
    }
    if let Some(auto_accept_flags) = layer.surface.auto_accept_flags {
        target.surface.auto_accept_flags = auto_accept_flags;
        target.surface.auto_accept_flags_explicit = true;
    }
}

fn load_partial_file(
    path: &Path,
    required: bool,
    allow_read_base: &Path,
) -> Result<Option<(PartialRepoConfig, String)>, String> {
    let content = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if !required && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut partial: PartialRepoConfig =
        toml::from_str(&content).map_err(|e| format!("{}: {e}", path.display()))?;
    for (name, value) in &partial.dispatch.env {
        if name.starts_with("BLYTE_") {
            return Err(format!(
                "{}: variable `{name}` starts with BLYTE_: blyte's own settings are not set from blyte.toml",
                path.display()
            ));
        }
        if blyte_agent::shell::credential_like(name, value) {
            return Err(format!(
                "{}: variable `{name}` looks like a credential; credentials are never set from blyte.toml",
                path.display()
            ));
        }
    }
    if !partial.dispatch.allow_read.is_empty() {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        expand_allow_read(
            &partial.dispatch.allow_read,
            home.as_deref(),
            allow_read_base,
        )?;
    }
    if !partial.review.risky.is_empty() {
        build_risky_globset(&partial.review.risky)
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    validate_auth_checks(
        &mut partial.surface.auth_checks,
        &path.display().to_string(),
        "[[surface.auth_checks]]",
    )?;
    if let Some(raw_gh_user) = partial.surface.gh_user.as_deref() {
        partial.surface.gh_user = Some(validate_gh_user(raw_gh_user, &path.display().to_string())?);
    }
    if !partial.surface.gh_users.is_empty() {
        let raw_gh_users = std::mem::take(&mut partial.surface.gh_users);
        partial.surface.gh_users = validate_gh_users(raw_gh_users, &path.display().to_string())?;
    }
    if let Some(ref raw_flags) = partial.surface.auto_accept_flags {
        resolve_auto_accept_flags(raw_flags).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(Some((partial, content)))
}

fn validate_gh_identifier(raw: &str, source: &str, field: &str) -> Result<String, String> {
    if raw.chars().any(|c| c.is_control() && c != '\t') {
        return Err(format!(
            "{source}: {field} must not contain control characters"
        ));
    }
    let trimmed = raw.trim();
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!(
            "{source}: {field} must not contain whitespace or control characters"
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_gh_user(raw: &str, source: &str) -> Result<String, String> {
    validate_gh_identifier(raw, source, "[surface] gh_user")
}

fn validate_gh_users(
    raw_map: BTreeMap<String, String>,
    source: &str,
) -> Result<BTreeMap<String, String>, String> {
    let mut normalized = BTreeMap::new();
    for (raw_owner, raw_user) in raw_map {
        let owner = validate_gh_identifier(&raw_owner, source, "[surface.gh_users] owner key")?
            .to_ascii_lowercase();
        if owner.is_empty() {
            return Err(format!(
                "{source}: [surface.gh_users] owner key must not be empty"
            ));
        }
        let user = validate_gh_identifier(
            &raw_user,
            source,
            &format!("[surface.gh_users] username for owner `{owner}`"),
        )?;
        normalized.insert(owner, user);
    }
    Ok(normalized)
}

/// Resolves the user global config path from explicit `XDG_CONFIG_HOME` / `HOME` values.
pub fn user_config_path_from(
    xdg: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(dir) = xdg.filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("blyte").join("config.toml"));
    }
    home.filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join(".config/blyte/config.toml"))
}

/// Returns the user global config path (`$XDG_CONFIG_HOME/blyte/config.toml` or `~/.config/blyte/config.toml`).
pub fn user_config_path() -> Option<PathBuf> {
    user_config_path_from(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Resolves the explicit config file path, giving CLI `--config` precedence over `BLYTE_CONFIG`.
pub fn explicit_config_path_from(
    cli_path: Option<&Path>,
    env_val: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(path) = cli_path {
        return Some(path.to_path_buf());
    }
    env_val.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Returns the explicit config path from `BLYTE_CONFIG`, if set and non-empty.
pub fn explicit_config_path() -> Option<PathBuf> {
    explicit_config_path_from(None, std::env::var_os(CONFIG_ENV).as_deref())
}

/// Loads and merges configuration from explicit layer paths without running git discovery
/// when the caller already knows the main checkout path.
pub fn load_layered_from_with_main(
    root: &Path,
    main_dir: Option<&Path>,
    user_path: Option<&Path>,
    explicit_path: Option<&Path>,
) -> Result<LoadedConfig, String> {
    let main_fallback = main_dir.filter(|m| *m != root);
    let allow_read_base = main_fallback.unwrap_or(root);

    let mut config = RepoConfig::default();
    let mut any_loaded = false;
    let mut repo_from_main = false;
    let mut gate_origin = None;
    let mut gate_source_path = None;
    let mut repo_raw_toml = None;

    if let Some(path) = user_path {
        if let Some((partial, _raw)) = load_partial_file(path, false, allow_read_base)? {
            any_loaded = true;
            if partial.dispatch.gate.is_some() {
                gate_origin = Some(GateOrigin::UserConfig);
                gate_source_path = Some(path.to_path_buf());
            }
            apply_partial(&mut config, partial);
        }
    }

    let root_path = root.join("blyte.toml");
    if let Some((partial, raw)) = load_partial_file(&root_path, false, allow_read_base)? {
        any_loaded = true;
        repo_from_main = false;
        repo_raw_toml = Some(raw);
        if partial.dispatch.gate.is_some() {
            gate_origin = Some(GateOrigin::RepoConfig { from_main: false });
            gate_source_path = Some(root_path);
        }
        apply_partial(&mut config, partial);
    } else if let Some(main) = main_fallback {
        let main_path = main.join("blyte.toml");
        if let Some((partial, raw)) = load_partial_file(&main_path, false, allow_read_base)? {
            any_loaded = true;
            repo_from_main = true;
            repo_raw_toml = Some(raw);
            if partial.dispatch.gate.is_some() {
                gate_origin = Some(GateOrigin::RepoConfig { from_main: true });
                gate_source_path = Some(main_path);
            }
            apply_partial(&mut config, partial);
        }
    }

    if let Some(path) = explicit_path {
        if let Some((partial, _raw)) = load_partial_file(path, true, allow_read_base)? {
            any_loaded = true;
            if partial.dispatch.gate.is_some() {
                gate_origin = Some(GateOrigin::ExplicitConfig);
                gate_source_path = Some(path.to_path_buf());
            }
            apply_partial(&mut config, partial);
        }
    }

    Ok(LoadedConfig {
        config,
        any_loaded,
        repo_from_main,
        gate_origin,
        gate_source_path,
        repo_raw_toml,
    })
}

/// Loads and merges configuration from explicit layer paths in precedence order:
/// defaults -> user config -> repo `blyte.toml` (falling back to main checkout) -> explicit config.
pub fn load_layered_from(
    root: &Path,
    user_path: Option<&Path>,
    explicit_path: Option<&Path>,
) -> Result<LoadedConfig, String> {
    let main_dir = main_checkout(root);
    load_layered_from_with_main(root, main_dir.as_deref(), user_path, explicit_path)
}

/// Loads and merges configuration from user config (`~/.config/blyte/config.toml`), repo `blyte.toml`,
/// and explicit `--config` / `BLYTE_CONFIG`, reusing a pre-resolved main checkout directory.
pub fn load_layered_with_main(
    root: &Path,
    main_dir: Option<&Path>,
    explicit_cli_path: Option<&Path>,
) -> Result<LoadedConfig, String> {
    let user_path = user_config_path();
    let explicit_path =
        explicit_config_path_from(explicit_cli_path, std::env::var_os(CONFIG_ENV).as_deref());
    load_layered_from_with_main(
        root,
        main_dir,
        user_path.as_deref(),
        explicit_path.as_deref(),
    )
}

/// Loads and merges configuration from user config (`~/.config/blyte/config.toml`), repo `blyte.toml`,
/// and explicit `--config` / `BLYTE_CONFIG`.
pub fn load_layered(root: &Path, explicit_cli_path: Option<&Path>) -> Result<LoadedConfig, String> {
    let user_path = user_config_path();
    let explicit_path =
        explicit_config_path_from(explicit_cli_path, std::env::var_os(CONFIG_ENV).as_deref());
    load_layered_from(root, user_path.as_deref(), explicit_path.as_deref())
}

pub fn match_risky_paths(
    patterns: &[String],
    changed_files: &[String],
) -> Result<Vec<String>, String> {
    if patterns.is_empty() || changed_files.is_empty() {
        return Ok(Vec::new());
    }
    let set = build_risky_globset(patterns)?;
    let mut matched = Vec::new();
    for file in changed_files {
        if set.is_match(file) && !matched.contains(file) {
            matched.push(file.clone());
        }
    }
    Ok(matched)
}

fn build_risky_globset(patterns: &[String]) -> Result<globset::GlobSet, String> {
    let mut builder = globset::GlobSetBuilder::new();
    for raw in patterns {
        let pat = raw.trim();
        if pat.is_empty() {
            return Err("[review] risky contains an empty glob".to_string());
        }
        let glob = globset::GlobBuilder::new(pat)
            .literal_separator(true)
            .build()
            .map_err(|e| format!("[review] risky glob `{raw}` is invalid: {e}"))?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|e| format!("[review] risky globs are invalid: {e}"))
}

pub fn load(root: &Path) -> Result<Option<RepoConfig>, String> {
    let path = root.join("blyte.toml");
    let allow_read_base = main_checkout(root).unwrap_or_else(|| root.to_path_buf());
    let Some((partial, _raw)) = load_partial_file(&path, false, &allow_read_base)? else {
        return Ok(None);
    };
    let mut config = RepoConfig::default();
    apply_partial(&mut config, partial);
    Ok(Some(config))
}

fn validate_auth_checks(
    checks: &mut [CustomAuthCheckConfig],
    source: &str,
    section: &str,
) -> Result<(), String> {
    for (idx, check) in checks.iter_mut().enumerate() {
        let name = check.name.trim();
        if name.is_empty() {
            return Err(format!(
                "{source}: {section}[{idx}] `name` must not be empty"
            ));
        }
        if check.check.trim().is_empty() {
            return Err(format!(
                "{source}: {section} `{name}`: `check` must not be empty"
            ));
        }
        if check.login.trim().is_empty() {
            return Err(format!(
                "{source}: {section} `{name}`: `login` must not be empty"
            ));
        }
        if let Some(secs) = check.timeout_secs {
            check.timeout_secs = Some(secs.clamp(
                MIN_CUSTOM_AUTH_CHECK_TIMEOUT_SECS,
                MAX_CUSTOM_AUTH_CHECK_TIMEOUT_SECS,
            ));
        }
    }
    Ok(())
}

/// Resolves the user-level `auth-checks.toml` path from explicit `XDG_CONFIG_HOME` / `HOME` values.
pub fn user_auth_checks_path_from(
    xdg: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(dir) = xdg.filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("blyte").join("auth-checks.toml"));
    }
    home.filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join(".config/blyte/auth-checks.toml"))
}

/// Returns the user-level custom auth checks file path (`$XDG_CONFIG_HOME/blyte/auth-checks.toml`
/// or `~/.config/blyte/auth-checks.toml`).
pub fn user_auth_checks_path() -> Option<PathBuf> {
    user_auth_checks_path_from(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Loads and validates custom auth checks from a user-level TOML file.
/// Returns an empty list if `path` does not exist; returns an error on I/O, parse, or validation failures.
pub fn load_user_auth_checks_from(path: &Path) -> Result<Vec<CustomAuthCheckConfig>, String> {
    let content = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut parsed: UserAuthChecksFile =
        toml::from_str(&content).map_err(|e| format!("{}: {e}", path.display()))?;
    let source = path.display().to_string();
    validate_auth_checks(&mut parsed.auth_checks, &source, "[[auth_checks]]")?;
    validate_auth_checks(
        &mut parsed.surface.auth_checks,
        &source,
        "[[surface.auth_checks]]",
    )?;
    Ok(merge_auth_checks(
        parsed.auth_checks,
        parsed.surface.auth_checks,
    ))
}

/// Merges lower- and higher-precedence custom auth checks, deduplicated by case-insensitive `name`
/// with higher-precedence entries winning.
pub fn merge_auth_checks(
    user_checks: Vec<CustomAuthCheckConfig>,
    repo_checks: Vec<CustomAuthCheckConfig>,
) -> Vec<CustomAuthCheckConfig> {
    let mut merged: Vec<CustomAuthCheckConfig> = Vec::new();
    for check in user_checks.into_iter().chain(repo_checks) {
        let key = check.name.trim();
        if let Some(existing) = merged
            .iter_mut()
            .find(|c| c.name.trim().eq_ignore_ascii_case(key))
        {
            *existing = check;
        } else {
            merged.push(check);
        }
    }
    merged
}

/// Loads and merges custom auth checks from an explicit optional user config path and the
/// repository's `blyte.toml` (falling back to the main checkout in worktrees) plus `BLYTE_CONFIG`.
pub fn load_auth_checks_with_user_path(
    root: &Path,
    user_path: Option<&Path>,
) -> Result<Vec<CustomAuthCheckConfig>, String> {
    let user_checks = match user_path {
        Some(path) => load_user_auth_checks_from(path)?,
        None => Vec::new(),
    };
    let explicit_path = explicit_config_path();
    let layered = load_layered_from(root, None, explicit_path.as_deref())?;
    Ok(merge_auth_checks(
        user_checks,
        layered.config.surface.auth_checks,
    ))
}

/// Loads and merges effective custom auth checks from user config (`~/.config/blyte/auth-checks.toml`
/// and `~/.config/blyte/config.toml`), repository config (`blyte.toml`), and explicit `--config` /
/// `BLYTE_CONFIG`, with higher layers overriding lower layers by case-insensitive `name`.
pub fn load_auth_checks(root: &Path) -> Result<Vec<CustomAuthCheckConfig>, String> {
    let legacy_user_checks = match user_auth_checks_path() {
        Some(path) => load_user_auth_checks_from(&path)?,
        None => Vec::new(),
    };
    let layered = load_layered(root, None)?;
    Ok(merge_auth_checks(
        legacy_user_checks,
        layered.config.surface.auth_checks,
    ))
}

pub fn expand_allow_read(
    entries: &[String],
    home: Option<&Path>,
    main_checkout: &Path,
) -> Result<Vec<PathBuf>, String> {
    let mut expanded = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry == "~" {
            let h = home
                .filter(|p| !p.as_os_str().is_empty())
                .ok_or_else(|| format!("blyte.toml: cannot expand `{entry}`: HOME is not set"))?;
            expanded.push(h.to_path_buf());
        } else if let Some(suffix) = entry.strip_prefix("~/") {
            let h = home
                .filter(|p| !p.as_os_str().is_empty())
                .ok_or_else(|| format!("blyte.toml: cannot expand `{entry}`: HOME is not set"))?;
            expanded.push(h.join(suffix));
        } else if entry == "$BLYTE_MAIN_CHECKOUT" {
            expanded.push(main_checkout.to_path_buf());
        } else if let Some(suffix) = entry.strip_prefix("$BLYTE_MAIN_CHECKOUT/") {
            expanded.push(main_checkout.join(suffix));
        } else if Path::new(entry).is_absolute() {
            expanded.push(PathBuf::from(entry));
        } else {
            return Err(format!(
                "blyte.toml: allow_read entry `{entry}` is a relative path; paths must be absolute, or start with ~/ or $BLYTE_MAIN_CHECKOUT"
            ));
        }
    }
    Ok(expanded)
}

pub fn main_checkout(root: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let common = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if common.file_name()? != ".git" {
        return None;
    }
    let parent = common.parent()?;
    let parent_canon = parent.canonicalize().ok()?;
    let root_canon = root.canonicalize().ok()?;
    if parent_canon == root_canon {
        return None;
    }
    Some(parent.to_path_buf())
}

pub fn load_with_fallback(root: &Path) -> Result<Option<(RepoConfig, bool)>, String> {
    let loaded = load_layered(root, None)?;
    if loaded.any_loaded {
        Ok(Some((loaded.config, loaded.repo_from_main)))
    } else {
        Ok(None)
    }
}

/// Validates an explicitly supplied configuration file (`--config` or `BLYTE_CONFIG`).
/// Fails fast with an error naming the path if the file is missing, unreadable, or invalid.
pub fn validate_explicit_config(path: &Path, root: &Path) -> Result<(), String> {
    let allow_read_base = main_checkout(root).unwrap_or_else(|| root.to_path_buf());
    load_partial_file(path, true, &allow_read_base)?;
    Ok(())
}

pub fn detect(root: &Path) -> Result<Vec<String>, String> {
    let root_steps = detect_dir(root, root)?;
    if !root_steps.is_empty() {
        return Ok(root_steps);
    }

    let mut steps = Vec::new();
    for rel in discover_monorepo_subprojects(root) {
        let sub_dir = root.join(&rel);
        let sub_steps = detect_dir(&sub_dir, root)?;
        let quoted_rel = shell_quote_if_needed(&rel);
        for cmd in sub_steps {
            steps.push(format!("(cd {quoted_rel} && {cmd})"));
        }
    }
    Ok(steps)
}

/// Discovers monorepo subproject relative paths (1–2 levels deep under common directories)
/// that contain a recognized project manifest or task runner file.
pub fn discover_monorepo_subprojects(root: &Path) -> Vec<String> {
    let mut found = Vec::new();

    for direct in ["backend", "frontend", "api", "web", "server", "client"] {
        let path = root.join(direct);
        if path.is_dir() && has_project_manifest(&path) {
            found.push(direct.to_string());
        }
    }

    for container in ["apps", "packages", "services", "crates"] {
        let container_path = root.join(container);
        let Ok(entries) = std::fs::read_dir(&container_path) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(String::from) else {
                continue;
            };
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "node_modules" | "target" | "dist" | "build" | "__pycache__" | "venv"
                )
            {
                continue;
            }
            if has_project_manifest(&path) {
                found.push(format!("{container}/{name}"));
            }
        }
    }

    found.sort();
    found.dedup();
    found
}

fn has_project_manifest(dir: &Path) -> bool {
    [
        "Cargo.toml",
        "pyproject.toml",
        "package.json",
        "go.mod",
        "Makefile",
        "GNUmakefile",
        "makefile",
        "justfile",
        "Justfile",
        ".justfile",
    ]
    .iter()
    .any(|name| dir.join(name).is_file())
}

fn shell_quote_if_needed(s: &str) -> String {
    let is_safe = !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '.' | '/' | ',' | ':' | '@' | '%' | '+' | '=' | '-')
        });
    if is_safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn detect_dir(dir: &Path, workspace_root: &Path) -> Result<Vec<String>, String> {
    let make = make_targets(dir);
    if make.iter().any(|t| t == "check") {
        return Ok(vec!["make check".to_string()]);
    }
    let from_make: Vec<String> = ["lint", "test"]
        .iter()
        .filter(|t| make.iter().any(|m| m == *t))
        .map(|t| format!("make {t}"))
        .collect();
    if !from_make.is_empty() {
        return Ok(from_make);
    }

    let just = justfile_recipes(dir)?;
    if just.iter().any(|r| r == "check") {
        return Ok(vec!["just check".to_string()]);
    }
    let from_just: Vec<String> = ["lint", "typecheck", "test"]
        .iter()
        .filter(|r| just.iter().any(|j| j == *r))
        .map(|r| format!("just {r}"))
        .collect();
    if !from_just.is_empty() {
        return Ok(from_just);
    }

    let mut steps = Vec::new();

    if dir.join("Cargo.toml").exists() {
        steps.push("cargo fmt --all --check".to_string());
        steps.push("cargo clippy --all-targets -- -D warnings".to_string());
        steps.push("cargo test --workspace --all-targets".to_string());
    }

    let pyproject_path = dir.join("pyproject.toml");
    let pyproject = match std::fs::read_to_string(&pyproject_path) {
        Ok(content) => Some(content),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", pyproject_path.display())),
    };
    if let Some(pyproject) = pyproject {
        let runner = if dir.join("uv.lock").exists() || workspace_root.join("uv.lock").exists() {
            "uv run "
        } else {
            "python3 -m "
        };
        let has_ruff = pyproject.contains("[tool.ruff")
            || dir.join("ruff.toml").exists()
            || dir.join(".ruff.toml").exists()
            || pyproject_lists_dev_tool(&pyproject, "ruff");
        if has_ruff {
            steps.push(format!("{runner}ruff check ."));
        }
        let has_pytest = pyproject.contains("[tool.pytest")
            || dir.join("tests").is_dir()
            || pyproject_lists_dev_tool(&pyproject, "pytest");
        if has_pytest {
            steps.push(format!("{runner}pytest -q"));
        }
    }

    if dir.join("package.json").exists() {
        let runner = if dir.join("pnpm-lock.yaml").exists()
            || workspace_root.join("pnpm-lock.yaml").exists()
        {
            "pnpm"
        } else if dir.join("yarn.lock").exists() || workspace_root.join("yarn.lock").exists() {
            "yarn"
        } else {
            "npm"
        };
        if let Ok(content) = std::fs::read_to_string(dir.join("package.json")) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(scripts) = val.get("scripts").and_then(|s| s.as_object()) {
                    for script in ["lint", "typecheck", "type-check", "check", "test"] {
                        if scripts.contains_key(script) {
                            let cmd = if script == "test" {
                                format!("{runner} test")
                            } else if runner == "yarn" {
                                format!("yarn {script}")
                            } else {
                                format!("{runner} run {script}")
                            };
                            steps.push(cmd);
                        }
                    }
                }
            }
        }
    }

    if dir.join("go.mod").exists() {
        steps.push(r#"test -z "$(gofmt -l .)""#.to_string());
        steps.push("go vet ./...".to_string());
        steps.push("go test ./...".to_string());
    }

    Ok(steps)
}

fn pyproject_lists_dev_tool(pyproject: &str, tool: &str) -> bool {
    let Ok(parsed) = pyproject.parse::<toml::Value>() else {
        return false;
    };
    let matches_req = |val: &toml::Value| -> bool {
        let Some(s) = val.as_str() else {
            return false;
        };
        let pkg = s
            .trim()
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
            .next()
            .unwrap_or("");
        pkg.eq_ignore_ascii_case(tool)
    };
    if let Some(groups) = parsed.get("dependency-groups").and_then(|v| v.as_table()) {
        for group in groups.values() {
            if let Some(arr) = group.as_array() {
                if arr.iter().any(matches_req) {
                    return true;
                }
            }
        }
    }
    if let Some(opt) = parsed
        .get("project")
        .and_then(|p| p.get("optional-dependencies"))
        .and_then(|v| v.as_table())
    {
        for group in opt.values() {
            if let Some(arr) = group.as_array() {
                if arr.iter().any(matches_req) {
                    return true;
                }
            }
        }
    }
    if let Some(arr) = parsed
        .get("tool")
        .and_then(|t| t.get("uv"))
        .and_then(|u| u.get("dev-dependencies"))
        .and_then(|v| v.as_array())
    {
        if arr.iter().any(matches_req) {
            return true;
        }
    }
    false
}

/// The zero-required-argument recipes defined by a `justfile` (or `Justfile`, `.justfile`) at `root`.
fn justfile_recipes(root: &Path) -> Result<Vec<String>, String> {
    let mut text = None;
    for name in ["justfile", "Justfile", ".justfile"] {
        let path = root.join(name);
        match std::fs::read_to_string(&path) {
            Ok(content) => {
                text = Some(content);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    let Some(text) = text else {
        return Ok(Vec::new());
    };
    let mut recipes = Vec::new();
    for line in text.lines() {
        if line.is_empty()
            || line.starts_with([' ', '\t', '#', '['])
            || line.starts_with("set ")
            || line.starts_with("export ")
            || line.starts_with("import")
            || line.starts_with("mod ")
        {
            continue;
        }
        if let Some(after_alias) = line.strip_prefix("alias ") {
            if let Some((name, _)) = after_alias.split_once(":=") {
                let name = name.trim();
                if is_just_identifier(name) {
                    recipes.push(name.to_string());
                }
            }
            continue;
        }
        let cleaned = line.strip_prefix('@').unwrap_or(line);
        let Some((lhs, rhs)) = cleaned.split_once(':') else {
            continue;
        };
        if rhs.starts_with('=') {
            continue;
        }
        let mut parts = lhs.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        if !is_just_identifier(name) {
            continue;
        }
        let all_optional = parts.all(|p| p.contains('='));
        if all_optional {
            recipes.push(name.to_string());
        }
    }
    Ok(recipes)
}

fn is_just_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() && first != '_' {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The targets a `Makefile` (or `makefile`, `GNUmakefile`) at `root` defines: lines of the form
/// `name:` at the start of a line, excluding variable assignments (`name := …`) and special
/// targets (`.PHONY`).
fn make_targets(root: &Path) -> Vec<String> {
    let text = ["GNUmakefile", "makefile", "Makefile"]
        .iter()
        .find_map(|f| std::fs::read_to_string(root.join(f)).ok())
        .unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let (name, rest) = l.split_once(':')?;
            if rest.starts_with('=')
                || name.starts_with(['.', '\t', ' ', '#'])
                || name.contains(['=', '$', ' '])
            {
                return None;
            }
            Some(name.trim().to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn auto_accept_flags_defaults_to_empty() {
        let cfg = RepoConfig::default();
        assert!(cfg.surface.auto_accept_flags.is_empty());
        assert!(cfg.surface.resolved_auto_accept_flags().unwrap().is_empty());

        let parsed: RepoConfig = toml::from_str("").unwrap();
        assert!(parsed.surface.auto_accept_flags.is_empty());

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n",
        )
        .unwrap();
        let loaded = load_layered_from(dir.path(), None, None).unwrap();
        assert!(loaded.config.surface.auto_accept_flags.is_empty());
    }

    #[test]
    fn auto_accept_flags_parses_individual_valid_categories() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("blyte.toml"),
            r#"
[surface]
auto_accept_flags = [
    "refused_reads",
    "fallbacks",
    "comments",
    "host_commands",
    "model_review_low",
    "model_review_medium",
]
"#,
        )
        .unwrap();
        let loaded = load_layered_from(dir.path(), None, None).unwrap();
        let resolved = loaded.config.surface.resolved_auto_accept_flags().unwrap();
        let expected: BTreeSet<AutoAcceptFlag> =
            AutoAcceptFlag::ALL_ADVISORY.iter().copied().collect();
        assert_eq!(resolved, expected);
    }

    #[test]
    fn auto_accept_flags_expands_advisory_alias() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("blyte.toml"),
            "[surface]\nauto_accept_flags = [\"advisory\"]\n",
        )
        .unwrap();
        let loaded = load_layered_from(dir.path(), None, None).unwrap();
        let resolved = loaded.config.surface.resolved_auto_accept_flags().unwrap();
        let expected: BTreeSet<AutoAcceptFlag> = [
            AutoAcceptFlag::RefusedReads,
            AutoAcceptFlag::Fallbacks,
            AutoAcceptFlag::Comments,
            AutoAcceptFlag::HostCommands,
            AutoAcceptFlag::ModelReviewLow,
            AutoAcceptFlag::ModelReviewMedium,
        ]
        .into_iter()
        .collect();
        assert_eq!(resolved, expected);
    }

    #[test]
    fn auto_accept_flags_rejects_unknown_and_security_categories() {
        for bad in [
            "outside_reads",
            "outside_writes",
            "credentials",
            "unlisted_files",
            "unexpected_commit",
            "model_review_high",
            "review_failed",
            "all",
            "ADVISORY",
            "",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("blyte.toml");
            std::fs::write(&path, format!("[surface]\nauto_accept_flags = [{bad:?}]\n")).unwrap();
            let err = load_layered_from(dir.path(), None, None)
                .expect_err(&format!("expected `{bad}` to be rejected"));
            assert!(
                err.contains("auto_accept_flags") && err.contains(bad),
                "unexpected error for `{bad}`: {err}"
            );
            assert!(
                err.contains("advisory") && err.contains("refused_reads"),
                "error should list allowed categories for `{bad}`: {err}"
            );

            let direct_err = toml::from_str::<RepoConfig>(&format!(
                "[surface]\nauto_accept_flags = [{bad:?}]\n"
            ))
            .expect_err(&format!("direct deserialization must reject `{bad}`"));
            assert!(
                direct_err.to_string().contains("auto_accept_flags"),
                "unexpected direct error for `{bad}`: {direct_err}"
            );
        }
    }

    #[test]
    fn auto_accept_flags_merges_cleanly_across_config_layers() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cfg = tmp.path().join("user.toml");
        let repo_dir = tmp.path().join("repo");
        let explicit_cfg = tmp.path().join("explicit.toml");
        std::fs::create_dir_all(&repo_dir).unwrap();

        std::fs::write(
            &user_cfg,
            "[surface]\nauto_accept_flags = [\"refused_reads\", \"comments\"]\n",
        )
        .unwrap();
        std::fs::write(repo_dir.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n").unwrap();

        let inherited = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
        assert_eq!(
            inherited.config.surface.auto_accept_flags,
            vec!["refused_reads".to_string(), "comments".to_string()]
        );

        std::fs::write(
            repo_dir.join("blyte.toml"),
            "[surface]\nauto_accept_flags = []\n",
        )
        .unwrap();
        let opted_out = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
        assert!(opted_out.config.surface.auto_accept_flags.is_empty());

        std::fs::write(
            &explicit_cfg,
            "[surface]\nauto_accept_flags = [\"advisory\"]\n",
        )
        .unwrap();
        let overridden =
            load_layered_from(&repo_dir, Some(&user_cfg), Some(&explicit_cfg)).unwrap();
        assert_eq!(
            overridden.config.surface.auto_accept_flags,
            vec!["advisory".to_string()]
        );
    }

    #[test]
    fn auto_accept_flags_auto_mode_defaults_to_advisory_and_respects_explicit_empty() {
        let all_advisory: BTreeSet<AutoAcceptFlag> =
            AutoAcceptFlag::ALL_ADVISORY.iter().copied().collect();

        let default_cfg = RepoConfig::default();
        assert!(!default_cfg.surface.auto_accept_flags_explicit);
        let auto_default = default_cfg
            .surface
            .effective_auto_accept_flags(true)
            .unwrap();
        assert_eq!(auto_default.flags, all_advisory);
        assert_eq!(auto_default.origin, AutoAcceptOrigin::AutoModeDefault);
        let ask_default = default_cfg
            .surface
            .effective_auto_accept_flags(false)
            .unwrap();
        assert!(ask_default.flags.is_empty());
        assert_eq!(ask_default.origin, AutoAcceptOrigin::Configured);

        let parsed_unset: RepoConfig = toml::from_str("").unwrap();
        assert!(!parsed_unset.surface.auto_accept_flags_explicit);
        assert_eq!(
            parsed_unset
                .surface
                .effective_auto_accept_flags(true)
                .unwrap()
                .flags,
            all_advisory
        );

        let parsed_empty: RepoConfig =
            toml::from_str("[surface]\nauto_accept_flags = []\n").unwrap();
        assert!(parsed_empty.surface.auto_accept_flags_explicit);
        assert!(parsed_empty.surface.auto_accept_flags.is_empty());
        let empty_in_auto = parsed_empty
            .surface
            .effective_auto_accept_flags(true)
            .unwrap();
        assert!(empty_in_auto.flags.is_empty());
        assert_eq!(empty_in_auto.origin, AutoAcceptOrigin::Configured);

        let tmp = tempfile::tempdir().unwrap();
        let user_cfg = tmp.path().join("user.toml");
        let repo_dir = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::write(&user_cfg, "[dispatch]\ngate = \"true\"\n").unwrap();
        std::fs::write(repo_dir.join("blyte.toml"), "[surface]\nweb = true\n").unwrap();

        let unset_layered = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
        assert!(!unset_layered.config.surface.auto_accept_flags_explicit);
        let eff_auto = unset_layered
            .config
            .surface
            .effective_auto_accept_flags(true)
            .unwrap();
        assert_eq!(eff_auto.flags, all_advisory);
        assert_eq!(eff_auto.origin, AutoAcceptOrigin::AutoModeDefault);
        assert!(unset_layered
            .config
            .surface
            .effective_auto_accept_flags(false)
            .unwrap()
            .flags
            .is_empty());

        std::fs::write(
            repo_dir.join("blyte.toml"),
            "[surface]\nauto_accept_flags = []\n",
        )
        .unwrap();
        let opt_out_layered = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
        assert!(opt_out_layered.config.surface.auto_accept_flags_explicit);
        assert!(opt_out_layered
            .config
            .surface
            .effective_auto_accept_flags(true)
            .unwrap()
            .flags
            .is_empty());

        std::fs::write(
            &user_cfg,
            "[surface]\nauto_accept_flags = [\"refused_reads\"]\n",
        )
        .unwrap();
        std::fs::write(repo_dir.join("blyte.toml"), "[surface]\nweb = true\n").unwrap();
        let user_narrow = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
        assert!(user_narrow.config.surface.auto_accept_flags_explicit);
        let eff_narrow = user_narrow
            .config
            .surface
            .effective_auto_accept_flags(true)
            .unwrap();
        assert_eq!(
            eff_narrow.flags,
            BTreeSet::from([AutoAcceptFlag::RefusedReads])
        );
        assert_eq!(eff_narrow.origin, AutoAcceptOrigin::Configured);

        std::fs::write(
            repo_dir.join("blyte.toml"),
            "[surface]\nauto_accept_flags = []\n",
        )
        .unwrap();
        let repo_opt_out = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
        assert!(repo_opt_out.config.surface.auto_accept_flags_explicit);
        assert!(repo_opt_out
            .config
            .surface
            .effective_auto_accept_flags(true)
            .unwrap()
            .flags
            .is_empty());

        let helper_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            helper_dir.path().join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n",
        )
        .unwrap();
        assert_eq!(
            load_effective_auto_accept_flags(helper_dir.path(), true).unwrap(),
            all_advisory
        );
        assert!(load_effective_auto_accept_flags(helper_dir.path(), false)
            .unwrap()
            .is_empty());

        std::fs::write(
            helper_dir.path().join("blyte.toml"),
            "[surface]\nauto_accept_flags = []\n",
        )
        .unwrap();
        assert!(load_effective_auto_accept_flags(helper_dir.path(), true)
            .unwrap()
            .is_empty());

        std::fs::write(
            helper_dir.path().join("blyte.toml"),
            "[surface]\npermission_mode = \"auto\"\n",
        )
        .unwrap();
        let headless_auto =
            load_effective_auto_accept_flags_with_origin(helper_dir.path(), None).unwrap();
        assert_eq!(headless_auto.flags, all_advisory);
        assert_eq!(headless_auto.origin, AutoAcceptOrigin::AutoModeDefault);
        let live_ask_override =
            load_effective_auto_accept_flags_with_origin(helper_dir.path(), Some(false)).unwrap();
        assert!(live_ask_override.flags.is_empty());
    }
}
