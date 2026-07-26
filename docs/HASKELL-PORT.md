# Haskell Support — Design

**Status**: In progress
**Goal**: Load Haskell workspaces (first target: [forge-hs](https://github.com/phenguin/forge-hs)) into the
same DuckDB schema the PureScript loader populates, with the existing server and
frontend working near-unchanged.

## Strategy

The frontend and server consume the DuckDB schema; nothing in them requires
PureScript *data* — only a handful of places assume PureScript *conventions*
(`.purs` paths, spago concepts, `Effect` purity). So the port is:

1. **Extend `minard-loader` (Rust) with a Haskell backend.** The DB layer
   (appenders, id generation), git collection, metrics, topo layers, content
   hashes, and stale-annotation logic are language-neutral and are reused
   as-is. Only discovery + parsing is new.
2. **Generalize the server/frontend edges** that hardcode PureScript
   conventions (validation, git path mapping, purity heuristic, labels).

No separate Haskell-side extractor binary: everything the loader needs already
exists on disk in a built Haskell workspace as **SQLite + JSON + text**:

| Minard concept | PureScript source | Haskell source |
|---|---|---|
| Package universe, versions, deps | `spago.lock` | `dist-newstyle/cache/plan.json` (cabal install plan) |
| Workspace "packages" | spago workspace members | **local cabal components** (`lib:forge-internal`, `exe:forge`, `test:forge-core-test`, …) |
| Modules | `output/*/docs.json` | hiedb SQLite `mods` (`is_boot=0 AND is_real=1`) |
| Declarations (exported) | `docs.json` declarations | hiedb `exports` ⋈ `decls` (spans) |
| Child declarations | docs.json children | hiedb `exports.parent` (constructors, class members) + `v:$f…` instance defs |
| Type signatures + docs | docs.json type AST → rendered | haddock hoogle `.txt` (if built) → fallback: source `name ::` extraction |
| Module imports | `corefn.json` imports | hiedb `imports` table |
| Function calls | corefn AST walk | hiedb `refs` ⋈ decl-span containment |
| LOC / source code | `.purs` files | `.hs` files (via `mods.hs_src`) |
| Git | `git log` | unchanged |

### Why hiedb (and not GHC API / haddock JSON)

`.hie` files are written by any `-fwrite-ide-info` build and indexed by
`hiedb index` into a plain SQLite file. Reading that SQLite from Rust
(`rusqlite`) keeps the loader a single static binary with zero Haskell
toolchain dependency at load time. The forge repo already maintains such an
index (`.hie/index.hiedb`) and its `graph/` extractor proves out every query
we need (span-containment caller attribution included).

## Haskell workspace discovery

A directory is a Haskell workspace if it has `cabal.project` or a top-level
`*.cabal`. Required artifacts (all overridable by flags):

- `--hiedb PATH` — default: `<root>/.hie/index.hiedb`
- `--plan PATH` — default: newest `dist-newstyle*/cache/plan.json`
- hoogle txt: auto-discovered under `dist-newstyle/**/doc/html/**/*.txt`
  (bounded walk), optional.

`minard-loader load <path>` auto-detects PureScript vs Haskell.

## Mapping details

### Packages

- plan.json units with `style: local` → workspace packages, one minard
  package per **component**: `lib` → package name, `lib:X`/`exe:X`/`test:X` →
  `X`. Version = `pkg-version` `-<git7>` (same multi-snapshot scheme as
  PureScript workspace packages). `source = 'workspace'`.
- `style: global` + `pre-existing` units → `source = 'registry'` (Hackage +
  GHC boot libs), aggregated by `(pkg-name, pkg-version)`.
- `package_dependencies`: unit `depends` (unit-ids) mapped to package names.
- `snapshot_packages.is_direct` = workspace membership (same semantics as the
  PureScript loader).
- `bundle_module`: exe components get their `Main` module (the generic
  Main-detection phase already does this).

### Declarations

hiedb `exports` gives exported names with occ-namespace prefixes
(`v:`/`t:`/`c:`/`f:`) and parent links. Kinds:

- `v:name` → `value` (or `foreign` if the source line starts `foreign import`)
- `t:Name` → sniff source line at the decl span: `data` | `newtype` |
  `class` → `type_class` | `type` → `type_synonym` (incl. families)
- `c:Name` with parent → child `constructor`
- `v:name` with class parent → child `class_member`
- `v:$f<Class><Type>` defs → child `instance` on the class declaration
  (internal classes only), `type_signature = "<Class> <Type>"` so the
  `type_class_instances` view's `SPLIT_PART(instance_type,' ',1)` works.

Signatures/comments: hoogle txt lookup by `(module, name)`; fallback to
extracting the `name :: …` block from source. `source_code` = decl span from
hiedb `decls`, extended upward over the signature and haddock comment lines.
`source_span` stored as JSON text `{"start":[l,c],"end":[l,c],"name":"<repo-relative path>"}`
— the server's module-source/blame endpoints depend on `name`.

### Function calls

Port of forge's `graph/src` attribution (proven on this exact data):

- refs with `is_generated = 0`, occ namespace `v:` (skip `v:$f…`, `t:`, `c:`)
- skip refs whose position equals the name's own binder position
  (self-loop guard; genuine recursion is kept — parity with the PureScript
  loader which also drops direct self-recursion)
- caller = innermost enclosing decl span in the same file (hiedb `decls`
  spans cover whole declarations; `defs` spans are name tokens only)
- `callee_module` = defining module of the ref; `is_cross_module` =
  defining module ≠ containing module
- aggregate to one row per (caller_module, caller, callee_module, callee)
  with `call_count` = number of ref sites (an upgrade over the PureScript
  loader's constant 1; the schema always had the column).

### Module imports

hiedb `imports` rows store the *source text* of the import target, so
alias rows (`import … as T` recorded as `T`) are filtered: keep targets that
resolve to known modules or look canonical (contain `.` or equal a known
single-segment module like `Prelude`).

### Git / metrics / layers

Reused. One generalization: the git log pathspec (`-- src/`) becomes the set
of workspace source roots (or the repo root) so Haskell layouts
(`src-core/`, `app/`, `test-core/`, …) get history.

## Server/frontend generalization (tracked separately)

- `projects/validate`: accept Haskell workspaces (cabal.project + hiedb
  presence instead of spago.lock + output/).
- git status/commit-files: include `.hs`, map paths→modules via the DB's
  module paths instead of hardcoded `.purs` prefixes.
- purity overlay: `Effect`-in-signature heuristic gains an `IO`/monadic
  equivalent (exact rule per frontend audit).
- labels: "spago"/"PureScript" strings where user-visible.

## Parity notes / deliberate gaps (v1)

- Registry (Hackage) packages get no module lists (PureScript gets them from
  `output/`; Haskell would need `ghc-pkg` enumeration — possible later).
  Dependency-universe views (Anatomy beeswarm) need only packages + deps,
  which we have.
- `child_declarations` for record fields: skipped in v1.
- Re-exports: not extracted (hiedb has no re-export table).
