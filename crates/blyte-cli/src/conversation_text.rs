use std::path::Path;

use blyte_agent::conversation::{assemble, resolve_sources, start_lines, user_rules_path, Answers};
use blyte_agent::state::State;

pub const REFERENCE: &str = include_str!("../assets/conversation/reference.md");
pub const REFERENCE_DISPATCH_TOOL: &str =
    include_str!("../assets/conversation/reference-dispatch-tool.md");
pub const DEFAULT_PROCESS: &str = include_str!("../assets/conversation/process.md");

pub const SANDBOX_ON_PARAGRAPH: &str = "The shell is sandboxed: the shell and the write tools can write only in `.wt/tasks` and temporary directories,\ncannot read credentials and have no network. The shell and the write tools can also write in the worktree of an\nopen edit started with `blyte edit-start`, until it finishes; `git commit` there is not possible (`edit-finish`\ncommits). A command that must leave the sandbox (for example a package install) takes `unsandboxed` with a reason and\nruns only when the user approves, and a write or edit outside those directories also needs the user's approval.\nTo publish a request, use the `publish` tool; it pushes the request's branch and opens a pull request, asking the user first only when `blyte.toml` has `[surface] publish = \"ask\"`.\nTo merge a published request's pull request when the user asks for it, use the `land` tool; it runs the repository's landing check and then asks the user on the page. Do not merge by any other means (`gh pr merge`, `git merge` into the default branch, or `git push` to it).";
pub const SANDBOX_ON_NO_REPO_PARAGRAPH: &str = "The shell is sandboxed: the shell and the write tools can write only in temporary directories, cannot read\ncredentials and have no network. Files in this folder are read-only without the user's approval, and writes are\nrefused while an in-place run is editing it. To hand work off, call `blyte` with `dispatch` and the `task`\nargument (do not write task files yourself). A command that must leave the sandbox (for example a package\ninstall) takes `unsandboxed` with a reason and runs only when the user approves, and a write or edit in the\nfolder also needs the user's approval.";
pub const SANDBOX_OFF_PARAGRAPH: &str = "The shell is not sandboxed.";
pub const SANDBOX_OFF_NO_REPO_PARAGRAPH: &str = "The shell is not sandboxed. Writes to this folder are refused while an in-place run is editing it; hand work\noff with `blyte` (`dispatch` and the `task` argument).";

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
    let sandbox_off_process;
    let (base_reference, default_process) = if dispatch_tool {
        (REFERENCE_DISPATCH_TOOL, None)
    } else if sandbox_on {
        (REFERENCE, Some(DEFAULT_PROCESS))
    } else {
        sandbox_off_process = DEFAULT_PROCESS.replace(
            "unsandboxed commands the user approves",
            "commands the user approves",
        );
        (REFERENCE, Some(sandbox_off_process.as_str()))
    };
    let is_repo = blyte_agent::sandbox::is_git_repository(root);
    let sandbox_paragraph = match (sandbox_on, is_repo) {
        (true, true) => SANDBOX_ON_PARAGRAPH,
        (true, false) => SANDBOX_ON_NO_REPO_PARAGRAPH,
        (false, true) => SANDBOX_OFF_PARAGRAPH,
        (false, false) => SANDBOX_OFF_NO_REPO_PARAGRAPH,
    };
    let reference = format!("{}\n\n{sandbox_paragraph}", base_reference.trim());
    let user_path = user_rules_path();
    let sources = resolve_sources(user_path.as_deref(), root, default_process)?;
    let instructions = assemble(&reference, answers, &sources);
    let [process_line, repo_line] = start_lines(&sources);
    let sandbox_line = sandbox_start_line(sandbox_on, allowed_in_advance);
    Ok(Built {
        instructions,
        start_lines: [process_line, repo_line, sandbox_line],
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
