//! Automatic sidecars (migration 0172). An enabled consumer writes its documents after an import or
//! a successful metadata refresh, through the same `render::plan` the explicit export previews.
//!
//! Ownership is content-addressed: a sidecar path is hrrdarr's only while its bytes hash to the
//! recorded `sha256` or to the `pending_sha256` recorded before a write that may not have finished.
//! Anything else at that path is the user's and is never replaced or removed; meeting it fails the
//! job visibly (`metadata_file_user_owned`) and leaves the file as it was.
use super::{
    render::{self, Plan},
    *,
};
use crate::artwork;
mod existing;
mod tv_images;
use ring::digest::{SHA256, digest};
use rustix::{
    fs::{self, AtFlags, Mode, OFlags, RenameFlags},
    io::Errno,
};
use std::{
    fs::File,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path as FsPath,
};

/// Transient failures retry with these delays; the fifth failure parks the job as `failed`.
const BACKOFF_SECONDS: [i64; 4] = [60, 300, 900, 3_600];
const MAX_ATTEMPTS: i64 = 5;
/// At most this many episode files are written per series pass, as `render` caps episodes.
const MAX_FILES: i64 = 10_000;
const FAILURE_LIST: i64 = 50;
/// A pass stops after this long (inside the worker's idle deadline) and the next one resumes.
const PASS_BUDGET: std::time::Duration = std::time::Duration::from_secs(20);

fn now() -> Result<i64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "metadata_clock_error"))
}
fn hex(bytes: &[u8]) -> String {
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Failures no retry fixes by itself: the job waits for a retry or the next import or refresh.
const PERMANENT: [&str; 5] = [
    "metadata_file_user_owned",
    "metadata_shared_episode_file",
    "invalid_metadata_consumer_request",
    "metadata_consumer_changed",
    "metadata_root_folder_missing",
];
fn permanent(code: &str) -> bool {
    PERMANENT.contains(&code)
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Created,
    Replaced,
    Unchanged,
    UserOwned,
}

/// The largest file hrrdarr writes: an artwork copy (the artwork cache's cap); documents are smaller.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Bytes at `leaf`, or `None` when absent. A link, a hard-linked or non-regular file, or one larger
/// than anything hrrdarr writes is not hrrdarr's: it reads as foreign (`Err(true)`).
fn existing(dir: &File, leaf: &str) -> std::result::Result<Option<Vec<u8>>, bool> {
    let file: File = match fs::openat(
        dir,
        leaf,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => fd.into(),
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(true),
        Err(_) => return Err(false),
    };
    let m = file.metadata().map_err(|_| false)?;
    if !m.is_file() || m.nlink() != 1 || m.len() > MAX_FILE_BYTES {
        return Err(true);
    }
    let mut bytes = Vec::with_capacity(m.len() as usize);
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| false)?;
    Ok(Some(bytes))
}

#[cfg(test)]
thread_local! {
    /// Test seam: runs at each named race window, standing in for an external editor.
    static RACE: std::cell::RefCell<Option<Box<dyn FnMut(&str)>>> = const { std::cell::RefCell::new(None) };
}
/// Marks a window where another process may change the folder (a no-op outside tests).
fn race(_point: &'static str) {
    #[cfg(test)]
    RACE.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook(_point)
        }
    });
}

/// A complete, synced anonymous inode holding `content`; nothing is named until it is linked.
fn stage(dir: &File, content: &[u8]) -> std::result::Result<File, &'static str> {
    let mut file: File = fs::openat(
        dir,
        ".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        // As for imported media, the umask decides who can read it.
        Mode::from_raw_mode(0o666),
    )
    .map_err(|_| "metadata_consumer_filesystem_unavailable")?
    .into();
    file.write_all(content)
        .and_then(|_| file.sync_all())
        .map_err(|_| "metadata_consumer_filesystem_unavailable")?;
    Ok(file)
}
fn link(dir: &File, staged: &File, name: &str) -> std::result::Result<(), Errno> {
    let source = format!("/proc/self/fd/{}", staged.as_raw_fd());
    fs::linkat(fs::CWD, source.as_str(), dir, name, AtFlags::SYMLINK_FOLLOW)
}

/// Writes `content` at `leaf` unless a foreign file is there. `owned` lists the hashes that mark
/// the current file as hrrdarr's.
fn apply(
    dir: &File,
    leaf: &str,
    content: &[u8],
    owned: &[String],
) -> std::result::Result<Outcome, &'static str> {
    const UNAVAILABLE: &str = "metadata_consumer_filesystem_unavailable";
    // Anything parked here was settled (`settle`) before the caller decided ownership.
    let temporary = parked("write", leaf);
    let current = match existing(dir, leaf) {
        Ok(current) => current,
        Err(true) => return Ok(Outcome::UserOwned),
        Err(false) => return Err(UNAVAILABLE),
    };
    let Some(current) = current else {
        let staged = stage(dir, content)?;
        return match link(dir, &staged, leaf) {
            Ok(()) => {
                dir.sync_all().map_err(|_| UNAVAILABLE)?;
                Ok(Outcome::Created)
            }
            // Something took the name since it was read: it is not ours.
            Err(Errno::EXIST) => Ok(Outcome::UserOwned),
            Err(_) => Err(UNAVAILABLE),
        };
    };
    if current == content {
        return Ok(Outcome::Unchanged);
    }
    if !owned.contains(&hex(&current)) {
        return Ok(Outcome::UserOwned);
    }
    // Replace by exchange, then check what was exchanged out: an edit that landed between the read
    // above and the exchange is the user's, so it is exchanged back and the new document dropped.
    let staged = stage(dir, content)?;
    link(dir, &staged, &temporary).map_err(|_| UNAVAILABLE)?;
    race("before_exchange");
    if fs::renameat_with(dir, temporary.as_str(), dir, leaf, RenameFlags::EXCHANGE).is_err() {
        let _ = fs::unlinkat(dir, temporary.as_str(), AtFlags::empty());
        return Err(UNAVAILABLE);
    }
    let previous = existing(dir, &temporary);
    if matches!(&previous, Ok(Some(bytes)) if owned.contains(&hex(bytes))) {
        fs::unlinkat(dir, temporary.as_str(), AtFlags::empty()).map_err(|_| UNAVAILABLE)?;
        dir.sync_all().map_err(|_| UNAVAILABLE)?;
        return Ok(Outcome::Replaced);
    }
    race("before_restore");
    if fs::renameat_with(dir, temporary.as_str(), dir, leaf, RenameFlags::EXCHANGE).is_err() {
        // The user's file is still intact under the temporary name; never delete it.
        eprintln!("event=metadata_sidecar_restore_failed code=filesystem_unavailable");
        return Err(UNAVAILABLE);
    }
    // The exchange back normally returns the staged document. If a second edit landed at the path
    // in between, that edit came out instead: it is kept beside the document, never deleted.
    match existing(dir, &temporary) {
        Ok(Some(bytes)) if bytes == content => {
            fs::unlinkat(dir, temporary.as_str(), AtFlags::empty()).map_err(|_| UNAVAILABLE)?;
        }
        _ => keep(dir, &temporary, leaf)?,
    }
    dir.sync_all().map_err(|_| UNAVAILABLE)?;
    Ok(Outcome::UserOwned)
}

/// The hidden name a write (`write`) or a retirement (`retire`) parks bytes under for `leaf`:
/// `.hrrdarr-<kind>.<leaf>`, which names the document it belongs to, so a folder sweep (`settle`)
/// finds it again even after the document was renamed. A name too long for that falls back to a
/// fixed hash of `leaf`, which only that document's own operations settle.
fn parked(kind: &str, leaf: &str) -> String {
    let named = format!(".hrrdarr-{kind}.{leaf}");
    if named.len() <= NAME_MAX {
        named
    } else {
        format!(".hrrdarr-{kind}-{}", &hex(leaf.as_bytes())[..16])
    }
}

/// Settles bytes an interrupted write or retirement left at `name` for `leaf`: hrrdarr's (`owned`)
/// are deleted; anything else is put back at `leaf` if it is free, or kept beside it.
fn recover(
    dir: &File,
    name: &str,
    leaf: &str,
    owned: &[String],
) -> std::result::Result<(), &'static str> {
    const UNAVAILABLE: &str = "metadata_consumer_filesystem_unavailable";
    match existing(dir, name) {
        Ok(None) => return Ok(()),
        Ok(Some(bytes)) if owned.contains(&hex(&bytes)) => {
            fs::unlinkat(dir, name, AtFlags::empty()).map_err(|_| UNAVAILABLE)?;
        }
        Err(false) => return Err(UNAVAILABLE),
        _ => match fs::renameat_with(dir, name, dir, leaf, RenameFlags::NOREPLACE) {
            Ok(()) => {}
            Err(Errno::EXIST) => keep(dir, name, leaf)?,
            Err(_) => {
                eprintln!("event=metadata_sidecar_restore_failed code=filesystem_unavailable");
                return Err(UNAVAILABLE);
            }
        },
    }
    dir.sync_all().map_err(|_| UNAVAILABLE)
}

/// Settles whatever an interrupted write or retirement left parked for `leaf`, under either name,
/// before anything about the path is judged. `owned` must be the ownership recorded before this
/// operation, so bytes put back here are never mistaken for a claim it is about to make.
/// Bytes parked for other names in the folder (a document renamed after a crash left its bytes
/// parked) are swept too: nothing recorded vouches for them here, so they go back to the name they
/// were parked from, or are kept beside it.
fn settle(
    dir: &File,
    leaf: &str,
    owned: &[String],
    siblings: &Siblings,
) -> std::result::Result<(), &'static str> {
    recover(dir, &parked("write", leaf), leaf, owned)?;
    recover(dir, &parked("retire", leaf), leaf, owned)?;
    const UNAVAILABLE: &str = "metadata_consumer_filesystem_unavailable";
    let mut names = Vec::new();
    for entry in fs::Dir::read_from(dir).map_err(|_| UNAVAILABLE)? {
        // A listing error is a failure (the pass retries); a name that is not UTF-8 is no parking
        // file of hrrdarr's and is skipped.
        if let Ok(name) = entry.map_err(|_| UNAVAILABLE)?.file_name().to_str() {
            names.push(name.to_owned());
        }
    }
    let own = [parked("write", leaf), parked("retire", leaf)];
    for name in names.iter().filter(|name| !own.contains(name)) {
        let named = ["write", "retire"]
            .iter()
            .find_map(|kind| name.strip_prefix(&format!(".hrrdarr-{kind}.")))
            .filter(|other| !other.is_empty());
        if let Some(other) = named {
            // Every sibling with a parking file was looked up (an empty list: no record, such as a
            // renamed document's old name). One that was not appeared after that lookup, so its
            // ownership is unknown: the pass retries rather than keep hrrdarr's bytes as an edit.
            let theirs = siblings.get(other).ok_or(UNAVAILABLE)?;
            recover(dir, name, other, theirs)?;
        } else if ["write", "retire"].iter().any(|kind| hashed(name, kind)) {
            // The hash form of a long name cannot be traced back to its document, so its bytes
            // are made visible instead of staying hidden: never deleted, never claimed.
            unparked(dir, name)?;
        }
    }
    Ok(())
}

