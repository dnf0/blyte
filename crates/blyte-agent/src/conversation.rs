use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::rules::{self, RULE_FILE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answers {
    Person,
    Nobody,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub source: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    pub process: Option<Part>,
    pub user: Option<Part>,
    pub repository: Option<Part>,
}

pub const DEFAULT_PROCESS_SOURCE: &str = "default (built in)";
pub const ANSWERS_PERSON: &str = "A person is reading your replies. A reply that ends with a question and calls no tool waits for their answer, which arrives as the next message.";
pub const ANSWERS_NOBODY: &str = "Nobody will answer during this run. It ends when you reply without calling a tool, so a question ends the run unanswered.";

pub fn user_rules_path() -> Option<PathBuf> {
    rules::user_rules_path()
}

pub fn user_rules_path_from(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    rules::user_rules_path_from(xdg, home)
}

pub fn repository_rules_path(root: &Path) -> PathBuf {
    root.join(RULE_FILE)
}

pub fn resolve_sources(
    user_path: Option<&Path>,
    root: &Path,
    default_process: Option<&str>,
) -> Sources {
    let process = default_process.map(|text| Part {
        source: DEFAULT_PROCESS_SOURCE.to_string(),
        text: text.trim().to_string(),
    });
    let user = rules::load_user_from(user_path).map(|r| Part {
        source: r.source.display().to_string(),
        text: r.text,
    });
    let repository = rules::load(root).map(|r| Part {
        source: r.source.display().to_string(),
        text: r.text,
    });
    Sources {
        process,
        user,
        repository,
    }
}

pub fn assemble(reference: &str, answers: Answers, sources: &Sources) -> String {
    let answers_line = match answers {
        Answers::Person => ANSWERS_PERSON,
        Answers::Nobody => ANSWERS_NOBODY,
    };
    let mut out = format!("## blyte reference\n{}\n\n", reference.trim());
    out.push_str(answers_line);
    out.push_str("\n\n");
    if let Some(part) = &sources.process {
        out.push_str(&format!(
            "## Process (from {})\n{}\n\n",
            part.source,
            part.text.trim()
        ));
    }
    if let Some(part) = &sources.user {
        out.push_str(&format!(
            "## User rules (from {})\n{}\n\n",
            part.source,
            part.text.trim()
        ));
    }
    if let Some(part) = &sources.repository {
        out.push_str(&format!(
            "## Repository rules (from {})\n{}\n\n",
            part.source,
            part.text.trim()
        ));
    }
    out
}

pub fn start_lines(sources: &Sources) -> [String; 2] {
    let user = sources.user.as_ref().map_or("none", |p| p.source.as_str());
    let repository = sources
        .repository
        .as_ref()
        .map_or("none", |p| p.source.as_str());
    [
        format!("user rules: {user}"),
        format!("repository rules: {repository}"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::MAX_RULES_CHARS;
    use std::ffi::OsStr;

    #[test]
    fn user_rules_path_prefers_xdg() {
        let p = user_rules_path_from(Some(OsStr::new("/xdg")), Some(OsStr::new("/home/u")));
        assert_eq!(p, Some(PathBuf::from("/xdg/blyte/AGENTS.md")));
    }

    #[test]
    fn user_rules_path_falls_back_to_home() {
        let p = user_rules_path_from(None, Some(OsStr::new("/home/u")));
        assert_eq!(p, Some(PathBuf::from("/home/u/.config/blyte/AGENTS.md")));
        let p2 = user_rules_path_from(Some(OsStr::new("")), Some(OsStr::new("/home/u")));
        assert_eq!(p2, p);
    }

    #[test]
    fn user_rules_path_none_without_either() {
        assert_eq!(user_rules_path_from(None, None), None);
    }

    #[test]
    fn user_rules_append_after_default_process_rather_than_replacing_it() {
        let tmp = tempfile::tempdir().unwrap();
        let user_path = tmp.path().join("AGENTS.md");
        std::fs::write(&user_path, "Personal rules.").unwrap();
        let root = tmp.path().join("repo");
        std::fs::create_dir(&root).unwrap();

        let sources = resolve_sources(Some(&user_path), &root, Some("Built-in default process."));
        assert_eq!(
            sources.process,
            Some(Part {
                source: DEFAULT_PROCESS_SOURCE.to_string(),
                text: "Built-in default process.".to_string(),
            })
        );
        assert_eq!(
            sources.user,
            Some(Part {
                source: user_path.display().to_string(),
                text: "Personal rules.".to_string(),
            })
        );
        assert_eq!(sources.repository, None);
    }

    #[test]
    fn empty_and_missing_rules_files_are_skipped_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let empty_user = tmp.path().join("user/AGENTS.md");
        std::fs::create_dir_all(empty_user.parent().unwrap()).unwrap();
        std::fs::write(&empty_user, "   \n\t\n").unwrap();
        let root = tmp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("AGENTS.md"), "\n  \n").unwrap();

        let sources = resolve_sources(Some(&empty_user), &root, Some("Default steps."));
        assert_eq!(sources.user, None);
        assert_eq!(sources.repository, None);
        assert!(sources.process.is_some());
    }

    #[test]
    fn oversized_rules_file_is_truncated_instead_of_failing() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_file = repository_rules_path(tmp.path());
        std::fs::write(&repo_file, "x".repeat(MAX_RULES_CHARS + 50)).unwrap();

        let sources = resolve_sources(None, tmp.path(), Some("Default process."));
        let repo = sources.repository.unwrap();
        assert!(
            repo.text
                .contains(&format!("[cut at {MAX_RULES_CHARS} characters;")),
            "{}",
            repo.text
        );
    }

    #[test]
    fn legacy_files_are_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join(".blyte")).unwrap();
        std::fs::create_dir_all(tmp.path().join(".claude")).unwrap();
        std::fs::write(tmp.path().join(".blyte/process.md"), "legacy process").unwrap();
        std::fs::write(tmp.path().join(".blyte/rules.md"), "legacy rules").unwrap();
        std::fs::write(tmp.path().join(".blyte/orchestrator.md"), "legacy orch").unwrap();
        std::fs::write(tmp.path().join(".claude/agy-rules.md"), "legacy agy").unwrap();

        let user_dir = tmp.path().join("cfg/blyte");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(user_dir.join("process.md"), "legacy user process").unwrap();
        std::fs::write(user_dir.join("orchestrator.md"), "legacy user orch").unwrap();
        let user_agents = user_dir.join("AGENTS.md");

        let sources = resolve_sources(Some(&user_agents), tmp.path(), Some("Default process."));
        assert_eq!(sources.user, None);
        assert_eq!(sources.repository, None);
    }

    #[test]
    fn assemble_orders_reference_answers_process_user_then_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let user_file = tmp.path().join("user_AGENTS.md");
        std::fs::write(&user_file, "USER_BODY").unwrap();
        let repo_dir = tmp.path().join("repo");
        std::fs::create_dir(&repo_dir).unwrap();
        let repo_file = repository_rules_path(&repo_dir);
        std::fs::write(&repo_file, "REPO_BODY").unwrap();

        let sources = resolve_sources(Some(&user_file), &repo_dir, Some("PROCESS_BODY"));
        let text = assemble("REF_BODY", Answers::Person, &sources);
        let expected = format!(
            "## blyte reference\nREF_BODY\n\n{ANSWERS_PERSON}\n\n\
             ## Process (from {DEFAULT_PROCESS_SOURCE})\nPROCESS_BODY\n\n\
             ## User rules (from {})\nUSER_BODY\n\n\
             ## Repository rules (from {})\nREPO_BODY\n\n",
            user_file.display(),
            repo_file.display()
        );
        assert_eq!(text, expected);

        let one_shot = assemble("REF_BODY", Answers::Nobody, &sources);
        assert!(one_shot.contains(ANSWERS_NOBODY));
        assert!(!one_shot.contains(ANSWERS_PERSON));
    }

    #[test]
    fn start_lines_name_user_and_repository_rules_or_none() {
        let empty = Sources {
            process: None,
            user: None,
            repository: None,
        };
        assert_eq!(
            start_lines(&empty),
            [
                "user rules: none".to_string(),
                "repository rules: none".to_string()
            ]
        );

        let full = Sources {
            process: Some(Part {
                source: DEFAULT_PROCESS_SOURCE.to_string(),
                text: String::new(),
            }),
            user: Some(Part {
                source: "/u/AGENTS.md".to_string(),
                text: String::new(),
            }),
            repository: Some(Part {
                source: "/r/AGENTS.md".to_string(),
                text: String::new(),
            }),
        };
        assert_eq!(
            start_lines(&full),
            [
                "user rules: /u/AGENTS.md".to_string(),
                "repository rules: /r/AGENTS.md".to_string()
            ]
        );
    }
}
