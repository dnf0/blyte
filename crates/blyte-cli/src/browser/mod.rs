//! Pure-Rust Chrome DevTools Protocol (CDP) browser automation engine with lazy Chrome launch.

pub mod ax;
pub mod cdp;
pub mod launch;
pub mod ws;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::browser::ax::{normalize_ref, parse_ax_tree};
use crate::browser::cdp::{CdpClient, ConsoleEntry, NetworkEntry};
use crate::browser::launch::{
    extract_port_from_ws_url, list_page_targets, LaunchConfig, LaunchedBrowser, PageTarget,
};

/// Maximum UTF-8 byte length returned from `eval` results before truncation.
pub const DEFAULT_MAX_EVAL_BYTES: usize = 32 * 1024;
/// Default scroll distance in CSS pixels for `up` and `down`.
pub const DEFAULT_SCROLL_AMOUNT: i32 = 600;
/// Default wait timeout in milliseconds for [`BrowserAction::Wait`].
pub const DEFAULT_WAIT_TIMEOUT_MS: u64 = 10_000;
/// Minimum clamped wait timeout in milliseconds for [`BrowserAction::Wait`].
pub const MIN_WAIT_TIMEOUT_MS: u64 = 100;
/// Maximum clamped wait timeout in milliseconds for [`BrowserAction::Wait`].
pub const MAX_WAIT_TIMEOUT_MS: u64 = 30_000;
/// Polling interval in milliseconds for [`BrowserAction::Wait`].
pub const WAIT_POLL_INTERVAL_MS: u64 = 150;
/// DOM element ID for the non-interactive `blyte is working here` viewport overlay host.
pub const WORKING_OVERLAY_HOST_ID: &str = "__blyte_working_overlay__";
/// Self-contained Shadow-DOM script injecting the rust-orange `blyte is working here` viewport overlay.
pub const WORKING_OVERLAY_SCRIPT: &str = r##"(() => {
  try {
    const HOST_ID = "__blyte_working_overlay__";
    const mount = () => {
      if (typeof document === "undefined" || !document.documentElement) return;
      if (document.getElementById(HOST_ID)) return;
      const host = document.createElement("div");
      host.id = HOST_ID;
      host.setAttribute("aria-hidden", "true");
      host.style.cssText = "position:fixed;inset:0;pointer-events:none;user-select:none;z-index:2147483647;";
      const shadow = host.attachShadow({ mode: "open" });
      const style = document.createElement("style");
      style.textContent = ":host{all:initial;position:fixed;inset:0;pointer-events:none;user-select:none;z-index:2147483647;}" +
        "@keyframes blytePulse{0%,100%{box-shadow:inset 0 0 0 3px #D96B27,inset 0 0 18px rgba(217,107,39,0.24);}50%{box-shadow:inset 0 0 0 3px #E8823F,inset 0 0 28px rgba(217,107,39,0.42);}}" +
        "@keyframes blyteRipple{0%{transform:translate(-50%,-50%) scale(0.25);opacity:0.95;}100%{transform:translate(-50%,-50%) scale(2.4);opacity:0;}}" +
        ".frame{position:fixed;inset:0;box-sizing:border-box;pointer-events:none;user-select:none;z-index:2147483647;animation:blytePulse 2.4s ease-in-out infinite;}" +
        ".pill{position:fixed;top:0;left:50%;transform:translateX(-50%);display:inline-flex;align-items:center;gap:8px;background:#B8522A;color:#FFFFFF;border-radius:0 0 12px 12px;padding:6px 14px;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;font-size:12px;line-height:1;font-weight:600;box-shadow:0 4px 12px rgba(0,0,0,0.28);pointer-events:none;user-select:none;white-space:nowrap;z-index:2147483647;}" +
        ".mark{display:block;width:14px;height:14px;flex:0 0 auto;}" +
        ".cursor{position:fixed;top:0;left:0;width:24px;height:24px;opacity:0;transform:translate(-40px,-40px);transition:transform 220ms cubic-bezier(0.22,1,0.36,1),opacity 140ms ease;filter:drop-shadow(0 2px 5px rgba(0,0,0,0.45));pointer-events:none;z-index:2147483647;}" +
        ".cursor.visible{opacity:1;}" +
        ".ripple{position:fixed;top:0;left:0;width:22px;height:22px;border-radius:50%;border:2.5px solid #D96B27;background:rgba(217,107,39,0.22);pointer-events:none;opacity:0;z-index:2147483647;}" +
        ".ripple.pop{animation:blyteRipple 420ms ease-out forwards;}";
      const frame = document.createElement("div");
      frame.className = "frame";
      const pill = document.createElement("div");
      pill.className = "pill";
      pill.innerHTML = '<svg class="mark" viewBox="0 0 24 24" width="14" height="14" fill="currentColor" aria-hidden="true"><rect x="13" y="2" width="9" height="9" rx="1.5"/><rect x="2" y="13" width="9" height="9" rx="1.5"/><rect x="13" y="13" width="9" height="9" rx="1.5"/></svg><span id="blyte-status">blyte is working here</span>';
      const cursor = document.createElement("div");
      cursor.className = "cursor";
      cursor.innerHTML = '<svg viewBox="0 0 24 24" width="24" height="24" aria-hidden="true"><path d="M4 2 L4 20 L9.5 14.8 L13.2 22 L15.8 20.7 L12.2 13.6 L19.5 13.6 Z" fill="#D96B27" stroke="#FFFFFF" stroke-width="1.6" stroke-linejoin="round"/></svg>';
      const ripple = document.createElement("div");
      ripple.className = "ripple";
      shadow.appendChild(style);
      shadow.appendChild(frame);
      shadow.appendChild(pill);
      shadow.appendChild(ripple);
      shadow.appendChild(cursor);
      document.documentElement.appendChild(host);
      window.__blyteOverlay = {
        setStatus(text) {
          const el = shadow.getElementById("blyte-status");
          if (el && typeof text === "string" && text.length > 0) el.textContent = text;
        },
        moveTo(x, y, clicked) {
          if (typeof x === "number" && typeof y === "number") {
            cursor.classList.add("visible");
            cursor.style.transform = "translate(" + Math.round(x) + "px," + Math.round(y) + "px)";
            if (clicked) {
              ripple.style.left = Math.round(x) + "px";
              ripple.style.top = Math.round(y) + "px";
              ripple.classList.remove("pop");
              void ripple.offsetWidth;
              ripple.classList.add("pop");
            }
          }
        }
      };
    };
    if (typeof document !== "undefined" && document.documentElement) {
      mount();
    } else if (typeof document !== "undefined") {
      document.addEventListener("DOMContentLoaded", mount, { once: true });
    }
  } catch (_) {}
})()"##;

const HIDE_WORKING_OVERLAY_SCRIPT: &str = "(() => { const el = document.getElementById('__blyte_working_overlay__'); if (el) { el.style.display = 'none'; } return true; })()";
const SHOW_WORKING_OVERLAY_SCRIPT: &str = "(() => { const el = document.getElementById('__blyte_working_overlay__'); if (el) { el.style.display = ''; } return true; })()";

const DEFAULT_LOAD_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_SETTLE_DELAY: Duration = Duration::from_millis(150);

/// Scroll direction supported by [`BrowserAction::Scroll`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrollDirection {
    Up,
    Down,
    Top,
    Bottom,
}

/// High-level browser automation command executed by [`BrowserSession`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BrowserAction {
    Open {
        url: String,
        #[serde(default)]
        visible: Option<bool>,
    },
    Snapshot,
    Click {
        target: String,
    },
    Hover {
        target: String,
    },
    Select {
        target: String,
        #[serde(alias = "text")]
        value: String,
    },
    Upload {
        target: String,
        files: Vec<String>,
    },
    TypeText {
        target: String,
        text: String,
        #[serde(default)]
        clear: Option<bool>,
        #[serde(default)]
        submit: Option<bool>,
    },
    Press {
        key: String,
    },
    Scroll {
        #[serde(default)]
        direction: Option<ScrollDirection>,
        #[serde(default)]
        amount: Option<i32>,
    },
    Wait {
        #[serde(default, alias = "selector")]
        target: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    Eval {
        expression: String,
    },
    Console {
        #[serde(default)]
        clear: Option<bool>,
    },
    Network {
        #[serde(default)]
        failed_only: Option<bool>,
        #[serde(default)]
        clear: Option<bool>,
    },
    Tabs {
        #[serde(default, alias = "tab")]
        target: Option<String>,
    },
    Screenshot {
        #[serde(default)]
        full_page: Option<bool>,
    },
    Close,
}

/// Metadata for an open Chrome page target returned by [`BrowserSession::tabs`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTab {
    pub index: usize,
    pub id: String,
    pub title: String,
    pub url: String,
    pub active: bool,
}

