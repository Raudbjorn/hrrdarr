use super::*;

#[tokio::test]
async fn media_management_disabled_analysis_adopts_without_inferred_quality() {
    let dir = std::env::temp_dir().join(format!("hrrdarr-analysis-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    {
        let db = crate::db::Database::open_local(dir.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        let path = dir.to_str().unwrap();
        c.execute_batch(&format!(
            "INSERT INTO movie_metadata(id,title,year) VALUES(1,'Movie',2020);
             INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{path}');"
        ))
        .await
        .unwrap();
        let mut settings = crate::import_policy::read(&c, MediaDomain::Movies)
            .await
            .unwrap()
            .media_management;
        settings.enable_media_info = false;
        c.execute(
            "UPDATE import_policies SET media_management_json=? WHERE media_type='movies'",
            [serde_json::to_string(&settings).unwrap()],
        )
        .await
        .unwrap();
        let bytes = include_bytes!("../../../tests/fixtures/probe-video.webm");
        let name = "Movie (2020).webm";
        std::fs::write(dir.join(name), bytes).unwrap();
        let file = WalkFile {
            relative: name.into(),
            absolute: format!("{path}/{name}"),
            size: bytes.len() as u64,
            format: crate::media_files::VideoFormat::Common,
        };
        let found = reconcile_movie(
            &c,
            1,
            path,
            vec![file],
            Instant::now() + Duration::from_secs(20),
        )
        .await
        .unwrap();
        assert_eq!(found.adopted, 1);
        let quality: Option<i64> = c
            .query("SELECT quality_id FROM file_metadata", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(quality, None);
    }
    std::fs::remove_dir_all(dir).unwrap();
}
