//! Serve existing local artwork companions only. The request never supplies
//! a directory or provider URL, and lookup cannot trigger a download.
use super::*;
use crate::root_folders::{BUDGET, OBSERVERS};
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use std::{fs::File, io::Read, path::Path as DiskPath};

const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

fn kind(filename: &str) -> Result<&'static str> {
    let (stem, ext) = filename.rsplit_once('.').ok_or_else(missing)?;
    if !matches!(
        stem,
        "poster" | "fanart" | "banner" | "logo" | "clearlogo" | "landscape"
    ) {
        return Err(missing());
    }
    match ext {
        "png" => Ok("image/png"),
        "jpg" => Ok("image/jpeg"),
        "gif" => Ok("image/gif"),
        _ => Err(missing()),
    }
}

fn read_file(folder: &str, filename: &str, mime: &str) -> Result<Vec<u8>> {
    let dir = crate::import::filesystem_directory(DiskPath::new(folder)).map_err(|_| missing())?;
    let expected = fs::statat(&dir, filename, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| missing())?;
    if FileType::from_raw_mode(expected.st_mode) != FileType::RegularFile || expected.st_nlink != 1
    {
        return Err(missing());
    }
    let file: File = fs::openat(
        &dir,
        filename,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    )
    .map_err(|_| missing())?
    .into();
    let opened = fs::fstat(&file).map_err(|_| unavailable())?;
    if (expected.st_dev, expected.st_ino) != (opened.st_dev, opened.st_ino)
        || opened.st_nlink != 1
        || FileType::from_raw_mode(opened.st_mode) != FileType::RegularFile
    {
        return Err(missing());
    }
    let length = u64::try_from(opened.st_size).map_err(|_| unavailable())?;
    if length > MAX_IMAGE_BYTES {
        return Err(Failure(StatusCode::PAYLOAD_TOO_LARGE));
    }
    let mut content = Vec::with_capacity(length as usize);
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut content)
        .map_err(|_| unavailable())?;
    if content.len() as u64 != length {
        return Err(Failure(StatusCode::CONFLICT));
    }
    let valid = match mime {
        "image/png" => {
            content.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                && content.ends_with(b"IEND\xaeB\x60\x82")
        }
        "image/jpeg" => {
            content.starts_with(&[0xff, 0xd8, 0xff]) && content.ends_with(&[0xff, 0xd9])
        }
        "image/gif" => {
            (content.starts_with(b"GIF87a") || content.starts_with(b"GIF89a"))
                && content.ends_with(&[0x3b])
        }
        _ => false,
    };
    if !valid {
        return Err(missing());
    }
    Ok(content)
}

pub(super) async fn read(
    State(app): State<Application>,
    Path((raw, filename)): Path<(String, String)>,
    query: RawQuery,
) -> Result<Response> {
    Selectors::new(query)?.finish()?;
    let id = positive(&raw)?;
    let mime = kind(&filename)?;
    if !app.db.permits_local_imports() {
        return Err(unavailable());
    }
    let c = app.db.connect().await?;
    let sql = format!(
        "SELECT m.path FROM {} m WHERE m.id=?1 AND EXISTS(SELECT 1 FROM root_folders r WHERE r.media_type=?2 AND substr(m.path,1,length(r.path)+1)=r.path||'/')",
        app.domain.table()
    );
    let folder: String = c
        .query(&sql, libsql::params![id, app.media()])
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get(0)?;
    crate::import::validate_path(&folder).map_err(|_| missing())?;
    drop(c);
    let permit = OBSERVERS.try_acquire().map_err(|_| unavailable())?;
    let job = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read_file(&folder, &filename, mime)
    });
    let bytes = tokio::time::timeout(BUDGET, job)
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())??;
    Ok((
        [
            ("content-type", mime),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "private, no-store"),
        ],
        bytes,
    )
        .into_response())
}
