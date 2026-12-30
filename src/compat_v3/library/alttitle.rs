//! Movie titles are keyed by catalog metadata and exact spelling, even
//! when a catalog refresh replaces all rows for that movie.
use super::*;

// Keep the established alias scan bound independent of the library list cap.
const MAX_ALIASES: i64 = 64;

pub(in crate::v3) async fn read(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
) -> Result {
    let id = detail(path)?;
    let mut q = Selectors::new(raw)?;
    let movie = q.single("movieId")?.map(|v| positive(&v)).transpose()?;
    let metadata = q
        .single("movieMetadataId")?
        .map(|v| positive(&v))
        .transpose()?;
    q.finish()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let (metadata, expected): (Option<i32>, Option<String>) = match (id, movie, metadata) {
        (Some(id), None, None) => {
            let row = tx.query("SELECT metadata_id,identity_hash FROM v3_wire_ids WHERE id=? AND resource='alttitle' AND media_type='movies'",[id]).await?.next().await?.ok_or_else(missing)?;
            (Some(wire_id(row.get(0)?)?), Some(row.get(1)?))
        }
        (None, Some(movie), None) => {
            let row = tx
                .query("SELECT metadata_id FROM movies WHERE id=?", [movie])
                .await?
                .next()
                .await?
                .ok_or_else(missing)?;
            (Some(wire_id(row.get(0)?)?), None)
        }
        (None, _, metadata) => (metadata, None),
        _ => return Err(invalid()),
    };
    let mut rows = tx
        .query(
            "SELECT metadata_id,title FROM movie_alternative_titles WHERE ?1 IS NULL OR metadata_id=?1 ORDER BY metadata_id,title LIMIT ?2",
            libsql::params![metadata, MAX_ITEMS as i64 + 1],
        )
        .await?;
    let mut groups = BTreeMap::new();
    let mut scanned = 0;
    let mut previous = None;
    let mut total = 0;
    while let Some(row) = rows.next().await? {
        let metadata = wire_id(row.get(0)?)?;
        if previous != Some(metadata) {
            scanned = 0;
            previous = Some(metadata);
        }
        scanned += 1;
        total += 1;
        if total > MAX_ITEMS {
            return Err(too_large());
        }
        if scanned > MAX_ALIASES {
            return Err(unavailable());
        }
        let title: String = row.get(1)?;
        let hash = ids::digest(&(metadata, &title))?;
        if expected.as_ref().is_some_and(|wanted| wanted != &hash) {
            continue;
        }
        let (titles, hashes) = groups.entry(metadata).or_insert_with(|| (vec![], vec![]));
        titles.push(title);
        hashes.push(hash);
    }
    drop(rows);
    tx.commit().await?;
    let mut out = Output::default();
    for (metadata, (titles, hashes)) in groups {
        let assigned = match id {
            Some(id) => vec![id],
            None => ids::resolve(&app, ids::Resource::AltTitle(metadata.into()), &hashes).await?,
        };
        for (title, key) in titles.into_iter().zip(assigned) {
            out.push(
                json!({"id":key, "movieMetadataId":metadata,"title":title,"sourceType":"tmdb",
              "cleanTitle":crate::search::parser::normalize(&title)}),
            )?;
        }
    }
    out.finish(id)
}
