// Domain lens: per-project concept analytics driven by a config file in the
// analyzed repo (<repo>/minard-domain.json). Concept kinds:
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

const q = (db, sql, params = []) =>
  new Promise((res, rej) =>
    db.all(sql, ...params, (e, rows) => (e ? rej(e) : res(rows || []))));

const esc = (s) => String(s).replace(/'/g, "''");

export function getDomainSummaryJson_(db) {
  return function () {
    return getDomainSummary(db).catch((e) =>
      JSON.stringify({ configured: false, reason: 'domain summary failed: ' + e.message, concepts: [], criticalPaths: [] }));
  };
}

async function getDomainSummary(db) {
  const proj = await q(db,
    "SELECT id, COALESCE(repo_path, '.') AS repo_path FROM projects WHERE id = (SELECT MIN(id) FROM projects)");
  if (!proj.length) {
    return JSON.stringify({ configured: false, reason: 'no projects loaded', concepts: [], criticalPaths: [] });
  }
  const projectId = Number(proj[0].id);
  const repoPath = proj[0].repo_path === '.' || !proj[0].repo_path
    ? process.cwd().replace(/\/server$/, '')
    : proj[0].repo_path;

  const cfgPath = resolve(repoPath, 'minard-domain.json');
  if (!existsSync(cfgPath)) {
    return JSON.stringify({
      configured: false,
      reason: 'no minard-domain.json found in ' + repoPath,
      configPath: cfgPath, concepts: [], criticalPaths: []
    });
  }
  let cfg;
  try {
    cfg = JSON.parse(readFileSync(cfgPath, 'utf8'));
  } catch (e) {
    return JSON.stringify({ configured: false, reason: 'minard-domain.json: ' + e.message, concepts: [], criticalPaths: [] });
  }

  // Workspace scope: this project's latest snapshot's workspace packages.
  const wsScope = `
    SELECT pv.id FROM package_versions pv
    JOIN snapshot_packages sp ON sp.package_version_id = pv.id
    WHERE sp.snapshot_id = (SELECT MAX(id) FROM snapshots WHERE project_id = ${projectId})
      AND pv.source = 'workspace'`;

  const concepts = [];
  for (const c of cfg.concepts || []) {
    try {
      concepts.push(await runConcept(db, wsScope, c));
    } catch (e) {
      concepts.push({ ...c, error: e.message, total: 0, modules: [] });
    }
  }

  const criticalPaths = await runCriticalPaths(db, wsScope, cfg, concepts);

  return JSON.stringify({ configured: true, projectId, configPath: cfgPath, concepts, criticalPaths });
}

async function runConcept(db, wsScope, c) {
  const base = { id: c.id, name: c.name, kind: c.kind, description: c.description || '' };

  if (c.kind === 'signature-capture') {
    const rows = await q(db, `
      SELECT m.name AS moduleName, sym, COUNT(*) AS n
      FROM declarations d
      JOIN modules m ON d.module_id = m.id,
      UNNEST(regexp_extract_all(d.type_signature, '${esc(c.pattern)}', 1)) AS t(sym)
      WHERE m.package_version_id IN (${wsScope}) AND d.type_signature IS NOT NULL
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
      WHERE m.package_version_id IN (${wsScope})
        AND d.type_signature IS NOT NULL
        AND regexp_matches(d.type_signature, '${esc(c.pattern)}')
      GROUP BY 1 ORDER BY n DESC`);
    const top = await q(db, `
      SELECT d.name AS name, m.name AS moduleName, substr(d.type_signature, 1, 140) AS sig
      FROM declarations d JOIN modules m ON d.module_id = m.id
      WHERE m.package_version_id IN (${wsScope})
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
      WHERE m.package_version_id IN (${wsScope}) AND (${cond})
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
      WHERE m.package_version_id IN (${wsScope})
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

  return { ...base, error: 'unknown concept kind: ' + c.kind, total: 0, modules: [] };
}

async function runCriticalPaths(db, wsScope, cfg, concepts) {
  const paths = cfg.criticalPaths || [];
  if (!paths.length) return [];

  // Call-graph edges within the workspace scope.
  const edgeRows = await q(db, `
    SELECT m.name AS cm, fc.caller_name AS cn, fc.callee_module AS xm, fc.callee_name AS xn
    FROM function_calls fc JOIN modules m ON fc.caller_module_id = m.id
    WHERE m.package_version_id IN (${wsScope})`);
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
      WHERE m.package_version_id IN (${wsScope}) AND (${pairs.join(' OR ')})`) : [];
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