/// Captured PNG screenshot returned by [`BrowserSession::screenshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserScreenshot {
    pub mime_type: String,
    pub base64_data: String,
    #[serde(skip)]
    pub bytes: Vec<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// Structured output returned by [`BrowserSession`] actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserResult {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<BrowserScreenshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub console: Option<Vec<ConsoleEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<Vec<NetworkEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tabs: Option<Vec<BrowserTab>>,
}

/// Stateful browser automation session that launches Chrome lazily on first navigation.
pub struct BrowserSession {
    browser: Option<LaunchedBrowser>,
    cdp: Option<CdpClient>,
    devtools_port: Option<u16>,
    active_ws_url: Option<String>,
    active_target_id: Option<String>,
    visible: bool,
    refs: HashMap<String, i64>,
    current_url: Option<String>,
    current_title: Option<String>,
    load_timeout: Duration,
    settle_delay: Duration,
}

impl Default for BrowserSession {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserSession {
    /// Creates an idle browser session with zero launched processes and 0 MB browser overhead.
    pub fn new() -> Self {
        Self {
            browser: None,
            cdp: None,
            devtools_port: None,
            active_ws_url: None,
            active_target_id: None,
            visible: false,
            refs: HashMap::new(),
            current_url: None,
            current_title: None,
            load_timeout: DEFAULT_LOAD_TIMEOUT,
            settle_delay: DEFAULT_SETTLE_DELAY,
        }
    }

    /// Connects a session directly to an existing loopback CDP WebSocket endpoint.
    pub fn connect_cdp(ws_url: &str) -> Result<Self, String> {
        let mut cdp = CdpClient::connect(ws_url)?;
        enable_cdp_domains(&mut cdp)?;
        Ok(Self {
            browser: None,
            cdp: Some(cdp),
            devtools_port: extract_port_from_ws_url(ws_url),
            active_ws_url: Some(ws_url.to_string()),
            active_target_id: extract_target_id_from_ws_url(ws_url),
            visible: false,
            refs: HashMap::new(),
            current_url: None,
            current_title: None,
            load_timeout: DEFAULT_LOAD_TIMEOUT,
            settle_delay: DEFAULT_SETTLE_DELAY,
        })
    }

    /// Configures page load and post-load settle timings.
    pub fn set_timings(&mut self, load_timeout: Duration, settle_delay: Duration) {
        self.load_timeout = load_timeout;
        self.settle_delay = settle_delay;
    }

    /// Returns `true` when an active CDP connection is open.
    pub fn is_running(&self) -> bool {
        self.cdp.is_some()
    }

    /// Dispatches a [`BrowserAction`] against this session.
    pub fn execute(&mut self, action: BrowserAction) -> Result<BrowserResult, String> {
        match action {
            BrowserAction::Open { url, visible } => self.open(&url, visible),
            BrowserAction::Snapshot => self.snapshot(),
            BrowserAction::Click { target } => self.click(&target),
            BrowserAction::Hover { target } => self.hover(&target),
            BrowserAction::Select { target, value } => self.select(&target, &value),
            BrowserAction::Upload { target, files } => self.upload(&target, &files),
            BrowserAction::TypeText {
                target,
                text,
                clear,
                submit,
            } => self.type_text(
                &target,
                &text,
                clear.unwrap_or(false),
                submit.unwrap_or(false),
            ),
            BrowserAction::Press { key } => self.press(&key),
            BrowserAction::Scroll { direction, amount } => {
                self.scroll(direction.unwrap_or(ScrollDirection::Down), amount)
            }
            BrowserAction::Wait {
                target,
                text,
                timeout_ms,
            } => self.wait(target.as_deref(), text.as_deref(), timeout_ms),
            BrowserAction::Eval { expression } => self.eval(&expression),
            BrowserAction::Console { clear } => self.console(clear.unwrap_or(false)),
            BrowserAction::Network { failed_only, clear } => {
                self.network(failed_only.unwrap_or(false), clear.unwrap_or(false))
            }
            BrowserAction::Tabs { target } => self.tabs(target.as_deref()),
            BrowserAction::Screenshot { full_page } => self.screenshot(full_page.unwrap_or(false)),
            BrowserAction::Close => self.close(),
        }
    }

    /// Navigates to an `http://` or `https://` URL, lazily launching Chrome if needed.
    pub fn open(&mut self, url: &str, visible: Option<bool>) -> Result<BrowserResult, String> {
        let validated_url = validate_navigation_url(url)?;
        let requested_visible = visible.unwrap_or(self.visible);
        if self.browser.is_some() && requested_visible != self.visible {
            let _ = self.close();
        }
        self.visible = requested_visible;
        self.ensure_launched()?;
        if self.visible {
            let _ = self.cdp_mut()?.send("Page.bringToFront", json!({}));
        }

        self.refs.clear();
        let prev_loads = {
            let cdp = self.cdp_mut()?;
            cdp.clear_console();
            cdp.load_event_count()
        };

        let nav_res = self
            .cdp_mut()?
            .send("Page.navigate", json!({ "url": validated_url }))?;
        if let Some(err_text) = nav_res
            .get("errorText")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Err(format!("navigation to {validated_url} failed: {err_text}"));
        }

        let load_timeout = self.load_timeout;
        self.cdp_mut()?.wait_for_load(prev_loads, load_timeout)?;
        if !self.settle_delay.is_zero() {
            thread::sleep(self.settle_delay);
            self.cdp_mut()?.drain_events(Duration::from_millis(20))?;
        }
        evaluate_working_overlay(self.cdp_mut()?)?;

        let (title, final_url) = self.fetch_page_meta()?;
        self.current_title = Some(title.clone());
        self.current_url = Some(final_url.clone());

        let snap_tree = self
            .cdp_mut()?
            .send("Accessibility.getFullAXTree", json!({}))?;
        let snap = parse_ax_tree(&snap_tree)?;
        self.refs = snap.refs;

        let text = format!(
            "Page: {}\nURL: {}\n\n{}",
            if title.is_empty() {
                "(untitled)"
            } else {
                &title
            },
            final_url,
            snap.text
        );

