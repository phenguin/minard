use anyhow::Context;
use clap::Parser;
use duckdb::Connection;
use std::fs;
use std::time::Instant;

use minard_loader::{
    cache::{load_cache_packages, parse_package_set},
    db::{drop_all_tables, get_stats, init_schema, IdGenerator},
    loader::{discovery::discover_all, postload::resolve_import_module_ids, LoadPipeline, ProjectDiscovery},
    model::ScanStats,
    progress::ProgressReporter,
    Cli, Commands,
};

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Init { fresh, database } => {
            println!("Initializing database: {}", database.display());

            if fresh && database.exists() {
                println!("Removing existing database (--fresh)...");
                fs::remove_file(&database)?;
                // Also remove WAL file if exists
                let wal = database.with_extension("duckdb.wal");
                if wal.exists() {
                    fs::remove_file(&wal)?;
                }
            }

            let conn = Connection::open(&database)
                .with_context(|| format!("Failed to open database: {}", database.display()))?;

            if !fresh {
                // Drop tables if they exist (in case of partial init)
                drop_all_tables(&conn)?;
            }

            init_schema(&conn)?;

            println!("Database initialized successfully!");
        }

        Commands::Load {
            project_path,
            database,
            project,
            label,
            scan,
            hiedb,
            plan,
            verbose,
            quiet,
        } => {
            if !quiet && !database.exists() {
                println!("Database not found, initializing...");
            }

            let conn = Connection::open(&database)
                .with_context(|| format!("Failed to open database: {}", database.display()))?;

            // Idempotent (CREATE TABLE IF NOT EXISTS + forward migrations), and
            // run on EVERY load: gating it on database.exists() meant an
            // existing database never received schema additions, so a loader
            // carrying a new column appended more values than the table had.
            init_schema(&conn)?;

            // Haskell workspace? (cabal.project / *.cabal, no spago.lock)
            let is_haskell = !scan
                && !project_path.join("spago.lock").exists()
                && minard_loader::haskell::is_haskell_workspace(&project_path);

            if is_haskell {
                let progress = ProgressReporter::new(quiet);
                let discovery = minard_loader::haskell::HaskellDiscovery::discover(
                    &project_path,
                    hiedb.as_deref(),
                    plan.as_deref(),
                )
                .with_context(|| {
                    format!("Failed to discover Haskell workspace: {}", project_path.display())
                })?;

                let name = project.clone().unwrap_or_else(|| {
                    project_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("unknown")
                        .to_string()
                });

                if !quiet {
                    println!(
                        "Loading Haskell workspace '{}' from {} (hiedb: {}, plan: {})",
                        name,
                        project_path.display(),
                        discovery.hiedb_path.display(),
                        discovery.plan_path.display()
                    );
                }

                let hs_pipeline = minard_loader::haskell::pipeline::HsLoadPipeline::new(verbose);
                hs_pipeline.init_ids(&conn)?;
                let stats = hs_pipeline
                    .load(&conn, &discovery, &name, label.as_deref(), &progress)
                    .with_context(|| {
                        format!("Failed to load Haskell workspace: {}", project_path.display())
                    })?;

                progress.finish();
                if !quiet {
                    println!("\n{}", stats.report());
                }
                return Ok(());
            }

            let progress = ProgressReporter::new(quiet);
            let mut pipeline = LoadPipeline::new(verbose);

            // Auto-detect CST spans file for accurate declaration source extraction
            let cst_spans_path = project_path.join("cst-spans.json");
            if cst_spans_path.exists() {
                match minard_loader::parse::CstSpanIndex::from_path(&cst_spans_path) {
                    Ok(index) => {
                        if !quiet {
                            println!(
                                "Loading CST spans from {} ({} declarations)",
                                cst_spans_path.display(),
                                index.len()
                            );
                        }
                        pipeline.set_cst_index(index);
                    }
                    Err(e) => {
                        if verbose {
                            eprintln!("Warning: Failed to load CST spans: {}", e);
                        }
                    }
                }
            }

            // Initialize ID generator from database
            pipeline.init_ids(&conn)?;

            if scan {
                // Scan mode: discover and load all projects
                load_scan(
                    &conn,
                    &project_path,
                    label.as_deref(),
                    &pipeline,
                    &progress,
                    verbose,
                    quiet,
                )?;
            } else {
                // Single project mode
                load_single(
                    &conn,
                    &project_path,
                    project.as_deref(),
                    label.as_deref(),
                    &pipeline,
                    &progress,
                    quiet,
                )?;
            }

            progress.finish();
        }

        Commands::Stats { database } => {
            if !database.exists() {
                anyhow::bail!("Database not found: {}", database.display());
            }

            let conn = Connection::open(&database)
                .with_context(|| format!("Failed to open database: {}", database.display()))?;

            let stats = get_stats(&conn)?;
            println!("{}", stats.report());
        }

        Commands::LoadCache {
            cache_path,
            database,
            package_set,
            verbose,
            quiet,
        } => {
            if !database.exists() {
                anyhow::bail!("Database not found: {}. Run 'load' first to create it.", database.display());
            }

            if !cache_path.exists() {
                anyhow::bail!("Cache directory not found: {}", cache_path.display());
            }

            let conn = Connection::open(&database)
                .with_context(|| format!("Failed to open database: {}", database.display()))?;

            // Parse package set if provided
            let ps_info = if let Some(ref ps_path) = package_set {
                if !quiet {
                    println!("Loading package set from {}", ps_path.display());
                }
                Some(parse_package_set(ps_path)?)
            } else {
                None
            };

            // Initialize ID generator from database
            let id_gen = IdGenerator::new();
            let max_ids = minard_loader::db::get_max_ids(&conn)?;
            id_gen.init_from_db(&max_ids);

            let progress = ProgressReporter::new(quiet);

            if !quiet {
                println!("Loading packages from cache: {}", cache_path.display());
            }

            let stats = load_cache_packages(
                &conn,
                &cache_path,
                ps_info.as_ref(),
                &id_gen,
                &progress,
                verbose,
            )?;

            progress.finish();

            if !quiet {
                println!("\n{}", stats.report());
            }
        }
    }

    Ok(())
}