/// The ownership recorded for each document in a folder that has a named parking file, by name:
/// the hashes a sweep (`settle`) judges that sibling's parked bytes by, so hrrdarr's own are
/// removed, not kept. A document without a record has an empty list.
type Siblings = std::collections::HashMap<String, Vec<String>>;

/// Parking files are rare, so the folder is listed first and only documents that have one are
/// looked up (by path, which is indexed); a folder without any costs one listing and no query.
async fn siblings(c: &Connection, permit: &Permit, folder: &str) -> Result<Siblings> {
    let (look, held) = (folder.to_owned(), permit.clone());
    let names = tokio::task::spawn_blocking(move || {
        let _permit = held;
        parked_names(&look)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|code| Error(StatusCode::SERVICE_UNAVAILABLE, code))?;
    let mut out = Siblings::new();
    for name in names {
        let path = FsPath::new(folder).join(&name);
        let Some(path) = path.to_str() else {
            continue;
        };
        let mut hashes = Vec::new();
        if let Some(r) = c
            .query(
                "SELECT sha256,pending_sha256 FROM metadata_files WHERE path=?",
                [path],
            )
            .await?
            .next()
            .await?
        {
            hashes.extend(
                [r.get::<Option<String>>(0)?, r.get::<Option<String>>(1)?]
                    .into_iter()
                    .flatten(),
            );
        }
        out.insert(name, hashes);
    }
    Ok(out)
}

/// The documents in `folder` with bytes under a named parking file (blocking). A folder that is
/// gone has none; any other listing failure is an error, so the pass retries rather than judging a
/// sibling's parked bytes without its recorded hashes. A name that is not UTF-8 is skipped.
fn parked_names(folder: &str) -> std::result::Result<Vec<String>, &'static str> {
    const UNAVAILABLE: &str = "metadata_consumer_filesystem_unavailable";
    let dir = match import::filesystem_directory(FsPath::new(folder)) {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err(UNAVAILABLE),
    };
    let mut names = Vec::new();
    for entry in fs::Dir::read_from(&dir).map_err(|_| UNAVAILABLE)? {
        let entry = entry.map_err(|_| UNAVAILABLE)?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if let Some(leaf) = ["write", "retire"].iter().find_map(|kind| {
            name.strip_prefix(&format!(".hrrdarr-{kind}."))
                .filter(|leaf| !leaf.is_empty())
        }) {
            names.push(leaf.to_owned());
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

/// Whether `name` is the hash form of a parking name (`.hrrdarr-<kind>-<16 hex>`).
fn hashed(name: &str, kind: &str) -> bool {
    name.strip_prefix(&format!(".hrrdarr-{kind}-"))
        .is_some_and(|hash| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Moves a parking file whose document is unknown to a visible `hrrdarr-kept-<id>` beside it.
fn unparked(dir: &File, name: &str) -> std::result::Result<(), &'static str> {
    let kept = format!("hrrdarr-kept-{}", uuid::Uuid::new_v4().simple());
    let moved = fs::renameat_with(dir, name, dir, kept.as_str(), RenameFlags::NOREPLACE);
    eprintln!(
        "event=metadata_sidecar_edit_kept file={} ok={}",
        if moved.is_ok() { kept.as_str() } else { name },
        moved.is_ok()
    );
    moved.map_err(|_| "metadata_consumer_filesystem_unavailable")?;
    dir.sync_all()
        .map_err(|_| "metadata_consumer_filesystem_unavailable")
}

/// The longest file name the kept copy may have (Linux `NAME_MAX`).
const NAME_MAX: usize = 255;

/// Moves user bytes that hrrdarr displaced and cannot put back (another edit holds the path) to a
/// visible name beside the document, `<leaf>.hrrdarr-kept-<id>`, so nothing the user saved is lost.
/// A long `leaf` is shortened (on a character boundary) so the name stays within `NAME_MAX`. If the
/// move fails, the bytes stay parked and the next pass tries again.
fn keep(dir: &File, temporary: &str, leaf: &str) -> std::result::Result<(), &'static str> {
    let suffix = format!(".hrrdarr-kept-{}", uuid::Uuid::new_v4().simple());
    let end = (0..=leaf.len().min(NAME_MAX - suffix.len()))
        .rev()
        .find(|&i| leaf.is_char_boundary(i))
        .unwrap_or(0);
    let kept = format!("{}{suffix}", &leaf[..end]);
    let moved = fs::renameat_with(dir, temporary, dir, kept.as_str(), RenameFlags::NOREPLACE);
    // Either way the bytes survive: under the kept name, or still under the temporary one.
    eprintln!(
        "event=metadata_sidecar_edit_kept file={} ok={}",
        if moved.is_ok() {
            kept.as_str()
        } else {
            temporary
        },
        moved.is_ok()
    );
    moved.map_err(|_| "metadata_consumer_filesystem_unavailable")
}

/// The library folder's root folder, which `render::plan` requires as the folder's parent.
/// One step of a pass: a rendered document, one artwork copy, or the removal of artwork the
/// provider no longer has.
enum Target {
    TvImage(tv_images::TvImage),
    Document(ConsumerTarget),
    /// Provider artwork `cover` written as `<stem>.<extension>` in `folder`. `users` are the other
    /// enabled writers that give `stem` too, each with the cover it gives it (possibly another):
    /// their copies stay theirs.
    Artwork {
        folder: String,
        owner: artwork::ArtworkOwner,
        cover: artwork::CoverType,
        stem: String,
        users: Vec<(&'static str, artwork::CoverType)>,
    },
    /// Retires recorded artwork in `folder` whose stem is not in `keep`.
    Prune {
        folder: String,
        keep: Vec<String>,
    },
}

impl Target {
    /// The episode an episode document describes; `None` for every other target.
    fn episode(&self) -> Option<i64> {
        match self {
            Target::Document(target) => target.episode_id,
            Target::TvImage(image) => image.episode,
            _ => None,
        }
    }
}

/// Image extensions hrrdarr writes artwork with, by the cached copy's media type.
const IMAGE_EXTENSIONS: [(&str, &str); 4] = [
    ("image/jpeg", "jpg"),
    ("image/png", "png"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
];

/// Upstream artwork names: Kodi writes every title cover as `<cover type>.<ext>`; WDTV writes the
/// poster (or the first cover) as `folder.<ext>`; Roksbox writes it as `<folder name>.<ext>`.
/// The image names (without extension) `consumer` gives a title's `covers` in `folder`: Kodi one per
/// cover type, WDTV the poster as `folder`, Roksbox the poster after the title folder. A folder name
/// that cannot name a file gives Roksbox no image; its documents are still written.
fn stems(
    consumer: Consumer,
    covers: &[artwork::CoverType],
    folder: &str,
) -> Vec<(artwork::CoverType, String)> {
    use Consumer::*;
    let poster = covers
        .iter()
        .copied()
        .find(|c| c.as_str() == "poster")
        .or_else(|| covers.first().copied());
    match consumer {
        KodiTv | KodiMovie => covers.iter().map(|c| (*c, c.as_str().to_owned())).collect(),
        WdtvTv | WdtvMovie => poster
            .map(|c| (c, "folder".to_owned()))
            .into_iter()
            .collect(),
        RoksboxTv | RoksboxMovie => poster
            .and_then(|c| {
                let name = FsPath::new(folder).file_name()?.to_str()?;
                (!name.starts_with('.') && name.len() <= 240).then(|| (c, name.to_owned()))
            })
            .into_iter()
            .collect(),
        Plex | MediaBrowser => vec![],
    }
}

/// Season posters and episode stills have no recorded source and are not written.
async fn artwork_targets(
    c: &Connection,
    consumer: Consumer,
    owner: i64,
    folder: &str,
) -> Result<Vec<Target>> {
    use Consumer::*;
    if matches!(consumer, Plex | MediaBrowser) {
        return Ok(vec![]);
    }
    let (domain, sql) = if consumer.media() == "tv" {
        (
            artwork::ArtworkDomain::Series,
            "SELECT tvdb_id FROM series WHERE id=?",
        )
    } else {
        (
            artwork::ArtworkDomain::Movie,
            "SELECT d.tmdb_id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=?",
        )
    };
    let provider = match c.query(sql, [owner]).await?.next().await? {
        Some(r) => r.get::<Option<i64>>(0)?,
        None => None,
    };
    let Some(owner_key) = provider.and_then(|id| artwork::ArtworkOwner::new(domain, id)) else {
        return Ok(vec![Target::Prune {
            folder: folder.to_owned(),
            keep: vec![],
        }]);
    };
    let mut rows = c
        .query(
            "SELECT cover_type FROM artwork_sources WHERE domain=? AND owner_id=? ORDER BY cover_type",
            params![domain.as_str(), owner_key.id()],
        )
        .await?;
    let mut covers = Vec::new();
    while let Some(r) = rows.next().await? {
        if let Some(cover) = artwork::CoverType::parse(&r.get::<String>(0)?)
            && cover.allowed_for(domain)
        {
            covers.push(cover);
        }
    }
    let named = stems(consumer, &covers, folder);
    // A name another enabled writer with images on gives this title's images is kept too (a title
    // folder named `poster` gives Roksbox Kodi's poster name), so this writer's prune never retires
    // a file that writer still needs.
    let mut keep: Vec<String> = named.iter().map(|(_, stem)| stem.clone()).collect();
    let mut others = Vec::new();
    for other in consumer.catalog() {
        if other.name() == consumer.name() {
            continue;
        }
        let setting = other.setting(c).await?;
        let images = setting.options.on(super::Opt::SeriesImages)
            || setting.options.on(super::Opt::MovieImages);
        if setting.enabled && images {
            let given = stems(other, &covers, folder);
            keep.extend(given.iter().map(|(_, s)| s.clone()));
            others.push((other.name(), given));
        }
    }
    let mut out: Vec<Target> = named
        .into_iter()
        .map(|(cover, stem)| Target::Artwork {
            folder: folder.to_owned(),
            owner: owner_key,
            cover,
            users: others
                .iter()
                .filter_map(|(name, given)| {
                    given
                        .iter()
                        .find(|(_, s)| *s == stem)
                        .map(|(c, _)| (*name, *c))
                })
                .collect(),
            stem,
        })
        .collect();
    out.push(Target::Prune {
        folder: folder.to_owned(),
        keep,
    });
    Ok(out)
}

async fn targets(c: &Connection, consumer: Consumer, owner: i64, art: bool) -> Result<Vec<Target>> {
    let media = consumer.media();
    let sql = if media == "tv" {
        "SELECT path, EXISTS(SELECT 1 FROM episode_files WHERE series_id=?1) FROM series WHERE id=?1"
    } else {
        "SELECT path, EXISTS(SELECT 1 FROM movie_files WHERE movie_id=?1) FROM movies WHERE id=?1"
    };
    let Some(row) = c.query(sql, [owner]).await?.next().await? else {
        return Ok(vec![]);
    };
    let path: String = row.get(0)?;
    let parent = FsPath::new(&path)
        .parent()
        .and_then(|p| p.to_str())
        .ok_or_else(invalid)?
        .to_owned();
    let root: i64 = c
        .query(
            "SELECT id FROM root_folders WHERE media_type=? AND path=?",
            params![media, parent.as_str()],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::CONFLICT, "metadata_root_folder_missing"))?
        .get(0)?;
    // Only a missing child under an accessible root is normal before the first import.
    if row.get::<i64>(1)? == 0 {
        import::validate_path(&path).map_err(|_| invalid())?;
        let leaf = FsPath::new(&path)
            .file_name()
            .ok_or_else(invalid)?
            .to_owned();
        let absent = tokio::task::spawn_blocking(move || {
            import::filesystem_directory(FsPath::new(&parent)).is_ok_and(|dir| {
                matches!(
                    fs::statat(&dir, leaf, AtFlags::SYMLINK_NOFOLLOW),
                    Err(Errno::NOENT)
                )
            })
        })
        .await
        .map_err(|_| unavailable())?;
        if absent {
            return Ok(vec![]);
        }
    }
    let setting = consumer.setting(c).await?;
    let (revision, options) = (setting.revision, setting.options);
    let on = |option| options.on(option);
    let target = |episode_id: Option<i64>, use_movie_filename: Option<bool>| {
        Target::Document(ConsumerTarget {
            episode_id,
            use_movie_filename,
            library_id: owner,
            root_folder_id: root,
            revision,
        })
    };
    use super::Opt::*;
    use Consumer::*;
    let mut out = Vec::new();
    // Each document only when the writer's options ask for it (Sonarr's and Radarr's settings).
    let title = match consumer {
        Plex => on(PlexMatchFile),
        KodiTv => on(SeriesMetadata) || on(SeriesUrl),
        MediaBrowser | WdtvMovie | RoksboxMovie => on(MovieMetadata),
        _ => false,
    };
    if title {
        out.push(target(None, None));
    }
    // Radarr's Kodi writer names the movie document after the file unless `movie_nfo` is on. An
    // explicit export's default `movie.nfo` that hrrdarr recorded is kept current as well.
    if matches!(consumer, KodiMovie) && (on(MovieMetadata) || on(MovieUrl)) {
        out.push(target(None, Some(!on(MovieNfo))));
        let adopted = FsPath::new(&path).join("movie.nfo");
        if c.query(
            // Standalone only: a media file named `movie.mkv` has a file-bound companion at this path.
            "SELECT 1 FROM metadata_files WHERE path=? AND media_type='movies' AND implementation='kodi' AND owner_id=?
             AND retired=0 AND media_path IS NULL",
            params![adopted.to_str().ok_or_else(invalid)?, owner],
        )
        .await?
        .next()
        .await?
        .is_some()
            && !on(MovieNfo)
        {
            out.push(target(None, Some(false)));
        }
    }
    // Artwork comes before the episode documents: everything ahead of them keeps its position when
    // an episode file is deleted, and an episode document resumes by its episode (`pass`).
    // A folder that is also another title's or a root folder is refused by the documents above
    // (`render::sole_owner`); its artwork is neither written nor pruned.
    if art && (on(SeriesImages) || on(MovieImages)) && render::sole_owner(c, &path).await? {
        import::validate_path(&path).map_err(|_| invalid())?;
        out.extend(artwork_targets(c, consumer, owner, &path).await?);
    }
    let tv_images = art
        && matches!(consumer, KodiTv | WdtvTv | RoksboxTv)
        && render::sole_owner(c, &path).await?;
    if tv_images && on(SeasonImages) {
        tv_images::seasons(c, consumer, owner, &path, &mut out).await?;
    }
    let stills = tv_images && on(EpisodeImages);
    if matches!(consumer, KodiTv | WdtvTv | RoksboxTv) && (on(EpisodeMetadata) || stills) {
        let mut rows = c
            .query(
                &format!("SELECT e.id,e.season,f.path,s.url IS NOT NULL FROM episode_files f
                 JOIN episodes e ON e.id=(SELECT id FROM episodes WHERE episode_file_id=f.id AND series_id=f.series_id ORDER BY season,number,id LIMIT 1)
                 LEFT JOIN episode_stills s ON s.episode_id=e.id WHERE f.series_id=? AND {} ORDER BY f.id LIMIT ?",crate::media_files::active_file_sql("tv")),
                params![owner, MAX_FILES],
            )
            .await?;
        while let Some(r) = rows.next().await? {
            let id = r.get(0)?;
            if on(EpisodeMetadata) {
                out.push(target(Some(id), None));
            }
            if stills && r.get::<i64>(3)? == 1 {
                out.push(tv_images::still(consumer, &path, id, r.get(1)?, r.get(2)?)?);
            }
        }
    }
    Ok(out)
}

/// Writes one artwork copy. `Ok(false)` when the provider has no such image (nothing to write).
async fn write_artwork(
    db: &Arc<Database>,
    permit: &Permit,
    service: &artwork::Service,
    consumer: Consumer,
    owner: i64,
    (folder, key, cover, stem, users): (
        String,
        artwork::ArtworkOwner,
        artwork::CoverType,
        String,
        Vec<(&'static str, artwork::CoverType)>,
    ),
) -> Result<bool> {
    // Bounded below the worker step's idle deadline, which each target renews (`pass`): a stalled
    // provider defers this copy (or answers a cached one) instead of dropping the pass before its
    // cursor is saved.
    let deadline = tokio::time::Instant::now() + ARTWORK_FETCH_LIMIT;
    let image = match service.remote_by(key, cover, Some(deadline)).await {
        Ok(image) => image,
        Err(artwork::Failure::Missing) => return Ok(false),
        Err(_) => {
            return Err(Error(
                StatusCode::SERVICE_UNAVAILABLE,
                "metadata_artwork_unavailable",
            ));
        }
    };
    let Some((_, extension)) = IMAGE_EXTENSIONS.iter().find(|(m, _)| *m == image.mime) else {
        return Ok(false);
    };
    let leaf = format!("{stem}.{extension}");
    // Writers that give this name to the same cover write the same bytes, so neither keeps the copy
    // from the other; only a writer giving the name to another cover is spared from retirement.
    let names: Vec<&'static str> = users
        .iter()
        .filter(|(_, given)| *given != cover)
        .map(|(name, _)| *name)
        .collect();
    // A writer that gives this name to another cover writes it with that cover's extension, which
    // may be one this writer just left (Kodi's fanart turns GIF while a title folder named `fanart`
    // gives Roksbox the poster's PNG). Such a copy changes hands instead of being retired, whichever
    // writer runs first. Only a writer still writing this very file keeps it from this one; one whose
    // extension cannot be learnt now keeps it too, and the job is deferred after the write so the
    // copy is reconciled on the retry rather than taking one another writer needs.
    let mut handover = Vec::new();
    let mut spared = Vec::new();
    let mut unknown = false;
    for (user, given) in users.iter().filter(|(_, given)| *given != cover) {
        match service.remote_by(key, *given, Some(deadline)).await {
            Ok(image) => {
                if let Some((_, e)) = IMAGE_EXTENSIONS.iter().find(|(m, _)| *m == image.mime) {
                    let name = format!("{stem}.{e}");
                    if name == leaf {
                        spared.push(*user);
                    }
                    handover.push((name, *user));
                }
            }
            Err(artwork::Failure::Missing) => {}
            Err(_) => {
                unknown = true;
                spared.push(*user);
            }
        }
    }
    let path = FsPath::new(&folder).join(&leaf);
    let path = path.to_str().ok_or_else(invalid)?.to_owned();
    import::validate_path(&path).map_err(|_| invalid())?;
    let c = db.connect().await?;
    // Never write over a tracked media file.
    if c.query("SELECT 1 FROM episode_files WHERE path=?1 UNION ALL SELECT 1 FROM movie_files WHERE path=?1 LIMIT 1", [path.clone()])
        .await?
        .next()
        .await?
        .is_some()
    {
        return Err(Error(StatusCode::CONFLICT, "metadata_consumer_changed"));
    }
    // Checked again after the provider answered: the folder may have become another title's or a
    // root folder meanwhile (`targets`).
    if !render::sole_owner(&c, &folder).await? {
        return Err(Error(StatusCode::CONFLICT, "metadata_consumer_changed"));
    }
    drop(c);
    let written = write_file(
        db,
        permit,
        consumer,
        owner,
        Output {
            folder: folder.clone(),
            leaf: leaf.clone(),
            media_leaf: None,
            media_path: None,
            content: image.bytes,
            takeover: Some(spared),
        },
    )
    .await;
    if unknown {
        // A writer kept from this copy only because its cover could not be learnt may turn out not
        // to write it at all: its refusal is not a fixed failure until that cover is known.
        return match written {
            Ok(()) | Err(Error(_, "metadata_file_user_owned")) => {
                Err(Error(StatusCode::SERVICE_UNAVAILABLE, ARTWORK_UNAVAILABLE))
            }
            Err(e) => Err(e),
        };
    }
    written?;
    // The same name with another extension (the provider changed format) is now stale, including a
    // copy another writer recorded, unless that writer still gives the name: it may hold another
    // cover there (Roksbox names the poster after a title folder named `fanart`).
    retire_artwork(
        db,
        consumer,
        owner,
        &folder,
        (Writers::AllBut(&names), &handover),
        |name| name != leaf && stem_of(name) == Some(stem.as_str()),
    )
    .await?;
    Ok(true)
}

/// `name` without an image extension hrrdarr writes, or `None` for any other file.
fn stem_of(name: &str) -> Option<&str> {
    let (stem, extension) = name.rsplit_once('.')?;
    IMAGE_EXTENSIONS
        .iter()
        .any(|(_, e)| *e == extension)
        .then_some(stem)
}

/// Marks recorded artwork of this consumer and owner, directly in `folder`, for removal when
/// `stale(file name)` holds. The worker removes each only while it is still hrrdarr's. A stale file
/// named in `handover` goes to the writer named with it instead, which writes that very name.
async fn retire_artwork(
    db: &Database,
    consumer: Consumer,
    owner: i64,
    folder: &str,
    (writers, handover): (Writers<'_>, &[(String, &'static str)]),
    stale: impl Fn(&str) -> bool,
) -> Result<()> {
    let (others, spared) = match writers {
        Writers::This => (false, "[]".to_owned()),
        Writers::AllBut(spared) => (true, serde_json::to_string(spared).map_err(|_| invalid())?),
    };
    let c = db.connect().await?;
    let mut rows = c
        .query(
            "SELECT path FROM metadata_files WHERE media_type=?1 AND owner_id=?3 AND media_path IS NULL AND retired=0
             AND (implementation=?2 OR (?4 AND implementation NOT IN (SELECT value FROM json_each(?5))))",
            params![consumer.media(), consumer.name(), owner, others, spared],
        )
        .await?;
    let mut paths = Vec::new();
    while let Some(r) = rows.next().await? {
        let path: String = r.get(0)?;
        let file = FsPath::new(&path);
        if file.parent() == Some(FsPath::new(folder))
            && let Some(name) = file.file_name().and_then(|n| n.to_str())
            && stem_of(name).is_some()
            && stale(name)
        {
            let heir = handover.iter().find(|(n, _)| n == name).map(|(_, w)| *w);
            paths.push((path, heir));
        }
    }
    drop(rows);
    for (path, heir) in paths {
        // A handed-over copy keeps its record and bytes; only its writer changes.
        match heir {
            Some(heir) => {
                c.execute(
                    "UPDATE metadata_files SET implementation=? WHERE path=? AND retired=0",
                    params![heir, path],
                )
                .await?
            }
            None => {
                c.execute(
                    "UPDATE metadata_files SET retired=1 WHERE path=? AND retired=0",
                    [path],
                )
                .await?
            }
        };
    }
    Ok(())
}

/// Whose artwork records [`retire_artwork`] considers.
#[derive(Clone, Copy)]
enum Writers<'a> {
    /// Only the retiring writer's: a name it no longer gives may be another writer's still.
    This,
    /// Every writer of the title but these, which still give the name themselves.
    AllBut(&'a [&'static str]),
}

/// The first failure a pass met, and whether a retry may clear it by itself.
struct Failure {
    code: &'static str,
    path: Option<String>,
}

/// The media file a document describes, for a file-bound document.
pub(super) fn media_path_of(plan: &Plan) -> Option<String> {
    let leaf = plan.media_leaf.as_deref()?;
    FsPath::new(&plan.folder)
        .join(leaf)
        .to_str()
        .map(str::to_owned)
}

/// What stands at a sidecar path before a write.
enum Disk {
    Empty,
    /// A regular file, by content hash.
    File(String),
    /// Something hrrdarr never writes (a symbolic link, a hard-linked or oversized file).
    Foreign,
}

/// The library permit a pass holds. Every blocking filesystem step keeps a clone, so a pass that is
/// cancelled (the worker's deadline) cannot release the library while one of its writes still runs.
type Permit = Arc<import::ResumeGuard>;

async fn write(
    db: &Arc<Database>,
    permit: &Permit,
    consumer: Consumer,
    owner: i64,
    plan: Plan,
) -> Result<()> {
    if existing::recognize(db, permit, consumer, owner, &plan).await? {
        return Ok(());
    }
    let media_path = media_path_of(&plan);
    let file = Output {
        folder: plan.folder,
        leaf: plan.leaf,
        media_leaf: plan.media_leaf,
        media_path,
        content: plan.content.into_bytes(),
        takeover: None,
    };
    write_file(db, permit, consumer, owner, file).await
}

/// One file to write in `folder`; `media_leaf` names the media file it describes, if any.
struct Output {
    folder: String,
    leaf: String,
    media_leaf: Option<String>,
    media_path: Option<String>,
    content: Vec<u8>,
    /// For an artwork copy, the other writers that still give its name to another cover (see
    /// `write_file`): any other writer of the title, or a retired record of any writer, hands the
    /// path over. Documents (`None`) stay with the writer that
    /// recorded them.
    takeover: Option<Vec<&'static str>>,
}

async fn write_file(
    db: &Arc<Database>,
    permit: &Permit,
    consumer: Consumer,
    owner: i64,
    file: Output,
) -> Result<()> {
    let Output {
        folder,
        leaf,
        media_leaf: media,
        media_path,
        content,
        takeover,
    } = file;
    let shared = takeover.is_some();
    let spared = serde_json::to_string(&takeover.unwrap_or_default()).map_err(|_| invalid())?;
    let path = FsPath::new(&folder).join(&leaf);
    let path = path.to_str().ok_or_else(invalid)?.to_owned();
    let hash = hex(&content);
    let c = db.connect().await?;
    let mut owned = Vec::new();
    let mut interrupted = None;
    // An image another writer of this title recorded is hrrdarr's too (a title folder named
    // `poster` gives Roksbox Kodi's poster name): once that writer no longer gives the name, this
    // writer takes it over with its record instead of calling the file the user's, as it does a
    // record its writer retired. While both give it to different covers, the recording writer keeps
    // it, and differing bytes stay a visible conflict, as for documents: WDTV and Roksbox share the `.xml` path with different
    // formats, and documents are never handed over.
    if let Some(r) = c
        .query(
            "SELECT sha256,pending_sha256 FROM metadata_files WHERE path=?1 AND media_type=?2 AND owner_id=?4
             AND (implementation=?3 OR (?5 AND (retired=1 OR implementation NOT IN (SELECT value FROM json_each(?6)))))",
            params![path.clone(), consumer.media(), consumer.name(), owner, shared, spared.clone()],
        )
        .await?
        .next()
        .await?
    {
        owned.extend(r.get::<Option<String>>(0)?);
        interrupted = r.get::<Option<String>>(1)?;
        owned.extend(interrupted.clone());
    }
    // What is on disk decides ownership, so it is read once, under the permit, before anything is
    // claimed. A folder or file that cannot be read now is a transient failure: nothing is claimed
    // or promoted until the disk can say whose the file is.
    let (look, name, held) = (folder.clone(), leaf.clone(), permit.clone());
    let recorded = owned.clone();
    let neighbours = siblings(&c, permit, &folder).await?;
    let disk = tokio::task::spawn_blocking(move || {
        let _permit = held;
        let dir = import::filesystem_directory(FsPath::new(&look)).map_err(|_| ())?;
        // Bytes a crash left parked go back (or away) first, judged by the recorded ownership.
        settle(&dir, &name, &recorded, &neighbours).map_err(|_| ())?;
        match existing(&dir, &name) {
            Ok(None) => Ok(Disk::Empty),
            Ok(Some(bytes)) => Ok(Disk::File(hex(&bytes))),
            Err(true) => Ok(Disk::Foreign),
            Err(false) => Err(()),
        }
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|()| unavailable())?;
    // An earlier write was interrupted after its bytes landed: settle its pending hash before a new
    // one replaces it, so a second interruption cannot orphan that write.
    if let (Some(pending), Disk::File(current)) = (&interrupted, &disk)
        && current == pending
    {
        c.execute(
            "UPDATE metadata_files SET sha256=pending_sha256,pending_sha256=NULL WHERE path=? AND pending_sha256=?",
            params![path.clone(), pending.clone()],
        )
        .await?;
    }
    // A pending hash is a claim of ownership: only an empty path or bytes hrrdarr recorded are
    // claimed. Anything else is the user's, including a recorded file the user edited, even one
    // that now matches the render. Its record goes, and it is compared without a claim (left if
    // identical, refused otherwise), so neither this pass nor a later recovery can adopt it.
    let claim = match &disk {
        Disk::Empty => true,
        Disk::File(current) => owned.contains(current),
        Disk::Foreign => false,
    };
    if !claim {
        owned.clear();
        c.execute(
            "DELETE FROM metadata_files WHERE path=? AND media_type=? AND implementation=? AND owner_id=?",
            params![path.clone(), consumer.media(), consumer.name(), owner],
        )
        .await?;
    }
    let at = now()?;
    // Recorded before the write, so a write interrupted after it landed still reads as ours.
    if claim {
        // An empty path holds nothing anyone owns: a record left there by another writer (WDTV and
        // Roksbox share the `.xml` path) or owner is stale and must not block this claim.
        if matches!(disk, Disk::Empty) {
            c.execute(
                "DELETE FROM metadata_files WHERE path=?1 AND NOT (media_type=?2 AND implementation=?3 AND owner_id=?4)",
                params![path.clone(), consumer.media(), consumer.name(), owner],
            )
            .await?;
        }
        let claimed = c.execute(
        "INSERT INTO metadata_files(path,media_type,implementation,owner_id,sha256,pending_sha256,media_path,written_at)
         VALUES(?1,?2,?3,?4,NULL,?5,?6,?7)
         ON CONFLICT(path) DO UPDATE SET implementation=excluded.implementation,pending_sha256=excluded.pending_sha256,
           media_path=excluded.media_path,retired=0,written_at=excluded.written_at
         WHERE metadata_files.media_type=excluded.media_type AND metadata_files.owner_id=excluded.owner_id
           AND (metadata_files.implementation=excluded.implementation
             OR (?8 AND (metadata_files.retired=1 OR metadata_files.implementation NOT IN (SELECT value FROM json_each(?9)))))",
        params![path.clone(), consumer.media(), consumer.name(), owner, hash.clone(), media_path.clone(), at, shared, spared],
    )
    .await?;
        // Never publish without the claim on record: settlement would leave the file unowned.
        if claimed != 1 {
            return Err(Error(StatusCode::CONFLICT, "metadata_consumer_changed"));
        }
    }
    drop(c);
    let held = permit.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let _permit = held;
        let dir = import::filesystem_directory(FsPath::new(&folder))
            .map_err(|_| "metadata_consumer_filesystem_unavailable")?;
        // A document about a media file is only written next to that file.
        if let Some(media) = media {
            let present = fs::statat(&dir, media.as_str(), AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|s| fs::FileType::from_raw_mode(s.st_mode) == fs::FileType::RegularFile);
            if !present {
                return Ok(None);
            }
        }
        apply(&dir, &leaf, &content, &owned).map(Some)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|code| Error(StatusCode::SERVICE_UNAVAILABLE, code))?;
    let c = db.connect().await?;
    match outcome {
        // An identical file that is not hrrdarr's stays the user's: only an explicit export adopts
        // one (`adopt`), so an automatic pass never takes over a file it did not write.
        Some(Outcome::Unchanged) if !claim => Ok(()),
        Some(Outcome::Created | Outcome::Replaced | Outcome::Unchanged) if claim => {
            c.execute(
                "UPDATE metadata_files SET sha256=?2,pending_sha256=NULL,written_at=?3 WHERE path=?1 AND pending_sha256=?2",
                params![path, hash, at],
            )
            .await?;
            Ok(())
        }
        // Unclaimed: the file that stood there left before the write, so this one is hrrdarr's.
        Some(Outcome::Created | Outcome::Replaced | Outcome::Unchanged) => {
            c.execute(
                "INSERT INTO metadata_files(path,media_type,implementation,owner_id,sha256,pending_sha256,media_path,written_at)
                 VALUES(?1,?2,?3,?4,?5,NULL,?6,?7)
                 ON CONFLICT(path) DO UPDATE SET media_type=excluded.media_type,implementation=excluded.implementation,
                   owner_id=excluded.owner_id,sha256=excluded.sha256,pending_sha256=NULL,media_path=excluded.media_path,
                   retired=0,written_at=excluded.written_at",
                params![path, consumer.media(), consumer.name(), owner, hash, media_path, at],
            )
            .await?;
            Ok(())
        }
        // The media file is gone (a rescan will settle it); leave the record as it was.
        None => {
            c.execute(
                "UPDATE metadata_files SET pending_sha256=NULL WHERE path=? AND sha256 IS NOT NULL",
                [path.clone()],
            )
            .await?;
            c.execute(
                "DELETE FROM metadata_files WHERE path=? AND sha256 IS NULL",
                [path],
            )
            .await?;
            Ok(())
        }
        Some(Outcome::UserOwned) => {
            c.execute(
                "DELETE FROM metadata_files WHERE path=? AND media_type=? AND implementation=? AND owner_id=?",
                params![path, consumer.media(), consumer.name(), owner],
            )
            .await?;
            Err(Error(StatusCode::CONFLICT, "metadata_file_user_owned"))
        }
    }
}
fn unavailable() -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "metadata_consumer_filesystem_unavailable",
    )
}

