use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use blyte_agent::conversation::{
    assemble, start_lines, user_rules_path, Answers, Part, Sources, DEFAULT_PROCESS_SOURCE,
};
use blyte_agent::rules::{strip_skill_blocks, MAX_RULES_CHARS, RULE_FILE};
use blyte_agent::state::State;

use crate::config::PermissionMode;

pub const REFERENCE: &str = include_str!("../assets/conversation/reference.md");
pub const REFERENCE_DISPATCH_TOOL: &str =
    include_str!("../assets/conversation/reference-dispatch-tool.md");
pub const DEFAULT_PROCESS: &str = include_str!("../assets/conversation/process.md");

pub const SANDBOX_ON_PARAGRAPH: &str = "The shell is sandboxed: shell and write tools can write only in `.wt/tasks`, `.wt/scratch`, temporary directories, and the worktree of an open `blyte edit-start` (do not run `git commit` there; `edit-finish` commits). No network or credential reads. Leaving the sandbox (e.g. package install) takes `unsandboxed` with a reason and needs the user's approval, as do writes outside those paths.";
pub const SANDBOX_ON_NO_REPO_PARAGRAPH: &str = "This folder is not a git repository. The shell is sandboxed: shell and write tools can write only in temporary directories, with no network or credential reads. Files here are read-only without the user's approval, and writes are refused while an in-place run is editing. `blyte` allows `dispatch`, `wait`, `status`, and `review` (runs edit in place one at a time; research runs also work; the user can reverse edits with `blyte undo <id>`). Hand off work with `blyte` using `dispatch` and the `task` argument (do not write task files). Leaving the sandbox takes `unsandboxed` with a reason and user approval. Only if the user asks to make this folder a repository (never in their home folder unasked), run `git init` and `git commit --allow-empty -m \"chore: first commit\"` as unsandboxed commands they approve, then add only files they name (never `git add -A` or `git add .`).";
pub const SANDBOX_OFF_PARAGRAPH: &str = "The shell is not sandboxed.";
pub const SANDBOX_OFF_NO_REPO_PARAGRAPH: &str = "This folder is not a git repository. The shell is not sandboxed. Writes here are refused while an in-place run is editing. `blyte` allows `dispatch`, `wait`, `status`, and `review` (runs edit in place one at a time; research runs also work; the user can reverse edits with `blyte undo <id>`). Hand off work with `blyte` using `dispatch` and the `task` argument. Only if the user asks to make this folder a repository (never in their home folder unasked), run `git init` and `git commit --allow-empty -m \"chore: first commit\"`, then add only files they name (never `git add -A` or `git add .`).";
pub const TRUSTED_MODE_PARAGRAPH: &str = "Trusted mode is ON: unsandboxed host commands via `bash(unsandboxed: true)`, outside-sandbox writes, `tell` folder-starts, and `publish` are auto-approved; mutating MCP tools and `land` still ask for approval. (Sealed gates, landing checks, and peer-turn restrictions still apply.)";
pub const AUTO_MODE_PARAGRAPH: &str = "Auto mode is ON: all direct-turn approvals are auto-approved; run host commands directly via `bash(unsandboxed: true)` instead of asking the user to run `! ...` snippets. (Sealed gates, landing checks, and peer-turn restrictions still apply.)";
pub const YOLO_MODE_PARAGRAPH: &str = AUTO_MODE_PARAGRAPH;
const SANDBOX_ON_AUTO_HOST_PARAGRAPH: &str = "The shell is sandboxed: shell and write tools can write only in `.wt/tasks`, `.wt/scratch`, temporary directories, and the worktree of an open `blyte edit-start` (do not run `git commit` there; `edit-finish` commits). No network or credential reads.";
const SANDBOX_ON_NO_REPO_AUTO_HOST_PARAGRAPH: &str = "This folder is not a git repository. The shell is sandboxed: shell and write tools can write only in temporary directories, with no network or credential reads. Writes are refused while an in-place run is editing. `blyte` allows `dispatch`, `wait`, `status`, and `review` (runs edit in place one at a time; research runs also work; the user can reverse edits with `blyte undo <id>`). Hand off work with `blyte` using `dispatch` and the `task` argument (do not write task files). Only if the user asks to make this folder a repository (never in their home folder unasked), run `git init` and `git commit --allow-empty -m \"chore: first commit\"` as unsandboxed commands, then add only files they name (never `git add -A` or `git add .`).";

