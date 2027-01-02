//! An exclusive, persistent worker binding avoids expiring a lease during an in-flight file move.
use super::*;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

fn worker(path: &Path) -> Result<(ExclusiveFileLock, String), Error> {
    let mut file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    let lock = ExclusiveFileLock::try_acquire(file.try_clone()?)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() > 36 {
        return Err("remote worker requires a private identity file".into());
    }
    if meta.len() == 0 {
        let id = uuid::Uuid::new_v4().to_string();
        file.write_all(id.as_bytes())?;
        file.sync_all()?;
        return Ok((lock, id));
    }
    let mut id = String::new();
    file.read_to_string(&mut id)?;
    Ok((lock, uuid::Uuid::parse_str(&id)?.to_string()))
}

impl Database {
    pub async fn open_managed_remote(
        url: String,
        token: String,
        path: PathBuf,
    ) -> Result<Self, Error> {
        tokio::time::timeout(
            Duration::from_secs(600),
            Self::managed_start(url, token, path),
        )
        .await
        .map_err(|_| "remote startup deadline exceeded")?
    }

    async fn managed_start(url: String, token: String, path: PathBuf) -> Result<Self, Error> {
        let anchor = path.clone();
        let (lock, id) = tokio::task::spawn_blocking(move || worker(&anchor)).await??;
        let mut db = Self::remote_connection(url, token, RemoteConnector::platform()?).await?;
        let pending = path.clone();
        let restore =
            tokio::task::spawn_blocking(move || crate::backup::remote_restore(&pending)).await??;
        let c = db.open().await?;
        c.execute_batch("PRAGMA foreign_keys=OFF; BEGIN IMMEDIATE;")
            .await?;
        let result = initialize(&c, &id, &path, restore.as_deref()).await;
        match result {
            Ok(saved) => {
                c.execute("COMMIT", ()).await?;
                db.backup = saved;
            }
            Err(e) => {
                c.execute("ROLLBACK", ()).await?;
                return Err(e);
            }
        }
        if restore.is_some() {
            let pending = path.clone();
            tokio::task::spawn_blocking(move || crate::backup::finish_remote_restore(&pending))
                .await??;
        }
        db.remote_anchor = Some(path);
        db._owner = Some(lock);
        Ok(db)
    }
}

