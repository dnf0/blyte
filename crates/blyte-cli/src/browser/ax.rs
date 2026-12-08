//! Accessibility tree parser producing compact snapshots with deterministic `[eN]` element refs.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// Default maximum formatted snapshot output size in bytes.
pub const DEFAULT_MAX_SNAPSHOT_BYTES: usize = 32 * 1024;
/// Default maximum number of rendered accessibility lines per snapshot.
pub const DEFAULT_MAX_SNAPSHOT_NODES: usize = 400;

const MAX_INLINE_TEXT_CHARS: usize = 200;

/// A single interactive accessibility element assigned a deterministic reference ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxElementRef {
    pub ref_id: String,
    pub backend_dom_node_id: i64,
    pub role: String,
    pub name: String,
}

/// Compact accessibility tree snapshot with `ref_id -> backendDOMNodeId` mappings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxSnapshot {
    pub text: String,
    pub refs: HashMap<String, i64>,
    pub elements: Vec<AxElementRef>,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
struct AxNode<'a> {
    node_id: &'a str,
    ignored: bool,
    role: &'a str,
    name: String,
    value: Option<String>,
    backend_dom_node_id: Option<i64>,
    child_ids: Vec<&'a str>,
    states: Vec<String>,
    level: Option<u64>,
}

/// Normalizes an element reference (`"e1"`, `"[e1]"`, `" [E12] "`) to canonical `"e12"`, or returns `None`.
pub fn normalize_ref(target: &str) -> Option<String> {
    let trimmed = target.trim();
    let unwrapped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed)
        .trim();
    let digits = unwrapped
        .strip_prefix('e')
        .or_else(|| unwrapped.strip_prefix('E'))?;
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        Some(format!("e{digits}"))
    } else {
        None
    }
}

/// Parses a CDP `Accessibility.getFullAXTree` result into a compact snapshot using default caps.
pub fn parse_ax_tree(result: &Value) -> Result<AxSnapshot, String> {
    parse_ax_tree_with_limits(
        result,
        DEFAULT_MAX_SNAPSHOT_BYTES,
        DEFAULT_MAX_SNAPSHOT_NODES,
    )
}

/// Parses a CDP `Accessibility.getFullAXTree` result with explicit byte and line caps.
pub fn parse_ax_tree_with_limits(
    result: &Value,
    max_bytes: usize,
    max_nodes: usize,
) -> Result<AxSnapshot, String> {
    let Some(raw_nodes) = result.get("nodes").and_then(|v| v.as_array()) else {
        return Ok(AxSnapshot {
            text: "(empty accessibility tree)".to_string(),
            refs: HashMap::new(),
            elements: Vec::new(),
            truncated: false,
        });
    };

    let mut nodes_by_id: HashMap<&str, AxNode<'_>> = HashMap::with_capacity(raw_nodes.len());
    let mut ordered_ids: Vec<&str> = Vec::with_capacity(raw_nodes.len());
    let mut referenced_children: HashSet<&str> = HashSet::new();

    for raw in raw_nodes {
        let Some(node) = extract_node(raw)? else {
            continue;
        };
        for &cid in &node.child_ids {
            referenced_children.insert(cid);
        }
        ordered_ids.push(node.node_id);
        nodes_by_id.insert(node.node_id, node);
    }

    let roots: Vec<&str> = ordered_ids
        .iter()
        .copied()
        .filter(|id| !referenced_children.contains(id))
        .collect();
    let start_ids = if roots.is_empty() {
        ordered_ids.first().copied().into_iter().collect()
    } else {
        roots
    };

    let mut state = RenderState {
        nodes_by_id: &nodes_by_id,
        visited: HashSet::new(),
        lines: Vec::new(),
        refs: HashMap::new(),
        elements: Vec::new(),
        next_ref: 1,
        total_bytes: 0,
        max_bytes,
        max_nodes,
        truncated: false,
    };

    for root_id in start_ids {
        state.visit(root_id, 0, None);
        if state.truncated {
            break;
        }
    }

    if state.lines.is_empty() {
        return Ok(AxSnapshot {
            text: "(no accessible elements)".to_string(),
            refs: state.refs,
            elements: state.elements,
            truncated: state.truncated,
        });
    }

    let mut text = state.lines.join("\n");
    if state.truncated {
        text.push_str("\n... [snapshot truncated]");
    }

    Ok(AxSnapshot {
        text,
        refs: state.refs,
        elements: state.elements,
        truncated: state.truncated,
    })
}

