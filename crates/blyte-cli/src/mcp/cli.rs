//! CLI handlers for `blyte mcp list|add|remove`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::cli::{McpAction, McpAddArgs, McpArgs};
use crate::mcp::config::{
    add_user_server, load_configured_servers, remove_user_server, trust_store_path,
    user_config_path, ConfiguredServer, ServerConfig, TransportKind,
};

#[derive(Serialize)]
struct ListEntryJson<'a> {
    name: &'a str,
    transport: &'a str,
    target: String,
    source: &'a str,
    enabled: bool,
    approval: &'a str,
    trusted: bool,
}

/// Runs `blyte mcp <subcommand>` using standard I/O and default config paths.
pub fn run(args: &McpArgs) -> i32 {
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let user_path = match user_config_path() {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return 1;
        }
    };
    let trust_path = match trust_store_path() {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return 1;
        }
    };
    let cwd = std::env::current_dir().ok();
    let project_root = cwd.as_deref().and_then(find_project_root);
    run_with_paths(
        args,
        &user_path,
        project_root.as_deref(),
        &trust_path,
        &mut out,
        &mut err,
    )
}

/// Runs `blyte mcp <subcommand>` with explicit config/trust paths and output writers.
pub fn run_with_paths(
    args: &McpArgs,
    user_path: &Path,
    project_root: Option<&Path>,
    trust_path: &Path,
    out: &mut impl Write,
    err: &mut impl Write,
) -> i32 {
    match &args.action {
        McpAction::List { json } => run_list(user_path, project_root, trust_path, *json, out, err),
        McpAction::Add(add_args) => run_add(user_path, add_args, out, err),
        McpAction::Remove { name } => run_remove(user_path, name, out, err),
    }
}

fn find_project_root(cwd: &Path) -> Option<PathBuf> {
    for dir in cwd.ancestors() {
        if dir.join(".mcp.json").exists() {
            return Some(dir.to_path_buf());
        }
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
    }
    None
}

fn run_list(
    user_path: &Path,
    project_root: Option<&Path>,
    trust_path: &Path,
    json: bool,
    out: &mut impl Write,
    err: &mut impl Write,
) -> i32 {
    let servers = match load_configured_servers(user_path, project_root, trust_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return 1;
        }
    };

    if json {
        let entries: Vec<ListEntryJson<'_>> = servers
            .iter()
            .map(|s| ListEntryJson {
                name: &s.name,
                transport: s.transport_kind.as_str(),
                target: s.config.target_display(),
                source: s.source.as_str(),
                enabled: s.enabled,
                approval: s.approval.as_str(),
                trusted: s.trusted,
            })
            .collect();
        match serde_json::to_string_pretty(&entries) {
            Ok(rendered) => {
                let _ = writeln!(out, "{rendered}");
                return 0;
            }
            Err(e) => {
                let _ = writeln!(err, "error: failed to serialize server list: {e}");
                return 1;
            }
        }
    }

    if servers.is_empty() {
        let _ = writeln!(out, "No MCP servers configured.");
        return 0;
    }

    format_server_table(&servers, out);
    0
}

fn format_server_table(servers: &[ConfiguredServer], out: &mut impl Write) {
    let rows: Vec<[String; 5]> = servers
        .iter()
        .map(|s| {
            let transport_target = format!("{} {}", s.transport_kind, s.config.target_display());
            let source = if s.trusted {
                s.source.as_str().to_string()
            } else {
                format!("{} (untrusted)", s.source)
            };
            let state = if s.enabled { "enabled" } else { "disabled" }.to_string();
            [
                s.name.clone(),
                transport_target,
                source,
                state,
                s.approval.as_str().to_string(),
            ]
        })
        .collect();

    let headers = ["NAME", "TRANSPORT / TARGET", "SOURCE", "STATE", "APPROVAL"];
    let mut widths = [
        headers[0].len(),
        headers[1].len(),
        headers[2].len(),
        headers[3].len(),
        headers[4].len(),
    ];
    for row in &rows {
        for (i, col) in row.iter().enumerate() {
            widths[i] = widths[i].max(col.len());
        }
    }

    let _ = writeln!(
        out,
        "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {}",
        headers[0],
        headers[1],
        headers[2],
        headers[3],
        headers[4],
        w0 = widths[0],
        w1 = widths[1],
        w2 = widths[2],
        w3 = widths[3],
    );
    for row in &rows {
        let _ = writeln!(
            out,
            "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {}",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
        );
    }
}

fn run_add(user_path: &Path, args: &McpAddArgs, out: &mut impl Write, err: &mut impl Write) -> i32 {
    let transport = args.transport.unwrap_or_else(|| {
        if args.target.starts_with("http://") || args.target.starts_with("https://") {
            TransportKind::Http
        } else {
            TransportKind::Stdio
        }
    });

    let config = match transport {
        TransportKind::Http => {
            if !args.env.is_empty() {
                let _ = writeln!(err, "error: --env can only be used with stdio servers");
                return 2;
            }
            if !args.args.is_empty() {
                let _ = writeln!(err, "error: trailing command arguments after `--` can only be used with stdio servers");
                return 2;
            }
            let headers = match parse_key_values(&args.headers, "header") {
                Ok(h) => h,
                Err(e) => {
                    let _ = writeln!(err, "error: {e}");
                    return 2;
                }
            };
            ServerConfig::http(args.target.clone(), headers, args.approval)
        }
        TransportKind::Stdio => {
            if !args.headers.is_empty() {
                let _ = writeln!(err, "error: --header can only be used with http servers");
                return 2;
            }
            let env = match parse_key_values(&args.env, "env") {
                Ok(e) => e,
                Err(e) => {
                    let _ = writeln!(err, "error: {e}");
                    return 2;
                }
            };
            ServerConfig::stdio(args.target.clone(), args.args.clone(), env, args.approval)
        }
    };

    if let Err(e) = add_user_server(user_path, &args.name, config, args.replace) {
        let _ = writeln!(err, "error: {e}");
        return 1;
    }

    let action = if args.replace { "saved" } else { "added" };
    let _ = writeln!(
        out,
        "{action} MCP server '{}' ({}) in {}",
        args.name,
        transport,
        user_path.display()
    );
    0
}

fn run_remove(user_path: &Path, name: &str, out: &mut impl Write, err: &mut impl Write) -> i32 {
    if let Err(e) = remove_user_server(user_path, name) {
        let _ = writeln!(err, "error: {e}");
        return 1;
    }
    let _ = writeln!(
        out,
        "removed MCP server '{}' from {}",
        name,
        user_path.display()
    );
    0
}

fn parse_key_values(items: &[String], label: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for item in items {
        let Some((raw_key, value)) = item.split_once('=') else {
            return Err(format!("invalid --{label} '{item}': expected KEY=VAL"));
        };
        let key = raw_key.trim();
        if key.is_empty() {
            return Err(format!("invalid --{label} '{item}': key cannot be empty"));
        }
        if key.chars().any(|c| c.is_whitespace()) {
            return Err(format!(
                "invalid --{label} '{item}': key cannot contain whitespace"
            ));
        }
        map.insert(key.to_string(), value.to_string());
    }
    Ok(map)
}
