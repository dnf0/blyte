//! Scope checks for `blyte review`.
//!
//! Flags files changed that the task text never mentions when the task has a
//! files section, commit subjects not matching what the task specified, host
//! commands, outside reads, and non-verified outcomes.

const IGNORED_LOCKFILES: &[&str] = &[
    "Cargo.lock",
    "uv.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "poetry.lock",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checks {
    pub flags: Vec<String>,
}

/// Files changed by the run that the task text never mentions.
/// A file counts as mentioned when the task text contains its full repo-relative path,
/// or its file name (last path component), anywhere (code spans, prose, lists).
/// Ignored (never flagged): Cargo.lock, uv.lock, package-lock.json, pnpm-lock.yaml, yarn.lock, poetry.lock.
pub fn unmentioned_files(task: &str, changed: &[String]) -> Vec<String> {
    changed
        .iter()
        .filter(|path| {
            if path.is_empty() {
                return false;
            }
            let file_name = std::path::Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(path.as_str());

            if IGNORED_LOCKFILES.contains(&file_name) || IGNORED_LOCKFILES.contains(&path.as_str())
            {
                return false;
            }

            let mentioned =
                task.contains(path.as_str()) || (!file_name.is_empty() && task.contains(file_name));
            !mentioned
        })
        .cloned()
        .collect()
}

/// Commit subjects (first lines) that do not appear verbatim in the task text.
/// Returns them in the order given. If the task text contains no line starting with
/// "commit" or "Commit" (case-insensitive word "commit" anywhere in a heading or line), return empty:
/// the task did not specify a message.
pub fn unexpected_subjects(task: &str, subjects: &[String]) -> Vec<String> {
    if !specifies_commit(task) {
        return Vec::new();
    }
    subjects
        .iter()
        .filter(|s| !task.contains(s.as_str()))
        .cloned()
        .collect()
}

fn specifies_commit(task: &str) -> bool {
    for line in task.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') && contains_word_commit(trimmed) {
            return true;
        }
        let stripped = trimmed.trim_start_matches(|c: char| {
            c.is_whitespace()
                || c == '*'
                || c == '-'
                || c == '_'
                || c == '>'
                || c == '`'
                || c == '#'
        });
        if stripped.to_lowercase().starts_with("commit")
            || stripped.to_lowercase().contains("commit message")
        {
            return true;
        }
    }
    false
}

fn contains_word_commit(s: &str) -> bool {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "commit" || w == "commits")
}

fn sanitize_flag(flag: String) -> String {
    let single_line = flag.lines().next().unwrap_or("").to_string();
    if single_line.chars().count() > 200 {
        single_line.chars().take(200).collect()
    } else {
        single_line
    }
}

/// Returns whether the task has a files section listing the files it may change.
pub fn task_lists_files(task: &str) -> bool {
    task.lines().any(|line| {
        let stripped = line
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '#' | '*' | '-' | '_'));
        let Some(prefix) = stripped.as_bytes().get(..5) else {
            return false;
        };
        if !prefix.eq_ignore_ascii_case(b"files") {
            return false;
        }
        matches!(
            stripped[5..].chars().next(),
            None | Some(':' | '*' | '_' | '.' | ' ')
        )
    })
}

fn is_unnamed_files_flag(flag: &str) -> bool {
    flag.starts_with("files not named in the task")
}

/// Returns whether a verified run should receive a fresh model review.
pub fn should_run_model_review(
    flags: &[String],
    task_text: Option<&str>,
    risky_matches: &[String],
    fallback_candidates: usize,
) -> bool {
    if fallback_candidates > 0 || !risky_matches.is_empty() {
        return true;
    }
    let lists_files = task_text.is_some_and(task_lists_files);
    flags
        .iter()
        .any(|f| lists_files || !is_unnamed_files_flag(f))
}

/// Result of matching a run's review flags against configured `[surface] auto_accept_flags`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoAcceptMatch {
    /// Concrete advisory categories matched by the run's flags, in deterministic order.
    pub matched_categories: Vec<crate::config::AutoAcceptFlag>,
}

impl AutoAcceptMatch {
    /// Formats the auditable verdict note recorded when a run is auto-accepted via explicit
    /// `[surface] auto_accept_flags`.
    pub fn verdict_note(&self, flags: &[String]) -> String {
        self.verdict_note_for_origin(flags, crate::config::AutoAcceptOrigin::Configured)
    }

