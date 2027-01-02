//! Stage into a private, unpublished directory owned by the update lifecycle.
//! A failed attempt leaves its workspace to that lifecycle for cleanup.
use super::{
    ARTIFACT_LIMIT, Checked, Manifest, Source, file, matches_digest, validate_web, vite_asset,
};
use flate2::bufread::GzDecoder;
use rustix::fs::{self, AtFlags, Mode, OFlags};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek},
    os::unix::fs::MetadataExt,
    path::Path,
};

const BAD_STAGE: &str = "Cannot prepare a private, empty release stage.";
const BAD_BUNDLE: &str = "Cannot stage a complete, safe browser bundle.";
const MAX_ENTRIES: usize = 4096;
const MAX_INDEX_BYTES: u64 = 1024 * 1024;
const MAX_PATH_BYTES: usize = 255;
const TAR_BLOCK: usize = 512;

impl Source {
    pub(super) fn stage(&self, destination: &Path, manifest: &Manifest) -> Checked<()> {
        let source = self.open_directory()?;
        let stage = private_stage(destination).map_err(|_| BAD_STAGE)?;
        let binary = copy_artifact(&source, &stage, "hrrdarr", &manifest.binary_sha256)
            .map_err(|_| "Cannot stage the verified application binary.")?;
        let bundle = copy_artifact(&source, &stage, "web.tar.gz", &manifest.web_sha256)
            .map_err(|_| "Cannot stage the verified browser archive.")?;
        // Decode the verified descriptor. The compressed copy never becomes public.
        fs::unlinkat(&stage, "web.tar.gz", AtFlags::empty()).map_err(|_| BAD_STAGE)?;
        unpack(&stage, bundle).map_err(|_| BAD_BUNDLE)?;
        validate_web(&destination.join("web")).map_err(|_| BAD_BUNDLE)?;
        // No executable is made available until both payloads have passed validation.
        fs::fchmod(&binary, Mode::RWXU).map_err(|_| BAD_STAGE)?;
        binary
            .sync_all()
            .and_then(|_| stage.sync_all())
            .map_err(|_| BAD_STAGE)
    }
}

fn private_stage(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let dir = crate::import::filesystem_directory(path)?;
    let metadata = dir.metadata()?;
    if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    for entry in fs::Dir::read_from(&dir)? {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
    }
    Ok(dir)
}

