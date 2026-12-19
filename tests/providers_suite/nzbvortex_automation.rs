include!("../support/usenet_flow.rs");
#[tokio::test]
async fn vortex_imports_both_domains_and_preserves_receipts_on_restart() {
    usenet_flow(UsenetFixture::Vortex).await;
}
#[tokio::test]
async fn vortex_reconciles_lost_upload_without_resubmission() {
    lost_usenet_response(UsenetFixture::Vortex).await;
}
