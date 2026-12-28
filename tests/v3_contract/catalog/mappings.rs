use super::*;

pub(super) async fn check(
    client: &reqwest::Client,
    api: &str,
    foreign: &str,
    tv: bool,
    root: &std::path::Path,
) -> Result<(), Error> {
    let _guard = super::super::library::ROOT_FIXTURES.lock().await;
    let local = root.join("downloads");
    std::fs::create_dir(&local)?;
    let base = format!("{api}/remotepathmapping");
    let other = format!("{foreign}/remotepathmapping");
    response(client, &format!("{base}?media_type=movies"), 400).await;
    let body = json!({"host":"CLIENT.example","remotePath":"/remote/input","localPath":local});
    let created = write(client.post(&base), body.clone(), 201).await;
    let id = created["id"].as_i64().unwrap();
    let path = format!("{base}/{id}");
    assert_eq!(created["host"], "client.example");
    assert!(created.get("revision").is_none());
    assert_eq!(response(client, &base, 200).await, json!([created]));
    assert_eq!(response(client, &path, 200).await, created);
    assert_eq!(response(client, &other, 200).await, json!([]));
    response(client, &format!("{other}/{id}"), 404).await;
    write(client.post(&base), body.clone(), 409).await;
    let mut edit = created.clone();
    edit["localPath"] = json!(root.join("unmounted"));
    // The pinned clients read validation failures from a 400 array, never from a 422 (#398).
    let refused = write(client.put(&path), edit.clone(), 400).await;
    assert_eq!(refused[0]["severity"], "error");
    assert!(!refused[0]["errorMessage"].as_str().unwrap().is_empty());
    assert_eq!(response(client, &path, 200).await, created);
    edit["localPath"] = json!(local);
    edit["remotePath"] = json!("/remote/moved");
    write(client.put(&path), edit.clone(), if tv { 202 } else { 200 }).await;
    assert_eq!(response(client, &path, 200).await, edit);
    assert_eq!(
        client
            .delete(format!("{other}/{id}"))
            .send()
            .await?
            .status(),
        404
    );
    assert_eq!(client.delete(&path).send().await?.status(), 200);
    assert_eq!(response(client, &base, 200).await, json!([]));
    assert!(local.is_dir());
    Ok(())
}
