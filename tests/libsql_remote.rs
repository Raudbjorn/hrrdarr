#[tokio::test]
async fn remote_libsql_is_explicitly_skipped_without_turso_credentials() {
    let url = std::env::var("TURSO_DATABASE_URL").ok();
    let token = std::env::var("TURSO_AUTH_TOKEN").ok();
    if url.is_none() || token.is_none() { eprintln!("SKIP libsql remote: TURSO_DATABASE_URL and TURSO_AUTH_TOKEN are both required"); return; }
    let db = libsql::Builder::new_remote(url.unwrap(), token.unwrap()).build().await.unwrap();
    db.connect().unwrap().query("SELECT 1", ()).await.unwrap();
}