async fn media_path(db: &Database, episode: Option<i64>) -> Result<Option<String>> {
    let Some(episode) = episode else {
        return Ok(None);
    };
    let c = db.connect().await?;
    let mut rows = c
        .query(
            "SELECT f.path FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id WHERE e.id=?",
            [episode],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(r) => Some(r.get(0)?),
        None => None,
    })
}

enum Pass {
    /// Every target was handled. `deferred`: an artwork copy could not be fetched, so the job
    /// retries later even though everything else is current.
    Done {
        first: Option<Failure>,
        deferred: bool,
    },
    /// The budget ran out before target `target` of catalog entry `consumer`.
    Partial {
        consumer: usize,
        target: usize,
        /// The episode of the document at `target`, which locates it again if the list shifted.
        episode: Option<i64>,
        failure: Option<Failure>,
        deferred: bool,
    },
}

/// An artwork copy could not be fetched (provider or cache unavailable): retried with backoff.
const ARTWORK_UNAVAILABLE: &str = "metadata_artwork_unavailable";
/// Longest wait on other requests and the provider for one artwork image: below the worker step's
/// 45 s idle deadline, so a copy cannot outlast it.
const ARTWORK_FETCH_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// One pass over every enabled consumer's documents for one owner, from `start`. Later documents
/// are still written after a failure; the first failure is reported. At least one document is
/// handled before the budget is checked, so every pass makes progress.
async fn pass(
    db: &Arc<Database>,
    permit: &Permit,
    (media, owner): (&str, i64),
    start: (usize, usize, Option<i64>),
    deadline: std::time::Instant,
    service: Option<&artwork::Service>,
) -> Result<Pass> {
    let domain = if media == "tv" {
        Consumer::Plex
    } else {
        Consumer::MediaBrowser
    };
    let mut first: Option<Failure> = None;
    let mut deferred = false;
    let mut handled = 0usize;
    for (index, consumer) in domain.catalog().into_iter().enumerate().skip(start.0) {
        let c = db.connect().await?;
        if !consumer.setting(&c).await?.enabled {
            continue;
        }
        let targets = match targets(&c, consumer, owner, service.is_some()).await {
            Ok(targets) => targets,
            Err(Error(_, code)) if permanent(code) || code == "metadata_consumer_not_found" => {
                first.get_or_insert(Failure { code, path: None });
                continue;
            }
            Err(e) => return Err(e),
        };
        drop(c);
        // An episode document resumes by identity: an episode file deleted meanwhile shifts the list.
        // If that episode's document is gone too, the episode documents start over (rewriting an
        // unchanged one costs a read), so none is skipped.
        let skip = match (index == start.0, start.2) {
            (false, _) => 0,
            (true, None) => start.1,
            (true, Some(episode)) => targets
                .iter()
                .position(|t| {
                    t.episode() == Some(episode)
                        && (start.1 == 0) == matches!(t, Target::TvImage(_))
                })
                .or_else(|| targets.iter().position(|t| t.episode().is_some()))
                .unwrap_or(targets.len()),
        };
        for (position, target) in targets.into_iter().enumerate().skip(skip) {
            if handled > 0 && std::time::Instant::now() >= deadline {
                return Ok(Pass::Partial {
                    consumer: index,
                    // Zero with an episode ID identifies its still. A document can
                    // be the first target when another writer used the budget.
                    target: match &target {
                        Target::TvImage(t) if t.episode.is_some() => 0,
                        Target::Document(d) if d.episode_id.is_some() => position.max(1),
                        _ => position,
                    },
                    episode: target.episode(),
                    failure: first,
                    deferred,
                });
            }
            handled += 1;
            // Each target renews the worker step's idle deadline; one target stays within it.
            let _ = import::WORKER_HASH.try_with(|progress| progress.send_replace(()));
            let result = match (target, service) {
                (Target::TvImage(image), Some(service)) => {
                    match tv_images::write(db, permit, service, consumer, owner, image).await {
                        Err(Error(_, ARTWORK_UNAVAILABLE)) => {
                            deferred = true;
                            Ok(())
                        }
                        result => result.map_err(|e| (e, None)),
                    }
                }
                (Target::Document(target), _) => {
                    let episode = target.episode_id;
                    match render::plan(db, consumer, target).await {
                        // The owner, file or episode left since the targets were read.
                        Err(Error(_, "metadata_consumer_not_found")) => continue,
                        // No document path exists yet; an episode's media file locates it.
                        Err(e) => Err((e, media_path(db, episode).await?)),
                        Ok(plan) => {
                            let path = FsPath::new(&plan.folder)
                                .join(&plan.leaf)
                                .to_str()
                                .map(str::to_owned);
                            write(db, permit, consumer, owner, plan)
                                .await
                                .map_err(|e| (e, path))
                        }
                    }
                }
                (
                    Target::Artwork {
                        folder,
                        owner: key,
                        cover,
                        stem,
                        users,
                    },
                    Some(service),
                ) => {
                    let path = Some(format!("{folder}/{stem}"));
                    match write_artwork(
                        db,
                        permit,
                        service,
                        consumer,
                        owner,
                        (folder, key, cover, stem, users),
                    )
                    .await
                    {
                        Ok(_) => Ok(()),
                        // A provider outage does not hold back the other files; the job retries.
                        Err(Error(_, ARTWORK_UNAVAILABLE)) => {
                            deferred = true;
                            Ok(())
                        }
                        Err(e) => Err((e, path)),
                    }
                }
                (Target::Prune { folder, keep }, Some(_)) => async {
                    // Saved when the job was planned: the folder may have become another title's or
                    // a root folder since (`write_artwork`), and its records then stay untouched.
                    if !render::sole_owner(&*db.connect().await?, &folder).await? {
                        return Err(Error(StatusCode::CONFLICT, "metadata_consumer_changed"));
                    }
                    retire_artwork(db, consumer, owner, &folder, (Writers::This, &[]), |name| {
                        // Title artwork pruning must leave season banners and posters alone when
                        // the user switches off season images.
                        !(matches!(consumer, Consumer::KodiTv)
                            && name.starts_with("season")
                            && (name.ends_with("-poster.jpg") || name.ends_with("-banner.jpg")))
                            && stem_of(name).is_some_and(|stem| !keep.iter().any(|k| k == stem))
                    })
                    .await
                }
                .await
                .map_err(|e| (e, None)),
                (_, None) => Ok(()),
            };
            match result {
                Ok(()) => {}
                Err((Error(_, code), path)) if permanent(code) => {
                    first.get_or_insert(Failure { code, path });
                }
                Err((e, _)) => return Err(e),
            }
        }
    }
    Ok(Pass::Done { first, deferred })
}

