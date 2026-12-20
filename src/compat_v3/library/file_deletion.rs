//! Require explicit intent and an independent mode. Preserve the V3 bulk ID shape.
//! The native deletion service owns preflight, isolation, journaling and recovery.
use super::*;
use crate::recycle_bin::deletion::{self, Mode};

fn confirmed(raw: RawQuery) -> Result<Mode> {
    let mut query = Selectors::new(raw)?;
    if !query.boolean("deleteFiles")? {
        return Err(invalid());
    }
    let mode = match query.single("mode")?.as_deref() {
        Some("recycle") => Mode::Recycle,
        Some("permanent") => Mode::Permanent,
        _ => return Err(invalid()),
    };
    query.finish()?;
    Ok(mode)
}

pub(super) async fn one(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: RawQuery,
    bytes: axum::body::Bytes,
) -> Result {
    if !bytes.is_empty() {
        return Err(invalid());
    }
    submit(app, vec![positive(&raw)?.into()], confirmed(query)?).await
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
    let mode = confirmed(query)?;
    let Json(selection) = input.map_err(|_| invalid())?;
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
        .map_err(|e| Failure(e.0))?;
    Ok(Json(Value::Null))
}
