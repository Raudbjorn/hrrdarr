//! Deterministic type registry. Only DTOs used by HTTP handlers are roots here.
use std::{
    any::TypeId,
    collections::{BTreeMap, HashSet},
};
use ts_rs::{Config, TS, TypeVisitor};
struct Registry {
    cfg: Config,
    seen: HashSet<TypeId>,
    declarations: BTreeMap<String, String>,
}
impl TypeVisitor for Registry {
    fn visit<T: TS + 'static + ?Sized>(&mut self) {
        if !self.seen.insert(TypeId::of::<T>()) {
            return;
        }
        if T::output_path().is_some() {
            let name = T::ident(&self.cfg);
            let declaration = T::decl(&self.cfg);
            if let Some(old) = self.declarations.insert(name.clone(), declaration.clone()) {
                assert_eq!(old, declaration, "conflicting exported API type {name}");
            }
        }
        T::visit_dependencies(self);
    }
}
/// Configuration never reads environment variables, timestamps, paths or host-specific values.
pub fn render() -> String {
    let mut registry = Registry {
        cfg: Config::new().with_large_int("number"),
        seen: HashSet::new(),
        declarations: BTreeMap::new(),
    };
    registry.visit::<crate::host::HostSettings>();
    registry.visit::<crate::root_folders::SystemStatus>();
    registry.visit::<crate::release_profiles::Catalog>();
    registry.visit::<crate::release_profiles::Detail>();
    registry.visit::<crate::release_profiles::TvInput>();
    registry.visit::<crate::release_profiles::MovieInput>();
    registry.visit::<crate::release_profiles::Write<crate::release_profiles::TvInput>>();
    registry.visit::<crate::release_profiles::Write<crate::release_profiles::MovieInput>>();
    registry.visit::<crate::delay_profiles::Catalog>();
    registry.visit::<crate::delay_profiles::Input>();
    registry.visit::<crate::delay_profiles::Write>();
    registry.visit::<crate::delay_profiles::Reorder>();
    registry.visit::<crate::commands::RefreshScheduleReset>();
    registry.visit::<crate::completed_download_handling::Settings>();
    registry.visit::<crate::completed_download_handling::ReconciliationReason>();
    registry.visit::<crate::completed_download_handling::Update>();
    registry.visit::<crate::commands::processing::ProcessingPolicyReset>();
    registry.visit::<crate::revision_policy::Policy>();
    registry.visit::<crate::revision_policy::Update>();
    registry.visit::<crate::import_policy::Policy>();
    registry.visit::<crate::import_policy::Update>();
    registry.visit::<crate::recycle_bin::Settings>();
    registry.visit::<crate::recycle_bin::Update>();
    registry.visit::<crate::recycle_bin::deletion::DeleteInput>();
    registry.visit::<crate::recycle_bin::deletion::BulkDeleteInput>();
    registry.visit::<crate::recycle_bin::deletion::Deletion>();
    registry.visit::<crate::recycle_bin::deletion::Batch>();
    registry.visit::<crate::notifications::model::NotificationInput>();
    registry.visit::<crate::notifications::model::Notification>();
    registry.visit::<crate::notifications::model::NotificationList>();
    registry.visit::<crate::notifications::model::ImplementationList>();
    registry.visit::<crate::notifications::model::TestInput>();
    registry.visit::<crate::notifications::model::TestResult>();
    registry.visit::<crate::notifications::model::TestAllResult>();
    registry.visit::<crate::notifications::model::DeliveryList>();
    registry.visit::<crate::import_lists::model::ImportListInput>();
    registry.visit::<crate::import_lists::model::ImportList>();
    registry.visit::<crate::import_lists::model::ImportListCollection>();
    registry.visit::<crate::import_lists::model::ImplementationList>();
    registry.visit::<crate::import_lists::model::TestInput>();
    registry.visit::<crate::import_lists::model::TestResult>();
    registry.visit::<crate::import_lists::model::Run>();
    registry.visit::<crate::import_lists::model::RunCollection>();
    registry.visit::<crate::import_lists::model::SyncAll>();
    registry.visit::<crate::import_lists::model::ItemPage>();
    registry.visit::<crate::import_lists::model::ExclusionInput>();
    registry.visit::<crate::import_lists::model::Exclusion>();
    registry.visit::<crate::import_lists::model::ExclusionPage>();
    registry.visit::<crate::import_lists::model::ExclusionBulkDelete>();
    registry.visit::<crate::import_lists::model::Authorization>();
    registry.visit::<crate::tags::Input>();
    registry.visit::<crate::tags::Tag>();
    registry.visit::<crate::tags::Assignment>();
    registry.visit::<crate::tags::Detail>();
    registry.visit::<crate::tags::Owners>();
    registry.visit::<crate::tags::Page>();
    registry.visit::<crate::autotagging::Input>();
    registry.visit::<crate::autotagging::Rule>();
    registry.visit::<crate::autotagging::SchemaEntry>();
    registry.visit::<crate::collections::Collection>();
    registry.visit::<crate::collections::Patch>();
    registry.visit::<crate::collections::BulkPatch>();
    registry.visit::<crate::collections::ListQuery>();
    registry.visit::<crate::api::ApiPage<crate::collections::Collection>>();
    registry.visit::<crate::commands::collection_refresh::CollectionRefreshInput>();
    registry.visit::<crate::commands::collection_refresh::ListParams>();
    registry.visit::<crate::api::ApiPage<crate::commands::collection_refresh::CollectionRefreshCommand>>();
    macro_rules! roots {($($ty:ty),* $(,)?)=>{$(registry.visit::<$ty>();)*};}
    roots!(
        crate::backup::BackupQuery,
        crate::api::ApiPage<crate::backup::BackupFile>,
        crate::backup::BackupDetail,
        crate::backup::BackupSettings,
        crate::backup::BackupSettingsUpdate,
        crate::backup::PendingRestore,
        crate::backup::RestoreStatus,
        crate::commands::backup::BackupCommandInput,
        crate::commands::backup::ListParams,
        crate::commands::backup::BackupCommand,
        crate::api::ApiPage<crate::commands::backup::BackupCommand>,
        crate::custom_formats::Input,
        crate::custom_formats::Format,
        crate::custom_formats::Bulk,
        crate::custom_formats::Schema,
        crate::commands::search::SearchCommandInput,
        crate::commands::search::SearchCommandQuery,
        crate::api::ApiPage<crate::commands::search::SearchCommand>,
        crate::api::ApiPage<crate::commands::search::SearchResult>,
        crate::commands::failures::DownloadFailurePolicy,
        crate::commands::failures::MarkFailedInput,
        crate::commands::failures::FailureRecoveryInput,
        crate::api::ApiPage<crate::commands::failures::DownloadFailure>,
        crate::commands::processing::ProcessingPolicyInput,
        crate::commands::processing::ProcessingPolicy,
        crate::commands::processing::ProcessingInput,
        crate::commands::processing::ProcessingQuery,
        crate::api::ApiPage<crate::commands::processing::DownloadProcessing>,
        crate::commands::rss::RssTarget,
        crate::commands::rss::RssInput,
        crate::commands::rss::ReleasePushInput,
        crate::api::ApiPage<crate::commands::rss::RssCommand>,
        crate::api::ApiPage<crate::commands::rss::RssCandidate>,
        crate::commands::rss::RssScheduleInput,
        crate::commands::rss::RssSchedule,
        crate::commands::rss::RssCandidateQuery,
        crate::commands::rss::RssScheduleDelete,
        crate::search::ReleaseSearchInput,
        crate::search::ReleaseSearchPage,
        crate::search::ReleasePolicy,
        crate::commands::blocklist::BlocklistClearInput,
        crate::api::ApiPage<crate::commands::blocklist::BlocklistClearCommand>,
        crate::commands::recycle_cleanup::RecycleBinCleanupInput,
        crate::api::ApiPage<crate::commands::recycle_cleanup::RecycleBinCleanupCommand>,
        crate::commands::manual_import::ManualImportBatchInput,
        crate::commands::manual_import::ManualImportReconcileInput,
        crate::commands::manual_import::ManualImportReconciliation,
        crate::commands::manual_import::ManualImportCommandQuery,
        crate::api::ApiPage<crate::commands::manual_import::ManualImportCommand>,
        crate::health::HealthCommandInput,
        crate::health::HealthSnapshot,
        crate::health::HealthAdmission,
        crate::health::HealthTransitions,
        crate::api::ApiPage<crate::health::HealthCommand>,
        crate::commands::quality_reset::QualityResetInput,
        crate::api::ApiPage<crate::commands::quality_reset::QualityResetCommand>,
        crate::commands::downloaded_scan::DownloadedScanInput,
        crate::commands::downloaded_scan::DownloadedScanQuery,
        crate::commands::downloaded_scan::DownloadedScanChildQuery,
        crate::api::ApiPage<crate::commands::downloaded_scan::DownloadedScanCommand>,
        crate::api::ApiPage<crate::commands::downloaded_scan::ScanChild>,
        crate::commands::downloaded_scan::ScanChildResumeInput,
        crate::commands::downloaded_scan::ScanCleanupResumeInput,
        crate::commands::downloaded_scan::ScanMemberQuery,
        crate::api::ApiPage<crate::commands::downloaded_scan::ScanChildMember>,
        crate::commands::rescan::RescanInput,
        crate::commands::rescan::RescanQuery,
        crate::commands::rescan::RescanBatch,
        crate::api::ApiPage<crate::commands::rescan::RescanCommand>,
        crate::blocklist::BlocklistQuery,
        crate::blocklist::BlocklistRemoval,
        crate::api::ApiPage<crate::blocklist::BlocklistEntry>,
        crate::history::HistoryQuery,
        crate::api::ApiPage<crate::history::HistoryEvent>,
        crate::commands::metadata::MetadataCommandInput,
        crate::commands::metadata::MetadataCommandQuery,
        crate::api::ApiPage<crate::commands::metadata::MetadataCommand>,
        crate::commands::CommandInput,
        crate::commands::CommandQuery,
        crate::api::ApiPage<crate::commands::Command>,
        crate::commands::RefreshScheduleInput,
        crate::commands::RefreshScheduleDelete,
        crate::commands::RefreshSchedule,
        crate::commands::QueueQuery,
        crate::commands::QueueSnapshot,
        crate::remote_paths::MappingInput,
        crate::remote_paths::MappingUpdate,
        crate::remote_paths::MappingRevision,
        crate::remote_paths::MappingQuery,
        crate::remote_paths::ResolveInput,
        crate::remote_paths::Resolution,
        crate::remote_paths::ProviderPathInput,
        crate::remote_paths::ProviderPathPreview,
        crate::api::ApiPage<crate::remote_paths::Mapping>,
        crate::filesystem::FilesystemLookup,
        crate::filesystem::FilesystemPath,
        crate::filesystem::FilesystemMediaQuery,
        crate::filesystem::FilesystemContents,
        crate::filesystem::FilesystemType,
        crate::filesystem::FilesystemMediaFiles,
        crate::root_folders::RootInput,
        crate::root_folders::RootQuery,
        crate::root_folders::RootFolder,
        crate::api::ApiPage<crate::root_folders::RootFolder>,
        crate::providers::indexer::IndexerSearch,
        crate::providers::ProviderSearchResult,
        crate::providers::ProviderTestResult,
        crate::providers::ProviderDownloadResult,
        crate::providers::ProviderFilesResult,
        crate::providers::qbittorrent::DownloadQuery,
        crate::providers::qbittorrent::DownloadFilesQuery,
        crate::providers::administration::ProviderFilter,
        crate::providers::administration::ProviderSchema,
        crate::providers::administration::ProviderSelection,
        crate::providers::administration::ProviderBulkUpdate,
        crate::providers::administration::ProviderBulkResult,
        crate::providers::administration::ProviderBatchResult,
        crate::providers::categories::CategoryDiscoveryInput,
        crate::providers::categories::CategoryDiscoveryResult,
        crate::providers::draft::ProviderDraftInput,
        crate::providers::draft::ProviderDraftResult,
        crate::providers::ProviderInput,
        crate::providers::ProviderUpdate,
        crate::providers::ProviderQuery,
        crate::providers::ProviderRevision,
        crate::api::ApiPage<crate::providers::Provider>,
        crate::naming::movie_preview::MovieRenamePreview,
        crate::naming::movie_preview::MovieRenamePreviewItem,
        crate::naming::movie_preview::MovieRenamePreviewStatus,
        crate::naming::movie_preview::MovieRenamePreviewReason,
        crate::naming::plan::TvRenamePreview,
        crate::naming::plan::TvRenamePreviewItem,
        crate::naming::plan::FolderRenamePreview,
        crate::naming::plan::FolderRenamePreviewItem,
        crate::naming::plan::RenameStatus,
        crate::naming::plan::RenameReason,
        crate::commands::rename::RenameInput,
        crate::commands::rename::RenameTarget,
        crate::commands::rename::RenameName,
        crate::commands::rename::RenameCommand,
        crate::commands::rename::RenameCommandDetail,
        crate::commands::rename::RenameItem,
        crate::commands::rename::RenameItemState,
        crate::api::ApiPage<crate::commands::rename::RenameCommand>,
        crate::commands::rename::LegacyAction,
        crate::commands::rename::LegacyLayout,
        crate::commands::rename::LegacyQuery,
        crate::commands::rename::LegacyRecoveryInput,
        crate::commands::rename::LegacyRecoveryReport,
        crate::commands::rename::LegacyRefusal,
        crate::commands::rename::LegacyRenameItem,
        crate::commands::rename::LegacySidecar,
        crate::api::ApiPage<crate::commands::rename::LegacyRenameItem>,
        crate::rename::events::RenameEvent,
        crate::rename::events::RenameEventKind,
        crate::rename::events::RenameOwner,
        crate::rename::events::RenameEventQuery,
        crate::api::ApiPage<crate::rename::events::RenameEvent>,
        crate::api::ApiErrorEnvelope,
        crate::api::LegacyError,
        crate::api::ImportRequest,
        crate::import::ImportInput,
        crate::import::ManualImportRequest,
        crate::import::Mode,
        crate::api::Operation,
        crate::api::SnapshotOptions,
        crate::api::MediaDomain,
        crate::snapshots::Report,
        crate::library::Create,
        crate::library::LookupQuery,
        crate::library::SeriesLookupAdd,
        crate::library::MovieLookupAdd,
        crate::metadata::LookupResult,
        crate::metadata::SeriesDetails,
        crate::metadata::MovieDetails,
        crate::metadata::CreditDetails,
        crate::credits::CreditQuery,
        crate::credits::Credit,
        crate::api::ApiPage<crate::credits::Credit>,
        crate::metadata::EpisodeDetails,
        crate::library::EpisodeMonitor,
        crate::library::Patch,
        crate::library::Bulk,
        crate::library::Editor,
        crate::library::Page,
        crate::library::LibraryItem,
        crate::library::LibraryPage,
        crate::library::LibraryTotals,
        crate::library::LibraryTotalsQuery,
        crate::library::UiSettings,
        crate::library::LegacySeries,
        crate::episodes::Includes,
        crate::episodes::ListQuery,
        crate::episodes::Monitor,
        crate::episodes::MonitorMany,
        crate::episodes::Episode,
        crate::episodes::LegacyEpisode,
        crate::api::ApiPage<crate::episodes::Episode>,
        crate::qualities::Update,
        crate::qualities::Reset,
        crate::qualities::Definition,
        crate::qualities::Limits,
        crate::quality_profiles::ProfileInput,
        crate::quality_profiles::Profile,
        crate::quality_profiles::ProfilePage,
        crate::quality_profiles::Page,
        crate::media_files::Select,
        crate::media_files::FilePatch,
        crate::media_files::FileBulk,
        crate::media_files::FileEditor,
        crate::media_files::FileResource,
        crate::api::ApiPage<crate::media_files::FileResource>,
        crate::naming::NamingErrorEnvelope,
        crate::naming::ColonReplacement,
        crate::naming::TvNamingConfig,
        crate::naming::TvNamingUpdate,
        crate::naming::TvNamingExamplesQuery,
        crate::naming::TvNamingExamples,
        crate::naming::MultiEpisodeNamingExample,
        crate::naming::MultiEpisodeExampleStatus,
        crate::naming::MovieNamingConfig,
        crate::naming::MovieNamingUpdate,
        crate::naming::MovieNamingExamplesQuery,
        crate::naming::MovieNamingExamples,
        crate::parse::ParseQuery,
        crate::parse::TvParseResult,
        crate::parse::MovieParseResult,
        crate::wanted::WantedQuery,
        crate::wanted::WantedPage<crate::wanted::TvWantedItem>,
        crate::wanted::WantedPage<crate::wanted::MovieWantedItem>,
        crate::wanted::WantedSearchInput,
        crate::wanted::WantedSearchReceipt,
        crate::wanted::WantedProgress,
        crate::calendar::CalendarQuery,
        crate::calendar::CalendarFeedQuery,
        crate::calendar::CalendarPage<crate::calendar::TvCalendarEntry>,
        crate::calendar::CalendarPage<crate::calendar::MovieCalendarEntry>,
    );
    let mut output = String::from(
        "// Generated from the Rust HTTP DTOs by ts-rs. Do not edit.\n// Regenerate: cargo run --locked --bin generate-api\n// JSON i64/u64 remain numbers on the wire. Reject integers outside Number.isSafeInteger\n// at the API boundary before using IDs, sizes or duration ticks; these types are not validators.\n// URL-query properties are omittable scalars; nullability below describes JSON bodies/resources.\n\n",
    );
    for declaration in registry.declarations.into_values() {
        output.push_str("export ");
        output.push_str(
            &declaration
                .lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n"),
        );
        output.push_str("\n\n");
    }
    // Keep declaration spacing internally, but end the artifact with one newline.
    output.truncate(output.trim_end().len());
    output.push('\n');
    output
}
pub fn output_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("frontend/src/lib/api.generated.ts")
}
pub fn check() -> Result<(), String> {
    check_file(&output_path())
}
/// Check a supplied artifact without writing it (also useful for isolated drift tests).
pub fn check_file(path: &std::path::Path) -> Result<(), String> {
    let current = std::fs::read_to_string(path).map_err(|_| {
        "Generated API contract is missing; run cargo run --locked --bin generate-api".to_owned()
    })?;
    if current != render() {
        return Err(
            "Generated API contract is stale; run cargo run --locked --bin generate-api".into(),
        );
    }
    Ok(())
}