        Ok(BrowserResult {
            text,
            url: Some(final_url),
            title: Some(title),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Captures the current page's compact accessibility tree and refreshes `[eN]` element refs.
    pub fn snapshot(&mut self) -> Result<BrowserResult, String> {
        let snap_tree = self
            .cdp_mut()?
            .send("Accessibility.getFullAXTree", json!({}))?;
        let snap = parse_ax_tree(&snap_tree)?;
        self.refs = snap.refs;

        let (title, url) = self.fetch_page_meta()?;
        self.current_url = Some(url.clone());
        self.current_title = Some(title.clone());

        let mut header = String::new();
        if !title.is_empty() {
            header.push_str(&format!("Page: {title}\n"));
        }
        header.push_str(&format!("URL: {url}\n"));
        let text = format!("{header}\n{}", snap.text);

        Ok(BrowserResult {
            text,
            url: Some(url),
            title: (!title.is_empty()).then_some(title),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Clicks an element identified by accessibility ref (`e1` / `[e1]`) or CSS selector.
    pub fn click(&mut self, target: &str) -> Result<BrowserResult, String> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err("click target must not be empty".to_string());
        }

        let (x, y) = self.resolve_target_center(trimmed)?;

        let visible = self.visible;
        let cdp = self.cdp_mut()?;
        if visible {
            update_overlay_cursor(cdp, x, y, true, &format!("blyte · clicking {trimmed}"));
            thread::sleep(Duration::from_millis(180));
        }
        cdp.send(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseMoved",
                "x": x,
                "y": y,
                "button": "none",
                "buttons": 0,
            }),
        )?;
        cdp.send(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mousePressed",
                "x": x,
                "y": y,
                "button": "left",
                "buttons": 1,
                "clickCount": 1,
            }),
        )?;
        cdp.send(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseReleased",
                "x": x,
                "y": y,
                "button": "left",
                "buttons": 0,
                "clickCount": 1,
            }),
        )?;

        Ok(BrowserResult {
            text: format!("Clicked {trimmed} at ({x:.1}, {y:.1})"),
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Moves the mouse cursor to the center of an element identified by accessibility ref (`e1` / `[e1]`) or CSS selector.
    pub fn hover(&mut self, target: &str) -> Result<BrowserResult, String> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err("hover target must not be empty".to_string());
        }

        let (x, y) = self.resolve_target_center(trimmed)?;

        let visible = self.visible;
        let cdp = self.cdp_mut()?;
        if visible {
            update_overlay_cursor(cdp, x, y, false, &format!("blyte · hovering {trimmed}"));
            thread::sleep(Duration::from_millis(180));
        }
        cdp.send(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseMoved",
                "x": x,
                "y": y,
                "button": "none",
                "buttons": 0,
            }),
        )?;

        Ok(BrowserResult {
            text: format!("Hovered {trimmed} at ({x:.1}, {y:.1})"),
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Chooses an `<option>` on a `<select>` element identified by accessibility ref or CSS selector.
    pub fn select(&mut self, target: &str, value: &str) -> Result<BrowserResult, String> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err("select target must not be empty".to_string());
        }

        if self.visible {
            let cdp = self.cdp_mut()?;
            update_overlay_status(cdp, &format!("blyte · selecting on {trimmed}"));
        }

        let res = if let Some(ref_id) = normalize_ref(trimmed) {
            let backend_node_id = *self.refs.get(&ref_id).ok_or_else(|| {
                format!("unknown element ref `{ref_id}`; take a fresh snapshot first")
            })?;
            self.select_backend_node(backend_node_id, value)?
        } else {
            self.select_css_selector(trimmed, value)?
        };

        let (label, selected_val) = parse_select_eval_result(&res, trimmed, value)?;
        Ok(BrowserResult {
            text: format!("Selected '{label}' (value='{selected_val}') on {trimmed}"),
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Sets local files on an `<input type="file">` element via CDP `DOM.setFileInputFiles`.
    pub fn upload(&mut self, target: &str, files: &[String]) -> Result<BrowserResult, String> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err("upload target must not be empty".to_string());
        }
        if files.is_empty() {
            return Err("upload requires at least one file path".to_string());
        }

        let mut canonical_files = Vec::with_capacity(files.len());
        for raw in files {
            canonical_files.push(validate_upload_path(raw)?);
        }

        let visible = self.visible;
        if let Some(ref_id) = normalize_ref(trimmed) {
            let backend_node_id = *self.refs.get(&ref_id).ok_or_else(|| {
                format!("unknown element ref `{ref_id}`; take a fresh snapshot first")
            })?;
            let cdp = self.cdp_mut()?;
            if visible {
                update_overlay_status(cdp, &format!("blyte · uploading to {trimmed}"));
            }
            cdp.send(
                "DOM.setFileInputFiles",
                json!({
                    "backendNodeId": backend_node_id,
                    "files": canonical_files,
                }),
            )?;
        } else {
            let cdp = self.cdp_mut()?;
            if visible {
                update_overlay_status(cdp, &format!("blyte · uploading to {trimmed}"));
            }
            let doc_res = cdp.send("DOM.getDocument", json!({ "depth": 0 }))?;
            let root_node_id = doc_res
                .get("root")
                .and_then(|r| r.get("nodeId"))
                .and_then(|v| v.as_i64())
                .ok_or_else(|| {
                    "DOM.getDocument response is missing integer `root.nodeId`".to_string()
                })?;
            let qs_res = cdp.send(
                "DOM.querySelector",
                json!({
                    "nodeId": root_node_id,
                    "selector": trimmed,
                }),
            )?;
            let node_id = qs_res
                .get("nodeId")
                .and_then(|v| v.as_i64())
                .ok_or_else(|| {
                    format!("DOM.querySelector for `{trimmed}` is missing integer `nodeId`")
                })?;
            if node_id <= 0 {
                return Err(format!("no element matched CSS selector `{trimmed}`"));
            }
            cdp.send(
                "DOM.setFileInputFiles",
                json!({
                    "nodeId": node_id,
                    "files": canonical_files,
                }),
            )?;
        }

        Ok(BrowserResult {
            text: format!("Uploaded {} file(s) to {trimmed}", canonical_files.len()),
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Focuses an element by ref or CSS selector, optionally clears it, inserts `text`, and optionally presses Enter.
    pub fn type_text(
        &mut self,
        target: &str,
        text: &str,
        clear: bool,
        submit: bool,
    ) -> Result<BrowserResult, String> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err("type_text target must not be empty".to_string());
        }

        if let Some(ref_id) = normalize_ref(trimmed) {
            let backend_node_id = *self.refs.get(&ref_id).ok_or_else(|| {
                format!("unknown element ref `{ref_id}`; take a fresh snapshot first")
            })?;
            self.focus_backend_node(backend_node_id, clear)?;
        } else {
            self.focus_css_selector(trimmed, clear)?;
        }

        self.cdp_mut()?
            .send("Input.insertText", json!({ "text": text }))?;

        if submit {
            self.dispatch_key("Enter")?;
        }

        let suffix = if submit { " and pressed Enter" } else { "" };
        Ok(BrowserResult {
            text: format!(
                "Typed {} chars into {trimmed}{suffix}",
                text.chars().count()
            ),
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Dispatches a keyboard press (`keyDown` + `keyUp`) for keys such as `Enter`, `Escape`, `Tab`, `Backspace`, or arrows.
    pub fn press(&mut self, key: &str) -> Result<BrowserResult, String> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return Err("press key must not be empty".to_string());
        }
        self.dispatch_key(trimmed)?;
        Ok(BrowserResult {
            text: format!("Pressed {trimmed}"),
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Scrolls the viewport `up`, `down`, `top`, or `bottom`.
    pub fn scroll(
        &mut self,
        direction: ScrollDirection,
        amount: Option<i32>,
    ) -> Result<BrowserResult, String> {
        let px = amount.unwrap_or(DEFAULT_SCROLL_AMOUNT).max(1);
        let expression = match direction {
            ScrollDirection::Up => format!(
                "(() => {{ window.scrollBy(0, -{px}); return {{ x: window.scrollX, y: window.scrollY }}; }})()"
            ),
            ScrollDirection::Down => format!(
                "(() => {{ window.scrollBy(0, {px}); return {{ x: window.scrollX, y: window.scrollY }}; }})()"
            ),
            ScrollDirection::Top => {
                "(() => { window.scrollTo(0, 0); return { x: window.scrollX, y: window.scrollY }; })()"
                    .to_string()
            }
            ScrollDirection::Bottom => {
                "(() => { window.scrollTo(0, document.documentElement.scrollHeight); return { x: window.scrollX, y: window.scrollY }; })()"
                    .to_string()
            }
        };

        let visible = self.visible;
        let cdp = self.cdp_mut()?;
        if visible {
            update_overlay_status(
                cdp,
                &format!("blyte · scrolling {direction:?}").to_ascii_lowercase(),
            );
        }
        let eval_res = cdp.send(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "awaitPromise": true,
                "returnByValue": true,
            }),
        )?;
        let pos = eval_res
            .get("result")
            .and_then(|r| r.get("value"))
            .map(|v| v.to_string())
            .ok_or_else(|| "Runtime.evaluate for scroll is missing `result.value`".to_string())?;

        Ok(BrowserResult {
            text: format!("Scrolled {direction:?} (position: {pos})"),
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Polls the active page until the CSS `target` selector and/or visible `text` substring match or `timeout_ms` elapses.
    pub fn wait(
        &mut self,
        target: Option<&str>,
        text: Option<&str>,
        timeout_ms: Option<u64>,
    ) -> Result<BrowserResult, String> {
        let selector = target.map(str::trim).filter(|s| !s.is_empty());
        let text_needle = text.filter(|s| !s.trim().is_empty());
        if selector.is_none() && text_needle.is_none() {
            return Err(
                "wait requires at least one of `target` (CSS selector) or `text`".to_string(),
            );
        }

        let condition_desc = match (selector, text_needle) {
            (Some(sel), Some(txt)) => format!("selector `{sel}` and text \"{txt}\""),
            (Some(sel), None) => format!("selector `{sel}`"),
            (None, Some(txt)) => format!("text \"{txt}\""),
            (None, None) => unreachable!(),
        };

        let expr = build_wait_expression(selector, text_needle)?;
        let clamped_timeout_ms = timeout_ms
            .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
            .clamp(MIN_WAIT_TIMEOUT_MS, MAX_WAIT_TIMEOUT_MS);
        let timeout = Duration::from_millis(clamped_timeout_ms);
        let poll_interval = Duration::from_millis(WAIT_POLL_INTERVAL_MS);

        let visible = self.visible;
        {
            let cdp = self.cdp_mut()?;
            if visible {
                update_overlay_status(cdp, &format!("blyte · waiting for {condition_desc}"));
            }
        }

        let start = Instant::now();
        let deadline = start + timeout;
        loop {
            let now = Instant::now();
            let remaining = deadline.saturating_duration_since(now);
            let cmd_timeout = remaining
                .max(Duration::from_millis(250))
                .min(crate::browser::cdp::DEFAULT_COMMAND_TIMEOUT);
            let res = match self.cdp_mut()?.send_with_timeout(
                "Runtime.evaluate",
                json!({
                    "expression": expr,
                    "returnByValue": true,
                }),
                cmd_timeout,
            ) {
                Ok(res) => res,
                Err(err) if Instant::now() >= deadline && err.contains("timed out") => {
                    return Err(format!(
                        "timed out after {clamped_timeout_ms}ms waiting for {condition_desc}"
                    ));
                }
                Err(err) => return Err(err),
            };
            if let Some(exc) = res.get("exceptionDetails") {
                let msg = exc
                    .get("exception")
                    .and_then(|e| e.get("description").and_then(|v| v.as_str()))
                    .or_else(|| exc.get("text").and_then(|v| v.as_str()))
                    .unwrap_or("unknown evaluation error");
                return Err(format!(
                    "wait evaluation failed for {condition_desc}: {msg}"
                ));
            }
            let matched = res
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.as_bool())
                .ok_or_else(|| {
                    format!(
                        "Runtime.evaluate for wait on {condition_desc} is missing boolean `result.value`"
                    )
                })?;
            if matched {
                let elapsed_ms = start.elapsed().as_millis();
                let (title, url) = match self.fetch_page_meta() {
                    Ok((t, u)) => {
                        self.current_title = Some(t.clone());
                        self.current_url = Some(u.clone());
                        (Some(t), Some(u))
                    }
                    Err(_) => (self.current_title.clone(), self.current_url.clone()),
                };
                let mut text_out = format!("Matched {condition_desc} after {elapsed_ms}ms");
                if let Some(ref t) = title {
                    if !t.is_empty() {
                        text_out.push_str(&format!("\nPage: {t}"));
                    }
                }
                if let Some(ref u) = url {
                    if !u.is_empty() {
                        text_out.push_str(&format!("\nURL: {u}"));
                    }
                }
                return Ok(BrowserResult {
                    text: text_out,
                    url,
                    title,
                    screenshot: None,
                    console: None,
                    network: None,
                    tabs: None,
                });
            }

            let after_poll = Instant::now();
            if after_poll >= deadline {
                return Err(format!(
                    "timed out after {clamped_timeout_ms}ms waiting for {condition_desc}"
                ));
            }
            let sleep_for = poll_interval.min(deadline.saturating_duration_since(after_poll));
            thread::sleep(sleep_for);
        }
    }

    /// Evaluates a JavaScript expression via `Runtime.evaluate` and returns bounded output.
    pub fn eval(&mut self, expression: &str) -> Result<BrowserResult, String> {
        if expression.trim().is_empty() {
            return Err("eval expression must not be empty".to_string());
        }
        let res = self.cdp_mut()?.send(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "awaitPromise": true,
                "returnByValue": true,
            }),
        )?;
        if let Some(exc) = res.get("exceptionDetails") {
            let msg = exc
                .get("exception")
                .and_then(|e| e.get("description").and_then(|v| v.as_str()))
                .or_else(|| exc.get("text").and_then(|v| v.as_str()))
                .ok_or_else(|| {
                    "Runtime.evaluate exceptionDetails is missing both `exception.description` and `text`"
                        .to_string()
                })?;
            return Err(format!("JavaScript evaluation failed: {msg}"));
        }

        let formatted = format_eval_result(res.get("result"))?;
        let (capped, truncated) = truncate_utf8(&formatted, DEFAULT_MAX_EVAL_BYTES);
        let text = if truncated {
            format!("{capped}\n... [truncated at {DEFAULT_MAX_EVAL_BYTES} bytes]")
        } else {
            capped.to_string()
        };

        Ok(BrowserResult {
            text,
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Returns captured console messages and uncaught page exceptions (capped at 100 entries).
    pub fn console(&mut self, clear: bool) -> Result<BrowserResult, String> {
        let cdp = self.cdp_mut()?;
        cdp.drain_events(Duration::from_millis(20))?;
        let entries = cdp.console_entries(clear);

        let text = if entries.is_empty() {
            "No console messages or page exceptions captured.".to_string()
        } else {
            let mut lines = Vec::with_capacity(entries.len() + 1);
            lines.push(format!("Console entries ({}):", entries.len()));
            for entry in &entries {
                let loc = match (&entry.source, entry.line) {
                    (Some(src), Some(line)) => format!(" ({src}:{line})"),
                    (Some(src), None) => format!(" ({src})"),
                    _ => String::new(),
                };
                lines.push(format!("[{}] {}{}", entry.level, entry.text, loc));
            }
            lines.join("\n")
        };

        Ok(BrowserResult {
            text,
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: None,
            console: Some(entries),
            network: None,
            tabs: None,
        })
    }

    /// Returns recent completed or failed HTTP network requests (capped at 100 entries) with secret redaction.
    pub fn network(&mut self, failed_only: bool, clear: bool) -> Result<BrowserResult, String> {
        let cdp = self.cdp_mut()?;
        cdp.drain_events(Duration::from_millis(20))?;
        let mut entries = cdp.network_entries(failed_only, clear);

        let redactor = blyte_agent::redact::Redactor::from_pairs(Vec::new());
        for entry in &mut entries {
            entry.url = redactor.apply(&entry.url);
            if let Some(ref mut status_text) = entry.status_text {
                *status_text = redactor.apply(status_text);
            }
            if let Some(ref mut error_text) = entry.error_text {
                *error_text = redactor.apply(error_text);
            }
        }

        let text = if entries.is_empty() {
            if failed_only {
                "No failed network requests captured.".to_string()
            } else {
                "No network requests captured.".to_string()
            }
        } else {
            let mut lines = Vec::with_capacity(entries.len() + 1);
            lines.push(if failed_only {
                format!("Failed network requests ({}):", entries.len())
            } else {
                format!("Network requests ({}):", entries.len())
            });
            for entry in &entries {
                let kind = entry
                    .resource_type
                    .as_deref()
                    .map(|rt| format!(" ({rt})"))
                    .unwrap_or_default();
                if let Some(ref err) = entry.error_text {
                    lines.push(format!(
                        "[FAILED] {} {}{} — {}",
                        entry.method, entry.url, kind, err
                    ));
                } else if let Some(status) = entry.status {
                    let status_suffix = entry
                        .status_text
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(|s| format!(" {s}"))
                        .unwrap_or_default();
                    lines.push(format!(
                        "[{}{}] {} {}{}",
                        status, status_suffix, entry.method, entry.url, kind
                    ));
                } else {
                    lines.push(format!("[?] {} {}{}", entry.method, entry.url, kind));
                }
            }
            lines.join("\n")
        };

        Ok(BrowserResult {
            text,
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: None,
            console: None,
            network: Some(entries),
            tabs: None,
        })
    }

    /// Lists open Chrome `page` targets when `target` is `None`, or switches to the matching tab.
    pub fn tabs(&mut self, target: Option<&str>) -> Result<BrowserResult, String> {
        let port = self
            .devtools_port
            .or_else(|| self.browser.as_ref().map(LaunchedBrowser::devtools_port))
            .ok_or_else(|| {
                "no active browser page; call open with an http(s) URL first".to_string()
            })?;
        let page_targets = list_page_targets(port, Duration::from_secs(2))?;
        let redactor = blyte_agent::redact::Redactor::from_pairs(Vec::new());

        let Some(raw_target) = target else {
            let mut tabs = Vec::with_capacity(page_targets.len());
            for (index, pt) in page_targets.into_iter().enumerate() {
                let active = is_active_page_target(
                    &pt,
                    self.active_ws_url.as_deref(),
                    self.active_target_id.as_deref(),
                );
                let safe_url = redactor.apply(&pt.url);
                tabs.push(BrowserTab {
                    index,
                    id: pt.id,
                    title: pt.title,
                    url: safe_url,
                    active,
                });
            }

            let text = if tabs.is_empty() {
                "No open browser tabs.".to_string()
            } else {
                let mut lines = Vec::with_capacity(tabs.len() + 1);
                lines.push(format!("Open tabs ({}):", tabs.len()));
                for tab in &tabs {
                    let display_title = if tab.title.is_empty() {
                        "(untitled)"
                    } else {
                        &tab.title
                    };
                    let active_marker = if tab.active { " (active)" } else { "" };
                    let id_marker = if tab.id.is_empty() {
                        String::new()
                    } else {
                        format!(" (id: {})", tab.id)
                    };
                    lines.push(format!(
                        "[{}] {} — {}{}{}",
                        tab.index, display_title, tab.url, id_marker, active_marker
                    ));
                }
                lines.join("\n")
            };

            return Ok(BrowserResult {
                text,
                url: self.current_url.clone(),
                title: self.current_title.clone(),
                screenshot: None,
                console: None,
                network: None,
                tabs: Some(tabs),
            });
        };

        let trimmed = raw_target.trim();
        if trimmed.is_empty() {
            return Err("tab target must not be empty".to_string());
        }
        let chosen_idx = resolve_page_target_index(&page_targets, trimmed).ok_or_else(|| {
            format!(
                "no open tab matched `{trimmed}` ({} open tab(s))",
                page_targets.len()
            )
        })?;
        let chosen = &page_targets[chosen_idx];
        let ws_url = chosen.ws_url.as_deref().ok_or_else(|| {
            format!(
                "open tab [{chosen_idx}] (`{}`) has no webSocketDebuggerUrl",
                chosen.id
            )
        })?;

        let mut new_cdp = CdpClient::connect(ws_url)?;
        enable_cdp_domains(&mut new_cdp)?;
        if self.visible {
            let _ = new_cdp.send("Page.bringToFront", json!({}));
        }

        if let Some(mut old_cdp) = self.cdp.replace(new_cdp) {
            old_cdp.close();
        }
        self.refs.clear();
        self.active_ws_url = Some(ws_url.to_string());
        self.active_target_id = (!chosen.id.is_empty())
            .then(|| chosen.id.clone())
            .or_else(|| extract_target_id_from_ws_url(ws_url));

        let (title, raw_url) = match self.fetch_page_meta() {
            Ok(meta) => meta,
            Err(_) if !chosen.url.is_empty() => (chosen.title.clone(), chosen.url.clone()),
            Err(err) => return Err(err),
        };
        let safe_url = redactor.apply(&raw_url);
        self.current_title = Some(title.clone());
        self.current_url = Some(safe_url.clone());

        let display_title = if title.is_empty() {
            "(untitled)"
        } else {
            &title
        };
        let text = format!("Switched to tab [{chosen_idx}]: {display_title}\nURL: {safe_url}");

        Ok(BrowserResult {
            text,
            url: Some(safe_url),
            title: Some(title),
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Captures a PNG screenshot of the viewport or full scrollable page.
    pub fn screenshot(&mut self, full_page: bool) -> Result<BrowserResult, String> {
        let cdp = self.cdp_mut()?;
        let _ = cdp.send(
            "Runtime.evaluate",
            json!({
                "expression": HIDE_WORKING_OVERLAY_SCRIPT,
                "returnByValue": true,
            }),
        );
        let capture_res = cdp.send(
            "Page.captureScreenshot",
            json!({
                "format": "png",
                "captureBeyondViewport": full_page,
            }),
        );
        let _ = cdp.send(
            "Runtime.evaluate",
            json!({
                "expression": SHOW_WORKING_OVERLAY_SCRIPT,
                "returnByValue": true,
            }),
        );
        let res = capture_res?;
        let base64_data = res
            .get("data")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Page.captureScreenshot returned no image data".to_string())?
            .to_string();
        let bytes = base64_decode(&base64_data)?;
        let (width, height) = parse_png_dimensions(&bytes)
            .map(|(w, h)| (Some(w), Some(h)))
            .unwrap_or((None, None));

        let dims = match (width, height) {
            (Some(w), Some(h)) => format!("{w}x{h}, "),
            _ => String::new(),
        };
        let scope = if full_page { "full-page" } else { "viewport" };
        let summary = format!(
            "Captured {scope} PNG screenshot ({dims}{} bytes)",
            bytes.len()
        );

        Ok(BrowserResult {
            text: summary,
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            screenshot: Some(BrowserScreenshot {
                mime_type: "image/png".to_string(),
                base64_data,
                bytes,
                width,
                height,
            }),
            console: None,
            network: None,
            tabs: None,
        })
    }

    /// Closes the CDP connection, terminates any launched Chrome process, and deletes its temp profile.
    pub fn close(&mut self) -> Result<BrowserResult, String> {
        if let Some(mut cdp) = self.cdp.take() {
            cdp.close();
        }
        if let Some(mut browser) = self.browser.take() {
            browser.close();
        }
        self.devtools_port = None;
        self.active_ws_url = None;
        self.active_target_id = None;
        self.refs.clear();
        self.current_url = None;
        self.current_title = None;
        Ok(BrowserResult {
            text: "Browser session closed.".to_string(),
            url: None,
            title: None,
            screenshot: None,
            console: None,
            network: None,
            tabs: None,
        })
    }

    fn ensure_launched(&mut self) -> Result<(), String> {
        if self.cdp.is_some() {
            return Ok(());
        }
        let config = LaunchConfig {
            visible: self.visible,
            ..LaunchConfig::default()
        };
        let browser = LaunchedBrowser::launch(&config)?;
        let ws_url = browser.page_ws_url().to_string();
        let devtools_port = browser.devtools_port();
        let mut cdp = CdpClient::connect(&ws_url)?;
        enable_cdp_domains(&mut cdp)?;
        self.devtools_port = Some(devtools_port);
        self.active_target_id = extract_target_id_from_ws_url(&ws_url);
        self.active_ws_url = Some(ws_url);
        self.browser = Some(browser);
        self.cdp = Some(cdp);
        Ok(())
    }

    fn cdp_mut(&mut self) -> Result<&mut CdpClient, String> {
        self.cdp.as_mut().ok_or_else(|| {
            "no active browser page; call open with an http(s) URL first".to_string()
        })
    }

    fn fetch_page_meta(&mut self) -> Result<(String, String), String> {
        let res = self.cdp_mut()?.send(
            "Runtime.evaluate",
            json!({
                "expression": "({ title: document.title || '', url: location.href || '' })",
                "returnByValue": true,
            }),
        )?;
        let val = res
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| {
                "Runtime.evaluate for page metadata is missing `result.value`".to_string()
            })?;
        let title = val
            .get("title")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Runtime.evaluate page metadata is missing string `title`".to_string())?
            .to_string();
        let url = val
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "Runtime.evaluate page metadata is missing non-empty string `url`".to_string()
            })?
            .to_string();
        Ok((title, url))
    }

    fn resolve_target_center(&mut self, trimmed: &str) -> Result<(f64, f64), String> {
        if let Some(ref_id) = normalize_ref(trimmed) {
            let backend_node_id = *self.refs.get(&ref_id).ok_or_else(|| {
                format!("unknown element ref `{ref_id}`; take a fresh snapshot first")
            })?;
            self.center_for_backend_node(backend_node_id)
        } else {
            self.center_for_css_selector(trimmed)
        }
    }

    fn select_backend_node(&mut self, backend_node_id: i64, needle: &str) -> Result<Value, String> {
        let cdp = self.cdp_mut()?;
        let _ = cdp.send(
            "DOM.scrollIntoViewIfNeeded",
            json!({ "backendNodeId": backend_node_id }),
        );
        let resolved = cdp.send(
            "DOM.resolveNode",
            json!({ "backendNodeId": backend_node_id }),
        )?;
        let object_id = resolved
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                format!("failed to resolve DOM object for backendNodeId {backend_node_id}")
            })?;
        let func = "function(needle) { const el = this; if (!el) return { ok: false, error: 'not_found' }; if (String(el.tagName || '').toUpperCase() !== 'SELECT') return { ok: false, error: 'not_select', tag: String(el.tagName || '').toLowerCase() }; el.scrollIntoView({ block: 'center', inline: 'center' }); const opts = Array.from(el.options || []); let match = opts.find(o => o.value === needle); if (!match) { const lower = String(needle).trim().toLowerCase(); match = opts.find(o => String(o.textContent || '').trim().toLowerCase() === lower); } if (!match) { return { ok: false, error: 'no_match', available: opts.map(o => ({ label: String(o.textContent || '').trim(), value: String(o.value ?? '') })) }; } el.value = match.value; match.selected = true; el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true })); return { ok: true, label: String(match.textContent || '').trim(), value: String(match.value ?? '') }; }";
        cdp.send(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object_id,
                "functionDeclaration": func,
                "arguments": [{ "value": needle }],
                "returnByValue": true,
            }),
        )
    }

    fn select_css_selector(&mut self, selector: &str, needle: &str) -> Result<Value, String> {
        let escaped_sel = serde_json::to_string(selector)
            .map_err(|e| format!("failed to serialize selector: {e}"))?;
        let escaped_needle = serde_json::to_string(needle)
            .map_err(|e| format!("failed to serialize select value: {e}"))?;
        let expr = format!(
            "(() => {{ const el = document.querySelector({escaped_sel}); if (!el) return {{ ok: false, error: 'not_found' }}; if (String(el.tagName || '').toUpperCase() !== 'SELECT') return {{ ok: false, error: 'not_select', tag: String(el.tagName || '').toLowerCase() }}; el.scrollIntoView({{ block: 'center', inline: 'center' }}); const needle = {escaped_needle}; const opts = Array.from(el.options || []); let match = opts.find(o => o.value === needle); if (!match) {{ const lower = String(needle).trim().toLowerCase(); match = opts.find(o => String(o.textContent || '').trim().toLowerCase() === lower); }} if (!match) {{ return {{ ok: false, error: 'no_match', available: opts.map(o => ({{ label: String(o.textContent || '').trim(), value: String(o.value ?? '') }})) }}; }} el.value = match.value; match.selected = true; el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); return {{ ok: true, label: String(match.textContent || '').trim(), value: String(match.value ?? '') }}; }})()"
        );
        self.cdp_mut()?.send(
            "Runtime.evaluate",
            json!({
                "expression": expr,
                "returnByValue": true,
            }),
        )
    }

    fn center_for_backend_node(&mut self, backend_node_id: i64) -> Result<(f64, f64), String> {
        let cdp = self.cdp_mut()?;
        let _ = cdp.send(
            "DOM.scrollIntoViewIfNeeded",
            json!({ "backendNodeId": backend_node_id }),
        );
        if let Ok(box_res) = cdp.send(
            "DOM.getBoxModel",
            json!({ "backendNodeId": backend_node_id }),
        ) {
            if let Some(center) = quad_center_from_box_model(&box_res) {
                return Ok(center);
            }
        }
        let resolved = cdp.send(
            "DOM.resolveNode",
            json!({ "backendNodeId": backend_node_id }),
        )?;
        let object_id = resolved
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                format!("failed to resolve DOM object for backendNodeId {backend_node_id}")
            })?;
        let rect_res = cdp.send(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object_id,
                "functionDeclaration": "function() { this.scrollIntoView({ block: 'center', inline: 'center' }); const r = this.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; }",
                "returnByValue": true,
            }),
        )?;
        extract_point_from_eval(&rect_res).ok_or_else(|| {
            format!("could not determine click coordinates for node {backend_node_id}")
        })
    }

    fn center_for_css_selector(&mut self, selector: &str) -> Result<(f64, f64), String> {
        let escaped = serde_json::to_string(selector)
            .map_err(|e| format!("failed to serialize selector: {e}"))?;
        let expr = format!(
            "(() => {{ const el = document.querySelector({escaped}); if (!el) return null; el.scrollIntoView({{ block: 'center', inline: 'center' }}); const r = el.getBoundingClientRect(); return {{ x: r.left + r.width / 2, y: r.top + r.height / 2 }}; }})()"
        );
        let res = self.cdp_mut()?.send(
            "Runtime.evaluate",
            json!({
                "expression": expr,
                "returnByValue": true,
            }),
        )?;
        extract_point_from_eval(&res)
            .ok_or_else(|| format!("no element matched CSS selector `{selector}`"))
    }

    fn focus_backend_node(&mut self, backend_node_id: i64, clear: bool) -> Result<(), String> {
        let cdp = self.cdp_mut()?;
        let _ = cdp.send(
            "DOM.scrollIntoViewIfNeeded",
            json!({ "backendNodeId": backend_node_id }),
        );
        let resolved = cdp.send(
            "DOM.resolveNode",
            json!({ "backendNodeId": backend_node_id }),
        )?;
        let object_id = resolved
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                format!("failed to resolve DOM object for backendNodeId {backend_node_id}")
            })?;
        let func = if clear {
            "function() { this.focus(); if ('value' in this) { this.value = ''; this.dispatchEvent(new Event('input', { bubbles: true })); } else if (this.isContentEditable) { this.textContent = ''; } return true; }"
        } else {
            "function() { this.focus(); return true; }"
        };
        cdp.send(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object_id,
                "functionDeclaration": func,
                "returnByValue": true,
            }),
        )?;
        Ok(())
    }

    fn focus_css_selector(&mut self, selector: &str, clear: bool) -> Result<(), String> {
        let escaped = serde_json::to_string(selector)
            .map_err(|e| format!("failed to serialize selector: {e}"))?;
        let clear_stmt = if clear {
            "if ('value' in el) { el.value = ''; el.dispatchEvent(new Event('input', { bubbles: true })); } else if (el.isContentEditable) { el.textContent = ''; }"
        } else {
            ""
        };
        let expr = format!(
            "(() => {{ const el = document.querySelector({escaped}); if (!el) return false; el.scrollIntoView({{ block: 'center', inline: 'center' }}); el.focus(); {clear_stmt} return true; }})()"
        );
        let res = self.cdp_mut()?.send(
            "Runtime.evaluate",
            json!({
                "expression": expr,
                "returnByValue": true,
            }),
        )?;
        let found = res
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(|v| v.as_bool())
            .ok_or_else(|| {
                format!(
                    "Runtime.evaluate while focusing CSS selector `{selector}` is missing boolean `result.value`"
                )
            })?;
        if !found {
            return Err(format!("no element matched CSS selector `{selector}`"));
        }
        Ok(())
    }

    fn dispatch_key(&mut self, key: &str) -> Result<(), String> {
        let spec = resolve_key_spec(key);
        let cdp = self.cdp_mut()?;
        let mut down = json!({
            "type": "keyDown",
            "key": spec.key,
            "code": spec.code,
            "windowsVirtualKeyCode": spec.key_code,
            "nativeVirtualKeyCode": spec.key_code,
        });
        if let Some(ref text) = spec.text {
            down["text"] = Value::String(text.clone());
            down["unmodifiedText"] = Value::String(text.clone());
        }
        cdp.send("Input.dispatchKeyEvent", down)?;
        cdp.send(
            "Input.dispatchKeyEvent",
            json!({
                "type": "keyUp",
                "key": spec.key,
                "code": spec.code,
                "windowsVirtualKeyCode": spec.key_code,
                "nativeVirtualKeyCode": spec.key_code,
            }),
        )?;
        Ok(())
    }
}

