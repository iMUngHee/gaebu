//! `CONVENTIONS.md` keeps its promise that every rule names what enforces it,
//! and comments do not point at plans the repository does not contain.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

/// The names of the steps in `scripts/check.sh`.
fn steps(script: &str) -> BTreeSet<&str> {
    script
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("step "))
        .filter_map(|l| l.split_whitespace().next())
        .collect()
}

fn is_list_item(line: &str) -> bool {
    let digits = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let ordered = digits.len() < line.len();
    let rest = match digits.chars().next() {
        Some('-' | '*' | '+') if !ordered => &digits[1..],
        Some('.' | ')') if ordered => &digits[1..],
        _ => return false,
    };
    rest.is_empty() || rest.starts_with([' ', '\t'])
}

/// What is wrong with the rules of `document`; a rule is an unindented list
/// item and the lines that continue it.
fn untagged(document: &str, steps: &BTreeSet<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut rules: Vec<(usize, String)> = Vec::new();
    let mut open = false;
    for (number, line) in document.lines().enumerate().map(|(i, l)| (i + 1, l)) {
        if line.starts_with("```") || line.starts_with("~~~") || line.contains("<!--") {
            out.push(format!(
                "line {number}: a fence or an HTML comment could hide a rule"
            ));
        } else if is_list_item(line) {
            rules.push((number, line.to_owned()));
            open = true;
        } else if is_list_item(line.trim_start_matches([' ', '\t', '>'])) {
            out.push(format!("line {number}: write the rule as a top-level item"));
        } else if open && line.starts_with([' ', '\t']) {
            rules.last_mut().unwrap().1.push_str(line);
        } else {
            open = false;
        }
    }
    for (number, rule) in rules {
        let tag = rule
            .trim_end()
            .strip_suffix(']')
            .and_then(|r| r.rfind('[').map(|at| &r[at + 1..]));
        let problem = match tag.and_then(|t| t.split_once(": ")) {
            Some(("check", names)) => names
                .split(',')
                .map(str::trim)
                .find(|name| !steps.contains(name))
                .map(|name| format!("`{name}` is not a step of scripts/check.sh")),
            Some(("unchecked", reason)) => (reason.split_whitespace().count() < 2)
                .then(|| "say what a reviewer judges, in more than one word".to_owned()),
            _ => Some("end it with [check: <step>] or [unchecked: <what review judges>]".into()),
        };
        if let Some(problem) = problem {
            out.push(format!("CONVENTIONS.md line {number}: {problem}"));
        }
    }
    out
}

#[test]
fn every_rule_names_what_enforces_it() {
    let script = read("scripts/check.sh");
    let found = untagged(&read("CONVENTIONS.md"), &steps(&script));
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}

#[test]
fn a_rule_without_a_working_tag_is_caught() {
    let steps = BTreeSet::from(["fmt"]);
    for bad in [
        "- No tag.",
        "- Unknown step. [check: nothing]",
        "- One word. [unchecked: judgement]",
        "- Fine. [check: fmt]\n  - nested [check: fmt]",
        "> - quoted [check: fmt]",
        "1. Numbered without a tag",
        "<!-- - hidden -->",
    ] {
        assert!(!untagged(bad, &steps).is_empty(), "{bad}");
    }
    for good in [
        "- Tagged. [check: fmt]",
        "- Continued\n  here. [unchecked: review reads it]",
        "Prose - with a dash, and 3.5 seconds.",
    ] {
        assert_eq!(untagged(good, &steps), Vec::<String>::new(), "{good}");
    }
}

/// The comment on a line, whether it fills the line or ends it.
fn comment(line: &str) -> Option<&str> {
    let line = line.trim_start();
    if ["//", "#", "*", "/*"].iter().any(|c| line.starts_with(c)) {
        return Some(line);
    }
    // After an odd number of quotes the slashes are inside a string.
    line.match_indices(" // ")
        .find(|(at, _)| line[..*at].matches('"').count().is_multiple_of(2))
        .map(|(at, _)| &line[at..])
}

/// `#![allow]` with a reason passes clippy, and stays when it is not needed.
fn allows_for_a_whole_module(line: &str) -> bool {
    line.trim_start().starts_with("#![allow(")
}

/// A reference in a comment to a plan kept outside the repository.
fn cites_a_plan(line: &str) -> bool {
    let Some(line) = comment(line).map(str::to_lowercase) else {
        return false;
    };
    let numbered = |word: &str| {
        line.match_indices(word)
            .any(|(at, _)| line[at + word.len()..].starts_with(|c: char| c.is_ascii_digit()))
    };
    line.contains(".agents/")
        || line.contains("(plan ")
        || ["decision ", "decisions ", "phase ", "milestone "]
            .into_iter()
            .any(numbered)
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| ["rs", "ts", "tsx", "sh", "ps1"].iter().any(|x| e == *x))
        {
            out.push(path);
        }
    }
}

#[test]
fn no_line_cites_a_plan_or_allows_a_lint_for_a_module() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "tests", "mod/hooks", "mod/types", "scripts"] {
        sources(&root.join(dir), &mut files);
    }
    let mut found = Vec::new();
    for file in files {
        for (number, line) in std::fs::read_to_string(&file).unwrap().lines().enumerate() {
            let hint = if cites_a_plan(line) {
                "give the reason itself instead of citing a plan"
            } else if allows_for_a_whole_module(line) {
                "use #![expect(…, reason = …)], which fails once it is not needed"
            } else {
                continue;
            };
            found.push(format!(
                "{}:{}: {hint}",
                file.strip_prefix(root).unwrap().display(),
                number + 1
            ));
        }
    }
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}

#[test]
fn plan_citations_are_told_from_ordinary_comments() {
    for bad in [
        "// Storage (Decision 11a).",
        "    // see .agents/plans/x.md",
        "/// holds (plan gaebu-v0-2)",
        "# Phase 2 of the work",
        "let x = 1; // decision 5",
        "// Milestone 2 needs it.",
    ] {
        assert!(cites_a_plan(bad), "{bad}");
    }
    for good in [
        "// Decision rights belong to the assignee.",
        "// A plan_ref is optional.",
        "let path = \".agents/worktrees\";",
    ] {
        assert!(!cites_a_plan(good), "{good}");
    }
}

#[test]
fn a_module_wide_allow_is_told_from_an_expect() {
    assert!(allows_for_a_whole_module(
        "#![allow(clippy::print_stdout, reason = \"x\")]"
    ));
    assert!(!allows_for_a_whole_module(
        "#![expect(clippy::print_stdout, reason = \"x\")]"
    ));
}
