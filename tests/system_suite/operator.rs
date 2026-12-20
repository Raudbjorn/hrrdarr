//! Disposable HTTP clients authenticated against the installed loopback host.
use hrrdarr::db::Error;
use reqwest::{
    Client,
    header::{COOKIE, HeaderMap, ORIGIN, SET_COOKIE},
};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

pub(super) struct Temp(pub(super) PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
pub(super) struct Server(pub(super) tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
pub(super) fn http(headers: HeaderMap) -> Result<Client, Error> {
    Ok(Client::builder()
        .default_headers(headers)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?)
}

pub(super) async fn operator(base: &str, path: &std::path::Path) -> Result<Client, Error> {
    let setup = http(HeaderMap::new())?
        .post(format!("{base}/api/v1/auth/setup"))
        .header(ORIGIN, base)
        .header("content-type", "application/json")
        .body(
            json!({"username":"owner","password":uuid::Uuid::new_v4().to_string(),
            "setup_token":std::fs::read_to_string(path.with_added_extension("setup"))?.trim()})
            .to_string(),
        )
        .send()
        .await?
        .error_for_status()?;
    let mut headers = HeaderMap::new();
    headers.insert(ORIGIN, base.parse()?);
    headers.insert(
        COOKIE,
        setup.headers()[SET_COOKIE]
            .to_str()?
            .split(';')
            .next()
            .unwrap()
            .parse()?,
    );
    let body: Value = serde_json::from_slice(&setup.bytes().await?)?;
    headers.insert(
        "x-csrf-token",
        body["csrf_token"].as_str().unwrap().parse()?,
    );
    http(headers)
}

pub(super) async fn keyed(operator: &Client, base: &str, app: &str) -> Result<Client, Error> {
    let response = operator
        .post(format!("{base}/api/v1/auth/keys/{app}/rotate"))
        .header("content-type", "application/json")
        .body(r#"{"expected_revision":0}"#)
        .send()
        .await?
        .error_for_status()?;
    let body: Value = serde_json::from_slice(&response.bytes().await?)?;
    let mut headers = HeaderMap::new();
    headers.insert(ORIGIN, base.parse()?);
    headers.insert("x-api-key", body["key"].as_str().unwrap().parse()?);
    http(headers)
}

pub(super) async fn get(client: &reqwest::Client, url: &str) -> Value {
    let response = client.get(url).send().await.unwrap();
    assert_eq!(response.status(), 200, "{url}");
    serde_json::from_str(&response.text().await.unwrap()).unwrap()
}
