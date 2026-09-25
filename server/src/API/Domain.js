// Domain lens: per-project concept analytics driven by a config file in the
// analyzed repo (<repo>/minard-domain.json or <repo>/dev/minard-domain.json).
// Concept kinds:
//   signature-capture — regex with ONE capture group over type signatures,
//                       aggregated as a module × symbol matrix
//   signature-match   — regex over type signatures (per-module counts + tops)
//   module-prefix     — dotted module-name prefixes
//   instance-of       — instances of the named classes
// criticalPaths: (module, decl) waypoints; we BFS the loaded call graph
// between consecutive anchors and return the full chains with signatures and
// capability chips (first signature-capture concept applied to each node).

import { existsSync, readFileSync } from 'fs';
import { resolve } from 'path';

// Where a repo keeps its domain config: the root, or dev/ for repos that keep
// development tooling there. The root file wins when both exist.
const DOMAIN_CONFIG_LOCATIONS = ['minard-domain.json', 'dev/minard-domain.json'];

const domainConfigPath = (repoPath) =>
  DOMAIN_CONFIG_LOCATIONS.map((location) => resolve(repoPath, location)).find((path) => existsSync(path));

const readDomainConfig = (repoPath) => {
  const path = domainConfigPath(repoPath);
  if (!path) throw new Error('no domain config');
  return JSON.parse(readFileSync(path, 'utf8'));
};

const q = (db, sql, params = []) =>
  new Promise((res, rej) =>
    db.all(sql, ...params, (e, rows) => (e ? rej(e) : res(rows || []))));

