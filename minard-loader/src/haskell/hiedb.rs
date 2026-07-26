//! Read-only access to a hiedb SQLite index (built by `hiedb index` over the
//! `.hie` files a GHC build emits with `-fwrite-ide-info`).
//!
//! Every fact query filters `is_boot = 0 AND is_real = 1` — stale `.hie`
//! files for deleted modules otherwise inject ghost modules.

use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::Path;

use crate::error::Result;

/// A workspace module row from `mods`.
#[derive(Debug, Clone)]
pub struct HieModule {
    pub hie_file: String,
    pub module: String,
    pub unit: String,
    pub hs_src: Option<String>,
}

/// A whole-declaration span from `decls` (covers the full binding).
#[derive(Debug, Clone)]
pub struct HieDecl {
    pub hie_file: String,
    pub occ: String,
    pub sl: i64,
    pub sc: i64,
    pub el: i64,
    pub ec: i64,
}

/// A binder name-token position from `defs` (often zero-width).
#[derive(Debug, Clone)]
pub struct HieDef {
    pub hie_file: String,
    pub occ: String,
    pub sl: i64,
    pub sc: i64,
}

/// An export-list entry: name + defining module + optional parent.
#[derive(Debug, Clone)]
pub struct HieExport {
    pub hie_file: String,
    pub occ: String,
    pub def_mod: String,
    pub parent: Option<String>,
    pub parent_mod: Option<String>,
}

/// A reference site: occ + defining module, at a position in `hie_file`.
#[derive(Debug, Clone)]
pub struct HieRef {
    pub hie_file: String,
    pub occ: String,
    pub def_mod: String,
    pub sl: i64,
    pub sc: i64,
}

pub struct HieDb {
    conn: Connection,
}