/// File modification time and byte length used to detect rules changes via `metadata()`.
pub type FileStamp = (SystemTime, u64);

/// Cached `(metadata stamp, rendered rules text)` state for a single `AGENTS.md` file.
pub type CachedRulesEntry = (Option<FileStamp>, Option<String>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedRulesFile {
    path: PathBuf,
    entry: CachedRulesEntry,
}

impl CachedRulesFile {
    fn empty(path: PathBuf) -> Self {
        Self {
            path,
            entry: (None, None),
        }
    }

    fn load(path: PathBuf) -> Result<Self, String> {
        let entry = match stat_file(&path)? {
            Some(_) => read_and_render_rules_file(&path)?,
            None => (None, None),
        };
        Ok(Self { path, entry })
    }

    fn check_refresh(&self) -> Result<Option<CachedRulesEntry>, String> {
        let current_stamp = stat_file(&self.path)?;
        if current_stamp == self.entry.0 {
            return Ok(None);
        }
        let next = match current_stamp {
            Some(_) => read_and_render_rules_file(&self.path)?,
            None => (None, None),
        };
        Ok(Some(next))
    }

    fn apply(&mut self, entry: CachedRulesEntry) {
        self.entry = entry;
    }

    fn as_part(&self) -> Option<Part> {
        self.entry.1.as_ref().map(|text| Part {
            source: self.path.display().to_string(),
            text: text.clone(),
        })
    }

    fn entry(&self) -> &CachedRulesEntry {
        &self.entry
    }
}

fn stat_file(path: &Path) -> Result<Option<FileStamp>, String> {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mtime = meta.modified().map_err(|e| {
                format!(
                    "failed to read modification time for {}: {e}",
                    path.display()
                )
            })?;
            Ok(Some((mtime, meta.len())))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("failed to inspect {}: {e}", path.display())),
    }
}

fn read_and_render_rules_file(path: &Path) -> Result<CachedRulesEntry, String> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok((None, None)),
        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
    };
    let meta = file
        .metadata()
        .map_err(|e| format!("failed to inspect {}: {e}", path.display()))?;
    let mtime = meta.modified().map_err(|e| {
        format!(
            "failed to read modification time for {}: {e}",
            path.display()
        )
    })?;
    let mut raw = String::new();
    file.read_to_string(&mut raw)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    Ok((Some((mtime, meta.len())), render_rules_text(path, &raw)))
}

fn render_rules_text(path: &Path, raw: &str) -> Option<String> {
    let stripped = strip_skill_blocks(raw);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() > MAX_RULES_CHARS {
        let cut: String = trimmed.chars().take(MAX_RULES_CHARS).collect();
        Some(format!(
            "{cut}\n\n[cut at {MAX_RULES_CHARS} characters; the rest is in {}]",
            path.display()
        ))
    } else {
        Some(trimmed.to_string())
    }
}

fn build_reference_and_process(
    dispatch_tool: bool,
    root: &Path,
    sandbox_on: bool,
    include_default_process: bool,
) -> (String, String, String, Option<Part>) {
    let in_repo = blyte_agent::sandbox::is_git_repository(root);
    let (base_reference, default_process) = if dispatch_tool {
        (REFERENCE_DISPATCH_TOOL, None)
    } else if !include_default_process {
        (REFERENCE, None)
    } else if sandbox_on {
        (REFERENCE, Some(DEFAULT_PROCESS.to_string()))
    } else {
        (
            REFERENCE,
            Some(DEFAULT_PROCESS.replace(
                "an unsandboxed command the user approves",
                "a command the user approves",
            )),
        )
    };
    let sandbox_paragraph = match (sandbox_on, in_repo) {
        (true, true) => SANDBOX_ON_PARAGRAPH,
        (true, false) => SANDBOX_ON_NO_REPO_PARAGRAPH,
        (false, true) => SANDBOX_OFF_PARAGRAPH,
        (false, false) => SANDBOX_OFF_NO_REPO_PARAGRAPH,
    };
    let sandbox_auto_host_paragraph = match (sandbox_on, in_repo) {
        (true, true) => SANDBOX_ON_AUTO_HOST_PARAGRAPH,
        (true, false) => SANDBOX_ON_NO_REPO_AUTO_HOST_PARAGRAPH,
        (false, true) => SANDBOX_OFF_PARAGRAPH,
        (false, false) => SANDBOX_OFF_NO_REPO_PARAGRAPH,
    };
    let trimmed_base = base_reference.trim();
    let reference_ask = format!("{trimmed_base}\n\n{sandbox_paragraph}");
    let reference_trusted =
        format!("{trimmed_base}\n\n{sandbox_auto_host_paragraph}\n\n{TRUSTED_MODE_PARAGRAPH}");
    let reference_auto =
        format!("{trimmed_base}\n\n{sandbox_auto_host_paragraph}\n\n{AUTO_MODE_PARAGRAPH}");
    let process = default_process.map(|text| Part {
        source: DEFAULT_PROCESS_SOURCE.to_string(),
        text: text.trim().to_string(),
    });
    (reference_ask, reference_trusted, reference_auto, process)
}

