//! Vuze's RPC plugin reports the job directory itself for bundles. A single-file
//! download can instead report its parent. Keep the validated downloadDir as
//! the mapping anchor and never join the job directory twice.
use super::qbittorrent::QbitError;

pub(super) fn relative_file<'a>(
    directory: &str,
    job: &str,
    file: &'a str,
    count: usize,
) -> Result<&'a str, QbitError> {
    if job.is_empty() || matches!(job, "." | "..") || job.contains(['/', '\\', ':']) {
        return Err(QbitError::InvalidResponse);
    }
    let leaf = directory
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next();
    if count > 1 || leaf == Some(job) {
        if let Some((first, rest)) = file.split_once(['/', '\\'])
            && first == job
        {
            return Ok(rest);
        }
        return Ok(file);
    }
    // A mismatched single-file name could select another job under the same root.
    if file != job {
        return Err(QbitError::InvalidResponse);
    }
    Ok(file)
}
