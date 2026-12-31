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
    write(client.post(&base), input, 400).await;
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
    // The reference names each condition and links to its documentation.
    let title = created["specifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["implementation"] == "ReleaseTitleSpecification")
        .expect("the schema offers a release title condition");
    assert_eq!(title["implementationName"], "Release Title");
    assert_eq!(title["fields"][0]["label"], "Regular Expression");
    assert!(title["infoLink"].as_str().unwrap().starts_with(if tv {
        "https://wiki.servarr.com/sonarr/"
    } else {
        "https://wiki.servarr.com/radarr/"
    }));
    let language = created["specifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["implementation"] == "LanguageSpecification")
        .expect("the schema offers a language condition");
    assert_eq!(language["implementationName"], "Language");
    assert_eq!(language["fields"][0]["label"], "Language");
    assert_eq!(language["fields"][1]["label"], "Except Language");

    // Exercise the condition ceiling with a definition larger than the old 64 KiB bound.
    let many: Vec<Value> = (0..512)
        .map(|i| {
            json!({"name":format!("Release title condition for group {i:03} (high quality)"),"implementation":"ReleaseTitleSpecification",
                "negate":false,"required":false,"fields":[{"name":"value","value":"x264"}]})
        })
        .collect();
    let wide = write(
        client.post(&base),
        json!({"name":"Anime LQ Groups","specifications":many}),
        201,
    )
    .await;
    assert_eq!(wide["specifications"].as_array().unwrap().len(), 512);
    assert_eq!(
        client
            .delete(format!("{base}/{}", wide["id"]))
            .send()
            .await?
            .status(),
        200
    );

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

    // Guides send only the fields that differ from the upstream defaults (#409).
    let sparse = write(
        client.post(&base),
        json!({"name":"Not English","specifications":[
            {"name":"Not English","implementation":"LanguageSpecification","negate":true,
             "fields":[{"name":"value","value":1}]},
            {"name":"Small","implementation":"SizeSpecification","fields":[{"name":"max","value":9}]}]}),
        201,
    )
    .await;
    assert_eq!(sparse["includeCustomFormatWhenRenaming"], false);
    let language = &sparse["specifications"][0];
    assert_eq!(
        (&language["negate"], &language["required"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(language["fields"][1]["name"], "exceptLanguage");
    assert_eq!(language["fields"][1]["value"], false);
    assert_eq!(sparse["specifications"][1]["fields"][0]["value"], 0.0);
    let sparse = format!("{base}/{}", sparse["id"]);
    assert_eq!(client.delete(sparse).send().await?.status(), 200);
    // Upstream defaults a missing maximum to 0 and then refuses it, so name it instead.
    for (fields, property, message) in [
        (
            json!([{"name":"min","value":2}]),
            "max",
            "Condition 'Odd': The field 'max' is required",
        ),
        (
            json!([{"name":"max","value":2},{"name":"extra","value":1}]),
            "extra",
            "Condition 'Odd': Unsupported field 'extra'",
        ),
    ] {
        let refused = write(
            client.post(&base),
            json!({"name":"Odd","specifications":[
                {"name":"Odd","implementation":"SizeSpecification","fields":fields}]}),
            400,
        )
        .await;
        assert_eq!(refused[0]["propertyName"], property);
        assert_eq!(refused[0]["errorMessage"], message);
    }
    Ok(())
}