const esc = (s) => String(s).replace(/'/g, "''");

// The ids of this project's workspace modules that are in the code scope.
// `inScope(alias)` is the scope's SQL predicate over a modules alias
// (API.Scope.moduleInScope).
const moduleScope = (wsScope, inScope) => `
    SELECT sm.id FROM modules sm
    WHERE sm.package_version_id IN (${wsScope}) AND ${inScope('sm')}`;

export function getDomainSummaryJson_(db) {
  return function (inScope) {
    return function () {
      return getDomainSummary(db, inScope).catch((e) =>
        JSON.stringify({ configured: false, reason: 'domain summary failed: ' + e.message, concepts: [], criticalPaths: [] }));
    };
  };
}

async function getDomainSummary(db, inScope) {
  const proj = await q(db,
    "SELECT id, COALESCE(repo_path, '.') AS repo_path FROM projects WHERE id = (SELECT MIN(id) FROM projects)");
  if (!proj.length) {
    return JSON.stringify({ configured: false, reason: 'no projects loaded', concepts: [], criticalPaths: [] });
  }
  const projectId = Number(proj[0].id);
  const repoPath = proj[0].repo_path === '.' || !proj[0].repo_path
    ? process.cwd().replace(/\/server$/, '')
    : proj[0].repo_path;

  const cfgPath = domainConfigPath(repoPath);
  if (!cfgPath) {
    return JSON.stringify({
      configured: false,
      reason: 'no ' + DOMAIN_CONFIG_LOCATIONS.join(' or ') + ' found in ' + repoPath,
      configPath: resolve(repoPath, DOMAIN_CONFIG_LOCATIONS[0]), concepts: [], criticalPaths: []
    });
  }
  let cfg;
  try {
    cfg = JSON.parse(readFileSync(cfgPath, 'utf8'));
  } catch (e) {
    return JSON.stringify({ configured: false, reason: cfgPath + ': ' + e.message, concepts: [], criticalPaths: [] });
  }

  // Workspace scope: this project's latest snapshot's workspace packages.
  const wsScope = `
    SELECT pv.id FROM package_versions pv
    JOIN snapshot_packages sp ON sp.package_version_id = pv.id
    WHERE sp.snapshot_id = (SELECT MAX(id) FROM snapshots WHERE project_id = ${projectId})
      AND pv.source = 'workspace'`;

  const modScope = moduleScope(wsScope, inScope);

  const concepts = [];
  for (const c of cfg.concepts || []) {
    try {
      concepts.push(await runConcept(db, modScope, c));
    } catch (e) {
      concepts.push({ ...c, error: e.message, total: 0, modules: [] });
    }
  }

  const criticalPaths = await runCriticalPaths(db, modScope, cfg, concepts);

  const tour = (cfg.tour || []).map((st) => ({
    title: st.title || '', prose: st.prose || '',
    target: st.target ? { moduleName: st.target.module || '', decl: st.target.decl || '' } : null
  }));
  return JSON.stringify({ configured: true, projectId, configPath: cfgPath, concepts, criticalPaths, tour });
}

async function runConcept(db, modScope, c) {
  const base = { id: c.id, name: c.name, kind: c.kind, description: c.description || '' };

  if (c.kind === 'signature-capture') {
    const rows = await q(db, `
      SELECT m.name AS moduleName, sym, COUNT(*) AS n
      FROM declarations d
      JOIN modules m ON d.module_id = m.id,
      UNNEST(regexp_extract_all(d.type_signature, '${esc(c.pattern)}', 1)) AS t(sym)
      WHERE m.id IN (${modScope}) AND d.type_signature IS NOT NULL
      GROUP BY 1, 2 ORDER BY 1, 2`);
    const symbols = [...new Set(rows.map((r) => r.sym))].sort();
    const byModule = new Map();
    for (const r of rows) {
      if (!byModule.has(r.moduleName)) byModule.set(r.moduleName, {});
      byModule.get(r.moduleName)[r.sym] = Number(r.n);
    }
    const matrix = [...byModule.entries()]
      .map(([moduleName, counts]) => ({ moduleName, counts, total: Object.values(counts).reduce((a, b) => a + b, 0) }))
      .sort((a, b) => b.total - a.total);
    return { ...base, pattern: c.pattern, symbols, matrix,
      total: rows.reduce((a, r) => a + Number(r.n), 0),
      modules: matrix.map((m) => ({ moduleName: m.moduleName, n: m.total })) };
  }

  if (c.kind === 'signature-match') {
    const mods = await q(db, `
      SELECT m.name AS moduleName, COUNT(*) AS n
      FROM declarations d JOIN modules m ON d.module_id = m.id
      WHERE m.id IN (${modScope})
        AND d.type_signature IS NOT NULL
        AND regexp_matches(d.type_signature, '${esc(c.pattern)}')
      GROUP BY 1 ORDER BY n DESC`);
    const top = await q(db, `
      SELECT d.name AS name, m.name AS moduleName, substr(d.type_signature, 1, 140) AS sig
      FROM declarations d JOIN modules m ON d.module_id = m.id
      WHERE m.id IN (${modScope})
        AND d.type_signature IS NOT NULL
        AND regexp_matches(d.type_signature, '${esc(c.pattern)}')
      ORDER BY m.name, d.name LIMIT 60`);
    return { ...base, pattern: c.pattern,
      total: mods.reduce((a, r) => a + Number(r.n), 0),
      modules: mods.map((r) => ({ moduleName: r.moduleName, n: Number(r.n) })),
      top };
  }

  if (c.kind === 'module-prefix') {
    const prefixes = c.prefixes || [];
    const cond = prefixes
      .map((p) => `(m.name = '${esc(p)}' OR m.name LIKE '${esc(p)}.%')`)
      .join(' OR ') || 'FALSE';
    const mods = await q(db, `
      SELECT m.name AS moduleName, COUNT(d.id) AS n, COALESCE(MAX(m.loc), 0) AS loc
      FROM modules m LEFT JOIN declarations d ON d.module_id = m.id
      WHERE m.id IN (${modScope}) AND (${cond})
      GROUP BY 1 ORDER BY 1`);
    return { ...base, prefixes,
      total: mods.length,
      loc: mods.reduce((a, r) => a + Number(r.loc), 0),
      modules: mods.map((r) => ({ moduleName: r.moduleName, n: Number(r.n), loc: Number(r.loc) })) };
  }

  if (c.kind === 'instance-of') {
    const classes = (c.classes || []).map((x) => `'${esc(x)}'`).join(', ') || "''";
    const rows = await q(db, `
      SELECT SPLIT_PART(cd.type_signature, ' ', 1) AS clazz, cd.name AS instanceName, m.name AS moduleName
      FROM child_declarations cd
      JOIN declarations d ON cd.declaration_id = d.id
      JOIN modules m ON d.module_id = m.id
      WHERE m.id IN (${modScope})
        AND cd.kind = 'instance'
        AND SPLIT_PART(cd.type_signature, ' ', 1) IN (${classes})
      ORDER BY clazz, moduleName, instanceName`);
    const perModule = new Map();
    for (const r of rows) perModule.set(r.moduleName, (perModule.get(r.moduleName) || 0) + 1);
    return { ...base, classes: c.classes || [],
      total: rows.length,
      modules: [...perModule.entries()].map(([moduleName, n]) => ({ moduleName, n })).sort((a, b) => b.n - a.n),
      instances: rows };
  }

  if (c.kind === 'decl-set') {
    const decls = [];
    for (const seed of c.decls || []) {
      const rows = await q(db, `
        SELECT m.name AS moduleName, d.name AS name, d.kind AS kind,
               d.type_signature AS sig, d.comments AS doc,
               (SELECT COUNT(DISTINCT fc.caller_module_id || '.' || fc.caller_name)
                FROM function_calls fc
                WHERE fc.callee_module = m.name AND fc.callee_name = d.name
                  AND fc.caller_module_id IN (${modScope})) AS callers,
               (SELECT COUNT(*) FROM function_calls fc
                WHERE fc.caller_module_id = m.id AND fc.caller_name = d.name) AS callees
        FROM declarations d JOIN modules m ON d.module_id = m.id
        WHERE m.id IN (${modScope})
          AND m.name = '${esc(seed.module)}' AND d.name = '${esc(seed.decl)}'
        LIMIT 1`);
      if (rows.length) {
        const r = rows[0];
        decls.push({
          label: seed.label || r.name, moduleName: r.moduleName, name: r.name,
          kind: r.kind, sig: r.sig, doc: r.doc,
          callers: Number(r.callers), callees: Number(r.callees)
        });
      } else {
        decls.push({ label: seed.label || seed.decl, moduleName: seed.module, name: seed.decl,
          kind: null, sig: null, doc: 'not found in the loaded snapshot', callers: 0, callees: 0 });
      }
    }
    return { ...base, total: decls.length, modules: [], decls };
  }

  return { ...base, error: 'unknown concept kind: ' + c.kind, total: 0, modules: [] };
}

async function runCriticalPaths(db, modScope, cfg, concepts) {
  const paths = cfg.criticalPaths || [];
  if (!paths.length) return [];

  // Call-graph edges from workspace modules in the code scope.
  const edgeRows = await q(db, `
    SELECT m.name AS cm, fc.caller_name AS cn, fc.callee_module AS xm, fc.callee_name AS xn
    FROM function_calls fc JOIN modules m ON fc.caller_module_id = m.id
    WHERE m.id IN (${modScope})`);
  const edges = new Map();
  for (const r of edgeRows) {
    const k = r.cm + ' ' + r.cn;
    if (!edges.has(k)) edges.set(k, []);
    edges.get(k).push([r.xm, r.xn]);
  }

  const bfs = (src, dst, maxDepth = 8) => {
    const key = (n) => n[0] + ' ' + n[1];
    const queue = [[src, [src]]];
    const seen = new Set([key(src)]);
    while (queue.length) {
      const [node, path] = queue.shift();
      if (node[0] === dst[0] && node[1] === dst[1]) return path;
      if (path.length > maxDepth) continue;
      for (const nxt of edges.get(key(node)) || []) {
        if (!seen.has(key(nxt))) {
          seen.add(key(nxt));
          queue.push([nxt, path.concat([nxt])]);
        }
      }
    }
    return null;
  };

  // Capability chips: first signature-capture concept's pattern.
  const capture = (cfg.concepts || []).find((c) => c.kind === 'signature-capture');
  const chipRe = capture ? new RegExp(capture.pattern, 'g') : null;

  const results = [];
  for (const p of paths) {
    const anchors = (p.anchors || []).map((a) => [a.module, a.decl]);
    const segments = [];
    const nodeSet = new Set();
    for (let i = 0; i + 1 < anchors.length; i++) {
      const found = bfs(anchors[i], anchors[i + 1]);
      segments.push({
        from: { moduleName: anchors[i][0], decl: anchors[i][1] },
        to: { moduleName: anchors[i + 1][0], decl: anchors[i + 1][1] },
        found: !!found,
        nodes: (found || [anchors[i], anchors[i + 1]]).map(([m, n]) => ({ moduleName: m, decl: n }))
      });
      for (const [m, n] of found || [anchors[i], anchors[i + 1]]) nodeSet.add(m + ' ' + n);
    }

    // Node metadata (signatures) in one query.
    const pairs = [...nodeSet].map((k) => {
      const [m, n] = k.split(' ');
      return `(m.name = '${esc(m)}' AND d.name = '${esc(n)}')`;
    });
    const meta = pairs.length ? await q(db, `
      SELECT m.name AS moduleName, d.name AS decl, d.kind AS kind, substr(d.type_signature, 1, 200) AS sig
      FROM declarations d JOIN modules m ON d.module_id = m.id
      WHERE m.id IN (${modScope}) AND (${pairs.join(' OR ')})`) : [];
    const metaMap = new Map(meta.map((r) => [r.moduleName + ' ' + r.decl, r]));

    for (const seg of segments) {
      for (const node of seg.nodes) {
        const info = metaMap.get(node.moduleName + ' ' + node.decl);
        node.kind = info ? info.kind : null;      // null: non-exported helper
        node.sig = info ? info.sig : null;
        node.chips = [];
        if (chipRe && info && info.sig) {
          for (const m of info.sig.matchAll(chipRe)) node.chips.push(m[1]);
          node.chips = [...new Set(node.chips)];
        }
      }
    }

    results.push({ id: p.id, name: p.name, description: p.description || '', segments });
  }
  return results;
}

// ============================================================================
// Explorer: single-declaration deep detail (+ name resolution)
// GET /api/v2/domain/decl?name=N[&module=M]
// ============================================================================

export function getDomainDeclJson_(db) {
  return function (inScope) {
    return function (moduleName) {
      return function (declName) {
        return function () {
          return getDomainDecl(db, inScope, moduleName || null, declName).catch((e) =>
            JSON.stringify({ found: false, reason: 'lookup failed: ' + e.message }));
        };
      };
    };
  };
}

// The declaration itself resolves in the whole workspace; its callers are
// limited to the code scope.
async function getDomainDecl(db, inScope, moduleName, declName) {
  const proj = await q(db,
    "SELECT id, COALESCE(repo_path, '.') AS repo_path FROM projects WHERE id = (SELECT MIN(id) FROM projects)");
  if (!proj.length) return JSON.stringify({ found: false, reason: 'no projects loaded' });
  const projectId = Number(proj[0].id);
  const wsScope = `
    SELECT pv.id FROM package_versions pv
    JOIN snapshot_packages sp ON sp.package_version_id = pv.id
    WHERE sp.snapshot_id = (SELECT MAX(id) FROM snapshots WHERE project_id = ${projectId})
      AND pv.source = 'workspace'`;

  // Capability chip pattern from the repo's domain config (best effort).
  let chipRe = null;
  try {
    const repoPath = proj[0].repo_path === '.' || !proj[0].repo_path
      ? process.cwd().replace(/\/server$/, '') : proj[0].repo_path;
    const cfg = readDomainConfig(repoPath);
    const capture = (cfg.concepts || []).find((c) => c.kind === 'signature-capture');
    if (capture) chipRe = new RegExp(capture.pattern, 'g');
  } catch (_e) { /* no config, no chips */ }

  // Resolve the declaration (by module+name, or by unique name).
  const whereMod = moduleName ? `AND m.name = '${esc(moduleName)}'` : '';
  const declQuery = (modClause) => q(db, `
    SELECT d.id AS declId, m.id AS moduleId, m.name AS moduleName, d.name AS name,
           d.kind AS kind, d.type_signature AS sig, d.comments AS doc
    FROM declarations d JOIN modules m ON d.module_id = m.id
    WHERE m.package_version_id IN (${wsScope}) AND d.name = '${esc(declName)}' ${modClause}
    ORDER BY CASE d.kind
      WHEN 'data' THEN 0 WHEN 'newtype' THEN 1 WHEN 'type_synonym' THEN 2
      WHEN 'type_class' THEN 3 ELSE 4 END, m.name`);
  let cands = await declQuery(whereMod);
  let viaBarrel = null;
  if (!cands.length && moduleName) {
    // Barrel module? Follow re-exports to the defining module.
    const reex = await q(db, `
      SELECT DISTINCT mr.source_module AS src
      FROM module_reexports mr
      JOIN modules m ON m.id = mr.module_id
      WHERE m.package_version_id IN (${wsScope}) AND m.name = '${esc(moduleName)}'
        AND mr.declaration_name = '${esc(declName)}'`);
    if (reex.length) {
      cands = await declQuery(`AND m.name = '${esc(reex[0].src)}'`);
      if (cands.length) viaBarrel = moduleName;
    }
  }
  if (!cands.length) {
    // Fall back to name-only resolution (helps types re-exported under aliases).
    cands = await declQuery('');
    if (cands.length && moduleName) viaBarrel = moduleName;
  }
  if (!cands.length) return JSON.stringify({ found: false, reason: 'not found: ' + declName });
  const d = cands[0];

  const chips = (sig) => {
    if (!chipRe || !sig) return [];
    const out = new Set();
    for (const m of sig.matchAll(chipRe)) out.add(m[1]);
    return [...out];
  };

  const children = await q(db, `
    SELECT cd.name AS name, cd.kind AS kind, cd.type_signature AS sig, cd.comments AS doc
    FROM child_declarations cd
    WHERE cd.declaration_id = ${Number(d.declId)}
    ORDER BY CASE cd.kind WHEN 'constructor' THEN 0 WHEN 'field' THEN 1 ELSE 2 END, cd.name`);

  const callers = await q(db, `
    SELECT m.name AS moduleName, fc.caller_name AS name, COUNT(*) AS n,
           MAX(d2.type_signature) AS sig, MAX(m.component_kind) AS componentKind
    FROM function_calls fc
    JOIN modules m ON fc.caller_module_id = m.id
    LEFT JOIN declarations d2 ON d2.module_id = m.id AND d2.name = fc.caller_name
    WHERE m.id IN (${moduleScope(wsScope, inScope)})
      AND fc.callee_module = '${esc(d.moduleName)}' AND fc.callee_name = '${esc(declName)}'
    GROUP BY 1, 2 ORDER BY n DESC, 1, 2 LIMIT 40`);

  const callees = await q(db, `
    SELECT fc.callee_module AS moduleName, fc.callee_name AS name,
           SUM(fc.call_count) AS n, fc.is_cross_module AS cross,
           MAX(d2.type_signature) AS sig
    FROM function_calls fc
    JOIN modules m ON fc.caller_module_id = m.id
    LEFT JOIN modules m2 ON m2.name = fc.callee_module AND m2.package_version_id IN (${wsScope})
    LEFT JOIN declarations d2 ON d2.module_id = m2.id AND d2.name = fc.callee_name
    WHERE m.id = ${Number(d.moduleId)} AND fc.caller_name = '${esc(declName)}'
    GROUP BY 1, 2, 4 ORDER BY n DESC, 1, 2 LIMIT 60`);

  // Which callee modules are internal (workspace) — internal ones are navigable.
  const internalMods = new Set(
    (await q(db, `SELECT name FROM modules WHERE package_version_id IN (${wsScope})`)).map((r) => r.name));

  return JSON.stringify({
    found: true,
    viaBarrel,
    declaration: {
      moduleName: d.moduleName, name: d.name, kind: d.kind,
      sig: d.sig, doc: d.doc, chips: chips(d.sig)
    },
    candidates: cands.length > 1
      ? cands.slice(1).map((c) => ({ moduleName: c.moduleName, name: c.name, kind: c.kind }))
      : [],
    children: children.map((c) => ({ name: c.name, kind: c.kind, sig: c.sig, doc: c.doc })),
    callers: callers.map((r) => ({ moduleName: r.moduleName, name: r.name, n: Number(r.n), sig: r.sig, internal: true,
      componentKind: r.componentKind || null })),
    callees: callees.map((r) => ({ moduleName: r.moduleName, name: r.name, n: Number(r.n), sig: r.sig, internal: internalMods.has(r.moduleName) }))
  });
}

// ============================================================================
// Orientation: computed "what matters here" — the core, key interfaces,
// key types, periphery. GET /api/v2/domain/orientation
// ============================================================================

export function getDomainOrientationJson_(db) {
  return function (isProduction) {
    return function () {
      return getDomainOrientation(db, isProduction).catch((e) =>
        JSON.stringify({ ok: false, reason: 'orientation failed: ' + e.message }));
    };
  };
}

const firstSentences = (doc, n = 2) => {
  if (!doc) return null;
  const flat = String(doc).replace(/\s+/g, ' ').trim();
  const parts = flat.split(/(?<=\.)\s+/);
  return parts.slice(0, n).join(' ');
};

// `isProduction(alias)` is the SQL predicate for production modules
// (API.Scope.productionModule): orientation always ranks production code.
async function getDomainOrientation(db, isProduction) {
  const proj = await q(db,
    "SELECT id FROM projects WHERE id = (SELECT MIN(id) FROM projects)");
  if (!proj.length) return JSON.stringify({ ok: false, reason: 'no projects loaded' });
  const projectId = Number(proj[0].id);
  const wsScope = `
    SELECT pv.id FROM package_versions pv
    JOIN snapshot_packages sp ON sp.package_version_id = pv.id
    WHERE sp.snapshot_id = (SELECT MAX(id) FROM snapshots WHERE project_id = ${projectId})
      AND pv.source = 'workspace'`;
  // Role scoping: rankings answer "what matters in the PRODUCT" — test and
  // example code pollutes every metric (a third of forge's modules are
  // tests), so it is excluded from the ranked sets: modules of test and
  // benchmark components, plus packages named like tests or examples (the
  // only signal for backends that do not record component kinds).
  const corePackages = wsScope + `
      AND pv.name NOT SIMILAR TO '.*(test|spec|tests).*'
      AND pv.name NOT SIMILAR TO '.*(example|demo).*'`;
  const coreScope = `
    SELECT cm0.id FROM modules cm0
    WHERE cm0.package_version_id IN (${corePackages}) AND ${isProduction('cm0')}`;

  // ---- Core modules: ranked by who depends on them ----
  // afferent imports + distinct calling modules + a churn signal, LOC-aware.
  const core = await q(db, `
    WITH ws_mods AS (
      SELECT m.id, m.name, m.comments, m.loc, pv.name AS pkg
      FROM modules m JOIN package_versions pv ON m.package_version_id = pv.id
      WHERE m.id IN (${coreScope})
    ),
    callin AS (
      SELECT fc.callee_module AS name, COUNT(DISTINCT fc.caller_module_id) AS caller_mods
      FROM function_calls fc
      JOIN modules cm ON cm.id = fc.caller_module_id
      WHERE cm.id IN (${coreScope}) AND fc.is_cross_module
      GROUP BY 1
    )
    SELECT w.name AS moduleName, w.pkg AS packageName, w.comments AS doc, w.loc AS loc,
           (SELECT a.value FROM annotations a WHERE a.target_type = 'module'
             AND a.target_id = w.name AND a.status IN ('proposed', 'confirmed')
             ORDER BY a.id DESC LIMIT 1) AS note,
           (SELECT a.source FROM annotations a WHERE a.target_type = 'module'
             AND a.target_id = w.name AND a.status IN ('proposed', 'confirmed')
             ORDER BY a.id DESC LIMIT 1) AS noteSource,
           COALESCE(mm.afferent_coupling, 0) AS afferent,
           COALESCE(c.caller_mods, 0) AS callerMods,
           COALESCE(mm.commit_count, 0) AS commits,
           (COALESCE(mm.afferent_coupling, 0) * 2 + COALESCE(c.caller_mods, 0) * 3
             + LEAST(COALESCE(mm.commit_count, 0), 15)) AS score
    FROM ws_mods w
    LEFT JOIN module_metrics mm ON mm.module_id = w.id
    LEFT JOIN callin c ON c.name = w.name
    ORDER BY score DESC
    LIMIT 10`);

  // ---- Key interfaces: exported values ranked by distinct calling modules ----
  const keyValues = await q(db, `
    SELECT fc.callee_module AS moduleName, fc.callee_name AS name,
           COUNT(DISTINCT fc.caller_module_id) AS callerMods,
           SUM(fc.call_count) AS sites,
           MAX(d.type_signature) AS sig, MAX(d.comments) AS doc
    FROM function_calls fc
    JOIN modules cm ON cm.id = fc.caller_module_id
    JOIN modules dm ON dm.name = fc.callee_module AND dm.package_version_id IN (${wsScope})
    JOIN package_versions dpv ON dpv.id = dm.package_version_id
    JOIN declarations d ON d.module_id = dm.id AND d.name = fc.callee_name AND d.kind IN ('value', 'foreign')
    WHERE cm.id IN (${coreScope}) AND fc.is_cross_module
      AND dpv.name NOT LIKE '%test%' AND dpv.name NOT LIKE '%spec%'
    GROUP BY 1, 2
    ORDER BY callerMods DESC, sites DESC
    LIMIT 14`);

  // ---- Key types: type declarations most mentioned across signatures ----
  const typeDecls = await q(db, `
    SELECT d.id AS declId, d.name AS name, m.name AS moduleName, d.kind AS kind, d.comments AS doc
    FROM declarations d JOIN modules m ON d.module_id = m.id
    WHERE m.id IN (${coreScope})
      AND d.kind IN ('data', 'newtype', 'type_synonym', 'type_class')`);
  const sigs = await q(db, `
    SELECT m.name AS moduleName, d.type_signature AS sig
    FROM declarations d JOIN modules m ON d.module_id = m.id
    WHERE m.id IN (${coreScope}) AND d.type_signature IS NOT NULL`);
  const childCounts = await q(db, `
    SELECT cd.declaration_id AS id, cd.kind AS kind, COUNT(*) AS n
    FROM child_declarations cd
    JOIN declarations d ON d.id = cd.declaration_id
    JOIN modules m ON d.module_id = m.id
    WHERE m.package_version_id IN (${wsScope})
    GROUP BY 1, 2`);
  const childMap = new Map();
  for (const r of childCounts) {
    const k = Number(r.id);
    if (!childMap.has(k)) childMap.set(k, {});
    childMap.get(k)[r.kind] = Number(r.n);
  }
  // Count distinct modules whose signatures mention each type name.
  const typeNames = new Map(typeDecls.map((t) => [t.name, t]));
  const mentions = new Map(); // name -> Set(module)
  for (const s of sigs) {
    if (!s.sig) continue;
    for (const tok of s.sig.split(/[^A-Za-z0-9_']+/)) {
      if (typeNames.has(tok)) {
        if (!mentions.has(tok)) mentions.set(tok, new Set());
        mentions.get(tok).add(s.moduleName);
      }
    }
  }
  const keyTypes = [...mentions.entries()]
    .map(([name, mods]) => {
      const t = typeNames.get(name);
      const ch = childMap.get(Number(t.declId)) || {};
      return { name, moduleName: t.moduleName, kind: t.kind,
        doc: firstSentences(t.doc), mentioningModules: mods.size,
        fields: ch.field || 0, constructors: ch.constructor || 0 };
    })
    .sort((a, b) => b.mentioningModules - a.mentioningModules)
    .slice(0, 14);

  // ---- Periphery: workspace modules nothing imports or production code calls into ----
  const periphery = await q(db, `
    WITH ws_mods AS (
      SELECT m.id, m.name, m.comments, m.loc, pv.name AS pkg, pv.bundle_module AS bundle
      FROM modules m JOIN package_versions pv ON m.package_version_id = pv.id
      WHERE m.id IN (${coreScope})
    )
    SELECT w.name AS moduleName, w.pkg AS packageName, w.comments AS doc, w.loc AS loc,
           (w.bundle IS NOT NULL) AS hasBundle,
           COALESCE(mm.efferent_coupling, 0) AS efferent
    FROM ws_mods w
    LEFT JOIN module_metrics mm ON mm.module_id = w.id
    WHERE COALESCE(mm.afferent_coupling, 0) = 0
      AND NOT EXISTS (
        SELECT 1 FROM function_calls fc
        JOIN modules cm ON cm.id = fc.caller_module_id
        WHERE fc.callee_module = w.name AND fc.is_cross_module
          AND cm.id IN (${moduleScope(wsScope, isProduction)}))
      AND w.name <> COALESCE(w.bundle, '')
    ORDER BY COALESCE(w.loc, 0) DESC
    LIMIT 30`);

  // ---- Layer matrix: import edges between configured architecture layers ----
  let layersOut = null;
  try {
    const repoPathRow = await q(db, "SELECT COALESCE(repo_path, '.') AS rp FROM projects WHERE id = " + projectId);
    const rp = repoPathRow[0].rp === '.' ? process.cwd().replace(/\/server$/, '') : repoPathRow[0].rp;
    const cfg = readDomainConfig(rp);
    const layers = (cfg.orientation && cfg.orientation.layers) || [];
    if (layers.length) {
      const mods = await q(db, `
        SELECT m.id, m.name FROM modules m
        WHERE m.id IN (${coreScope})`);
      const layerOf = (name) => {
        for (let i = 0; i < layers.length; i++) {
          for (const p of layers[i].prefixes || []) {
            if (name === p || name.startsWith(p + '.')) return i;
          }
        }
        return -1;
      };
      const byId = new Map(mods.map((m) => [Number(m.id), layerOf(m.name)]));
      const byName = new Map(mods.map((m) => [m.name, layerOf(m.name)]));
      const edges = await q(db, `
        SELECT DISTINCT mi.module_id AS src, mi.imported_module AS dst
        FROM module_imports mi
        JOIN modules m ON m.id = mi.module_id
        WHERE m.id IN (${coreScope})`);
      const n = layers.length;
      const matrix = Array.from({ length: n }, () => Array(n).fill(0));
      for (const e of edges) {
        const a = byId.get(Number(e.src));
        const b = byName.get(e.dst);
        if (a != null && b != null && a >= 0 && b >= 0 && a !== b) matrix[a][b]++;
      }
      const violations = [];
      for (let i = 0; i < n; i++) for (let j = 0; j < i; j++) {
        // layers are ordered top (CLI) -> bottom (Runtime/Kernel); an edge
        // from a LOWER layer up to a HIGHER one is an upward dependency.
        if (matrix[i][j] > 0 && i > j) violations.push({ from: layers[i].name, to: layers[j].name, edges: matrix[i][j] });
      }
      layersOut = { names: layers.map((l) => l.name), matrix, violations };
    }
  } catch (_e) { /* no config or unreadable — omit layers */ }

  // Entry surface: the configured TOP layer (CLI edge etc.) plus Main modules
  // and bundle carriers — roots by design, not dead code.
  let topLayerPrefixes = [];
  try {
    const repoPathRow2 = await q(db, "SELECT COALESCE(repo_path, '.') AS rp FROM projects WHERE id = " + projectId);
    const rp2 = repoPathRow2[0].rp === '.' ? process.cwd().replace(/\/server$/, '') : repoPathRow2[0].rp;
    const cfg2 = readDomainConfig(rp2);
    const ls = (cfg2.orientation && cfg2.orientation.layers) || [];
    if (ls.length) topLayerPrefixes = ls[0].prefixes || [];
  } catch (_e) { /* no config */ }
  const inTopLayer = (name) =>
    topLayerPrefixes.some((p) => name === p || String(name).startsWith(p + '.'));
  const isEntry = (r) => Boolean(r.hasBundle) || Number(r.efferent) >= 8
    || r.moduleName === 'Main' || String(r.moduleName).endsWith('.Main')
    || inTopLayer(r.moduleName);

  return JSON.stringify({
    ok: true,
    layers: layersOut,
    core: core.map((r) => ({
      moduleName: r.moduleName, packageName: r.packageName,
      doc: firstSentences(r.doc), loc: r.loc == null ? null : Number(r.loc),
      note: firstSentences(r.note, 2), noteSource: r.noteSource || null,
      afferent: Number(r.afferent), callerMods: Number(r.callerMods),
      commits: Number(r.commits), score: Number(r.score)
    })),
    keyValues: keyValues.map((r) => ({
      moduleName: r.moduleName, name: r.name,
      callerMods: Number(r.callerMods), sites: Number(r.sites),
      sig: r.sig, doc: firstSentences(r.doc)
    })),
    keyTypes,
    entrySurface: periphery.filter((r) => isEntry(r)).slice(0, 10).map((r) => ({
      moduleName: r.moduleName, packageName: r.packageName,
      doc: firstSentences(r.doc), loc: r.loc == null ? null : Number(r.loc)
    })),
    periphery: periphery.filter((r) => !isEntry(r)).slice(0, 12).map((r) => ({
      moduleName: r.moduleName, packageName: r.packageName,
      doc: firstSentences(r.doc), loc: r.loc == null ? null : Number(r.loc)
    }))
  });
}