async fn initialize(
    c: &Connection,
    id: &str,
    path: &Path,
    restore: Option<&Path>,
) -> Result<Option<PathBuf>, Error> {
    integrity(c).await?;
    let (current, migrations) = migration_history(c).await?;
    let existing = scalar(
        c,
        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )
    .await?
        > 0;
    c.execute("CREATE TABLE IF NOT EXISTS hrrdarr_worker (singleton INTEGER PRIMARY KEY CHECK(singleton=1), owner TEXT NOT NULL)",()).await?;
    c.execute(
        "INSERT INTO hrrdarr_worker VALUES(1,?) ON CONFLICT(singleton) DO NOTHING",
        [id],
    )
    .await?;
    if c.query(
        "SELECT 1 FROM hrrdarr_worker WHERE singleton=1 AND owner=?",
        [id],
    )
    .await?
    .next()
    .await?
    .is_none()
    {
        return Err("remote database is bound to another worker".into());
    }
    if current == migrations.len() && restore.is_none() {
        return Ok(None);
    }
    if scalar(c, "PRAGMA foreign_keys").await? != 0 {
        return Err("remote migration needs isolated foreign key suspension".into());
    }
    let saved = if existing {
        Some(backup(c, path, true).await?)
    } else {
        None
    };
    if current < migrations.len() {
        // Hrana rejects TEMP TABLE and legacy_alter_table. Run the original SQL
        // on a private copy, then replace the schema inside the held writer transaction.
        let scratch = path.with_file_name(format!(".hrrdarr-upgrade-{}", uuid::Uuid::new_v4()));
        let mut dir = tokio::fs::DirBuilder::new();
        dir.mode(0o700).create(&scratch).await?;
        let result = upgrade(c, saved.as_deref(), &scratch, current, migrations).await;
        tokio::fs::remove_dir_all(scratch).await?;
        result?;
    }
    if let Some(candidate) = restore {
        let source = libsql::Builder::new_local(candidate)
            .flags(libsql::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .build()
            .await?;
        let read = source.connect()?;
        integrity(&read).await?;
        if migration_history(&read).await? != (migrations.len(), migrations) {
            return Err("restore requires matching schema history".into());
        }
        copy(&read, c, true).await?;
    }
    Ok(saved)
}

async fn upgrade(
    remote: &Connection,
    saved: Option<&Path>,
    scratch: &Path,
    current: usize,
    migrations: &'static [Migration],
) -> Result<(), Error> {
    let target = scratch.join("database.db");
    if let Some(saved) = saved {
        tokio::fs::copy(saved.join("database.db"), &target).await?;
    }
    let db = libsql::Builder::new_local(target).build().await?;
    let local = db.connect()?;
    local
        .execute_batch("PRAGMA foreign_keys=OFF; BEGIN IMMEDIATE;")
        .await?;
    apply_migrations(&local, current, migrations).await?;
    local.execute("COMMIT", ()).await?;
    let mut rows=remote.query("SELECT type,name FROM sqlite_schema WHERE type IN ('table','view','trigger') AND name NOT LIKE 'sqlite_%' AND name!='hrrdarr_worker' ORDER BY type DESC",()).await?;
    let mut drop_sql = Vec::new();
    while let Some(r) = rows.next().await? {
        drop_sql.push(format!(
            "DROP {} {}",
            r.get::<String>(0)?,
            quote(&r.get::<String>(1)?)
        ));
    }
    for sql in drop_sql {
        remote.execute(&sql, ()).await?;
    }
    copy(&local, remote, false).await?;
    if migration_history(remote).await? != (migrations.len(), migrations) {
        return Err("remote publication history mismatch".into());
    }
    Ok(())
}

pub(super) async fn snapshot(source: &Connection, target: &Path) -> Result<(), Error> {
    let db = libsql::Builder::new_local(target).build().await?;
    let dest = db.connect()?;
    dest.execute_batch("PRAGMA foreign_keys=OFF; BEGIN IMMEDIATE;")
        .await?;
    copy(source, &dest, false).await?;
    dest.execute("COMMIT", ()).await?;
    Ok(())
}

// Restore uses only destination DDL. Never run uploaded schema SQL on the server.
async fn copy(source: &Connection, dest: &Connection, restore: bool) -> Result<(), Error> {
    let schema_source = if restore { dest } else { source };
    let mut schema=schema_source.query("SELECT type,name,sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' AND name!='hrrdarr_worker' ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'index' THEN 1 WHEN 'view' THEN 2 ELSE 3 END",()).await?;
    let mut objects = Vec::new();
    while let Some(row) = schema.next().await? {
        objects.push((
            row.get::<String>(0)?,
            quote(&row.get::<String>(1)?),
            row.get::<String>(2)?,
        ));
    }
    if restore {
        for (kind, name, _) in &objects {
            if kind == "trigger" {
                dest.execute(&format!("DROP TRIGGER {name}"), ()).await?;
            }
        }
    }
    for (kind, table, sql) in objects {
        if !restore || kind == "trigger" {
            // Hrana requires GROUP BY before HAVING. One constant group also
            // suppresses the zero-count report on an empty selection.
            let sql = if table == "\"v3_import_list_report\"" && !sql.contains("GROUP BY 'all'") {
                sql.replace("HAVING count(*)>0;", "GROUP BY 'all' HAVING count(*)>0;")
            } else {
                sql
            };
            dest.execute(&sql, ())
                .await
                .map_err(|e| format!("publish {kind} {table}: {e}"))?;
        }
        if kind != "table" {
            continue;
        }
        if restore {
            dest.execute(&format!("DELETE FROM {table}"), ()).await?;
        }
        let mut columns = dest
            .query(&format!("PRAGMA table_info({table})"), ())
            .await?;
        let mut names = Vec::new();
        while let Some(col) = columns.next().await? {
            names.push(quote(&col.get::<String>(1)?))
        }
        let fields = names.join(",");
        let binds = vec!["?"; names.len()].join(",");
        let insert = dest
            .prepare(&format!("INSERT INTO {table}({fields}) VALUES({binds})"))
            .await?;
        let mut rows = source
            .query(&format!("SELECT {fields} FROM {table}"), ())
            .await?;
        while let Some(data) = rows.next().await? {
            let values = (0..names.len())
                .map(|i| data.get_value(i as i32))
                .collect::<Result<Vec<_>, _>>()?;
            insert.reset();
            insert.execute(libsql::params_from_iter(values)).await?;
        }
    }
    if scalar(
        source,
        "SELECT count(*) FROM sqlite_schema WHERE name='sqlite_sequence'",
    )
    .await?
        > 0
    {
        dest.execute("DELETE FROM sqlite_sequence", ()).await?;
        let mut rows = source
            .query("SELECT name,seq FROM sqlite_sequence", ())
            .await?;
        while let Some(row) = rows.next().await? {
            dest.execute(
                "INSERT INTO sqlite_sequence VALUES(?,?)",
                params![row.get::<String>(0)?, row.get::<i64>(1)?],
            )
            .await?;
        }
    }
    integrity(dest).await?;
    Ok(())
}
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(crate) async fn remote_snapshot(c: &Connection, path: &Path) -> Result<(), Error> {
    let read = c.transaction().await?;
    snapshot(&read, path).await?;
    read.commit().await?;
    Ok(())
}
