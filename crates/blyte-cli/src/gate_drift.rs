//! Warn when a repository's gate is missing checks its CI runs (2026-10-02).

use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CheckKey {
    Make(String),
    Cargo(String),
    Go(String),
    Npm(String),
    Pnpm(String),
    Yarn(String),
    Ruff(String),
    Tool(String),
}

impl CheckKey {
    pub fn key_text(&self) -> String {
        match self {
            CheckKey::Make(target) => format!("make {target}"),
            CheckKey::Cargo(subcmd) => format!("cargo {subcmd}"),
            CheckKey::Go(subcmd) => format!("go {subcmd}"),
            CheckKey::Npm(script) => format!("npm run {script}"),
            CheckKey::Pnpm(script) => format!("pnpm run {script}"),
            CheckKey::Yarn(script) => format!("yarn {script}"),
            CheckKey::Ruff(subcmd) => format!("ruff {subcmd}"),
            CheckKey::Tool(tool) => tool.clone(),
        }
    }

    pub fn matches(&self, other: &CheckKey) -> bool {
        if self == other {
            return true;
        }
        match (self, other) {
            (CheckKey::Npm(s1), CheckKey::Pnpm(s2))
            | (CheckKey::Npm(s1), CheckKey::Yarn(s2))
            | (CheckKey::Pnpm(s1), CheckKey::Npm(s2))
            | (CheckKey::Pnpm(s1), CheckKey::Yarn(s2))
            | (CheckKey::Yarn(s1), CheckKey::Npm(s2))
            | (CheckKey::Yarn(s1), CheckKey::Pnpm(s2)) => s1 == s2,
            _ => false,
        }
    }
}

pub fn split_pipeline_and_chain(line: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quote = None;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        match in_quote {
            Some(q) => {
                current.push(ch);
                if ch == q {
                    in_quote = None;
                }
                i += 1;
            }
            None => {
                if ch == '"' || ch == '\'' {
                    in_quote = Some(ch);
                    current.push(ch);
                    i += 1;
                } else if (ch == '&' && i + 1 < chars.len() && chars[i + 1] == '&')
                    || (ch == '|' && i + 1 < chars.len() && chars[i + 1] == '|')
                {
                    let trimmed = current.trim();
                    if !trimmed.is_empty() {
                        parts.push(trimmed.to_string());
                    }
                    current.clear();
                    i += 2;
                } else if ch == ';' || ch == '|' {
                    let trimmed = current.trim();
                    if !trimmed.is_empty() {
                        parts.push(trimmed.to_string());
                    }
                    current.clear();
                    i += 1;
                } else {
                    current.push(ch);
                    i += 1;
                }
            }
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_string());
    }
    parts
}