/// Runs one due write job. `Ok(true)` when a job was taken (written, failed or deferred); `Err`
/// carries the storage error code, and the job is untouched.
/// Artwork is copied from `artwork` (the provider cache); without one, only documents are written.
pub async fn execute_due(
    db: &Arc<Database>,
    artwork: Option<&artwork::Service>,
) -> std::result::Result<bool, &'static str> {
    execute_due_within(db, PASS_BUDGET, artwork).await
}
/// Test seam: [`execute_due`] with another pass budget (zero handles one target per pass).
#[doc(hidden)]
pub async fn execute_due_within(
    db: &Arc<Database>,
    budget: std::time::Duration,
    artwork: Option<&artwork::Service>,
) -> std::result::Result<bool, &'static str> {
    async {
        if remove_retired(db).await? {
            return Ok(true);
        }
        run_due(db, budget, artwork).await
    }
    .await
    .map_err(|Error(_, code)| code)
}

/// Run by an import that replaces a movie's file in place (an upgrade reuses the `movie_files` row):
/// the documents describing the replaced file are retired before the row takes the new path, the way
/// Radarr deletes a replaced file's extras. Without it the path-change trigger would carry them to the
/// new file, and one named after the old file would never be removed. `?1` is the row, `?2` the new
/// path; a replacement at the same path keeps its documents, which the import's pass rewrites.
pub(crate) const RETIRE_REPLACED_MOVIE_FILE: &str = "UPDATE metadata_files SET retired=1
 WHERE media_path=(SELECT path FROM movie_files WHERE id=?1) AND media_path!=?2";

