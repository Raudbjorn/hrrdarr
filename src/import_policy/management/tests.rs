use super::*;
use crate::import_policy::{self, PolicyUpdate};
use serde_json::json;

#[test]
fn media_management_pack_threshold_counts_episodes_not_files() {
    let mut settings = MediaManagement::defaults(MediaDomain::Tv);
    assert!(!settings.accepts_pack(3, 4));
    assert!(settings.accepts_pack(4, 4));
    for (mode, minimum) in [
        (SeasonPackUpgrade::Any, 1),
        (SeasonPackUpgrade::Threshold, 3),
    ] {
        if let MediaManagementScope::Tv {
            season_pack_upgrade,
            season_pack_upgrade_threshold,
            ..
        } = &mut settings.scope
        {
            *season_pack_upgrade = mode;
            *season_pack_upgrade_threshold = 62.5;
        }
        assert!(!settings.accepts_pack(minimum - 1, 4));
        assert!(settings.accepts_pack(minimum, 4));
    }
}

#[tokio::test]
async fn media_management_round_trip_keeps_legacy_updates_sparse_and_domain_scoped() {
    let dir = std::env::temp_dir().join(format!("hrrdarr-management-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    {
        let db = crate::db::Database::open_local(dir.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        let tv = MediaDomain::Tv;
        let mut payload = json!({
            "revision":1,"skip_free_space_check_when_importing":false,"minimum_free_space_mib":100,
            "download_client_working_folders":"_UNPACK_","use_hardlinks":true,"import_extra_files":false,"extra_file_extensions":"srt",
            "media_management":{
                "create_empty_folders":true,"delete_empty_folders":true,"rescan_after_refresh":"after_manual",
                "enable_media_info":false,"use_script_import":true,"script_import_path":"/opt/import",
                "scope":{"media_type":"tv","episode_title_required":"bulk_season_releases","skip_free_space_check_when_grabbing":true,
                "user_rejected_extensions":".iso,foo","season_pack_upgrade":"threshold","season_pack_upgrade_threshold":62.5}
            }
        });
        let update: PolicyUpdate = serde_json::from_value(payload.clone()).unwrap();
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await
            .unwrap();
        assert!(
            import_policy::set_full(&tx, MediaDomain::Movies, &update, true)
                .await
                .is_err()
        );
        import_policy::set_full(&tx, tv, &update, true)
            .await
            .unwrap();
        assert!(
            import_policy::set_full(&tx, tv, &update, true)
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        let expected = payload
            .as_object_mut()
            .unwrap()
            .remove("media_management")
            .unwrap();
        payload["revision"] = json!(2);
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await
            .unwrap();
        import_policy::set_full(&tx, tv, &serde_json::from_value(payload).unwrap(), true)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let settings = import_policy::read(&c, tv).await.unwrap().media_management;
        assert_eq!(serde_json::to_value(&settings).unwrap(), expected);
        assert!(settings.skip_grab_space());
        assert!(!settings.enable_media_info);
        let extensions: String = c
            .query("SELECT extensions FROM tv_rejected_extensions", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(extensions, ".iso,foo");
        let movies = import_policy::read(&c, MediaDomain::Movies).await.unwrap();
        assert!(!movies.media_management.skip_grab_space());
        assert!(movies.media_management.enable_media_info);
        let mut invalid = expected;
        invalid["scope"]["season_pack_upgrade_threshold"] = json!(100.1);
        assert!(
            serde_json::from_value::<MediaManagement>(invalid)
                .unwrap()
                .validate(tv)
                .is_err()
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn media_management_rejects_dotfiles_like_manual_admission() {
    let mut settings = MediaManagement::defaults(MediaDomain::Tv);
    if let MediaManagementScope::Tv {
        user_rejected_extensions,
        ..
    } = &mut settings.scope
    {
        *user_rejected_extensions = " .flv, zip".into();
    }
    for source in ["/downloads/.FLV", "/downloads/video.flv"] {
        assert!(settings.rejects_extension(source));
    }
    assert!(!settings.rejects_extension("/downloads/.flv/video.mkv"));
}
