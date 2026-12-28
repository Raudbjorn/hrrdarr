-- Keep every predecessor row, including capacity fixtures. Exclude only
-- registrations added after the shared 0053 through 0057 registry.
WHERE check_key NOT IN (
    'recycle_bin', -- 0060
    'root_folder','collection_root_folder','mount_read_only', -- 0080
    'jackett_all','import_list_root','slack_url', -- 0127
    'notification_status','import_list_status', -- 0129
    'app_data_location','allowed_hosts','ptp_old_settings','movie_folder_naming', -- 0136
    'api_key','download_client_automatic_removal','download_client_sorting','package_message',
    'update','proxy','system_time','oidc','sqlite_version','release_branch','password_reset_token', -- 0153
    'season_folder_naming' -- 0181
)
