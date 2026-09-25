use libsql::Builder;

async fn scalar(connection: &libsql::Connection, sql: &str) -> i64 {
    connection.query(sql, ()).await.unwrap().next().await.unwrap().unwrap().get(0).unwrap()
}

#[tokio::test]
async fn local_sqlite_capabilities_cover_migration_primitives() {
    let database_path = std::env::temp_dir().join(format!("ultrasonic-libsql-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&database_path);
    let db = Builder::new_local(&database_path).build().await.unwrap();
    let c = db.connect().unwrap();
    c.execute("PRAGMA foreign_keys=ON", ()).await.unwrap();
    c.execute("CREATE TABLE parent(id INTEGER PRIMARY KEY)", ()).await.unwrap();
    c.execute("CREATE TABLE child(id INTEGER PRIMARY KEY, parent_id INTEGER REFERENCES parent(id), data TEXT)", ()).await.unwrap();
    c.execute("INSERT INTO parent VALUES(1)", ()).await.unwrap();
    assert!(c.execute("INSERT INTO child(parent_id) VALUES(99)", ()).await.is_err());
    c.execute("BEGIN", ()).await.unwrap();
    c.execute("INSERT INTO child(parent_id,data) VALUES(1, json('{\"ok\":true}'))", ()).await.unwrap();
    c.execute("ROLLBACK", ()).await.unwrap();
    assert_eq!(scalar(&c, "SELECT count(*) FROM child").await, 0);
    let row = c.query("INSERT INTO child(parent_id,data) VALUES(1,json('{\"ok\":true}')) RETURNING id,data", ()).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(row.get::<i64>(0).unwrap(), 1);
    drop(row);
    c.execute("ALTER TABLE child ADD COLUMN migrated INTEGER NOT NULL DEFAULT 0", ()).await.unwrap();
    assert_eq!(scalar(&c, "SELECT json_extract(data,'$.ok'),migrated FROM child").await, 1);
    // Rebuild-table DDL is the portable fallback used when SQLite cannot alter in place.
    c.execute("CREATE TABLE child_rebuilt(id INTEGER PRIMARY KEY,parent_id INTEGER REFERENCES parent(id),data TEXT,migrated INTEGER NOT NULL DEFAULT 0)", ()).await.unwrap();
    c.execute("INSERT INTO child_rebuilt SELECT id,parent_id,data,migrated FROM child", ()).await.unwrap();
    c.execute("DROP TABLE child", ()).await.unwrap();
    c.execute("ALTER TABLE child_rebuilt RENAME TO child", ()).await.unwrap();
    assert_eq!(scalar(&c, "SELECT count(*) FROM child").await, 1);
    let other = db.connect().unwrap();
    assert_eq!(scalar(&other, "SELECT count(*) FROM child").await, 1);
    assert!(c.query("SELECT sql FROM sqlite_master WHERE type='table' AND name='child'", ()).await.unwrap().next().await.unwrap().is_some());
}


async fn text_scalar(connection: &libsql::Connection, sql: &str) -> String {
    connection.query(sql, ()).await.unwrap().next().await.unwrap().unwrap().get(0).unwrap()
}

fn capability_path(name: &str) -> std::path::PathBuf {
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("ultrasonic-{name}-{}-{nonce}", std::process::id()))
}

async fn insert_task(database_path: std::path::PathBuf, id: i64) {
    let db = Builder::new_local(database_path).build().await.unwrap();
    let connection = db.connect().unwrap();
    connection.execute(&format!("INSERT INTO concurrent_task(id, state) VALUES ({id}, 'queued')"), ()).await.unwrap();
}

#[tokio::test]
async fn file_backed_libsql_accepts_concurrent_task_connections() {
    let database_path = capability_path("concurrent.db");
    let _ = std::fs::remove_file(&database_path);
    let db = Builder::new_local(&database_path).build().await.unwrap();
    let connection = db.connect().unwrap();
    connection.execute("CREATE TABLE concurrent_task(id INTEGER PRIMARY KEY, state TEXT NOT NULL)", ()).await.unwrap();
    let workers: Vec<_> = (1..=4).map(|id| tokio::spawn(insert_task(database_path.clone(), id))).collect();
    for worker in workers { worker.await.unwrap(); }
    assert_eq!(scalar(&connection, "SELECT COUNT(*) FROM concurrent_task").await, 4);
    drop(connection); drop(db);
    let reopened = Builder::new_local(&database_path).build().await.unwrap();
    assert_eq!(scalar(&reopened.connect().unwrap(), "SELECT COUNT(*) FROM concurrent_task").await, 4);
    drop(reopened); let _ = std::fs::remove_file(database_path);
}

#[tokio::test]
async fn file_backed_libsql_backup_export_and_restore_round_trip() {
    let database_path = capability_path("backup.db");
    let backup_path = capability_path("backup.snapshot.db");
    let export_path = capability_path("backup.export.txt");
    let _ = std::fs::remove_file(&database_path);
    let db = Builder::new_local(&database_path).build().await.unwrap();
    let connection = db.connect().unwrap();
    connection.execute("CREATE TABLE export_record(id INTEGER PRIMARY KEY, value TEXT NOT NULL)", ()).await.unwrap();
    connection.execute("INSERT INTO export_record VALUES (1, 'before-backup')", ()).await.unwrap();
    connection.execute(&format!("VACUUM INTO '{}'", backup_path.display()), ()).await.unwrap();
    connection.execute("INSERT INTO export_record VALUES (2, 'after-backup')", ()).await.unwrap();
    drop(connection); drop(db);
    let restored = Builder::new_local(&backup_path).build().await.unwrap();
    let restored_connection = restored.connect().unwrap();
    assert_eq!(scalar(&restored_connection, "SELECT COUNT(*) FROM export_record").await, 1);
    assert_eq!(text_scalar(&restored_connection, "SELECT id || ':' || value FROM export_record ORDER BY id").await, "1:before-backup");
    restored_connection.execute(&format!("VACUUM INTO '{}'", export_path.display()), ()).await.unwrap();
    drop(restored_connection); drop(restored);
    let exported = Builder::new_local(&export_path).build().await.unwrap();
    let exported_connection = exported.connect().unwrap();
    assert_eq!(scalar(&exported_connection, "SELECT COUNT(*) FROM export_record").await, 1);
    assert_eq!(text_scalar(&exported_connection, "SELECT id || ':' || value FROM export_record").await, "1:before-backup");
    drop(exported_connection); drop(exported);
    for path in [database_path, backup_path, export_path] { let _ = std::fs::remove_file(path); }
}
