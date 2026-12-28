use super::*;

pub(super) async fn tagging(
    client: &reqwest::Client,
    api: &str,
    foreign: &str,
    tv: bool,
    tag: i64,
) -> Result<(), Error> {
    let collection = format!("{api}/autotagging");
    let tested = write(
        client.post(format!("{api}/tag")),
        json!({"label":"tested"}),
        201,
    )
    .await["id"]
        .clone();
    let schema = response(client, &format!("{collection}/schema"), 200).await;
    let (implementation, other) = if tv {
        ("NetworkSpecification", "StudioSpecification")
    } else {
        ("StudioSpecification", "NetworkSpecification")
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
    cross["specifications"][0]["implementation"] = json!("GenreSpecification");
    write(client.put(&wrong), cross, 404).await;
    assert_eq!(client.delete(&wrong).send().await?.status(), 404);
    let mut bad = input.clone();
    bad["specifications"][0]["implementation"] = json!(other);
    write(client.put(&one), bad, 400).await;
    let mut duplicate = input;
    duplicate["specifications"][0]["fields"] =
        json!([{"name":"value","value":["a"]},{"name":"value","value":["b"]}]);
    write(client.put(&one), duplicate, 400).await;
    assert_eq!(response(client, &one, 200).await, saved);
    saved["name"] = json!("Changed");
    let changed = write(client.put(&one), saved, if tv { 202 } else { 200 }).await;
    assert_eq!(changed["name"], "Changed");
    assert_eq!(response(client, &one, 200).await, changed);
    assert_eq!(client.delete(&one).send().await?.status(), 200);
    response(client, &one, 404).await;

    // The bodies the pinned applications send, not derived from this schema (#418).
    let bodies = [
        json!({"name":"Era","implementation":"YearSpecification","implementationName":"Year",
            "negate":false,"required":false,
            "fields":[{"name":"min","value":2000},{"name":"max","value":2010}]}),
        json!({"name":"Kind","implementation":"GenreSpecification","fields":[{"name":"value","value":["Drama"]}]}),
        json!({"name":"State","implementation":"StatusSpecification","fields":[{"name":"status","value":1}]}),
        json!({"name":"Watched","implementation":"MonitoredSpecification","negate":true}),
        json!({"name":"Has tag","implementation":"TagSpecification","fields":[{"name":"value","value":tested}]}),
    ];
    let rule = json!({"name":"Upstream","tags":[tag],"specifications":bodies});
    let saved = write(client.post(&collection), rule, 201).await;
    for (sent, got) in bodies
        .iter()
        .zip(saved["specifications"].as_array().unwrap())
    {
        assert_eq!(got["implementation"], sent["implementation"]);
        assert_eq!(got["negate"], sent["negate"] == true);
        let sent = sent["fields"].as_array().map_or(&[][..], Vec::as_slice);
        let got = got["fields"].as_array().unwrap();
        assert_eq!(got.len(), sent.len());
        for (sent, got) in sent.iter().zip(got) {
            assert_eq!(
                (&got["name"], &got["value"]),
                (&sent["name"], &sent["value"])
            );
        }
    }
    let details = response(client, &format!("{api}/tag/detail/{tested}"), 200).await;
    assert_eq!(details["autoTagIds"], json!([saved["id"]]));
    // A tested tag is in use although the rule does not assign it.
    let held = format!("{api}/tag/{tested}");
    assert_eq!(client.delete(&held).send().await?.status(), 409);
    let refused = write(
        client.post(&collection),
        json!({"name":"Native name","tags":[tag],"specifications":[
            {"name":"Era","implementation":"year","fields":[]}]}),
        400,
    )
    .await;
    assert_eq!(refused[0]["propertyName"], "implementation");
    assert_eq!(
        refused[0]["errorMessage"],
        "Condition 'Era': Unsupported condition type"
    );
    let path = format!("{collection}/{}", saved["id"]);
    assert_eq!(client.delete(path).send().await?.status(), 200);
    assert_eq!(client.delete(held).send().await?.status(), 200);
    Ok(())
}