/// Retired documents handled per tick, and how long one whose folder failed waits to be retried.
const RETIRE_BATCH: i64 = 32;
const RETIRE_RETRY_SECONDS: i64 = 300;

/// Removes documents whose media file left the library, if their bytes are still hrrdarr's. One that
/// changed is the user's: kept, and no longer recorded. A path that is back in the library (a rescan
/// replaced the file's record) keeps its document. `Ok(true)` when any record was settled.
async fn remove_retired(db: &Arc<Database>) -> Result<bool> {
    if !db.permits_local_imports() {
        return Ok(false);
    }
    let c = db.connect().await?;
    if c.query("SELECT 1 FROM metadata_files WHERE retired=1 LIMIT 1", ())
        .await?
        .next()
        .await?
        .is_none()
    {
        return Ok(false);
    }
    drop(c);
    // Held from before the restore check: an import that puts a media path back in the library
    // between that check and the removal would otherwise lose the path's document.
    let Ok(guard) = import::acquire_resume_guard(db) else {
        return Ok(false);
    };
    let permit: Permit = Arc::new(guard);
    let at = now()?;
    let c = db.connect().await?;
    // Back in the library: the document describes a tracked file again.
    let restored = c
        .execute(
            "UPDATE metadata_files SET retired=0 WHERE retired=1 AND (
               EXISTS(SELECT 1 FROM episode_files f WHERE f.path=metadata_files.media_path)
               OR EXISTS(SELECT 1 FROM movie_files f WHERE f.path=metadata_files.media_path))",
            (),
        )
        .await?;
    let mut rows = c
        .query(
            // A folder that failed waits: its record's written_at is pushed past now. So does an owner
            // with a pending pass, which may write the same path again (a replacement whose new name
            // keeps the old stem) and so reclaim the document instead of it vanishing for a tick.
            "SELECT path,sha256,pending_sha256 FROM metadata_files WHERE retired=1 AND written_at<=?
             AND NOT EXISTS(SELECT 1 FROM metadata_write_jobs j WHERE j.media_type=metadata_files.media_type
               AND j.owner_id=metadata_files.owner_id AND j.state='pending')
             ORDER BY written_at,path LIMIT ?",
            params![at, RETIRE_BATCH],
        )
        .await?;
    let mut due = Vec::new();
    while let Some(r) = rows.next().await? {
        let owned: Vec<String> = [r.get::<Option<String>>(1)?, r.get::<Option<String>>(2)?]
            .into_iter()
            .flatten()
            .collect();
        due.push((r.get::<String>(0)?, owned));
    }
    drop(rows);
    drop(c);
    if due.is_empty() {
        return Ok(restored > 0);
    }
    for (path, owned) in due {
        let target = path.clone();
        let held = permit.clone();
        let parent = FsPath::new(&path)
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or_default()
            .to_owned();
        // A folder that cannot be listed fails this path's removal (retried later), not the batch.
        let removed = match siblings(&*db.connect().await?, &permit, &parent).await {
            Ok(neighbours) => tokio::task::spawn_blocking(move || {
                let _permit = held;
                remove(&target, &owned, &neighbours)
            })
            .await
            .map_err(|_| unavailable())?,
            Err(Error(_, code)) => Err(code),
        };
        let c = db.connect().await?;
        match removed {
            // Gone, removed, or the user's: either way hrrdarr no longer has a file here.
            Ok(()) => {
                c.execute(
                    "DELETE FROM metadata_files WHERE path=? AND retired=1",
                    [path],
                )
                .await?;
            }
            Err(code) => {
                eprintln!("event=metadata_sidecar_remove_failed code={code}");
                c.execute(
                    "UPDATE metadata_files SET written_at=? WHERE path=? AND retired=1",
                    params![at + RETIRE_RETRY_SECONDS, path],
                )
                .await?;
            }
        }
    }
    Ok(true)
}

