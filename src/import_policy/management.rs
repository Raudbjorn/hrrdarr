use super::{MediaDomain, Result, invalid};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MediaManagement {
    pub create_empty_folders: bool,
    pub delete_empty_folders: bool,
    pub rescan_after_refresh: RescanAfterRefresh,
    pub enable_media_info: bool,
    pub use_script_import: bool,
    pub script_import_path: String,
    pub scope: MediaManagementScope,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "media_type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaManagementScope {
    Tv {
        episode_title_required: EpisodeTitleRequired,
        skip_free_space_check_when_grabbing: bool,
        #[serde(default)]
        user_rejected_extensions: String,
        season_pack_upgrade: SeasonPackUpgrade,
        season_pack_upgrade_threshold: f64,
    },
    Movies {
        auto_rename_folders: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum RescanAfterRefresh {
    Always,
    AfterManual,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum EpisodeTitleRequired {
    Always,
    BulkSeasonReleases,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum SeasonPackUpgrade {
    All,
    Threshold,
    Any,
}

impl MediaManagement {
    pub(super) fn defaults(media: MediaDomain) -> Self {
        Self {
            create_empty_folders: false,
            delete_empty_folders: false,
            rescan_after_refresh: RescanAfterRefresh::Always,
            enable_media_info: true,
            use_script_import: false,
            script_import_path: String::new(),
            scope: match media {
                MediaDomain::Tv => MediaManagementScope::Tv {
                    episode_title_required: EpisodeTitleRequired::Always,
                    skip_free_space_check_when_grabbing: false,
                    user_rejected_extensions: String::new(),
                    season_pack_upgrade: SeasonPackUpgrade::All,
                    season_pack_upgrade_threshold: 100.0,
                },
                MediaDomain::Movies => MediaManagementScope::Movies {
                    auto_rename_folders: false,
                },
            },
        }
    }

    pub(super) fn validate(&self, media: MediaDomain) -> Result<()> {
        let path = &self.script_import_path;
        if path.len() > 4096
            || path.chars().any(char::is_control)
            || ((!path.is_empty() || self.use_script_import)
                && !std::path::Path::new(path).is_absolute())
        {
            return Err(invalid());
        }
        match (&self.scope, media) {
            (
                MediaManagementScope::Tv {
                    user_rejected_extensions,
                    season_pack_upgrade_threshold,
                    ..
                },
                MediaDomain::Tv,
            ) => {
                if !(0.0..=100.0).contains(season_pack_upgrade_threshold)
                    || user_rejected_extensions.len() > 1024
                    || user_rejected_extensions.chars().any(char::is_control)
                {
                    return Err(invalid());
                }
            }
            (MediaManagementScope::Movies { .. }, MediaDomain::Movies) => {}
            _ => return Err(invalid()),
        }
        Ok(())
    }

    pub(crate) fn rejects_extension(&self, path: &str) -> bool {
        let MediaManagementScope::Tv {
            user_rejected_extensions,
            ..
        } = &self.scope
        else {
            return false;
        };
        file_extension(path).is_some_and(|ext| {
            !ext.is_empty()
                && user_rejected_extensions
                    .split(',')
                    .any(|s| ext.eq_ignore_ascii_case(s.trim().trim_start_matches('.')))
        })
    }

    pub(crate) fn skip_grab_space(&self) -> bool {
        matches!(
            self.scope,
            MediaManagementScope::Tv {
                skip_free_space_check_when_grabbing: true,
                ..
            }
        )
    }

    pub(crate) fn accepts_pack(&self, upgrades: usize, total: usize) -> bool {
        let MediaManagementScope::Tv {
            season_pack_upgrade,
            season_pack_upgrade_threshold,
            ..
        } = self.scope
        else {
            return false;
        };
        upgrades > 0
            && match season_pack_upgrade {
                SeasonPackUpgrade::All => upgrades == total,
                SeasonPackUpgrade::Any => true,
                SeasonPackUpgrade::Threshold => {
                    upgrades as f64 * 100.0 / total as f64 >= season_pack_upgrade_threshold
                }
            }
    }
}

/// Deliberately include dotfiles such as .flv in the media-policy check.
pub(crate) fn file_extension(path: &str) -> Option<&str> {
    std::path::Path::new(path)
        .file_name()?
        .to_str()?
        .rsplit_once('.')
        .map(|(_, ext)| ext)
}
