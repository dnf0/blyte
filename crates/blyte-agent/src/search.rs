//! `grep` in-process, with ripgrep's own libraries: rg's regex engine and semantics, `.gitignore`
//! respected (in a git repository, as rg does), binary files skipped, and rg's line format
//! (`path:line:text` with the path as searched, or `line:text` for a single file). Results are
//! sorted by path, so the same search always returns the same text. No process is spawned: two
//! spawns per grep cost about 110 ms locally and 345 ms in a container (harness_bench).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use grep_regex::RegexMatcher;
use grep_searcher::sinks::UTF8;
use grep_searcher::{BinaryDetection, SearcherBuilder};
use ignore::overrides::OverrideBuilder;
use ignore::WalkBuilder;

pub(crate) struct SearchOutput {
    pub(crate) hits: Vec<String>,
    pub(crate) total_hits: usize,
    pub(crate) skipped: usize,
}

fn path_prefix_may_match(path: &Path, prefix: &Path) -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let mut pi = path.components();
        let mut pr = prefix.components();
        loop {
            match (pi.next(), pr.next()) {
                (_, None) => return true,
                (None, Some(_)) => return false,
                (Some(a), Some(b)) => {
                    if !a.as_os_str().eq_ignore_ascii_case(b.as_os_str()) {
                        return false;
                    }
                }
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        path.starts_with(prefix)
    }
}

fn path_may_overlap_protected(real_path: &Path, protected: &[PathBuf]) -> bool {
    protected
        .iter()
        .any(|p| path_prefix_may_match(real_path, p) || path_prefix_may_match(p, real_path))
}

fn is_entry_protected(
    entry: &ignore::DirEntry,
    walk_base: &Path,
    real_base: &Path,
    base_overlaps: bool,
    protected: &[PathBuf],
) -> Result<bool, String> {
    if entry.file_name() == std::ffi::OsStr::new(".env") {
        return Ok(true);
    }
    if entry.path_is_symlink() || entry.file_type().is_none() {
        return crate::sandbox::is_protected_read_with(entry.path(), protected);
    }
    if !base_overlaps {
        return Ok(false);
    }
    match entry.path().strip_prefix(walk_base) {
        Ok(rel) => {
            let candidate = real_base.join(rel);
            if protected
                .iter()
                .any(|p| path_prefix_may_match(&candidate, p))
            {
                crate::sandbox::is_protected_read_with(entry.path(), protected)
            } else {
                Ok(false)
            }
        }
        Err(_) => crate::sandbox::is_protected_read_with(entry.path(), protected),
    }
}

/// Matching lines for `pattern` under `root.join(sub)`, at most `max`, filtered by `glob` (rg
/// `--glob` semantics) when non-empty. `Err` for an invalid pattern or glob.
pub fn grep_lines(
    root: &Path,
    sub: &str,
    pattern: &str,
    glob: &str,
    max: usize,
) -> Result<Vec<String>, String> {
    Ok(grep_lines_checked(root, sub, pattern, glob, max)?.hits)
}

pub(crate) fn grep_lines_checked(
    root: &Path,
    sub: &str,
    pattern: &str,
    glob: &str,
    max: usize,
) -> Result<SearchOutput, String> {
    let protected = crate::sandbox::protected_read_paths_cached()?;
    grep_lines_checked_with(root, sub, pattern, glob, max, protected)
}