/// Unlinks `path` if its bytes hash to one of `owned`; leaves anything else.
fn remove(
    path: &str,
    owned: &[String],
    siblings: &Siblings,
) -> std::result::Result<(), &'static str> {
    const UNAVAILABLE: &str = "metadata_consumer_filesystem_unavailable";
    let file = FsPath::new(path);
    let (Some(parent), Some(leaf)) = (file.parent(), file.file_name().and_then(|n| n.to_str()))
    else {
        return Ok(());
    };
    let dir = match import::filesystem_directory(parent) {
        Ok(dir) => dir,
        // The folder itself is gone: so is the document.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(UNAVAILABLE),
    };
    // Bytes an interrupted retirement parked are settled first, so an edit parked by a crash is
    // back at its name (and then left alone) before the path is judged.
    let aside = parked("retire", leaf);
    settle(&dir, leaf, owned, siblings)?;
    match existing(&dir, leaf) {
        Ok(Some(bytes)) if owned.contains(&hex(&bytes)) => {}
        Ok(_) | Err(true) => return Ok(()),
        Err(false) => return Err(UNAVAILABLE),
    }
    race("before_aside");
    // An edit can land between that read and the removal, so the file is first moved aside
    // atomically and the bytes actually moved are checked: only hrrdarr's are deleted, and the
    // user's go back to their name (or are kept beside it if a newer file already took it).
    match fs::renameat_with(&dir, leaf, &dir, aside.as_str(), RenameFlags::NOREPLACE) {
        Ok(()) => {}
        Err(Errno::NOENT) => return Ok(()),
        Err(_) => return Err(UNAVAILABLE),
    }
    race("aside");
    recover(&dir, &aside, leaf, owned)
}
async fn run_due(
    db: &Arc<Database>,
    budget: std::time::Duration,
    service: Option<&artwork::Service>,
) -> Result<bool> {
    if !db.permits_local_imports() {
        return Ok(false);
    }
    let at = now()?;
    let c = db.connect().await?;
    let Some(row) = c
        .query(
            "SELECT media_type,owner_id,generation,attempts,resume_consumer,resume_target,last_error,last_path,resume_episode FROM metadata_write_jobs
             WHERE state='pending' AND next_attempt_at<=? ORDER BY next_attempt_at,updated_at,owner_id LIMIT 1",
            [at],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(false);
    };
    let media: String = row.get(0)?;
    let owner: i64 = row.get(1)?;
    let generation: i64 = row.get(2)?;
    let attempts: i64 = row.get(3)?;
    let start = (
        row.get::<i64>(4)? as usize,
        row.get::<i64>(5)? as usize,
        row.get::<Option<i64>>(8)?,
    );
    // A failure an earlier partial pass of this attempt met; of transient errors only a deferred
    // artwork copy is carried (others belong to a failed attempt, already counted). An attempt starts
    // at the first target, and a partial pass always stops past it, so a job there begins a fresh
    // attempt: the code stored by the attempt before it is only its retry reason.
    let fresh = start == (0, 0, None);
    let stored = row.get::<Option<String>>(6)?.filter(|_| !fresh);
    let carried_deferred = stored.as_deref() == Some(ARTWORK_UNAVAILABLE);
    let carried = match stored {
        Some(code) => PERMANENT
            .iter()
            .find(|known| **known == code)
            .map(|code| Failure {
                code,
                path: row.get::<Option<String>>(7).ok().flatten(),
            }),
        None => None,
    };
    // An open row would keep the connection from being used again.
    drop(row);
    drop(c);
    // Serialized with imports and explicit exports; a busy library defers the job to a later tick.
    let Ok(guard) = import::acquire_resume_guard(db) else {
        return Ok(false);
    };
    let permit: Permit = Arc::new(guard);
    let deadline = std::time::Instant::now() + budget;
    let result = pass(db, &permit, (&media, owner), start, deadline, service).await;
    let c = db.connect().await?;
    let at = now()?;
    let fence = params![media.clone(), owner, generation];
    let result = match result {
        Ok(Pass::Partial {
            consumer,
            target,
            episode,
            failure,
            deferred,
        }) => {
            // The first failure is kept across passes: an earlier pass's wins.
            let failure = carried.or(failure);
            let code = failure
                .as_ref()
                .map(|f| f.code)
                .or((deferred || carried_deferred).then_some(ARTWORK_UNAVAILABLE));
            c.execute(
                "UPDATE metadata_write_jobs SET resume_consumer=?4,resume_target=?5,last_error=?6,last_path=?7,
                  next_attempt_at=0,updated_at=?8,resume_episode=?9 WHERE media_type=?1 AND owner_id=?2 AND generation=?3",
                params![
                    media.clone(),
                    owner,
                    generation,
                    consumer as i64,
                    target.min(MAX_FILES as usize + 1) as i64,
                    code,
                    failure.and_then(|f| f.path),
                    at,
                    episode
                ],
            )
            .await?;
            return Ok(true);
        }
        Ok(Pass::Done { first, deferred }) => match carried.or(first) {
            Some(failure) => Ok(Some(failure)),
            None if deferred || carried_deferred => {
                Err(Error(StatusCode::SERVICE_UNAVAILABLE, ARTWORK_UNAVAILABLE))
            }
            None => Ok(None),
        },
        Err(e) => Err(e),
    };
    match result {
        Ok(None) => {
            c.execute(
                "DELETE FROM metadata_write_jobs WHERE media_type=? AND owner_id=? AND generation=?",
                fence,
            )
            .await?;
        }
        Ok(Some(Failure { code, path })) => {
            eprintln!("event=metadata_sidecar_failed media={media} owner={owner} code={code}");
            c.execute(
                "UPDATE metadata_write_jobs SET state='failed',import_existing=0,last_error=?4,last_path=?5,updated_at=?6
                 WHERE media_type=?1 AND owner_id=?2 AND generation=?3",
                params![media, owner, generation, code, path, at],
            )
            .await?;
        }
        Err(Error(_, code)) => {
            let attempts = attempts + 1;
            eprintln!(
                "event=metadata_sidecar_retry media={media} owner={owner} code={code} attempts={attempts}"
            );
            let (state, delay) = match BACKOFF_SECONDS.get(attempts as usize - 1) {
                Some(delay) if attempts < MAX_ATTEMPTS => ("pending", *delay),
                _ => ("failed", 0),
            };
            // The retry is a fresh attempt from the first target: a permanent failure or deferred
            // artwork copy an earlier partial pass carried lies behind the cursor and is met again.
            c.execute(
                "UPDATE metadata_write_jobs SET state=?4,import_existing=CASE WHEN ?4='failed' THEN 0 ELSE import_existing END,attempts=?5,next_attempt_at=?6,last_error=?7,last_path=NULL,updated_at=?8,
                  resume_consumer=0,resume_target=0,resume_episode=NULL
                 WHERE media_type=?1 AND owner_id=?2 AND generation=?3",
                params![media, owner, generation, state, attempts.min(MAX_ATTEMPTS), at + delay, code, at],
            )
            .await?;
        }
    }
    Ok(true)
}

