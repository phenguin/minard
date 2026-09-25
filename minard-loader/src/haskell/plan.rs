//! Parser for cabal's `dist-newstyle/cache/plan.json` — the Haskell analogue
//! of `spago.lock`: the fully resolved package/component universe.

use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

use crate::error::{LoaderError, Result};
use crate::model::ComponentKind;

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

    /// Component kind from the component name. A unit without a component
    /// name is a library. `None` for a component that is not a code unit,
    /// such as `setup`.
    pub fn component_kind(&self) -> Option<ComponentKind> {
        match self.component_name.as_deref() {
            None => Some(ComponentKind::Lib),
            Some(c) => ComponentKind::from_cabal_prefix(c.split(':').next().unwrap_or(c)),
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

    /// Local code units. Components without a code kind (`setup`) are skipped.
    pub fn local_units(&self) -> Vec<&PlanUnit> {
        self.install_plan
            .iter()
            .filter(|u| u.is_local() && u.component_kind().is_some())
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

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: &str = r#"{
      "compiler-id": "ghc-9.12.4",
      "install-plan": [
        {"type": "configured", "id": "app-0.1-inplace", "pkg-name": "app",
         "pkg-version": "0.1", "style": "local", "component-name": "lib"},
        {"type": "configured", "id": "app-0.1-inplace-internal", "pkg-name": "app",
         "pkg-version": "0.1", "style": "local", "component-name": "lib:internal"},
        {"type": "configured", "id": "app-0.1-inplace-app", "pkg-name": "app",
         "pkg-version": "0.1", "style": "local", "component-name": "exe:app"},
        {"type": "configured", "id": "app-0.1-inplace-app-test", "pkg-name": "app",
         "pkg-version": "0.1", "style": "local", "component-name": "test:app-test"},
        {"type": "configured", "id": "app-0.1-inplace-app-bench", "pkg-name": "app",
         "pkg-version": "0.1", "style": "local", "component-name": "bench:app-bench"},
        {"type": "configured", "id": "app-0.1-inplace-setup", "pkg-name": "app",
         "pkg-version": "0.1", "style": "local", "component-name": "setup"},
        {"type": "pre-existing", "id": "base-4.21", "pkg-name": "base",
         "pkg-version": "4.21"}
      ]
    }"#;

    fn plan() -> PlanJson {
        serde_json::from_str(PLAN).unwrap()
    }

    #[test]
    fn component_kind_follows_the_component_name_prefix() {
        let plan = plan();
        let kinds: Vec<(&str, Option<ComponentKind>)> = plan
            .install_plan
            .iter()
            .map(|u| (u.id.as_str(), u.component_kind()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("app-0.1-inplace", Some(ComponentKind::Lib)),
                ("app-0.1-inplace-internal", Some(ComponentKind::Lib)),
                ("app-0.1-inplace-app", Some(ComponentKind::Exe)),
                ("app-0.1-inplace-app-test", Some(ComponentKind::Test)),
                ("app-0.1-inplace-app-bench", Some(ComponentKind::Bench)),
                ("app-0.1-inplace-setup", None),
                // A pre-existing unit has no component name: a library.
                ("base-4.21", Some(ComponentKind::Lib)),
            ]
        );
    }

    #[test]
    fn local_units_skip_setup_and_external_units() {
        let plan = plan();
        let ids: Vec<&str> = plan.local_units().iter().map(|u| u.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "app-0.1-inplace",
                "app-0.1-inplace-internal",
                "app-0.1-inplace-app",
                "app-0.1-inplace-app-test",
                "app-0.1-inplace-app-bench",
            ]
        );
    }
}