struct RenderState<'a> {
    nodes_by_id: &'a HashMap<&'a str, AxNode<'a>>,
    visited: HashSet<&'a str>,
    lines: Vec<String>,
    refs: HashMap<String, i64>,
    elements: Vec<AxElementRef>,
    next_ref: usize,
    total_bytes: usize,
    max_bytes: usize,
    max_nodes: usize,
    truncated: bool,
}

impl<'a> RenderState<'a> {
    fn visit(&mut self, node_id: &'a str, depth: usize, parent_name: Option<&str>) {
        if self.truncated || !self.visited.insert(node_id) {
            return;
        }
        let Some(node) = self.nodes_by_id.get(node_id) else {
            return;
        };

        if node.ignored || is_passthrough_role(node.role) {
            for &cid in &node.child_ids {
                self.visit(cid, depth, parent_name);
                if self.truncated {
                    return;
                }
            }
            return;
        }

        if node.role.eq_ignore_ascii_case("StaticText") {
            let text = clean_text(&node.name);
            if text.is_empty() || parent_name.is_some_and(|pn| pn == text) {
                return;
            }
            let line = format!("{}\"{}\"", indent(depth), escape_inline(&text));
            self.push_line(line);
            return;
        }

        let interactive = is_interactive_role(node.role);
        let meaningful = interactive || is_structural_role(node.role);
        let cleaned_name = clean_text(&node.name);

        if !meaningful {
            for &cid in &node.child_ids {
                self.visit(cid, depth, parent_name);
                if self.truncated {
                    return;
                }
            }
            return;
        }

        let skip_empty_container = !interactive
            && cleaned_name.is_empty()
            && node.value.is_none()
            && node.states.is_empty()
            && !matches!(
                node.role,
                "RootWebArea" | "WebArea" | "main" | "navigation" | "form" | "dialog" | "alert"
            );

        let next_depth = if skip_empty_container {
            depth
        } else {
            let mut line = indent(depth);
            if interactive {
                if let Some(dom_id) = node.backend_dom_node_id {
                    let ref_id = format!("e{}", self.next_ref);
                    self.next_ref += 1;
                    self.refs.insert(ref_id.clone(), dom_id);
                    self.elements.push(AxElementRef {
                        ref_id: ref_id.clone(),
                        backend_dom_node_id: dom_id,
                        role: node.role.to_string(),
                        name: cleaned_name.clone(),
                    });
                    line.push('[');
                    line.push_str(&ref_id);
                    line.push_str("] ");
                }
            }

            if node.role.eq_ignore_ascii_case("heading") {
                if let Some(lvl) = node.level {
                    line.push_str(&format!("heading[{lvl}]"));
                } else {
                    line.push_str("heading");
                }
            } else {
                line.push_str(node.role);
            }

            if !cleaned_name.is_empty() {
                line.push_str(&format!(" \"{}\"", escape_inline(&cleaned_name)));
            }
            if let Some(ref val) = node.value {
                let cleaned_val = clean_text(val);
                if !cleaned_val.is_empty() {
                    line.push_str(&format!(" value=\"{}\"", escape_inline(&cleaned_val)));
                }
            }
            for state in &node.states {
                line.push(' ');
                line.push_str(state);
            }

            self.push_line(line);
            depth + 1
        };

        if self.truncated {
            return;
        }

        let child_parent_name = if cleaned_name.is_empty() {
            parent_name
        } else {
            Some(cleaned_name.as_str())
        };
        for &cid in &node.child_ids {
            self.visit(cid, next_depth, child_parent_name);
            if self.truncated {
                return;
            }
        }
    }