/// Cached conversation instructions that live-reload user (`~/.config/blyte/AGENTS.md`)
/// and repository (`AGENTS.md`) rules when their file metadata changes between turns,
/// and track live permission mode changes.
#[derive(Debug, Clone)]
pub struct ConversationInstructionsCache {
    reference_ask: String,
    reference_trusted: String,
    reference_auto: String,
    permission_mode: PermissionMode,
    answers: Answers,
    process: Option<Part>,
    sandbox_on: bool,
    allowed_in_advance: usize,
    user: Option<CachedRulesFile>,
    repo: CachedRulesFile,
    repo_fallback: Option<CachedRulesFile>,
    instructions: String,
    start_lines: [String; 3],
}

impl ConversationInstructionsCache {
    /// Builds a new cache using the repository's `blyte.toml` and default user rules path.
    pub fn new_with_sandbox(
        dispatch_tool: bool,
        answers: Answers,
        root: &Path,
        sandbox_on: bool,
        allowed_in_advance: usize,
    ) -> Result<Self, String> {
        let include_default_process = match crate::config::load_with_fallback(root)? {
            Some((cfg, _)) => cfg.surface.include_default_process,
            None => true,
        };
        Self::new_with_options_and_user_path(
            dispatch_tool,
            answers,
            root,
            sandbox_on,
            allowed_in_advance,
            include_default_process,
            user_rules_path(),
        )
    }

    /// Builds a new cache with explicit control over `include_default_process` and user rules path.
    pub fn new_with_options_and_user_path(
        dispatch_tool: bool,
        answers: Answers,
        root: &Path,
        sandbox_on: bool,
        allowed_in_advance: usize,
        include_default_process: bool,
        user_path: Option<PathBuf>,
    ) -> Result<Self, String> {
        let (reference_ask, reference_trusted, reference_auto, process) =
            build_reference_and_process(dispatch_tool, root, sandbox_on, include_default_process);
        let user = user_path.map(CachedRulesFile::load).transpose()?;
        let repo = CachedRulesFile::load(root.join(RULE_FILE))?;
        let repo_fallback = match crate::config::main_checkout(root) {
            Some(main) => {
                let path = main.join(RULE_FILE);
                if repo.entry().1.is_some() {
                    Some(CachedRulesFile::empty(path))
                } else {
                    Some(CachedRulesFile::load(path)?)
                }
            }
            None => None,
        };
        let mut cache = Self {
            reference_ask,
            reference_trusted,
            reference_auto,
            permission_mode: PermissionMode::Ask,
            answers,
            process,
            sandbox_on,
            allowed_in_advance,
            user,
            repo,
            repo_fallback,
            instructions: String::new(),
            start_lines: [String::new(), String::new(), String::new()],
        };
        cache.rebuild_rendered();
        Ok(cache)
    }

    /// Returns the currently cached instructions string.
    pub fn instructions(&self) -> &str {
        &self.instructions
    }

    /// Returns the permission mode currently active in the cached instructions.
    pub fn permission_mode(&self) -> PermissionMode {
        self.permission_mode
    }

    /// Returns whether Auto (YOLO) mode guidance is currently active in the cached instructions.
    pub fn yolo(&self) -> bool {
        self.permission_mode == PermissionMode::Auto
    }

    /// Returns the cached `(stamp, rendered)` state for user rules, if a user rules path is configured.
    pub fn user_entry(&self) -> Option<&CachedRulesEntry> {
        self.user.as_ref().map(CachedRulesFile::entry)
    }

    /// Returns the cached `(stamp, rendered)` state for the repository's primary `AGENTS.md`.
    pub fn repo_entry(&self) -> &CachedRulesEntry {
        self.repo.entry()
    }

