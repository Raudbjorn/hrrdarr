//! Vuze reports a bundle's own folder, but a single file's parent or the file itself.
use super::{
    qbittorrent::{QbitError, TorrentFile},
    transmission::within,
};
use std::{borrow::Cow, collections::BTreeSet};

/// The RPC reader has already validated the directory and relative file components.
pub(super) fn normalize_output(
    save_path: &mut String,
    job: &str,
    files: &mut [TorrentFile],
    directory: &str,
) -> Result<(), QbitError> {
    if files.is_empty()
        || job.is_empty()
        || matches!(job, "." | "..")
        || job.contains(['/', '\\', ':'])
    {
        return Err(QbitError::InvalidResponse);
    }
    let drive = save_path.as_bytes().get(1) == Some(&b':');
    let is_job = |s: &str| {
        s == job
            || drive
                && s.chars()
                    .flat_map(char::to_lowercase)
                    .eq(job.chars().flat_map(char::to_lowercase))
    };
    let (parent, leaf) = save_path
        .trim_end_matches(['/', '\\'])
        .rsplit_once(['/', '\\'])
        .ok_or(QbitError::InvalidResponse)?;
    if files.len() == 1 && !is_job(leaf) {
        // A bare parent is not authority to pick another file in the same folder.
        return if is_job(&files[0].name) {
            Ok(())
        } else {
            Err(QbitError::InvalidResponse)
        };
    }
    // Never rebase a file above the scope or treat the entire shared root as one job.
    if !within(parent, directory) {
        return Err(QbitError::ScopeConflict);
    }
    if files.len() == 1 && is_job(&files[0].name) {
        save_path.truncate(parent.len());
        return Ok(());
    }

    let mut outputs = BTreeSet::new();
    for file in files {
        if let Some((first, _)) = file.name.split_once(['/', '\\'])
            && is_job(first)
        {
            let prefix = first.len() + 1;
            file.name.drain(..prefix);
        }
        if file.name.contains('\\') {
            file.name = file.name.replace('\\', "/");
        }
        let key = if drive {
            Cow::Owned(file.name.to_lowercase())
        } else {
            Cow::Borrowed(file.name.as_str())
        };
        if !outputs.insert(key) {
            return Err(QbitError::InvalidResponse);
        }
    }
    Ok(())
}
