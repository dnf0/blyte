use std::path::Path;

use blyte_agent::conversation::{assemble, resolve_sources, start_lines, user_rules_path, Answers};
use blyte_agent::state::State;

pub const REFERENCE: &str = include_str!("../assets/conversation/reference.md");
pub const REFERENCE_DISPATCH_TOOL: &str =
    include_str!("../assets/conversation/reference-dispatch-tool.md");
pub const DEFAULT_PROCESS: &str = include_str!("../assets/conversation/process.md");

pub const SANDBOX_ON_PARAGRAPH: &str = "The shell is sandboxed: shell and write tools can write only in `.wt/tasks`, temporary directories, and the worktree of an open `blyte edit-start` (do not run `git commit` there; `edit-finish` commits). No network or credential reads. Leaving the sandbox (for example a package install) takes `unsandboxed` with a reason and needs the user's approval, as does writing outside those paths.";
pub const SANDBOX_ON_NO_REPO_PARAGRAPH: &str = "This folder is not a git repository. The shell is sandboxed: shell and write tools can write only in temporary directories, with no network or credential reads. Files here are read-only without the user's approval, and writes are refused while an in-place run is editing. `blyte` allows `dispatch`, `wait`, `status`, and `review` (runs edit in place one at a time; research runs also work; the user can reverse edits with `blyte undo <id>`). Hand off work with `blyte` using `dispatch` and the `task` argument (do not write task files). Leaving the sandbox takes `unsandboxed` with a reason and user approval. Only if the user asks to make this folder a repository (never in their home folder unasked), run `git init` and `git commit --allow-empty -m \"chore: first commit\"` as unsandboxed commands they approve, then add only files they name (never `git add -A` or `git add .`).";
pub const SANDBOX_OFF_PARAGRAPH: &str = "The shell is not sandboxed.";
pub const SANDBOX_OFF_NO_REPO_PARAGRAPH: &str = "This folder is not a git repository. The shell is not sandboxed. Writes here are refused while an in-place run is editing. `blyte` allows `dispatch`, `wait`, `status`, and `review` (runs edit in place one at a time; research runs also work; the user can reverse edits with `blyte undo <id>`). Hand off work with `blyte` using `dispatch` and the `task` argument. Only if the user asks to make this folder a repository (never in their home folder unasked), run `git init` and `git commit --allow-empty -m \"chore: first commit\"`, then add only files they name (never `git add -A` or `git add .`).";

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
    let include_default_process = match crate::config::load_with_fallback(root)? {
        Some((cfg, _)) => cfg.surface.include_default_process,
        None => true,
    };
    build_with_options(
        dispatch_tool,
        answers,
        root,
        sandbox_on,
        allowed_in_advance,
        include_default_process,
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
    let in_repo = blyte_agent::sandbox::is_git_repository(root);
    let sandbox_off_process: String;
    let (base_reference, default_process) = if dispatch_tool {
        (REFERENCE_DISPATCH_TOOL, None)
    } else if !include_default_process {
        (REFERENCE, None)
    } else if sandbox_on {
        (REFERENCE, Some(DEFAULT_PROCESS))
    } else {
        sandbox_off_process = DEFAULT_PROCESS.replace(
            "an unsandboxed command the user approves",
            "a command the user approves",
        );
        (REFERENCE, Some(sandbox_off_process.as_str()))
    };
    let sandbox_paragraph = match (sandbox_on, in_repo) {
        (true, true) => SANDBOX_ON_PARAGRAPH,
        (true, false) => SANDBOX_ON_NO_REPO_PARAGRAPH,
        (false, true) => SANDBOX_OFF_PARAGRAPH,
        (false, false) => SANDBOX_OFF_NO_REPO_PARAGRAPH,
    };
    let reference = format!("{}\n\n{sandbox_paragraph}", base_reference.trim());
    let user_path = user_rules_path();
    let sources = resolve_sources(user_path.as_deref(), root, default_process);
    let instructions = assemble(&reference, answers, &sources);
    let [user_line, repo_line] = start_lines(&sources);
    let sandbox_line = sandbox_start_line(sandbox_on, allowed_in_advance);
    Ok(Built {
        instructions,
        start_lines: [user_line, repo_line, sandbox_line],
    })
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