    /// Consumes the cache and returns the rendered `Built` bundle.
    pub fn into_built(self) -> Built {
        Built {
            instructions: self.instructions,
            start_lines: self.start_lines,
        }
    }

    /// Stats the user and repository `AGENTS.md` files and reloads only when a file's
    /// modification time, byte length, or existence changed.
    ///
    /// Returns `Ok(true)` if the cached instructions string was rebuilt, or `Ok(false)`
    /// if the exact cached string was reused unchanged.
    pub fn refresh(&mut self) -> Result<bool, String> {
        self.refresh_with_mode(self.permission_mode)
    }

    /// Stats the user and repository `AGENTS.md` files and applies the live `permission_mode`,
    /// rebuilding the cached instructions only when either rules metadata or `permission_mode` changed.
    pub fn refresh_with_mode(&mut self, permission_mode: PermissionMode) -> Result<bool, String> {
        let next_user = self
            .user
            .as_ref()
            .map(CachedRulesFile::check_refresh)
            .transpose()?
            .flatten();
        let next_repo = self.repo.check_refresh()?;
        let repo_has_rendered = next_repo
            .as_ref()
            .map_or_else(|| self.repo.entry().1.is_some(), |entry| entry.1.is_some());
        let next_fallback = if !repo_has_rendered {
            self.repo_fallback
                .as_ref()
                .map(CachedRulesFile::check_refresh)
                .transpose()?
                .flatten()
        } else {
            None
        };

        let mode_changed = self.permission_mode != permission_mode;
        if !mode_changed && next_user.is_none() && next_repo.is_none() && next_fallback.is_none() {
            return Ok(false);
        }

        if let (Some(user), Some(entry)) = (self.user.as_mut(), next_user) {
            user.apply(entry);
        }
        if let Some(entry) = next_repo {
            self.repo.apply(entry);
        }
        if let (Some(fallback), Some(entry)) = (self.repo_fallback.as_mut(), next_fallback) {
            fallback.apply(entry);
        }
        self.permission_mode = permission_mode;

        let sources = self.sources();
        let next_instructions = assemble(self.active_reference(), self.answers, &sources);
        if next_instructions == self.instructions {
            return Ok(false);
        }
        let [user_line, repo_line] = start_lines(&sources);
        let sandbox_line = sandbox_start_line(self.sandbox_on, self.allowed_in_advance);
        self.instructions = next_instructions;
        self.start_lines = [user_line, repo_line, sandbox_line];
        Ok(true)
    }

    /// Compatibility helper mapping boolean YOLO state onto `Auto` / `Ask`.
    pub fn refresh_with_yolo(&mut self, yolo: bool) -> Result<bool, String> {
        let mode = if yolo {
            PermissionMode::Auto
        } else {
            PermissionMode::Ask
        };
        self.refresh_with_mode(mode)
    }

    fn active_reference(&self) -> &str {
        match self.permission_mode {
            PermissionMode::Ask => &self.reference_ask,
            PermissionMode::Trusted => &self.reference_trusted,
            PermissionMode::Auto => &self.reference_auto,
        }
    }

    fn sources(&self) -> Sources {
        let repository = self.repo.as_part().or_else(|| {
            self.repo_fallback
                .as_ref()
                .and_then(CachedRulesFile::as_part)
        });
        Sources {
            user: self.user.as_ref().and_then(CachedRulesFile::as_part),
            repository,
            process: self.process.clone(),
        }
    }

    fn rebuild_rendered(&mut self) {
        let sources = self.sources();
        self.instructions = assemble(self.active_reference(), self.answers, &sources);
        let [user_line, repo_line] = start_lines(&sources);
        let sandbox_line = sandbox_start_line(self.sandbox_on, self.allowed_in_advance);
        self.start_lines = [user_line, repo_line, sandbox_line];
    }
}

pub fn sandbox_start_line(sandbox_on: bool, allowed_in_advance: usize) -> String {
    if sandbox_on {
        format!(
            "sandbox: on (a command leaves it only with your approval; {allowed_in_advance} allowed in advance)"
        )
    } else {
        "sandbox: off".to_string()
    }
}

pub struct Built {
    pub instructions: String,
    pub start_lines: [String; 3],
}

pub fn build_with_sandbox(
    dispatch_tool: bool,
    answers: Answers,
    root: &Path,
    sandbox_on: bool,
    allowed_in_advance: usize,
) -> Result<Built, String> {
    build_with_sandbox_and_mode(
        dispatch_tool,
        answers,
        root,
        sandbox_on,
        allowed_in_advance,
        PermissionMode::Ask,
    )
}

