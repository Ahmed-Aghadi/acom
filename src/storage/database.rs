use super::*;
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeMap;

const MAX_PAGES: usize = 262_144;
const MAX_DB_TIME: Duration = Duration::from_secs(3);

#[derive(Default)]
struct TableSpace {
    table_bytes: u64,
    index_bytes: u64,
}

enum Observation {
    Complete(Vec<Value>, usize),
    Limited(usize),
}

fn observe(
    path: &Path,
    project: Option<&str>,
    database: &str,
    remaining: usize,
) -> rusqlite::Result<Observation> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_millis(50))?;
    let started = Instant::now();
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; BEGIN")?;
    let page_size: u64 = db.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    let page_count: u64 = db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    let free_count: u64 = db.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;

    if page_count.saturating_sub(free_count) > remaining as u64 {
        return Ok(Observation::Limited(0));
    }
    let mut indexes = HashMap::<String, String>::new();
    let mut schema = db.prepare("SELECT name,tbl_name FROM sqlite_schema WHERE type='index'")?;
    let mut names = schema.query([])?;
    while let Some(row) = names.next()? {
        if indexes.len() >= MAX_PAGES || started.elapsed() >= MAX_DB_TIME {
            return Ok(Observation::Limited(0));
        }
        indexes.insert(row.get(0)?, row.get(1)?);
    }
    drop(names);
    drop(schema);

    let mut tables = BTreeMap::<String, TableSpace>::new();
    let mut accounted = 0_u64;
    // Aggregate inside SQLite. One row per B-tree avoids allocating a Rust
    // String for each page of a large messages or events table.
    let mut pages = db.prepare("SELECT name,pgsize,pageno FROM dbstat WHERE aggregate=TRUE")?;
    let mut rows = pages.query([])?;
    let mut visited = 0;
    while let Some(row) = rows.next()? {
        if visited >= remaining || started.elapsed() >= MAX_DB_TIME {
            return Ok(Observation::Limited(visited));
        }
        let count: usize = row.get(2)?;
        if count > remaining - visited {
            return Ok(Observation::Limited(visited));
        }
        visited += count;
        let name: String = row.get(0)?;
        let bytes: u64 = row.get(1)?;
        accounted = accounted.saturating_add(bytes);
        if let Some(parent) = indexes.get(&name) {
            let entry = tables.entry(parent.clone()).or_default();
            entry.index_bytes = entry.index_bytes.saturating_add(bytes);
        } else {
            let entry = tables.entry(name).or_default();
            entry.table_bytes = entry.table_bytes.saturating_add(bytes);
        }
    }
    if started.elapsed() >= MAX_DB_TIME {
        return Ok(Observation::Limited(visited));
    }
    // dbstat excludes freelist pages. Any pages left over are file-level
    // overhead such as pointer-map pages; never assign them to a table.
    let total = page_count.saturating_mul(page_size);
    let free = free_count.saturating_mul(page_size);
    if accounted.saturating_add(free) > total {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let mut result = Vec::with_capacity(tables.len() + 2);
    for (name, space) in tables {
        result.push(
            json!({"kind":"table","project":project,"database":database,"name":name,
            "bytes":space.table_bytes.saturating_add(space.index_bytes),
            "table_bytes":space.table_bytes,"index_bytes":space.index_bytes}),
        );
    }
    result.push(
        json!({"kind":"free","project":project,"database":database,"name":"freelist",
        "bytes":free,"table_bytes":0,"index_bytes":0}),
    );
    result.push(
        json!({"kind":"overhead","project":project,"database":database,"name":"database overhead",
        "bytes":total-accounted-free,"table_bytes":0,"index_bytes":0}),
    );
    Ok(Observation::Complete(result, visited))
}

