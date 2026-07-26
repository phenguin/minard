//! Parser for haddock's hoogle text output (`haddock --hoogle`), the
//! rendered-signature + documentation source for Haskell workspaces.
//!
//! Format (per line):
//!   `module Foo.Bar`                    — section header
//!   `-- | doc` / `--   continuation`    — doc block for the next entry
//!   `name :: Signature`                 — value (lowercase) / constructor (uppercase)
//!   `(<+>) :: Signature`                — operator
//!   `data T a` / `newtype T a`          — type declarations
//!   `class Ctx => C a` / `type S = ...` — classes, synonyms/families
//!   `instance Ctx => Q.Class (T a)`     — instances (fully qualified)

use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct HoogleEntry {
    pub signature: String,
    pub doc: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HoogleInstance {
    /// Bare class name ("Eq")
    pub class_name: String,
    /// Rendered head with qualifiers stripped ("Eq (Step s a)")
    pub rendered: String,
    /// Bare type names mentioned in the instance arguments
    pub arg_types: Vec<String>,
}

#[derive(Debug, Default)]
pub struct HoogleDb {
    /// (module, bare name) -> entries (same name can repeat in a module,
    /// e.g. record fields of different types)
    pub entries: HashMap<(String, String), Vec<HoogleEntry>>,
    /// module -> doc
    pub module_docs: HashMap<String, String>,
    /// module -> instances declared there
    pub instances: HashMap<String, Vec<HoogleInstance>>,
}

impl HoogleDb {
    pub fn load(paths: &[std::path::PathBuf]) -> Self {
        let mut db = HoogleDb::default();
        for p in paths {
            if let Ok(content) = std::fs::read_to_string(p) {
                db.parse(&content);
            }
        }
        db
    }

    pub fn lookup(&self, module: &str, name: &str) -> Option<&HoogleEntry> {
        self.entries
            .get(&(module.to_string(), name.to_string()))
            .and_then(|v| v.first())
    }

    /// Lookup preferring the entry whose signature mentions `parent` (for
    /// record fields: `[maxTokens] :: InferenceParams -> Int`).
    pub fn lookup_for_parent(&self, module: &str, name: &str, parent: &str) -> Option<&HoogleEntry> {
        let entries = self.entries.get(&(module.to_string(), name.to_string()))?;
        entries
            .iter()
            .find(|e| e.signature.contains(&format!(":: {} ->", parent)))
            .or_else(|| entries.first())
    }

    fn parse(&mut self, content: &str) {
        let mut current_module: Option<String> = None;
        let mut doc: Vec<String> = Vec::new();

        for line in content.lines() {
            let line = line.trim_end();

            if let Some(rest) = line.strip_prefix("-- | ") {
                doc.clear();
                doc.push(strip_markup(rest));
                continue;
            }
            if let Some(rest) = line.strip_prefix("--   ") {
                doc.push(strip_markup(rest));
                continue;
            }
            if line == "--" {
                doc.push(String::new());
                continue;
            }
            if line.is_empty() || line.starts_with("@") || line.starts_with("-- ") {
                doc.clear();
                continue;
            }

            if let Some(m) = line.strip_prefix("module ") {
                let m = m.trim().to_string();
                if !doc.is_empty() {
                    self.module_docs.insert(m.clone(), take_doc(&mut doc));
                }
                current_module = Some(m);
                continue;
            }

            let Some(ref mn) = current_module else {
                doc.clear();
                continue;
            };

            if let Some(rest) = line.strip_prefix("instance ") {
                if let Some(inst) = parse_instance(rest) {
                    self.instances.entry(mn.clone()).or_default().push(inst);
                }
                doc.clear();
                continue;
            }

            if let Some(name) = entry_name(line) {
                let entry = HoogleEntry {
                    signature: line.to_string(),
                    doc: if doc.is_empty() { None } else { Some(take_doc(&mut doc)) },
                };
                self.entries
                    .entry((mn.clone(), name))
                    .or_default()
                    .push(entry);
            }
            doc.clear();
        }
    }
}

fn take_doc(doc: &mut Vec<String>) -> String {
    let s = doc.join("\n").trim().to_string();
    doc.clear();
    s
}

/// Strip haddock hoogle markup: <a>..</a>, <tt>..</tt>, <i>, entities.
fn strip_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
}