impl Drop for BrowserSession {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Validates that `raw` is a well-formed `http://` or `https://` URL and rejects unsafe schemes.
pub fn validate_navigation_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL must not be empty".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("URL contains invalid whitespace or control characters".to_string());
    }
    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return Err(format!(
            "only http:// and https:// URLs are allowed (rejected: {trimmed})"
        ));
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!(
            "only http:// and https:// URLs are allowed (rejected scheme: {scheme}://)"
        ));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(v6_rest) = host_port.strip_prefix('[') {
        let Some((v6_host, _)) = v6_rest.split_once(']') else {
            return Err("URL contains an unclosed IPv6 host bracket".to_string());
        };
        v6_host
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Err("URL is missing a host".to_string());
    }
    Ok(trimmed.to_string())
}

/// Decodes standard RFC 4648 base64 (ignoring ASCII whitespace) into raw bytes.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let filtered: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !filtered.len().is_multiple_of(4) {
        return Err("invalid base64 length".to_string());
    }
    let mut out = Vec::with_capacity((filtered.len() / 4) * 3);
    for chunk in filtered.as_chunks::<4>().0 {
        let a = decode_b64_digit(chunk[0])?;
        let b = decode_b64_digit(chunk[1])?;
        out.push((a << 2) | (b >> 4));

        if chunk[2] != b'=' {
            let c = decode_b64_digit(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = decode_b64_digit(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return Err("invalid base64 padding".to_string());
        }
    }
    Ok(out)
}

/// Parses `(width, height)` from a PNG IHDR chunk when present.
pub fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[0..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

fn parse_select_eval_result(
    res: &Value,
    target: &str,
    needle: &str,
) -> Result<(String, String), String> {
    if let Some(exc) = res.get("exceptionDetails") {
        let msg = exc
            .get("exception")
            .and_then(|e| e.get("description").and_then(|v| v.as_str()))
            .or_else(|| exc.get("text").and_then(|v| v.as_str()))
            .unwrap_or("unknown evaluation error");
        return Err(format!("select evaluation failed for `{target}`: {msg}"));
    }
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .ok_or_else(|| {
            format!("CDP response for select on `{target}` is missing `result.value`")
        })?;
    if val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        let label = val
            .get("label")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                format!(
                    "CDP response for select on `{target}` is missing string `result.value.label`"
                )
            })?
            .to_string();
        let value = val
            .get("value")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                format!(
                    "CDP response for select on `{target}` is missing string `result.value.value`"
                )
            })?
            .to_string();
        return Ok((label, value));
    }
    match val.get("error").and_then(|v| v.as_str()) {
        Some("not_found") => Err(format!("no element matched `{target}`")),
        Some("not_select") => {
            let tag = val
                .get("tag")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    format!(
                        "CDP response for select on `{target}` (`not_select`) is missing non-empty string `tag`"
                    )
                })?;
            Err(format!(
                "target `{target}` is a <{tag}> element, not a <select>"
            ))
        }
        Some("no_match") => {
            let available_arr = val
                .get("available")
                .and_then(|v| v.as_array())
                .ok_or_else(|| {
                    format!(
                        "CDP response for select on `{target}` (`no_match`) is missing array `available`"
                    )
                })?;
            let mut available = Vec::with_capacity(available_arr.len());
            for (idx, opt) in available_arr.iter().enumerate() {
                let label = opt
                    .get("label")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        format!(
                            "CDP response for select on `{target}` (`no_match`) is missing string `available[{idx}].label`"
                        )
                    })?;
                let value = opt
                    .get("value")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        format!(
                            "CDP response for select on `{target}` (`no_match`) is missing string `available[{idx}].value`"
                        )
                    })?;
                available.push(format!("'{label}' (value='{value}')"));
            }
            let listed = if available.is_empty() {
                "(none)".to_string()
            } else {
                available.join(", ")
            };
            Err(format!(
                "no option matching '{needle}' on `{target}`; available options: {listed}"
            ))
        }
        other => Err(format!(
            "select failed on `{target}` with unexpected result: {}",
            other.unwrap_or("missing error code")
        )),
    }
}

