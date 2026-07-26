//! Parser for cabal's `dist-newstyle/cache/plan.json` — the Haskell analogue
//! of `spago.lock`: the fully resolved package/component universe.

use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

use crate::error::{LoaderError, Result};

#[derive(Debug, Deserialize)]
pub struct PlanJson {
    #[serde(rename = "compiler-id", default)]
    pub compiler_id: String, // "ghc-9.12.4"
    #[serde(rename = "install-plan")]
    pub install_plan: Vec<PlanUnit>,
}

#[derive(Debug, Deserialize)]
pub struct PlanUnit {
    #[serde(rename = "type")]
    pub unit_type: String, // "configured" | "pre-existing"
    pub id: String, // unit-id, e.g. "forge-0.1.0.0-inplace-forge-internal"
    #[serde(rename = "pkg-name")]
    pub pkg_name: String,
    #[serde(rename = "pkg-version")]
    pub pkg_version: String,
    pub style: Option<String>, // "local" | "global" (absent for pre-existing)
    #[serde(rename = "component-name")]
    pub component_name: Option<String>, // "lib" | "lib:X" | "exe:X" | "test:X" | ...
    #[serde(default)]
    pub depends: Vec<String>, // unit-ids
    #[serde(default)]
    pub components: HashMap<String, PlanComponent>, // pre-existing/setup style
}

#[derive(Debug, Default, Deserialize)]
pub struct PlanComponent {
    #[serde(default)]
    pub depends: Vec<String>,
}

impl PlanUnit {
    pub fn is_local(&self) -> bool {
        self.style.as_deref() == Some("local")
    }

    /// All dependency unit-ids, whether stored at unit level or per component.
    pub fn all_depends(&self) -> Vec<&str> {
        let mut deps: Vec<&str> = self.depends.iter().map(|s| s.as_str()).collect();
        for comp in self.components.values() {
            deps.extend(comp.depends.iter().map(|s| s.as_str()));
        }
        deps.sort_unstable();
        deps.dedup();
        deps
    }

    /// Display name for a local component: `lib` -> package name,
    /// `lib:X` / `exe:X` / `test:X` / `bench:X` / `flib:X` -> X.
    pub fn component_display_name(&self) -> String {
        match self.component_name.as_deref() {
            None | Some("lib") => self.pkg_name.clone(),
            Some(c) => match c.split_once(':') {
                Some((_, name)) => name.to_string(),
                None => c.to_string(),
            },
        }
    }

    /// Component kind: "lib" | "exe" | "test" | "bench" | "flib" | "setup".
    pub fn component_kind(&self) -> &str {
        match self.component_name.as_deref() {
            None | Some("lib") => "lib",
            Some(c) => c.split(':').next().unwrap_or("lib"),
        }
    }
}

impl PlanJson {
    pub fn from_path(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)?;
        serde_json::from_str(&content).map_err(|e| LoaderError::JsonParse {
            path: path.to_path_buf(),
            source: e,
        })
    }

    /// unit-id -> unit lookup.
    pub fn by_id(&self) -> HashMap<&str, &PlanUnit> {
        self.install_plan.iter().map(|u| (u.id.as_str(), u)).collect()
    }

    pub fn local_units(&self) -> Vec<&PlanUnit> {
        // Setup components (component_name "setup") aren't real code units.
        self.install_plan
            .iter()
            .filter(|u| u.is_local() && u.component_name.as_deref() != Some("setup"))
            .collect()
    }

    /// External (registry/boot) packages deduplicated by (name, version).
    pub fn external_packages(&self) -> Vec<(&str, &str)> {
        let mut pkgs: Vec<(&str, &str)> = self
            .install_plan
            .iter()
            .filter(|u| !u.is_local())
            .map(|u| (u.pkg_name.as_str(), u.pkg_version.as_str()))
            .collect();
        pkgs.sort_unstable();
        pkgs.dedup();
        pkgs
    }
}
