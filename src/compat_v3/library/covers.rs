//! Serve local artwork companions, then the validated remote artwork cache when the process
//! supplies one. Sized variants (`poster-250.jpg`, `poster-500.jpg`, `fanart-360.jpg`, etc.) are
//! downscaled on demand under bounded memory and concurrency without upscaling.
use super::*;
use crate::root_folders::BUDGET;
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use std::{fs::File, io::Read, path::Path as DiskPath};

const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
/// Poster grids queue separately from folder probes; at most eight local reads across both mounts.
static COVER_READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
const MAX_DECODE_DIMENSION: u32 = 8192;
const MAX_DECODE_ALLOC: u64 = 64 * 1024 * 1024;
/// Bounded concurrent image decode/resize jobs across both mounts.
static RESIZERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// `h` is the first 20 lowercase hex digits of a SHA-256.
const URL_HASH_DIGITS: usize = 20;
/// `lastWrite` is a .NET tick count: at most 19 digits for any representable time.
const MAX_LAST_WRITE_DIGITS: usize = 20;
/// Target heights of resized cover variants requested by pinned Sonarr/Radarr clients
/// (`banner-35.jpg`, `banner-70.jpg`, `fanart-180.jpg`, `poster-250.jpg`, `fanart-360.jpg`,
/// `poster-500.jpg`).
const RESIZED_HEIGHTS: [&str; 6] = ["35", "70", "180", "250", "360", "500"];

/// Parse `poster-500.jpg` into `("poster.jpg", Some(500), "image/jpeg")`.
fn parse_request(filename: &str) -> Result<(String, Option<u32>, &'static str)> {
    let (stem, ext) = filename.rsplit_once('.').ok_or_else(missing)?;
    let (cover, height) = if let Some((base, size)) = stem.rsplit_once('-')
        && RESIZED_HEIGHTS.contains(&size)
    {
        let h: u32 = size.parse().map_err(|_| missing())?;
        (base, Some(h))
    } else {
        (stem, None)
    };
    let original = format!("{cover}.{ext}");
    let mime = kind(&original)?;
    Ok((original, height, mime))
}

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
        return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
    }
    let mut content = Vec::with_capacity(length as usize);
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut content)
        .map_err(|_| unavailable())?;
    if content.len() as u64 != length {
        return Err(Failure::conflict(
            "The image changed while it was read; try again",
        ));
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

enum Resized {
    Unchanged(Vec<u8>),
    Encoded(Vec<u8>),
}

fn encode_resized(bytes: Vec<u8>, target_height: u32, mime: &'static str) -> Result<Resized> {
    let format = match mime {
        "image/png" => image::ImageFormat::Png,
        "image/jpeg" => image::ImageFormat::Jpeg,
        "image/gif" => image::ImageFormat::Gif,
        _ => return Err(missing()),
    };
    let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|_| unavailable())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| unavailable())?;
    if decoded.height() <= target_height {
        // Never upscale or lossily transcode artwork that already fits within the requested height;
        // preserve original bytes, media type, and ETag consistently with unsized cover requests.
        return Ok(Resized::Unchanged(bytes));
    }
    // Sonarr/Radarr MediaCoverResizer targets the requested height while preserving aspect ratio.
    let resized = decoded.resize(
        MAX_DECODE_DIMENSION,
        target_height,
        image::imageops::FilterType::Triangle,
    );
    let img = if format == image::ImageFormat::Jpeg {
        image::DynamicImage::ImageRgb8(resized.to_rgb8())
    } else {
        resized
    };
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, format).map_err(|_| unavailable())?;
    Ok(Resized::Encoded(out.into_inner()))
}

async fn resize_bytes(bytes: Vec<u8>, target_height: u32, mime: &'static str) -> Result<Resized> {
    let permit = tokio::time::timeout(BUDGET, RESIZERS.acquire())
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    let job = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        encode_resized(bytes, target_height, mime)
    });
    tokio::time::timeout(BUDGET, job)
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?
}