fn expand_tilde_path(raw: &str) -> Result<PathBuf, String> {
    if raw == "~" {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .ok_or_else(|| "cannot expand `~`: HOME environment variable is not set".to_string())?;
        return Ok(PathBuf::from(home));
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .ok_or_else(|| "cannot expand `~`: HOME environment variable is not set".to_string())?;
        return Ok(PathBuf::from(home).join(rest));
    }
    Ok(PathBuf::from(raw))
}

fn canonicalize_existing_prefix(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let mut normalized = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut probe = normalized.as_path();
    let mut tail = Vec::new();
    loop {
        if let Ok(mut resolved) = probe.canonicalize() {
            for part in tail.into_iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        let Some(name) = probe.file_name() else {
            return normalized;
        };
        tail.push(name.to_os_string());
        let Some(parent) = probe.parent() else {
            return normalized;
        };
        probe = parent;
    }
}

fn is_upload_path_protected(path: &Path) -> Result<bool, String> {
    match blyte_agent::sandbox::is_protected_read(path) {
        Ok(protected) => Ok(protected),
        Err(err) => {
            if let Ok(protected_paths) = blyte_agent::sandbox::protected_read_paths() {
                let candidate = canonicalize_existing_prefix(path);
                let dot_env = std::ffi::OsStr::new(".env");
                if path.file_name() == Some(dot_env)
                    || candidate.file_name() == Some(dot_env)
                    || protected_paths.iter().any(|p| candidate.starts_with(p))
                {
                    return Ok(true);
                }
            }
            Err(err)
        }
    }
}

fn validate_upload_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("upload file path must not be empty".to_string());
    }
    let expanded = expand_tilde_path(trimmed)?;
    if is_upload_path_protected(&expanded)? {
        return Err(format!(
            "refused to upload protected path `{trimmed}`: credential and secret files cannot be uploaded to a webpage"
        ));
    }
    let canonical = std::fs::canonicalize(&expanded).map_err(|e| {
        format!("upload file `{trimmed}` does not exist or cannot be accessed: {e}")
    })?;
    if is_upload_path_protected(&canonical)? {
        return Err(format!(
            "refused to upload protected path `{trimmed}`: credential and secret files cannot be uploaded to a webpage"
        ));
    }
    let meta = std::fs::metadata(&canonical)
        .map_err(|e| format!("failed to inspect upload file `{trimmed}`: {e}"))?;
    if !meta.is_file() {
        return Err(format!("upload path `{trimmed}` is not a regular file"));
    }
    canonical
        .to_str()
        .map(str::to_string)
        .ok_or_else(|| format!("upload file path `{trimmed}` is not valid UTF-8"))
}

