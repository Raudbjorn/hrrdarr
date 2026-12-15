//! Serve existing local artwork companions only. The request never supplies
//! a directory or provider URL, and lookup cannot trigger a download.
use super::{Context, Domain, Error, bad, no_query, normalized_path, positive};
use crate::db::Database;
use crate::root_folders::{BUDGET, OBSERVERS};
use axum::{
    extract::{Path, RawQuery, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use std::{fs::File, io::Read, path::Path as DiskPath};

const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

pub(crate) struct Artwork {
    pub(crate) mime: &'static str,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum Failure {
    Missing,
    Unavailable,
    Changed,
    TooLarge,
}

impl From<libsql::Error> for Failure {
    fn from(_: libsql::Error) -> Self {
        Self::Unavailable
    }
}

type Result<T> = std::result::Result<T, Failure>;
use Failure::{Changed, Missing, TooLarge, Unavailable};

fn kind(filename: &str) -> Result<&'static str> {
    let (stem, ext) = filename.rsplit_once('.').ok_or(Missing)?;
    if !matches!(
        stem,
        "poster" | "fanart" | "banner" | "logo" | "clearlogo" | "landscape"
    ) {
        return Err(Missing);
    }
    match ext {
        "png" => Ok("image/png"),
        "jpg" => Ok("image/jpeg"),
        "gif" => Ok("image/gif"),
        _ => Err(Missing),
    }
}

fn read_file(folder: &str, filename: &str, mime: &str) -> Result<Vec<u8>> {
    let dir = crate::import::filesystem_directory(DiskPath::new(folder)).map_err(|_| Missing)?;
    let expected = fs::statat(&dir, filename, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| Missing)?;
    if FileType::from_raw_mode(expected.st_mode) != FileType::RegularFile || expected.st_nlink != 1
    {
        return Err(Missing);
    }
    let file: File = fs::openat(
        &dir,
        filename,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    )
    .map_err(|_| Missing)?
    .into();
    let opened = fs::fstat(&file).map_err(|_| Unavailable)?;
    if (expected.st_dev, expected.st_ino) != (opened.st_dev, opened.st_ino)
        || opened.st_nlink != 1
        || FileType::from_raw_mode(opened.st_mode) != FileType::RegularFile
    {
        return Err(Missing);
    }
    let length = u64::try_from(opened.st_size).map_err(|_| Unavailable)?;
    if length > MAX_IMAGE_BYTES {
        return Err(TooLarge);
    }
    let mut content = Vec::with_capacity(length as usize + 1);
    (&file)
        .take(length + 1)
        .read_to_end(&mut content)
        .map_err(|_| Unavailable)?;
    if content.len() as u64 != length {
        return Err(Changed);
    }
    // Reopen the directory via the same anchored walk so a renamed title
    // or atomically replaced poster cannot publish the previous file.
    let current_dir =
        crate::import::filesystem_directory(DiskPath::new(folder)).map_err(|_| Changed)?;
    let current =
        fs::statat(&current_dir, filename, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| Changed)?;
    if current.st_nlink != 1
        || current.st_dev != opened.st_dev
        || current.st_ino != opened.st_ino
        || current.st_size != opened.st_size
        || current.st_mtime != opened.st_mtime
        || current.st_mtime_nsec != opened.st_mtime_nsec
        || current.st_ctime != opened.st_ctime
        || current.st_ctime_nsec != opened.st_ctime_nsec
    {
        return Err(Changed);
    }
    // Check the local format envelope, without claiming to decode the image.
    let valid = match mime {
        "image/png" => {
            content.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                && content.len() >= 45
                && content[16..20] != [0; 4]
                && content[20..24] != [0; 4]
                && content.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82")
        }
        "image/jpeg" => {
            content.starts_with(&[0xff, 0xd8, 0xff])
                && content.windows(2).any(|pair| pair == [0xff, 0xda])
                && content.ends_with(&[0xff, 0xd9])
        }
        "image/gif" => {
            (content.starts_with(b"GIF87a") || content.starts_with(b"GIF89a"))
                && content.len() >= 24
                && content[6..8] != [0; 2]
                && content[8..10] != [0; 2]
                && content.ends_with(&[0x3b])
        }
        _ => false,
    };
    if !valid {
        return Err(Missing);
    }
    Ok(content)
}

// A catalog entry or a remote poster URL does not authorize local reads.
// Look up a strict descendant of a configured root in the selected domain.
async fn location(db: &Database, domain: Domain, id: i64) -> Result<(String, String)> {
    let sql = format!(
        "SELECT m.path,r.path FROM {} m JOIN root_folders r ON r.media_type=?2
         WHERE m.id=?1 AND substr(m.path,1,length(r.path)+1)=r.path||'/'
         ORDER BY length(r.path) DESC LIMIT 1",
        domain.table()
    );
    let c = db.connect().await?;
    let row = c
        .query(&sql, libsql::params![id, domain.name()])
        .await?
        .next()
        .await?
        .ok_or(Missing)?;
    let folder: String = row.get(0)?;
    let root: String = row.get(1)?;
    if normalized_path(&folder).as_deref() != Some(&folder)
        || normalized_path(&root).as_deref() != Some(&root)
        || !DiskPath::new(&folder).starts_with(&root)
        || folder == root
    {
        return Err(Missing);
    }
    Ok((folder, root))
}

// Keep filename, membership and filesystem policy independent of route syntax.
pub(crate) async fn load(
    db: &Database,
    domain: Domain,
    id: i64,
    filename: String,
) -> Result<Artwork> {
    let mime = kind(&filename)?;
    if !db.permits_local_imports() {
        return Err(Unavailable);
    }
    let authority = location(db, domain, id).await?;
    let folder = authority.0.clone();
    let permit = OBSERVERS.try_acquire().map_err(|_| Unavailable)?;
    let job = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read_file(&folder, &filename, mime)
    });
    let bytes = tokio::time::timeout(BUDGET, job)
        .await
        .map_err(|_| Unavailable)?
        .map_err(|_| Unavailable)??;
    if location(db, domain, id).await? != authority {
        return Err(Changed);
    }
    Ok(Artwork { mime, bytes })
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Missing => Error(
                StatusCode::NOT_FOUND,
                "artwork_missing",
                "Artwork is not available",
            ),
            TooLarge => Error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "artwork_too_large",
                "Artwork exceeds 8 MiB",
            ),
            Changed => Error(
                StatusCode::CONFLICT,
                "artwork_changed",
                "Artwork changed during this read",
            ),
            Unavailable => Error(
                StatusCode::SERVICE_UNAVAILABLE,
                "artwork_unavailable",
                "Cannot read artwork at this time",
            ),
        }
    }
}

pub(super) async fn read(
    State(ctx): State<Context>,
    Path((raw, filename)): Path<(String, String)>,
    query: RawQuery,
) -> super::Result<Response> {
    no_query(query)?;
    let id = positive(raw.parse().map_err(|_| bad("Invalid library id"))?)?;
    let response = match load(&ctx.db, ctx.domain, id, filename).await {
        Ok(image) => (
            [
                ("content-type", image.mime),
                ("x-content-type-options", "nosniff"),
            ],
            image.bytes,
        )
            .into_response(),
        Err(failure) => Error::from(failure).into_response(),
    };
    // Re-read companions on every request, including after a previously missing image arrives.
    Ok(([("cache-control", "private, no-store")], response).into_response())
}
