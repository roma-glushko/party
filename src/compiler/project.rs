//! Which files make up a P program, found as P finds them.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use indexmap::IndexSet;

use super::errors::CompileError;

/// The project file of the program at `path`: `path` itself when it names a
/// `.pproj` file, or else, as P looks for one, the first in the directory `path`.
pub fn project_file(path: &Path) -> Option<PathBuf> {
    if has_extension(path, "pproj") {
        return Some(path.to_path_buf());
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(path)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| has_extension(p, "pproj") && p.is_file() && !is_hidden(p))
        .collect();
    found.sort();
    found.into_iter().next()
}

/// The source files of the program at `path`: `path` itself when it names a `.p`
/// file, those its project file lists, in P's order, or without one, the `.p` files
/// in the directory `path` and in the directories directly inside it, where P looks
/// for them too. Files in a directory are taken in name order, not in the order the
/// file system lists them.
pub fn source_files(path: &Path) -> Result<Vec<PathBuf>, CompileError> {
    if has_extension(path, "p") && path.is_file() {
        return Ok(vec![path.to_path_buf()]);
    }
    match project_file(path) {
        Some(project) => {
            let mut files = IndexSet::new();
            add_project_inputs(&project, &mut files, &mut HashSet::new())?;
            if files.is_empty() {
                return Err(CompileError::new(format!(
                    "{} lists no .p files",
                    project.display()
                )));
            }
            Ok(files.into_iter().collect())
        }
        None => {
            let files = p_files_in(path, 1);
            if files.is_empty() {
                return Err(CompileError::new(format!(
                    "No .p files found in {} or in the directories directly inside it. \
                     A .pproj project file there can list .p files in other directories.",
                    path.display()
                )));
            }
            Ok(files)
        }
    }
}

/// Hidden files, such as the `._name.p` metadata macOS leaves next to a copied
/// file, are not sources: P skips them too.
pub fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('.'))
}

/// Adds the `.p` files `project` lists under `<InputFiles>`, in the order listed,
/// then those of the projects it includes. As in P, a listed directory contributes
/// every `.p` file below it, and a listed path that names nothing is skipped. Paths are
/// relative to the project file; P resolves an include against the working
/// directory instead, which is the same when it runs in the project's directory.
fn add_project_inputs(
    project: &Path,
    files: &mut IndexSet<PathBuf>,
    seen: &mut HashSet<PathBuf>,
) -> Result<(), CompileError> {
    if !seen.insert(normalize(project)) {
        return Ok(()); // included twice, or a cycle of includes
    }
    let xml = std::fs::read_to_string(project).map_err(|e| {
        CompileError::new(format!(
            "cannot read project file {}: {e}",
            project.display()
        ))
    })?;
    let xml = without_comments(&xml);
    let dir = project.parent().unwrap_or(Path::new(""));
    for inputs in elements(&xml, "InputFiles") {
        for entry in elements(inputs, "PFile") {
            let path = normalize(&dir.join(unescape(entry.trim())));
            if path.is_dir() {
                files.extend(p_files_in(&path, usize::MAX));
            } else if has_extension(&path, "p") && path.is_file() {
                files.insert(path);
            }
        }
    }
    for include in elements(&xml, "IncludeProject") {
        let included = normalize(&dir.join(unescape(include.trim())));
        if !included.is_file() {
            return Err(CompileError::new(format!(
                "project file {} includes {}, which does not exist",
                project.display(),
                included.display()
            )));
        }
        add_project_inputs(&included, files, seen)?;
    }
    Ok(())
}

/// The `.p` files in `dir` and in the directories at most `depth` levels below it,
/// sorted by path, leaving out hidden files and directories as P does.
fn p_files_in(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut files = Vec::new();
    collect_p_files(dir, depth, &mut files);
    files.sort();
    files
}

fn collect_p_files(dir: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_hidden(&path) {
            continue;
        }
        // A symlinked directory is not entered, so a link to an ancestor cannot loop.
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            if depth > 0 {
                collect_p_files(&path, depth - 1, files);
            }
        } else if has_extension(&path, "p") && path.is_file() {
            files.push(path);
        }
    }
}

/// `path` with `.` and `dir/..` taken out, so that a file reached through two
/// projects is one file, and reported under a readable name.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            other => out.push(other),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Like P, which compares lowercased names.
fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

/// The contents of each `<tag>…</tag>` element in `xml`, in order. Project files
/// are small and flat, so this is all of XML they need.
fn elements<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let Some(end) = after.find(&close) else {
            break;
        };
        found.push(&after[..end]);
        rest = &after[end + close.len()..];
    }
    found
}

/// `xml` without its `<!-- … -->` comments, which may hold entries commented out.
fn without_comments(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}
