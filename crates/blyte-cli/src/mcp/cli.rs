//! CLI handlers for `blyte mcp list|add|remove|auth|logout`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use crate::cli::{McpAction, McpAddArgs, McpArgs};
use crate::mcp::client::McpClient;
use crate::mcp::config::{
    add_user_server, load_configured_servers, remove_user_server, trust_store_path,
    user_config_path, ConfiguredServer, EnvLookup, OAuthClientConfig, ServerConfig,
    ServerTransport, TransportKind,
};
use crate::mcp::oauth::{
    logout_server, prepare_oauth_flow_with_config, McpAuthStore, DEFAULT_CALLBACK_TIMEOUT,
    DEFAULT_OAUTH_HTTP_TIMEOUT,
};
use crate::mcp::protocol::McpError;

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
    let auth_path = match McpAuthStore::default_path() {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return 1;
        }
    };
    let cwd = std::env::current_dir().ok();
    let project_root = cwd.as_deref().and_then(find_project_root);
    run_with_all_paths(
        args,
        &user_path,
        project_root.as_deref(),
        &trust_path,
        &auth_path,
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
    let Some(parent) = user_path.parent() else {
        let _ = writeln!(
            err,
            "error: cannot determine parent directory for MCP config path '{}'",
            user_path.display()
        );
        return 1;
    };
    let auth_path = parent.join("mcp-auth.json");
    run_with_all_paths(
        args,
        user_path,
        project_root,
        trust_path,
        &auth_path,
        out,
        err,
    )
}

/// Runs `blyte mcp <subcommand>` with explicit config, trust, and OAuth auth-store paths.
pub fn run_with_all_paths(
    args: &McpArgs,
    user_path: &Path,
    project_root: Option<&Path>,
    trust_path: &Path,
    auth_path: &Path,
    out: &mut impl Write,
    err: &mut impl Write,
) -> i32 {
    match &args.action {
        McpAction::List { json } => run_list(user_path, project_root, trust_path, *json, out, err),
        McpAction::Add(add_args) => run_add(user_path, add_args, out, err),
        McpAction::Remove { name } => run_remove(user_path, auth_path, name, out, err),
        McpAction::Auth { name, no_open } => run_auth(
            user_path,
            project_root,
            trust_path,
            auth_path,
            name,
            *no_open,
            DEFAULT_OAUTH_HTTP_TIMEOUT,
            DEFAULT_CALLBACK_TIMEOUT,
            None,
            out,
            err,
        ),
        McpAction::Logout { name } => run_logout(
            user_path,
            project_root,
            trust_path,
            auth_path,
            name,
            out,
            err,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_auth(
    user_path: &Path,
    project_root: Option<&Path>,
    trust_path: &Path,
    auth_path: &Path,
    name: &str,
    no_open: bool,
    http_timeout: Duration,
    callback_timeout: Duration,
    on_authorize_url: Option<&dyn Fn(&str)>,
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
    let Some(server) = servers.into_iter().find(|s| s.name == name) else {
        let _ = writeln!(err, "error: MCP server '{name}' not found");
        return 1;
    };
    if server.transport_kind != TransportKind::Http {
        let _ = writeln!(
            err,
            "error: MCP server '{name}' uses stdio transport; OAuth authentication is only supported for HTTP servers"
        );
        return 2;
    }
    if !server.trusted {
        let _ = writeln!(
            err,
            "error: MCP server '{name}' is an untrusted project server; trust it before authenticating"
        );
        return 1;
    }
    let lookup = match EnvLookup::from_system() {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return 1;
        }
    };
    let server_url = match server.resolve_transport(&lookup) {
        Ok(ServerTransport::Http { url, .. }) => url,
        Ok(ServerTransport::Stdio { .. }) => {
            let _ = writeln!(
                err,
                "error: MCP server '{name}' uses stdio transport; OAuth authentication is only supported for HTTP servers"
            );
            return 2;
        }
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return 1;
        }
    };

    let resolved_oauth = match server.resolve_oauth(&lookup) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            return 1;
        }
    };

    let mut initial_www_authenticate = None;
    match McpClient::connect_server(&server, &lookup, None, http_timeout) {
        Ok((client, _)) => {
            if let Ok(tools) = client.list_tools() {
                let _ = writeln!(
                    out,
                    "MCP server '{name}' is already accessible without OAuth ({} tools discovered).",
                    tools.len()
                );
                return 0;
            }
        }
        Err(McpError::NeedsAuth {
            www_authenticate, ..
        }) => {
            initial_www_authenticate = www_authenticate;
        }
        Err(_) => {}
    }

    let pending = match prepare_oauth_flow_with_config(
        auth_path,
        name,
        &server_url,
        initial_www_authenticate.as_deref(),
        resolved_oauth.as_ref(),
        http_timeout,
    ) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "error: failed to start OAuth flow for '{name}': {e}");
            return 1;
        }
    };

    let authorize_url = pending.authorize_url().to_string();
    let _ = writeln!(out, "Authorize MCP server '{name}' at:\n{authorize_url}");
    let _ = out.flush();

    if let Some(hook) = on_authorize_url {
        hook(&authorize_url);
    } else if !no_open {
        crate::open_window::open_url(crate::open_window::OpenIn::Browser, &authorize_url);
    }

    let stored = match pending.complete(callback_timeout) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "error: OAuth authentication failed for '{name}': {e}");
            return 1;
        }
    };

    let Some(token) = stored.access_token else {
        let _ = writeln!(
            err,
            "error: OAuth authentication completed for '{name}' but did not return an access token"
        );
        return 1;
    };

    match McpClient::connect_server(&server, &lookup, Some(token), http_timeout) {
        Ok((client, _)) => match client.list_tools() {
            Ok(tools) => {
                let _ = writeln!(
                    out,
                    "authenticated MCP server '{name}' ({} tools discovered)",
                    tools.len()
                );
                0
            }
            Err(e) => {
                let _ = writeln!(
                    err,
                    "error: authenticated '{name}', but listing tools failed: {e}"
                );
                1
            }
        },
        Err(e) => {
            let _ = writeln!(
                err,
                "error: stored credentials for '{name}', but verifying connection failed: {e}"
            );
            1
        }
    }
}

