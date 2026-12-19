#[path = "../support/transmission_rpc.rs"]
mod rpc;

#[tokio::test]
async fn vuze_maps_a_tv_bundle_and_a_movie_file_then_removes_only_the_selected_data() {
    rpc::mixed_import(rpc::Client::Vuze).await;
}

#[tokio::test]
async fn vuze_lost_add_survives_restart_and_one_explicit_mapped_import_without_replay() {
    rpc::lost_response(rpc::Client::Vuze).await;
}

#[tokio::test]
async fn vuze_draft_and_saved_settings_refuse_labels_and_imported_categories() {
    rpc::provider_configuration(rpc::Client::Vuze).await;
}

#[tokio::test]
async fn stored_cross_protocol_binding_is_rejected_at_dispatch_without_submission() {
    rpc::cross_protocol(rpc::Client::Vuze).await;
}