/// Builds conversation instructions and start lines with explicit control over live permission mode.
pub fn build_with_sandbox_and_mode(
    dispatch_tool: bool,
    answers: Answers,
    root: &Path,
    sandbox_on: bool,
    allowed_in_advance: usize,
    permission_mode: PermissionMode,
) -> Result<Built, String> {
    let mut cache = ConversationInstructionsCache::new_with_sandbox(
        dispatch_tool,
        answers,
        root,
        sandbox_on,
        allowed_in_advance,
    )?;
    if permission_mode != PermissionMode::Ask {
        cache.refresh_with_mode(permission_mode)?;
    }
    Ok(cache.into_built())
}

/// Builds conversation instructions and start lines with explicit control over live YOLO mode.
pub fn build_with_sandbox_and_yolo(
    dispatch_tool: bool,
    answers: Answers,
    root: &Path,
    sandbox_on: bool,
    allowed_in_advance: usize,
    yolo: bool,
) -> Result<Built, String> {
    let mode = if yolo {
        PermissionMode::Auto
    } else {
        PermissionMode::Ask
    };
    build_with_sandbox_and_mode(
        dispatch_tool,
        answers,
        root,
        sandbox_on,
        allowed_in_advance,
        mode,
    )
}

/// Builds conversation instructions and start lines with explicit control over whether
/// blyte's built-in default process prompt (`DEFAULT_PROCESS`) is included.
pub fn build_with_options(
    dispatch_tool: bool,
    answers: Answers,
    root: &Path,
    sandbox_on: bool,
    allowed_in_advance: usize,
    include_default_process: bool,
) -> Result<Built, String> {
    let cache = ConversationInstructionsCache::new_with_options_and_user_path(
        dispatch_tool,
        answers,
        root,
        sandbox_on,
        allowed_in_advance,
        include_default_process,
        user_rules_path(),
    )?;
    Ok(cache.into_built())
}

