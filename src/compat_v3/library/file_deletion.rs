//! Require explicit intent and an independent mode. Preserve the V3 bulk ID shape.
//! The native deletion service owns preflight, isolation, journaling and recovery.
use super::*;
use crate::recycle_bin::deletion::{self, Mode};

/// The reference deletes without parameters. A configured recycle bin decides
/// the mode; an explicit mode still has to agree with that configuration.
async fn confirmed(app: &Application, raw: RawQuery) -> Result<Mode> {
    let mut query = Selectors::new(raw)?;
    match query.single("deleteFiles")?.as_deref() {
        None => {}
        Some(value) if value.eq_ignore_ascii_case("true") => {}
        _ => return Err(invalid()),
    }
    let mode = match query.single("mode")?.as_deref() {
        None => None,
        Some("recycle") => Some(Mode::Recycle),
        Some("permanent") => Some(Mode::Permanent),
        _ => return Err(invalid()),
    };
    query.finish()?;
    if let Some(mode) = mode {
        return Ok(mode);
    }
    let c = app.db.connect().await.map_err(|_| unavailable())?;
    let settings = crate::recycle_bin::read(&c, app.domain)
        .await
        .map_err(|_| unavailable())?;
    Ok(if settings.path.is_some() {
        Mode::Recycle
    } else {
        Mode::Permanent
    })
}

pub(super) async fn one(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: RawQuery,
    headers: HeaderMap,
    bytes: axum::body::Bytes,
) -> Result {
    if !bytes.is_empty() {
        return Err(invalid());
    }
    let id = positive(&raw)?;
    let mode = confirmed(&app, query).await?;
    if headers.contains_key(axum::http::header::IF_MATCH) {
        let (current_headers, _) =
            file(State(app.clone()), Some(Path(raw.clone())), RawQuery(None)).await?;
        if let Some(expected_etag) = current_headers.get(axum::http::header::ETAG) {
            catalog::check_if_match(&headers, expected_etag)?;
        }
    }
    submit(app, vec![id.into()], mode).await
}

// A typed resource also rejects duplicate properties. A map could overwrite an ID list.
#[derive(serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Selection {
    Tv {
        #[serde(rename = "episodeFileIds")]
        ids: Vec<i32>,
    },
    Movies {
        #[serde(rename = "movieFileIds")]
        ids: Vec<i32>,
    },
}
pub(super) async fn bulk(
    State(app): State<Application>,
    query: RawQuery,
    input: std::result::Result<Json<Selection>, axum::extract::rejection::JsonRejection>,
) -> Result {
    let mode = confirmed(&app, query).await?;
    let Json(selection) = input.map_err(Failure::json)?;
    let ids = match (app.domain, selection) {
        (MediaDomain::Tv, Selection::Tv { ids })
        | (MediaDomain::Movies, Selection::Movies { ids }) => ids,
        _ => return Err(invalid()),
    };
    submit(app, ids.into_iter().map(i64::from).collect(), mode).await
}

async fn submit(app: Application, ids: Vec<i64>, mode: Mode) -> Result {
    deletion::delete_files(app.db, app.domain, ids, mode)
        .await
        .map_err(Failure::native)?;
    Ok(Json(Value::Null))
}
