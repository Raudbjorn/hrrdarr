//! Check the subscription links emitted by each client on a shared, private
//! router. The installed identity middleware is covered by application_credentials.
use super::*;

#[tokio::test]
async fn sonarr_calendar_feed() -> Result<(), Error> {
    check_feed(true).await
}

#[tokio::test]
async fn radarr_calendar_feed() -> Result<(), Error> {
    check_feed(false).await
}

async fn check_feed(tv: bool) -> Result<(), Error> {
    let dir = Temp(std::env::temp_dir().join(format!("feeds-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("instance.db")).await?);
    // The selected movie and the pilot share ID 1. Its metadata ID differs.
    db.connect().await?.execute_batch(r#"
        INSERT INTO tags(id,media_type,label) VALUES(1,'tv','show'),(2,'movies','film'),(3,'tv','empty'),(4,'movies','empty'),
          (5,'tv','2026'),(6,'movies','2026'),(7,'tv','1'),(8,'movies','2');
        INSERT INTO series(id,title,path,runtime) VALUES(1,'Series, Test','/tv',42);
        INSERT INTO seasons(series_id,number,monitored) VALUES(1,0,1),(1,1,1),(1,2,1),(1,3,1);
        INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date_utc) VALUES
         (1,1,1,1,'Pilot',1,date('now')||'T12:00:00Z'),
         (2,1,1,2,'Second',1,date('now')||'T13:00:00Z'),
         (3,1,0,1,'Special',1,date('now')||'T14:00:00Z'),
         (4,1,2,1,'Later',0,date('now')||'T15:00:00Z'),
         (5,1,3,1,'Remote',1,date('now','+90 days')||'T12:00:00Z');
        INSERT INTO series_tags(series_id,tag_id) VALUES(1,1),(1,5);
        INSERT INTO movie_metadata(id,title,in_cinemas,digital_release,physical_release) VALUES
         (7,'Movie, Test',date('now')||'T00:00:00Z',date('now','+35 days')||'T00:00:00Z',date('now','+50 days')||'T00:00:00Z'),
         (8,'Unmonitored',date('now')||'T00:00:00Z',NULL,NULL),
         (9,'Remote',date('now','+90 days')||'T00:00:00Z',NULL,NULL);
        INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,7,'/film',1),(2,8,'/other',0),(3,9,'/remote',1);
        UPDATE movie_metadata SET overview='Wind, waves' WHERE id=7;
        INSERT INTO movie_tags(movie_id,tag_id) VALUES(1,2),(1,6);
    "#).await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (name, other, tag, label, foreign, wrong) = if tv {
        (
            "Sonarr",
            "Radarr",
            1,
            "show",
            2,
            "releaseTypes=cinemaRelease",
        )
    } else {
        ("Radarr", "Sonarr", 2, "film", 1, "premieresOnly=true")
    };
    let app = name.to_ascii_lowercase();
    let origin = format!("http://{}", socket.local_addr()?);
    let base = format!("{origin}/{app}");
    let _server = Server(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .no_proxy()
        .build()?;
    let graph = client
        .get(format!("{base}/api/v3/system/routes"))
        .send()
        .await?
        .text()
        .await?;
    let path = format!("/feed/v3/calendar/{name}.ics");
    assert!(graph.contains(&format!("GET /{app}{path}")));
    assert!(!graph.contains(&format!("{other}.ics")));
    assert_eq!(
        client
            .get(format!("{base}/feed/v3/calendar/{other}.ics"))
            .send()
            .await?
            .status(),
        404
    );
    let url = format!("{base}{path}");
    for bad in [
        "pastDays=366",
        "pastDays=-1",
        "pastDays=200&futureDays=166",
        "tags=a,,b",
        "unmonitored=1",
        "pastDays=1&pastDays=1",
        &format!("tags={foreign}"),
    ] {
        assert_eq!(
            client.get(format!("{url}?{bad}")).send().await?.status(),
            400,
            "{bad}"
        );
    }
    // The reference ignores parameters it does not declare, and clients depend on that.
    for ignored in [wrong, "domain=movies"] {
        assert_eq!(
            client
                .get(format!("{url}?{ignored}"))
                .send()
                .await?
                .status(),
            200,
            "{ignored}"
        );
    }
    let read = async |query: &str| -> String {
        let res = client.get(format!("{url}{query}")).send().await.unwrap();
        assert_eq!(res.status(), 200, "{query}");
        assert_eq!(
            res.headers()["content-type"],
            "text/calendar; charset=utf-8"
        );
        let text = res.text().await.unwrap();
        assert!(text.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"));
        assert!(text.ends_with("END:VCALENDAR\r\n"));
        assert!(text.contains(&format!("X-WR-CALNAME:{name}\r\n")));
        assert!(!text.contains(other));
        text
    };
    let all = read("").await;
    assert_eq!(all.matches("BEGIN:VEVENT").count(), 3);
    assert!(!all.contains("Remote"));
    let alias = client
        .get(format!("{base}{}", path.to_lowercase()))
        .send()
        .await?;
    assert_eq!(alias.status(), 200);
    assert_eq!(alias.text().await?.matches("BEGIN:VEVENT").count(), 3);
    // An existing ID wins over a numeric label. Otherwise 2026 is a label like any other.
    for query in [
        format!("?tags={tag}"),
        format!("?tags={label}"),
        "?tags=2026".into(),
    ] {
        assert_eq!(read(&query).await.matches("BEGIN:VEVENT").count(), 3);
    }
    assert_eq!(
        read("?unmonitored=true")
            .await
            .matches("BEGIN:VEVENT")
            .count(),
        4
    );
    assert!(read("?pastDays=1&futureDays=92").await.contains("Remote"));
    assert!(!read("?tags=empty").await.contains("BEGIN:VEVENT"));
    assert_eq!(
        read(&format!("?tags={tag},empty"))
            .await
            .matches("BEGIN:VEVENT")
            .count(),
        3
    );
    if tv {
        assert!(all.contains("UID:NzbDrone_episode_1\r\n"));
        assert!(all.contains("DURATION:PT42M\r\n"));
        assert!(all.contains(r"Series\, Test - 0x01 - Special"));
        assert!(!all.contains("Movie"));
        let premieres = read("?premieresOnly=true&asAllDay=true&unmonitored=true").await;
        assert_eq!(premieres.matches("BEGIN:VEVENT").count(), 2);
        assert!(premieres.contains("Pilot") && premieres.contains("Later"));
        assert_eq!(premieres.matches("DTSTART;VALUE=DATE:").count(), 2);
        assert!(!premieres.contains("DURATION:"));
    } else {
        assert!(!all.contains("Series"));
        assert!(all.contains(r"Movie\, Test (Theatrical Release)"));
        // The cinema date puts this movie in scope. The requested release
        // dates are both later than the default 28-day selection window.
        let releases =
            read("?releaseTypes=digitalRelease&releaseTypes=physicalRelease&asAllDay=true").await;
        assert_eq!(releases.matches("BEGIN:VEVENT").count(), 2);
        assert!(releases.contains("UID:Radarr_movie_7_digital\r\n"));
        assert!(releases.contains("UID:Radarr_movie_7_physical\r\n"));
        assert_eq!(releases.matches("DESCRIPTION:Wind\\, waves\r\n").count(), 2);
        assert_eq!(releases.matches("DTSTART;VALUE=DATE:").count(), 2);
        assert!(!releases.contains("Theatrical"));
        assert_eq!(
            client
                .get(format!("{url}?releaseTypes=television"))
                .send()
                .await?
                .status(),
            400
        );
    }
    // Corrupt stored dates must not publish a shorter, apparently successful
    // subscription. The other application's own feed remains available.
    // Keep the timestamp storage width valid so this reaches the date parser.
    let sql = if tv {
        "UPDATE episodes SET air_date_utc='2026-02-30T00:00:00Z' WHERE id=1"
    } else {
        "UPDATE movie_metadata SET digital_release='2026-02-30T00:00:00Z' WHERE id=7"
    };
    db.connect().await?.execute(sql, ()).await?;
    let failed = client.get(&url).send().await?;
    assert_eq!(failed.status(), 500);
    assert!(!failed.text().await?.contains("BEGIN:VCALENDAR"));
    let sibling = format!(
        "{origin}/{}/feed/v3/calendar/{other}.ics",
        other.to_ascii_lowercase()
    );
    assert_eq!(client.get(sibling).send().await?.status(), 200);
    Ok(())
}
