use clap::Parser;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(clap::Subcommand, Debug, PartialEq, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Command {
    /// Detect this repository's checks and write blyte.toml
    Init(InitArgs),
    /// Serve a local dashboard of running and recent jobs
    Dashboard(DashboardArgs),
    /// Combine a request's passed runs on a work branch and run the repository's check
    Combine(CombineArgs),
    /// Run one task in its own git worktree (.wt/<id>, branch wip/<id>) and print a JSON summary
    Dispatch(DispatchArgs),
    /// Start a direct edit in its own git worktree (.wt/<id>, branch wip/<id>)
    #[command(hide = true)]
    EditStart(EditStartArgs),
    /// Verify and record a direct edit started with `blyte edit-start`
    #[command(hide = true)]
    EditFinish(EditFinishArgs),
    /// Show what a dispatched run did: commits, files, tree state, report, and optionally the diff
    Review(ReviewArgs),
    /// Remove finished worktrees and merged branches
    Clean(CleanArgs),
    /// Show workspace status (active runs, open edits, requests, recent runs) or one dispatch by id
    Status {
        /// Optional run id; omit for a workspace-wide snapshot
        id: Option<String>,
        #[arg(long)]
        json: bool,
        /// Include archived/landed requests and older finished runs when id is omitted
        #[arg(long)]
        all: bool,
        /// Lookback window in days for finished runs (default 7; unlimited when --all is set)
        #[arg(long, value_name = "N")]
        days: Option<u64>,
    },
    /// Wait until dispatched runs finish (all of them, or the first with --any) and print one line per finished run
    Wait {
        /// Run ids, as given to `blyte dispatch`
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
        /// Return as soon as at least one run has finished
        #[arg(long)]
        any: bool,
        /// Give up after this many seconds (exit 2); stays under the 300 s shell-command limit
        #[arg(long, default_value_t = 280)]
        timeout: u64,
    },
    /// Install or print the Claude Code skill for the plan, delegate, review workflow
    Skill(SkillArgs),
    /// Replace this binary with the latest release (the old one is kept as blyte.prev)
    Update {
        /// Only show the installed and latest versions
        #[arg(long, conflicts_with = "rollback")]
        check: bool,
        /// Swap back to the previous build (blyte.prev)
        #[arg(long)]
        rollback: bool,
    },
    /// Show conversation model and implementer costs
    Cost(CostArgs),
    /// Inspect or clear unattended friction reports logged by `report_issue`
    Issues(IssuesArgs),
    /// Print Claude Code's status line with blyte costs
    Statusline(StatuslineArgs),
    /// List a plan's tasks with their state, or execute pending tasks wave-by-wave with --run
    Plan(PlanArgs),
    /// List the surfaces running on this machine
    Surfaces {
        #[arg(long)]
        json: bool,
        /// List the stopped surfaces of the current folder
        #[arg(long)]
        stopped: bool,
    },
    /// Open a running surface's page by name (or the current folder's surface)
    Open {
        name: Option<String>,
        /// Open the surface in an app window (`app`, default) or the default browser (`browser`)
        #[arg(long = "open-in", value_name = "app|browser")]
        open_in: Option<String>,
    },
    /// Reload a running surface onto the installed blyte binary
    Reload(ReloadArgs),
    /// Rebuild and install blyte from the current blyte checkout
    Rebuild(RebuildArgs),
    /// Stop one or more running surfaces
    Stop(StopArgs),
    /// Send a message to a running surface (or start a detached surface in --folder)
    Tell(TellArgs),
    /// Fail when the working tree adds comments since a base commit
    #[command(hide = true)]
    Comments(CommentsArgs),
    /// Print the instructions the conversation model is given
    #[command(hide = true)]
    Instructions(InstructionsArgs),
    /// Restore a folder to its state before an in-place run
    Undo(UndoArgs),
    /// Manage Model Context Protocol (MCP) server configurations
    Mcp(McpArgs),
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct McpArgs {
    #[command(subcommand)]
    pub action: McpAction,
}

#[derive(clap::Subcommand, Debug, PartialEq, Clone)]
pub enum McpAction {
    /// List configured MCP servers
    List {
        /// Output servers as JSON
        #[arg(long)]
        json: bool,
    },
    /// Add an MCP server to user configuration
    Add(McpAddArgs),
    /// Remove an MCP server from user configuration
    Remove {
        /// Name of the MCP server to remove
        name: String,
    },
    /// Authenticate with a remote HTTP MCP server using OAuth 2.1 PKCE
    Auth {
        /// Name of the HTTP MCP server to authenticate
        name: String,
        /// Print the authorization URL instead of opening a browser window
        #[arg(long)]
        no_open: bool,
    },
    /// Clear stored OAuth credentials for an MCP server
    Logout {
        /// Name of the MCP server to log out
        name: String,
    },
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct McpAddArgs {
    /// Name for the MCP server
    pub name: String,
    /// Server URL (for HTTP) or command (for stdio)
    #[arg(value_name = "URL_OR_COMMAND")]
    pub target: String,
    /// Transport type: 'http' or 'stdio' (inferred when omitted)
    #[arg(long, value_enum)]
    pub transport: Option<crate::mcp::config::TransportKind>,
    /// HTTP header in KEY=VAL form (repeatable)
    #[arg(long = "header", value_name = "KEY=VAL")]
    pub headers: Vec<String>,
    /// Environment variable in KEY=VAL form for stdio servers (repeatable)
    #[arg(long = "env", value_name = "KEY=VAL")]
    pub env: Vec<String>,
    /// Tool approval policy: 'read_only' (default), 'auto', or 'ask'
    #[arg(long, value_enum, default_value_t = crate::mcp::config::ApprovalPolicy::ReadOnly)]
    pub approval: crate::mcp::config::ApprovalPolicy,
    /// Overwrite an existing server with the same name
    #[arg(long)]
    pub replace: bool,
    /// Pre-registered OAuth client ID for non-DCR HTTP servers (supports ${ENV_VAR})
    #[arg(long = "client-id", value_name = "ID")]
    pub client_id: Option<String>,
    /// Pre-registered OAuth client secret for HTTP servers (supports ${ENV_VAR})
    #[arg(long = "client-secret", value_name = "SECRET")]
    pub client_secret: Option<String>,
    /// Fixed localhost callback port for OAuth redirect URI http://127.0.0.1:<PORT>/callback
    #[arg(long = "callback-port", value_name = "PORT")]
    pub callback_port: Option<u16>,
    /// Explicit OAuth scope to request (repeatable)
    #[arg(long = "scope", value_name = "SCOPE")]
    pub scopes: Vec<String>,
    /// Arguments passed to a stdio server command (after `--`)
    #[arg(last = true, value_name = "ARGS")]
    pub args: Vec<String>,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct UndoArgs {
    /// Run id to undo
    pub id: String,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct ReloadArgs {
    /// Surface name or id (defaults to the current folder's running surface)
    #[arg(value_name = "NAME", conflicts_with = "all")]
    pub target: Option<String>,

    /// Reload every running surface
    #[arg(long)]
    pub all: bool,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct RebuildArgs {
    /// Gracefully reload stale running surfaces after installing
    #[arg(long)]
    pub reload: bool,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
#[command(
    override_usage = "blyte tell [OPTIONS] <NAME> <MESSAGE>\n       blyte tell [OPTIONS] --folder <PATH> [NAME] <MESSAGE>"
)]
pub struct TellArgs {
    /// Target surface name (or the message when --folder is set without a name)
    #[arg(value_name = "NAME")]
    pub first: String,

    /// Message to send when NAME is provided
    #[arg(value_name = "MESSAGE")]
    pub second: Option<String>,

    /// Target folder path (delivers to a running surface there, or starts a detached --no-open surface)
    #[arg(long, value_name = "PATH")]
    pub folder: Option<PathBuf>,

    /// Sender label shown in the target surface
    #[arg(long, default_value = "terminal", value_name = "LABEL", value_parser = parse_from_label)]
    pub from: String,
}

impl TellArgs {
    /// Resolves positional arguments into `(target_name, folder, message)`.
    pub fn resolve(&self) -> Result<(Option<&str>, Option<&std::path::Path>, &str), String> {
        match (&self.second, &self.folder) {
            (Some(message), folder) => Ok((
                Some(self.first.as_str()),
                folder.as_deref(),
                message.as_str(),
            )),
            (None, Some(folder)) => Ok((None, Some(folder.as_path()), self.first.as_str())),
            (None, None) => Err(
                "blyte tell requires <NAME> <MESSAGE>, or --folder <PATH> <MESSAGE>".to_string(),
            ),
        }
    }
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct StopArgs {
    /// Surface name or id (defaults to the current folder's running surface)
    #[arg(value_name = "NAME", conflicts_with = "all")]
    pub target: Option<String>,

    /// Stop every running surface
    #[arg(long)]
    pub all: bool,

    /// Stop even when a model turn is in progress
    #[arg(long)]
    pub force: bool,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct InitArgs {
    /// Overwrite an existing blyte.toml
    #[arg(long)]
    pub force: bool,

    /// Print the file instead of writing it
    #[arg(long)]
    pub print: bool,

    /// Skip gate verification on HEAD
    #[arg(long)]
    pub no_verify: bool,

    /// Sandbox local command execution: 'on' or 'off' (default 'on')
    #[arg(
        long,
        default_value = "on",
        value_parser = ["on", "off"]
    )]
    pub sandbox: String,

    /// Timeout in seconds for each verification step (default 600)
    #[arg(long, default_value = "600", value_name = "SECONDS")]
    pub step_timeout: u64,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct DashboardArgs {
    /// Port to listen on (0 for a free port)
    #[arg(long, default_value = "7171", value_name = "N")]
    pub port: u16,

    /// Directory holding repositories or worktrees (repeatable)
    #[arg(long = "root", value_name = "DIR")]
    pub roots: Vec<PathBuf>,

    /// Directory holding run logs and reports (repeatable)
    #[arg(long = "runs-dir", value_name = "DIR")]
    pub runs_dirs: Vec<PathBuf>,

    /// How far back finished jobs are listed, in hours
    #[arg(long, default_value = "24", value_name = "N")]
    pub hours: u64,

    /// Open the dashboard in the default browser
    #[arg(long)]
    pub open: bool,
}

#[derive(Debug, PartialEq, Clone)]
pub struct SurfaceArgs {
    pub port: u16,
    pub no_open: bool,
    pub open_in: crate::open_window::OpenIn,
    pub days: u64,
    pub name: Option<String>,
    pub resume: Option<String>,
    pub yolo: bool,
    pub mode: Option<crate::config::PermissionMode>,
}

impl Default for SurfaceArgs {
    fn default() -> Self {
        Self {
            port: 0,
            no_open: false,
            open_in: crate::open_window::OpenIn::App,
            days: 14,
            name: None,
            resume: None,
            yolo: false,
            mode: None,
        }
    }
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct CombineArgs {
    /// Request identifier whose passed runs should be combined
    pub request: String,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct EditStartArgs {
    /// Identifier for this direct edit (used for worktree and branch wip/<id>)
    pub id: String,

    /// Short description of the requested change
    #[arg(long, value_name = "TEXT")]
    pub task: String,

    /// The commit the new worktree starts from
    #[arg(long, default_value = "HEAD")]
    pub base: String,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct EditFinishArgs {
    /// Identifier given to `blyte edit-start`
    pub id: String,

    /// Request identifier this edit belongs to
    #[arg(long, value_name = "ID")]
    pub request: Option<String>,

    /// Surface identifier that started this edit
    #[arg(long, value_name = "ID")]
    pub surface: Option<String>,

    #[arg(long, hide = true, value_name = "NAME")]
    pub started_by: Option<String>,

    /// Commit message used to commit uncommitted or untracked changes in the worktree
    #[arg(long, value_name = "TEXT")]
    pub message: Option<String>,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct DispatchArgs {
    /// Identifier for this dispatch (used for worktree and branch wip/<id>)
    pub id: String,

    /// Path to the task description markdown file; optional with --plan and --plan-task, which take the task from the plan
    pub task_file: Option<PathBuf>,

    /// The check command; several lines are several steps, all of which must pass
    #[arg(short, long)]
    pub gate: Option<String>,

    /// Tag for this dispatch (repeatable)
    #[arg(long = "tag", value_name = "TEXT")]
    pub tags: Vec<String>,

    /// Path to the plan file this dispatch belongs to
    #[arg(long, value_name = "PATH")]
    pub plan: Option<String>,

    /// Plan task this dispatch implements
    #[arg(long, value_name = "TEXT")]
    pub plan_task: Option<String>,

    /// Request identifier this dispatch belongs to
    #[arg(long, value_name = "ID")]
    pub request: Option<String>,

    /// Surface identifier that started this dispatch
    #[arg(long, value_name = "ID")]
    pub surface: Option<String>,

    #[arg(long, hide = true, value_name = "NAME")]
    pub started_by: Option<String>,

    /// The commit a new worktree starts from
    #[arg(long, default_value = "HEAD")]
    pub base: String,

    /// Run read-only research: scratch repository, report gate, findings in report.md
    #[arg(long, conflicts_with = "gate", conflicts_with = "base")]
    pub research: bool,

    /// Copy the finished research report to this path (only with --research)
    #[arg(long = "report-to", requires = "research", value_name = "PATH")]
    pub report_to: Option<PathBuf>,

    /// Model identifier or provider selection
    #[arg(short, long)]
    pub model: Option<String>,

    /// Wall-clock budget in seconds (opt-in; unlimited by default)
    #[arg(long)]
    pub max_seconds: Option<u64>,

    /// Maximum turn budget (opt-in; unlimited by default)
    #[arg(long)]
    pub max_turns: Option<u32>,

    /// Maximum spend in USD (default 25)
    #[arg(long = "max-cost")]
    pub max_cost_usd: Option<f64>,

    /// Approximate token budget for the verbatim tail before folding (default 200000, clamped to three quarters of the model context window)
    #[arg(long)]
    pub fold_budget: Option<usize>,

    /// Sandbox local command execution: 'on' or 'off' (default 'on')
    #[arg(
        long,
        default_value = "on",
        value_parser = ["on", "off"]
    )]
    pub sandbox: String,

    /// Outbound network mode: 'on' or 'off' (default 'on')
    #[arg(
        long,
        value_parser = ["on", "off"]
    )]
    pub network: Option<String>,

    /// Let sandboxed commands read this path despite credential deny-list (repeatable)
    #[arg(long = "allow-read")]
    pub allow_read: Vec<PathBuf>,

    /// Start even if the task names paths outside the workspace and --allow-read
    #[arg(long = "no-path-check")]
    pub no_path_check: bool,

    /// Research runs: no warning for missing brief sections, and allow a question that names an unverified report
    #[arg(long = "no-brief-check")]
    pub no_brief_check: bool,

    /// Skip the model claim check on report.md for research runs
    #[arg(long = "no-claim-check")]
    pub no_claim_check: bool,

    /// Skip the pre-run gate check on the untouched worktree
    #[arg(long = "no-base-check")]
    pub no_base_check: bool,

    /// Pass this environment variable to commands (repeatable)
    #[arg(long = "pass-env")]
    pub pass_env: Vec<String>,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[value(rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum ReviewVerdict {
    Accepted,
    Fixed,
    Redone,
    Dismissed,
}

impl ReviewVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Fixed => "fixed",
            Self::Redone => "redone",
            Self::Dismissed => "dismissed",
        }
    }
}

impl std::fmt::Display for ReviewVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct ReviewArgs {
    pub id: String,

    #[arg(long)]
    pub diff: bool,

    #[arg(long, value_enum)]
    pub verdict: Option<ReviewVerdict>,

    #[arg(long, value_name = "TEXT", requires = "verdict")]
    pub notes: Option<String>,

    /// Ask the implementer model for a first review of the diff against the task (trial)
    #[arg(long, conflicts_with = "verdict")]
    pub model_review: bool,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct CleanArgs {
    /// Show what would be removed without deleting anything
    #[arg(long)]
    pub dry_run: bool,

    /// Worktrees older than this many days are removable without a verdict (default 14)
    #[arg(long, default_value = "14", value_name = "DAYS")]
    pub older_than: u64,

    /// Clean every repository in the registry
    #[arg(long)]
    pub all: bool,

    /// Reclaim cached build target directories (.wt/land-target and .wt/base-check/target)
    #[arg(long)]
    pub caches: bool,

    #[arg(long, hide = true, conflicts_with_all = ["all", "dry_run"])]
    pub quiet: bool,

    #[arg(long, hide = true, value_name = "ID", conflicts_with_all = ["all", "dry_run"])]
    pub skip: Option<String>,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct CostArgs {
    /// Session identifier to filter by (an unknown session prints zero totals and exits 0)
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,

    /// Break down totals by session id
    #[arg(long)]
    pub by_session: bool,

    /// Filter runs at or after this Unix timestamp in seconds
    #[arg(long, value_name = "UNIX_SECS")]
    pub since: Option<u64>,

    /// Repository path to filter by
    #[arg(long, value_name = "PATH")]
    pub repo: Option<PathBuf>,

    /// Output totals as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct IssuesArgs {
    /// Repository path to filter by
    #[arg(long, value_name = "PATH")]
    pub repo: Option<PathBuf>,

    /// Category to filter by: task, environment, tool, or gate
    #[arg(long, value_name = "CATEGORY")]
    pub category: Option<String>,

    /// Filter entries at or after this Unix timestamp in seconds
    #[arg(long, value_name = "UNIX_SECS")]
    pub since: Option<u64>,

    /// Maximum number of entries to display (default 50)
    #[arg(long, default_value_t = 50, value_name = "N")]
    pub limit: usize,

    /// Output issues and summary counts as JSON
    #[arg(long)]
    pub json: bool,

    /// Clear the issues log file
    #[arg(long)]
    pub clear: bool,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct StatuslineArgs {
    /// Command to generate the base line before appending blyte costs (5 s timeout; override in ms with BLYTE_STATUSLINE_AFTER_TIMEOUT_MS)
    #[arg(long, value_name = "COMMAND")]
    pub after: Option<String>,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct PlanArgs {
    /// Path to the plan markdown file
    pub plan: PathBuf,

    /// Output task statuses as JSON
    #[arg(long, conflicts_with = "run")]
    pub json: bool,

    /// Execute pending plan tasks wave-by-wave in parallel
    #[arg(long)]
    pub run: bool,

    /// Maximum number of tasks to dispatch in parallel with --run (default 4)
    #[arg(
        long = "max-parallel",
        default_value_t = 4,
        value_name = "N",
        value_parser = parse_positive_usize
    )]
    pub max_parallel: usize,

    /// Print the execution wave plan and --base arguments without dispatching (requires --run)
    #[arg(long = "dry-run", requires = "run")]
    pub dry_run: bool,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct CommentsArgs {
    /// Base commit or revision to compare the working tree against
    #[arg(long, value_name = "REV")]
    pub base: String,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct InstructionsArgs {
    /// Print the built-in default process and exit
    #[arg(long, conflicts_with_all = ["one_shot", "dispatch_tool"])]
    pub default_process: bool,

    /// Show the instructions for a one-shot run
    #[arg(long)]
    pub one_shot: bool,

    /// Show the instructions for `--dispatch-cmd` mode
    #[arg(long)]
    pub dispatch_tool: bool,

    /// Show the instructions for sandbox 'on' or 'off'
    #[arg(long, value_parser = ["on", "off"])]
    pub sandbox: Option<String>,
}

#[derive(clap::Subcommand, Debug, PartialEq, Clone)]
pub enum SkillAction {
    /// Install the Claude Code skill
    Install {
        /// Install to repository instead of personal ~/.claude
        #[arg(long)]
        project: bool,

        /// Overwrite even if existing skill was modified
        #[arg(long)]
        force: bool,

        /// Also tell Claude Code to delegate implementation to blyte by default, in CLAUDE.md
        #[arg(long, hide = true)]
        default: bool,

        /// Install the skill without making blyte the default in CLAUDE.md
        #[arg(long)]
        no_default: bool,

        /// Do not set Claude Code's status line
        #[arg(long)]
        no_statusline: bool,

        /// Do not set Claude Code's auto-compact window
        #[arg(long)]
        no_autocompact: bool,

        /// Which conversation model to set up: claude (Claude Code), codex (Codex CLI) or all
        #[arg(
            long,
            default_value = "claude",
            value_parser = ["claude", "codex", "all"]
        )]
        harness: String,

        /// Default implementer model to write to the env file
        #[arg(long, value_name = "ID")]
        model: Option<String>,
    },

    /// Remove the skill and the CLAUDE.md block
    Uninstall {
        /// Remove from repository instead of personal ~/.claude
        #[arg(long)]
        project: bool,

        /// Which conversation model to set up: claude (Claude Code), codex (Codex CLI) or all
        #[arg(
            long,
            default_value = "claude",
            value_parser = ["claude", "codex", "all"]
        )]
        harness: String,
    },

    /// Print the skill markdown to stdout
    Print,
}

#[derive(clap::Args, Debug, PartialEq, Clone)]
pub struct SkillArgs {
    #[command(subcommand)]
    pub action: SkillAction,
}

#[derive(Parser, Debug, PartialEq)]
#[command(
    name = "blyte",
    version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("BLYTE_BUILD"), ")"),
    about = "A lean coding-agent harness with a sealed verification gate\nBare `blyte` starts the live surface for the current repository.",
    subcommand_precedence_over_arg = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Direct task prompt to run in single-shot / headless mode
    #[arg(index = 1)]
    pub prompt: Option<String>,

    /// Verification gate command (e.g. 'pytest', 'cargo test'). Several steps may be given one per line: every step runs and all failures are reported together.
    #[arg(short, long)]
    pub gate: Option<String>,

    /// Run blyte as the conversation model: plan, dispatch implementers with `blyte dispatch`, review and merge
    #[arg(long, conflicts_with = "gate")]
    pub converse: bool,

    /// Command to run on the host when the conversation model delegates work via the `dispatch` tool
    #[arg(long, requires = "converse")]
    pub dispatch_cmd: Option<String>,

    /// Context strategy: 'conversational' (append-all chat) or 'folded' (append-only chat, oldest half folded into digests past a budget)
    #[arg(
        long,
        default_value = "folded",
        value_parser = ["conversational", "folded"]
    )]
    pub context: String,

    /// Model identifier or provider selection
    #[arg(short, long)]
    pub model: Option<String>,

    /// Run inside an isolated container workspace instead of local host
    #[arg(long)]
    pub container: Option<String>,

    /// Maximum turn budget
    #[arg(long, default_value = "25")]
    pub max_turns: usize,

    /// Disable the turn limit (internal flag passed by `blyte dispatch` when `max_turns` is unset)
    #[arg(long, hide = true)]
    pub unlimited_turns: bool,

    /// Maximum verification gate attempts before failing
    #[arg(long, default_value = "10")]
    pub max_gates: usize,

    /// Enable automatic rollback to baseline git commit if gate fails (disable with --rollback=false)
    #[arg(
        long,
        default_value_t = true,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub rollback: bool,

    /// Working directory inside the container when --container is set
    #[arg(long, default_value = "/workspace")]
    pub container_workdir: String,

    /// Wall-clock budget in seconds; the run stops itself and reports when it is spent
    #[arg(long)]
    pub max_seconds: Option<u64>,

    /// Maximum spend in USD; the run stops before a model call once reached
    #[arg(long = "max-cost")]
    pub max_cost_usd: Option<f64>,

    /// Write a JSON run report to this path when the headless run exits
    #[arg(long)]
    pub report: Option<PathBuf>,

    /// Approximate token budget for the verbatim tail before folding (folded context; default 200000, clamped to three quarters of the model context window)
    #[arg(long)]
    pub fold_budget: Option<usize>,

    /// Sandbox the commands blyte runs on this machine (macOS Seatbelt, Linux Landlock): 'on' or 'off'
    #[arg(
        long,
        default_value = "on",
        value_parser = ["on", "off"]
    )]
    pub sandbox: String,

    /// Let commands blyte runs connect out: 'on' or 'off' (default 'on', or 'off' under --converse). 'off' needs the sandbox
    #[arg(
        long,
        value_parser = ["on", "off"]
    )]
    pub network: Option<String>,

    /// Let sandboxed commands read this path despite the credential deny-list (repeatable)
    #[arg(long = "allow-read")]
    pub allow_read: Vec<PathBuf>,

    /// Pass this environment variable to commands even though it looks like a credential (repeatable)
    #[arg(long = "pass-env")]
    pub pass_env: Vec<String>,

    /// Directory allowed for reading with the read and grep tools (repeatable)
    #[arg(long = "read-root", value_name = "DIR")]
    pub read_roots: Vec<PathBuf>,

    /// Gates in this run do not take a machine-wide slot
    #[arg(long)]
    pub no_gate_slot: bool,

    #[arg(
        long = "snapshot-dir",
        hide = true,
        value_name = "DIR",
        requires = "snapshot_manifest",
        conflicts_with_all = ["container", "converse"]
    )]
    pub snapshot_dir: Option<PathBuf>,

    #[arg(
        long = "snapshot-manifest",
        hide = true,
        value_name = "FILE",
        requires = "snapshot_dir",
        conflicts_with_all = ["container", "converse"]
    )]
    pub snapshot_manifest: Option<PathBuf>,

    /// Whether this is a research run: periodically remind the model to keep report.md updated
    #[arg(long)]
    pub research: bool,

    /// Research run: check report.md's claims against their cited lines
    #[arg(long = "claim-check")]
    pub claim_check: bool,

    /// Run the verification gate once before the first model call and stop as blocked if it fails
    #[arg(long = "base-check")]
    pub base_check: bool,

    /// Directory containing an untouched checkout of the base commit for running the base check beside the model's first turns
    #[arg(long = "base-check-dir", value_name = "DIR")]
    pub base_check_dir: Option<PathBuf>,

    #[arg(
        long,
        help = "Run the surface in the terminal instead of opening the page"
    )]
    pub terminal: bool,

    #[arg(
        long,
        value_name = "N",
        help = "Port to listen on (default: a free port)"
    )]
    pub port: Option<u16>,

    #[arg(long = "no-open", help = "Do not open the live surface in the browser")]
    pub no_open: bool,

    #[arg(
        long = "open-in",
        value_name = "app|browser",
        help = "Open the live surface in an app window (`app`, default) or the default browser (`browser`)"
    )]
    pub open_in: Option<String>,

    #[arg(
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u64).range(1..=31),
        help = "How many days back to include finished runs in the live surface (1 to 31, default 14)"
    )]
    pub days: Option<u64>,

    #[arg(
        long,
        value_name = "NAME",
        help = "Name for this surface (default: the repository directory name)"
    )]
    pub name: Option<String>,

    #[arg(
        long,
        value_name = "NAME",
        conflicts_with = "name",
        help = "Restart a stopped surface, by name or id, with its transcript"
    )]
    pub resume: Option<String>,

    #[arg(
        long,
        help = "Keep the surface attached to the terminal instead of detaching"
    )]
    pub foreground: bool,

    #[arg(
        long,
        conflicts_with = "resume",
        help = "Start a fresh surface without prompting to open or resume"
    )]
    pub new: bool,

    #[arg(
        long,
        help = "Auto-approve unsandboxed commands, writes, MCP tools, publish, and land in this surface"
    )]
    pub yolo: bool,

    #[arg(
        long,
        value_enum,
        help = "Direct-turn permission mode for this surface: ask, trusted, or auto"
    )]
    pub mode: Option<crate::config::PermissionMode>,

    /// Explicit configuration file (highest file precedence; overrides BLYTE_CONFIG and repo blyte.toml)
    #[arg(long = "config", value_name = "PATH", global = true)]
    pub config: Option<PathBuf>,
}

fn parse_positive_usize(raw: &str) -> Result<usize, String> {
    let n: usize = raw
        .parse()
        .map_err(|_| format!("invalid positive integer: `{raw}`"))?;
    if n == 0 {
        return Err("must be at least 1".to_string());
    }
    Ok(n)
}

fn parse_from_label(raw: &str) -> Result<String, String> {
    crate::surface_dir::validate_surface_name(raw)?;
    Ok(raw.to_string())
}

/// Turn defaults for `--converse`. A flag the user gave explicitly wins.
pub fn apply_converse_defaults(cli: &mut Cli, matches: &clap::ArgMatches) {
    if !cli.converse {
        return;
    }
    if matches.value_source("max_turns") == Some(clap::parser::ValueSource::DefaultValue) {
        cli.max_turns = 1000;
    }
}
