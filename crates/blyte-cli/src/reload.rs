use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::surface_registry::{live_entries, report_unreadable, RegistryEntry};
use crate::surfaces_cmd;

/// Arguments passed to `cargo` when rebuilding and installing `blyte`.
pub const REBUILD_CARGO_ARGS: &[&str] = &[
    "install",
    "--path",
    "crates/blyte-cli",
    "--locked",
    "--force",
];

/// Captured result of running a child command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutcome {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Abstraction over running external commands so `blyte rebuild` is testable offline.
pub trait CommandRunner {
    fn run_interactive(&self, program: &str, args: &[&str], cwd: &Path) -> Result<i32, String>;

    fn run_capture(
        &self,
        program: &str,
        args: &[&str],
        cwd: &Path,
    ) -> Result<CommandOutcome, String>;
}

/// Default [`CommandRunner`] executing real OS subprocesses.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

fn format_command(program: &str, args: &[&str]) -> String {
    if args.is_empty() {
        program.to_string()
    } else {
        format!("{program} {}", args.join(" "))
    }
}

impl CommandRunner for SystemCommandRunner {
    fn run_interactive(&self, program: &str, args: &[&str], cwd: &Path) -> Result<i32, String> {
        let cmd = format_command(program, args);
        let status = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .status()
            .map_err(|e| format!("failed to run `{cmd}`: {e}"))?;
        if let Some(code) = status.code() {
            return Ok(code);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            if let Some(signal) = status.signal() {
                return Err(format!("`{cmd}` was terminated by signal {signal}"));
            }
        }
        Err(format!("`{cmd}` terminated without an exit code"))
    }

    fn run_capture(
        &self,
        program: &str,
        args: &[&str],
        cwd: &Path,
    ) -> Result<CommandOutcome, String> {
        let out = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .output()
            .map_err(|e| format!("failed to run `{program} {}`: {e}", args.join(" ")))?;
        Ok(CommandOutcome {
            success: out.status.success(),
            exit_code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

fn is_blyte_workspace_root(dir: &Path) -> bool {
    let root_manifest = dir.join("Cargo.toml");
    let cli_manifest = dir.join("crates/blyte-cli/Cargo.toml");
    if !root_manifest.is_file() || !cli_manifest.is_file() {
        return false;
    }

    let Ok(root_raw) = std::fs::read_to_string(&root_manifest) else {
        return false;
    };
    let Ok(root_toml) = root_raw.parse::<toml::Value>() else {
        return false;
    };
    if root_toml.get("workspace").is_none() {
        return false;
    }

    let Ok(cli_raw) = std::fs::read_to_string(&cli_manifest) else {
        return false;
    };
    let Ok(cli_toml) = cli_raw.parse::<toml::Value>() else {
        return false;
    };
    cli_toml
        .get("package")
        .and_then(|pkg| pkg.get("name"))
        .and_then(|name| name.as_str())
        == Some("blyte")
}

/// Locate the enclosing `blyte` Cargo workspace root containing `crates/blyte-cli/Cargo.toml`.
pub fn find_blyte_workspace_root(start: &Path) -> Result<PathBuf, String> {
    let resolved = start
        .canonicalize()
        .map_err(|e| format!("failed to resolve workspace path {}: {e}", start.display()))?;
    for candidate in resolved.ancestors() {
        if is_blyte_workspace_root(candidate) {
            return Ok(candidate.to_path_buf());
        }
    }
    Err(format!(
        "not inside a blyte Cargo workspace (could not find Cargo.toml and crates/blyte-cli/Cargo.toml from {})",
        start.display()
    ))
}

/// Resolve the installed `blyte` binary path targeted by `cargo install`.
pub fn installed_blyte_binary() -> String {
    let bin_name = if cfg!(windows) { "blyte.exe" } else { "blyte" };
    let candidate = std::env::var_os("CARGO_INSTALL_ROOT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("CARGO_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".cargo"))
        })
        .map(|root| root.join("bin").join(bin_name));

    if let Some(path) = candidate {
        if path.is_file() {
            return path.to_string_lossy().into_owned();
        }
    }
    "blyte".to_string()
}

/// Gracefully reload all stale running surfaces in `dir`.
pub fn reload_all(dir: &Path, cwd: &Path, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let listing = match live_entries(dir) {
        Ok(listing) => listing,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    report_unreadable(&listing.unreadable, err);

    let mut entries = listing.entries;
    if entries.is_empty() {
        let _ = writeln!(out, "blyte: no surfaces are running");
        return 0;
    }

    entries.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.started_at.cmp(&b.started_at))
    });

    let mut stale: Vec<RegistryEntry> = Vec::new();
    let mut had_stale_error = false;
    for entry in &entries {
        match entry.runtime.is_stale() {
            Ok(true) => stale.push(entry.clone()),
            Ok(false) => {}
            Err(e) => {
                let _ = writeln!(
                    err,
                    "blyte: warning: could not check staleness for surface {}: {e}",
                    entry.name
                );
                had_stale_error = true;
            }
        }
    }

    if stale.is_empty() {
        let _ = writeln!(out, "blyte: no stale surfaces to reload");
        return if had_stale_error { 1 } else { 0 };
    }

    if stale.len() == entries.len() && !had_stale_error {
        return surfaces_cmd::run_reload(dir, cwd, None, true, out, err);
    }

    let mut had_error = had_stale_error;
    for entry in stale {
        let code = surfaces_cmd::run_reload(dir, cwd, Some(&entry.id), false, out, err);
        if code != 0 {
            had_error = true;
        }
    }

    if had_error {
        1
    } else {
        0
    }
}

