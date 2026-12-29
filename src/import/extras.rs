//! Subtitles and other files that belong to an imported video.
//!
//! They follow the video after its import is committed and before its source is retired. Nothing is
//! journaled: a file goes to the first name that is free or already holds the same contents, so a
//! repeated run after a restart changes nothing. An existing library file is never replaced.
use crate::{
    api::MediaDomain,
    languages::{iso_language_id, language_choices, language_id},
    search::downloaded::scan_extension_supported,
};
use rustix::{
    fs::{self, AtFlags, Mode as Permissions, OFlags, RenameFlags},
    io::Errno,
};
use std::{
    fs::File,
    io::{Error, ErrorKind, Read, Result},
    os::unix::fs::MetadataExt,
    path::Path,
};

const MAX_EXTRAS: usize = 64;
const MAX_EXTRA_BYTES: u64 = 512 * 1024 * 1024;
const MAX_DIRECTORY_ENTRIES: usize = 10_000;
/// Names tried for one file: `Film.en.srt`, `Film.2.en.srt` and so on.
const MAX_SAME_NAME: usize = 32;
const COMPARE_BYTES: usize = 64 * 1024;
const SUBTITLE_FOLDERS: [&str; 3] = ["subs", "subtitles", "sub"];
const FLAGS: [&str; 4] = ["forced", "sdh", "cc", "default"];
const MOVIE_UNASSOCIATED_STEMS: [&str; 14] = [
    "movie",
    "poster",
    "fanart",
    "backdrop",
    "folder",
    "banner",
    "thumb",
    "clearart",
    "logo",
    "clearlogo",
    "landscape",
    "disc",
    "discart",
    "keyart",
];

pub(super) struct Request {
    pub media: MediaDomain,
    pub source: String,
    pub destination: String,
    pub mode: super::Mode,
    pub extensions: Vec<String>,
    /// Names of the other videos that the same scan or batch found in this folder. They may be gone
    /// by now, but what carries their name is still theirs.
    pub siblings: Vec<String>,
    /// The space that a copy must leave free in the library, unless the policy skips the check.
    pub reserve: Option<u64>,
    pub operation: String,
    /// Optional `(chmod_folder, chown_group)` applied to newly placed extra files when enabled.
    pub permissions: Option<(String, Option<String>)>,
}
#[derive(Debug, PartialEq, Eq)]
struct Extra {
    /// Relative to the video's folder.
    folder: String,
    name: String,
    /// What follows the video's name: empty, or language and flag tags with a leading dot.
    suffix: String,
    extension: String,
    /// True for movie-level unassociated metadata/artwork (`movie.nfo`, `poster.jpg`) whose
    /// canonical filename is preserved rather than rewritten to the movie video's stem.
    preserve_name: bool,
}