pub(crate) fn grep_lines_checked_with(
    root: &Path,
    sub: &str,
    pattern: &str,
    glob: &str,
    max: usize,
    protected: Arc<Vec<PathBuf>>,
) -> Result<SearchOutput, String> {
    let matcher =
        RegexMatcher::new_line_matcher(pattern).map_err(|e| format!("invalid pattern: {e}"))?;
    let base = root.join(sub);
    let mut searcher = SearcherBuilder::new()
        .line_number(true)
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .build();
    let mut out = Vec::new();

    if base.is_file() {
        if crate::sandbox::is_protected_read_with(&base, &protected)? {
            return Ok(SearchOutput {
                hits: Vec::new(),
                total_hits: 0,
                skipped: 1,
            });
        }
        let mut total_hits = 0usize;
        let _ = searcher.search_path(
            &matcher,
            &base,
            UTF8(|n, line| {
                total_hits += 1;
                if out.len() < max {
                    out.push(format!("{n}:{}", line.trim_end_matches(['\n', '\r'])));
                }
                Ok(true)
            }),
        );
        return Ok(SearchOutput {
            hits: out,
            total_hits,
            skipped: 0,
        });
    }

    let real_base = crate::sandbox::resolve_real_path(&base)?;
    let base_overlaps = path_may_overlap_protected(&real_base, &protected);
    let walk_base_filter = base.clone();
    let real_base_filter = real_base;

    let skipped = Arc::new(AtomicUsize::new(0));
    let walk_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let protected_filter = Arc::clone(&protected);
    let skipped_filter = Arc::clone(&skipped);
    let err_filter = Arc::clone(&walk_err);

    let mut walk = WalkBuilder::new(&base);
    let overrides = if !glob.is_empty() {
        let mut ob = OverrideBuilder::new(&base);
        ob.add(glob).map_err(|e| format!("invalid glob: {e}"))?;
        let built = ob.build().map_err(|e| format!("invalid glob: {e}"))?;
        walk.overrides(built.clone());
        Some(built)
    } else {
        None
    };
    walk.hidden(false)
        .follow_links(false)
        .sort_by_file_path(|a, b| a.cmp(b));
    walk.filter_entry(move |e| {
        if e.depth() == 0 {
            return true;
        }
        if err_filter
            .lock()
            .unwrap_or_else(|er| er.into_inner())
            .is_some()
        {
            return false;
        }
        match is_entry_protected(
            e,
            &walk_base_filter,
            &real_base_filter,
            base_overlaps,
            &protected_filter,
        ) {
            Ok(true) => {
                skipped_filter.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            Ok(false) => {}
            Err(err) => {
                let mut slot = err_filter.lock().unwrap_or_else(|er| er.into_inner());
                if slot.is_none() {
                    *slot = Some(err);
                }
                return false;
            }
        }
        if e.file_name().as_encoded_bytes().starts_with(b".") {
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            let whitelisted = overrides
                .as_ref()
                .is_some_and(|ov| ov.matched(e.path(), is_dir).is_whitelist());
            if !whitelisted {
                return false;
            }
        }
        true
    });
    let mut total_hits = 0usize;
    for entry in walk.build() {
        if let Some(err) = walk_err.lock().unwrap_or_else(|er| er.into_inner()).clone() {
            return Err(err);
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = entry.path().strip_prefix(&base).unwrap_or(entry.path());
        let shown = if sub == "." {
            format!("./{}", rel.display())
        } else {
            format!("{}/{}", sub.trim_end_matches('/'), rel.display())
        };
        let _ = searcher.search_path(
            &matcher,
            entry.path(),
            UTF8(|n, line| {
                total_hits += 1;
                if out.len() < max {
                    out.push(format!(
                        "{shown}:{n}:{}",
                        line.trim_end_matches(['\n', '\r'])
                    ));
                }
                Ok(true)
            }),
        );
    }
    if let Some(err) = walk_err.lock().unwrap_or_else(|er| er.into_inner()).take() {
        return Err(err);
    }
    Ok(SearchOutput {
        hits: out,
        total_hits,
        skipped: skipped.load(Ordering::Relaxed),
    })
}

fn normalize_glob_pattern(pattern: &str) -> Option<&str> {
    if pattern.is_empty()
        || pattern.starts_with('/')
        || pattern.contains("$(")
        || pattern.contains([';', '\'', '`', '\n', '\r', '\0'])
    {
        return None;
    }
    let mut normalized = pattern;
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest;
    }
    normalized = normalized.trim_end_matches('/');
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.split('/').any(|c| c == "." || c == "..")
    {
        return None;
    }
    Some(normalized)
}

/// The glob matcher shared by local and container globs. Normalizes benign leading `./`
/// prefixes and trailing `/`, and returns `None` for empty, absolute, `..`, invalid-syntax,
/// or shell-metacharacter patterns.
fn glob_matcher(pattern: &str) -> Option<globset::GlobMatcher> {
    let normalized = normalize_glob_pattern(pattern)?;
    Some(
        globset::GlobBuilder::new(normalized)
            .literal_separator(true)
            .backslash_escape(true)
            .build()
            .ok()?
            .compile_matcher(),
    )
}

pub(crate) fn is_valid_glob_pattern(pattern: &str) -> bool {
    glob_matcher(pattern).is_some()
}

fn is_meta(s: &str) -> bool {
    s.contains(['*', '?', '[', '{'])
}

/// Paths under `root` matching a glob, fd/ripgrep style: `.gitignore`d files (in a git
/// repository), `.ignore` rules and `.git` are skipped; other dotfiles are kept; `**` crosses
/// directories; directories match too; symlinks are not followed. Sorted bytewise, at most `max`.
/// `None` for patterns not handled here. A bash `**` walked `target/` and `node_modules`: 273 ms
/// for `**/*.rs` at a Rust repository's root, and results full of build artefacts.
pub fn glob_paths(root: &Path, pattern: &str, max: usize) -> Option<Vec<String>> {
    glob_paths_checked(root, pattern, max)
        .ok()
        .flatten()
        .map(|res| res.hits)
}

pub(crate) fn glob_paths_checked(
    root: &Path,
    pattern: &str,
    max: usize,
) -> Result<Option<SearchOutput>, String> {
    let protected = crate::sandbox::protected_read_paths_cached()?;
    glob_paths_checked_with(root, pattern, max, protected)
}

pub(crate) fn glob_paths_checked_with(
    root: &Path,
    pattern: &str,
    max: usize,
    protected: Arc<Vec<PathBuf>>,
) -> Result<Option<SearchOutput>, String> {
    let Some(normalized) = normalize_glob_pattern(pattern) else {
        return Ok(None);
    };
    let Some(matcher) = glob_matcher(normalized) else {
        return Ok(None);
    };
    if !is_meta(normalized) {
        let candidate = root.join(normalized);
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(Some(SearchOutput {
                    hits: Vec::new(),
                    total_hits: 0,
                    skipped: 0,
                }));
            }
            Err(e) => return Err(format!("cannot stat {}: {e}", candidate.display())),
        }
        if crate::sandbox::is_protected_read_with(&candidate, &protected)? {
            return Ok(Some(SearchOutput {
                hits: Vec::new(),
                total_hits: 0,
                skipped: 1,
            }));
        }
        let hits = if candidate.exists() {
            vec![normalized.to_string()]
        } else {
            Vec::new()
        };
        let total_hits = hits.len();
        return Ok(Some(SearchOutput {
            hits,
            total_hits,
            skipped: 0,
        }));
    }
    let comps: Vec<&str> = normalized.split('/').collect();
    let lit = comps[..comps.len() - 1]
        .iter()
        .take_while(|c| !is_meta(c))
        .count();
    let base = comps[..lit]
        .iter()
        .fold(root.to_path_buf(), |p, c| p.join(c));
    match std::fs::symlink_metadata(&base) {
        Ok(_) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Some(SearchOutput {
                hits: Vec::new(),
                total_hits: 0,
                skipped: 0,
            }));
        }
        Err(e) => return Err(format!("cannot stat {}: {e}", base.display())),
    }
    if lit > 0 && crate::sandbox::is_protected_read_with(&base, &protected)? {
        return Ok(Some(SearchOutput {
            hits: Vec::new(),
            total_hits: 0,
            skipped: 1,
        }));
    }
    if !base.is_dir() {
        return Ok(Some(SearchOutput {
            hits: Vec::new(),
            total_hits: 0,
            skipped: 0,
        }));
    }
    let real_base = crate::sandbox::resolve_real_path(&base)?;
    let base_overlaps = path_may_overlap_protected(&real_base, &protected);
    let walk_base_filter = base.clone();
    let real_base_filter = real_base;

    let skipped = Arc::new(AtomicUsize::new(0));
    let walk_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let protected_filter = Arc::clone(&protected);
    let skipped_filter = Arc::clone(&skipped);
    let err_filter = Arc::clone(&walk_err);

    let mut walk = WalkBuilder::new(&base);
    walk.hidden(false)
        .follow_links(false)
        .filter_entry(move |e| {
            if e.depth() == 0 {
                return true;
            }
            if e.file_name() == ".git" {
                return false;
            }
            if err_filter
                .lock()
                .unwrap_or_else(|er| er.into_inner())
                .is_some()
            {
                return false;
            }
            match is_entry_protected(
                e,
                &walk_base_filter,
                &real_base_filter,
                base_overlaps,
                &protected_filter,
            ) {
                Ok(true) => {
                    skipped_filter.fetch_add(1, Ordering::Relaxed);
                    false
                }
                Ok(false) => true,
                Err(err) => {
                    let mut slot = err_filter.lock().unwrap_or_else(|er| er.into_inner());
                    if slot.is_none() {
                        *slot = Some(err);
                    }
                    false
                }
            }
        });
    if !normalized.contains("**") {
        walk.max_depth(Some(comps.len() - lit));
    }
    let mut hits: Vec<String> = Vec::new();
    for entry in walk.build() {
        if let Some(err) = walk_err.lock().unwrap_or_else(|er| er.into_inner()).clone() {
            return Err(err);
        }
        let Ok(e) = entry else { continue };
        if e.depth() == 0 {
            continue;
        }
        let Ok(rel) = e.path().strip_prefix(root) else {
            continue;
        };
        if matcher.is_match(rel) {
            hits.push(rel.to_string_lossy().into_owned());
        }
    }
    if let Some(err) = walk_err.lock().unwrap_or_else(|er| er.into_inner()).take() {
        return Err(err);
    }
    hits.sort();
    let total_hits = hits.len();
    hits.truncate(max);
    Ok(Some(SearchOutput {
        hits,
        total_hits,
        skipped: skipped.load(Ordering::Relaxed),
    }))
}