fn scan_one(
    inventory: &mut Inventory,
    path: &Path,
    project: Option<&str>,
    database: &str,
    start: Instant,
) {
    if inventory.limited {
        return;
    }
    if start.elapsed() >= MAX_DURATION || inventory.scanned >= MAX_PAGES {
        inventory.limited = true;
        return;
    }
    if path
        .parent()
        .is_none_or(|parent| crate::workspace::require_directory(parent).is_err())
    {
        inventory.skipped += 1;
        return;
    }
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if database != "issues" {
                inventory.skipped += 1;
            }
            return;
        }
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
        _ => {
            inventory.skipped += 1;
            return;
        }
    }
    // A database's rows are published together, so a time or page limit
    // cannot make a partial allocation look like a complete figure.
    match observe(path, project, database, MAX_PAGES - inventory.scanned) {
        Ok(Observation::Complete(rows, visited)) => {
            inventory.scanned += visited;
            inventory.rows.extend(rows);
        }
        Ok(Observation::Limited(visited)) => {
            inventory.scanned += visited;
            inventory.limited = true;
        }
        Err(_) => inventory.skipped += 1,
    }
}

pub(super) fn inventory(ws: &Workspace, project: Option<&str>) -> R<Inventory> {
    let start = Instant::now();
    crate::workspace::require_directory(&ws.home.join("projects"))?;
    let mut inventory = Inventory::default();
    if let Some(id) = project {
        let engine = ws.lookup(id)?;
        scan_one(
            &mut inventory,
            &engine.home.join("acom.db"),
            Some(id),
            "core",
            start,
        );
    } else {
        for (id, engine) in ws.engines() {
            scan_one(
                &mut inventory,
                &engine.home.join("acom.db"),
                Some(&id),
                "core",
                start,
            );
            if inventory.limited {
                return Ok(inventory);
            }
        }
        let global = ws.home.join("global");
        scan_one(
            &mut inventory,
            &global.join("acom.db"),
            None,
            "registry",
            start,
        );
        scan_one(
            &mut inventory,
            &global.join("shared.db"),
            None,
            "shared",
            start,
        );
        scan_one(
            &mut inventory,
            &global.join("issues.db"),
            None,
            "issues",
            start,
        );
    }
    Ok(inventory)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_reconcile_and_indexes_belong_to_their_table() {
        let directory = std::env::temp_dir().join(format!(
            "acom-dbstat-{}",
            crate::harness::try_new_uuid().unwrap()
        ));
        fs::create_dir(&directory).unwrap();
        let path = directory.join("test.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY, value TEXT UNIQUE);
             CREATE INDEX items_value ON items(value);
             WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<100)
             INSERT INTO items(value) SELECT printf('%0600d',x) FROM n;
             DELETE FROM items WHERE id>20;",
        )
        .unwrap();
        let page_size: u64 = db.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
        let page_count: u64 = db.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        let expected_index_bytes: u64 = db.query_row(
            "SELECT sum(pgsize) FROM dbstat WHERE name IN ('items_value','sqlite_autoindex_items_1')",
            [],
            |r| r.get(0),
        ).unwrap();
        drop(db);

        let Observation::Complete(rows, visited) =
            observe(&path, Some("project-id"), "core", MAX_PAGES).unwrap()
        else {
            panic!("small database should fit scan budget");
        };
        assert!(visited > 0);
        assert_eq!(
            rows.iter()
                .map(|r| r["bytes"].as_u64().unwrap())
                .sum::<u64>(),
            page_size * page_count
        );
        let items = rows.iter().find(|r| r["name"] == "items").unwrap();
        assert!(items["table_bytes"].as_u64().unwrap() > 0);
        assert!(items["index_bytes"].as_u64().unwrap() > 0);
        assert_eq!(items["index_bytes"].as_u64().unwrap(), expected_index_bytes);
        assert_eq!(
            items["bytes"].as_u64().unwrap(),
            items["table_bytes"].as_u64().unwrap() + items["index_bytes"].as_u64().unwrap()
        );
        assert!(
            rows.iter()
                .any(|r| r["kind"] == "free" && r["bytes"].as_u64().unwrap() > 0)
        );
        assert!(matches!(
            observe(&path, None, "core", 1).unwrap(),
            Observation::Limited(_)
        ));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn missing_database_does_not_create_a_file() {
        let path = std::env::temp_dir().join(format!(
            "acom-dbstat-missing-{}.db",
            crate::harness::try_new_uuid().unwrap()
        ));
        let mut inventory = Inventory::default();
        scan_one(&mut inventory, &path, None, "issues", Instant::now());
        assert!(!path.exists());
        assert!(inventory.rows.is_empty());
        assert_eq!(inventory.skipped, 0);
    }
}
