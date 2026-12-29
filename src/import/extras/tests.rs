use super::*;
use crate::import::Mode;

struct Folder(std::path::PathBuf);
impl Folder {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-extras-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(path.join("library")).unwrap();
        Self(path)
    }
    fn write(&self, name: &str, contents: &str) {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
    /// Every file below a folder with its contents, sorted.
    fn files(&self, folder: &str) -> Vec<(String, String)> {
        let root = self.0.join(folder);
        let mut found = Vec::new();
        let mut open = vec![root.clone()];
        while let Some(dir) = open.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    open.push(path);
                } else {
                    found.push((
                        path.strip_prefix(&root).unwrap().to_str().unwrap().into(),
                        std::fs::read_to_string(&path).unwrap(),
                    ));
                }
            }
        }
        found.sort();
        found
    }
    fn names(&self, folder: &str) -> Vec<String> {
        self.files(folder)
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }
    fn request(&self, source: &str, mode: Mode) -> Request {
        let path = |name: &str| self.0.join(name).to_str().unwrap().to_owned();
        Request {
            media: MediaDomain::Movies,
            source: path(source),
            destination: path("library/Film (2008).mkv"),
            mode,
            extensions: vec!["srt".into(), "sub".into()],
            siblings: Vec::new(),
            reserve: None,
            operation: "test".into(),
            permissions: None,
        }
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn language_and_flag_tags_come_from_the_end_of_the_name() {
    for (name, expected) in [
        ("2_English", ".en"),
        ("English (SDH)", ".en.sdh"),
        ("ger", ".ger"),
        ("Film.2008.en.forced", ".en.forced"),
        ("It.Follows.2014", ""),
        ("Film", ""),
    ] {
        assert_eq!(tags(MediaDomain::Movies, name), expected, "{name}");
    }
}

#[test]
fn extra_files_take_the_name_of_the_video_in_every_mode() {
    for mode in [Mode::Copy, Mode::Hardlink, Mode::Move] {
        let f = Folder::new();
        f.write("job/film.mkv", "video");
        f.write("job/film.en.forced.srt", "forced");
        f.write("job/film.SRT", "plain");
        f.write("job/film.nfo", "metadata");
        f.write("job/other.srt", "unrelated");
        f.write("job/Subs/2_English.srt", "english");
        f.write("job/Subs/3_English.srt", "second english");
        let request = f.request("job/film.mkv", mode);
        let expected = [
            ("Film (2008).2.en.srt", "second english"),
            ("Film (2008).en.forced.srt", "forced"),
            ("Film (2008).en.srt", "english"),
            ("Film (2008).srt", "plain"),
        ]
        .map(|(name, contents)| (name.to_owned(), contents.to_owned()));
        // A second run is what happens after a restart.
        for _ in 0..2 {
            follow(&request);
            assert_eq!(f.files("library"), expected);
        }
        let left = f.names("job");
        if mode == Mode::Move {
            assert_eq!(left, ["film.mkv", "film.nfo", "other.srt"]);
        } else {
            assert_eq!(left.len(), 7);
        }
        let inode = |name: &str| std::fs::metadata(f.0.join(name)).unwrap().ino();
        if mode != Mode::Move {
            assert_eq!(
                inode("job/film.SRT") == inode("library/Film (2008).srt"),
                mode == Mode::Hardlink
            );
        }
    }
}

#[test]
fn an_interrupted_run_finishes_and_library_files_are_never_replaced() {
    let f = Folder::new();
    f.write("job/film.mkv", "video");
    f.write("job/film.en.srt", "new");
    f.write("job/film.is.srt", "same");
    f.write("library/Film (2008).en.srt", "mine");
    f.write("library/Film (2008).is.srt", "same");
    // Left behind by a copy that was cut off.
    f.write("library/.hrrdarr-extra-test", "par");
    std::os::unix::fs::symlink("/etc/hostname", f.0.join("job/film.de.srt")).unwrap();
    let mut request = f.request("job/film.mkv", Mode::Copy);
    follow(&request);
    let expected = [
        ("Film (2008).2.en.srt", "new"),
        ("Film (2008).en.srt", "mine"),
        ("Film (2008).is.srt", "same"),
    ]
    .map(|(name, contents)| (name.to_owned(), contents.to_owned()));
    assert_eq!(f.files("library"), expected);
    request.mode = Mode::Move;
    follow(&request);
    assert_eq!(f.files("library"), expected);
    assert_eq!(f.names("job"), ["film.de.srt", "film.mkv"]);
}

#[test]
fn a_video_in_a_shared_folder_only_takes_files_with_its_name() {
    let f = Folder::new();
    f.write("pack/Show.S01E01.mkv", "one");
    f.write("pack/Show.S01E01.en.srt", "one");
    f.write("pack/Show.S01E01.Extended.mkv", "longer");
    f.write("pack/Show.S01E01.Extended.en.srt", "longer");
    f.write("pack/Subs/English.srt", "whose?");
    f.write("pack/Subs/Show.S01E01/2_English.srt", "nested");
    let mut request = f.request("pack/Show.S01E01.mkv", Mode::Copy);
    let expected = ["Film (2008).2.en.srt", "Film (2008).en.srt"];
    follow(&request);
    assert_eq!(f.names("library"), expected);
    // The other episodes of a pack may have been moved away already.
    std::fs::remove_file(f.0.join("pack/Show.S01E01.Extended.mkv")).unwrap();
    request.siblings = vec!["Show.S01E01.Extended.mkv".into()];
    follow(&request);
    assert_eq!(f.names("library"), expected);
}

#[test]
fn a_file_that_is_already_in_place_is_not_removed() {
    let f = Folder::new();
    f.write("library/Film (2008).mkv", "video");
    f.write("library/Film (2008).en.srt", "kept");
    follow(&f.request("library/Film (2008).mkv", Mode::Move));
    assert_eq!(
        f.names("library"),
        ["Film (2008).en.srt", "Film (2008).mkv"]
    );
}

#[test]
fn a_copy_leaves_the_reserved_space_free() {
    let f = Folder::new();
    f.write("Film.mkv", "video");
    f.write("Film.srt", "text");
    f.write("library/Film (2008).mkv", "video");
    let mut request = f.request("Film.mkv", Mode::Copy);
    request.reserve = Some(u64::MAX);
    follow(&request);
    assert_eq!(f.names("library"), ["Film (2008).mkv"]);
    request.reserve = Some(0);
    follow(&request);
    assert_eq!(f.names("library"), ["Film (2008).mkv", "Film (2008).srt"]);
}

#[test]
fn a_file_that_replaced_the_imported_one_is_told_apart() {
    let f = Folder::new();
    f.write("Film.srt", "text");
    let facts = || std::fs::metadata(f.0.join("Film.srt")).unwrap();
    let opened = facts();
    assert!(unchanged(&opened, &facts()));
    f.write("other", "text");
    std::fs::rename(f.0.join("other"), f.0.join("Film.srt")).unwrap();
    assert!(!unchanged(&opened, &facts()));
}

#[test]
fn movie_imports_carry_unassociated_movie_level_metadata_and_artwork() {
    let f = Folder::new();
    f.write("job/film.mkv", "video");
    f.write("job/movie.nfo", "<movie/>");
    f.write("job/poster.jpg", "jpg-bytes");
    f.write("job/fanart.jpg", "fanart-bytes");
    f.write("job/other.nfo", "ignored");
    let mut request = f.request("job/film.mkv", Mode::Copy);
    request.extensions = vec!["nfo".into(), "jpg".into()];
    follow(&request);
    assert_eq!(
        f.files("library"),
        vec![
            ("fanart.jpg".into(), "fanart-bytes".into()),
            ("movie.nfo".into(), "<movie/>".into()),
            ("poster.jpg".into(), "jpg-bytes".into()),
        ]
    );
}
