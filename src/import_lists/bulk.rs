//! Native bulk edit and delete of import lists (api.014). One request changes or removes every
//! named list in a single transaction, through the same store paths as a single-list edit, so
//! validation, provider minimums, domain checks and revision checks are identical. Any failure
//! (an unknown list, a stale revision, a change one list's domain rejects) applies nothing.
use super::{
    error::{ApiError, Result},
    model::{ImportList, ImportListInput, MAX_LISTS, MAX_TAGS, Monitor, TagExisting},
    store::{self, Store},
};
use crate::library::{Availability, SeriesType};
use libsql::TransactionBehavior;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// A list and the revision the caller last read; a list changed since is rejected.
#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImportListRef")]
pub struct ListRef {
    pub id: Uuid,
    pub revision: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ImportListTagMode")]
pub enum TagMode {
    Add,
    Remove,
    Replace,
}

#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImportListTagChange")]
pub struct TagChange {
    pub mode: TagMode,
    pub ids: Vec<i64>,
}

/// Fields left out keep each list's own value. Settings, secrets and names are per list and
/// are not bulk-editable.
#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImportListBulkEdit")]
pub struct BulkEdit {
    pub lists: Vec<ListRef>,
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[ts(optional)]
    pub enable_automatic_add: Option<bool>,
    #[ts(optional)]
    pub search_on_add: Option<bool>,
    #[ts(optional)]
    pub monitor: Option<Monitor>,
    #[ts(optional)]
    pub quality_profile_id: Option<i64>,
    #[ts(optional)]
    pub root_folder_id: Option<i64>,
    /// Movies only.
    #[ts(optional)]
    pub minimum_availability: Option<Availability>,
    /// TV only.
    #[ts(optional)]
    pub series_type: Option<SeriesType>,
    /// TV only.
    #[ts(optional)]
    pub season_folder: Option<bool>,
    /// TV only.
    #[ts(optional)]
    pub tag_existing: Option<TagExisting>,
    #[ts(optional)]
    pub interval_minutes: Option<i64>,
    #[ts(optional)]
    pub tags: Option<TagChange>,
}

#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImportListBulkDelete")]
pub struct BulkDelete {
    pub lists: Vec<ListRef>,
}

fn targets(lists: &[ListRef]) -> Result<()> {
    if lists.is_empty() || lists.len() > MAX_LISTS as usize {
        return Err(ApiError::invalid(format!(
            "Select 1 to {MAX_LISTS} import lists"
        )));
    }
    let unique: BTreeSet<Uuid> = lists.iter().map(|l| l.id).collect();
    if unique.len() != lists.len() {
        return Err(ApiError::invalid("Each import list may be named once"));
    }
    Ok(())
}

impl BulkEdit {
    fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.enable_automatic_add.is_none()
            && self.search_on_add.is_none()
            && self.monitor.is_none()
            && self.quality_profile_id.is_none()
            && self.root_folder_id.is_none()
            && self.minimum_availability.is_none()
            && self.series_type.is_none()
            && self.season_folder.is_none()
            && self.tag_existing.is_none()
            && self.interval_minutes.is_none()
            && self.tags.is_none()
    }

    fn apply(&self, old: ImportList, revision: i64) -> Result<ImportListInput> {
        let mut tag_ids = old.tag_ids;
        if let Some(change) = &self.tags {
            if change.ids.len() > MAX_TAGS || change.ids.iter().any(|id| *id <= 0) {
                return Err(ApiError::invalid("Tag IDs must be positive"));
            }
            match change.mode {
                TagMode::Replace => tag_ids = change.ids.clone(),
                TagMode::Add => tag_ids.extend(&change.ids),
                TagMode::Remove => tag_ids.retain(|id| !change.ids.contains(id)),
            }
            tag_ids.sort_unstable();
            tag_ids.dedup();
        }
        Ok(ImportListInput {
            name: old.name,
            implementation: old.implementation,
            media_type: old.media_type,
            enabled: self.enabled.unwrap_or(old.enabled),
            enable_automatic_add: self
                .enable_automatic_add
                .unwrap_or(old.enable_automatic_add),
            search_on_add: self.search_on_add.unwrap_or(old.search_on_add),
            monitor: self.monitor.unwrap_or(old.monitor),
            monitor_new_items: old.monitor_new_items,
            tag_existing: self.tag_existing.or(old.tag_existing),
            quality_profile_id: self.quality_profile_id.or(old.quality_profile_id),
            root_folder_id: self.root_folder_id.or(old.root_folder_id),
            minimum_availability: self
                .minimum_availability
                .clone()
                .or(old.minimum_availability),
            series_type: self.series_type.clone().or(old.series_type),
            season_folder: self.season_folder.or(old.season_folder),
            interval_minutes: Some(self.interval_minutes.unwrap_or(old.interval_minutes)),
            tag_ids,
            settings: old.settings,
            // An absent key keeps each list's stored secret.
            secrets: BTreeMap::new(),
            revision: Some(revision),
        })
    }
}

async fn current(c: &libsql::Connection, target: &ListRef) -> Result<ImportList> {
    let list = store::read(c, &target.id.to_string())
        .await?
        .ok_or_else(ApiError::not_found)?;
    if list.revision != target.revision {
        return Err(ApiError::conflict(
            "revision_conflict",
            "An import list changed since it was read; reload and retry",
        ));
    }
    Ok(list)
}

/// Applies one edit to every named list atomically and returns the updated lists in request order.
pub async fn edit(store: &Store, edit: &BulkEdit) -> Result<Vec<ImportList>> {
    targets(&edit.lists)?;
    if edit.is_empty() {
        return Err(ApiError::invalid("Choose at least one setting to change"));
    }
    let c = store.db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    // The response is read inside the transaction, so it is exactly what this batch committed:
    // a later delete or edit by another request cannot turn an applied batch into an error or
    // replace the values it returns.
    let outcome = async {
        for target in &edit.lists {
            let input = edit.apply(current(&tx, target).await?, target.revision)?;
            store.update_in(&tx, target.id.to_string(), &input).await?;
        }
        let mut updated = Vec::with_capacity(edit.lists.len());
        for target in &edit.lists {
            updated.push(
                store::read(&tx, &target.id.to_string())
                    .await?
                    .ok_or_else(ApiError::not_found)?,
            );
        }
        Ok::<_, ApiError>(updated)
    }
    .await;
    match outcome {
        Ok(updated) => {
            tx.commit().await?;
            Ok(updated)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

/// Removes every named list atomically, each at the revision the caller last read.
pub async fn delete(store: &Store, delete: &BulkDelete) -> Result<()> {
    targets(&delete.lists)?;
    let c = store.db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        for target in &delete.lists {
            current(&tx, target).await?;
            store
                .delete_in(&tx, &target.id.to_string(), Some(target.revision))
                .await?;
        }
        Ok::<_, ApiError>(())
    }
    .await;
    if let Err(error) = outcome {
        tx.rollback().await?;
        return Err(error);
    }
    tx.commit().await?;
    Ok(())
}