fn build_wait_expression(
    selector: Option<&str>,
    text_needle: Option<&str>,
) -> Result<String, String> {
    match (selector, text_needle) {
        (Some(sel), Some(txt)) => {
            let escaped_sel = serde_json::to_string(sel)
                .map_err(|e| format!("failed to serialize wait selector: {e}"))?;
            let escaped_txt = serde_json::to_string(txt)
                .map_err(|e| format!("failed to serialize wait text: {e}"))?;
            Ok(format!(
                "(() => {{ if (!document.querySelector({escaped_sel})) return false; const t = document.body && typeof document.body.innerText === 'string' ? document.body.innerText : ''; return t.includes({escaped_txt}); }})()"
            ))
        }
        (Some(sel), None) => {
            let escaped_sel = serde_json::to_string(sel)
                .map_err(|e| format!("failed to serialize wait selector: {e}"))?;
            Ok(format!(
                "(() => Boolean(document.querySelector({escaped_sel})))()"
            ))
        }
        (None, Some(txt)) => {
            let escaped_txt = serde_json::to_string(txt)
                .map_err(|e| format!("failed to serialize wait text: {e}"))?;
            Ok(format!(
                "(() => {{ const t = document.body && typeof document.body.innerText === 'string' ? document.body.innerText : ''; return t.includes({escaped_txt}); }})()"
            ))
        }
        (None, None) => {
            Err("wait requires at least one of `target` (CSS selector) or `text`".to_string())
        }
    }
}

