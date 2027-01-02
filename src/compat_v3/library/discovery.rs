//! Discovery feed over enabled import lists and the remote feed snapshot. As in the reference,
//! library and excluded titles are listed and marked rather than hidden, and the remote sources
//! only contribute when requested. A read never contacts the metadata service: a missing or stale
//! snapshot queues a refresh and the remote sources contribute what the snapshot already holds.
use super::*;
use std::collections::BTreeSet;

pub(in crate::v3) async fn feed(State(app): State<Application>, raw: RawQuery) -> Result {
    let mut selectors = Selectors::new(raw)?;
    let recommended = selectors.boolean("includeRecommendations")?;
    let trending = selectors.boolean("includeTrending")?;
    let popular = selectors.boolean("includePopular")?;
    selectors.finish()?;
    if recommended || trending || popular {
        crate::commands::discovery_refresh::request_if_stale(&app.db)
            .await
            .map_err(Failure::native)?;
    }
    let sources = native::discovery::Sources {
        lists: true,
        trending,
        popular,
        recommended,
    };
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Deferred)
        .await?;
    let movies = native::discovery::all(&tx, sources)
        .await
        .map_err(Failure::native)?;
    // Read descriptions and artwork in the same snapshot as the candidates. Only
    // expose HTTPS raster URLs admitted by the shared artwork policy.
    let selected = movies.iter().map(|m| m.tmdb_id).collect::<Vec<_>>();
    let mut rows = tx
        .query(
            "SELECT d.status,d.genres_json,d.original_language,d.studio,d.overview,d.runtime,
                d.in_cinemas,d.digital_release,d.physical_release,d.certification,d.ratings_json,
                c.tmdb_id,c.title,
                (SELECT json_group_array(json_array(cover_type,remote_url) ORDER BY cover_type) FROM artwork_sources
                 WHERE domain='movie' AND owner_id=i.value),d.popularity,d.website,d.youtube_trailer_id,d.secondary_year,d.keywords_json
         FROM json_each(?) i LEFT JOIN movie_metadata d ON d.tmdb_id=i.value
         LEFT JOIN movie_collections c ON c.id=(SELECT min(collection_id)
             FROM movie_collection_members WHERE metadata_id=d.id)
         ORDER BY i.key",
            [serde_json::to_string(&selected).map_err(|_| unavailable())?],
        )
        .await?;
    let mut output = Output::default();
    for movie in &movies {
        let row = rows.next().await?.ok_or_else(unavailable)?;
        let facts = crate::metadata::LookupFacts {
            status: row.get(0)?,
            genres: row
                .get::<Option<String>>(1)?
                .and_then(|v| serde_json::from_str(&v).ok())
                .unwrap_or_default(),
            original_language: row.get(2)?,
            studio: row.get(3)?,
            ..Default::default()
        };
        let mut item = titles::facts(app.domain, &facts)?;
        titles::merge(
            &mut item,
            titles::forms(app.domain, &movie.title, Some(movie.tmdb_id)),
        )?;
        let covers: Vec<(String, String)> =
            serde_json::from_str(&row.get::<String>(13)?).map_err(|_| unavailable())?;
        let mut images = Vec::new();
        let mut poster = None;
        for (cover, raw) in covers {
            let Some(remote) = crate::artwork::raster_source(&raw) else {
                continue;
            };
            let url = format!(
                "{}/MediaCover/movie/{}/{cover}",
                app.prefix(),
                movie.tmdb_id
            );
            if cover == "poster" {
                poster = Some(remote.clone());
            }
            images.push(json!({"coverType":cover,"url":url,"remoteUrl":remote}));
        }
        let ratings = row
            .get::<Option<String>>(10)?
            .as_deref()
            .and_then(crate::metadata::description::parse_ratings)
            .unwrap_or_default();
        let collection = row.get::<Option<i64>>(11)?.map(wire_id).transpose()?;
        let collection_title: Option<String> = row.get(12)?;
        titles::merge(
            &mut item,
            json!({
                "tmdbId":wire_id(movie.tmdb_id)?, "imdbId":movie.imdb_id, "title":movie.title,
                "year":movie.year,"folder":movie.folder,
                "isExcluded":movie.excluded,"isExisting":movie.existing,
                "isRecommendation":recommended && movie.recommended,"isPopular":popular && movie.popular,
                "isTrending":trending && movie.trending,
                "overview":row.get::<Option<String>>(4)?, "runtime":row.get::<Option<i64>>(5)?.unwrap_or_default(),
                "inCinemas":instant(row.get(6)?),"digitalRelease":instant(row.get(7)?),
                "physicalRelease":instant(row.get(8)?),"certification":row.get::<Option<String>>(9)?,
                "ratings":v3_ratings(&ratings),"images":images,"remotePoster":poster,
                "collection":collection.map(|id| json!({"tmdbId":id,"title":collection_title})),
                "popularity":row.get::<Option<f64>>(14)?,"website":row.get::<Option<String>>(15)?,
                "youTubeTrailerId":row.get::<Option<String>>(16)?,"secondaryYear":row.get::<Option<i64>>(17)?,
                "keywords":row.get::<Option<String>>(18)?.map(|raw|serde_json::from_str::<Vec<String>>(&raw)).transpose().map_err(|_|unavailable())?.unwrap_or_default()
            }),
        )?;
        // List identities are resolved after the read transaction. Reserve space
        // for the key and up to ten decimal digits per positive V3 ID.
        output.bytes += 11 + 11 * movie.lists.len();
        output.push_prepared(item, usize::MAX)?;
    }
    drop(rows);
    tx.rollback().await?;
    let keys = movies
        .iter()
        .flat_map(|movie| movie.lists.iter().cloned())
        .collect::<BTreeSet<_>>();
    let hashes = keys
        .iter()
        .map(|key| ids::digest(&("importlist", key)))
        .collect::<Result<Vec<_>>>()?;
    let mut mapped = Vec::with_capacity(hashes.len());
    for chunk in hashes.chunks(1000) {
        mapped.extend(ids::resolve(&app, ids::Resource::Provider, chunk).await?);
    }
    let ids = keys.into_iter().zip(mapped).collect::<BTreeMap<_, _>>();
    for (item, movie) in output.items.iter_mut().zip(movies) {
        let lists = movie
            .lists
            .iter()
            .map(|key| ids.get(key).copied().ok_or_else(missing))
            .collect::<Result<BTreeSet<_>>>()?;
        item["lists"] = json!(lists);
    }
    output.finish(None)
}
pub(in crate::v3) async fn add(
    State(app): State<Application>,
    raw: RawQuery,
    input: std::result::Result<Json<Vec<Fields>>, axum::extract::rejection::JsonRejection>,
) -> Result {
    Selectors::new(raw)?.finish()?;
    let Json(rows) = input.map_err(Failure::json)?;
    let requests = rows
        .into_iter()
        .map(|mut fields| {
            for key in [
                "lists",
                "movieFile",
                "grabbed",
                "isExcluded",
                "isExisting",
                "isRecommendation",
                "isPopular",
                "isTrending",
            ] {
                fields.remove(key);
            }
            let addition = create_input(&app, fields, true)?;
            if addition.request.title.is_none() {
                return Err(invalid());
            }
            Ok(native::discovery::WireAdd {
                request: addition.request,
                under_root: addition.under_root,
                search: addition.options.search,
                collection: addition.options.collection,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let added = native::discovery::add_wire(&app.db, requests)
        .await
        .map_err(Failure::native)?;
    // Use the members observed inside this batch. A second read can race
    // an edit or removal and would lose the submitted order.
    let mut output = Output::default();
    for item in added {
        let minimum = item
            .settings
            .minimum_availability
            .as_deref()
            .map(|v| if v == "in_cinemas" { "inCinemas" } else { v });
        output.push_bounded(
            json!({
                "id":item.id, "title":item.title, "tmdbId":item.tmdb_id, "year":item.year,
                "imdbId":item.imdb_id, "path":item.path, "monitored":item.monitored,
                "qualityProfileId":item.settings.quality_profile_id, "tags":item.tag_ids,
                "minimumAvailability":minimum, "added":instant(item.settings.added),
                "runtime":item.runtime, "isAvailable":item.is_available,
                "hasFile":false, "movieFileId":0, "sizeOnDisk":0
            }),
            usize::MAX,
        )?;
    }
    output.finish(None)
}