/// Records an explicit export's intent before it publishes: the pending hash marks the file as
/// hrrdarr's if the request ends before `adopt` runs. The export holds the library permit from
/// `prepare`, which refuses a path holding a different file, so the path is empty or identical
/// here and a record another writer left there is stale: the intent takes it over.
pub(super) async fn intend(
    db: &Database,
    consumer: Consumer,
    owner: i64,
    path: &str,
    media_path: Option<String>,
    content: &str,
) -> Result<bool> {
    let at = now()?;
    let c = db.connect().await?;
    // Whether this writer already claims these exact bytes here (an earlier export or pass that may
    // not have finished): such a claim is not this request's to withdraw.
    let held = c
        .query(
            "SELECT 1 FROM metadata_files WHERE path=?1 AND media_type=?2 AND implementation=?3 AND owner_id=?4
             AND (sha256=?5 OR pending_sha256=?5)",
            params![path, consumer.media(), consumer.name(), owner, hex(content.as_bytes())],
        )
        .await?
        .next()
        .await?
        .is_some();
    c.execute(
        "INSERT INTO metadata_files(path,media_type,implementation,owner_id,sha256,pending_sha256,media_path,written_at)
         VALUES(?1,?2,?3,?4,NULL,?5,?6,?7)
         ON CONFLICT(path) DO UPDATE SET
           sha256=CASE WHEN metadata_files.media_type=excluded.media_type AND metadata_files.implementation=excluded.implementation
             AND metadata_files.owner_id=excluded.owner_id THEN metadata_files.sha256 END,
           media_type=excluded.media_type,implementation=excluded.implementation,owner_id=excluded.owner_id,
           pending_sha256=excluded.pending_sha256,
           media_path=CASE WHEN excluded.media_path IS NULL AND metadata_files.media_type=excluded.media_type AND metadata_files.implementation=excluded.implementation AND metadata_files.owner_id=excluded.owner_id THEN metadata_files.media_path ELSE excluded.media_path END,
           retired=0,written_at=excluded.written_at",
        params![path, consumer.media(), consumer.name(), owner, hex(content.as_bytes()), media_path, at],
    )
    .await?;
    Ok(held)
}
/// Whether `folder/leaf` is a regular file holding exactly `content` (blocking). `None` when that
/// cannot be told now (the folder or file cannot be read): an intent must then be kept.
pub(super) fn holds(folder: &str, leaf: &str, content: &[u8]) -> Option<bool> {
    let dir = import::filesystem_directory(FsPath::new(folder)).ok()?;
    match existing(&dir, leaf) {
        Ok(bytes) => Some(bytes.is_some_and(|bytes| bytes == content)),
        Err(true) => Some(false),
        Err(false) => None,
    }
}
/// Withdraws an intent whose export published nothing.
pub(super) async fn withdraw(db: &Database, path: &str, content: &str) -> Result<()> {
    let c = db.connect().await?;
    let hash = hex(content.as_bytes());
    c.execute(
        "UPDATE metadata_files SET pending_sha256=NULL WHERE path=? AND pending_sha256=? AND sha256 IS NOT NULL",
        params![path, hash.clone()],
    )
    .await?;
    c.execute(
        "DELETE FROM metadata_files WHERE path=? AND pending_sha256=? AND sha256 IS NULL",
        params![path, hash],
    )
    .await?;
    Ok(())
}

/// Records a file an explicit export just created or found identical, so later automatic writes
/// may keep it current.
pub(super) async fn adopt(
    db: &Database,
    consumer: Consumer,
    owner: i64,
    path: &str,
    media_path: Option<String>,
    content: &str,
) -> Result<()> {
    let at = now()?;
    // The export just created this file or found it identical, so it is this writer's now, even
    // where another writer's record was left (WDTV and Roksbox share the `.xml` path).
    db.connect().await?.execute(
        "INSERT INTO metadata_files(path,media_type,implementation,owner_id,sha256,pending_sha256,media_path,written_at)
         VALUES(?1,?2,?3,?4,?5,NULL,?6,?7)
         ON CONFLICT(path) DO UPDATE SET media_type=excluded.media_type,implementation=excluded.implementation,
           owner_id=excluded.owner_id,sha256=excluded.sha256,pending_sha256=NULL,
           media_path=CASE WHEN excluded.media_path IS NULL AND metadata_files.media_type=excluded.media_type AND metadata_files.implementation=excluded.implementation AND metadata_files.owner_id=excluded.owner_id THEN metadata_files.media_path ELSE excluded.media_path END,
           retired=0,written_at=excluded.written_at",
        params![path, consumer.media(), consumer.name(), owner, hex(content.as_bytes()), media_path, at],
    )
    .await?;
    Ok(())
}