impl HieDb {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(Self { conn })
    }

    pub fn modules(&self) -> Result<Vec<HieModule>> {
        let mut stmt = self.conn.prepare(
            "SELECT hieFile, mod, unit, hs_src FROM mods
             WHERE is_boot = 0 AND is_real = 1",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(HieModule {
                hie_file: r.get(0)?,
                module: r.get(1)?,
                unit: r.get(2)?,
                hs_src: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Whole-declaration spans, grouped by hie_file.
    pub fn decls_by_file(&self) -> Result<HashMap<String, Vec<HieDecl>>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.hieFile, d.occ, d.sl, d.sc, d.el, d.ec
             FROM decls d JOIN mods m ON m.hieFile = d.hieFile
             WHERE m.is_boot = 0 AND m.is_real = 1",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(HieDecl {
                hie_file: r.get(0)?,
                occ: r.get(1)?,
                sl: r.get(2)?,
                sc: r.get(3)?,
                el: r.get(4)?,
                ec: r.get(5)?,
            })
        })?;
        let mut map: HashMap<String, Vec<HieDecl>> = HashMap::new();
        for row in rows {
            let d = row?;
            map.entry(d.hie_file.clone()).or_default().push(d);
        }
        Ok(map)
    }

    /// Binder positions, grouped by hie_file: occ -> (sl, sc).
    pub fn defs_by_file(&self) -> Result<HashMap<String, HashMap<String, (i64, i64)>>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.hieFile, d.occ, d.sl, d.sc
             FROM defs d JOIN mods m ON m.hieFile = d.hieFile
             WHERE m.is_boot = 0 AND m.is_real = 1",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(HieDef {
                hie_file: r.get(0)?,
                occ: r.get(1)?,
                sl: r.get(2)?,
                sc: r.get(3)?,
            })
        })?;
        let mut map: HashMap<String, HashMap<String, (i64, i64)>> = HashMap::new();
        for row in rows {
            let d = row?;
            map.entry(d.hie_file).or_default().insert(d.occ, (d.sl, d.sc));
        }
        Ok(map)
    }

    /// Export-list entries grouped by hie_file.
    pub fn exports_by_file(&self) -> Result<HashMap<String, Vec<HieExport>>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.hieFile, e.occ, e.mod, e.parent, e.parentMod
             FROM exports e JOIN mods m ON m.hieFile = e.hieFile
             WHERE m.is_boot = 0 AND m.is_real = 1",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(HieExport {
                hie_file: r.get(0)?,
                occ: r.get(1)?,
                def_mod: r.get(2)?,
                parent: r.get(3)?,
                parent_mod: r.get(4)?,
            })
        })?;
        let mut map: HashMap<String, Vec<HieExport>> = HashMap::new();
        for row in rows {
            let e = row?;
            map.entry(e.hie_file.clone()).or_default().push(e);
        }
        Ok(map)
    }

    /// Non-generated reference sites grouped by hie_file.
    pub fn refs_by_file(&self) -> Result<HashMap<String, Vec<HieRef>>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.hieFile, r.occ, r.mod, r.sl, r.sc
             FROM refs r JOIN mods m ON m.hieFile = r.hieFile
             WHERE m.is_boot = 0 AND m.is_real = 1 AND r.is_generated = 0",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(HieRef {
                hie_file: r.get(0)?,
                occ: r.get(1)?,
                def_mod: r.get(2)?,
                sl: r.get(3)?,
                sc: r.get(4)?,
            })
        })?;
        let mut map: HashMap<String, Vec<HieRef>> = HashMap::new();
        for row in rows {
            let rr = row?;
            map.entry(rr.hie_file.clone()).or_default().push(rr);
        }
        Ok(map)
    }

    /// Import targets per hie_file. hiedb stores the SOURCE TEXT of the
    /// import target, so rows mix canonical names with qualified aliases;
    /// the caller must filter.
    pub fn imports_by_file(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut stmt = self.conn.prepare(
            "SELECT i.hieFile, i.mod
             FROM imports i JOIN mods m ON m.hieFile = i.hieFile
             WHERE m.is_boot = 0 AND m.is_real = 1",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            let (file, target) = row?;
            map.entry(file).or_default().push(target);
        }
        Ok(map)
    }

    /// All known type/class names (for instance-name parsing).
    pub fn type_names(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT name FROM typenames")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

/// Occurrence-name helpers. hiedb occ strings carry a namespace prefix:
/// `v:` value, `t:` type, `c:` data constructor, `f:`/`f<Owner>:` field.
pub mod occ {
    pub fn namespace(occ: &str) -> &str {
        match occ.split_once(':') {
            Some((ns, _)) => ns,
            None => "",
        }
    }

    pub fn bare(occ: &str) -> &str {
        match occ.split_once(':') {
            Some((_, name)) => name,
            None => occ,
        }
    }

    pub fn is_value(occ: &str) -> bool {
        occ.starts_with("v:")
    }

    pub fn is_type(occ: &str) -> bool {
        occ.starts_with("t:")
    }

    pub fn is_constructor(occ: &str) -> bool {
        occ.starts_with("c:")
    }

    /// Compiler-generated value binding ($fShowFoo, $dmfoo, $sel:..., etc.)
    pub fn is_generated_value(occ: &str) -> bool {
        occ.starts_with("v:$")
    }

    /// Instance dictionary definition: v:$fClassType
    pub fn is_instance_dict(occ: &str) -> bool {
        occ.starts_with("v:$f")
    }
}

/// Innermost-enclosing-declaration index for one file.
///
/// hiedb `defs` spans cover only the binder name token (mostly zero-width),
/// so containment must use `decls`, whose spans cover whole declarations.
pub struct ContainmentIndex<'a> {
    decls: &'a [HieDecl],
}

impl<'a> ContainmentIndex<'a> {
    pub fn new(decls: &'a [HieDecl]) -> Self {
        Self { decls }
    }

    /// The innermost decl (by span width) containing (line, col), or None.
    pub fn innermost_at<F>(&self, line: i64, col: i64, filter: F) -> Option<&'a HieDecl>
    where
        F: Fn(&HieDecl) -> bool,
    {
        let mut best: Option<(&HieDecl, i64)> = None;
        for d in self.decls {
            if !filter(d) {
                continue;
            }
            let after_start = d.sl < line || (d.sl == line && d.sc <= col);
            let before_end = line < d.el || (line == d.el && col <= d.ec);
            if after_start && before_end {
                let width = (d.el - d.sl) * 10_000 + (d.ec - d.sc);
                if best.map_or(true, |(_, w)| width < w) {
                    best = Some((d, width));
                }
            }
        }
        best.map(|(d, _)| d)
    }
}
