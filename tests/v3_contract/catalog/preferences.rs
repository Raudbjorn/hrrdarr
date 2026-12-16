use super::*;

pub(super) async fn tagging(
    client: &reqwest::Client,
    api: &str,
    foreign: &str,
    tv: bool,
    tag: i64,
) -> Result<(), Error> {
    let collection = format!("{api}/autotagging");
    let schema = response(client, &format!("{collection}/schema"), 200).await;
    let (implementation, other) = if tv {
        ("network", "studio")
    } else {
        ("studio", "network")
    };
    let schemas = schema.as_array().unwrap();
    assert!(!schemas.iter().any(|s| s["implementation"] == other));
    let mut spec = schemas
        .iter()
        .find(|s| s["implementation"] == implementation)
        .unwrap()
        .clone();
    spec["fields"][0]["value"] = json!(["Example"]);
    let input = json!({"name":"Example","tags":[tag],"removeTagsAutomatically":true,"specifications":[spec]});
    let mut saved = write(client.post(&collection), input.clone(), 201).await;
    let id = saved["id"].as_i64().unwrap();
    let one = format!("{collection}/{id}");
    let details = response(client, &format!("{api}/tag/detail/{tag}"), 200).await;
    assert_eq!(details["autoTagIds"], json!([id]));
    let wrong = format!("{foreign}/autotagging/{id}");
    assert_eq!(
        saved["specifications"][0]["fields"][0]["value"],
        json!(["Example"])
    );
    assert_eq!(response(client, &collection, 200).await, json!([saved]));
    response(client, &wrong, 404).await;
    let mut cross = saved.clone();
    cross["specifications"][0]["implementation"] = json!("genre");
    write(client.put(&wrong), cross, 404).await;
    assert_eq!(client.delete(&wrong).send().await?.status(), 404);
    let mut bad = input.clone();
    bad["specifications"][0]["implementation"] = json!(other);
    write(client.put(&one), bad, 400).await;
    let mut duplicate = input;
    duplicate["specifications"][0]["fields"] =
        json!([{"name":"values","value":["a"]},{"name":"values","value":["b"]}]);
    write(client.put(&one), duplicate, 400).await;
    assert_eq!(response(client, &one, 200).await, saved);
    saved["name"] = json!("Changed");
    let changed = write(client.put(&one), saved, if tv { 202 } else { 200 }).await;
    assert_eq!(changed["name"], "Changed");
    assert_eq!(response(client, &one, 200).await, changed);
    assert_eq!(client.delete(&one).send().await?.status(), 200);
    response(client, &one, 404).await;
    Ok(())
}
