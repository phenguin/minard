//! Load pipeline for Haskell workspaces. Mirrors the PureScript pipeline's
//! phase structure and reuses the DB layer, git collection, metrics, topo
//! layers, content hashes, and stale-annotation logic unchanged.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use duckdb::params;
use serde_json::json;

use crate::db::{
    append_child_declarations, append_declarations, append_function_calls_with_counts,
    append_module_imports,
    append_modules, append_package_dependencies, append_reexports, append_snapshot_packages,
    cleanup_orphaned_package_versions, delete_package_module_data, delete_snapshot_for_commit,
    get_or_create_namespace, get_or_create_project, get_max_ids, insert_package_versions_with_ids,
    insert_snapshot, package_has_modules, IdGenerator,
};
use crate::error::Result;
use crate::git::get_git_info;
use crate::loader::postload::{
    collect_git_data_with_pathspec, compute_content_hashes, compute_topo_layers,
    detect_and_mark_stale_annotations, resolve_import_module_ids, snapshot_content_hashes,
    update_coupling_metrics, update_module_metrics,
};
use crate::model::{
    Backend, ChildDeclaration, Declaration, LoadStats, Module, PackageDependency, PackageVersion,
    Snapshot, SnapshotPackage,
};
use crate::progress::ProgressReporter;

use super::hiedb::{occ, ContainmentIndex, HieDb};
use super::hoogle::HoogleDb;
use super::plan::PlanJson;
use super::source::{
    find_haddock_above, find_signature, slice_source, sniff_kind, SourceCache,
};
use super::HaskellDiscovery;

pub struct HsLoadPipeline {
    id_gen: IdGenerator,
    verbose: bool,
}

struct WsPackage {
    unit_id: String,
    display_name: String,
    kind: String, // lib | exe | test | bench
    version: String,
    db_id: i64,
}

impl HsLoadPipeline {
    pub fn new(verbose: bool) -> Self {
        Self {
            id_gen: IdGenerator::new(),
            verbose,
        }
    }

    pub fn init_ids(&self, conn: &duckdb::Connection) -> Result<()> {
        let max_ids = get_max_ids(conn)?;
        self.id_gen.init_from_db(&max_ids);
        Ok(())
    }

