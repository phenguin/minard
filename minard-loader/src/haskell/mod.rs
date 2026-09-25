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
                    "no dist-newstyle*/cache/plan.json or dist/*/cache/plan.json under {} — run a cabal build first (or pass --plan)",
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

/// Cabal build directories under the project root: every `dist-newstyle*`
/// directory (cabal's default and its common variants), and every directory
/// directly under `dist/`, where projects that give each tool its own
/// `--builddir` (such as `dist/check` or `dist/minard`) keep them.
fn build_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for entry in read_dirs(root) {
        let name = entry.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.starts_with("dist-newstyle") {
            dirs.push(entry);
        } else if name == "dist" {
            dirs.extend(read_dirs(&entry));
        }
    }
    dirs.sort();
    dirs
}

fn read_dirs(path: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default()
}

fn modified(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The newest `cache/plan.json` of any build directory.
fn find_newest_plan(root: &Path) -> Option<PathBuf> {
    build_dirs(root)
        .into_iter()
        .map(|dir| dir.join("cache").join("plan.json"))
        .filter_map(|plan| modified(&plan).map(|mtime| (mtime, plan)))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, plan)| plan)
}

/// Hoogle txt files from haddock output in every build directory (bounded
/// walk: only descend into `doc/html` subtrees). A component's docs can
/// exist in several build directories and build variants (e.g. the default
/// and `noopt` — plain `cabal haddock` writes the latter); keep only the
/// freshest copy per logical doc file, or a stale copy silently wins.
fn find_hoogle_txts(root: &Path) -> Vec<PathBuf> {
    use std::collections::HashMap;
    // logical key (path inside its build directory, variant dirs removed)
    // -> (mtime, path)
    let mut best: HashMap<PathBuf, (std::time::SystemTime, PathBuf)> = HashMap::new();
    for dir in build_dirs(root) {
        let build = dir.join("build");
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
                    .strip_prefix(&build)
                    .unwrap_or(p)
                    .components()
                    .filter(|c| c.as_os_str() != "noopt" && c.as_os_str() != "opt")
                    .collect();
                let mtime = modified(p).unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                match best.get(&key) {
                    Some((t, _)) if *t >= mtime => {}
                    _ => {
                        best.insert(key, (mtime, p.to_path_buf()));
                    }
                }
            }
        }
    }
    let mut txts: Vec<PathBuf> = best.into_values().map(|(_, p)| p).collect();
    txts.sort();
    txts
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime};

    /// A fresh empty directory, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "minard-loader-{name}-{}-{}",
                std::process::id(),
                SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()
            ));
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn touch(path: &Path, age_secs: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "{}").unwrap();
        let when = SystemTime::now() - Duration::from_secs(age_secs);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    #[test]
    fn the_newest_plan_wins_across_dist_newstyle_and_dist() {
        let root = Scratch::new("newest");
        touch(&root.path().join("dist-newstyle/cache/plan.json"), 300);
        touch(&root.path().join("dist-newstyle-check/cache/plan.json"), 200);
        touch(&root.path().join("dist/minard/cache/plan.json"), 10);
        touch(&root.path().join("dist/check/cache/plan.json"), 100);
        assert_eq!(
            find_newest_plan(root.path()),
            Some(root.path().join("dist/minard/cache/plan.json"))
        );
    }

    #[test]
    fn a_dist_newstyle_plan_still_wins_when_it_is_newest() {
        let root = Scratch::new("dist_newstyle");
        touch(&root.path().join("dist-newstyle/cache/plan.json"), 1);
        touch(&root.path().join("dist/minard/cache/plan.json"), 100);
        assert_eq!(
            find_newest_plan(root.path()),
            Some(root.path().join("dist-newstyle/cache/plan.json"))
        );
    }

    #[test]
    fn no_build_directory_means_no_plan() {
        let root = Scratch::new("none");
        fs::create_dir_all(root.path().join("dist")).unwrap();
        assert_eq!(find_newest_plan(root.path()), None);
    }

    #[test]
    fn one_hoogle_txt_per_doc_file_across_build_directories() {
        let root = Scratch::new("hoogle");
        let doc = "build/aarch64-osx/ghc-9.12.4/p-0.1/doc/html/p/p.txt";
        let variant = "build/aarch64-osx/ghc-9.12.4/p-0.1/noopt/doc/html/p/p.txt";
        touch(&root.path().join("dist-newstyle").join(doc), 300);
        touch(&root.path().join("dist/minard").join(variant), 5);
        touch(&root.path().join("dist/check").join(doc), 50);
        touch(&root.path().join("dist/minard/build/aarch64-osx/ghc-9.12.4/q-0.1/doc/html/q/q.txt"), 5);
        assert_eq!(
            find_hoogle_txts(root.path()),
            vec![
                root.path().join("dist/minard").join(variant),
                root.path().join("dist/minard/build/aarch64-osx/ghc-9.12.4/q-0.1/doc/html/q/q.txt"),
            ]
        );
    }
}
