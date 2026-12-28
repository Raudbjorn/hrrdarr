//! TheXEM map/all, TVDB origin only. A failed response never supplies mappings.
use super::{MetadataClient, MetadataError, Result, TV_ORIGIN, input_id};
use serde::Deserialize;

#[derive(Deserialize)]
struct Envelope {
    result: String,
    data: Option<Vec<Mapping>>,
}

// Refuse unrecognised additional mappings rather than silently picking the first one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mapping {
    pub tvdb: Option<Number>,
    pub scene: Option<Number>,
}

#[derive(Deserialize)]
pub(crate) struct Number {
    pub season: u16,
    pub episode: u16,
    pub absolute: Option<u32>,
}

impl MetadataClient {
    pub(crate) async fn scene_mappings(&self, tvdb: i64) -> Result<Vec<Mapping>> {
        input_id(tvdb)?;
        // A test client already restricted to loopback never contacts the public origin.
        let origin = if self.tv == TV_ORIGIN {
            "https://thexem.info/"
        } else {
            &self.tv
        };
        let response: Envelope = self
            .fetch_service(
                3,
                &format!("{origin}map/all"),
                &[
                    ("origin".into(), "tvdb".into()),
                    ("id".into(), tvdb.to_string()),
                ],
                crate::providers::http::MAX_BODY_BYTES,
                None,
            )
            .await?;
        match response.result.as_str() {
            "success" => response.data.ok_or(MetadataError::InvalidResponse),
            "failure" => Err(MetadataError::NotFound),
            _ => Err(MetadataError::InvalidResponse),
        }
    }
}