/// Rebuild and install `blyte` from the current checkout, optionally reloading stale surfaces.
pub fn run_rebuild(
    dir: &Path,
    cwd: &Path,
    reload: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let runner = SystemCommandRunner;
    run_rebuild_with(
        cwd,
        reload,
        &runner,
        |repo_root, out, err| reload_all(dir, repo_root, out, err),
        out,
        err,
    )
}

/// Rebuild `blyte` using an injectable [`CommandRunner`] and reload callback.
pub fn run_rebuild_with<R, F>(
    cwd: &Path,
    reload: bool,
    runner: &R,
    reloader: F,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32
where
    R: CommandRunner,
    F: FnOnce(&Path, &mut dyn Write, &mut dyn Write) -> i32,
{
    let repo_root = match find_blyte_workspace_root(cwd) {
        Ok(root) => root,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    let install_code = match runner.run_interactive("cargo", REBUILD_CARGO_ARGS, &repo_root) {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    if install_code != 0 {
        let _ = writeln!(
            err,
            "blyte: `cargo {}` failed with exit code {install_code}",
            REBUILD_CARGO_ARGS.join(" ")
        );
        return install_code;
    }

    let blyte_bin = installed_blyte_binary();
    match runner.run_capture(&blyte_bin, &["--version"], &repo_root) {
        Ok(outcome) if outcome.success => {
            let version = outcome.stdout.trim();
            if version.is_empty() {
                let _ = writeln!(out, "blyte: rebuilt and installed successfully");
            } else {
                let _ = writeln!(out, "blyte: installed {version}");
            }
        }
        Ok(outcome) => {
            let detail = outcome.stderr.trim();
            if detail.is_empty() {
                let _ = writeln!(
                    err,
                    "blyte: warning: installed blyte, but `{blyte_bin} --version` failed"
                );
            } else {
                let _ = writeln!(
                    err,
                    "blyte: warning: installed blyte, but `{blyte_bin} --version` failed: {detail}"
                );
            }
        }
        Err(e) => {
            let _ = writeln!(
                err,
                "blyte: warning: installed blyte, but could not check version: {e}"
            );
        }
    }

    if reload {
        return reloader(&repo_root, out, err);
    }

    0
}
