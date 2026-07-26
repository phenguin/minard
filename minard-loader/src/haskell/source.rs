//! Haskell source-file analysis: declaration kinds, signature extraction,
//! haddock comments, and source-code slices — the fallback used when no
//! hoogle txt covers a module, plus the source_code extractor used always.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Cached line-split source files.
#[derive(Default)]
pub struct SourceCache {
    files: HashMap<String, Option<Vec<String>>>,
}

impl SourceCache {
    pub fn lines(&mut self, path: &str) -> Option<&[String]> {
        self.files
            .entry(path.to_string())
            .or_insert_with(|| {
                fs::read_to_string(Path::new(path))
                    .ok()
                    .map(|c| c.lines().map(|l| l.to_string()).collect())
            })
            .as_deref()
    }

    /// Total line count (minard's `modules.loc`).
    pub fn loc(&mut self, path: &str) -> Option<i32> {
        self.lines(path).map(|l| l.len() as i32)
    }
}

/// Declaration kind, sniffed from the source line at the decl span start.
pub fn sniff_kind(lines: &[String], start_line_1: i64, occ_ns: &str) -> &'static str {
    if occ_ns == "v" {
        // Check for `foreign import` at the decl start
        if let Some(l) = line_at(lines, start_line_1) {
            if l.trim_start().starts_with("foreign import") {
                return "foreign";
            }
        }
        return "value";
    }
    if occ_ns != "t" {
        return "value";
    }
    let Some(l) = line_at(lines, start_line_1) else {
        return "data";
    };
    let t = l.trim_start();
    if t.starts_with("newtype ") {
        "newtype"
    } else if t.starts_with("class ") {
        "type_class"
    } else if t.starts_with("type ") {
        // covers `type X =`, `type family`, `type data`
        "type_synonym"
    } else if t.starts_with("data family") {
        "type_synonym"
    } else {
        // `data`, GADTs, or anything else type-level
        "data"
    }
}

fn line_at(lines: &[String], line_1: i64) -> Option<&str> {
    if line_1 < 1 {
        return None;
    }
    lines.get((line_1 - 1) as usize).map(|s| s.as_str())
}

/// Find the `name ::` signature block directly above/at a decl.
/// Returns (start_line_1, end_line_1, rendered_one_line).
pub fn find_signature(
    lines: &[String],
    name: &str,
    decl_start_1: i64,
) -> Option<(i64, i64, String)> {
    // Scan upward from decl start for a top-level `name ::` or `(name) ::`
    let start_idx = (decl_start_1 - 1).max(0) as usize;
    let lo = start_idx.saturating_sub(60);
    let mut sig_start: Option<usize> = None;
    for i in (lo..=start_idx.min(lines.len().saturating_sub(1))).rev() {
        let l = &lines[i];
        let next = lines.get(i + 1).map(|s| s.as_str());
        if is_sig_start(l, name, next) {
            sig_start = Some(i);
            break;
        }
    }
    let s = sig_start?;

    // The block extends over following indented lines
    let mut e = s;
    while e + 1 < lines.len() {
        let next = &lines[e + 1];
        if next.starts_with(' ') || next.starts_with('\t') {
            if next.trim().is_empty() {
                break;
            }
            e += 1;
        } else {
            break;
        }
    }

    let mut rendered = String::new();
    for l in &lines[s..=e] {
        if !rendered.is_empty() {
            rendered.push(' ');
        }
        rendered.push_str(l.trim());
    }
    Some((s as i64 + 1, e as i64 + 1, rendered))
}

fn is_sig_start(line: &str, name: &str, next_line: Option<&str>) -> bool {
    if line.starts_with(' ') || line.starts_with('\t') {
        return false;
    }
    let rest = if let Some(r) = line.strip_prefix(name) {
        r
    } else if let Some(r) = line
        .strip_prefix('(')
        .and_then(|l| l.strip_prefix(name))
        .and_then(|l| l.strip_prefix(')'))
    {
        r
    } else {
        return false;
    };
    let rest = rest.trim_start();
    if rest.starts_with("::") || (rest.starts_with(',') && line.contains("::")) {
        return true;
    }
    // fourmolu leading-:: style:  `name` alone, then an indented `:: ...` line
    if rest.is_empty() {
        if let Some(next) = next_line {
            let nt = next.trim_start();
            return (next.starts_with(' ') || next.starts_with('\t')) && nt.starts_with("::");
        }
    }
    false
}

/// Contiguous `-- |`/`--` haddock block ending directly above `line_1`.
/// Returns (start_line_1, text).
pub fn find_haddock_above(lines: &[String], line_1: i64) -> Option<(i64, String)> {
    let mut i = line_1 - 2; // index of the line above (0-based)
    let mut collected: Vec<&str> = Vec::new();
    while i >= 0 {
        let l = lines.get(i as usize)?.trim_start();
        if l.starts_with("--") {
            collected.push(l);
            i -= 1;
        } else {
            break;
        }
    }
    if collected.is_empty() {
        return None;
    }
    // Only treat as haddock if the topmost line starts the block with `-- |`
    let top = *collected.last()?;
    if !top.starts_with("-- |") {
        return None;
    }
    collected.reverse();
    let text = collected
        .iter()
        .map(|l| {
            l.trim_start_matches("-- |")
                .trim_start_matches("--")
                .trim()
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    Some((i + 2, text))
}

/// Slice source lines [start_1 ..= end_1] into a string.
pub fn slice_source(lines: &[String], start_1: i64, end_1: i64) -> Option<String> {
    if start_1 < 1 || end_1 < start_1 {
        return None;
    }
    let s = (start_1 - 1) as usize;
    let e = (end_1 as usize).min(lines.len());
    if s >= e {
        return None;
    }
    Some(lines[s..e].join("\n"))
}
