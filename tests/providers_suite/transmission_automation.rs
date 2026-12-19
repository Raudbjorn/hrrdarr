#[path = "../support/transmission_rpc.rs"]
mod rpc;

#[tokio::test]
async fn torznab_to_transmission_grab_refresh_and_import_for_both_domains() {
    rpc::mixed_import(rpc::Client::Transmission).await;
}

#[tokio::test]
async fn lost_torrent_add_response_is_reconciled_without_a_second_submission() {
    rpc::lost_response(rpc::Client::Transmission).await;
}

#[tokio::test]
async fn provider_api_validates_and_tests_transmission_configuration() {
    rpc::provider_configuration(rpc::Client::Transmission).await;
}

#[tokio::test]
async fn stored_cross_protocol_binding_is_rejected_at_dispatch_without_submission() {
    rpc::cross_protocol(rpc::Client::Transmission).await;
}
