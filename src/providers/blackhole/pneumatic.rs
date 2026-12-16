//! The Kodi pointer is the publication boundary. A durable claim prevents
//! duplicate handoffs even when one of the two renames is interrupted.
use super::*;
use crate::search::parser::{self, Numbering};

const MAX_TITLE_BYTES: usize = 512;
const MAX_POINTER_BYTES: u64 = 16384;

pub(super) fn validate_title(title: &str, domain: MediaDomain) -> Result<()> {
    if title.trim().is_empty()
        || title.len() > MAX_TITLE_BYTES
        || title.chars().any(char::is_control)
    {
        return Err(Error::InvalidRequest);
    }
    if domain == MediaDomain::Tv {
        let release = parser::parse(title, true).map_err(|_| Error::UnsupportedFeature)?;
        if matches!(release.numbering, None | Some(Numbering::Season { .. })) {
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

fn read_private(dir: &File, name: &str, max: u64) -> Result<Vec<u8>> {
    let file: File = fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io)?
    .into();
    let stat = file.metadata().map_err(io)?;
    if !stat.is_file()
        || stat.nlink() != 1
        || stat.len() > max
        || stat.mode() & 0o077 != 0
        || stat.uid() != rustix::process::geteuid().as_raw()
    {
        return Err(Error::ScopeConflict);
    }
    let mut data = Vec::new();
    file.take(max + 1).read_to_end(&mut data).map_err(io)?;
    if data.len() as u64 != stat.len() {
        return Err(Error::Unstable);
    }
    Ok(data)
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

    pub(super) fn stage_pointer(&self, id: &str, title: &str) -> Result<(String, File)> {
        let name = format!(".hrrdarr-{}.partial", Uuid::new_v4());
        let staged = create(&self.watch, &name, self.pointer(id, title).as_bytes())?;
        Ok((name, staged))
    }
    pub(super) fn publish_pointer(&self, id: &str, name: &str, file: File) -> Result<()> {
        let current = fs::statat(&self.watch, name, AtFlags::SYMLINK_NOFOLLOW).map_err(io)?;
        if current.st_ino != file.metadata().map_err(io)?.ino() {
            return Err(Error::ScopeConflict);
        }
        fs::renameat_with(
            &self.watch,
            name,
            &self.watch,
            format!("{id}.strm").as_str(),
            RenameFlags::NOREPLACE,
        )
        .map_err(io)?;
        self.watch.sync_all().map_err(io)
    }
    pub(super) fn verify_pair(
        &self,
        id: &str,
        identity: &SubmissionIdentity,
    ) -> Result<(String, u64)> {
        let bytes = read_private(&self.watch, &format!("{id}.strm"), MAX_POINTER_BYTES)?;
        let link = std::str::from_utf8(&bytes).map_err(|_| Error::InvalidResponse)?;
        let parsed = url::Url::parse(link).map_err(|_| Error::InvalidResponse)?;
        let title = parsed
            .query_pairs()
            .find(|(key, _)| key == "nzbname")
            .map(|(_, v)| v.into_owned())
            .ok_or(Error::InvalidResponse)?;
        validate_title(&title, self.paths.domain)?;
        if self.pointer(id, &title) != link {
            return Err(Error::ScopeConflict);
        }
        let payload = read_private(
            &self.handoff,
            &format!("{id}.nzb"),
            super::super::http::MAX_BODY_BYTES as u64,
        )?;
        if digest(&payload, Some(&title)) != identity.payload_sha256() {
            return Err(Error::ScopeConflict);
        }
        Ok((title, bytes.len() as u64))
    }
    pub(super) fn pneumatic_details(&self, id: &str) -> Result<DownloadDetails> {
        let identity = self.receipt(id)?;
        let (name, size_bytes) = self.verify_pair(id, &identity)?;
        // A playable Kodi pointer is not a completed media payload. Keep it out
        // of the media scanner and leave both artifacts under user ownership.
        Ok(DownloadDetails {
            item: DownloadItem {
                hash: id.to_owned(),
                domain: self.paths.domain,
                name,
                category: self.paths.category.clone(),
                status: DownloadStatus::Completed,
                diagnostic: None,
                progress: 1.0,
                size_bytes,
                remaining_bytes: Some(0),
                download_bytes_per_second: 0,
                upload_bytes_per_second: 0,
                eta_seconds: Some(0),
                ratio: 0.0,
                seeding_seconds: None,
                completed: true,
            },
            save_path: format!("{}/{id}.strm", self.paths.watch),
            files: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pneumatic_rejects_seasons_before_requesting_the_nzb() {
        assert!(validate_title("Harbor.S01.1080p.WEB-DL", MediaDomain::Tv).is_err());
        assert!(validate_title("Harbor.S01E01.1080p.WEB-DL", MediaDomain::Tv).is_ok());
        assert!(validate_title("Harbor.2020.1080p.WEB-DL", MediaDomain::Movies).is_ok());
        assert!(validate_title("Harbor\nplugin://unsafe", MediaDomain::Movies).is_err());
    }
}