fn create(parent: &File, name: &str) -> io::Result<File> {
    Ok(fs::openat(
        parent,
        name,
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?
    .into())
}

fn copy_artifact(source: &File, stage: &File, name: &str, digest: &str) -> io::Result<File> {
    let input = file(source, name, ARTIFACT_LIMIT).ok_or(io::ErrorKind::InvalidData)?;
    let mut out = create(stage, name)?;
    let copied = io::copy(&mut input.take(ARTIFACT_LIMIT + 1), &mut out)?;
    if !(1..=ARTIFACT_LIMIT).contains(&copied) || !matches_digest(stage, name, digest) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    out.rewind()?;
    Ok(out)
}

fn subdirectory(parent: &File, name: &str) -> io::Result<File> {
    fs::mkdirat(parent, name, Mode::RWXU)?;
    Ok(fs::openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?
    .into())
}

fn unpack(stage: &File, bundle: File) -> io::Result<()> {
    let web = subdirectory(stage, "web")?;
    let assets = subdirectory(&web, "assets")?;
    let decoded = GzDecoder::new(BufReader::new(bundle)).take(ARTIFACT_LIMIT + 1);
    let mut archive = tar::Archive::new(decoded);
    let mut prefixed = None;
    let mut directories = [false; 2];
    // Raw iteration exposes PAX, sparse and GNU extension records to the same
    // allowlist before the tar reader can allocate or apply their metadata.
    for (index, entry) in archive.entries()?.raw(true).enumerate() {
        let mut entry = entry?;
        let header = entry.header();
        let raw = header.path_bytes();
        if index >= MAX_ENTRIES || raw.len() > MAX_PATH_BYTES || header.link_name_bytes().is_some()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let path = std::str::from_utf8(&raw).map_err(|_| io::ErrorKind::InvalidData)?;
        let kind = header.entry_type();
        let size = entry.size();
        let path = if kind.is_dir() {
            path.strip_suffix('/').unwrap_or(path)
        } else {
            path
        };
        let wrapped = path == "web" || path.starts_with("web/");
        if *prefixed.get_or_insert(wrapped) != wrapped {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let relative = path.strip_prefix("web/").unwrap_or(path);
        if kind.is_dir() && size == 0 {
            let slot = match relative {
                "web" if path == "web" => 0,
                "assets" => 1,
                _ => return Err(io::ErrorKind::InvalidData.into()),
            };
            if std::mem::replace(&mut directories[slot], true) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            continue;
        }
        if !kind.is_file() || !(1..=ARTIFACT_LIMIT).contains(&size) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut out = if relative == "index.html" && size <= MAX_INDEX_BYTES {
            create(&web, "index.html")?
        } else if let Some(name) = relative
            .strip_prefix("assets/")
            .filter(|name| vite_asset(name))
        {
            create(&assets, name)?
        } else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if io::copy(&mut entry, &mut out)? != size {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        out.sync_all()?;
    }
    // tar stops after one zero block. Require the second, drain through gzip
    // CRC/length validation and reject another archive or trailing payload.
    let mut tail = archive.into_inner();
    let mut padding = 0;
    let mut bytes = [0; 8192];
    loop {
        let n = tail.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        if bytes[..n].iter().any(|&b| b != 0) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        padding += n;
    }
    if tail.limit() == 0
        || padding < TAR_BLOCK
        || !padding.is_multiple_of(TAR_BLOCK)
        || !tail.into_inner().into_inner().fill_buf()?.is_empty()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    assets.sync_all()?;
    web.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use ring::digest;
    use std::{
        fs as disk,
        io::Write,
        os::unix::fs::{DirBuilderExt, symlink},
        path::PathBuf,
    };
    use tar::EntryType;

    const BINARY: &[u8] = b"test binary";
    const HTML: &[u8] =
        br#"<script src="/assets/app-12345678.js"></script><link href='/assets/app-87654321.css'>"#;

    struct Fixture(PathBuf, Source);
    impl Drop for Fixture {
        fn drop(&mut self) {
            disk::remove_dir_all(&self.0).unwrap();
        }
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("hrrdarr-stage-{}", uuid::Uuid::new_v4()));
            let source = Source {
                feed: None,
                directory: root.join("source"),
                database: root.join("data/db"),
                channel: "stable".into(),
                key: [0; 32],
            };
            disk::create_dir_all(&source.directory).unwrap();
            disk::create_dir(root.join("data")).unwrap();
            disk::write(&source.database, b"old database").unwrap();
            Self(root, source)
        }

        fn prepare(&self, web: &[u8]) -> (PathBuf, Manifest) {
            let stage = self.0.join(uuid::Uuid::new_v4().to_string());
            disk::DirBuilder::new().mode(0o700).create(&stage).unwrap();
            disk::write(self.1.directory.join("hrrdarr"), BINARY).unwrap();
            disk::write(self.1.directory.join("web.tar.gz"), web).unwrap();
            let sha = |bytes: &[u8]| {
                digest::digest(&digest::SHA256, bytes)
                    .as_ref()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            };
            (
                stage,
                Manifest {
                    product: "hrrdarr".into(),
                    format: 1,
                    channel: "stable".into(),
                    target: super::super::platform(),
                    version: "1.0.0".into(),
                    binary_sha256: sha(BINARY),
                    web_sha256: sha(web),
                    release_date: None,
                    changes: None,
                },
            )
        }
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut out = GzEncoder::new(Vec::new(), Compression::fast());
        out.write_all(bytes).unwrap();
        out.finish().unwrap()
    }

    fn bundle(prefix: &str, extra: Option<(&str, EntryType)>) -> Vec<u8> {
        let mut archive = tar::Builder::new(Vec::new());
        let mut append = |name: &str, kind: EntryType, data: &[u8]| {
            let mut header = tar::Header::new_gnu();
            // Raw fixture names exercise cases the producer normally rejects.
            header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            header.set_entry_type(kind);
            header.set_size(data.len() as u64);
            header.set_mode(0o777);
            header.set_cksum();
            archive.append(&header, data).unwrap();
        };
        if !prefix.is_empty() {
            append(prefix, EntryType::Directory, b"");
        }
        append(&format!("{prefix}assets/"), EntryType::Directory, b"");
        for (name, data) in [
            ("index.html", HTML),
            ("assets/app-12345678.js", b"js"),
            ("assets/app-87654321.css", b"css"),
        ] {
            append(&format!("{prefix}{name}"), EntryType::Regular, data);
        }
        if let Some((name, kind)) = extra {
            append(name, kind, b"x");
        }
        archive.into_inner().unwrap()
    }

    #[test]
    fn stage_only_verified_binary_and_matching_private_vite_assets() {
        let f = Fixture::new();
        for prefix in ["", "web/"] {
            let (stage, manifest) = f.prepare(&gzip(&bundle(prefix, None)));
            f.1.stage(&stage, &manifest).unwrap();
            assert_eq!(disk::read_dir(&stage).unwrap().count(), 2);
            for (name, data, mode) in [
                ("hrrdarr", BINARY, 0o700),
                ("web/index.html", HTML, 0o600),
                ("web/assets/app-12345678.js", b"js", 0o600),
                ("web/assets/app-87654321.css", b"css", 0o600),
            ] {
                let path = stage.join(name);
                assert_eq!(disk::read(&path).unwrap(), data);
                assert_eq!(disk::metadata(path).unwrap().mode() & 0o777, mode);
            }
            assert_eq!(f.1.stage(&stage, &manifest), Err(BAD_STAGE), "no overwrite");
        }
    }

    #[test]
    fn stage_rechecks_copies_and_rejects_redirected_sources_and_destinations() {
        let f = Fixture::new();
        let web = gzip(&bundle("", None));
        for name in ["hrrdarr", "web.tar.gz"] {
            let (stage, manifest) = f.prepare(&web);
            disk::write(f.1.directory.join(name), b"changed after check").unwrap();
            assert!(f.1.stage(&stage, &manifest).is_err());
            assert_eq!(
                disk::metadata(stage.join("hrrdarr")).unwrap().mode() & 0o111,
                0
            );
        }
        let (stage, manifest) = f.prepare(&web);
        let redirect = f.0.join("redirect");
        symlink(&stage, &redirect).unwrap();
        assert_eq!(f.1.stage(&redirect, &manifest), Err(BAD_STAGE));
        let public = f.0.join("public");
        disk::create_dir(&public).unwrap();
        fs::fchmod(File::open(&public).unwrap(), Mode::RWXU | Mode::RGRP).unwrap();
        assert_eq!(f.1.stage(&public, &manifest), Err(BAD_STAGE));
        let archive = f.1.directory.join("web.tar.gz");
        disk::rename(&archive, f.0.join("archive")).unwrap();
        symlink("../archive", archive).unwrap();
        assert!(f.1.stage(&stage, &manifest).is_err());
        assert!(!stage.join("web").exists());
    }

    #[test]
    fn stage_rejects_unsafe_records_invalid_terminators_and_extra_payloads() {
        let f = Fixture::new();
        let reject = |input: &[u8]| {
            let (stage, manifest) = f.prepare(input);
            assert_eq!(f.1.stage(&stage, &manifest), Err(BAD_BUNDLE));
            assert_eq!(
                disk::metadata(stage.join("hrrdarr")).unwrap().mode() & 0o111,
                0
            );
        };
        for (path, kind) in [
            ("../outside", EntryType::Regular),
            ("assets/nested/app-12345678.js", EntryType::Regular),
            ("assets/plain.js", EntryType::Regular),
            ("assets/extra-12345678.js", EntryType::Symlink),
            ("assets/extra-12345678.js", EntryType::Link),
            ("assets/extra-12345678.js", EntryType::Fifo),
            ("assets/extra-12345678.js", EntryType::XHeader),
            ("index.html", EntryType::Regular),
            ("web/assets/mixed-12345678.js", EntryType::Regular),
        ] {
            reject(&gzip(&bundle("", Some((path, kind)))));
        }
        assert!(!f.0.join("outside").exists());
        let mut raw = bundle("", None);
        let mut missing_script = raw.clone();
        let reference = b"/assets/app-12345678.js";
        let pos = missing_script
            .windows(reference.len())
            .position(|s| s == reference)
            .unwrap();
        missing_script[pos + b"/assets/app-".len()] = b'9';
        reject(&gzip(&missing_script));
        let mut oversized = tar::Header::new_gnu();
        oversized.set_path("index.html").unwrap();
        oversized.set_size(MAX_INDEX_BYTES + 1);
        oversized.set_cksum();
        reject(&gzip(oversized.as_bytes()));
        let mut bad_header = raw.clone();
        bad_header[0] ^= 1;
        reject(&gzip(&bad_header));
        reject(&gzip(&raw[..raw.len() - TAR_BLOCK]));
        let gz = gzip(&raw);
        reject(&gz[..gz.len() - 1]);
        reject(&[gz.as_slice(), gz.as_slice()].concat());
        let mut corrupt = gz;
        let crc = corrupt.len() - 8;
        corrupt[crc] ^= 1;
        reject(&corrupt);
        raw.push(1);
        reject(&gzip(&raw));
    }
}
