//! Folder maintenance runs separately from media reconciliation. Never create a library root,
//! remove a nonempty directory, or cross another title's boundary.
use super::*;
use crate::api::MediaDomain;
use std::path::{Path, PathBuf};

pub(crate) async fn maintain(
    db: &Arc<Database>,
    c: &Connection,
    media: MediaDomain,
    id: i64,
    children: Option<Vec<PathBuf>>,
) -> Result<()> {
    let policy = crate::import_policy::read(c, media)
        .await
        .map_err(|_| Error::internal())?;
    let settings = &policy.media_management;
    if (children.is_some() && !settings.delete_empty_folders)
        || (children.is_none() && !settings.create_empty_folders)
    {
        return Ok(());
    }
    let guard = acquire_deletion_guard(db, "folder_maintenance")?;
    let title = title_path(c, media, id).await?;
    if let Some(children) = children {
        return prune(&guard, &title, children, settings.create_empty_folders).await;
    }
    let library = match owned::library_root(c, media, &title).await? {
        Some(lib) => lib,
        None => {
            let parent = Path::new(&title)
                .parent()
                .and_then(Path::to_str)
                .filter(|p| *p != "/")
                .ok_or_else(Error::internal)?;
            let table = if media == MediaDomain::Tv {
                "episode_files"
            } else {
                "movie_files"
            };
            let has_files = c
                .query(
                    &format!(
                        "SELECT 1 FROM {table} WHERE substr(path,1,length(?1)+1)=?1||'/' LIMIT 1"
                    ),
                    [parent],
                )
                .await?
                .next()
                .await?
                .is_some();
            owned::LibraryRoot {
                path: parent.into(),
                has_files,
            }
        }
    };
    guard
        .run_blocking(move || {
            if fs::directory_io(Path::new(&title)).is_err() {
                fs::create_title_folder(&library, &title)?;
                if policy.set_permissions_linux {
                    fs::post::apply_created_folder_permissions(
                        &library.path,
                        &title,
                        &policy.chmod_folder,
                        policy.chown_group.as_deref(),
                    );
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::internal())?
}

async fn title_path(c: &Connection, media: MediaDomain, id: i64) -> Result<String> {
    let (table, series, movie) = match media {
        MediaDomain::Tv => ("series", Some(id), None),
        MediaDomain::Movies => ("movies", None, Some(id)),
    };
    let title: String = c
        .query(&format!("SELECT path FROM {table} WHERE id=?"), [id])
        .await?
        .next()
        .await?
        .ok_or_else(Error::missing)?
        .get(0)?;
    validate_path(&title)?;
    let protected = c.query(
        "SELECT 1 FROM (SELECT path FROM root_folders UNION ALL SELECT path FROM recycle_bin_settings)
         WHERE rtrim(path,'/')=?1 OR substr(path,1,length(?1)+1)=?1||'/' LIMIT 1",
        [title.as_str()]
    ).await?.next().await?.is_some();
    if title == "/"
        || protected
        || crate::naming::plan::folder_destination_in_use(c, &title, series, movie).await?
    {
        return Err(Error::conflict(
            "unsafe_folder",
            "Title overlaps another library boundary",
        ));
    }
    Ok(title)
}

pub(crate) async fn after_removal(
    db: &Database,
    guard: &DeletionGuard,
    media: MediaDomain,
    id: i64,
    file: &str,
) {
    let outcome: Result<()> = async {
        let c = db.connect().await?;
        let settings = crate::import_policy::read(&c, media)
            .await
            .map_err(|_| Error::internal())?
            .media_management;
        if !settings.delete_empty_folders {
            return Ok(());
        }
        let title = title_path(&c, media, id).await?;
        validate_path(file)?;
        let parent = Path::new(file)
            .parent()
            .filter(|p| p.starts_with(&title))
            .ok_or_else(Error::internal)?;
        let children = parent
            .ancestors()
            .take_while(|p| *p != Path::new(&title))
            .map(Path::to_path_buf)
            .collect();
        prune(guard, &title, children, settings.create_empty_folders).await
    }
    .await;
    if let Err(e) = outcome {
        eprintln!(
            "event=folder_cleanup_failed owner_id={id} code={}",
            e.code()
        )
    }
}

async fn prune(
    guard: &DeletionGuard,
    title: &str,
    mut children: Vec<PathBuf>,
    keep_title: bool,
) -> Result<()> {
    let title = PathBuf::from(title);
    if !keep_title {
        children.push(title.clone())
    }
    guard
        .run_blocking(move || {
            for path in children {
                if !path.starts_with(&title) {
                    continue;
                }
                let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                    continue;
                };
                let dir = match fs::directory_io(parent) {
                    Ok(dir) => dir,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => return Err(Error::internal()),
                };
                match rustix::fs::unlinkat(&dir, name, rustix::fs::AtFlags::REMOVEDIR) {
                    Ok(()) | Err(rustix::io::Errno::NOTEMPTY | rustix::io::Errno::NOENT) => (),
                    Err(_) => return Err(Error::internal()),
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::internal())?
}