fn run_logout(
    user_path: &Path,
    project_root: Option<&Path>,
    trust_path: &Path,
    auth_path: &Path,
    name: &str,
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
    let Some(server) = servers.into_iter().find(|s| s.name == name) else {
        let _ = writeln!(err, "error: MCP server '{name}' not found");
        return 1;
    };
    if server.transport_kind != TransportKind::Http {
        let _ = writeln!(
            err,
            "error: MCP server '{name}' uses stdio transport and does not store OAuth credentials"
        );
        return 2;
    }
    match logout_server(auth_path, name) {
        Ok(true) => {
            let _ = writeln!(out, "cleared OAuth credentials for MCP server '{name}'");
            0
        }
        Ok(false) => {
            let _ = writeln!(
                out,
                "no stored OAuth credentials found for MCP server '{name}'"
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "error: failed to clear OAuth credentials: {e}");
            1
        }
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
            let mut cfg = ServerConfig::http(args.target.clone(), headers, args.approval);
            let scopes: Vec<String> = args
                .scopes
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let oauth_candidate = OAuthClientConfig {
                client_id: args
                    .client_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                client_secret: args
                    .client_secret
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                callback_port: args.callback_port,
                scopes: if scopes.is_empty() {
                    None
                } else {
                    Some(scopes)
                },
            };
            if !oauth_candidate.is_empty() {
                cfg.oauth = Some(oauth_candidate);
            }
            cfg
        }
        TransportKind::Stdio => {
            if !args.headers.is_empty() {
                let _ = writeln!(err, "error: --header can only be used with http servers");
                return 2;
            }
            if args.client_id.is_some()
                || args.client_secret.is_some()
                || args.callback_port.is_some()
                || !args.scopes.is_empty()
            {
                let _ = writeln!(
                    err,
                    "error: --client-id, --client-secret, --callback-port, and --scope can only be used with http servers"
                );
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

fn run_remove(
    user_path: &Path,
    auth_path: &Path,
    name: &str,
    out: &mut impl Write,
    err: &mut impl Write,
) -> i32 {
    if let Err(e) = remove_user_server(user_path, name) {
        let _ = writeln!(err, "error: {e}");
        return 1;
    }
    if let Err(e) = logout_server(auth_path, name) {
        let _ = writeln!(
            err,
            "warning: removed MCP server '{name}', but failed to clear OAuth credentials: {e}"
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_with_paths_errors_when_user_config_path_has_no_parent() {
        let td = tempfile::tempdir().unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_paths(
            &McpArgs {
                action: McpAction::List { json: false },
            },
            Path::new("/"),
            None,
            &td.path().join("mcp-trust.json"),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);
        let stderr = String::from_utf8_lossy(&err);
        assert!(
            stderr.contains("parent directory"),
            "expected parent directory error, got: {stderr}"
        );
    }

    #[test]
    fn run_remove_clears_stored_oauth_credentials() {
        let td = tempfile::tempdir().unwrap();
        let user_path = td.path().join("mcp.json");
        let trust_path = td.path().join("mcp-trust.json");
        let auth_path = td.path().join("mcp-auth.json");

        let cfg = ServerConfig::http(
            "https://mcp.example.test",
            BTreeMap::new(),
            crate::mcp::config::ApprovalPolicy::ReadOnly,
        );
        add_user_server(&user_path, "remote", cfg, false).unwrap();

        let mut store = McpAuthStore::default();
        store.servers.insert(
            "remote".to_string(),
            crate::mcp::oauth::StoredServerAuth {
                access_token: Some("secret-access".to_string()),
                ..Default::default()
            },
        );
        store.save(&auth_path).unwrap();
        assert!(McpAuthStore::load(&auth_path)
            .unwrap()
            .servers
            .contains_key("remote"));

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_all_paths(
            &McpArgs {
                action: McpAction::Remove {
                    name: "remote".to_string(),
                },
            },
            &user_path,
            None,
            &trust_path,
            &auth_path,
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
        assert!(
            !McpAuthStore::load(&auth_path)
                .unwrap()
                .servers
                .contains_key("remote"),
            "OAuth credentials for removed server must be cleared"
        );
    }
}
