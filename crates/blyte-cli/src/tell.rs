use std::fmt::Write as _;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::serve::MESSAGE_HEADER;
use crate::surface_registry::RegistryEntry;
use crate::surfaces_cmd::{
    find_live_surface_for_tell, resolve_tell_folder, start_detached_surface_for_folder,
    start_detached_surface_for_folder_with_exe, FolderSurfaceLookup,
};

const TELL_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TellOutcome {
    Delivered,
    Held,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TellDelivery {
    pub surface_id: String,
    pub surface_name: String,
    pub folder: Option<PathBuf>,
    pub started: bool,
    pub outcome: TellOutcome,
}

fn format_outcome(name: &str, outcome: TellOutcome) -> String {
    match outcome {
        TellOutcome::Delivered => format!("delivered to {name}"),
        TellOutcome::Held => format!(
            "held by {name}: it has run five turns from other surfaces since its user last wrote; the message waits for its user's next message"
        ),
    }
}

pub fn format_delivery(delivery: &TellDelivery) -> String {
    if delivery.started {
        let folder_display = delivery
            .folder
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        match delivery.outcome {
            TellOutcome::Delivered => format!(
                "started surface {} in {} and delivered message",
                delivery.surface_name, folder_display
            ),
            TellOutcome::Held => format!(
                "started surface {} in {}, message held: it has run five turns from other surfaces since its user last wrote; the message waits for its user's next message",
                delivery.surface_name, folder_display
            ),
        }
    } else {
        format_outcome(&delivery.surface_name, delivery.outcome)
    }
}

fn parse_status_code(head: &str) -> Result<u16, String> {
    let status_line = head.lines().next().unwrap_or("").trim_end_matches('\r');
    let mut parts = status_line.split_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| "empty HTTP response".to_string())?;
    if !version.starts_with("HTTP/") {
        return Err("invalid HTTP response".to_string());
    }
    let code_str = parts
        .next()
        .ok_or_else(|| "missing HTTP status code".to_string())?;
    code_str
        .parse::<u16>()
        .map_err(|_| "invalid HTTP status code".to_string())
}

fn post_peer_message(
    target_name: &str,
    port: u16,
    credential: &str,
    body: &str,
) -> Result<(u16, String), String> {
    let deadline = Instant::now() + TELL_TIMEOUT;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, TELL_TIMEOUT).map_err(|e| {
        if e.kind() == ErrorKind::ConnectionRefused {
            format!("surface {target_name} refused the connection on port {port}")
        } else {
            format!("cannot connect to surface {target_name} on port {port}: {e}")
        }
    })?;

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(format!("surface {target_name} timed out on port {port}"));
    }
    let _ = stream.set_write_timeout(Some(remaining));

    let req = format!(
        "POST /api/peer/messages HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{MESSAGE_HEADER}: {credential}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("failed to send message to surface {target_name}: {e}"))?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if raw.len() >= MAX_RESPONSE_BYTES {
            return Err(format!(
                "surface {target_name} gave an answer blyte does not understand"
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!("surface {target_name} timed out on port {port}"));
        }
        let _ = stream.set_read_timeout(Some(remaining));
        let max_read = (MAX_RESPONSE_BYTES - raw.len()).min(chunk.len());
        match stream.read(&mut chunk[..max_read]) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::TimedOut || e.kind() == ErrorKind::WouldBlock => {
                return Err(format!("surface {target_name} timed out on port {port}"));
            }
            Err(e) => {
                return Err(format!(
                    "failed to read answer from surface {target_name}: {e}"
                ));
            }
        }
    }

    let text = std::str::from_utf8(&raw)
        .map_err(|_| format!("surface {target_name} gave an answer blyte does not understand"))?;
    let (head, resp_body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("surface {target_name} gave an answer blyte does not understand"))?;
    let status = parse_status_code(head)
        .map_err(|_| format!("surface {target_name} gave an answer blyte does not understand"))?;
    Ok((status, resp_body.to_string()))
}