    fn push_line(&mut self, line: String) {
        if self.lines.len() >= self.max_nodes {
            self.truncated = true;
            return;
        }
        let added = line.len() + usize::from(!self.lines.is_empty());
        if self.total_bytes.saturating_add(added) > self.max_bytes {
            self.truncated = true;
            return;
        }
        self.total_bytes += added;
        self.lines.push(line);
    }
}

fn extract_node<'a>(raw: &'a Value) -> Result<Option<AxNode<'a>>, String> {
    let Some(node_id) = raw.get("nodeId").and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    let ignored = raw
        .get("ignored")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let role = raw
        .get("role")
        .and_then(|r| r.get("value"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("AXNode `{node_id}` is missing string `role.value`"))?;
    let name = raw
        .get("name")
        .and_then(|n| n.get("value"))
        .and_then(ax_value_to_string)
        .unwrap_or_default();
    let value = raw
        .get("value")
        .and_then(|n| n.get("value"))
        .and_then(ax_value_to_string);
    let backend_dom_node_id = raw.get("backendDOMNodeId").and_then(|v| v.as_i64());
    let child_ids: Vec<&str> = raw
        .get("childIds")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();

    let mut states = Vec::new();
    let mut level = None;
    if let Some(props) = raw.get("properties").and_then(|v| v.as_array()) {
        for prop in props {
            let Some(prop_name) = prop.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let prop_val = prop.get("value").and_then(|v| v.get("value"));
            match prop_name {
                "checked" => match prop_val {
                    Some(Value::Bool(true)) => states.push("checked".to_string()),
                    Some(Value::String(s)) if s == "true" => states.push("checked".to_string()),
                    Some(Value::String(s)) if s == "mixed" => {
                        states.push("checked=mixed".to_string())
                    }
                    _ => {}
                },
                "disabled" => {
                    if prop_val == Some(&Value::Bool(true)) {
                        states.push("disabled".to_string());
                    }
                }
                "expanded" => match prop_val {
                    Some(Value::Bool(true)) => states.push("expanded".to_string()),
                    Some(Value::Bool(false)) => states.push("collapsed".to_string()),
                    _ => {}
                },
                "selected" => {
                    if prop_val == Some(&Value::Bool(true)) {
                        states.push("selected".to_string());
                    }
                }
                "focused" => {
                    if prop_val == Some(&Value::Bool(true)) {
                        states.push("focused".to_string());
                    }
                }
                "required" => {
                    if prop_val == Some(&Value::Bool(true)) {
                        states.push("required".to_string());
                    }
                }
                "readonly" => {
                    if prop_val == Some(&Value::Bool(true)) {
                        states.push("readonly".to_string());
                    }
                }
                "level" => {
                    level = prop_val.and_then(|v| v.as_u64());
                }
                _ => {}
            }
        }
    }

    Ok(Some(AxNode {
        node_id,
        ignored,
        role,
        name,
        value,
        backend_dom_node_id,
        child_ids,
        states,
        level,
    }))
}

fn ax_value_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn is_interactive_role(role: &str) -> bool {
    matches!(
        role.to_ascii_lowercase().as_str(),
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "combobox"
            | "listbox"
            | "option"
            | "checkbox"
            | "radio"
            | "switch"
            | "slider"
            | "spinbutton"
            | "tab"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "treeitem"
            | "textarea"
            | "select"
            | "summary"
    )
}

fn is_structural_role(role: &str) -> bool {
    matches!(
        role,
        "RootWebArea"
            | "WebArea"
            | "heading"
            | "navigation"
            | "main"
            | "banner"
            | "contentinfo"
            | "complementary"
            | "region"
            | "form"
            | "dialog"
            | "alertdialog"
            | "alert"
            | "status"
            | "table"
            | "row"
            | "cell"
            | "columnheader"
            | "rowheader"
            | "list"
            | "listitem"
            | "img"
            | "paragraph"
            | "label"
    )
}

fn is_passthrough_role(role: &str) -> bool {
    matches!(
        role,
        "generic"
            | "none"
            | "presentation"
            | "InlineTextBox"
            | "LineBreak"
            | "LayoutTable"
            | "LayoutTableRow"
            | "LayoutTableCell"
            | "Ignored"
    )
}

