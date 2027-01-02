//! Remote discovery sources: the metadata service's trending and popular movie lists and bulk
//! lookups of recommended movies. Every response is bounded and strictly validated; a list with
//! an invalid entry is rejected as a whole rather than silently narrowed. Image URLs are retained
//! as private source facts for the artwork cache, never as client-visible fetch authority.
use super::*;

/// Entries retained from one trending or popular list, in the service's order.
pub const MAX_DISCOVERY_LIST: usize = 100;
/// Raw entries accepted in one list or bulk response before deduplication.
const MAX_WIRE_ENTRIES: usize = 500;
/// Identifiers sent in one bulk request. Full movie resources are large; small chunks keep each
/// response well inside the transport's body limit.
pub const MAX_BULK_CHUNK: usize = 10;
/// Identifiers one bulk lookup may resolve across all of its chunks.
pub const MAX_BULK_IDS: usize = 100;
/// Recommendations retained from one movie resource.
pub const MAX_RECOMMENDATIONS: usize = 200;
const MAX_LIST_IMAGES: usize = 32;

/// A movie offered by a remote discovery source.
#[derive(Clone, PartialEq)]
pub struct DiscoveryCandidate {
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i64>,
    pub imdb_id: Option<String>,
    /// Validated https provider URLs; private source facts for the artwork cache.
    pub poster_url: Option<String>,
    pub fanart_url: Option<String>,
    pub overview: Option<String>,
    pub runtime: Option<i64>,
    pub in_cinemas: Option<String>,
    pub status: Option<String>,
    /// `None` means the provider omitted certification groups; `Some(None)` means certification
    /// metadata was supplied for this country with no rating (clearing any stale value).
    pub certification: Option<Option<String>>,
    pub certification_country: String,
    pub studio: Option<String>,
    pub genres: Option<Vec<String>>,
    /// `None` means ratings were omitted; `Some(vec![])` is an explicit unrated replacement.
    pub ratings: Option<Vec<description::MovieRating>>,
}
impl std::fmt::Debug for DiscoveryCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscoveryCandidate")
            .field("tmdb_id", &self.tmdb_id)
            .field("title", &self.title)
            .field("year", &self.year)
            .finish_non_exhaustive()
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListMovie {
    tmdb_id: i64,
    title: String,
    year: Option<i64>,
    imdb_id: Option<String>,
    images: Option<Vec<ListImage>>,
    #[serde(default, deserialize_with = "lenient")]
    overview: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    runtime: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    in_cinema: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    digital_release: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    physical_release: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    status: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    certifications: Option<Vec<RegionalCertification>>,
    #[serde(default, deserialize_with = "lenient")]
    certification: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    studio: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    genres: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lenient_rating_map")]
    movie_ratings: Option<BTreeMap<String, Option<collections::CollectionRating>>>,
    #[serde(default, deserialize_with = "lenient")]
    ratings: Option<Vec<collections::CollectionRating>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListImage {
    cover_type: String,
    url: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireRecommendation {
    tmdb_id: i64,
}

/// `None` is absent metadata (stored recommendations are preserved); `Some` replaces them.
/// Order is the service's; duplicates and the movie itself are dropped.
pub(super) fn recommendations(
    own: i64,
    value: Option<Vec<WireRecommendation>>,
) -> Result<Option<Vec<i64>>> {
    value
        .map(|values| {
            if values.len() > MAX_RECOMMENDATIONS {
                return Err(MetadataError::InvalidResponse);
            }
            let mut seen = BTreeSet::new();
            let mut ids = Vec::with_capacity(values.len());
            for value in values {
                identity(value.tmdb_id)?;
                if value.tmdb_id != own && seen.insert(value.tmdb_id) {
                    ids.push(value.tmdb_id);
                }
            }
            Ok(ids)
        })
        .transpose()
}
pub(crate) fn validate_recommendations(own: i64, ids: &[i64]) -> Result<()> {
    let mut seen = BTreeSet::new();
    if ids.len() > MAX_RECOMMENDATIONS
        || ids
            .iter()
            .any(|id| identity(*id).is_err() || *id == own || !seen.insert(*id))
    {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(())
}
impl ListMovie {
    fn candidate_for(self, country: &str) -> Result<DiscoveryCandidate> {
        identity(self.tmdb_id)?;
        text(&self.title, 1024, false)?;
        let year = self.year.filter(|year| *year != 0);
        validate_year(year)?;
        let mut poster_url = None;
        let mut fanart_url = None;
        let images = self.images.unwrap_or_default();
        if images.len() > MAX_LIST_IMAGES {
            return Err(MetadataError::InvalidResponse);
        }
        for image in images {
            text(&image.cover_type, 64, false)?;
            let slot = match image.cover_type.to_ascii_lowercase().as_str() {
                "poster" => &mut poster_url,
                "fanart" => &mut fanart_url,
                _ => continue,
            };
            // The first image of each kind wins, as the service orders its preferred art first.
            if let Some(url) = image.url.filter(|url| !url.is_empty())
                && slot.is_none()
            {
                *slot = Some(credit_image_url(&url)?);
            }
        }
        let overview =
            description::blank_is_none(self.overview, description::MAX_OVERVIEW_BYTES, true)
                .ok()
                .flatten();
        let runtime = self.runtime.filter(|n| (0..=10080).contains(n));
        let in_cinemas = timestamp(self.in_cinema).ok().flatten();
        let digital_release = timestamp(self.digital_release).ok().flatten();
        let physical_release = timestamp(self.physical_release).ok().flatten();
        let status =
            if in_cinemas.is_some() || digital_release.is_some() || physical_release.is_some() {
                derive_movie_status(
                    in_cinemas.as_deref(),
                    digital_release.as_deref(),
                    physical_release.as_deref(),
                    chrono::Utc::now(),
                )
                .ok()
                .map(str::to_owned)
            } else {
                self.status
                    .as_deref()
                    .map(str::trim)
                    .map(str::to_ascii_lowercase)
                    .and_then(|s| match s.as_str() {
                        "tba" | "announced" | "in_cinemas" | "released" => Some(s),
                        "incinemas" => Some("in_cinemas".to_owned()),
                        _ => None,
                    })
            };
        let (cert_supplied, selected_cert) = match self.certifications {
            Some(values) if values.len() <= 256 => (
                true,
                values
                    .into_iter()
                    .find(|v| v.country.eq_ignore_ascii_case(country))
                    .and_then(|v| v.certification),
            ),
            None if country.eq_ignore_ascii_case("us") => {
                let supplied = self.certification.is_some();
                (supplied, self.certification)
            }
            _ => (false, None),
        };
        let cert = cert_supplied.then(|| certification(selected_cert).ok().flatten());
        let studio = canonical_scalar(self.studio).ok().flatten();
        let genres = canonical_set(self.genres)
            .ok()
            .flatten()
            .filter(|list| !list.is_empty());
        let ratings = description::ratings(self.movie_ratings.as_ref(), self.ratings.as_deref());
        Ok(DiscoveryCandidate {
            tmdb_id: self.tmdb_id,
            title: self.title,
            year,
            imdb_id: imdb(self.imdb_id)?,
            poster_url,
            fanart_url,
            overview,
            runtime,
            in_cinemas,
            status,
            certification: cert,
            certification_country: country.to_ascii_lowercase(),
            studio,
            genres,
            ratings,
        })
    }
}
/// Keeps the first entry for each identity (the service may repeat one) and bounds the result.
#[cfg(test)]
fn candidates(wire: Vec<ListMovie>, limit: usize) -> Result<Vec<DiscoveryCandidate>> {
    candidates_for(wire, limit, "us")
}
fn candidates_for(
    wire: Vec<ListMovie>,
    limit: usize,
    country: &str,
) -> Result<Vec<DiscoveryCandidate>> {
    if wire.len() > MAX_WIRE_ENTRIES {
        return Err(MetadataError::InvalidResponse);
    }
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for movie in wire {
        let movie = movie.candidate_for(country)?;
        if seen.insert(movie.tmdb_id) && result.len() < limit {
            result.push(movie);
        }
    }
    Ok(result)
}
impl MetadataClient {
    /// The service's current trending movies, in its order.
    pub async fn trending_movies(&self) -> Result<Vec<DiscoveryCandidate>> {
        self.trending_movies_for("us").await
    }
    pub async fn trending_movies_for(&self, country: &str) -> Result<Vec<DiscoveryCandidate>> {
        let wire: Vec<ListMovie> = self.fetch_movie("list/tmdb/trending", &[]).await?;
        candidates_for(wire, MAX_DISCOVERY_LIST, country)
    }
    /// The service's current popular movies, in its order.
    pub async fn popular_movies(&self) -> Result<Vec<DiscoveryCandidate>> {
        self.popular_movies_for("us").await
    }
    pub async fn popular_movies_for(&self, country: &str) -> Result<Vec<DiscoveryCandidate>> {
        let wire: Vec<ListMovie> = self.fetch_movie("list/tmdb/popular", &[]).await?;
        candidates_for(wire, MAX_DISCOVERY_LIST, country)
    }
    /// Resolves distinct identities in chunks of [`MAX_BULK_CHUNK`]. Identities the service does
    /// not return are absent from the result; an identity it was not asked for is a protocol error.
    pub async fn bulk_movies(&self, ids: &[i64]) -> Result<Vec<DiscoveryCandidate>> {
        self.bulk_movies_for(ids, "us").await
    }
    pub async fn bulk_movies_for(
        &self,
        ids: &[i64],
        country: &str,
    ) -> Result<Vec<DiscoveryCandidate>> {
        let distinct = ids.iter().copied().collect::<BTreeSet<_>>();
        if ids.len() > MAX_BULK_IDS || distinct.len() != ids.len() {
            return Err(MetadataError::InvalidInput);
        }
        for id in ids {
            input_id(*id)?;
        }
        let mut found = BTreeMap::new();
        for chunk in ids.chunks(MAX_BULK_CHUNK) {
            let body = serde_json::to_vec(chunk).map_err(|_| MetadataError::InvalidInput)?;
            let operation = self.http.operation(Uuid::from_u128(2))?;
            let response = operation
                .request(
                    &format!("{}movie/bulk", self.config.movie_origin),
                    &[],
                    &[],
                    HttpRequestBody::Json(body),
                )
                .await?;
            if response.status != 200 {
                return Err(MetadataError::Unavailable);
            }
            // Same PascalCase normalization as every other movie-service document, applied while
            // decoding so a repeated or colliding key is rejected rather than collapsed.
            let wire: Vec<ListMovie> =
                serde_json::from_slice::<super::CamelDocument>(&response.body)
                    .and_then(|super::CamelDocument(document)| serde_json::from_value(document))
                    .map_err(|_| MetadataError::InvalidResponse)?;
            for movie in candidates_for(wire, MAX_WIRE_ENTRIES, country)? {
                if !chunk.contains(&movie.tmdb_id) {
                    return Err(MetadataError::InvalidResponse);
                }
                found.insert(movie.tmdb_id, movie);
            }
        }
        // Requested order: callers pass identities ranked by recommendation strength.
        Ok(ids.iter().filter_map(|id| found.remove(id)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get, routing::post};
    use serde_json::{Value, json};

    fn movie(id: i64) -> Value {
        json!({"tmdbId":id,"title":format!("Film {id}"),"year":2000+id,"imdbId":"",
            "images":[{"coverType":"Poster","url":format!("https://image.example.org/p/{id}.jpg")},
                {"coverType":"poster","url":"https://image.example.org/second.jpg"},
                {"coverType":"Fanart","url":format!("https://image.example.org/f/{id}.jpg")},
                {"coverType":"Unknown","url":"not a url"}]})
    }

    #[test]
    fn list_entries_dedupe_keep_first_art_and_reject_unsafe_urls() {
        let wire = |v: Value| serde_json::from_value::<Vec<ListMovie>>(v).unwrap();
        let list = candidates(wire(json!([movie(1), movie(2), movie(1)])), 10).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].tmdb_id, 1);
        assert_eq!(
            list[0].poster_url.as_deref(),
            Some("https://image.example.org/p/1.jpg")
        );
        assert_eq!(
            list[0].fanart_url.as_deref(),
            Some("https://image.example.org/f/1.jpg")
        );
        assert_eq!(list[0].imdb_id, None);
        assert_eq!(
            candidates(wire(json!([movie(1), movie(2)])), 1)
                .unwrap()
                .len(),
            1
        );
        for bad in [
            json!([{"tmdbId":0,"title":"Zero"}]),
            json!([{"tmdbId":1,"title":" "}]),
            json!([{"tmdbId":1,"title":"T","year":10000}]),
            json!([{"tmdbId":1,"title":"T","images":[{"coverType":"poster","url":"http://insecure.example.org/a.jpg"}]}]),
            json!([{"tmdbId":1,"title":"T","images":[{"coverType":"poster","url":"https://user:pw@image.example.org/a.jpg"}]}]),
            json!([{"tmdbId":1,"title":"T","imdbId":"nonsense"}]),
        ] {
            assert!(candidates(wire(bad.clone()), 10).is_err(), "{bad}");
        }
        assert!(candidates(wire(Value::Array(vec![movie(1); MAX_WIRE_ENTRIES + 1])), 10).is_err());
        let sparse = candidates(wire(json!([{"tmdbId":3,"title":"T","year":0}])), 10).unwrap();
        assert_eq!(sparse[0].year, None);
        assert_eq!(sparse[0].poster_url, None);
    }

    #[test]
    fn recommendations_are_bounded_ordered_and_exclude_the_movie_itself() {
        let wire = |v: Value| serde_json::from_value::<Vec<WireRecommendation>>(v).unwrap();
        assert_eq!(recommendations(5, None).unwrap(), None);
        assert_eq!(
            recommendations(
                5,
                Some(wire(
                    json!([{"tmdbId":9},{"tmdbId":5},{"tmdbId":7},{"tmdbId":9}])
                ))
            )
            .unwrap(),
            Some(vec![9, 7])
        );
        assert!(recommendations(5, Some(wire(json!([{"tmdbId":-1}])))).is_err());
        let many = (1..=MAX_RECOMMENDATIONS as i64 + 1)
            .map(|id| json!({"tmdbId":id + 10}))
            .collect::<Vec<_>>();
        assert!(recommendations(5, Some(wire(Value::Array(many)))).is_err());
        assert!(validate_recommendations(5, &[9, 7]).is_ok());
        assert!(validate_recommendations(5, &[9, 9]).is_err());
        assert!(validate_recommendations(5, &[5]).is_err());
    }

    #[test]
    fn live_proxy_fixtures_parse_after_key_normalization() {
        let trending: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/metadata-live/radarr-trending.json"
        ))
        .unwrap();
        let wire =
            serde_json::from_value::<Vec<ListMovie>>(super::super::camel_keys(trending)).unwrap();
        let list = candidates(wire, MAX_DISCOVERY_LIST).unwrap();
        assert_eq!(
            list.iter().map(|m| m.tmdb_id).collect::<Vec<_>>(),
            [656908, 791523, 940009]
        );
        assert_eq!(list[0].year, Some(2026));
        assert_eq!(list[0].imdb_id.as_deref(), Some("tt27988879"));
        assert!(list.iter().all(|m| {
            m.poster_url
                .as_deref()
                .is_some_and(|url| url.starts_with("https://image.tmdb.org/"))
                && m.fanart_url.is_some()
        }));
        let movie: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/metadata-live/radarr-movie-603.json"
        ))
        .unwrap();
        // Credits stay in: their capitalized cover types ("Headshot") validate too.
        let movie = serde_json::from_value::<super::super::Movie>(super::super::camel_keys(movie))
            .unwrap()
            .details()
            .unwrap();
        assert_eq!(movie.tmdb_id, 603);
        let recommended = movie.recommendations.unwrap();
        assert_eq!(recommended[..3], [438631, 99861, 70160]);
        assert!(!recommended.contains(&603));
    }

    #[tokio::test]
    async fn trending_popular_and_bulk_use_their_routes_and_bounds() {
        let requested = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<i64>>::new()));
        let seen = requested.clone();
        let app = Router::new()
            .route(
                "/list/tmdb/trending",
                get(|| async { Json(json!([movie(1), movie(2), movie(1)])) }),
            )
            .route(
                "/list/tmdb/popular",
                get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "PRIVATE") }),
            )
            .route(
                "/movie/bulk",
                post(move |Json(ids): Json<Vec<i64>>| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push(ids.clone());
                        // The fixture omits 13 and answers in reverse order.
                        Json(Value::Array(
                            ids.iter()
                                .rev()
                                .filter(|id| **id != 13)
                                .map(|id| movie(*id))
                                .collect(),
                        ))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        struct Server(tokio::task::JoinHandle<()>);
        impl Drop for Server {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let _server = Server(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
        let client = MetadataClient::with_origins(&origin, &origin).unwrap();
        let trending = client.trending_movies().await.unwrap();
        assert_eq!(
            trending.iter().map(|m| m.tmdb_id).collect::<Vec<_>>(),
            [1, 2]
        );
        assert!(matches!(
            client.popular_movies().await,
            Err(MetadataError::Unavailable)
        ));
        let ids = (11..=23).collect::<Vec<i64>>();
        let resolved = client.bulk_movies(&ids).await.unwrap();
        assert_eq!(
            resolved.iter().map(|m| m.tmdb_id).collect::<Vec<_>>(),
            ids.iter()
                .copied()
                .filter(|id| *id != 13)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            *requested.lock().unwrap(),
            [(11..=20).collect::<Vec<_>>(), (21..=23).collect()]
        );
        assert!(matches!(
            client.bulk_movies(&[1, 1]).await,
            Err(MetadataError::InvalidInput)
        ));
        assert!(matches!(
            client.bulk_movies(&[0]).await,
            Err(MetadataError::InvalidInput)
        ));
        let too_many = (1..=MAX_BULK_IDS as i64 + 1).collect::<Vec<_>>();
        assert!(client.bulk_movies(&too_many).await.is_err());
        assert!(client.bulk_movies(&[]).await.unwrap().is_empty());
    }

    /// The live movie service answers list and bulk requests in PascalCase.
    #[tokio::test]
    async fn trending_and_bulk_parse_the_served_pascal_case() {
        let path = format!(
            "{}/tests/fixtures/metadata-live/radarr-trending.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let live: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let ids: Vec<i64> = live
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["TmdbId"].as_i64().unwrap())
            .collect();
        let listed = live.clone();
        let app = Router::new()
            .route(
                "/list/tmdb/trending",
                get(move || async move { Json(listed) }),
            )
            .route(
                "/movie/bulk",
                post(move |Json(_): Json<Vec<i64>>| async move { Json(live) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = MetadataClient::with_origins(&origin, &origin).unwrap();
        let trending = client.trending_movies().await.unwrap();
        assert_eq!(trending.iter().map(|m| m.tmdb_id).collect::<Vec<_>>(), ids);
        assert!(trending.iter().all(|m| !m.title.is_empty()));
        assert!(trending.iter().all(|m| {
            m.poster_url
                .as_deref()
                .is_some_and(|u| u.starts_with("https://image.tmdb.org/"))
        }));
        let bulk = client.bulk_movies(&ids).await.unwrap();
        assert_eq!(bulk.iter().map(|m| m.tmdb_id).collect::<Vec<_>>(), ids);
        server.abort();
        let _ = server.await;
    }

    /// A bulk answer with a repeated key, or two keys that lower to the same name, is refused
    /// rather than letting one value silently win.
    #[tokio::test]
    async fn bulk_rejects_repeated_and_colliding_keys() {
        let path = format!(
            "{}/tests/fixtures/metadata-live/radarr-trending.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let live: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let first = live[0].clone();
        let id = first["TmdbId"].as_i64().unwrap();
        let entry = serde_json::to_string(&first).unwrap();
        let open = entry.strip_suffix('}').unwrap();
        for (label, extra) in [
            ("colliding identity", format!(r#","tmdbId":{id}}}"#)),
            ("repeated title", r#","Title":"Other"}"#.to_owned()),
        ] {
            let body = format!("[{open}{extra}]");
            let app = Router::new().route(
                "/movie/bulk",
                post(move |Json(_): Json<Vec<i64>>| async move {
                    (
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        body,
                    )
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}/", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let client = MetadataClient::with_origins(&origin, &origin).unwrap();
            assert!(
                matches!(
                    client.bulk_movies(&[id]).await,
                    Err(MetadataError::InvalidResponse)
                ),
                "{label} must be refused"
            );
            server.abort();
            let _ = server.await;
        }
    }
}
