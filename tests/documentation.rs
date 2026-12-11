//! The links of the documentation: every relative link in a Markdown file of the source tree
//! leads to a file that exists, every `#anchor` to a heading of its page, and no public page
//! links to a file that stays private (`export-ignore` in `.gitattributes`). Links to
//! `https://github.com/dMopp/gamecore/blob/main/…` and `…/tree/main/…` are held to the same
//! rules, since they point at this tree once it is public. The pages of the website
//! (`website/content`) link the documentation as `/docs/NAME`, which is `docs/NAME.md`.
//!
//! The rule for anchors is GitHub's: the heading in lower case, every character that is not a
//! letter, a digit, a space, `-` or `_` left out, spaces turned into hyphens, and `-1`, `-2` …
//! appended to a heading that occurs more than once on a page.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

const REPOSITORY: &str = "https://github.com/dMopp/gamecore/";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every Markdown file below `dir`, without build output, the crates a package build puts into
/// the tree (`vendor` for the RPM, `debian/cargo-home` for the DEB) and hidden directories
/// other than `.github` (worktrees of other branches live in `.claude`).
fn markdown_files(dir: &Path, found: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if ["target", "vendor", "cargo-home"].contains(&name.as_str())
                || (name.starts_with('.') && name != ".github")
            {
                continue;
            }
            markdown_files(&path, found);
        } else if name.ends_with(".md") {
            found.push(path);
        }
    }
}

/// The lines of a Markdown text outside fenced code blocks, with inline code taken out, each
/// with its line number.
fn prose(markdown: &str) -> Vec<(usize, String)> {
    let mut lines = Vec::new();
    let mut fence = false;
    for (number, line) in markdown.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        let mut text = String::new();
        let mut code = false;
        for c in line.chars() {
            if c == '`' {
                code = !code;
            } else if !code {
                text.push(c);
            }
        }
        lines.push((number + 1, text));
    }
    lines
}

/// The anchors of a page: one per heading, and the ids of `<a id="…">` / `<a name="…">`.
fn anchors(markdown: &str) -> BTreeSet<String> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut found = BTreeSet::new();
    let mut fence = false;
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        if let Some(heading) = line.strip_prefix('#') {
            let heading = heading.trim_start_matches('#');
            if !heading.starts_with(' ') {
                continue;
            }
            let slug: String = heading
                .trim()
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                .map(|c| if c == ' ' { '-' } else { c })
                .collect();
            let count = seen.entry(slug.clone()).or_insert(0);
            found.insert(if *count == 0 {
                slug.clone()
            } else {
                format!("{slug}-{count}")
            });
            *count += 1;
        }
        for attribute in ["<a id=\"", "<a name=\""] {
            let mut rest = line;
            while let Some(start) = rest.find(attribute) {
                rest = &rest[start + attribute.len()..];
                if let Some(end) = rest.find('"') {
                    found.insert(rest[..end].to_string());
                }
            }
        }
    }
    found
}

/// The link targets of a line: `[text](target)`, `![alt](target)`, and `[name]: target`.
fn targets(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find("](") {
        rest = &rest[start + 2..];
        let end = rest.find(')').unwrap_or(rest.len());
        let target = rest[..end].split_whitespace().next().unwrap_or("");
        found.push(target.trim_matches(['<', '>']).to_string());
        rest = &rest[end..];
    }
    let trimmed = line.trim_start();
    if trimmed.starts_with('[') {
        if let Some(end) = trimmed.find("]: ") {
            let target = trimmed[end + 3..].split_whitespace().next().unwrap_or("");
            found.push(target.to_string());
        }
    }
    found
}

/// `a/b/../c` without touching the file system; None if it leaves the tree.
fn normalise(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            _ => return None,
        }
    }
    Some(out)
}

/// The paths `.gitattributes` keeps out of the public repository, as patterns relative to the
/// top of the tree. A `*` stands for any part of one file name.
fn private_patterns(root: &Path) -> Vec<String> {
    fs::read_to_string(root.join(".gitattributes"))
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let path = words.next()?;
            words
                .any(|word| word == "export-ignore")
                .then(|| path.trim_start_matches('/').to_string())
        })
        .collect()
}

fn matches(pattern: &str, path: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == path,
        Some((head, tail)) => {
            path.len() >= head.len() + tail.len()
                && path.starts_with(head)
                && path.ends_with(tail)
                && !path[head.len()..path.len() - tail.len()].contains('/')
        }
    }
}