#[derive(Debug, Serialize, TS)]
pub struct ConsumerJobs {
    pub pending: i64,
    pub failed: Vec<ConsumerJobFailure>,
}
#[derive(Debug, Serialize, TS)]
pub struct ConsumerJobFailure {
    pub owner_id: i64,
    pub title: String,
    pub error: String,
    #[ts(optional)]
    pub path: Option<String>,
    pub attempts: i64,
    pub updated_at: i64,
}
pub(super) async fn jobs(c: &Connection, media: &str) -> Result<ConsumerJobs> {
    let pending: i64 = c
        .query(
            "SELECT count(*) FROM metadata_write_jobs WHERE media_type=? AND state='pending'",
            [media],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get(0)?;
    let title = if media == "tv" {
        "(SELECT s.title FROM series s WHERE s.id=j.owner_id)"
    } else {
        "(SELECT d.title FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=j.owner_id)"
    };
    let mut rows = c
        .query(
            &format!(
                "SELECT j.owner_id,coalesce({title},''),j.last_error,j.last_path,j.attempts,j.updated_at
                 FROM metadata_write_jobs j WHERE j.media_type=? AND j.state='failed'
                 ORDER BY j.updated_at DESC,j.owner_id LIMIT ?"
            ),
            params![media, FAILURE_LIST],
        )
        .await?;
    let mut failed = Vec::new();
    while let Some(r) = rows.next().await? {
        failed.push(ConsumerJobFailure {
            owner_id: r.get(0)?,
            title: r.get(1)?,
            error: r.get(2)?,
            path: r.get(3)?,
            attempts: r.get(4)?,
            updated_at: r.get(5)?,
        });
    }
    Ok(ConsumerJobs { pending, failed })
}

#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ConsumerRetry {
    #[ts(optional)]
    pub owner_id: Option<i64>,
}
#[derive(Debug, Serialize, TS)]
pub struct ConsumerRetried {
    pub retried: u64,
}
/// Returns failed write jobs (one, or every one in the domain) to the queue.
pub(super) async fn retry(
    State(db): State<Arc<Database>>,
    Extension(consumer): Extension<Consumer>,
    body: std::result::Result<Json<ConsumerRetry>, JsonRejection>,
) -> Result<Json<ConsumerRetried>> {
    let Json(input) = body.map_err(|_| invalid())?;
    if input.owner_id.is_some_and(|id| id <= 0) {
        return Err(invalid());
    }
    let at = now()?;
    let retried = db
        .connect()
        .await?
        .execute(
            "UPDATE metadata_write_jobs SET state='pending',reason='retry',attempts=0,next_attempt_at=0,last_error=NULL,
              last_path=NULL,resume_consumer=0,resume_target=0,resume_episode=NULL,generation=min(generation+1,9007199254740991),updated_at=?3
             WHERE media_type=?1 AND state='failed' AND (?2 IS NULL OR owner_id=?2)",
            params![consumer.media(), input.owner_id, at],
        )
        .await?;
    Ok(Json(ConsumerRetried { retried }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_tells_landed_absent_and_unreadable_apart() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, _) = folder();
        let path = dir.path().to_str().unwrap().to_owned();
        assert_eq!(holds(&path, "movie.nfo", b"doc"), Some(false));
        std::fs::write(dir.path().join("movie.nfo"), b"doc").unwrap();
        assert_eq!(holds(&path, "movie.nfo", b"doc"), Some(true));
        assert_eq!(holds(&path, "movie.nfo", b"other"), Some(false));
        // Permission denial is only observable without CAP_DAC_OVERRIDE.
        if !rustix::process::geteuid().is_root() {
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o000)).unwrap();
            let unreadable = holds(&path, "movie.nfo", b"doc");
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(unreadable, None);
        }
    }

    struct Folder(std::path::PathBuf);
    impl Folder {
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn folder() -> (Folder, File) {
        let dir = std::env::temp_dir().join(format!("hrr-sidecar-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let file = File::open(&dir).unwrap();
        (Folder(dir), file)
    }

    #[test]
    fn writes_new_files_keeps_equal_ones_and_replaces_only_its_own() {
        let (tmp, dir) = folder();
        assert_eq!(apply(&dir, "a.nfo", b"one", &[]), Ok(Outcome::Created));
        assert_eq!(apply(&dir, "a.nfo", b"one", &[]), Ok(Outcome::Unchanged));
        // Unrecorded content differs: the user's.
        assert_eq!(apply(&dir, "a.nfo", b"two", &[]), Ok(Outcome::UserOwned));
        assert_eq!(std::fs::read(tmp.path().join("a.nfo")).unwrap(), b"one");
        assert_eq!(
            apply(&dir, "a.nfo", b"two", &[hex(b"one")]),
            Ok(Outcome::Replaced)
        );
        assert_eq!(std::fs::read(tmp.path().join("a.nfo")).unwrap(), b"two");
        // No temporary name is left behind.
        let names: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn links_and_hard_links_are_never_written_through() {
        let (tmp, dir) = folder();
        std::fs::write(tmp.path().join("target"), b"user").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("target"), tmp.path().join("l.nfo")).unwrap();
        assert_eq!(
            apply(&dir, "l.nfo", b"doc", &[hex(b"user")]),
            Ok(Outcome::UserOwned)
        );
        std::fs::hard_link(tmp.path().join("target"), tmp.path().join("h.nfo")).unwrap();
        assert_eq!(
            apply(&dir, "h.nfo", b"doc", &[hex(b"user")]),
            Ok(Outcome::UserOwned)
        );
        assert_eq!(std::fs::read(tmp.path().join("target")).unwrap(), b"user");
    }

    /// Saves `bytes` at `name` the way an editor does: a new file renamed over the old one.
    fn save(folder: &std::path::Path, name: &str, bytes: &[u8]) {
        std::fs::write(folder.join("editor.swp"), bytes).unwrap();
        std::fs::rename(folder.join("editor.swp"), folder.join(name)).unwrap();
    }
    fn on_race(hook: impl FnMut(&str) + 'static) {
        RACE.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }
    /// Every name in the folder with its bytes, sorted; kept copies are listed by prefix.
    fn contents(folder: &std::path::Path) -> Vec<(String, Vec<u8>)> {
        let mut out: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let name = e.file_name().into_string().unwrap();
                let name = match name.split_once(".hrrdarr-kept-") {
                    Some((leaf, _)) => format!("{leaf}.hrrdarr-kept"),
                    None => name,
                };
                (name, std::fs::read(e.path()).unwrap())
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn a_second_edit_during_the_rollback_is_kept() {
        let (tmp, dir) = folder();
        std::fs::write(tmp.path().join("a.nfo"), b"ours").unwrap();
        let path = tmp.path().to_owned();
        on_race(move |point| match point {
            "before_exchange" => save(&path, "a.nfo", b"first edit"),
            "before_restore" => save(&path, "a.nfo", b"second edit"),
            _ => {}
        });
        let outcome = apply(&dir, "a.nfo", b"new", &[hex(b"ours")]);
        on_race(|_| {});
        assert_eq!(outcome, Ok(Outcome::UserOwned));
        // Both edits survive, and the staged document is gone.
        assert_eq!(
            contents(tmp.path()),
            [
                ("a.nfo".into(), b"first edit".to_vec()),
                ("a.nfo.hrrdarr-kept".into(), b"second edit".to_vec()),
            ]
        );
    }

    /// Bytes a crash left parked are settled by the next write or retirement of that name:
    /// hrrdarr's are deleted, the user's go back to the name or are kept beside it.
    #[test]
    fn bytes_a_crash_left_parked_are_settled_by_the_next_pass() {
        let (tmp, dir) = folder();
        let file = tmp.path().join("a.nfo");
        let path = file.to_str().unwrap().to_owned();
        // An interrupted retirement parked the user's edit; the name is free: it goes back.
        std::fs::write(tmp.path().join(parked("retire", "a.nfo")), b"edit").unwrap();
        assert_eq!(remove(&path, &[hex(b"ours")], &Siblings::new()), Ok(()));
        assert_eq!(contents(tmp.path()), [("a.nfo".into(), b"edit".to_vec())]);
        // An interrupted retirement parked hrrdarr's bytes: they go.
        std::fs::remove_file(&file).unwrap();
        std::fs::write(tmp.path().join(parked("retire", "a.nfo")), b"ours").unwrap();
        assert_eq!(remove(&path, &[hex(b"ours")], &Siblings::new()), Ok(()));
        assert_eq!(contents(tmp.path()), []);
        // An interrupted write left the user's edit parked under the new document: kept beside it.
        std::fs::write(&file, b"new").unwrap();
        std::fs::write(tmp.path().join(parked("write", "a.nfo")), b"edit").unwrap();
        assert_eq!(
            settle(&dir, "a.nfo", &[hex(b"new")], &Siblings::new()),
            Ok(())
        );
        assert_eq!(
            apply(&dir, "a.nfo", b"new", &[hex(b"new")]),
            Ok(Outcome::Unchanged)
        );
        assert_eq!(
            contents(tmp.path()),
            [
                ("a.nfo".into(), b"new".to_vec()),
                ("a.nfo.hrrdarr-kept".into(), b"edit".to_vec()),
            ]
        );
        // A retirement settles a write's leftovers too (and the reverse): hrrdarr's go, the
        // user's come back.
        for entry in std::fs::read_dir(tmp.path()).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::write(tmp.path().join(parked("write", "a.nfo")), b"edit").unwrap();
        assert_eq!(remove(&path, &[hex(b"ours")], &Siblings::new()), Ok(()));
        assert_eq!(contents(tmp.path()), [("a.nfo".into(), b"edit".to_vec())]);
    }

    /// Bytes parked under a document's old name (it was renamed before the next pass) are swept
    /// back to that name by any write in the folder; a name too long to describe uses a hash.
    #[test]
    fn a_sweep_returns_bytes_parked_under_a_renamed_documents_old_name() {
        let (tmp, dir) = folder();
        assert_eq!(parked("write", "old.nfo"), ".hrrdarr-write.old.nfo");
        let long = "x".repeat(250);
        assert!(parked("write", &long).starts_with(".hrrdarr-write-"));
        std::fs::write(tmp.path().join(parked("write", "old.nfo")), b"edit").unwrap();
        std::fs::write(tmp.path().join(parked("retire", "gone.nfo")), b"other").unwrap();
        // A long name's hash-form parking file, left by a document since renamed: made visible.
        std::fs::write(tmp.path().join(parked("write", &long)), b"long edit").unwrap();
        // A sibling whose parked bytes are recorded as hrrdarr's (a staged render): removed, not kept.
        std::fs::write(tmp.path().join("staged.nfo"), b"current").unwrap();
        std::fs::write(tmp.path().join(parked("write", "staged.nfo")), b"render").unwrap();
        // A sibling parking file nobody looked up (it appeared after discovery): retry, untouched.
        let only_staged = Siblings::from([("staged.nfo".to_owned(), vec![hex(b"render")])]);
        assert_eq!(
            settle(&dir, "new.nfo", &[], &only_staged),
            Err("metadata_consumer_filesystem_unavailable")
        );
        assert!(tmp.path().join(parked("write", "old.nfo")).exists());
        let siblings = Siblings::from([
            ("staged.nfo".to_owned(), vec![hex(b"render")]),
            ("old.nfo".to_owned(), vec![]),
            ("gone.nfo".to_owned(), vec![]),
        ]);
        assert_eq!(settle(&dir, "new.nfo", &[], &siblings), Ok(()));
        assert_eq!(
            contents(tmp.path())
                .into_iter()
                .map(|(name, bytes)| (name.split('-').take(2).collect::<Vec<_>>().join("-"), bytes))
                .collect::<Vec<_>>(),
            [
                ("gone.nfo".into(), b"other".to_vec()),
                ("hrrdarr-kept".into(), b"long edit".to_vec()),
                ("old.nfo".into(), b"edit".to_vec()),
                ("staged.nfo".into(), b"current".to_vec()),
            ]
        );
        // The document's own hash-form parking file is settled by its own name, not made visible.
        std::fs::write(tmp.path().join(parked("write", &long)), b"mine").unwrap();
        assert_eq!(
            settle(&dir, &long, &[hex(b"mine")], &Siblings::new()),
            Ok(())
        );
        assert!(!tmp.path().join(parked("write", &long)).exists());
        assert!(!tmp.path().join(&long).exists());
    }

    /// Finding parking files reports a folder that cannot be listed (so the pass retries) and
    /// treats a folder that is gone as having none.
    #[test]
    fn parking_discovery_fails_when_the_folder_cannot_be_listed() {
        use std::os::unix::fs::PermissionsExt;
        let (tmp, _dir) = folder();
        let path = tmp.path().to_str().unwrap().to_owned();
        std::fs::write(tmp.path().join(parked("write", "a.nfo")), b"x").unwrap();
        std::fs::write(tmp.path().join(parked("retire", "a.nfo")), b"y").unwrap();
        assert_eq!(parked_names(&path), Ok(vec!["a.nfo".to_owned()]));
        assert_eq!(parked_names(&format!("{path}/missing")), Ok(vec![]));
        // Permission denial is only observable without CAP_DAC_OVERRIDE.
        if !rustix::process::geteuid().is_root() {
            std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o000)).unwrap();
            let blocked = parked_names(&path);
            std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(blocked, Err("metadata_consumer_filesystem_unavailable"));
        }
    }

    /// A kept copy of a long name is shortened so it stays a valid file name.
    #[test]
    fn a_long_name_is_shortened_for_its_kept_copy() {
        let (tmp, dir) = folder();
        let leaf = format!("{}.nfo", "é".repeat(113));
        assert!(leaf.len() > NAME_MAX - 46);
        std::fs::write(tmp.path().join(&leaf), b"ours").unwrap();
        let path = tmp.path().to_owned();
        let name = leaf.clone();
        on_race(move |point| match point {
            "before_exchange" => save(&path, &name, b"first edit"),
            "before_restore" => save(&path, &name, b"second edit"),
            _ => {}
        });
        let outcome = apply(&dir, &leaf, b"new", &[hex(b"ours")]);
        on_race(|_| {});
        assert_eq!(outcome, Ok(Outcome::UserOwned));
        let kept: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.contains(".hrrdarr-kept-"))
            .collect();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].len() <= NAME_MAX, "{}", kept[0].len());
        assert_eq!(
            std::fs::read(tmp.path().join(&kept[0])).unwrap(),
            b"second edit"
        );
    }

    #[test]
    fn retirement_removes_only_the_bytes_it_moved_aside_when_they_are_ours() {
        let (tmp, _dir) = folder();
        let file = tmp.path().join("a.nfo");
        let path = file.to_str().unwrap().to_owned();
        let owned = [hex(b"ours")];
        // Untouched: removed.
        std::fs::write(&file, b"ours").unwrap();
        assert_eq!(remove(&path, &owned, &Siblings::new()), Ok(()));
        assert_eq!(contents(tmp.path()), []);
        // Saved over after the ownership read: the edit is put back.
        std::fs::write(&file, b"ours").unwrap();
        let folder = tmp.path().to_owned();
        on_race(move |point| {
            if point == "before_aside" {
                save(&folder, "a.nfo", b"edit")
            }
        });
        assert_eq!(remove(&path, &owned, &Siblings::new()), Ok(()));
        assert_eq!(contents(tmp.path()), [("a.nfo".into(), b"edit".to_vec())]);
        // And a newer file at the name while it was aside: both are kept.
        std::fs::write(&file, b"ours").unwrap();
        let folder = tmp.path().to_owned();
        on_race(move |point| match point {
            "before_aside" => save(&folder, "a.nfo", b"edit"),
            "aside" => save(&folder, "a.nfo", b"newer"),
            _ => {}
        });
        let outcome = remove(&path, &owned, &Siblings::new());
        on_race(|_| {});
        assert_eq!(outcome, Ok(()));
        assert_eq!(
            contents(tmp.path()),
            [
                ("a.nfo".into(), b"newer".to_vec()),
                ("a.nfo.hrrdarr-kept".into(), b"edit".to_vec()),
            ]
        );
    }
}