fn text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::from(ErrorKind::InvalidInput))
}
fn split(path: &str) -> Result<(&Path, &str, &str)> {
    let path = Path::new(path);
    let invalid = || Error::from(ErrorKind::InvalidInput);
    let name = text(Path::new(path.file_name().ok_or_else(invalid)?))?;
    Ok((
        path.parent().ok_or_else(invalid)?,
        name,
        name.rsplit_once('.').map_or(name, |(stem, _)| stem),
    ))
}
pub(super) fn is_video(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| scan_extension_supported(extension, false))
}
/// Names of the regular files or folders in a directory, sorted. Links are left out.
fn list(path: &Path, folders: bool) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for (index, entry) in std::fs::read_dir(path)?.enumerate() {
        if index >= MAX_DIRECTORY_ENTRIES {
            return Err(Error::other("too many entries"));
        }
        let entry = entry?;
        let kind = entry.file_type()?;
        if (if folders {
            kind.is_dir()
        } else {
            kind.is_file()
        }) && let Ok(name) = entry.file_name().into_string()
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// The language and flag tags at the end of a subtitle's name, such as `2_English (SDH)`.
fn tags(media: MediaDomain, stem: &str) -> String {
    let mut found = Vec::new();
    for word in stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .rev()
    {
        let word = word.to_ascii_lowercase();
        let tag = if FLAGS.contains(&word.as_str()) || iso_language_id(media, &word).is_some() {
            Some(word)
        } else {
            code(media, &word)
        };
        let Some(tag) = tag else { break };
        if !found.contains(&tag) {
            found.push(tag);
        }
    }
    found
        .iter()
        .rev()
        .map(|tag| format!(".{tag}"))
        .collect::<String>()
}
/// The two-letter code of a language that is written out.
fn code(media: MediaDomain, name: &str) -> Option<String> {
    let full = language_choices(media)
        .into_iter()
        .find(|(_, choice)| choice.eq_ignore_ascii_case(name))?
        .1;
    let id = language_id(media, full)?;
    (b'a'..=b'z')
        .flat_map(|a| (b'a'..=b'z').map(move |b| format!("{}{}", char::from(a), char::from(b))))
        .find(|code| iso_language_id(media, code) == Some(id))
}

/// Finds the extra files of a video. Without another video in its folder, everything in a subtitle
/// folder belongs to it. Otherwise a file must carry the video's name.
fn find(request: &Request) -> Result<Vec<Extra>> {
    let (folder, video, stem) = split(&request.source)?;
    let files = list(folder, false)?;
    let others: Vec<_> = files
        .iter()
        .chain(&request.siblings)
        .filter(|name| *name != video && is_video(name))
        .collect();
    let sole = others.is_empty();
    // A longer name of another video owns its own files, e.g. Film.Part2.en.srt.
    let prefix = format!("{stem}.");
    let longer: Vec<_> = others
        .iter()
        .filter_map(|name| name.rsplit_once('.').map(|(other, _)| format!("{other}.")))
        .filter(|other| other.starts_with(&prefix))
        .collect();
    let mut extras = Vec::new();
    let mut add = |folder: &str, name: &str, suffix: String, preserve_name: bool| {
        let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        if let Some(extension) = extension.filter(|e| request.extensions.contains(e)) {
            extras.push(Extra {
                folder: folder.into(),
                name: name.into(),
                suffix,
                extension,
                preserve_name,
            });
        }
    };
    // `Film.en.srt` keeps `.en`. `Film.srt` has nothing to keep.
    let named = |name: &str| {
        if longer.iter().any(|other| name.starts_with(other)) {
            return None;
        }
        name.strip_prefix(&prefix)
            .map(|rest| rest.rsplit_once('.').map_or("", |(tags, _)| tags))
            .map(|tags| {
                if tags.is_empty() {
                    String::new()
                } else {
                    format!(".{tags}")
                }
            })
    };
    for name in &files {
        if let Some(suffix) = named(name) {
            add("", name, suffix, false);
        } else if request.media == MediaDomain::Movies
            && sole
            && let Some((file_stem, _)) = name.rsplit_once('.')
            && MOVIE_UNASSOCIATED_STEMS.contains(&file_stem.to_ascii_lowercase().as_str())
        {
            add("", name, String::new(), true);
        }
    }
    let loose = |name: &str| {
        tags(
            request.media,
            name.rsplit_once('.').map_or(name, |(s, _)| s),
        )
    };
    for subtitles in list(folder, true)? {
        if !SUBTITLE_FOLDERS.contains(&subtitles.to_ascii_lowercase().as_str()) {
            continue;
        }
        for name in list(&folder.join(&subtitles), false)? {
            if let Some(suffix) = named(&name) {
                add(&subtitles, &name, suffix, false);
            } else if sole {
                add(&subtitles, &name, loose(&name), false);
            }
        }
        for inner in list(&folder.join(&subtitles), true)? {
            if inner == stem {
                let path = format!("{subtitles}/{inner}");
                for name in list(&folder.join(&path), false)? {
                    add(
                        &path,
                        &name,
                        named(&name).unwrap_or_else(|| loose(&name)),
                        false,
                    );
                }
            }
        }
    }
    if extras.len() > MAX_EXTRAS {
        return Err(Error::other("too many extra files"));
    }
    Ok(extras)
}

fn open(dir: &File, name: &str) -> Result<File> {
    let file: File = fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Permissions::empty(),
    )?
    .into();
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(Error::from(ErrorKind::InvalidInput))
    }
}
fn same_file(a: &File, b: &File) -> Result<bool> {
    let (a, b) = (a.metadata()?, b.metadata()?);
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}
fn unchanged(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    let facts = |m: &std::fs::Metadata| (m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec());
    facts(a) == facts(b)
}
fn same_contents(a: &mut File, b: &mut File) -> Result<bool> {
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (vec![0; COMPARE_BYTES], vec![0; COMPARE_BYTES]);
    loop {
        let read = a.read(&mut left)?;
        if read == 0 {
            return Ok(true);
        }
        if let Err(error) = b.read_exact(&mut right[..read]) {
            return if error.kind() == ErrorKind::UnexpectedEof {
                Ok(false)
            } else {
                Err(error)
            };
        }
        if left[..read] != right[..read] {
            return Ok(false);
        }
    }
}
fn copy(from: &File, dir: &File, leaf: &str, temporary: &str, reserve: Option<u64>) -> Result<()> {
    // The import policy checked the space for the video only.
    let size = from.metadata()?.len();
    if let Some(reserve) = reserve {
        let stat = fs::fstatvfs(dir)?;
        if stat.f_bavail.saturating_mul(stat.f_frsize) < size.saturating_add(reserve) {
            return Err(Error::from(ErrorKind::StorageFull));
        }
    }
    match fs::unlinkat(dir, temporary, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    let mut file: File = fs::openat(
        dir,
        temporary,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
        Permissions::from_bits_truncate(0o666),
    )?
    .into();
    let published = (|| {
        let copied = std::io::copy(&mut from.take(size + 1), &mut file)?;
        if copied > size {
            return Err(Error::from(ErrorKind::FileTooLarge));
        }
        file.sync_all()?;
        // Unlike a rename without replacement, a link works on every filesystem that has links.
        match fs::renameat_with(dir, temporary, dir, leaf, RenameFlags::NOREPLACE) {
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {
                fs::linkat(dir, temporary, dir, leaf, AtFlags::empty())?;
                Ok(fs::unlinkat(dir, temporary, AtFlags::empty())?)
            }
            result => Ok(result?),
        }
    })();
    if published.is_err() {
        // The first error matters; a leftover is removed by the next attempt.
        let _ = fs::unlinkat(dir, temporary, AtFlags::empty());
    }
    published
}
/// Puts one file into the library. Returns false when its contents were already there.
fn place(request: &Request, extra: &Extra, library: &File, stem: &str) -> Result<bool> {
    let (folder, _, _) = split(&request.source)?;
    let from = super::fs::directory_io(&folder.join(&extra.folder))?;
    let mut source = open(&from, &extra.name)?;
    if source.metadata()?.len() > MAX_EXTRA_BYTES {
        return Err(Error::from(ErrorKind::FileTooLarge));
    }
    let moving = request.mode == super::Mode::Move;
    let opened = source.metadata()?;
    // Another program may have put a new file here since. That one was not imported, so it stays.
    let retire = || -> Result<()> {
        if moving && unchanged(&opened, &open(&from, &extra.name)?.metadata()?) {
            fs::unlinkat(&from, extra.name.as_str(), AtFlags::empty())?;
            from.sync_all()?;
        }
        Ok(())
    };
    let temporary = format!(".hrrdarr-extra-{}", request.operation);
    for number in 1..=MAX_SAME_NAME {
        let count = if number == 1 {
            String::new()
        } else {
            format!(".{number}")
        };
        let leaf = if extra.preserve_name {
            let base = extra
                .name
                .rsplit_once('.')
                .map_or(extra.name.as_str(), |(s, _)| s);
            format!("{base}{count}.{}", extra.extension)
        } else {
            format!("{stem}{count}{}.{}", extra.suffix, extra.extension)
        };
        match open(library, &leaf) {
            Ok(mut existing) => {
                if same_file(&source, &existing)? {
                    // The same name in the same folder is the file itself, not a second one.
                    if leaf != extra.name || !same_file(&from, library)? {
                        retire()?;
                    }
                    return Ok(false);
                }
                if same_contents(&mut source, &mut existing)? {
                    retire()?;
                    return Ok(false);
                }
                source = open(&from, &extra.name)?;
                continue;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            // A link or a folder has this name.
            Err(_) => continue,
        }
        let direct = match request.mode {
            super::Mode::Copy => Err(Errno::XDEV),
            super::Mode::Hardlink => fs::linkat(
                &from,
                extra.name.as_str(),
                library,
                leaf.as_str(),
                AtFlags::empty(),
            ),
            super::Mode::Move => fs::renameat_with(
                &from,
                extra.name.as_str(),
                library,
                leaf.as_str(),
                RenameFlags::NOREPLACE,
            ),
        };
        match direct {
            Ok(()) => {
                if let Some((chmod, chown)) = &request.permissions {
                    super::fs::post::apply_file_permissions(
                        library,
                        &leaf,
                        chmod,
                        chown.as_deref(),
                        &request.operation,
                    );
                }
                library.sync_all()?;
                from.sync_all()?;
                return Ok(true);
            }
            Err(Errno::EXIST) => continue,
            // The transfer is not possible between these folders, so copy as the video does.
            Err(_) => match copy(&source, library, &leaf, &temporary, request.reserve) {
                Ok(()) => {
                    if let Some((chmod, chown)) = &request.permissions {
                        super::fs::post::apply_file_permissions(
                            library,
                            &leaf,
                            chmod,
                            chown.as_deref(),
                            &request.operation,
                        );
                    }
                    library.sync_all()?;
                    retire()?;
                    return Ok(true);
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    source = open(&from, &extra.name)?;
                }
                Err(error) => return Err(error),
            },
        }
    }
    Err(Error::from(ErrorKind::AlreadyExists))
}

/// Imports the extra files of a committed video. The video is already in the library, so a failure
/// here is logged and does not fail the import.
pub(super) fn follow(request: &Request) {
    let failed = |name: &str, error: Error| {
        eprintln!(
            "event=import_extra_file_failed operation_id={} name={name:?} error={error}",
            request.operation
        );
    };
    let prepared = find(request).and_then(|extras| {
        let (folder, _, stem) = split(&request.destination)?;
        Ok((extras, super::fs::directory_io(folder)?, stem))
    });
    match prepared {
        Ok((extras, library, stem)) => {
            for extra in &extras {
                if let Err(error) = place(request, extra, &library, stem) {
                    failed(&extra.name, error);
                }
            }
        }
        Err(error) => failed("", error),
    }
}

#[cfg(test)]
mod tests;
