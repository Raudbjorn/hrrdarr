//! The Kodi pointer is the publication boundary. A durable claim prevents
//! duplicate handoffs even when one of the two publications is interrupted.
use super::*;
use crate::search::parser::{self, Numbering};

const MAX_POINTER_BYTES: u64 = 16384;

pub(super) fn validate_title(title: &str, domain: MediaDomain) -> Result<()> {
    naming_title(title)?;
    if domain == MediaDomain::Tv {
        let release = parser::parse(title, true).map_err(|_| Error::UnsupportedFeature)?;
        if matches!(
            release.numbering,
            None | Some(
                Numbering::Season { .. }
                    | Numbering::PartialSeason { .. }
                    | Numbering::MultiSeason { .. }
            )
        ) {
            return Err(Error::UnsupportedFeature);
        }
    }
    Ok(())
}
pub(super) fn digest(payload: &[u8], title: Option<&str>) -> String {
    let raw = hash(payload);
    match title {
        None => raw,
        Some(name) => hash(format!("pneumatic:{raw}:{name}").as_bytes()),
    }
}

pub(super) fn filename(id: &str, names: &[String]) -> String {
    // Older receipts published the pointer under the token.
    format!("{}.strm", names.first().map_or(id, String::as_str))
}

impl OpenFolders {
    fn pointer(&self, id: &str, title: &str) -> String {
        let params = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("mode", "strm")
            .append_pair("type", "add_file")
            .append_pair("nzb", &format!("{}/{id}.nzb", self.paths.handoff))
            .append_pair("nzbname", title)
            .finish();
        format!("plugin://plugin.program.pneumatic/?{params}")
    }

    pub(super) fn stage_pointer(&self, id: &str, title: &str) -> Result<File> {
        stage(anonymous(&self.watch)?, self.pointer(id, title).as_bytes())
    }
    pub(super) fn verify_pair(
        &self,
        id: &str,
        identity: &SubmissionIdentity,
        names: &[String],
    ) -> Result<(String, u64)> {
        let bytes = read_private(&self.watch, &filename(id, names), MAX_POINTER_BYTES, None)?;
        let link = std::str::from_utf8(&bytes).map_err(|_| Error::InvalidResponse)?;
        let parsed = url::Url::parse(link).map_err(|_| Error::InvalidResponse)?;
        let title = parsed
            .query_pairs()
            .find(|(key, _)| key == "nzbname")
            .map(|(_, v)| v.into_owned())
            .ok_or(Error::InvalidResponse)?;
        validate_title(&title, self.paths.domain)?;
        if self.pointer(id, &title) != link
            || (!names.is_empty() && names != [handoff_stem(&title)])
        {
            return Err(Error::ScopeConflict);
        }
        let payload = read_private(
            &self.handoff,
            &format!("{id}.nzb"),
            super::super::http::MAX_BODY_BYTES as u64,
            None,
        )?;
        if digest(&payload, Some(&title)) != identity.payload_sha256() {
            return Err(Error::ScopeConflict);
        }
        Ok((title, bytes.len() as u64))
    }
    pub(super) fn pneumatic_details(&self, id: &str, receipt: &Receipt) -> Result<DownloadDetails> {
        let (name, size_bytes) = self.verify_pair(id, &receipt.identity, &receipt.output_names)?;
        Ok(DownloadDetails {
            item: DownloadItem {
                hash: id.to_owned(),
                domain: self.paths.domain,
                name,
                category: self.paths.category.clone(),
                status: DownloadStatus::Completed,
                diagnostic: None,
                message: None,
                progress: 1.0,
                size_bytes,
                remaining_bytes: Some(0),
                download_bytes_per_second: 0,
                upload_bytes_per_second: 0,
                eta_seconds: Some(0),
                ratio: 0.0,
                seeding_seconds: None,
                cleanup_ready: false,
                completed: true,
            },
            save_path: self.paths.watch.clone(),
            files: vec![TorrentFile {
                index: 0,
                name: filename(id, &receipt.output_names),
                size_bytes,
                progress: 1.0,
                priority: 1,
            }],
            own_folder: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pneumatic_rejects_seasons_before_requesting_the_nzb() {
        assert!(validate_title("...", MediaDomain::Movies).is_err());
        assert_eq!(
            filename("token", &[handoff_stem("../Harbor: Film")]),
            "+Harbor - Film.strm"
        );
        assert!(validate_title("Harbor.S01.1080p.WEB-DL", MediaDomain::Tv).is_err());
        assert!(validate_title("Harbor.S01E01.1080p.WEB-DL", MediaDomain::Tv).is_ok());
        assert!(validate_title("Harbor.2020.1080p.WEB-DL", MediaDomain::Movies).is_ok());
        assert!(validate_title("Harbor\nplugin://unsafe", MediaDomain::Movies).is_err());
    }
}