fn tokenize_cmd(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quote = None;

    for ch in s.chars() {
        match in_quote {
            Some(q) => {
                current.push(ch);
                if ch == q {
                    in_quote = None;
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    in_quote = Some(ch);
                    current.push(ch);
                } else if ch.is_whitespace() {
                    if !current.is_empty() {
                        tokens.push(current);
                        current = String::new();
                    }
                } else {
                    current.push(ch);
                }
            }
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn unquote(s: &str) -> &str {
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn is_env_assignment(s: &str) -> bool {
    let Some(eq_idx) = s.find('=') else {
        return false;
    };
    if eq_idx == 0 {
        return false;
    }
    let key = &s[..eq_idx];
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() && first != '_' {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_uv_flag_with_arg(flag: &str) -> bool {
    if flag.contains('=') {
        return false;
    }
    matches!(
        flag,
        "--extra"
            | "-e"
            | "--package"
            | "-p"
            | "--python"
            | "--directory"
            | "--project"
            | "--env-file"
            | "--with"
            | "--with-requirements"
            | "--from"
            | "--allow-insecure-host"
    )
}

fn is_uvx_flag_with_arg(flag: &str) -> bool {
    if flag.contains('=') {
        return false;
    }
    matches!(
        flag,
        "--from" | "--with" | "--python" | "--package" | "-p" | "-e"
    )
}

fn is_python_binary(tok: &str) -> bool {
    if tok == "python" || tok == "python3" {
        return true;
    }
    if let Some(rest) = tok.strip_prefix("python3.") {
        return rest.chars().all(|c| c.is_ascii_digit());
    }
    false
}

fn unwrap_wrappers(tokens: &[String]) -> &[String] {
    let mut idx = 0;
    while idx < tokens.len() {
        let tok = unquote(&tokens[idx]);

        // 1. Env assignments like FOO=1, BAR="hello"
        if is_env_assignment(tok) {
            idx += 1;
            continue;
        }

        // env command: env [flags] [VAR=VAL] ...
        if tok == "env" {
            idx += 1;
            while idx < tokens.len() {
                let t = unquote(&tokens[idx]);
                if t == "-i" || t.starts_with("-u") || is_env_assignment(t) {
                    idx += 1;
                } else {
                    break;
                }
            }
            continue;
        }

        // 2. xargs [flags]
        if tok == "xargs" {
            idx += 1;
            while idx < tokens.len() {
                let t = unquote(&tokens[idx]);
                if t.starts_with('-') {
                    if matches!(t, "-I" | "-n" | "-L" | "-s" | "-E" | "-d" | "-a") {
                        idx += 1;
                        if idx < tokens.len() && !unquote(&tokens[idx]).starts_with('-') {
                            idx += 1;
                        }
                    } else {
                        idx += 1;
                    }
                } else {
                    break;
                }
            }
            continue;
        }

        // 3. uv run [flags]
        if tok == "uv" && idx + 1 < tokens.len() && unquote(&tokens[idx + 1]) == "run" {
            idx += 2;
            while idx < tokens.len() {
                let t = unquote(&tokens[idx]);
                if t.starts_with('-') {
                    if is_uv_flag_with_arg(t) {
                        idx += 1;
                        if idx < tokens.len() && !unquote(&tokens[idx]).starts_with('-') {
                            idx += 1;
                        }
                    } else {
                        idx += 1;
                    }
                } else {
                    break;
                }
            }
            continue;
        }

        // 4. uvx [--from X] [flags]
        if tok == "uvx" {
            idx += 1;
            while idx < tokens.len() {
                let t = unquote(&tokens[idx]);
                if t.starts_with('-') {
                    if is_uvx_flag_with_arg(t) {
                        idx += 1;
                        if idx < tokens.len() && !unquote(&tokens[idx]).starts_with('-') {
                            idx += 1;
                        }
                    } else {
                        idx += 1;
                    }
                } else {
                    break;
                }
            }
            continue;
        }

        // 5. poetry run [flags]
        if tok == "poetry" && idx + 1 < tokens.len() && unquote(&tokens[idx + 1]) == "run" {
            idx += 2;
            while idx < tokens.len() {
                let t = unquote(&tokens[idx]);
                if t.starts_with('-') {
                    if matches!(t, "-C" | "--directory") {
                        idx += 1;
                        if idx < tokens.len() && !unquote(&tokens[idx]).starts_with('-') {
                            idx += 1;
                        }
                    } else {
                        idx += 1;
                    }
                } else {
                    break;
                }
            }
            continue;
        }

        // 6. pipenv run [flags]
        if tok == "pipenv" && idx + 1 < tokens.len() && unquote(&tokens[idx + 1]) == "run" {
            idx += 2;
            while idx < tokens.len() && unquote(&tokens[idx]).starts_with('-') {
                idx += 1;
            }
            continue;
        }

        // 7. pdm run [flags]
        if tok == "pdm" && idx + 1 < tokens.len() && unquote(&tokens[idx + 1]) == "run" {
            idx += 2;
            while idx < tokens.len() && unquote(&tokens[idx]).starts_with('-') {
                idx += 1;
            }
            continue;
        }

        // 8. npx [flags]
        if tok == "npx" {
            idx += 1;
            while idx < tokens.len() {
                let t = unquote(&tokens[idx]);
                if t.starts_with('-') {
                    if matches!(t, "-p" | "--package") {
                        idx += 1;
                        if idx < tokens.len() && !unquote(&tokens[idx]).starts_with('-') {
                            idx += 1;
                        }
                    } else {
                        idx += 1;
                    }
                } else {
                    break;
                }
            }
            continue;
        }

        // 9. pnpm exec [flags]
        if tok == "pnpm" && idx + 1 < tokens.len() && unquote(&tokens[idx + 1]) == "exec" {
            idx += 2;
            while idx < tokens.len() && unquote(&tokens[idx]).starts_with('-') {
                idx += 1;
            }
            continue;
        }

        // 10. bunx [flags]
        if tok == "bunx" {
            idx += 1;
            while idx < tokens.len() && unquote(&tokens[idx]).starts_with('-') {
                idx += 1;
            }
            continue;
        }

        // 11. python -m / python3 -m
        if is_python_binary(tok) {
            let mut m_idx = idx + 1;
            while m_idx < tokens.len() {
                let t = unquote(&tokens[m_idx]);
                if t == "-m" {
                    break;
                }
                if t.starts_with('-') {
                    m_idx += 1;
                } else {
                    break;
                }
            }
            if m_idx < tokens.len() && unquote(&tokens[m_idx]) == "-m" && m_idx + 1 < tokens.len() {
                idx = m_idx + 1;
                continue;
            }
        }

        break;
    }
    &tokens[idx..]
}

fn is_pnpm_builtin(s: &str) -> bool {
    matches!(
        s,
        "install"
            | "i"
            | "add"
            | "remove"
            | "rm"
            | "update"
            | "up"
            | "link"
            | "unlink"
            | "import"
            | "rebuild"
            | "prune"
            | "fetch"
            | "publish"
            | "pack"
            | "exec"
            | "dlx"
            | "create"
            | "init"
    )
}

fn is_yarn_builtin(s: &str) -> bool {
    matches!(
        s,
        "install"
            | "add"
            | "remove"
            | "upgrade"
            | "config"
            | "create"
            | "cache"
            | "link"
            | "unlink"
            | "publish"
            | "pack"
            | "init"
            | "dlx"
            | "node"
    )
}

fn extract_check_key_from_tokens(tokens: &[String]) -> Option<CheckKey> {
    if tokens.is_empty() {
        return None;
    }
    let cmd = unquote(&tokens[0]);
    match cmd {
        "make" => {
            let mut i = 1;
            while i < tokens.len() {
                let t = unquote(&tokens[i]);
                if t.starts_with('-') {
                    if (t == "-C" || t == "-f") && i + 1 < tokens.len() {
                        i += 2;
                    } else {
                        i += 1;
                    }
                } else if is_env_assignment(t) {
                    i += 1;
                } else {
                    return Some(CheckKey::Make(t.to_string()));
                }
            }
            None
        }
        "cargo" => {
            let mut i = 1;
            while i < tokens.len() {
                let t = unquote(&tokens[i]);
                if t.starts_with('+') || t.starts_with('-') {
                    i += 1;
                } else {
                    return Some(CheckKey::Cargo(t.to_string()));
                }
            }
            None
        }
        "go" => {
            let mut i = 1;
            while i < tokens.len() {
                let t = unquote(&tokens[i]);
                if t.starts_with('-') {
                    i += 1;
                } else {
                    return Some(CheckKey::Go(t.to_string()));
                }
            }
            None
        }
        "npm" => {
            let mut i = 1;
            while i < tokens.len() {
                let t = unquote(&tokens[i]);
                if t.starts_with('-') {
                    i += 1;
                } else if t == "test" || t == "t" {
                    return Some(CheckKey::Npm("test".to_string()));
                } else if t == "run" || t == "run-script" {
                    i += 1;
                    while i < tokens.len() {
                        let script = unquote(&tokens[i]);
                        if script.starts_with('-') {
                            i += 1;
                        } else {
                            return Some(CheckKey::Npm(script.to_string()));
                        }
                    }
                    return None;
                } else {
                    return None;
                }
            }
            None
        }
        "pnpm" => {
            let mut i = 1;
            while i < tokens.len() {
                let t = unquote(&tokens[i]);
                if t.starts_with('-') {
                    i += 1;
                } else if t == "test" || t == "t" {
                    return Some(CheckKey::Pnpm("test".to_string()));
                } else if t == "run" {
                    i += 1;
                    while i < tokens.len() {
                        let script = unquote(&tokens[i]);
                        if script.starts_with('-') {
                            i += 1;
                        } else {
                            return Some(CheckKey::Pnpm(script.to_string()));
                        }
                    }
                    return None;
                } else if !is_pnpm_builtin(t) {
                    return Some(CheckKey::Pnpm(t.to_string()));
                } else {
                    return None;
                }
            }
            None
        }
        "yarn" => {
            let mut i = 1;
            while i < tokens.len() {
                let t = unquote(&tokens[i]);
                if t.starts_with('-') {
                    i += 1;
                } else if t == "run" {
                    i += 1;
                    while i < tokens.len() {
                        let script = unquote(&tokens[i]);
                        if script.starts_with('-') {
                            i += 1;
                        } else {
                            return Some(CheckKey::Yarn(script.to_string()));
                        }
                    }
                    return None;
                } else if !is_yarn_builtin(t) {
                    return Some(CheckKey::Yarn(t.to_string()));
                } else {
                    return None;
                }
            }
            None
        }
        "ruff" => {
            let mut i = 1;
            while i < tokens.len() {
                let t = unquote(&tokens[i]);
                if t.starts_with('-') {
                    i += 1;
                } else if t == "check" || t == "format" {
                    return Some(CheckKey::Ruff(t.to_string()));
                } else {
                    return None;
                }
            }
            None
        }
        "pytest" | "pre-commit" | "pyright" | "mypy" | "eslint" | "vitest" | "jest" | "tsc"
        | "tox" | "nox" | "black" | "isort" => Some(CheckKey::Tool(cmd.to_string())),
        _ => None,
    }
}

fn strip_balanced_outer_parens(s: &str) -> &str {
    let mut cur = s.trim();
    while cur.starts_with('(') && cur.ends_with(')') && cur.len() >= 2 {
        let mut depth: usize = 0;
        let mut quote: Option<char> = None;
        let mut wraps_all = true;
        for (idx, c) in cur.char_indices() {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else if c == '"' || c == '\'' {
                quote = Some(c);
            } else if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth = depth.saturating_sub(1);
                if depth == 0 && idx + c.len_utf8() < cur.len() {
                    wraps_all = false;
                    break;
                }
            }
        }
        if wraps_all && depth == 0 && quote.is_none() {
            cur = cur[1..cur.len() - 1].trim();
        } else {
            break;
        }
    }
    cur
}

pub fn extract_check_keys(line: &str) -> Vec<CheckKey> {
    let mut keys = Vec::new();
    for part in split_pipeline_and_chain(strip_balanced_outer_parens(line)) {
        let cleaned = strip_balanced_outer_parens(&part);
        let tokens = tokenize_cmd(cleaned);
        let unwrapped = unwrap_wrappers(&tokens);
        if let Some(key) = extract_check_key_from_tokens(unwrapped) {
            keys.push(key);
        }
    }
    keys
}

fn is_identifier_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

fn contains_word_phrase(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let actual_pos = start + pos;
        let end_pos = actual_pos + needle.len();

        let before_ok = if actual_pos == 0 {
            true
        } else {
            let prev_char = haystack[..actual_pos].chars().next_back().unwrap();
            !is_identifier_char(prev_char)
        };

        let after_ok = if end_pos == haystack.len() {
            true
        } else {
            let next_char = haystack[end_pos..].chars().next().unwrap();
            !is_identifier_char(next_char)
        };

        if before_ok && after_ok {
            return true;
        }
        start = actual_pos + 1;
    }
    false
}

fn blyte_toml_comment_covers(blyte_toml_content: &str, key: &CheckKey) -> bool {
    blyte_toml_content.lines().any(|line| {
        let trimmed = line.trim();
        let Some(after_hash) = trimmed.strip_prefix('#') else {
            return false;
        };
        let comment = after_hash.trim();
        if contains_word_phrase(comment, &key.key_text()) {
            return true;
        }
        match key {
            CheckKey::Npm(s) if s == "test" => contains_word_phrase(comment, "npm test"),
            CheckKey::Pnpm(s) if s == "test" => {
                contains_word_phrase(comment, "pnpm test")
                    || contains_word_phrase(comment, "npm test")
            }
            CheckKey::Yarn(s) => contains_word_phrase(comment, &format!("yarn run {s}")),
            _ => false,
        }
    })
}

fn has_python_project_file(root: &Path) -> bool {
    let files = [
        "pyproject.toml",
        "setup.py",
        "setup.cfg",
        "tox.ini",
        "noxfile.py",
        "pytest.ini",
    ];
    files.iter().any(|f| root.join(f).exists())
}

fn makefile_has_target(contents: &[String], target: &str) -> bool {
    for content in contents {
        for line in content.lines() {
            if line.starts_with('\t') || line.starts_with('#') {
                continue;
            }
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix(target) {
                if rest.starts_with(':') || rest.trim_start().starts_with(':') {
                    return true;
                }
            }
        }
    }
    false
}

struct GateDriftCache<F> {
    root: std::path::PathBuf,
    read_file: F,
    makefiles: Option<Vec<String>>,
    has_cargo: Option<bool>,
    has_go: Option<bool>,
    has_package_json: Option<bool>,
    has_python: Option<bool>,
    has_pre_commit: Option<bool>,
}

impl<F> GateDriftCache<F>
where
    F: FnMut(&Path) -> Result<String, String>,
{
    fn new(root: &Path, read_file: F) -> Self {
        Self {
            root: root.to_path_buf(),
            read_file,
            makefiles: None,
            has_cargo: None,
            has_go: None,
            has_package_json: None,
            has_python: None,
            has_pre_commit: None,
        }
    }

    fn load_makefiles(&mut self) -> Result<&[String], String> {
        if let Some(ref loaded) = self.makefiles {
            return Ok(loaded);
        }
        let mut loaded = Vec::new();
        let mut seen = HashSet::new();
        for mf in ["Makefile", "makefile", "GNUmakefile"] {
            let path = self.root.join(mf);
            match std::fs::symlink_metadata(&path) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(format!("cannot inspect makefile {}: {e}", path.display()));
                }
            }
            let canon = path
                .canonicalize()
                .map_err(|e| format!("cannot resolve makefile {}: {e}", path.display()))?;
            if seen.insert(canon) {
                let content = (self.read_file)(&path)?;
                loaded.push(content);
            }
        }
        Ok(self.makefiles.insert(loaded))
    }

    fn has_cargo(&mut self) -> bool {
        *self
            .has_cargo
            .get_or_insert_with(|| self.root.join("Cargo.toml").exists())
    }

    fn has_go(&mut self) -> bool {
        *self
            .has_go
            .get_or_insert_with(|| self.root.join("go.mod").exists())
    }

    fn has_package_json(&mut self) -> bool {
        *self
            .has_package_json
            .get_or_insert_with(|| self.root.join("package.json").exists())
    }

    fn has_python(&mut self) -> bool {
        *self
            .has_python
            .get_or_insert_with(|| has_python_project_file(&self.root))
    }

    fn has_pre_commit(&mut self) -> bool {
        *self.has_pre_commit.get_or_insert_with(|| {
            self.root.join(".pre-commit-config.yaml").exists()
                || self.root.join(".pre-commit-config.yml").exists()
        })
    }

    fn is_project_file_missing(&mut self, key: &CheckKey) -> Result<bool, String> {
        let missing = match key {
            CheckKey::Cargo(_) => !self.has_cargo(),
            CheckKey::Go(_) => !self.has_go(),
            CheckKey::Npm(_) | CheckKey::Pnpm(_) | CheckKey::Yarn(_) => !self.has_package_json(),
            CheckKey::Make(target) => !makefile_has_target(self.load_makefiles()?, target.as_str()),
            CheckKey::Ruff(_) => !self.has_python(),
            CheckKey::Tool(tool) => match tool.as_str() {
                "pre-commit" => !self.has_pre_commit(),
                "eslint" | "vitest" | "jest" | "tsc" => !self.has_package_json(),
                "pytest" | "pyright" | "mypy" | "tox" | "nox" | "black" | "isort" => {
                    !self.has_python()
                }
                _ => false,
            },
        };
        Ok(missing)
    }

    fn is_step_keys_covered(
        &mut self,
        step_keys: &[CheckKey],
        gate_keys: &[CheckKey],
        blyte_toml_content: &str,
    ) -> Result<bool, String> {
        if step_keys.is_empty() {
            return Ok(true);
        }
        for key in step_keys {
            if gate_keys.iter().any(|gk| gk.matches(key)) {
                continue;
            }
            if blyte_toml_comment_covers(blyte_toml_content, key) {
                continue;
            }
            if !self.is_project_file_missing(key)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn read_project_file(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

pub fn is_project_file_missing(root: &Path, key: &CheckKey) -> Result<bool, String> {
    let mut cache = GateDriftCache::new(root, read_project_file);
    cache.is_project_file_missing(key)
}

/// Check whether a CI step is covered by the gate commands, marked in comments,
/// or inapplicable because its project file is missing at the repository root.
pub fn is_ci_step_covered(
    root: &Path,
    step: &str,
    gate: &str,
    blyte_toml_content: &str,
) -> Result<bool, String> {
    let step_keys = extract_check_keys(step);
    if step_keys.is_empty() {
        return Ok(true);
    }
    let gate_keys: Vec<CheckKey> = gate.lines().flat_map(extract_check_keys).collect();
    let mut cache = GateDriftCache::new(root, read_project_file);
    cache.is_step_keys_covered(&step_keys, &gate_keys, blyte_toml_content)
}

pub fn missing_ci_steps_with_reader<F>(
    root: &Path,
    gate: &str,
    blyte_toml_content: &str,
    read_file: F,
) -> Result<Vec<String>, String>
where
    F: FnMut(&Path) -> Result<String, String>,
{
    let ci_steps = crate::init::drop_overlapping(crate::init::detect_ci(root));
    if ci_steps.is_empty() {
        return Ok(Vec::new());
    }
    let gate_keys: Vec<CheckKey> = gate.lines().flat_map(extract_check_keys).collect();
    let mut cache = GateDriftCache::new(root, read_file);
    let mut seen_keys = HashSet::new();
    let mut missing = Vec::new();

    for step in ci_steps {
        let step_keys = extract_check_keys(&step);
        if cache.is_step_keys_covered(&step_keys, &gate_keys, blyte_toml_content)? {
            continue;
        }
        let mut is_new = false;
        for key in step_keys {
            if seen_keys.insert(key) {
                is_new = true;
            }
        }
        if is_new {
            missing.push(step);
        }
    }
    Ok(missing)
}

/// Compute CI steps from repository workflows that are not covered by the gate, comments,
/// or missing project files.
pub fn missing_ci_steps(
    root: &Path,
    gate: &str,
    blyte_toml_content: &str,
) -> Result<Vec<String>, String> {
    missing_ci_steps_with_reader(root, gate, blyte_toml_content, read_project_file)
}

/// Format the single-line warning for missing CI steps.
pub fn format_gate_drift_warning(missing: &[String]) -> Option<String> {
    if missing.is_empty() {
        None
    } else {
        Some(format!(
            "blyte: the gate is missing CI steps: {} (run blyte init --force to refresh blyte.toml)",
            missing.join(", ")
        ))
    }
}

/// Extract `(command, reason)` pairs for steps or setup commands documented as left out
/// or failed on HEAD in `blyte.toml` comments.
pub fn left_out_steps(blyte_toml_content: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in blyte_toml_content.lines() {
        let trimmed = line.trim();
        let Some(after_hash) = trimmed.strip_prefix('#') else {
            continue;
        };
        let comment = after_hash.trim();

        if let Some(rest) = comment.strip_prefix("setup") {
            let rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let rest = rest.trim_start();
                if let Some((cmd_part, reason_part)) = rest.split_once("# left out:") {
                    let cmd_part = cmd_part.trim();
                    if cmd_part.starts_with('"') && cmd_part.ends_with('"') && cmd_part.len() >= 2 {
                        let cmd = cmd_part[1..cmd_part.len() - 1]
                            .replace("\\\"", "\"")
                            .replace("\\\\", "\\");
                        let reason = reason_part.trim().to_string();
                        out.push((format!("setup: {cmd}"), reason));
                        continue;
                    }
                }
            }
        }

        if let Some((command, after_from)) = comment.rsplit_once(": from ") {
            let command = command.trim();
            if command.is_empty() {
                continue;
            }
            if let Some((file, rest)) = after_from.split_once(", ") {
                if file.trim().is_empty() {
                    continue;
                }
                let rest = rest.trim();
                if let Some(reason) = rest.strip_prefix("left out: ") {
                    out.push((command.to_string(), reason.trim().to_string()));
                } else if rest.starts_with("failed on HEAD") {
                    out.push((command.to_string(), "failed on HEAD".to_string()));
                }
            }
        }
    }
    out
}
