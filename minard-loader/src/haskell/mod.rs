//! Haskell workspace support: loads a built cabal workspace (plan.json +
//! hiedb index + sources + optional hoogle txt) into the minard schema.

pub mod hiedb;
pub mod hoogle;
pub mod pipeline;
pub mod plan;
pub mod registry;
pub mod source;

use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::error::{LoaderError, Result};

/// Discovered Haskell workspace structure.
#[derive(Debug, Clone)]
pub struct HaskellDiscovery {
    pub project_path: PathBuf,
    pub hiedb_path: PathBuf,
    pub plan_path: PathBuf,
    pub hoogle_txts: Vec<PathBuf>,
}

/// A directory is a Haskell workspace if it has cabal.project or a *.cabal.
pub fn is_haskell_workspace(path: &Path) -> bool {
    if path.join("cabal.project").exists() {
        return true;
    }
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .any(|e| e.path().extension().map_or(false, |x| x == "cabal"))
        })
        .unwrap_or(false)
}

impl HaskellDiscovery {
    pub fn discover(
        project_path: &Path,
        hiedb_override: Option<&Path>,
        plan_override: Option<&Path>,
    ) -> Result<Self> {
        if !project_path.exists() {
            return Err(LoaderError::ProjectNotFound(project_path.to_path_buf()));
        }
        if !is_haskell_workspace(project_path) {
            return Err(LoaderError::NotHaskellWorkspace(format!(
                "{}: no cabal.project or *.cabal found",
                project_path.display()
            )));
        }

        let hiedb_path = match hiedb_override {
            Some(p) => p.to_path_buf(),
            None => {
                let default = project_path.join(".hie").join("index.hiedb");
                if default.exists() {
                    default
                } else {
                    return Err(LoaderError::NotHaskellWorkspace(format!(
                        "no hiedb index at {} — build with -fwrite-ide-info and run `hiedb -D .hie/index.hiedb index .hie` (or pass --hiedb)",
                        default.display()
                    )));
                }
            }
        };

        let plan_path = match plan_override {
            Some(p) => p.to_path_buf(),
            None => find_newest_plan(project_path).ok_or_else(|| {
                LoaderError::NotHaskellWorkspace(format!(
                    "no dist-newstyle*/cache/plan.json under {} — run a cabal build first (or pass --plan)",
                    project_path.display()
                ))
            })?,
        };

        let hoogle_txts = find_hoogle_txts(project_path);

        Ok(Self {
            project_path: project_path.to_path_buf(),
            hiedb_path,
            plan_path,
            hoogle_txts,
        })
    }
}

/// Newest dist-newstyle*/cache/plan.json directly under the project root.
fn find_newest_plan(root: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for e in entries.filter_map(|e| e.ok()) {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("dist-newstyle") && e.path().is_dir() {
                let plan = e.path().join("cache").join("plan.json");
                if let Ok(meta) = std::fs::metadata(&plan) {
                    if let Ok(mtime) = meta.modified() {
                        candidates.push((mtime, plan));
                    }
                }
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().next().map(|(_, p)| p)
}

/// Hoogle txt files from haddock output under dist-newstyle (bounded walk:
/// only descend into `doc/html` subtrees). A component's docs can exist in
/// several build variants (e.g. the default and `noopt` — plain
/// `cabal haddock` writes the latter); keep only the freshest variant per
/// logical doc file, or a stale variant silently wins.
fn find_hoogle_txts(root: &Path) -> Vec<PathBuf> {
    use std::collections::HashMap;
    // logical key (path with variant dirs removed) -> (mtime, path)
    let mut best: HashMap<PathBuf, (std::time::SystemTime, PathBuf)> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for e in entries.filter_map(|e| e.ok()) {
            let name = e.file_name();
            if !name.to_string_lossy().starts_with("dist-newstyle") || !e.path().is_dir() {
                continue;
            }
            let build = e.path().join("build");
            if !build.exists() {
                continue;
            }
            for entry in WalkDir::new(&build)
                .max_depth(12)
                .into_iter()
                .filter_entry(|d| {
                    // Prune giant object dirs; haddock lives under .../doc/html/...
                    let n = d.file_name().to_string_lossy();
                    d.depth() == 0 || (n != "t" && n != "objs" && !n.starts_with("."))
                })
                .filter_map(|e| e.ok())
            {
                let p = entry.path();
                if p.extension().map_or(false, |x| x == "txt")
                    && p.components().any(|c| c.as_os_str() == "html")
                {
                    let key: PathBuf = p
                        .components()
                        .filter(|c| c.as_os_str() != "noopt" && c.as_os_str() != "opt")
                        .collect();
                    let mtime = std::fs::metadata(p)
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    match best.get(&key) {
                        Some((t, _)) if *t >= mtime => {}
                        _ => {
                            best.insert(key, (mtime, p.to_path_buf()));
                        }
                    }
                }
            }
        }
    }
    let mut txts: Vec<PathBuf> = best.into_values().map(|(_, p)| p).collect();
    txts.sort();
    txts.dedup();
    txts
}