pub(crate) fn glob_filter_with_total(
    listing: &str,
    pattern: &str,
    max: usize,
) -> Option<SearchOutput> {
    let matcher = glob_matcher(pattern)?;
    let mut candidates = std::collections::BTreeSet::new();
    for line in listing.lines().map(str::trim_end).filter(|l| !l.is_empty()) {
        let mut p = Path::new(line);
        candidates.insert(line.to_string());
        while let Some(parent) = p.parent() {
            if parent.as_os_str().is_empty() {
                break;
            }
            candidates.insert(parent.to_string_lossy().into_owned());
            p = parent;
        }
    }
    let mut hits: Vec<String> = candidates
        .into_iter()
        .filter(|c| matcher.is_match(Path::new(c)))
        .collect();
    let total_hits = hits.len();
    hits.truncate(max);
    Some(SearchOutput {
        hits,
        total_hits,
        skipped: 0,
    })
}

/// Paths from a newline-separated file listing (e.g. `git ls-files`) matching a glob, with the
/// listed files' ancestor directories as candidates too, so `src/*` still shows `src/deep`. The
/// container route: one command lists the repository, matching happens here with the same rules
/// as [`glob_paths`]. Sorted bytewise, at most `max`. `None` for patterns not handled here.
pub fn glob_filter(listing: &str, pattern: &str, max: usize) -> Option<Vec<String>> {
    glob_filter_with_total(listing, pattern, max).map(|res| res.hits)
}
