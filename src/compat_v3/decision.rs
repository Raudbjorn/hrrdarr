//! Profile projections for both domains. Never coerce a provider restriction into
//! an unrestricted rule or present an unresolvable indexer as a local one.
use super::*;
pub(super) mod edits;
use crate::{delay_profiles as delay, release_profiles as release};
use axum::extract::{Path, State};

pub(super) fn flag_names(tv: bool) -> &'static [(i32, &'static str)] {
    // Public wire names are identifiers, not native localized display labels.
    // Bits 64 and 1024 are retired in the movie contract.
    if tv {
        &[
            (1, "Freeleech"),
            (2, "Halfleech"),
            (4, "DoubleUpload"),
            (8, "Internal"),
            (16, "Scene"),
            (32, "Freeleech75"),
            (64, "Freeleech25"),
            (128, "Nuked"),
            (256, "Subtitles"),
        ]
    } else {
        &[
            (1, "G_Freeleech"),
            (2, "G_Halfleech"),
            (4, "G_DoubleUpload"),
            (8, "PTP_Golden"),
            (16, "PTP_Approved"),
            (32, "G_Internal"),
            (128, "G_Scene"),
            (256, "G_Freeleech75"),
            (512, "G_Freeleech25"),
            (2048, "Nuked"),
        ]
    }
}

pub(super) async fn flags(State(app): State<Application>) -> Json<Value> {
    Json(Value::Array(
        flag_names(app.is_tv())
            .iter()
            .map(|(id, name)| json!({"id":id,"name":name,"nameLower":name.to_lowercase()}))
            .collect(),
    ))
}
fn tag_ids(ids: Vec<i64>) -> Result<Vec<i32>> {
    ids.into_iter().map(wire_id).collect()
}
fn selected(mut rows: Vec<Value>, id: Option<i32>) -> Result {
    if id.is_some() {
        return rows.pop().map(Json).ok_or_else(missing);
    }
    Ok(Json(Value::Array(rows)))
}
async fn read_delays(app: Application, key: Option<i32>) -> Result {
    let catalog = delay::catalog(&*app.db.connect().await?, app.domain)
        .await
        .map_err(|_| Failure::new(StatusCode::SERVICE_UNAVAILABLE))?;
    delay_output(catalog, key)
}
fn delay_output(catalog: delay::Catalog, key: Option<i32>) -> Result {
    let mut result = Vec::new();
    for profile in catalog.profiles {
        if key.is_some_and(|id| profile.id != i64::from(id)) {
            continue;
        }
        let settings = match profile.settings {
            delay::Settings::Profile(s) => s,
            delay::Settings::LegacyAgeOnly {
                torrent_delay_minutes,
                usenet_delay_minutes,
            } => delay::FullSettings {
                torrent_delay_minutes: torrent_delay_minutes.unwrap_or_default(),
                usenet_delay_minutes: usenet_delay_minutes.unwrap_or_default(),
                ..delay::Input::default().settings
            },
        };
        result.push(json!({
            "id":wire_id(profile.id)?,
            "order":if profile.is_global{i32::MAX}else{wire_id(profile.position)?},
            "tags":tag_ids(profile.tag_ids)?,
            "enableUsenet":settings.enable_usenet,
            "enableTorrent":settings.enable_torrent,
            "preferredProtocol":settings.preferred_protocol,
            "usenetDelay":settings.usenet_delay_minutes,
            "torrentDelay":settings.torrent_delay_minutes,
            "bypassIfHighestQuality":settings.bypass_if_highest_quality,
            "bypassIfAboveCustomFormatScore":settings.bypass_if_above_custom_format_score,
            "minimumCustomFormatScore":settings.minimum_custom_format_score,
        }));
    }
    selected(result, key)
}
pub(super) async fn delays(State(app): State<Application>) -> Result {
    read_delays(app, None).await
}
pub(super) async fn one_delay(State(app): State<Application>, Path(id): Path<String>) -> Result {
    read_delays(app, Some(parse_id(&id)?)).await
}

async fn read_releases(app: Application, key: Option<i32>) -> Result {
    let catalog = release::catalog(&*app.db.connect().await?, app.domain)
        .await
        .map_err(|_| Failure::new(StatusCode::SERVICE_UNAVAILABLE))?;
    release_output(&app, catalog, key).await
}
async fn release_output(app: &Application, catalog: release::Catalog, key: Option<i32>) -> Result {
    let mut result = Vec::new();
    let mut references = Vec::new();
    let mut positions = Vec::new();
    for profile in catalog.profiles {
        let (id, def) = match profile {
            release::Profile::Tv { id, input } => (id, release::Definition::from(input)),
            release::Profile::Movies { id, input } => (id, release::Definition::from(input)),
        };
        if key.is_some_and(|target| id != i64::from(target)) {
            continue;
        }
        match def.indexers.as_slice() {
            [] => {}
            [release::IndexerReference::Provider { id }] => {
                positions.push(result.len());
                references.push(ids::digest(id)?);
            }
            _ => {
                return Err(Failure::conflict(
                    "A release profile is limited to several indexers, which V3 cannot show; edit it in hrrdarr",
                ));
            }
        }
        let mut item = json!({"id":wire_id(id)?,"name":def.name,"enabled":def.enabled,
            "required":def.required,"ignored":def.ignored,"tags":tag_ids(def.tag_ids)?,"indexerId":0});
        if let Some(tv) = def.tv {
            item["excludedTags"] = json!(tag_ids(tv.excluded_tag_ids)?);
            item["airDateRestriction"] = json!(tv.air_date_restriction);
            item["airDateGracePeriod"] = json!(tv.grace_days);
            item["allowSeasonPackWithoutAllEpisodesAired"] = json!(tv.allow_unaired_pack);
        }
        result.push(item);
    }
    let resolved = ids::resolve(app, ids::Resource::Provider, &references).await?;
    for (position, id) in positions.into_iter().zip(resolved) {
        result[position]["indexerId"] = json!(id);
    }
    selected(result, key)
}
pub(super) async fn releases(State(app): State<Application>) -> Result {
    read_releases(app, None).await
}
pub(super) async fn one_release(State(app): State<Application>, Path(id): Path<String>) -> Result {
    read_releases(app, Some(parse_id(&id)?)).await
}