pub fn tell_entry(
    entry: &RegistryEntry,
    from_name: &str,
    from_repository: &str,
    text: &str,
) -> Result<TellOutcome, String> {
    let cred_path = blyte_agent::sandbox::surface_message_path_for_id(&entry.id)?;
    let raw_cred = std::fs::read_to_string(&cred_path).map_err(|_| {
        format!(
            "surface {} has no usable message credential at {}",
            entry.name,
            cred_path.display()
        )
    })?;
    let credential = raw_cred.trim();
    if credential.is_empty() || credential.contains(['\r', '\n']) {
        return Err(format!(
            "surface {} has no usable message credential at {}",
            entry.name,
            cred_path.display()
        ));
    }

    let body = serde_json::to_string(&serde_json::json!({
        "from_name": from_name,
        "from_repository": from_repository,
        "text": text,
    }))
    .map_err(|e| format!("failed to encode peer message: {e}"))?;

    let (status, resp_body) = post_peer_message(&entry.name, entry.port, credential, &body)?;
    if status != 200 {
        let detail = serde_json::from_str::<serde_json::Value>(&resp_body)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(String::from))
            .unwrap_or_else(|| {
                let trimmed = resp_body.trim();
                if trimmed.is_empty() {
                    "no error message".to_string()
                } else {
                    trimmed.to_string()
                }
            });
        return Err(format!(
            "surface {} answered {status}: {detail}",
            entry.name
        ));
    }

    let parsed: serde_json::Value = serde_json::from_str(&resp_body).map_err(|_| {
        format!(
            "surface {} gave an answer blyte does not understand",
            entry.name
        )
    })?;
    match parsed.get("status").and_then(|v| v.as_str()) {
        Some("delivered") => Ok(TellOutcome::Delivered),
        Some("held") => Ok(TellOutcome::Held),
        _ => Err(format!(
            "surface {} gave an answer blyte does not understand",
            entry.name
        )),
    }
}

pub fn tell(
    registry_dir: &Path,
    from_name: &str,
    from_repository: &str,
    target: &str,
    text: &str,
) -> Result<TellOutcome, String> {
    let entry = crate::surface_registry::find_by_name(registry_dir, target)?;
    tell_entry(&entry, from_name, from_repository, text)
}

/// Delivers `text` to a running surface identified by `target` (name or id) and returns the
/// resolved target surface metadata together with the delivery outcome.
pub fn tell_resolved(
    registry_dir: &Path,
    from_name: &str,
    from_repository: &str,
    target: &str,
    text: &str,
) -> Result<TellDelivery, String> {
    let entry = crate::surface_registry::find_by_name(registry_dir, target)?;
    let outcome = tell_entry(&entry, from_name, from_repository, text)?;
    Ok(TellDelivery {
        surface_id: entry.id,
        surface_name: entry.name,
        folder: Some(entry.root),
        started: false,
        outcome,
    })
}

pub struct TellFolderOptions<'a> {
    pub registry_dir: &'a Path,
    pub state_dir: &'a Path,
    pub from_name: &'a str,
    pub from_repository: &'a str,
    pub target_name: Option<&'a str>,
    pub folder: &'a str,
    pub base_dir: Option<&'a Path>,
    pub self_id: Option<&'a str>,
    pub approver: Option<&'a dyn blyte_agent::approval::Approver>,
    pub exe: Option<&'a Path>,
}

/// Delivers `text` to an existing live surface in `opts.folder`, or (if approved and not in a
/// peer turn) starts a detached `--no-open` surface there and delivers `text` to it.
pub fn tell_folder(opts: &TellFolderOptions<'_>, text: &str) -> Result<TellDelivery, String> {
    if text.trim().is_empty() {
        return Err("a peer message needs text".to_string());
    }
    let canonical_folder = resolve_tell_folder(opts.folder, opts.base_dir)?;
    match find_live_surface_for_tell(
        opts.registry_dir,
        opts.target_name,
        &canonical_folder,
        opts.self_id,
    )? {
        FolderSurfaceLookup::Found(entry) => {
            let outcome = tell_entry(&entry, opts.from_name, opts.from_repository, text)?;
            Ok(TellDelivery {
                surface_id: entry.id,
                surface_name: entry.name,
                folder: Some(canonical_folder),
                started: false,
                outcome,
            })
        }
        FolderSurfaceLookup::NotRunning => {
            if let Some(approver) = opts.approver {
                crate::session::approve_start_surface_for_tell(approver, &canonical_folder)?;
            } else if let Some(started_by) = blyte_agent::tools::blyte_started_by() {
                return Err(format!(
                    "cannot start a new surface in {} during a turn started by another surface ({started_by})",
                    canonical_folder.display()
                ));
            }
            let entry = match opts.exe {
                Some(exe) => start_detached_surface_for_folder_with_exe(
                    opts.registry_dir,
                    opts.state_dir,
                    &canonical_folder,
                    opts.target_name,
                    exe,
                )?,
                None => start_detached_surface_for_folder(
                    opts.registry_dir,
                    opts.state_dir,
                    &canonical_folder,
                    opts.target_name,
                )?,
            };
            let outcome = tell_entry(&entry, opts.from_name, opts.from_repository, text)?;
            Ok(TellDelivery {
                surface_id: entry.id,
                surface_name: entry.name,
                folder: Some(canonical_folder),
                started: true,
                outcome,
            })
        }
    }
}

