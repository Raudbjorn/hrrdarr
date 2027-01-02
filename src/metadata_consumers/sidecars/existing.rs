//! An imported document is an observation, never a claim that permits a write.
use super::*;

fn field<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|e| e.has_tag_name(name))
        .and_then(|e| e.text())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn matches_identity(actual: roxmltree::Node<'_, '_>, expected: roxmltree::Node<'_, '_>) -> bool {
    if actual.tag_name() != expected.tag_name() {
        return false;
    }
    let mut matched = false;
    for id in actual
        .children()
        .filter(|n| n.has_tag_name("uniqueid") || n.has_tag_name("id") || n.has_tag_name("IMDB"))
    {
        let Some(value) = id.text() else {
            return false;
        };
        let Some(other) = expected
            .children()
            .find(|e| e.tag_name() == id.tag_name() && e.attribute("type") == id.attribute("type"))
        else {
            // A supplied identifier cannot be validated by title alone.
            return false;
        };
        if Some(value.trim()) != other.text() {
            return false;
        }
        matched = true;
    }
    for tag in ["season", "episode", "season_number", "episode_number"] {
        if let Some(number) = field(expected, tag)
            && field(actual, tag) != Some(number)
        {
            return false;
        }
    }
    let (title, year) = if field(expected, "LocalTitle").is_some() {
        ("LocalTitle", "ProductionYear")
    } else {
        ("title", "year")
    };
    matched
        || (field(actual, title).is_some()
            && field(actual, title) == field(expected, title)
            && field(actual, year).is_none_or(|v| field(expected, year) == Some(v)))
}

fn document(bytes: &[u8]) -> Option<String> {
    if bytes.len() > render::MAX_BYTES {
        return None;
    }
    let xml = std::str::from_utf8(bytes)
        .ok()?
        .trim()
        .trim_start_matches('\u{feff}');
    let xml = if xml.starts_with("<?xml ") {
        xml.split_once("?>")?.1
    } else {
        xml
    };
    let end = xml.rfind('>')? + 1;
    if xml[end..]
        .trim()
        .lines()
        .any(|line| !line.starts_with("https://"))
    {
        return None;
    }
    Some(format!("<documents>{}</documents>", &xml[..end]))
}

fn matches(bytes: &[u8], rendered: &str) -> Option<bool> {
    let actual = document(bytes)?;
    let expected = document(rendered.as_bytes())?;
    let parse = || roxmltree::ParsingOptions {
        nodes_limit: 50_000,
        ..Default::default()
    };
    let actual = roxmltree::Document::parse_with_options(&actual, parse()).ok()?;
    let expected = roxmltree::Document::parse_with_options(&expected, parse()).ok()?;
    let mut nodes = actual.root_element().children().filter(|n| n.is_element());
    let mut matched = false;
    for item in expected
        .root_element()
        .children()
        .filter(|n| n.is_element())
    {
        if !matches_identity(nodes.next()?, item) {
            return Some(false);
        }
        matched = true;
    }
    Some(matched && nodes.next().is_none())
}

pub(super) async fn recognize(
    db: &Database,
    permit: &Permit,
    consumer: Consumer,
    owner: i64,
    plan: &Plan,
) -> Result<bool> {
    if !(plan.leaf.ends_with(".nfo") || plan.leaf.ends_with(".xml")) {
        return Ok(false);
    }
    let path = plan.leaf.clone();
    let path = FsPath::new(&plan.folder).join(path);
    let path = path.to_str().ok_or_else(invalid)?.to_owned();
    let c = db.connect().await?;
    let Some(row)=c.query("SELECT j.import_existing,i.sha256 FROM metadata_write_jobs j LEFT JOIN metadata_imports i
         ON i.path=?1 AND i.implementation=?2 AND ((j.media_type='tv' AND i.series_id=j.owner_id) OR (j.media_type='movies' AND i.movie_id=j.owner_id))
         WHERE j.media_type=?3 AND j.owner_id=?4 AND (j.import_existing OR i.path IS NOT NULL)
         AND NOT EXISTS(SELECT 1 FROM metadata_files WHERE path=?1)",params![path.as_str(),consumer.name(),consumer.media(),owner]).await?.next().await? else {return Ok(false);};
    let prior: Option<String> = row.get(1)?;
    let import = row.get::<i64>(0)? == 1;
    let (folder, leaf, rendered, held) = (
        plan.folder.clone(),
        plan.leaf.clone(),
        plan.content.clone(),
        permit.clone(),
    );
    let had_prior = prior.is_some();
    let hash = tokio::task::spawn_blocking(move || {
        let _held = held;
        let dir = match import::filesystem_directory(FsPath::new(&folder)) {
            Ok(dir) => dir,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !had_prior => return Ok(None),
            Err(_) => return Err(unavailable()),
        };
        match existing(&dir, &leaf) {
            Ok(Some(bytes)) if matches(&bytes, &rendered) == Some(true) => Ok(Some(hex(&bytes))),
            Err(false) => Err(unavailable()),
            Ok(_) | Err(true) => Ok(None),
        }
    })
    .await
    .map_err(|_| unavailable())??;
    if hash.is_some() && hash == prior {
        return Ok(true);
    }
    c.execute(
        "DELETE FROM metadata_imports WHERE path=? AND sha256=? AND implementation=?
         AND ((?='tv' AND series_id=?) OR (?='movies' AND movie_id=?))",
        params![
            path.as_str(),
            prior,
            consumer.name(),
            consumer.media(),
            owner,
            consumer.media(),
            owner
        ],
    )
    .await?;
    if let Some(hash) = hash
        && import
    {
        let tv = consumer.media() == "tv";
        c.execute(
            "INSERT INTO metadata_imports(path,series_id,movie_id,implementation,sha256)
            VALUES(?,?,?,?,?) ON CONFLICT(path,implementation) DO NOTHING",
            params![
                path,
                tv.then_some(owner),
                (!tv).then_some(owner),
                consumer.name(),
                hash
            ],
        )
        .await?;
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identities_must_match_and_foreign_files_stay_external() {
        let rendered = "<movie><title>One</title><uniqueid type=\"tmdb\">4</uniqueid></movie>";
        assert_eq!(
            matches(
                b"<movie><uniqueid type=\"tmdb\">4</uniqueid><playcount>12</playcount></movie>",
                rendered
            ),
            Some(true)
        );
        let browser =
            "<Movie><LocalTitle>One</LocalTitle><ProductionYear>2000</ProductionYear></Movie>";
        assert_eq!(matches(browser.as_bytes(), browser), Some(true));
        assert_eq!(
            matches(
                browser
                    .replace("</Movie>", "<IMDB>tt0000001</IMDB></Movie>")
                    .as_bytes(),
                browser
            ),
            Some(false)
        );
        assert_eq!(
            matches(browser.replace("2000", "2001").as_bytes(), browser),
            Some(false)
        );
        for other in [
            "<movie><title>One</title><id>42</id></movie>",
            "<movie><title>One</title><uniqueid type=\"tmdb\">3</uniqueid></movie>",
            "<tvshow><title>One</title></tvshow>",
            "<movie>",
            "<!DOCTYPE movie><movie><title>One</title></movie>",
        ] {
            assert_ne!(matches(other.as_bytes(), rendered), Some(true));
        }
    }
}