const FORMAT_BULK: &str = "/api/v3/customformat/bulk";
const REORDER: &str = "/api/v3/delayprofile/reorder/{id}";
const BULK: &str = "/api/v3/qualitydefinition/update";
const PUSH: &str = "/api/v3/release/push";
pub(super) const WRITES: [(&str, &str); 19] = [
    ("POST", "/api/v3/customformat"),
    ("PUT", "/api/v3/customformat/{id}"),
    ("DELETE", "/api/v3/customformat/{id}"),
    ("PUT", FORMAT_BULK),
    ("DELETE", FORMAT_BULK),
    ("PUT", REORDER),
    ("PUT", BULK),
    ("PUT", "/api/v3/qualitydefinition/{id}"),
    ("POST", "/api/v3/delayprofile"),
    ("PUT", "/api/v3/delayprofile/{id}"),
    ("DELETE", "/api/v3/delayprofile/{id}"),
    ("POST", "/api/v3/releaseprofile"),
    ("PUT", "/api/v3/releaseprofile/{id}"),
    ("DELETE", "/api/v3/releaseprofile/{id}"),
    ("POST", "/api/v3/qualityprofile"),
    ("PUT", "/api/v3/qualityprofile/{id}"),
    ("DELETE", "/api/v3/qualityprofile/{id}"),
    ("POST", "/api/v3/release"),
    ("POST", PUSH),
];
pub(super) fn write_only(path: &str) -> bool {
    matches!(path, FORMAT_BULK | BULK | REORDER | PUSH)
}
pub(super) fn accepts_query(path: &str) -> bool {
    matches!(path, "/api/v3/parse" | "/api/v3/release")
        || path.starts_with("/api/v3/delayprofile/reorder/")
}
pub(super) fn routes() -> Vec<(&'static str, axum::routing::MethodRouter<Application>)> {
    use super::releases as offers;
    use axum::{
        extract::DefaultBodyLimit,
        routing::{post, put},
    };
    let profile_limit = DefaultBodyLimit::max(32 * 1024);
    vec![
        ("/api/v3/parse", get(library::parse::read)),
        (
            "/api/v3/qualityprofile",
            get(library::profile::read)
                .post(catalog::save_profile)
                .layer(profile_limit.clone()),
        ),
        (
            "/api/v3/qualityprofile/schema",
            get(catalog::profile_schema),
        ),
        (
            "/api/v3/qualityprofile/{id}",
            get(library::profile::read)
                .put(catalog::save_profile)
                .delete(catalog::delete_profile)
                .layer(profile_limit),
        ),
        (
            PUSH,
            post(offers::push::receive).layer(DefaultBodyLimit::max(8192)),
        ),
        ("/api/v3/release", get(offers::list).post(offers::grab)),
        (REORDER, put(edits::reorder)),
        (
            "/api/v3/customformat",
            get(formats::read).post(formats::save),
        ),
        (
            "/api/v3/customformat/{id}",
            get(formats::read)
                .put(formats::save)
                .delete(formats::remove),
        ),
        ("/api/v3/customformat/schema", get(formats::schema)),
        (
            FORMAT_BULK,
            put(formats::update_many).delete(formats::remove_many),
        ),
        ("/api/v3/qualitydefinition", get(catalog::qualities)),
        (
            "/api/v3/qualitydefinition/{id}",
            get(catalog::quality).put(edits::size),
        ),
        (BULK, put(edits::sizes)),
        ("/api/v3/qualitydefinition/limits", get(catalog::limits)),
        ("/api/v3/indexerflag", get(decision::flags)),
        (
            "/api/v3/delayprofile",
            get(decision::delays).post(edits::save_delay),
        ),
        (
            "/api/v3/delayprofile/{id}",
            get(decision::one_delay)
                .put(edits::save_delay)
                .delete(edits::delete_delay),
        ),
        (
            "/api/v3/releaseprofile",
            get(decision::releases).post(edits::save_release),
        ),
        (
            "/api/v3/releaseprofile/{id}",
            get(decision::one_release)
                .put(edits::save_release)
                .delete(edits::delete_release),
        ),
    ]
}