/// The bare name an entry line defines, or None if unrecognized.
fn entry_name(line: &str) -> Option<String> {
    // `(op) :: sig` — operator
    if line.starts_with('(') {
        if let Some(close) = line.find(academic_close_paren(line)) {
            let op = &line[1..close];
            if line[close..].trim_start_matches(')').trim_start().starts_with("::") {
                return Some(op.to_string());
            }
        }
    }

    // Keyword declarations
    for (kw, has_context) in [
        ("data family ", false),
        ("data ", false),
        ("newtype ", false),
        ("type family ", false),
        ("type ", false),
        ("class ", true),
        ("pattern ", false),
    ] {
        if let Some(rest) = line.strip_prefix(kw) {
            let rest = if has_context {
                match rest.rfind("=> ") {
                    Some(i) => &rest[i + 3..],
                    None => rest,
                }
            } else {
                rest
            };
            let name = rest.split_whitespace().next()?;
            let name = name.trim_start_matches('(').trim_end_matches(')');
            return Some(name.to_string());
        }
    }

    // `name :: sig` — value, constructor, or field
    if let Some(idx) = line.find(" :: ") {
        let name = &line[..idx];
        if !name.contains(' ') && !name.is_empty() {
            return Some(name.trim_start_matches('[').trim_end_matches(']').to_string());
        }
    }

    None
}

// `(op) :: ...` — find the closing paren index (operators can't contain ')')
fn academic_close_paren(_line: &str) -> char {
    ')'
}

/// Parse `[Ctx =>] Qualified.Class arg1 arg2` into class + args.
fn parse_instance(rest: &str) -> Option<HoogleInstance> {
    // Drop the context: rightmost "=> " at paren depth 0
    let head = strip_context(rest);
    let mut tokens = head.split_whitespace();
    let class_fqn = tokens.next()?;
    let class_name = class_fqn.rsplit('.').next()?.to_string();
    if !class_name.chars().next()?.is_uppercase() {
        return None;
    }

    let args: Vec<&str> = tokens.collect();
    let rendered_args: Vec<String> = args.iter().map(|a| strip_qualifiers(a)).collect();
    let rendered = if rendered_args.is_empty() {
        class_name.clone()
    } else {
        format!("{} {}", class_name, rendered_args.join(" "))
    };

    // Bare type names: uppercase idents in the args, qualifiers stripped
    let mut arg_types = Vec::new();
    for a in &rendered_args {
        for tok in a.split(|c: char| !(c.is_alphanumeric() || c == '.' || c == '\'' || c == '_')) {
            if tok.is_empty() {
                continue;
            }
            let bare = tok.rsplit('.').next().unwrap_or(tok);
            if bare.chars().next().map_or(false, |c| c.is_uppercase()) {
                arg_types.push(bare.to_string());
            }
        }
    }

    Some(HoogleInstance {
        class_name,
        rendered,
        arg_types,
    })
}

/// Remove `Ctx =>` prefixes at paren depth 0.
fn strip_context(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut last_arrow_end = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'=' if depth == 0 && i + 1 < bytes.len() && bytes[i + 1] == b'>' => {
                last_arrow_end = Some(i + 2);
            }
            _ => {}
        }
        i += 1;
    }
    match last_arrow_end {
        Some(e) => s[e..].trim_start(),
        None => s,
    }
}

/// `GHC.Classes.Eq` -> `Eq` inside a rendered fragment (token-wise).
fn strip_qualifiers(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut token = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() || c == '.' || c == '\'' || c == '_' {
            token.push(c);
        } else {
            flush_token(&mut out, &mut token);
            out.push(c);
        }
    }
    flush_token(&mut out, &mut token);
    out
}

fn flush_token(out: &mut String, token: &mut String) {
    if token.is_empty() {
        return;
    }
    // Qualified name: strip all leading Modid. segments
    if token.contains('.') && token.chars().next().map_or(false, |c| c.is_uppercase()) {
        out.push_str(token.rsplit('.').next().unwrap_or(token));
    } else {
        out.push_str(token);
    }
    token.clear();
}
