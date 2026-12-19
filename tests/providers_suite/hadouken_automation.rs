#[path = "../support/transmission_rpc.rs"]
mod rpc;
#[tokio::test]
async fn tv_and_movie_import_restart_and_repeat_rss() {
    rpc::mixed_import(rpc::Client::Hadouken).await;
}
#[tokio::test]
async fn dropped_response_does_not_repeat_submission() {
    rpc::lost_response(rpc::Client::Hadouken).await;
}
#[tokio::test]
async fn incompatible_protocol_cannot_bind() {
    rpc::cross_protocol(rpc::Client::Hadouken).await;
}