/// Load a single project
fn load_single(
    conn: &Connection,
    project_path: &std::path::Path,
    project_name: Option<&str>,
    label: Option<&str>,
    pipeline: &LoadPipeline,
    progress: &ProgressReporter,
    quiet: bool,
) -> anyhow::Result<()> {
    let discovery = ProjectDiscovery::discover(project_path)
        .with_context(|| format!("Failed to discover project: {}", project_path.display()))?;

    let name = project_name
        .map(|s| s.to_string())
        .unwrap_or_else(|| discovery.project_name());

    if !quiet {
        println!("Loading project '{}' from {}", name, project_path.display());
    }

    let stats = pipeline
        .load(conn, &discovery, &name, label, progress)
        .with_context(|| format!("Failed to load project: {}", project_path.display()))?;

    if !quiet {
        println!("\n{}", stats.report());
    }

    Ok(())
}

/// Scan and load all projects in a directory tree
fn load_scan(
    conn: &Connection,
    root_path: &std::path::Path,
    label: Option<&str>,
    pipeline: &LoadPipeline,
    progress: &ProgressReporter,
    verbose: bool,
    quiet: bool,
) -> anyhow::Result<()> {
    let start = Instant::now();

    if !quiet {
        println!("Scanning for projects in {}...", root_path.display());
    }

    let discoveries = discover_all(root_path);

    if discoveries.is_empty() {
        anyhow::bail!(
            "No PureScript projects found in {}",
            root_path.display()
        );
    }

    if !quiet {
        println!("Found {} projects with built output", discoveries.len());
    }

    let mut scan_stats = ScanStats::default();

    for discovery in &discoveries {
        let name = discovery.project_name();

        if verbose {
            println!(
                "\nLoading {} ({} modules)...",
                name,
                discovery.module_count()
            );
        }

        match pipeline.load(conn, discovery, &name, label, progress) {
            Ok(stats) => {
                scan_stats.add(&stats);
                if verbose {
                    println!("  {}", stats.report());
                }
            }
            Err(e) => {
                scan_stats.projects_skipped += 1;
                if verbose {
                    eprintln!("  Warning: Failed to load {}: {}", name, e);
                }
            }
        }
    }

    // Final pass: re-resolve import module IDs across all projects.
    // Module deletions (workspace refresh) may have NULLed out cross-project
    // references via ON DELETE SET NULL. This pass re-resolves them.
    progress.set_message("Re-resolving import module IDs...");
    match resolve_import_module_ids(conn) {
        Ok(count) => {
            if verbose && count > 0 {
                eprintln!("\nFinal pass: re-resolved {} import module IDs", count);
            }
        }
        Err(e) if verbose => eprintln!("Warning: Final import resolution failed: {}", e),
        _ => {}
    }

    scan_stats.elapsed_ms = start.elapsed().as_millis() as u64;

    if !quiet {
        println!("\n{}", scan_stats.report());
    }

    Ok(())
}
