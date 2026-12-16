use super::*;

// Exercise every supported condition by round-tripping the native schema,
// plus a hand-built public resource independent of the returned defaults.
pub(super) async fn check(
    client: &reqwest::Client,
    api: &str,
    foreign: &str,
    tv: bool,
) -> Result<(), Error> {
    let base = format!("{api}/customformat");
    let other = format!("{foreign}/customformat");
    let bulk = format!("{base}/bulk");
    assert_eq!(response(client, &base, 200).await, json!([]));
    response(client, &format!("{base}?media_type=movies"), 400).await;
    response(client, &format!("{base}/schema?media_type=tv"), 400).await;
    let schema = response(client, &format!("{base}/schema"), 200).await;
    let specs = schema.as_array().unwrap();
    assert_eq!(specs.len(), if tv { 8 } else { 10 });
    let has = |name: &str| specs.iter().any(|s| s["implementation"] == name);
    assert_eq!(has("EditionSpecification"), !tv);
    assert_eq!(has("QualityModifierSpecification"), !tv);
    assert_eq!(has("YearSpecification"), !tv);
    assert_eq!(has("ReleaseTypeSpecification"), tv);
    let input = json!({"name":"All conditions","includeCustomFormatWhenRenaming":false,"specifications":schema});
    let created = write(client.post(&base), input.clone(), 201).await;
    let id = created["id"].as_i64().unwrap();
    assert!(id > 0);
    let path = format!("{base}/{id}");
    assert_eq!(response(client, &path, 200).await, created);
    assert_eq!(response(client, &base, 200).await, json!([created]));
    write(client.post(&base), input, 409).await;
    // The full set necessarily contains at least one wrong-domain specification.
    let mut wrong = created.clone();
    wrong["id"] = json!(0);
    write(client.post(&other), wrong, 400).await;
    response(client, &format!("{other}/{id}"), 404).await;
    assert_eq!(
        client
            .delete(format!("{other}/{id}"))
            .send()
            .await?
            .status(),
        404
    );
    let mut replacement = created.clone();
    replacement["name"] = json!("Renamed");
    let updated = write(client.put(&path), replacement.clone(), 202).await;
    assert_eq!(updated, replacement);
    let mut duplicate = replacement.clone();
    duplicate["specifications"][0]["fields"] =
        json!([{"name":"value","value":"a"},{"name":"value","value":"b"}]);
    write(client.put(&path), duplicate, 400).await;
    let mut bad = replacement.clone();
    bad["specifications"][0]["fields"][0]["value"] = json!("(");
    write(client.put(&path), bad, 400).await;
    assert_eq!(response(client, &path, 200).await, updated);
    let second=write(client.post(&base),json!({"name":"HD","includeCustomFormatWhenRenaming":false,
        "specifications":[{"name":"1080p","implementation":"ResolutionSpecification","negate":false,"required":true,
        "fields":[{"name":"value","value":1080}]}]}),201).await;
    let other_id = second["id"].as_i64().unwrap();
    let batch = json!({"ids":[id,other_id],"includeCustomFormatWhenRenaming":true});
    write(
        client.put(&bulk),
        json!({"ids":[id,id],"includeCustomFormatWhenRenaming":true}),
        400,
    )
    .await;
    let changed = write(client.put(&bulk), batch, if tv { 202 } else { 200 }).await;
    assert_eq!(changed.as_array().unwrap().len(), 2);
    assert_eq!(
        response(client, &path, 200).await["includeCustomFormatWhenRenaming"],
        true
    );
    write(client.delete(&bulk), json!({"ids":[id,other_id+1]}), 404).await;
    assert_eq!(response(client, &base, 200).await, changed);
    assert_eq!(client.delete(&path).send().await?.status(), 200);
    write(client.delete(&bulk), json!({"ids":[other_id]}), 200).await;
    assert_eq!(response(client, &base, 200).await, json!([]));
    Ok(())
}