fn enable_cdp_domains(cdp: &mut CdpClient) -> Result<(), String> {
    cdp.send("Page.enable", json!({}))?;
    cdp.send("Runtime.enable", json!({}))?;
    cdp.send("DOM.enable", json!({}))?;
    cdp.send("Accessibility.enable", json!({}))?;
    cdp.send("Network.enable", json!({}))?;
    install_working_overlay(cdp)?;
    Ok(())
}

fn extract_target_id_from_ws_url(ws_url: &str) -> Option<String> {
    let (_, rest) = ws_url.split_once("/devtools/page/")?;
    let id = rest.split(['?', '#']).next()?.trim();
    (!id.is_empty()).then(|| id.to_string())
}

fn is_active_page_target(
    target: &PageTarget,
    active_ws_url: Option<&str>,
    active_target_id: Option<&str>,
) -> bool {
    if let (Some(target_ws), Some(active_ws)) = (target.ws_url.as_deref(), active_ws_url) {
        if target_ws == active_ws {
            return true;
        }
    }
    if let Some(active_id) = active_target_id {
        if !target.id.is_empty() && target.id == active_id {
            return true;
        }
    }
    false
}

fn resolve_page_target_index(targets: &[PageTarget], selector: &str) -> Option<usize> {
    if let Ok(idx) = selector.parse::<usize>() {
        if idx < targets.len() {
            return Some(idx);
        }
    }
    if let Some(idx) = targets.iter().position(|t| t.id == selector) {
        return Some(idx);
    }
    if let Some(idx) = targets
        .iter()
        .position(|t| !t.id.is_empty() && t.id.eq_ignore_ascii_case(selector))
    {
        return Some(idx);
    }
    let needle = selector.to_ascii_lowercase();
    targets.iter().position(|t| {
        t.url.to_ascii_lowercase().contains(&needle)
            || t.title.to_ascii_lowercase().contains(&needle)
    })
}

fn install_working_overlay(cdp: &mut CdpClient) -> Result<(), String> {
    cdp.send(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": WORKING_OVERLAY_SCRIPT }),
    )?;
    evaluate_working_overlay(cdp)?;
    Ok(())
}

fn evaluate_working_overlay(cdp: &mut CdpClient) -> Result<(), String> {
    cdp.send(
        "Runtime.evaluate",
        json!({
            "expression": WORKING_OVERLAY_SCRIPT,
            "returnByValue": true,
        }),
    )?;
    Ok(())
}

fn update_overlay_status(cdp: &mut CdpClient, status: &str) {
    if let Ok(encoded) = serde_json::to_string(status) {
        let expr = format!(
            "(() => {{ if (window.__blyteOverlay) window.__blyteOverlay.setStatus({encoded}); return true; }})()"
        );
        let _ = cdp.send(
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
        );
    }
}

fn update_overlay_cursor(cdp: &mut CdpClient, x: f64, y: f64, clicked: bool, status: &str) {
    if let Ok(encoded) = serde_json::to_string(status) {
        let expr = format!(
            "(() => {{ if (window.__blyteOverlay) {{ window.__blyteOverlay.setStatus({encoded}); window.__blyteOverlay.moveTo({x}, {y}, {clicked}); }} return true; }})()"
        );
        let _ = cdp.send(
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
        );
    }
}

fn quad_center_from_box_model(box_res: &Value) -> Option<(f64, f64)> {
    let quad = box_res
        .get("model")
        .and_then(|m| m.get("content").or_else(|| m.get("border")))
        .and_then(|q| q.as_array())?;
    if quad.len() < 8 {
        return None;
    }
    let xs = [
        quad[0].as_f64()?,
        quad[2].as_f64()?,
        quad[4].as_f64()?,
        quad[6].as_f64()?,
    ];
    let ys = [
        quad[1].as_f64()?,
        quad[3].as_f64()?,
        quad[5].as_f64()?,
        quad[7].as_f64()?,
    ];
    let cx = xs.iter().sum::<f64>() / 4.0;
    let cy = ys.iter().sum::<f64>() / 4.0;
    Some((cx, cy))
}

fn extract_point_from_eval(res: &Value) -> Option<(f64, f64)> {
    let val = res.get("result").and_then(|r| r.get("value"))?;
    let x = val.get("x").and_then(|v| v.as_f64())?;
    let y = val.get("y").and_then(|v| v.as_f64())?;
    Some((x, y))
}

fn serialize_eval_value<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string_pretty(value)
        .map_err(|e| format!("failed to serialize eval result value as JSON: {e}"))
}