pub(in crate::v3) async fn read(
    State(app): State<Application>,
    Path((raw, filename)): Path<(String, String)>,
    artwork: Option<axum::Extension<Arc<crate::artwork::Service>>>,
    headers: axum::http::HeaderMap,
    query: RawQuery,
) -> Result<Response> {
    // Pinned clients append one cache-busting parameter: `lastWrite` (file time ticks) or `h`
    // (the first 20 hex digits of the source URL's SHA-256). Neither selects anything; at most
    // one of them is accepted, and nothing else.
    let mut selectors = Selectors::new(query)?;
    let last_write = selectors.single("lastWrite")?;
    let hash = selectors.single("h")?;
    let valid = match (last_write.as_deref(), hash.as_deref()) {
        (Some(_), Some(_)) => false,
        (Some(v), None) => {
            !v.is_empty()
                && v.len() <= MAX_LAST_WRITE_DIGITS
                && v.bytes().all(|b| b.is_ascii_digit())
        }
        (None, Some(v)) => {
            v.len() == URL_HASH_DIGITS && v.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }
        (None, None) => true,
    };
    if !valid {
        return Err(invalid());
    }
    selectors.finish()?;
    let id = positive(&raw)?;
    let (original, target_height, mime) = parse_request(&filename)?;
    match (
        local(&app, id, &original, target_height, mime).await,
        artwork,
    ) {
        (Err(failure), Some(axum::Extension(service))) if failure.is(StatusCode::NOT_FOUND) => {
            remote(&app, &service, id, &original, target_height, mime, &headers).await
        }
        (result, _) => result,
    }
}

// A title without the requested local companion falls back to the same cover in another local
// format, then to its provider artwork, never another title's.
async fn remote(
    app: &Application,
    service: &crate::artwork::Service,
    id: i32,
    filename: &str,
    target_height: Option<u32>,
    mime: &'static str,
    headers: &axum::http::HeaderMap,
) -> Result<Response> {
    let cover = filename
        .rsplit_once('.')
        .and_then(|(stem, _)| crate::artwork::CoverType::parse(stem))
        .filter(|cover| *cover != crate::artwork::CoverType::Headshot)
        .ok_or_else(missing)?;
    let image = service
        .serve_title(app.domain, i64::from(id), cover)
        .await
        .map_err(Failure::native)?;
    let Some(height) = target_height else {
        return Ok(image.respond(headers));
    };
    match resize_bytes(image.bytes, height, mime).await? {
        Resized::Unchanged(bytes) => Ok(crate::artwork::Image {
            mime: image.mime,
            bytes,
            origin: image.origin,
        }
        .respond(headers)),
        Resized::Encoded(resized) => {
            let origin = match image.origin {
                crate::artwork::Origin::Local => crate::artwork::Origin::Local,
                crate::artwork::Origin::Remote { .. } => crate::artwork::Origin::Remote {
                    sha256: crate::db::sha256_hex(&resized),
                },
            };
            Ok(crate::artwork::Image {
                mime,
                bytes: resized,
                origin,
            }
            .respond(headers))
        }
    }
}

async fn local(
    app: &Application,
    id: i32,
    filename: &str,
    target_height: Option<u32>,
    mime: &'static str,
) -> Result<Response> {
    let filename = filename.to_owned();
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
    let permit = tokio::time::timeout(BUDGET, COVER_READERS.acquire())
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    let job = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read_file(&folder, &filename, mime)
    });
    let bytes = tokio::time::timeout(BUDGET, job)
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())??;
    let bytes = match target_height {
        Some(height) => match resize_bytes(bytes, height, mime).await? {
            Resized::Unchanged(bytes) | Resized::Encoded(bytes) => bytes,
        },
        None => bytes,
    };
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

/// Catalog identities are TMDb identifiers, independent of numeric library IDs.
pub(in crate::v3) async fn catalog(
    service: axum::Extension<Arc<crate::artwork::Service>>,
    path: Path<(String, String, String)>,
    query: RawQuery,
    headers: axum::http::HeaderMap,
) -> Response {
    if !matches!(path.0.0.as_str(), "collection" | "movie" | "person") {
        return StatusCode::NOT_FOUND.into_response();
    }
    crate::artwork::read(State(service.0), path, query, headers).await
}