    /// Formats the auditable verdict note recorded when a run is auto-accepted, indicating whether
    /// it came from explicit `[surface] auto_accept_flags` or the Auto-mode advisory default.
    pub fn verdict_note_for_origin(
        &self,
        flags: &[String],
        origin: crate::config::AutoAcceptOrigin,
    ) -> String {
        let categories: Vec<&str> = self.matched_categories.iter().map(|c| c.as_str()).collect();
        let prefix = match origin {
            crate::config::AutoAcceptOrigin::Configured => {
                "auto-accepted via [surface] auto_accept_flags"
            }
            crate::config::AutoAcceptOrigin::AutoModeDefault => {
                "auto-accepted in Auto mode (advisory)"
            }
        };
        if flags.is_empty() {
            format!("{prefix}: [{}]", categories.join(", "))
        } else {
            format!("{prefix}: {} [{}]", flags.join("; "), categories.join(", "))
        }
    }
}

/// Returns the advisory categories required to auto-accept a single review flag, or `None` if the
/// flag represents a hard security/integrity check, an error, or an unrecognized flag (fail closed).
pub fn classify_advisory_flag(
    flag: &str,
    model_review: Option<&crate::model_review::ModelReviewResult>,
) -> Option<Vec<crate::config::AutoAcceptFlag>> {
    use crate::config::AutoAcceptFlag;

    if flag.starts_with("refused reads:") {
        return Some(vec![AutoAcceptFlag::RefusedReads]);
    }
    if flag.starts_with("fallbacks added:") || flag.starts_with("possible fallbacks added:") {
        return Some(vec![AutoAcceptFlag::Fallbacks]);
    }
    if flag.starts_with("comments added (") {
        return Some(vec![AutoAcceptFlag::Comments]);
    }
    if flag
        .split_once(" host command(s):")
        .is_some_and(|(count, _)| !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()))
    {
        return Some(vec![AutoAcceptFlag::HostCommands]);
    }
    if flag.starts_with("model review (") {
        if let Some(mr) = model_review {
            if mr.is_failed() || mr.concerns.is_empty() {
                return None;
            }
            let mut required = std::collections::BTreeSet::new();
            for concern in &mr.concerns {
                match concern.severity.as_str() {
                    "low" => {
                        required.insert(AutoAcceptFlag::ModelReviewLow);
                    }
                    "medium" => {
                        required.insert(AutoAcceptFlag::ModelReviewMedium);
                    }
                    _ => return None,
                }
            }
            return Some(required.into_iter().collect());
        }
        if let Some(rest) = flag.strip_prefix("model review (1 concern): ") {
            if rest.starts_with("[low] ") {
                return Some(vec![AutoAcceptFlag::ModelReviewLow]);
            }
            if rest.starts_with("[medium] ") {
                return Some(vec![AutoAcceptFlag::ModelReviewMedium]);
            }
        }
        return None;
    }
    None
}

/// Returns `Some(AutoAcceptMatch)` when `flags` is non-empty and every flag is covered by the
/// configured `allowed` advisory categories; returns `None` if `flags` or `allowed` is empty, if
/// the stored model review failed, or if any flag is not covered (fail closed).
pub fn match_auto_accept_flags(
    flags: &[String],
    model_review: Option<&crate::model_review::ModelReviewResult>,
    allowed: &std::collections::BTreeSet<crate::config::AutoAcceptFlag>,
) -> Option<AutoAcceptMatch> {
    if flags.is_empty() || allowed.is_empty() {
        return None;
    }
    if let Some(mr) = model_review {
        if mr.is_failed() {
            return None;
        }
    }
    let mut matched = std::collections::BTreeSet::new();
    for flag in flags {
        let required = classify_advisory_flag(flag, model_review)?;
        if required.is_empty() || !required.iter().all(|cat| allowed.contains(cat)) {
            return None;
        }
        matched.extend(required);
    }
    Some(AutoAcceptMatch {
        matched_categories: matched.into_iter().collect(),
    })
}

