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