pub fn run_tell(
    registry_dir: &Path,
    target: &str,
    text: &str,
    from: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    if let Err(e) = crate::surface_dir::validate_surface_name(from) {
        let _ = writeln!(err, "blyte: {e}");
        return 1;
    }

    let from_repository = match std::env::current_dir()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .filter(|s| !s.is_empty())
    {
        Some(name) => name,
        None => {
            let _ = writeln!(err, "blyte: cannot name the current directory");
            return 1;
        }
    };

    match tell(registry_dir, from, &from_repository, target, text) {
        Ok(outcome) => {
            let _ = writeln!(out, "{}", format_outcome(target, outcome));
            0
        }
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            1
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_tell_target(
    registry_dir: &Path,
    state_dir: &Path,
    target: Option<&str>,
    folder: Option<&Path>,
    text: &str,
    from: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    run_tell_target_with_exe(
        registry_dir,
        state_dir,
        target,
        folder,
        text,
        from,
        None,
        out,
        err,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_tell_target_with_exe(
    registry_dir: &Path,
    state_dir: &Path,
    target: Option<&str>,
    folder: Option<&Path>,
    text: &str,
    from: &str,
    exe: Option<&Path>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let Some(folder_path) = folder else {
        let Some(name) = target else {
            let _ = writeln!(
                err,
                "blyte: tell requires a target surface name or --folder <PATH>"
            );
            return 1;
        };
        return run_tell(registry_dir, name, text, from, out, err);
    };

    if let Err(e) = crate::surface_dir::validate_surface_name(from) {
        let _ = writeln!(err, "blyte: {e}");
        return 1;
    }

    let from_repository = match std::env::current_dir()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .filter(|s| !s.is_empty())
    {
        Some(name) => name,
        None => {
            let _ = writeln!(err, "blyte: cannot name the current directory");
            return 1;
        }
    };

    let folder_str = folder_path.to_string_lossy();
    let opts = TellFolderOptions {
        registry_dir,
        state_dir,
        from_name: from,
        from_repository: &from_repository,
        target_name: target,
        folder: &folder_str,
        base_dir: None,
        self_id: None,
        approver: None,
        exe,
    };
    match tell_folder(&opts, text) {
        Ok(delivery) => {
            let _ = writeln!(out, "{}", format_delivery(&delivery));
            0
        }
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            1
        }
    }
}

pub struct SurfacePeerTools {
    pub registry_dir: PathBuf,
    pub state_dir: Option<PathBuf>,
    pub surface_id: String,
    pub surface_name: String,
    pub repository: String,
    pub root: Option<PathBuf>,
    pub approver: Option<Arc<dyn blyte_agent::approval::Approver>>,
    pub exe: Option<PathBuf>,
}

impl SurfacePeerTools {
    fn resolved_state_dir(&self) -> Result<PathBuf, String> {
        if let Some(ref dir) = self.state_dir {
            return Ok(dir.clone());
        }
        if self.registry_dir.file_name().and_then(|n| n.to_str()) == Some("surfaces") {
            if let Some(parent) = self.registry_dir.parent() {
                return Ok(parent.to_path_buf());
            }
        }
        crate::surface_registry::state_dir()
    }

    /// Wraps these peer tools so successful outgoing `tell` deliveries invoke `on_delivered`
    /// with the resolved [`TellDelivery`].
    pub fn into_tracked<F>(self, on_delivered: F) -> TrackedSurfacePeerTools
    where
        F: Fn(&TellDelivery) + Send + Sync + 'static,
    {
        TrackedSurfacePeerTools {
            inner: self,
            on_delivered: Arc::new(on_delivered),
        }
    }

    fn deliver_by_name(&self, name: &str, message: &str) -> Result<TellDelivery, String> {
        if name == self.surface_name || name == self.surface_id {
            return Err("a surface cannot tell itself".to_string());
        }
        tell_resolved(
            &self.registry_dir,
            &self.surface_name,
            &self.repository,
            name,
            message,
        )
    }

    fn deliver_by_folder(
        &self,
        name: Option<&str>,
        folder_raw: &str,
        message: &str,
    ) -> Result<TellDelivery, String> {
        if let Some(target_name) = name {
            if target_name == self.surface_name || target_name == self.surface_id {
                return Err("a surface cannot tell itself".to_string());
            }
        }
        let state_dir = self.resolved_state_dir()?;
        let fallback_approver = blyte_agent::approval::NoApprover;
        let approver: &dyn blyte_agent::approval::Approver = match &self.approver {
            Some(a) => a.as_ref(),
            None => &fallback_approver,
        };
        let opts = TellFolderOptions {
            registry_dir: &self.registry_dir,
            state_dir: &state_dir,
            from_name: &self.surface_name,
            from_repository: &self.repository,
            target_name: name,
            folder: folder_raw,
            base_dir: self.root.as_deref(),
            self_id: Some(&self.surface_id),
            approver: Some(approver),
            exe: self.exe.as_deref(),
        };
        tell_folder(&opts, message)
    }
}

/// [`SurfacePeerTools`] wrapper that notifies a callback after each successful `tell` delivery.
pub struct TrackedSurfacePeerTools {
    inner: SurfacePeerTools,
    on_delivered: Arc<dyn Fn(&TellDelivery) + Send + Sync>,
}

impl blyte_agent::tools::PeerTools for TrackedSurfacePeerTools {
    fn surfaces(&self) -> Result<String, String> {
        self.inner.surfaces()
    }

    fn tell(&self, name: &str, message: &str) -> Result<String, String> {
        let delivery = self.inner.deliver_by_name(name, message)?;
        (self.on_delivered)(&delivery);
        Ok(format_outcome(name, delivery.outcome))
    }

    fn tell_target(
        &self,
        name: Option<&str>,
        folder: Option<&str>,
        message: &str,
    ) -> Result<String, String> {
        let Some(folder_raw) = folder else {
            let Some(target_name) = name else {
                return Err("tell needs a name or folder, and a message".to_string());
            };
            return self.tell(target_name, message);
        };
        let delivery = self.inner.deliver_by_folder(name, folder_raw, message)?;
        (self.on_delivered)(&delivery);
        Ok(format_delivery(&delivery))
    }
}

impl blyte_agent::tools::PeerTools for SurfacePeerTools {
    fn surfaces(&self) -> Result<String, String> {
        let listing = crate::surface_registry::live_entries(&self.registry_dir)?;
        let mut out =
            crate::surfaces_cmd::format_surfaces_table(&listing.entries, Some(&self.surface_id));
        for record in &listing.unreadable {
            let _ = writeln!(
                out,
                "skipped surface record {}: {}",
                record.path.display(),
                record.reason
            );
        }
        Ok(out)
    }

    fn tell(&self, name: &str, message: &str) -> Result<String, String> {
        let delivery = self.deliver_by_name(name, message)?;
        Ok(format_outcome(name, delivery.outcome))
    }

    fn tell_target(
        &self,
        name: Option<&str>,
        folder: Option<&str>,
        message: &str,
    ) -> Result<String, String> {
        let Some(folder_raw) = folder else {
            let Some(target_name) = name else {
                return Err("tell needs a name or folder, and a message".to_string());
            };
            return self.tell(target_name, message);
        };
        let delivery = self.deliver_by_folder(name, folder_raw, message)?;
        Ok(format_delivery(&delivery))
    }
}
