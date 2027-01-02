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
            owned::root_with_files(c, parent.into()).await?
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
    if let Err(e) = cleanup_one(db, guard, media, id, file).await {
        eprintln!(
            "event=folder_cleanup_failed owner_id={id} code={}",
            e.code()
        );
    }
}

async fn cleanup_one(
    db: &Database,
    guard: &DeletionGuard,
    media: MediaDomain,
    id: i64,
    file: &str,
) -> Result<()> {
    let c = db.connect().await?;
    let scope = crate::import_policy::domain(media);
    let Some(row) = c
        .query(
            "SELECT id FROM pending_folder_cleanup WHERE media_type=? AND owner_id=? AND path=?",
            params![scope, id, file],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(());
    };
    let job: i64 = row.get(0)?;
    // Leave an interrupted attempt eligible for the same bounded recovery as an I/O error.
    c.execute(
        "UPDATE pending_folder_cleanup SET retry_at=unixepoch()+60 WHERE id=?",
        [job],
    )
    .await?;
    let attempt: Result<()> = async {
        let settings = crate::import_policy::read(&c, media)
            .await
            .map_err(|_| Error::internal())?
            .media_management;
        if !settings.delete_empty_folders {
            return Ok(());
        }
        let title = match title_path(&c, media, id).await {
            Err(e) if e.code() == "not_found" => return Ok(()),
            result => result?,
        };
        validate_path(file)?;
        // A later folder move may already have retired this entire subtree.
        let Some(parent) = Path::new(file).parent().filter(|p| p.starts_with(&title)) else {
            return Ok(());
        };
        let children = parent
            .ancestors()
            .take_while(|p| *p != Path::new(&title))
            .map(Path::to_path_buf)
            .collect();
        prune(guard, &title, children, settings.create_empty_folders).await
    }
    .await;
    attempt?;
    c.execute("DELETE FROM pending_folder_cleanup WHERE id=?", [job])
        .await?;
    Ok(())
}

pub(crate) async fn recover(db: &Database, guard: &DeletionGuard) -> Result<()> {
    let c = db.connect().await?;
    let mut rows=c.query("SELECT media_type,owner_id,path FROM pending_folder_cleanup WHERE retry_at<=unixepoch() ORDER BY retry_at,id LIMIT 16",()).await?;
    let mut jobs = vec![];
    while let Some(r) = rows.next().await? {
        jobs.push((
            MediaDomain::parse(&r.get::<String>(0)?).map_err(|_| Error::internal())?,
            r.get::<i64>(1)?,
            r.get::<String>(2)?,
        ));
    }
    drop(rows);
    for (media, id, file) in jobs {
        after_removal(db, guard, media, id, &file).await;
    }
    Ok(())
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

#[tokio::test]
async fn media_management_shared_root_checks_sibling_files_and_legacy_paths() {
    let db = libsql::Builder::new_local(":memory:")
        .build()
        .await
        .unwrap();
    let c = db.connect().unwrap();
    c.execute_batch(
        "CREATE TABLE root_folders(path,media_type);
      CREATE TABLE episode_files(path); CREATE TABLE movie_files(path);
      CREATE TABLE series(id,path); CREATE TABLE movies(id,path);
      INSERT INTO root_folders VALUES('/lib','tv'),('/lib','movies');
      INSERT INTO movie_files VALUES('/lib/Film/raw.mkv');
      INSERT INTO movies VALUES(1,'/lib//Film///');",
    )
    .await
    .unwrap();
    assert!(
        owned::library_root(&c, MediaDomain::Tv, "/lib/New")
            .await
            .unwrap()
            .unwrap()
            .has_files
    );
    for (path, blocked) in [
        ("/lib", true),
        ("/lib/Film", true),
        ("/lib/Film/extras", true),
        ("/lib/Film2", false),
    ] {
        assert_eq!(
            crate::naming::plan::folder_destination_in_use(&c, path, Some(1), None)
                .await
                .unwrap(),
            blocked
        );
    }
}