#[test]
fn every_link_of_the_documentation_leads_somewhere() {
    let root = root();
    if !root.join("docs").is_dir() {
        eprintln!("documentation not found, links not checked");
        return;
    }
    let private = private_patterns(&root);
    let is_private = |path: &Path| {
        let path = path.to_string_lossy();
        private.iter().any(|pattern| matches(pattern, &path))
    };
    let mut files = Vec::new();
    markdown_files(&root, &mut files);
    assert!(files.len() > 10, "{files:?}");

    let mut problems = Vec::new();
    let mut checked = 0;
    for file in &files {
        let relative = file.strip_prefix(&root).unwrap().to_path_buf();
        if is_private(&relative) {
            continue; // not published, not documentation
        }
        let text = fs::read_to_string(file).unwrap();
        for (number, line) in prose(&text) {
            for target in targets(&line) {
                let at = format!("{}:{number}: {target}", relative.display());
                let (path, anchor) = match target.split_once('#') {
                    Some((path, anchor)) => (path.to_string(), Some(anchor.to_string())),
                    None => (target.clone(), None),
                };
                // links into this tree as it is on GitHub
                let path = if let Some(inside) = path.strip_prefix(REPOSITORY).and_then(|rest| {
                    rest.strip_prefix("blob/main/")
                        .or_else(|| rest.strip_prefix("tree/main/"))
                }) {
                    Some(PathBuf::from(inside))
                } else if path.contains("://") || path.starts_with("mailto:") {
                    None
                } else if path.is_empty() {
                    Some(relative.clone())
                } else if let Some(page) = path
                    .strip_prefix("/docs")
                    .filter(|_| relative.starts_with("website"))
                {
                    // the website links its pages as /docs/NAME, which are docs/NAME.md
                    // (website/layouts/_markup/render-link.html); /docs is docs/README.md
                    match page.trim_matches('/') {
                        "" => Some(PathBuf::from("docs/README.md")),
                        name => Some(PathBuf::from(format!("docs/{name}.md"))),
                    }
                } else {
                    match normalise(&relative.parent().unwrap().join(&path)) {
                        Some(path) => Some(path),
                        None => {
                            problems.push(format!("{at}: leads outside the tree"));
                            continue;
                        }
                    }
                };
                let Some(path) = path else { continue };
                checked += 1;
                let full = root.join(&path);
                if !full.exists() {
                    problems.push(format!("{at}: {} does not exist", path.display()));
                    continue;
                }
                if is_private(&path) && !is_private(&relative) {
                    problems.push(format!(
                        "{at}: {} stays private (export-ignore), a public page must not link to it",
                        path.display()
                    ));
                }
                if let Some(anchor) = anchor.filter(|anchor| !anchor.is_empty()) {
                    // line anchors of source files are GitHub's business
                    if path.extension().is_some_and(|extension| extension == "md")
                        && !anchors(&fs::read_to_string(&full).unwrap()).contains(&anchor)
                    {
                        problems.push(format!("{at}: {} has no heading #{anchor}", path.display()));
                    }
                }
            }
        }
    }
    assert!(problems.is_empty(), "\n{}\n", problems.join("\n"));
    assert!(checked > 100, "only {checked} links checked");
}

#[test]
fn the_anchor_rule_is_that_of_github() {
    assert_eq!(
        anchors("# GameCore runs, but its socket does not answer\n### A: b_c (d)\n## `x3d_mode` – two\n## Two\n## two\n```\n# not a heading\n```\n<a id=\"own\"></a>"),
        [
            "a-b_c-d",
            "gamecore-runs-but-its-socket-does-not-answer",
            "own",
            "two",
            "two-1",
            "x3d_mode--two",
        ]
        .map(String::from)
        .into()
    );
    assert_eq!(
        targets("see [a](b.md#c), ![d](e.png) and [f](https://x \"title\")"),
        ["b.md#c", "e.png", "https://x"]
    );
    assert!(matches(
        "scripts/commit-message-*.txt",
        "scripts/commit-message-v1.txt"
    ));
    assert!(!matches(
        "scripts/commit-message-*.txt",
        "scripts/x/commit-message-v1.txt"
    ));
    assert!(matches("docs/design.md", "docs/design.md"));
}