/// Build the flags list. Each flag is one line of at most 200 characters.
pub fn build(
    task: Option<&str>,
    changed: &[String],
    subjects: &[String],
    host_cmds: usize,
    outside_reads: usize,
    outcome: Option<&str>,
) -> Checks {
    let mut flags = Vec::new();

    if task.is_none() {
        flags.push("task file not found: scope not checked".to_string());
    }

    if let Some(outc) = outcome {
        if outc != "verified" {
            flags.push(format!("outcome {outc}: review in depth"));
        }
    }

    if changed.is_empty() {
        flags.push("no files changed".to_string());
    }

    if let Some(t) = task {
        if task_lists_files(t) {
            let unmentioned = unmentioned_files(t, changed);
            if !unmentioned.is_empty() {
                let msg = if unmentioned.len() <= 10 {
                    format!("files not named in the task: {}", unmentioned.join(", "))
                } else {
                    let first_10 = &unmentioned[..10];
                    let more = unmentioned.len() - 10;
                    format!(
                        "files not named in the task: {}, … (+{more} more)",
                        first_10.join(", ")
                    )
                };
                flags.push(msg);
            }
        }

        let unexpected = unexpected_subjects(t, subjects);
        for subj in unexpected {
            // The fix round's commit is asked for by blyte, not by the task.
            if subj == crate::fix_round::COMMIT_MESSAGE
                || subj == crate::fix_round::CONCERNS_COMMIT_MESSAGE
            {
                continue;
            }
            flags.push(format!("commit message not in the task: {subj}"));
        }
    }

    if host_cmds > 0 {
        flags.push(format!("{host_cmds} host command(s): see == host commands"));
    }

    if outside_reads > 0 {
        flags.push(format!(
            "{outside_reads} read(s) outside the repository: see == reads outside the repository"
        ));
    }

    let flags = flags.into_iter().map(sanitize_flag).collect();
    Checks { flags }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unmentioned_files() {
        let task = "Mentions `src/a.rs` by path and `b.rs` by name only";
        let changed = vec![
            "src/a.rs".to_string(),
            "src/x/b.rs".to_string(),
            "src/c.rs".to_string(),
            "Cargo.lock".to_string(),
        ];
        assert_eq!(unmentioned_files(task, &changed), vec!["src/c.rs"]);
    }

    #[test]
    fn test_unexpected_subjects() {
        let task = "Commit message: `feat: add x`";
        let subjects = vec!["feat: add x".to_string(), "fix: y".to_string()];
        assert_eq!(unexpected_subjects(task, &subjects), vec!["fix: y"]);
    }

    #[test]
    fn test_unexpected_subjects_no_commit() {
        let task = "Just implement the feature and run the tests.";
        let subjects = vec!["feat: add x".to_string(), "fix: y".to_string()];
        assert!(unexpected_subjects(task, &subjects).is_empty());
    }

    #[test]
    fn test_build_does_not_flag_the_fix_round_commit() {
        let task = "Commit message: `feat: add x`";
        let subjects = vec![
            "feat: add x".to_string(),
            crate::fix_round::COMMIT_MESSAGE.to_string(),
            crate::fix_round::CONCERNS_COMMIT_MESSAGE.to_string(),
            "fix: y".to_string(),
        ];
        let checks = build(Some(task), &[], &subjects, 0, 0, Some("verified"));
        let about_commits: Vec<&String> = checks
            .flags
            .iter()
            .filter(|f| f.starts_with("commit message not in the task"))
            .collect();
        assert_eq!(
            about_commits,
            vec!["commit message not in the task: fix: y"]
        );
    }

    #[test]
    fn test_build_none_task() {
        let checks = build(None, &[], &[], 0, 0, None);
        assert_eq!(
            checks.flags.first().map(|s| s.as_str()),
            Some("task file not found: scope not checked")
        );
    }

    #[test]
    fn test_build_outcome_gate_failed() {
        let checks = build(
            Some("mentions a.rs"),
            &["a.rs".to_string()],
            &[],
            0,
            0,
            Some("gate_failed"),
        );
        assert!(checks
            .flags
            .contains(&"outcome gate_failed: review in depth".to_string()));
    }

    #[test]
    fn test_build_12_unmentioned_files() {
        let changed: Vec<String> = (0..12).map(|i| format!("f{i}.rs")).collect();
        let checks = build(Some("Files: other.rs"), &changed, &[], 0, 0, None);
        assert_eq!(checks.flags.len(), 1);
        let flag = &checks.flags[0];
        for i in 0..10 {
            assert!(flag.contains(&format!("f{i}.rs")));
        }
        assert!(!flag.contains("f10.rs"));
        assert!(!flag.contains("f11.rs"));
        assert!(flag.contains("(+2 more)"));
    }

    #[test]
    fn test_build_clean() {
        let task = "Files: `src/a.rs`\nCommit message: `feat: x`";
        let changed = vec!["src/a.rs".to_string()];
        let subjects = vec!["feat: x".to_string()];
        let checks = build(Some(task), &changed, &subjects, 0, 0, Some("verified"));
        assert!(checks.flags.is_empty());
    }

    #[test]
    fn test_build_host_cmds() {
        let checks = build(Some(""), &[], &[], 2, 0, None);
        assert!(checks
            .flags
            .contains(&"2 host command(s): see == host commands".to_string()));
    }

    #[test]
    fn test_ignored_lockfiles() {
        let task = "no files mentioned";
        let changed = vec![
            "Cargo.lock".to_string(),
            "uv.lock".to_string(),
            "package-lock.json".to_string(),
            "pnpm-lock.yaml".to_string(),
            "yarn.lock".to_string(),
            "poetry.lock".to_string(),
        ];
        assert!(unmentioned_files(task, &changed).is_empty());
    }

    #[test]
    fn test_build_outside_reads() {
        let checks = build(Some(""), &[], &[], 0, 3, None);
        assert!(checks.flags.contains(
            &"3 read(s) outside the repository: see == reads outside the repository".to_string()
        ));
    }

    #[test]
    fn test_task_lists_files_examples() {
        for case in [
            "## Files",
            "**Files.** a.rs",
            "- **Files**: a.rs",
            "Files to change:",
            "files:",
            "  __Files__\n- src/a.rs",
        ] {
            assert!(task_lists_files(case), "expected true for {case:?}");
        }

        for case in [
            "Filesystem notes",
            "The files are…",
            "Update src/a.rs to handle empty input.",
            "",
        ] {
            assert!(!task_lists_files(case), "expected false for {case:?}");
        }
    }

    #[test]
    fn test_no_files_section_skips_unmentioned_files_check() {
        let task = "Update `src/a.rs` to handle empty input.";
        let changed = vec!["src/a.rs".to_string(), "src/b.rs".to_string()];
        let checks = build(Some(task), &changed, &[], 0, 0, Some("verified"));
        assert!(
            checks
                .flags
                .iter()
                .all(|f| !f.starts_with("files not named in the task")),
            "{:?}",
            checks.flags
        );
        assert!(checks.flags.is_empty(), "{:?}", checks.flags);
        assert!(!should_run_model_review(&checks.flags, Some(task), &[], 0));
    }

    #[test]
    fn test_files_section_flags_only_unmentioned_files() {
        let task = "## Files\n- `src/a.rs`\n\nUpdate `src/a.rs` to handle empty input.";
        let changed = vec!["src/a.rs".to_string(), "src/b.rs".to_string()];
        let checks = build(Some(task), &changed, &[], 0, 0, Some("verified"));
        assert_eq!(
            checks.flags,
            vec!["files not named in the task: src/b.rs".to_string()]
        );
        assert!(should_run_model_review(&checks.flags, Some(task), &[], 0));
    }

    #[test]
    fn test_no_files_section_still_reviews_fallback_candidates() {
        let task = "Update `src/a.rs` to handle empty input.";
        let changed = vec!["src/a.rs".to_string(), "src/b.rs".to_string()];
        let checks = build(Some(task), &changed, &[], 0, 0, Some("verified"));
        assert!(checks.flags.is_empty());
        assert!(should_run_model_review(&checks.flags, Some(task), &[], 1));
    }

    #[test]
    fn test_match_auto_accept_flags_advisory_and_hard_flags() {
        use crate::config::{resolve_auto_accept_flags, AutoAcceptFlag};
        use crate::model_review::{Concern, ModelReviewResult};

        let advisory = resolve_auto_accept_flags(&["advisory".to_string()]).unwrap();
        let empty = resolve_auto_accept_flags(&[]).unwrap();

        let refused = vec![
            "refused reads: 2 (outside the workspace and --allow-read): /etc/hosts, /tmp/x"
                .to_string(),
        ];
        assert!(match_auto_accept_flags(&refused, None, &empty).is_none());
        let matched = match_auto_accept_flags(&refused, None, &advisory).expect("refused reads");
        assert_eq!(
            matched.matched_categories,
            vec![AutoAcceptFlag::RefusedReads]
        );
        assert!(matched
            .verdict_note(&refused)
            .starts_with("auto-accepted via [surface] auto_accept_flags:"));
        assert!(matched
            .verdict_note_for_origin(&refused, crate::config::AutoAcceptOrigin::AutoModeDefault)
            .starts_with("auto-accepted in Auto mode (advisory):"));

        let all_advisory_flags = vec![
            "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts".to_string(),
            "fallbacks added: 1 (src/lib.rs:10)".to_string(),
            "possible fallbacks added: 2 (not judged: no review)".to_string(),
            "comments added (1): src/lib.rs:5: remove them, and check what each one was covering for"
                .to_string(),
            "2 host command(s): see == host commands".to_string(),
            "model review (2 concerns): [medium] src/a.rs:10 minor issue (and 1 more)".to_string(),
        ];
        let mr_low_med = ModelReviewResult::ok(
            "test-model".to_string(),
            None,
            vec![
                Concern {
                    file: "src/a.rs".to_string(),
                    line: Some(10),
                    severity: "medium".to_string(),
                    text: "minor issue".to_string(),
                },
                Concern {
                    file: "src/b.rs".to_string(),
                    line: Some(20),
                    severity: "low".to_string(),
                    text: "nit".to_string(),
                },
            ],
        );
        let matched_all =
            match_auto_accept_flags(&all_advisory_flags, Some(&mr_low_med), &advisory)
                .expect("all advisory flags covered");
        assert_eq!(
            matched_all.matched_categories,
            AutoAcceptFlag::ALL_ADVISORY.to_vec()
        );

        let only_medium = resolve_auto_accept_flags(&["model_review_medium".to_string()]).unwrap();
        assert!(
            match_auto_accept_flags(
                &[mr_low_med.flag().unwrap()],
                Some(&mr_low_med),
                &only_medium
            )
            .is_none(),
            "low + medium concerns require both categories"
        );

        let mr_with_high = ModelReviewResult::ok(
            "test-model".to_string(),
            None,
            vec![
                Concern {
                    file: "src/a.rs".to_string(),
                    line: Some(10),
                    severity: "low".to_string(),
                    text: "nit".to_string(),
                },
                Concern {
                    file: "src/b.rs".to_string(),
                    line: Some(20),
                    severity: "high".to_string(),
                    text: "auth bypass".to_string(),
                },
            ],
        );
        assert!(
            match_auto_accept_flags(
                &[mr_with_high.flag().unwrap()],
                Some(&mr_with_high),
                &advisory
            )
            .is_none(),
            "high severity concern must never auto-accept even if listed after low"
        );

        let mr_failed = ModelReviewResult::failed(Some("test-model".to_string()), None, "timeout");
        assert!(
            match_auto_accept_flags(&[mr_failed.flag().unwrap()], Some(&mr_failed), &advisory)
                .is_none(),
            "failed model review must never auto-accept"
        );

        assert!(
            match_auto_accept_flags(
                &["model review (1 concern): [medium] src/a.rs:3 check edge case".to_string()],
                None,
                &only_medium
            )
            .is_some(),
            "single-concern medium flag without structured model_review matches model_review_medium"
        );
        assert!(
            match_auto_accept_flags(
                &[
                    "model review (2 concerns): [medium] src/a.rs:3 check edge case (and 1 more)"
                        .to_string()
                ],
                None,
                &advisory
            )
            .is_none(),
            "multi-concern flag without structured model_review must fail closed"
        );

        for hard_flag in [
            "1 read(s) outside the repository: see == reads outside the repository",
            "the gate may have run in an environment from outside the worktree: 1 command(s), first: cp ../venv .",
            "outside-env check not run: missing worktree",
            "files not named in the task: src/secret.rs",
            "commit message not in the task: chore: unexpected",
            "model review (1 concern): [high] src/auth.rs:12 skips signature check",
            "model review failed: backend timeout",
            "model review unreadable: invalid json",
            "comment check not run: git error",
            "risky path check not run: invalid glob",
            "task file not found: scope not checked",
            "outcome gate_failed: review in depth",
            "no files changed",
            "fix round made no change",
            "fix round did not pass: gate_failed",
            "quote check failed (1 problem(s)): see == report",
            "gate left out: cargo test (disabled)",
            "unknown future flag",
        ] {
            assert!(
                match_auto_accept_flags(&[hard_flag.to_string()], None, &advisory).is_none(),
                "hard flag must never auto-accept: {hard_flag}"
            );
            assert!(
                match_auto_accept_flags(
                    &[
                        "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts"
                            .to_string(),
                        hard_flag.to_string()
                    ],
                    None,
                    &advisory
                )
                .is_none(),
                "advisory + hard flag must hold: {hard_flag}"
            );
        }
    }
}
