//! Local DSM media index integration. The deployment chooses whether the
//! fixed executable may run, and events provide data only, never switches.
use super::{
    BOTH, Build, Config, EventKind, Field, Implementation, ImplementationKind, MediaDomain, Message,
};
use crate::notifications::script;
use std::path::Path;

pub(crate) const EXECUTABLE: &str = "/usr/syno/bin/synoindex";

pub(super) fn implementation() -> Implementation {
    Implementation {
        name: "synology_indexer",
        label: "Synology Indexer",
        description: "Update a local Synology media index. Linux requires /usr/syno/bin/synoindex in HRRDARR_ALLOWED_SCRIPT_PATHS. Test requests command help only.",
        kind: ImplementationKind::LibraryUpdate,
        domains: BOTH,
        fields: || {
            vec![Field::boolean("update_library","Update media index",true)
            .help("Index imports and retired files, rescan renamed titles and newly added series, and remove the folder of a movie whose removal deleted its files. Removing a library record that keeps its media does not change the index.")]
        },
        build: Build::Synology,
    }
}

fn checked(path: &str) -> Result<&str, &'static str> {
    if path == "/"
        || path.contains("//")
        || path.ends_with('/')
        || script::validate_path(path).is_err()
    {
        return Err("script_path_invalid");
    }
    Ok(path)
}

pub(crate) fn arguments(
    config: &Config<'_>,
    message: &Message,
) -> Result<Option<Vec<String>>, &'static str> {
    if message.kind == EventKind::Test {
        return Ok(Some(vec!["--help".into()]));
    }
    if !config.bool("update_library") {
        return Ok(None);
    }
    let folder = match message.domain {
        MediaDomain::Tv => &message.json["series"]["path"],
        MediaDomain::Movies => &message.json["movie"]["folderPath"],
    };
    let single_path = || match message.paths.as_slice() {
        [path] => checked(path),
        _ => Err("script_path_invalid"),
    };
    let (action, path) = match message.kind {
        EventKind::Import | EventKind::FileDelete => {
            let path = single_path()?;
            let root = checked(folder.as_str().ok_or("script_path_invalid")?)?;
            if path == root || !Path::new(path).starts_with(root) {
                return Err("script_path_invalid");
            }
            (
                if message.kind == EventKind::Import {
                    "-a"
                } else {
                    "-d"
                },
                path,
            )
        }
        EventKind::ImportComplete | EventKind::Rename => (
            "-R",
            checked(folder.as_str().ok_or("script_path_invalid")?)?,
        ),
        EventKind::Add if message.domain == MediaDomain::Tv => ("-R", single_path()?),
        // A removal that deleted the owner's files takes its folder out of the index, as
        // Sonarr's and Radarr's indexer does. One that kept its media leaves the index alone.
        EventKind::Delete if message.json["deletedFiles"] == true => (
            "-D",
            checked(folder.as_str().ok_or("script_path_invalid")?)?,
        ),
        _ => return Ok(None),
    };
    Ok(Some(vec![action.into(), path.to_owned()]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::{events::test_message, model::SettingValue};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn synology_operations_are_domain_scoped_and_paths_are_literal() {
        let settings = BTreeMap::from([("update_library".to_owned(), SettingValue::Bool(true))]);
        let config = Config {
            settings: &settings,
            secrets: &BTreeMap::new(),
        };
        let root = "/library/A Title";
        let file = "/library/A Title/Season 1/it's $HOME; *.mkv";
        for domain in [MediaDomain::Tv, MediaDomain::Movies] {
            let mut msg = test_message(domain);
            assert_eq!(arguments(&config, &msg).unwrap().unwrap(), ["--help"]);
            msg.json = if domain == MediaDomain::Tv {
                json!({"series":{"path":root}})
            } else {
                json!({"movie":{"folderPath":root}})
            };
            msg.paths = vec![file.to_owned()];
            for (kind, action) in [(EventKind::Import, "-a"), (EventKind::FileDelete, "-d")] {
                msg.kind = kind;
                assert_eq!(arguments(&config, &msg).unwrap().unwrap(), [action, file]);
            }
            msg.kind = EventKind::Rename;
            assert_eq!(arguments(&config, &msg).unwrap().unwrap(), ["-R", root]);
            msg.paths = vec![root.into()];
            msg.kind = EventKind::Add;
            assert_eq!(
                arguments(&config, &msg).unwrap().is_some(),
                domain == MediaDomain::Tv
            );
            // A removal that deleted the owner's files takes its folder out of the index; one
            // that kept the media, or an event from before the fact existed, does not.
            msg.kind = EventKind::Delete;
            let folder = msg.json.clone();
            msg.json["deletedFiles"] = json!(true);
            assert_eq!(arguments(&config, &msg).unwrap().unwrap(), ["-D", root]);
            msg.json["deletedFiles"] = json!(false);
            assert!(arguments(&config, &msg).unwrap().is_none());
            msg.json = folder;
            for kind in [
                EventKind::Grab,
                EventKind::Delete,
                EventKind::HealthIssue,
                EventKind::ApplicationUpdate,
            ] {
                msg.kind = kind;
                assert!(arguments(&config, &msg).unwrap().is_none());
            }
            msg.kind = EventKind::Import;
            for bad in [
                "",
                root,
                "/",
                "-R",
                "/library/A TitleX/File",
                "/library/A Title/../other",
                "/library/A Title/a\nb",
                "/library/A Title//x",
            ] {
                msg.paths = vec![bad.into()];
                assert_eq!(arguments(&config, &msg), Err("script_path_invalid"));
            }
            assert!(
                arguments(
                    &Config {
                        settings: &BTreeMap::new(),
                        secrets: &BTreeMap::new()
                    },
                    &msg
                )
                .unwrap()
                .is_none()
            );
        }
    }

    #[test]
    fn synology_fixture_receives_exact_argument_boundaries_without_event_environment() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("hrrdarr-indexer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        let stub = path.join("synoindex");
        std::fs::write(
            &stub,
            r#"#!/bin/sh
[ "$#" = 2 ] && [ -z "$sonarr_eventtype$radarr_eventtype" ] || exit 1
printf '%s|%s' "$1" "$2"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o700)).unwrap();
        let command = stub.to_str().unwrap();
        let file = "/tv/First Season/Harbor's $HOME; *.mkv";
        let result = script::run_argv(command, &["-a".into(), file.into()], &[], &[command.into()]);
        std::fs::remove_file(stub).unwrap();
        std::fs::remove_dir(path).unwrap();
        assert_eq!(result.unwrap().stdout, format!("-a|{file}"));
    }
}