    pub fn load(
        &self,
        conn: &duckdb::Connection,
        discovery: &HaskellDiscovery,
        project_name: &str,
        snapshot_label: Option<&str>,
        progress: &ProgressReporter,
    ) -> Result<LoadStats> {
        let start = Instant::now();
        let mut stats = LoadStats {
            project_name: project_name.to_string(),
            snapshot_label: snapshot_label.map(|s| s.to_string()),
            ..Default::default()
        };
        let root = &discovery.project_path;

        // ---- Phase 1: project ----
        progress.set_message("Creating project record...");
        let project_id = get_or_create_project(
            conn,
            self.id_gen.next_project_id(),
            project_name,
            root.to_str(),
            Backend::Haskell,
        )?;

        // ---- Phase 2: git + snapshot ----
        progress.set_message("Creating snapshot...");
        let git_info = get_git_info(root);
        let label = snapshot_label
            .map(|s| s.to_string())
            .or_else(|| git_info.as_ref().and_then(|g| g.ref_name.clone()))
            .unwrap_or_else(|| "manual".to_string());
        if let Some(ref gi) = git_info {
            let _ = delete_snapshot_for_commit(conn, project_id, &gi.hash);
        }
        let snapshot_id = self.id_gen.next_snapshot_id();
        insert_snapshot(
            conn,
            &Snapshot {
                id: snapshot_id,
                project_id,
                git_hash: git_info.as_ref().map(|g| g.hash.clone()),
                git_ref: git_info.as_ref().and_then(|g| g.ref_name.clone()),
                label: Some(label.clone()),
            },
        )?;
        stats.snapshot_label = Some(label);

        // ---- Phase 3: plan.json ----
        progress.set_message("Parsing plan.json...");
        let plan = PlanJson::from_path(&discovery.plan_path)?;
        let _by_id = plan.by_id();
        let git7 = git_info
            .as_ref()
            .map(|g| g.hash[..7.min(g.hash.len())].to_string())
            .unwrap_or_else(|| "nogit".to_string());

        // Workspace packages: one per local component.
        let mut ws_packages: Vec<WsPackage> = plan
            .local_units()
            .iter()
            .map(|u| WsPackage {
                unit_id: u.id.clone(),
                display_name: u.component_display_name(),
                kind: u.component_kind().to_string(),
                version: format!("{}-{}", u.pkg_version, git7),
                db_id: 0,
            })
            .collect();
        // Stable order: libs first, then exe/test/bench alphabetical.
        ws_packages.sort_by(|a, b| {
            let rank = |k: &str| match k {
                "lib" => 0,
                "exe" => 1,
                "test" => 2,
                _ => 3,
            };
            (rank(&a.kind), a.display_name.clone()).cmp(&(rank(&b.kind), b.display_name.clone()))
        });

        // Component display names must be unique (they are minard package
        // names). A package's default lib and an exe often share the package
        // name (e.g. forge's `lib` + `exe:forge`) — the exe keeps the bare
        // name (it carries Main/bundle_module); others get a -kind suffix.
        {
            let mut counts: HashMap<String, usize> = HashMap::new();
            for w in &ws_packages {
                *counts.entry(w.display_name.clone()).or_default() += 1;
            }
            let mut taken: HashSet<String> = HashSet::new();
            // First pass: exes claim their bare names.
            for w in &ws_packages {
                if w.kind == "exe" {
                    taken.insert(w.display_name.clone());
                }
            }
            for w in &mut ws_packages {
                let colliding = counts[&w.display_name] > 1;
                if colliding && w.kind != "exe" {
                    w.display_name = format!("{}-{}", w.display_name, w.kind);
                }
                // Guarantee uniqueness even after suffixing.
                let mut candidate = w.display_name.clone();
                let mut i = 2;
                while !taken.insert(candidate.clone()) && w.kind != "exe" {
                    candidate = format!("{}-{}", w.display_name, i);
                    i += 1;
                }
                if w.kind != "exe" {
                    w.display_name = candidate;
                }
            }
        }

        // unit-id -> minard package name (workspace components use their
        // post-rename display names; externals their package names)
        let mut unit_pkg_name: HashMap<String, String> = HashMap::new();
        for u in &plan.install_plan {
            if !u.is_local() {
                unit_pkg_name.insert(u.id.clone(), u.pkg_name.clone());
            }
        }
        for w in &ws_packages {
            unit_pkg_name.insert(w.unit_id.clone(), w.display_name.clone());
        }

        // ---- Phase 4: package_versions + deps + snapshot_packages ----
        progress.set_message("Creating package versions...");
        let mut package_versions: Vec<PackageVersion> = Vec::new();
        for ws in &ws_packages {
            package_versions.push(PackageVersion {
                id: self.id_gen.next_package_id(),
                name: ws.display_name.clone(),
                version: ws.version.clone(),
                description: None,
                license: None,
                repository: None,
                source: "workspace".to_string(),
                bundle_module: None,
                loc_ffi_js: None,
                loc_ffi_erlang: None,
                loc_ffi_python: None,
                loc_ffi_lua: None,
                ffi_file_count: None,
            });
        }
        for (name, version) in plan.external_packages() {
            package_versions.push(PackageVersion {
                id: self.id_gen.next_package_id(),
                name: name.to_string(),
                version: version.to_string(),
                description: None,
                license: None,
                repository: None,
                source: "registry".to_string(),
                bundle_module: None,
                loc_ffi_js: None,
                loc_ffi_erlang: None,
                loc_ffi_python: None,
                loc_ffi_lua: None,
                ffi_file_count: None,
            });
        }

        let pkg_id_map = insert_package_versions_with_ids(conn, &package_versions)?;
        let ws_names: HashSet<String> = ws_packages.iter().map(|w| w.display_name.clone()).collect();

        // Resolve actual DB ids for workspace packages.
        for ws in &mut ws_packages {
            if let Some(&id) = pkg_id_map.get(&(ws.display_name.clone(), ws.version.clone())) {
                ws.db_id = id;
            }
        }
        let ws_pkg_ids: Vec<i64> = ws_packages.iter().map(|w| w.db_id).collect();

        // Content hashes before deletion (stale-annotation detection).
        let old_content_hashes = snapshot_content_hashes(conn, &ws_pkg_ids);

        // Workspace packages always reload; registry packages are metadata-only.
        let mut packages_to_load: HashSet<i64> = HashSet::new();
        for pv in &package_versions {
            if let Some(&id) = pkg_id_map.get(&(pv.name.clone(), pv.version.clone())) {
                let is_ws = ws_names.contains(&pv.name);
                if is_ws && package_has_modules(conn, id)? {
                    let _ = delete_package_module_data(conn, id)?;
                    packages_to_load.insert(id);
                    stats.packages_loaded += 1;
                } else if !package_has_modules(conn, id)? {
                    packages_to_load.insert(id);
                    stats.packages_loaded += 1;
                } else {
                    stats.packages_reused += 1;
                }
            }
        }

        // Dependencies: per plan unit, mapped to minard package names.
        for &pkg_id in &packages_to_load {
            conn.execute(
                "DELETE FROM package_dependencies WHERE dependent_id = ?",
                params![pkg_id],
            )?;
        }
        let mut seen_deps: HashSet<(i64, String)> = HashSet::new();
        let mut package_deps: Vec<PackageDependency> = Vec::new();
        let dep_of = |pkg_key: (String, String), dep_unit: &str, deps: &mut Vec<PackageDependency>, seen: &mut HashSet<(i64, String)>| {
            if let (Some(&pkg_id), Some(dep_name)) =
                (pkg_id_map.get(&pkg_key), unit_pkg_name.get(dep_unit))
            {
                if packages_to_load.contains(&pkg_id)
                    && seen.insert((pkg_id, dep_name.clone()))
                {
                    deps.push(PackageDependency {
                        dependent_id: pkg_id,
                        dependency_name: dep_name.clone(),
                    });
                }
            }
        };
        for u in &plan.install_plan {
            let key = if u.is_local() {
                let ws = ws_packages.iter().find(|w| w.unit_id == u.id);
                match ws {
                    Some(w) => (w.display_name.clone(), w.version.clone()),
                    None => continue,
                }
            } else {
                (u.pkg_name.clone(), u.pkg_version.clone())
            };
            for dep in u.all_depends() {
                // Skip self-references (a package's lib appearing in its own deps)
                if unit_pkg_name.get(dep).map(|n| n == &key.0).unwrap_or(false) {
                    continue;
                }
                dep_of(key.clone(), dep, &mut package_deps, &mut seen_deps);
            }
        }
        append_package_dependencies(conn, &package_deps)?;
        stats.dependencies_loaded = package_deps.len();

        // snapshot_packages (seen-guard: the PK is (snapshot_id, pkg_id))
        let mut snapshot_packages = Vec::new();
        let mut seen_snapshot_pkgs: HashSet<i64> = HashSet::new();
        for pv in &package_versions {
            if let Some(&id) = pkg_id_map.get(&(pv.name.clone(), pv.version.clone())) {
                if seen_snapshot_pkgs.insert(id) {
                    snapshot_packages.push(SnapshotPackage {
                        snapshot_id,
                        package_version_id: id,
                        source: pv.source.clone(),
                        is_direct: ws_names.contains(&pv.name),
                    });
                }
            }
        }
        append_snapshot_packages(conn, &snapshot_packages)?;

        // ---- Phase 5: hiedb ----
        progress.set_message("Reading hiedb index...");
        let hie = HieDb::open(&discovery.hiedb_path)?;
        let hie_modules = hie.modules()?;
        let decls_by_file = hie.decls_by_file()?;
        let defs_by_file = hie.defs_by_file()?;
        let exports_by_file = hie.exports_by_file()?;
        let refs_by_file = hie.refs_by_file()?;
        let imports_by_file = hie.imports_by_file()?;

        // Restrict to modules belonging to workspace units.
        let unit_to_ws: HashMap<&str, &WsPackage> = ws_packages
            .iter()
            .map(|w| (w.unit_id.as_str(), w))
            .collect();
        let mut ws_modules: Vec<&super::hiedb::HieModule> = hie_modules
            .iter()
            .filter(|m| unit_to_ws.contains_key(m.unit.as_str()))
            .collect();
        // Deterministic order: by unit rank then module name (drives collision renaming).
        let unit_rank: HashMap<&str, usize> = ws_packages
            .iter()
            .enumerate()
            .map(|(i, w)| (w.unit_id.as_str(), i))
            .collect();
        ws_modules.sort_by_key(|m| (unit_rank.get(m.unit.as_str()).copied().unwrap_or(999), m.module.clone()));

        if self.verbose {
            eprintln!(
                "hiedb: {} modules total, {} in workspace units",
                hie_modules.len(),
                ws_modules.len()
            );
        }

        // Hoogle txt (rendered signatures + docs), if present.
        let hoogle = HoogleDb::load(&discovery.hoogle_txts);
        if self.verbose && !discovery.hoogle_txts.is_empty() {
            eprintln!(
                "hoogle: {} txt files, {} entries, {} module docs",
                discovery.hoogle_txts.len(),
                hoogle.entries.len(),
                hoogle.module_docs.len()
            );
        }

        // ---- Phase 6: modules + declarations ----
        progress.set_message("Building modules and declarations...");
        progress.set_total(ws_modules.len() as u64);

        let mut source_cache = SourceCache::default();
        let mut namespace_map: HashMap<String, i64> = HashMap::new();
        let mut next_ns_id = self.id_gen.current_namespace_id() + 1;

        // Module-name collision handling: first (by unit rank) keeps the bare
        // name; later ones are qualified as "<component>.<Module>". The
        // frontend keys several maps by bare module name, so uniqueness is a
        // hard requirement.
        let mut name_taken: HashSet<String> = HashSet::new();

        let mut all_modules: Vec<Module> = Vec::new();
        let mut all_declarations: Vec<Declaration> = Vec::new();
        let mut all_children: Vec<ChildDeclaration> = Vec::new();
        let mut all_reexports: Vec<(i64, String, String)> = Vec::new();
        // (module_db_id, hie_file, hiedb module name) for later phases
        let mut module_index: Vec<(i64, String, String)> = Vec::new();
        // hiedb module name -> final (possibly qualified) name
        let mut final_name: HashMap<String, String> = HashMap::new();

        for hm in &ws_modules {
            progress.inc(1);
            let ws = unit_to_ws[hm.unit.as_str()];
            if !packages_to_load.contains(&ws.db_id) {
                stats.modules_reused += 1;
                continue;
            }

            let display_name = if name_taken.insert(hm.module.clone()) {
                hm.module.clone()
            } else {
                let qualified = format!("{}.{}", ws.display_name, hm.module);
                if !name_taken.insert(qualified.clone()) {
                    // Same module in the same component twice — skip.
                    continue;
                }
                qualified
            };
            final_name.insert(hm.module.clone(), display_name.clone());

            let module_id = self.id_gen.next_module_id();
            let rel_src = hm.hs_src.as_ref().map(|s| relative_to(s, root));
            let loc = hm.hs_src.as_ref().and_then(|s| source_cache.loc(s));

            let ns_id = get_or_create_namespace(conn, &display_name, &mut next_ns_id)?;
            namespace_map.insert(display_name.clone(), ns_id);

            all_modules.push(Module {
                id: module_id,
                package_version_id: ws.db_id,
                namespace_id: Some(ns_id),
                name: display_name.clone(),
                path: rel_src.clone(),
                comments: hoogle.module_docs.get(&hm.module).cloned(),
                loc,
            });
            module_index.push((module_id, hm.hie_file.clone(), hm.module.clone()));

            // --- declarations for this module ---
            let lines = hm.hs_src.as_ref().and_then(|s| source_cache.lines(s)).map(|l| l.to_vec());
            let decl_spans: HashMap<&str, &super::hiedb::HieDecl> = decls_by_file
                .get(&hm.hie_file)
                .map(|ds| ds.iter().map(|d| (d.occ.as_str(), d)).collect())
                .unwrap_or_default();

            let exports = exports_by_file.get(&hm.hie_file);
            let mut top_decl_ids: HashMap<String, i64> = HashMap::new(); // bare name -> decl id
            let mut seen_decl_names: HashSet<String> = HashSet::new();
            let mut seen_children: HashSet<(String, String, String)> = HashSet::new();
            let mut pending_children: Vec<(String, ChildDeclaration)> = Vec::new(); // (parent bare name, child)

            if let Some(exports) = exports {
                for e in exports {
                    // Re-export: defined elsewhere.
                    if e.def_mod != hm.module {
                        let row = (
                            module_id,
                            e.def_mod.clone(),
                            occ::bare(&e.occ).to_string(),
                        );
                        if !all_reexports.contains(&row) {
                            all_reexports.push(row);
                        }
                        continue;
                    }
                    let bare = occ::bare(&e.occ).to_string();
                    if occ::is_generated_value(&e.occ) {
                        continue;
                    }

                    match e.parent {
                        None => {
                            if !seen_decl_names.insert(bare.clone()) {
                                continue;
                            }
                            let span = decl_spans.get(e.occ.as_str());
                            let ns = occ::namespace(&e.occ);
                            let kind = match (span, lines.as_deref()) {
                                (Some(s), Some(l)) => sniff_kind(l, s.sl, ns),
                                _ => {
                                    if ns == "t" {
                                        "data"
                                    } else {
                                        "value"
                                    }
                                }
                            };

                            let decl_id = self.id_gen.next_declaration_id();
                            let (signature, comments, source_code, source_span) = self
                                .render_declaration(
                                    &hoogle,
                                    &hm.module,
                                    &bare,
                                    span.copied(),
                                    lines.as_deref(),
                                    rel_src.as_deref(),
                                );

                            all_declarations.push(Declaration {
                                id: decl_id,
                                module_id,
                                name: bare.clone(),
                                kind: kind.to_string(),
                                type_signature: signature,
                                type_ast: None,
                                data_decl_type: match kind {
                                    "data" => Some("data".to_string()),
                                    "newtype" => Some("newtype".to_string()),
                                    _ => None,
                                },
                                type_arguments: None,
                                roles: None,
                                superclasses: None,
                                fundeps: None,
                                synonym_type: None,
                                comments,
                                source_span,
                                source_code,
                                is_exported: true,
                            });
                            top_decl_ids.insert(bare, decl_id);
                        }
                        Some(ref parent_occ) => {
                            // Child: constructor, class member, or record field
                            // (field occs are namespaced f<Owner>:name).
                            let parent_bare = occ::bare(parent_occ).to_string();
                            let child_kind = if occ::is_constructor(&e.occ) {
                                "constructor"
                            } else if e.occ.starts_with("v:") {
                                "class_member"
                            } else if occ::namespace(&e.occ).starts_with('f') {
                                "field"
                            } else {
                                continue;
                            };
                            if !seen_children.insert((
                                parent_bare.clone(),
                                bare.clone(),
                                child_kind.to_string(),
                            )) {
                                continue;
                            }
                            let span = decl_spans.get(e.occ.as_str());
                            let hoogle_entry =
                                hoogle.lookup_for_parent(&hm.module, &bare, &parent_bare);
                            let sig = hoogle_entry
                                .map(|h| clean_signature(&h.signature))
                                .or_else(|| {
                                    lines.as_deref().and_then(|l| {
                                        span.and_then(|s| {
                                            find_signature(l, &bare, s.sl).map(|(_, _, r)| r)
                                        })
                                    })
                                });
                            let comments = hoogle_entry.and_then(|h| h.doc.clone());
                            pending_children.push((
                                parent_bare,
                                ChildDeclaration {
                                    id: self.id_gen.next_child_id(),
                                    declaration_id: 0, // resolved below
                                    name: bare,
                                    kind: child_kind.to_string(),
                                    type_signature: sig,
                                    type_ast: None,
                                    constructor_args: None,
                                    instance_chain: None,
                                    instance_constraints: None,
                                    comments,
                                    source_span: span.map(|s| {
                                        json!({
                                            "start": [s.sl, s.sc],
                                            "end": [s.el, s.ec],
                                            "name": rel_src,
                                        })
                                    }),
                                },
                            ));
                        }
                    }
                }
            }

            // --- non-exported top-level declarations ---
            // hiedb's `decls` holds every top-level declaration, not only the
            // exported ones. Phase 8 already attributes calls to all of them,
            // so indexing exports alone left function_calls naming callers
            // that had no declarations row, and made declCount (and the
            // internalDensity derived from it) measure export surface rather
            // than module size. Constructors and record fields are skipped:
            // they belong to their type, and are attached as children above.
            if let Some(decls) = decls_by_file.get(&hm.hie_file) {
                for d in decls {
                    if !(occ::is_value(&d.occ) || occ::is_type(&d.occ))
                        || occ::is_generated_value(&d.occ)
                    {
                        continue;
                    }
                    let bare = occ::bare(&d.occ).to_string();
                    if !seen_decl_names.insert(bare.clone()) {
                        continue;
                    }
                    let ns = occ::namespace(&d.occ);
                    let kind = match lines.as_deref() {
                        Some(l) => sniff_kind(l, d.sl, ns),
                        None if ns == "t" => "data",
                        None => "value",
                    };

                    let decl_id = self.id_gen.next_declaration_id();
                    let (signature, comments, source_code, source_span) = self
                        .render_declaration(
                            &hoogle,
                            &hm.module,
                            &bare,
                            Some(d),
                            lines.as_deref(),
                            rel_src.as_deref(),
                        );

                    all_declarations.push(Declaration {
                        id: decl_id,
                        module_id,
                        name: bare.clone(),
                        kind: kind.to_string(),
                        type_signature: signature,
                        type_ast: None,
                        data_decl_type: match kind {
                            "data" => Some("data".to_string()),
                            "newtype" => Some("newtype".to_string()),
                            _ => None,
                        },
                        type_arguments: None,
                        roles: None,
                        superclasses: None,
                        fundeps: None,
                        synonym_type: None,
                        comments,
                        source_span,
                        source_code,
                        is_exported: false,
                    });
                    top_decl_ids.insert(bare, decl_id);
                }
            }

            // Instances from hoogle (rendered, accurate) — attach to the local
            // class decl, else to the first local type mentioned in the head.
            if let Some(instances) = hoogle.instances.get(&hm.module) {
                for inst in instances {
                    let parent = top_decl_ids
                        .get(&inst.class_name)
                        .or_else(|| {
                            inst.arg_types
                                .iter()
                                .find_map(|t| top_decl_ids.get(t))
                        });
                    if let Some(&parent_id) = parent {
                        all_children.push(ChildDeclaration {
                            id: self.id_gen.next_child_id(),
                            declaration_id: parent_id,
                            name: inst.rendered.clone(),
                            kind: "instance".to_string(),
                            type_signature: Some(inst.rendered.clone()),
                            type_ast: None,
                            constructor_args: None,
                            instance_chain: None,
                            instance_constraints: None,
                            comments: None,
                            source_span: None,
                        });
                    }
                }
            }

            // Resolve pending children to their parents.
            for (parent_bare, mut child) in pending_children {
                if let Some(&parent_id) = top_decl_ids.get(&parent_bare) {
                    child.declaration_id = parent_id;
                    all_children.push(child);
                }
            }
        }

        self.id_gen.set_namespace_counter(next_ns_id - 1);
        stats.namespaces_created = namespace_map.len();

        append_modules(conn, &all_modules)?;
        stats.modules_loaded = all_modules.len();
        append_declarations(conn, &all_declarations)?;
        stats.declarations_loaded = all_declarations.len();
        append_child_declarations(conn, &all_children)?;
        stats.child_declarations_loaded = all_children.len();
        append_reexports(conn, &all_reexports)?;

        // ---- Phase 6r: registry package enrichment ----
        // Module lists + metadata for Hackage/boot packages, from the cabal
        // store's package.db conf files and `ghc-pkg dump --global`.
        progress.set_message("Enriching registry packages...");
        {
            let installed = super::registry::collect_installed_packages(&plan.compiler_id);
            if self.verbose {
                eprintln!(
                    "registry: {} installed packages visible for {}",
                    installed.len(),
                    plan.compiler_id
                );
            }
            let mut reg_modules: Vec<Module> = Vec::new();
            let mut update_meta = conn.prepare(
                "UPDATE package_versions SET
                    description = COALESCE(description, ?),
                    license = COALESCE(license, ?),
                    repository = COALESCE(repository, ?)
                 WHERE id = ?",
            )?;
            for pv in &package_versions {
                if pv.source != "registry" {
                    continue;
                }
                let Some(&pkg_id) = pkg_id_map.get(&(pv.name.clone(), pv.version.clone())) else {
                    continue;
                };
                if !packages_to_load.contains(&pkg_id) {
                    continue; // already enriched by an earlier load
                }
                let Some(meta) = installed.get(&(pv.name.clone(), pv.version.clone())) else {
                    continue;
                };
                update_meta.execute(params![
                    meta.synopsis,
                    meta.license,
                    meta.homepage,
                    pkg_id
                ])?;
                for m in &meta.exposed_modules {
                    let ns_id = get_or_create_namespace(conn, m, &mut next_ns_id)?;
                    reg_modules.push(Module {
                        id: self.id_gen.next_module_id(),
                        package_version_id: pkg_id,
                        namespace_id: Some(ns_id),
                        name: m.clone(),
                        path: None,
                        comments: None,
                        loc: None,
                    });
                }
                stats.registry_packages_loaded += 1;
            }
            self.id_gen.set_namespace_counter(next_ns_id - 1);
            append_modules(conn, &reg_modules)?;
            stats.registry_modules_loaded = reg_modules.len();
        }

        // ---- Phase 6b: entry points (Main modules) ----
        progress.set_message("Detecting app entry points...");
        let _ = conn.execute(
            "UPDATE package_versions SET bundle_module = (
                SELECT m.name FROM modules m
                WHERE m.package_version_id = package_versions.id
                  AND (m.name LIKE '%.Main' OR m.name = 'Main')
                LIMIT 1
            )
            WHERE bundle_module IS NULL
              AND EXISTS (
                SELECT 1 FROM modules m
                WHERE m.package_version_id = package_versions.id
                  AND (m.name LIKE '%.Main' OR m.name = 'Main')
            )",
            [],
        );