fn indent(depth: usize) -> String {
    "  ".repeat(depth.min(8))
}

fn clean_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_INLINE_TEXT_CHARS));
    let mut prev_ws = true;
    let mut chars = 0usize;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                if chars >= MAX_INLINE_TEXT_CHARS {
                    out.push_str("...");
                    return out;
                }
                out.push(' ');
                chars += 1;
                prev_ws = true;
            }
        } else {
            if chars >= MAX_INLINE_TEXT_CHARS {
                out.push_str("...");
                return out;
            }
            out.push(ch);
            chars += 1;
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn escape_inline(s: &str) -> String {
    s.replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalize_ref_accepts_bracketed_and_bare_refs() {
        assert_eq!(normalize_ref("e1"), Some("e1".to_string()));
        assert_eq!(normalize_ref("[e2]"), Some("e2".to_string()));
        assert_eq!(normalize_ref("  [E42] "), Some("e42".to_string()));
        assert_eq!(normalize_ref("#submit"), None);
        assert_eq!(normalize_ref("e"), None);
        assert_eq!(normalize_ref("e1a"), None);
        assert_eq!(normalize_ref("button"), None);
    }

    #[test]
    fn parse_ax_tree_assigns_deterministic_refs_and_skips_redundant_static_text() {
        let tree = json!({
            "nodes": [
                {
                    "nodeId": "1",
                    "ignored": false,
                    "role": { "value": "RootWebArea" },
                    "name": { "value": "Login" },
                    "childIds": ["2", "3", "4"]
                },
                {
                    "nodeId": "2",
                    "ignored": false,
                    "role": { "value": "heading" },
                    "name": { "value": "Sign In" },
                    "properties": [{ "name": "level", "value": { "value": 1 } }],
                    "childIds": []
                },
                {
                    "nodeId": "3",
                    "ignored": false,
                    "role": { "value": "textbox" },
                    "name": { "value": "Email" },
                    "value": { "value": "user@example.com" },
                    "backendDOMNodeId": 101,
                    "properties": [{ "name": "required", "value": { "value": true } }],
                    "childIds": []
                },
                {
                    "nodeId": "4",
                    "ignored": false,
                    "role": { "value": "button" },
                    "name": { "value": "Continue" },
                    "backendDOMNodeId": 102,
                    "childIds": ["5"]
                },
                {
                    "nodeId": "5",
                    "ignored": false,
                    "role": { "value": "StaticText" },
                    "name": { "value": "Continue" },
                    "childIds": []
                }
            ]
        });

        let snap = parse_ax_tree(&tree).expect("valid ax tree");
        assert!(!snap.truncated);
        assert_eq!(snap.refs.get("e1"), Some(&101));
        assert_eq!(snap.refs.get("e2"), Some(&102));
        assert!(
            snap.text.contains("heading[1] \"Sign In\""),
            "{}",
            snap.text
        );
        assert!(
            snap.text
                .contains("[e1] textbox \"Email\" value=\"user@example.com\" required"),
            "{}",
            snap.text
        );
        assert!(
            snap.text.contains("[e2] button \"Continue\""),
            "{}",
            snap.text
        );
        assert_eq!(
            snap.text.matches("Continue").count(),
            1,
            "redundant StaticText child should not duplicate button name: {}",
            snap.text
        );
    }

    #[test]
    fn parse_ax_tree_errors_when_role_value_is_missing_or_non_string() {
        let missing_role = json!({
            "nodes": [
                {
                    "nodeId": "1",
                    "ignored": false,
                    "name": { "value": "No Role" },
                    "childIds": []
                }
            ]
        });
        let err = parse_ax_tree(&missing_role).expect_err("missing role.value must fail");
        assert!(err.contains("role.value"), "err={err}");

        let non_string_role = json!({
            "nodes": [
                {
                    "nodeId": "2",
                    "ignored": false,
                    "role": { "value": 42 },
                    "childIds": []
                }
            ]
        });
        let err = parse_ax_tree(&non_string_role).expect_err("non-string role.value must fail");
        assert!(err.contains("role.value"), "err={err}");
    }
}
