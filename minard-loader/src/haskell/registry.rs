//! Registry (Hackage + GHC boot) package enrichment for Haskell workspaces.
//!
//! The PureScript path gets dependency modules from `output/`; for Haskell we
//! read InstalledPackageInfo from the cabal store's `package.db/*.conf` files
//! and (for boot libraries) `ghc-pkg dump --global`. This yields exposed
//! module lists plus license/synopsis/homepage metadata — no compiler
//! invocation on the code itself.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Default, Clone)]
pub struct PkgMeta {
    pub name: String,
    pub version: String,
    pub exposed_modules: Vec<String>,
    pub license: Option<String>,
    pub synopsis: Option<String>,
    pub homepage: Option<String>,
}

/// All installed-package metadata visible for this compiler, keyed by
/// (name, version). Store entries win over global (they match the build plan).
pub fn collect_installed_packages(compiler_id: &str) -> HashMap<(String, String), PkgMeta> {
    let mut map: HashMap<(String, String), PkgMeta> = HashMap::new();

    // 1. GHC global db (boot libraries): ghc-pkg dump --global
    for text in ghc_pkg_dump(compiler_id) {
        for record in text.split("\n---") {
            if let Some(meta) = parse_ipi(record) {
                map.insert((meta.name.clone(), meta.version.clone()), meta);
            }
        }
    }

    // 2. Cabal store package.db conf files
    for conf in store_conf_files(compiler_id) {
        if let Ok(text) = std::fs::read_to_string(&conf) {
            if let Some(meta) = parse_ipi(&text) {
                map.insert((meta.name.clone(), meta.version.clone()), meta);
            }
        }
    }

    map
}

fn ghc_pkg_dump(compiler_id: &str) -> Vec<String> {
    // compiler_id is like "ghc-9.12.4" — prefer the versioned binary.
    let version = compiler_id.strip_prefix("ghc-").unwrap_or(compiler_id);
    let candidates = [format!("ghc-pkg-{}", version), "ghc-pkg".to_string()];
    for bin in &candidates {
        let out = Command::new(bin)
            .args(["dump", "--global", "-v0"])
            .output();
        if let Ok(o) = out {
            if o.status.success() {
                // Only trust a ghc-pkg of the matching compiler version.
                let ver_ok = Command::new(bin)
                    .arg("--version")
                    .output()
                    .map(|v| String::from_utf8_lossy(&v.stdout).contains(version))
                    .unwrap_or(false);
                if ver_ok {
                    return vec![String::from_utf8_lossy(&o.stdout).to_string()];
                }
            }
        }
    }
    Vec::new()
}

fn store_conf_files(compiler_id: &str) -> Vec<PathBuf> {
    let mut confs = Vec::new();
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.join(".cabal").join("store"));
        roots.push(home.join(".local").join("state").join("cabal").join("store"));
    }
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for e in entries.filter_map(|e| e.ok()) {
            // Store dirs are "<compiler-id>" or "<compiler-id>-<abi-hash>"
            let name = e.file_name();
            let name = name.to_string_lossy().to_string();
            if name == compiler_id || name.starts_with(&format!("{}-", compiler_id)) {
                let db = e.path().join("package.db");
                if let Ok(files) = std::fs::read_dir(&db) {
                    for f in files.filter_map(|f| f.ok()) {
                        if f.path().extension().map_or(false, |x| x == "conf") {
                            confs.push(f.path());
                        }
                    }
                }
            }
        }
    }
    confs
}

/// Parse one InstalledPackageInfo record (conf-file / ghc-pkg dump format):
/// `field:` at column 0, values inline and/or on following indented lines.
fn parse_ipi(text: &str) -> Option<PkgMeta> {
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut current: Option<(String, Vec<String>)> = None;

    for line in text.lines() {
        if !line.starts_with(' ') && !line.starts_with('\t') {
            if let Some((k, v)) = current.take() {
                fields.insert(k, v.join("\n"));
            }
            if let Some(idx) = line.find(':') {
                let key = line[..idx].trim().to_lowercase();
                let val = line[idx + 1..].trim().to_string();
                let mut vals = Vec::new();
                if !val.is_empty() {
                    vals.push(val);
                }
                current = Some((key, vals));
            }
        } else if let Some((_, ref mut vals)) = current {
            let t = line.trim();
            if !t.is_empty() {
                vals.push(t.to_string());
            }
        }
    }
    if let Some((k, v)) = current.take() {
        fields.insert(k, v.join("\n"));
    }

    let name = fields.get("name")?.trim().to_string();
    if name.is_empty() || name == "rts" {
        return None;
    }
    let version = fields.get("version")?.trim().to_string();

    let exposed_modules = fields
        .get("exposed-modules")
        .map(|blob| parse_module_list(blob))
        .unwrap_or_default();

    Some(PkgMeta {
        name,
        version,
        exposed_modules,
        license: fields.get("license").map(|s| first_line(s)),
        synopsis: fields.get("synopsis").map(|s| s.replace('\n', " ")),
        homepage: fields.get("homepage").map(|s| first_line(s)),
    })
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").trim().to_string()
}

/// Module tokens; re-export annotations (`M from pkg:Orig`) keep only `M`.
fn parse_module_list(blob: &str) -> Vec<String> {
    let mut modules = Vec::new();
    let mut skip_next = false;
    for token in blob.split(|c: char| c.is_whitespace() || c == ',') {
        if token.is_empty() {
            continue;
        }
        if token == "from" {
            skip_next = true;
            continue;
        }
        if skip_next {
            skip_next = false;
            continue;
        }
        if token.chars().next().map_or(false, |c| c.is_uppercase())
            && token
                .chars()
                .all(|c| c.is_alphanumeric() || c == '.' || c == '_' || c == '\'')
        {
            modules.push(token.to_string());
        }
    }
    modules.sort();
    modules.dedup();
    modules
}