pub fn set_state_instructions(
    state: &mut State,
    dispatch_tool: bool,
    root: &Path,
    sandbox_on: bool,
    allowed_in_advance: usize,
) -> Result<[String; 3], String> {
    let answers = if state.runtime.conversation.is_some() {
        Answers::Person
    } else {
        Answers::Nobody
    };
    let built = build_with_sandbox(dispatch_tool, answers, root, sandbox_on, allowed_in_advance)?;
    state.brief.instructions = Some(built.instructions);
    Ok(built.start_lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bump_mtime(path: &Path, seconds_ahead: u64) {
        let meta = std::fs::metadata(path).unwrap();
        let next = meta
            .modified()
            .unwrap()
            .checked_add(std::time::Duration::from_secs(seconds_ahead))
            .unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(next).unwrap();
    }

    #[test]
    fn unchanged_files_reuse_exact_cached_instructions_string() {
        let repo = tempfile::tempdir().unwrap();
        let user_dir = tempfile::tempdir().unwrap();
        let user_path = user_dir.path().join("AGENTS.md");
        let repo_path = repo.path().join("AGENTS.md");
        std::fs::write(&user_path, "USER_RULE_V1\n").unwrap();
        std::fs::write(&repo_path, "REPO_RULE_V1\n").unwrap();

        let mut cache = ConversationInstructionsCache::new_with_options_and_user_path(
            false,
            Answers::Person,
            repo.path(),
            true,
            0,
            true,
            Some(user_path),
        )
        .unwrap();

        let ptr_before = cache.instructions().as_ptr();
        let bytes_before = cache.instructions().to_string();
        assert!(bytes_before.contains("USER_RULE_V1"));
        assert!(bytes_before.contains("REPO_RULE_V1"));
        assert!(cache.user_entry().unwrap().0.is_some());
        assert!(cache.repo_entry().0.is_some());

        let changed = cache.refresh().unwrap();
        assert!(!changed);
        assert_eq!(cache.instructions().as_ptr(), ptr_before);
        assert_eq!(cache.instructions(), bytes_before);
    }

    #[test]
    fn create_modify_and_delete_repo_and_user_rules_live_reload() {
        let repo = tempfile::tempdir().unwrap();
        let user_dir = tempfile::tempdir().unwrap();
        let user_path = user_dir.path().join("AGENTS.md");
        let repo_path = repo.path().join("AGENTS.md");

        let mut cache = ConversationInstructionsCache::new_with_options_and_user_path(
            false,
            Answers::Person,
            repo.path(),
            true,
            0,
            true,
            Some(user_path.clone()),
        )
        .unwrap();

        assert!(!cache.instructions().contains("## User rules"));
        assert!(!cache.instructions().contains("## Repository rules"));
        assert_eq!(cache.user_entry().unwrap(), &(None, None));
        assert_eq!(cache.repo_entry(), &(None, None));
        assert!(!cache.refresh().unwrap());

        std::fs::write(&repo_path, "REPO_CREATED_1\n").unwrap();
        assert!(cache.refresh().unwrap());
        assert!(cache.instructions().contains("## Repository rules"));
        assert!(cache.instructions().contains("REPO_CREATED_1"));
        assert!(!cache.refresh().unwrap());

        std::fs::write(&repo_path, "REPO_UPDATED_2\n").unwrap();
        bump_mtime(&repo_path, 2);
        assert!(cache.refresh().unwrap());
        assert!(cache.instructions().contains("REPO_UPDATED_2"));
        assert!(!cache.instructions().contains("REPO_CREATED_1"));

        std::fs::write(&user_path, "USER_CREATED_1\n").unwrap();
        assert!(cache.refresh().unwrap());
        assert!(cache.instructions().contains("## User rules"));
        assert!(cache.instructions().contains("USER_CREATED_1"));
        assert!(cache.instructions().contains("REPO_UPDATED_2"));

        std::fs::write(&user_path, "USER_UPDATED_2\n").unwrap();
        bump_mtime(&user_path, 2);
        assert!(cache.refresh().unwrap());
        assert!(cache.instructions().contains("USER_UPDATED_2"));
        assert!(!cache.instructions().contains("USER_CREATED_1"));

        std::fs::remove_file(&repo_path).unwrap();
        assert!(cache.refresh().unwrap());
        assert!(!cache.instructions().contains("## Repository rules"));
        assert!(!cache.instructions().contains("REPO_UPDATED_2"));
        assert!(cache.instructions().contains("USER_UPDATED_2"));
        assert_eq!(cache.repo_entry(), &(None, None));
        assert!(!cache.refresh().unwrap());

        std::fs::remove_file(&user_path).unwrap();
        assert!(cache.refresh().unwrap());
        assert!(!cache.instructions().contains("## User rules"));
        assert!(!cache.instructions().contains("USER_UPDATED_2"));
        assert_eq!(cache.user_entry().unwrap(), &(None, None));
        assert!(!cache.refresh().unwrap());
    }

    #[test]
    fn genuine_read_errors_are_surfaced_without_corrupting_cache() {
        let repo = tempfile::tempdir().unwrap();
        let user_dir = tempfile::tempdir().unwrap();
        let user_path = user_dir.path().join("AGENTS.md");
        let repo_path = repo.path().join("AGENTS.md");
        std::fs::write(&repo_path, "VALID_REPO_RULE\n").unwrap();

        let mut cache = ConversationInstructionsCache::new_with_options_and_user_path(
            false,
            Answers::Person,
            repo.path(),
            true,
            0,
            true,
            Some(user_path.clone()),
        )
        .unwrap();
        assert!(cache.instructions().contains("VALID_REPO_RULE"));

        std::fs::write(&user_path, "PENDING_USER_RULE\n").unwrap();
        std::fs::write(&repo_path, [0xff, 0xfe, 0xfd]).unwrap();
        bump_mtime(&repo_path, 2);

        let err = cache
            .refresh()
            .expect_err("invalid UTF-8 AGENTS.md must surface read error");
        assert!(err.contains("failed to read"), "{err}");
        assert!(cache.instructions().contains("VALID_REPO_RULE"));
        assert!(!cache.instructions().contains("PENDING_USER_RULE"));

        std::fs::write(&repo_path, "RECOVERED_REPO_RULE\n").unwrap();
        bump_mtime(&repo_path, 4);
        assert!(cache.refresh().unwrap());
        assert!(cache.instructions().contains("RECOVERED_REPO_RULE"));
        assert!(cache.instructions().contains("PENDING_USER_RULE"));
    }

    #[test]
    fn directory_named_agents_md_surfaces_read_error() {
        let repo = tempfile::tempdir().unwrap();
        let user_dir = tempfile::tempdir().unwrap();
        let user_path = user_dir.path().join("AGENTS.md");
        std::fs::create_dir(repo.path().join("AGENTS.md")).unwrap();

        let err = ConversationInstructionsCache::new_with_options_and_user_path(
            false,
            Answers::Person,
            repo.path(),
            true,
            0,
            true,
            Some(user_path),
        )
        .expect_err("directory at AGENTS.md must surface read error");
        assert!(err.contains("failed to read"), "{err}");
    }

    #[test]
    fn permission_modes_update_reference_and_restore_byte_identical_ask_prompt() {
        let repo = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success());
        let user_dir = tempfile::tempdir().unwrap();
        let user_path = user_dir.path().join("AGENTS.md");

        let mut cache = ConversationInstructionsCache::new_with_options_and_user_path(
            false,
            Answers::Person,
            repo.path(),
            true,
            0,
            true,
            Some(user_path),
        )
        .unwrap();

        let normal = cache.instructions().to_string();
        assert_eq!(cache.permission_mode(), PermissionMode::Ask);
        assert!(!cache.yolo());
        assert!(normal.contains(SANDBOX_ON_PARAGRAPH));
        assert!(normal.contains("needs the user's approval"));
        assert!(!normal.contains(TRUSTED_MODE_PARAGRAPH));
        assert!(!normal.contains(AUTO_MODE_PARAGRAPH));

        assert!(!cache.refresh_with_mode(PermissionMode::Ask).unwrap());
        assert_eq!(cache.instructions(), normal);

        assert!(cache.refresh_with_mode(PermissionMode::Trusted).unwrap());
        assert_eq!(cache.permission_mode(), PermissionMode::Trusted);
        assert!(!cache.yolo());
        let with_trusted = cache.instructions().to_string();
        assert!(with_trusted.contains(TRUSTED_MODE_PARAGRAPH));
        assert!(!with_trusted.contains(AUTO_MODE_PARAGRAPH));
        assert!(!with_trusted.contains("needs the user's approval"));
        let ptr_trusted = cache.instructions().as_ptr();
        assert!(!cache.refresh_with_mode(PermissionMode::Trusted).unwrap());
        assert_eq!(cache.instructions().as_ptr(), ptr_trusted);

        assert!(cache.refresh_with_mode(PermissionMode::Auto).unwrap());
        assert_eq!(cache.permission_mode(), PermissionMode::Auto);
        assert!(cache.yolo());
        let with_auto = cache.instructions().to_string();
        assert!(with_auto.contains(AUTO_MODE_PARAGRAPH));
        assert!(!with_auto.contains(TRUSTED_MODE_PARAGRAPH));
        assert!(!with_auto.contains("needs the user's approval"));
        let ptr_auto = cache.instructions().as_ptr();
        assert!(!cache.refresh_with_yolo(true).unwrap());
        assert_eq!(cache.instructions().as_ptr(), ptr_auto);

        assert!(cache.refresh_with_yolo(false).unwrap());
        assert_eq!(cache.permission_mode(), PermissionMode::Ask);
        assert!(!cache.yolo());
        assert_eq!(cache.instructions(), normal);

        let no_repo = tempfile::tempdir().unwrap();
        let built_ask_no_repo = build_with_sandbox_and_mode(
            false,
            Answers::Person,
            no_repo.path(),
            true,
            0,
            PermissionMode::Ask,
        )
        .unwrap();
        let built_legacy =
            build_with_sandbox(false, Answers::Person, no_repo.path(), true, 0).unwrap();
        assert_eq!(built_ask_no_repo.instructions, built_legacy.instructions);

        let built_trusted_no_repo = build_with_sandbox_and_mode(
            false,
            Answers::Person,
            no_repo.path(),
            true,
            0,
            PermissionMode::Trusted,
        )
        .unwrap();
        assert!(built_trusted_no_repo
            .instructions
            .contains(TRUSTED_MODE_PARAGRAPH));
        assert!(!built_trusted_no_repo
            .instructions
            .contains("without the user's approval"));

        let built_auto_no_repo = build_with_sandbox_and_mode(
            false,
            Answers::Person,
            no_repo.path(),
            true,
            0,
            PermissionMode::Auto,
        )
        .unwrap();
        assert!(built_auto_no_repo
            .instructions
            .contains(AUTO_MODE_PARAGRAPH));
        assert!(!built_auto_no_repo
            .instructions
            .contains("without the user's approval"));
    }
}