fn format_eval_result(result: Option<&Value>) -> Result<String, String> {
    let res = result.ok_or_else(|| "Runtime.evaluate response is missing `result`".to_string())?;
    if let Some(val) = res.get("value") {
        return match val {
            Value::String(s) => Ok(s.clone()),
            other => serialize_eval_value(other),
        };
    }
    if let Some(desc) = res.get("description").and_then(|v| v.as_str()) {
        return Ok(desc.to_string());
    }
    if let Some(unser) = res.get("unserializableValue").and_then(|v| v.as_str()) {
        return Ok(unser.to_string());
    }
    res.get("type")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| "Runtime.evaluate RemoteObject is missing string `type`".to_string())
}

fn truncate_utf8(s: &str, max_bytes: usize) -> (&str, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], true)
}

fn decode_b64_digit(b: u8) -> Result<u8, String> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(format!("invalid base64 byte: 0x{b:02x}")),
    }
}

struct KeySpec {
    key: String,
    code: String,
    key_code: u32,
    text: Option<String>,
}

fn resolve_key_spec(raw: &str) -> KeySpec {
    match raw {
        "Enter" | "Return" => KeySpec {
            key: "Enter".to_string(),
            code: "Enter".to_string(),
            key_code: 13,
            text: Some("\r".to_string()),
        },
        "Escape" | "Esc" => KeySpec {
            key: "Escape".to_string(),
            code: "Escape".to_string(),
            key_code: 27,
            text: None,
        },
        "Tab" => KeySpec {
            key: "Tab".to_string(),
            code: "Tab".to_string(),
            key_code: 9,
            text: None,
        },
        "Backspace" => KeySpec {
            key: "Backspace".to_string(),
            code: "Backspace".to_string(),
            key_code: 8,
            text: None,
        },
        "Delete" => KeySpec {
            key: "Delete".to_string(),
            code: "Delete".to_string(),
            key_code: 46,
            text: None,
        },
        "ArrowDown" => KeySpec {
            key: "ArrowDown".to_string(),
            code: "ArrowDown".to_string(),
            key_code: 40,
            text: None,
        },
        "ArrowUp" => KeySpec {
            key: "ArrowUp".to_string(),
            code: "ArrowUp".to_string(),
            key_code: 38,
            text: None,
        },
        "ArrowLeft" => KeySpec {
            key: "ArrowLeft".to_string(),
            code: "ArrowLeft".to_string(),
            key_code: 37,
            text: None,
        },
        "ArrowRight" => KeySpec {
            key: "ArrowRight".to_string(),
            code: "ArrowRight".to_string(),
            key_code: 39,
            text: None,
        },
        "Home" => KeySpec {
            key: "Home".to_string(),
            code: "Home".to_string(),
            key_code: 36,
            text: None,
        },
        "End" => KeySpec {
            key: "End".to_string(),
            code: "End".to_string(),
            key_code: 35,
            text: None,
        },
        "PageUp" => KeySpec {
            key: "PageUp".to_string(),
            code: "PageUp".to_string(),
            key_code: 33,
            text: None,
        },
        "PageDown" => KeySpec {
            key: "PageDown".to_string(),
            code: "PageDown".to_string(),
            key_code: 34,
            text: None,
        },
        "Space" | " " => KeySpec {
            key: " ".to_string(),
            code: "Space".to_string(),
            key_code: 32,
            text: Some(" ".to_string()),
        },
        other => {
            let mut chars = other.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let code = if ch.is_ascii_alphabetic() {
                    format!("Key{}", ch.to_ascii_uppercase())
                } else if ch.is_ascii_digit() {
                    format!("Digit{ch}")
                } else {
                    other.to_string()
                };
                let key_code = if ch.is_ascii() {
                    ch.to_ascii_uppercase() as u32
                } else {
                    0
                };
                KeySpec {
                    key: other.to_string(),
                    code,
                    key_code,
                    text: Some(other.to_string()),
                }
            } else {
                KeySpec {
                    key: other.to_string(),
                    code: other.to_string(),
                    key_code: 0,
                    text: None,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingSerialize;

    impl Serialize for FailingSerialize {
        fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
        where
            S: serde::Serializer,
        {
            Err(serde::ser::Error::custom("injected serialize failure"))
        }
    }

    #[test]
    fn serialize_eval_value_errors_on_serialization_failure() {
        let err = serialize_eval_value(&FailingSerialize)
            .expect_err("serialization failure must return Err");
        assert!(err.contains("serialize"), "err={err}");
        assert!(err.contains("injected serialize failure"), "err={err}");
    }

    #[test]
    fn format_eval_result_errors_when_remote_object_type_or_result_missing() {
        let missing_result = format_eval_result(None).expect_err("missing result must fail");
        assert!(missing_result.contains("result"), "err={missing_result}");

        let missing_type =
            format_eval_result(Some(&json!({}))).expect_err("missing RemoteObject type must fail");
        assert!(missing_type.contains("type"), "err={missing_type}");

        assert_eq!(
            format_eval_result(Some(&json!({ "type": "undefined" }))).expect("explicit undefined"),
            "undefined"
        );
    }

    #[test]
    fn parse_select_eval_result_errors_on_missing_or_malformed_fields() {
        let missing_label = parse_select_eval_result(
            &json!({ "result": { "value": { "ok": true, "value": "us" } } }),
            "#country",
            "us",
        )
        .expect_err("missing label must fail");
        assert!(
            missing_label.contains("result.value.label"),
            "err={missing_label}"
        );

        let non_string_label = parse_select_eval_result(
            &json!({ "result": { "value": { "ok": true, "label": 42, "value": "us" } } }),
            "#country",
            "us",
        )
        .expect_err("non-string label must fail");
        assert!(
            non_string_label.contains("result.value.label"),
            "err={non_string_label}"
        );

        let missing_value = parse_select_eval_result(
            &json!({ "result": { "value": { "ok": true, "label": "United States" } } }),
            "#country",
            "us",
        )
        .expect_err("missing value must fail");
        assert!(
            missing_value.contains("result.value.value"),
            "err={missing_value}"
        );

        let non_string_value = parse_select_eval_result(
            &json!({ "result": { "value": { "ok": true, "label": "United States", "value": true } } }),
            "#country",
            "us",
        )
        .expect_err("non-string value must fail");
        assert!(
            non_string_value.contains("result.value.value"),
            "err={non_string_value}"
        );

        let empty_ok = parse_select_eval_result(
            &json!({ "result": { "value": { "ok": true, "label": "", "value": "" } } }),
            "#country",
            "",
        )
        .expect("explicit empty strings are valid option label/value");
        assert_eq!(empty_ok, (String::new(), String::new()));

        let missing_tag = parse_select_eval_result(
            &json!({ "result": { "value": { "ok": false, "error": "not_select" } } }),
            "#not-select",
            "us",
        )
        .expect_err("missing tag on not_select must fail");
        assert!(missing_tag.contains("tag"), "err={missing_tag}");

        let empty_tag = parse_select_eval_result(
            &json!({ "result": { "value": { "ok": false, "error": "not_select", "tag": "" } } }),
            "#not-select",
            "us",
        )
        .expect_err("empty tag on not_select must fail");
        assert!(empty_tag.contains("tag"), "err={empty_tag}");

        let missing_available = parse_select_eval_result(
            &json!({ "result": { "value": { "ok": false, "error": "no_match" } } }),
            "#country",
            "Atlantis",
        )
        .expect_err("missing available array on no_match must fail");
        assert!(
            missing_available.contains("available"),
            "err={missing_available}"
        );

        let malformed_available = parse_select_eval_result(
            &json!({ "result": { "value": { "ok": false, "error": "no_match", "available": "bad" } } }),
            "#country",
            "Atlantis",
        )
        .expect_err("non-array available on no_match must fail");
        assert!(
            malformed_available.contains("available"),
            "err={malformed_available}"
        );

        let missing_opt_label = parse_select_eval_result(
            &json!({
                "result": {
                    "value": {
                        "ok": false,
                        "error": "no_match",
                        "available": [{ "value": "us" }]
                    }
                }
            }),
            "#country",
            "Atlantis",
        )
        .expect_err("missing option label on no_match must fail");
        assert!(
            missing_opt_label.contains("available[0].label"),
            "err={missing_opt_label}"
        );

        let missing_opt_value = parse_select_eval_result(
            &json!({
                "result": {
                    "value": {
                        "ok": false,
                        "error": "no_match",
                        "available": [{ "label": "United States" }]
                    }
                }
            }),
            "#country",
            "Atlantis",
        )
        .expect_err("missing option value on no_match must fail");
        assert!(
            missing_opt_value.contains("available[0].value"),
            "err={missing_opt_value}"
        );

        let empty_available = parse_select_eval_result(
            &json!({
                "result": {
                    "value": {
                        "ok": false,
                        "error": "no_match",
                        "available": []
                    }
                }
            }),
            "#country",
            "Atlantis",
        )
        .expect_err("empty available list still returns no_match error");
        assert!(
            empty_available.contains("available options: (none)"),
            "err={empty_available}"
        );
    }
}