        // ---- Phase 7: module imports ----
        progress.set_message("Extracting module imports...");
        let known_modules: HashSet<&str> = ws_modules.iter().map(|m| m.module.as_str()).collect();
        let mut import_rows: Vec<(i64, String)> = Vec::new();
        let mut seen_imports: HashSet<(i64, String)> = HashSet::new();
        for (module_id, hie_file, _) in &module_index {
            if let Some(targets) = imports_by_file.get(hie_file) {
                for t in targets {
                    // hiedb stores source text; drop alias rows.
                    let canonical = known_modules.contains(t.as_str())
                        || t.contains('.')
                        || t == "Prelude";
                    if !canonical {
                        continue;
                    }
                    let resolved = final_name.get(t).cloned().unwrap_or_else(|| t.clone());
                    if seen_imports.insert((*module_id, resolved.clone())) {
                        import_rows.push((*module_id, resolved));
                    }
                }
            }
        }
        append_module_imports(conn, &import_rows)?;
        stats.module_imports_loaded = import_rows.len();
        let _ = resolve_import_module_ids(conn);

        // ---- Phase 8: function calls ----
        progress.set_message("Extracting function calls...");
        let max_call_id: i64 = conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM function_calls", [], |r| {
                r.get(0)
            })
            .unwrap_or(0);
        let mut next_call_id = max_call_id + 1;

        // Aggregate: (caller_module_id, caller, callee_module, callee) -> (count, first span)
        let mut calls: HashMap<(i64, String, String, String), (i64, Option<String>)> =
            HashMap::new();
        for (module_id, hie_file, hs_module) in &module_index {
            let Some(refs) = refs_by_file.get(hie_file) else {
                continue;
            };
            let empty = Vec::new();
            let decls = decls_by_file.get(hie_file).unwrap_or(&empty);
            let containment = ContainmentIndex::new(decls);
            let binder_pos = defs_by_file.get(hie_file);

            for r in refs {
                if !occ::is_value(&r.occ) || occ::is_generated_value(&r.occ) {
                    continue;
                }
                // Skip the definition site itself (every binding "references"
                // its own name at the binder).
                if let Some(bp) = binder_pos.and_then(|m| m.get(&r.occ)) {
                    if bp.0 == r.sl && bp.1 == r.sc {
                        continue;
                    }
                }
                let Some(caller) = containment.innermost_at(r.sl, r.sc, |d| {
                    occ::is_value(&d.occ) && !occ::is_generated_value(&d.occ)
                }) else {
                    continue;
                };
                let caller_bare = occ::bare(&caller.occ).to_string();
                let callee_bare = occ::bare(&r.occ).to_string();
                let same_module = &r.def_mod == hs_module;
                // Direct self-recursion: skip (parity with the PS loader).
                if same_module && caller_bare == callee_bare {
                    continue;
                }
                let callee_module = final_name
                    .get(&r.def_mod)
                    .cloned()
                    .unwrap_or_else(|| r.def_mod.clone());
                let key = (*module_id, caller_bare, callee_module, callee_bare);
                let entry = calls.entry(key).or_insert_with(|| {
                    (
                        0,
                        Some(
                            json!({
                                "start_line": r.sl,
                                "start_col": r.sc,
                                "end_line": r.sl,
                                "end_col": r.sc,
                            })
                            .to_string(),
                        ),
                    )
                });
                entry.0 += 1;
            }
        }

        let module_final_names: HashMap<i64, String> = all_modules
            .iter()
            .map(|m| (m.id, m.name.clone()))
            .collect();
        let mut call_rows: Vec<(i64, i64, String, String, String, bool, i64, Option<String>)> =
            Vec::new();
        for ((module_id, caller, callee_module, callee), (count, span)) in calls {
            let is_cross = module_final_names
                .get(&module_id)
                .map(|n| n != &callee_module)
                .unwrap_or(true);
            call_rows.push((
                next_call_id,
                module_id,
                caller,
                callee_module,
                callee,
                is_cross,
                count,
                span,
            ));
            next_call_id += 1;
        }
        append_function_calls_with_counts(conn, &call_rows)?;
        stats.function_calls_loaded = call_rows.len();

        // ---- Phase 9: git data ----
        progress.set_message("Collecting git data...");
        for &ws_pkg_id in &ws_pkg_ids {
            match collect_git_data_with_pathspec(conn, root, project_id, ws_pkg_id, None) {
                Ok((commits, _)) => stats.commits_loaded += commits,
                Err(e) if self.verbose => eprintln!("Warning: git collection failed: {}", e),
                _ => {}
            }
        }

        // ---- Phase 10: metrics, hashes, stale annotations ----
        progress.set_message("Updating metrics...");
        for &ws_pkg_id in &ws_pkg_ids {
            let _ = update_module_metrics(conn, ws_pkg_id);
            let _ = update_coupling_metrics(conn, ws_pkg_id);
            let _ = compute_content_hashes(conn, ws_pkg_id);
        }
        if !old_content_hashes.is_empty() {
            let _ = detect_and_mark_stale_annotations(conn, &ws_pkg_ids, &old_content_hashes);
        }

        // ---- Phase 11: topo layers + cleanup ----
        progress.set_message("Computing topological layers...");
        if let Ok(count) = compute_topo_layers(conn, snapshot_id) {
            stats.topo_layers_computed = count;
        }
        let _ = cleanup_orphaned_package_versions(conn);

        stats.elapsed_ms = start.elapsed().as_millis() as u64;
        Ok(stats)
    }

    /// Signature, comments, source_code, and source_span for a top-level decl.
    fn render_declaration(
        &self,
        hoogle: &HoogleDb,
        hs_module: &str,
        bare: &str,
        span: Option<&super::hiedb::HieDecl>,
        lines: Option<&[String]>,
        rel_src: Option<&str>,
    ) -> (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<serde_json::Value>,
    ) {
        let hoogle_entry = hoogle.lookup(hs_module, bare);

        // Signature: hoogle first, else source `name ::` extraction.
        let mut sig_lines: Option<(i64, i64)> = None;
        let signature = hoogle_entry
            .map(|h| clean_signature(&h.signature))
            .or_else(|| {
                lines.and_then(|l| {
                    let anchor = span.map(|s| s.sl).unwrap_or(1);
                    find_signature(l, bare, anchor).map(|(s, e, rendered)| {
                        sig_lines = Some((s, e));
                        rendered
                    })
                })
            });

        // If hoogle gave the signature we still locate the source sig block
        // to extend source_code upward.
        if sig_lines.is_none() {
            if let (Some(l), Some(s)) = (lines, span) {
                if let Some((ss, se, _)) = find_signature(l, bare, s.sl) {
                    sig_lines = Some((ss, se));
                }
            }
        }

        let comments = hoogle_entry.and_then(|h| h.doc.clone()).or_else(|| {
            lines.and_then(|l| {
                let anchor = sig_lines.map(|(s, _)| s).or(span.map(|s| s.sl))?;
                find_haddock_above(l, anchor).map(|(_, text)| text)
            })
        });

        // source_code: from min(sig start, span start) — including the haddock
        // block above — through span end.
        let (source_code, source_span) = match (span, lines) {
            (Some(s), Some(l)) => {
                let mut start = s.sl;
                if let Some((ss, _)) = sig_lines {
                    if ss < start && s.sl - ss < 80 {
                        start = ss;
                    }
                }
                if let Some((hs, _)) = find_haddock_above(l, start) {
                    if start - hs < 60 {
                        start = hs;
                    }
                }
                let end = s.el.max(start);
                (
                    slice_source(l, start, end),
                    Some(json!({
                        "start": [s.sl, s.sc],
                        "end": [s.el, s.ec],
                        "name": rel_src,
                    })),
                )
            }
            (Some(s), None) => (
                None,
                Some(json!({
                    "start": [s.sl, s.sc],
                    "end": [s.el, s.ec],
                    "name": rel_src,
                })),
            ),
            _ => (None, rel_src.map(|p| json!({"start": [1,1], "end": [1,1], "name": p}))),
        };

        (signature, comments, source_code, source_span)
    }
}

/// Render a hoogle entry line into the stored signature: for values keep only
/// the part after `::`; for type/class/data heads keep the whole line.
fn clean_signature(hoogle_line: &str) -> String {
    if let Some(idx) = hoogle_line.find(" :: ") {
        let name_part = &hoogle_line[..idx];
        if !name_part.contains(' ') {
            return hoogle_line[idx + 4..].trim().to_string();
        }
    }
    hoogle_line.trim().to_string()
}

fn relative_to(path: &str, root: &Path) -> String {
    let p = Path::new(path);
    p.strip_prefix(root)
        .map(|r| r.to_string_lossy().to_string())
        .unwrap_or_else(|_| path.to_string())
}
