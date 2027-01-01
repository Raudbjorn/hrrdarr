//! Radarr-only cast and crew, selected by library or catalog identity.
use super::*;

pub(super) async fn read(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
) -> Result {
    let id = detail(path)?;
    let mut query = Selectors::new(raw)?;
    let mut selector = |key| {
        query
            .single(key)?
            .map(|s| positive(&s).map(i64::from))
            .transpose()
    };
    let (movie, metadata) = if id.is_none() {
        (selector("movieId")?, selector("movieMetadataId")?)
    } else {
        (None, None)
    };
    query.finish()?;
    let base = app.prefix();
    let credits = crate::credits::read_for_client(
        app.db,
        id.map(i64::from),
        movie.filter(|_| metadata.is_none()),
        metadata,
        MAX_ITEMS as u16,
        MAX_BYTES,
    )
    .await
    .map_err(Failure::native)?;
    let mut out = Output::default();
    for credit in credits {
        let images = credit
            .images
            .into_iter()
            .map(|image| {
                let url = credit.headshot.as_ref().map(|_| {
                    format!(
                        "{base}/MediaCover/person/{}/headshot",
                        credit.person_tmdb_id
                    )
                });
                json!({"coverType":image.cover_type,"remoteUrl":image.url,"url":url})
            })
            .collect::<Vec<_>>();
        out.push(json!({
            "id":wire_id(credit.id)?,"movieMetadataId":wire_id(credit.metadata_id)?,
            "personTmdbId":wire_id(credit.person_tmdb_id)?,"creditTmdbId":credit.credit_tmdb_id,
            "personName":credit.person_name,"department":credit.department,"job":credit.job,
            "character":credit.character,"order":wire_id(credit.order)?,"type":credit.kind.as_str(),"images":images
        }))?;
    }
    out.finish(id)
}
