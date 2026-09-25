# Domain Lens — config-driven concept analytics

**Status**: shipped (v1) + roadmap
**Endpoint**: `GET /api/v2/domain/summary` · **Scene**: `#/DomainLens` ("Domain" in the header)

The Domain lens turns per-project *domain vocabulary* into first-class
analytics without touching minard's code: the analyzed repo declares its
concepts in `<repo>/minard-domain.json` (or `<repo>/dev/minard-domain.json`), and the server materializes them
against the loaded database.

## Config schema

```jsonc
{
  "concepts": [
    // module × symbol matrix from a regex capture over type signatures
    { "id": "effects", "name": "Effect capabilities", "kind": "signature-capture",
      "pattern": "([A-Za-z0-9_]+) :> ", "description": "..." },
    // per-module counts + top declarations from a signature regex
    { "id": "routines", "name": "Routines", "kind": "signature-match", "pattern": "\\bRoutine\\b" },
    // module subtrees
    { "id": "agents", "name": "Agent layer", "kind": "module-prefix", "prefixes": ["Forge.Agent"] },
    // instances of named classes
    { "id": "ops", "name": "Op families", "kind": "instance-of", "classes": ["Op", "OpH"] }
  ],
  "criticalPaths": [
    // (module, decl) waypoints; the server BFSes the loaded call graph
    // between consecutive anchors and returns the full chain, each node
    // annotated with its signature and capability chips
    { "id": "tui-session", "name": "Interactive TUI session",
      "anchors": [ { "module": "Cli.Tui.Session", "decl": "runSession" },
                   { "module": "Forge.Agent", "decl": "handleTurn" } ] }
  ]
}
```

Semantics: concepts are evaluated over the **default project's latest
snapshot, workspace packages only**. Critical-path BFS runs over
`function_calls` (max depth 8 per segment); a segment with no path renders a
visible "no path" break — a broken path after a refactor is itself signal.
The first `signature-capture` concept doubles as the chip vocabulary on path
nodes and the module × capability matrix.

## Extension roadmap (designs, not yet built)

### Test coverage overlay

HPC is the natural source: `cabal test --enable-coverage` writes `.tix` /
`.mix` under `dist-newstyle/hpc`. Loader work: a `--hpc DIR` flag parsing
tix module entries into per-module `expressions_covered / expressions_total`
— stored in `module_metrics` (two new columns, or `annotations` rows with
`kind: "coverage"` to avoid schema churn). Frontend: one more `ColorMode`
overlay on the module treemap (the git-status overlay is the template) and a
column in Package Report cards. Effort: a day; the only subtlety is mapping
tix module names (which include the unit-id) back to minard modules — the
loader already holds the unit-id ↔ package mapping.

### Eval analytics

Forge's `just eval` produces per-trial JSONL. Rather than forcing evals into
the code schema, add two tables (`eval_runs`, `eval_trials`) keyed by
`project_id` + git hash, loaded by a small `minard-loader load-evals` (or
POSTed via the server, like annotations). Because runs carry git hashes,
they join onto snapshots — enabling "score by module churn since last run"
and regression timelines in a Reports-lens page. The Domain-lens pattern
applies: an `evals` section in `minard-domain.json` naming the JSONL glob
and score fields keeps it project-configurable.

### Session-trace analytics

Forge session logs are event-sourced JSONL — the same shape minard's own
`forge trace`/`web` consume. The high-leverage join is traces × code:
tool-call events name tools; tools map to handler declarations; suddenly
"which code paths do live sessions actually exercise" is a query, and a
"runtime heat" overlay on the module treemap becomes possible (the static
call graph shows what *can* run; traces show what *does*). Schema sketch:
`sessions(id, project_id, started_at, log_path)` +
`session_events(session_id, seq, kind, tool, module_hint, duration_ms)`,
loaded by a `load-trace` subcommand that understands the forge event schema
via a per-project adapter — again a `minard-domain.json` section (event-kind
→ concept mapping) rather than hardcoded forge knowledge.

All three ride the existing machinery: DuckDB tables, name-keyed joins to
modules, one API endpoint, one scene (or an overlay on an existing one).
