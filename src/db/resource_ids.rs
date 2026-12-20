//! Catalog rows expose their native integer primary keys to clients. Allocate
//! under the writer's lock and keep the three maxima as separate index probes.
use libsql::Connection;

fn high_water_sql(table: &'static str) -> String {
    format!(
        "max(0, coalesce((SELECT max(id) FROM {table}), 0),
                coalesce((SELECT max(destination_id) FROM snapshot_mappings
                          WHERE destination_table = '{table}'), 0),
                coalesce((SELECT high_water FROM retired_resource_ids
                          WHERE resource = '{table}'), 0))"
    )
}

/// Profile writers check the result against their existing domain limits.
pub(crate) async fn high_water(
    conn: &Connection,
    table: &'static str,
) -> Result<i64, libsql::Error> {
    super::scalar(conn, &format!("SELECT {}", high_water_sql(table))).await
}

/// Build one statement so bulk additions need no extra database round trip.
/// Only pass code-defined identifiers and SQL placeholders. Bind all input data.
pub(crate) fn insert_sql(table: &'static str, columns: &str, values: &str) -> String {
    let previous = high_water_sql(table);
    format!("INSERT INTO {table}(id,{columns}) VALUES({previous} + 1,{values})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{
        Database, Error, MIGRATIONS,
        published_prefix_tests::{Scratch, seed_lineage},
    };

    #[tokio::test]
    async fn retirement_covers_upgraded_files_credits_and_collections() -> Result<(), Error> {
        let root = Scratch::new();
        let path = root.0.join("db");
        {
            // Legacy filename gaps mean the 0151 suffix differs from its ledger ordinal.
            let prior = MIGRATIONS
                .iter()
                .position(|(name, _)| *name == "retired_resource_ids")
                .unwrap();
            let (_raw, c) = seed_lineage(&path, MIGRATIONS, prior).await?;
            assert_eq!(
                super::super::scalar(
                    &c,
                    "SELECT count(*) FROM sqlite_schema WHERE name='retired_resource_ids'"
                )
                .await?,
                0
            );
            c.execute_batch(
                "INSERT INTO series(id,title,path) VALUES(1,'TV','/tv/TV');
                 INSERT INTO seasons(series_id,number) VALUES(1,1);
                 INSERT INTO episode_files(id,series_id,path) VALUES(11,1,'/tv/TV/one.mkv');
                 INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)
                     VALUES(15,1,1,1,'First',11),(12,1,1,2,'Second',11);
                 INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(21,1,'Film'),(22,2,'Catalog');
                 INSERT INTO movies(id,metadata_id,path) VALUES(1,21,'/films/Film');
                 INSERT INTO movie_files(id,movie_id,path) VALUES(23,1,'/films/Film/one.mkv');
                 INSERT INTO movie_collections(id,tmdb_id,title) VALUES(24,1,'Films');
                 INSERT INTO movie_credits(id,metadata_id,credit_tmdb_id,person_tmdb_id,person_name,credit_order,credit_type)
                     VALUES(25,22,'credit',1,'Actor',0,'cast');",
            )
            .await?;
        }
        {
            let db = Database::open_local(&path).await?;
            let c = db.connect().await?;
            let tx = c.transaction().await?;
            tx.execute("DELETE FROM movie_metadata WHERE id=22", ())
                .await?;
            // Cascaded credit deletion and its retirement must roll back together.
            assert_eq!(
                super::super::scalar(&tx, "SELECT count(*) FROM retired_resource_ids").await?,
                2
            );
            tx.rollback().await?;
            assert_eq!(
                super::super::scalar(&c, "SELECT count(*) FROM retired_resource_ids").await?,
                0
            );
            c.execute_batch(
                "DELETE FROM episodes WHERE id=15;
                 DELETE FROM episodes WHERE id=12;
                 DELETE FROM episode_files;
                 DELETE FROM movie_files;
                 DELETE FROM movie_metadata WHERE id=22;
                 DELETE FROM movie_collections;",
            )
            .await?;
        }

        let db = Database::open_local(&path).await?;
        let c = db.connect().await?;
        for (table, columns, values, expected) in [
            (
                "episodes",
                "series_id,season,number,title",
                "1,1,3,'New'",
                16,
            ),
            ("episode_files", "series_id,path", "1,'/tv/TV/new.mkv'", 12),
            (
                "movie_files",
                "movie_id,path",
                "1,'/films/Film/new.mkv'",
                24,
            ),
            ("movie_metadata", "tmdb_id,title", "3,'New film'", 23),
            ("movie_collections", "tmdb_id,title", "2,'New films'", 25),
            (
                "movie_credits",
                "metadata_id,credit_tmdb_id,person_tmdb_id,person_name,credit_order,credit_type",
                "21,'new',2,'New actor',0,'cast'",
                26,
            ),
        ] {
            c.execute(&insert_sql(table, columns, values), ()).await?;
            assert_eq!(c.last_insert_rowid(), expected, "{table}");
        }
        Ok(())
    }
}
