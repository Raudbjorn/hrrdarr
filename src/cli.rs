use super::ProcessFailure;
use std::{env, os::unix::process::CommandExt, process::Command};

/// `hrrdarr convert-premerge-pr32 <source> <destination>`: explicit offline conversion (#47).
pub(super) async fn convert_command(args: &[std::ffi::OsString]) -> Result<(), ProcessFailure> {
    let [source, destination] = args else {
        eprintln!("usage: hrrdarr convert-premerge-pr32 <stopped-source.db> <new-destination.db>");
        return Err(ProcessFailure::at(
            "conversion_arguments",
            "expected a source and a destination path",
        ));
    };
    match hrrdarr::db::convert_premerge_pr32(source.as_ref(), destination.as_ref()).await {
        Ok(report) => {
            println!(
                "{}",
                serde_json::json!({"level":"INFO","event":"premerge_pr32_converted","source":source.to_string_lossy(),"destination":destination.to_string_lossy(),"report":report})
            );
            Ok(())
        }
        Err(error) => {
            // Operator-run and offline: the message names the unsupported state; it holds no secrets.
            eprintln!(
                "{}",
                serde_json::json!({"level":"ERROR","event":"premerge_pr32_conversion_failed","source":source.to_string_lossy(),"error":error.to_string()})
            );
            Err(ProcessFailure::at("conversion", error))
        }
    }
}

const HELP: &str =
    "Usage: hrrdarr [--supervise] [--data DIR] [--host IP] [--port PORT] [--nobrowser]
       hrrdarr --help | --version

  --data DIR    Use DIR/hrrdarr.db for local storage
  --host IP     Override the bind IP (default 127.0.0.1)
  --port PORT   Override the bind port (default 8760)
  --nobrowser   Accepted for compatibility. No browser opens automatically.
  --supervise   Enable supervised restart and eligible signed upgrades

Offline commands: issue-admin-reset, convert-premerge-pr32, convert-draft-database,
recover-collection-policy, export-provider-key, recover-provider-key";

pub(super) fn launch(args: &[std::ffi::OsString]) -> std::io::Result<()> {
    if args == ["--help"] || args == ["-h"] {
        println!("{HELP}");
        return Ok(());
    }
    if args == ["--version"] || args == ["-V"] {
        println!("hrrdarr {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let invalid = || {
        eprintln!("Invalid server arguments. See hrrdarr --help.");
        std::io::ErrorKind::InvalidInput
    };
    let (mut data, mut host, mut port, mut supervise) = (None, None, None, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--supervise") if !supervise => supervise = true,
            Some("--nobrowser") => (),
            Some("--data") if data.is_none() => {
                let dir = args
                    .next()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty() && !s.starts_with('-'))
                    .ok_or_else(invalid)?;
                data = Some(std::path::absolute(dir)?.join("hrrdarr.db"));
            }
            Some("--host") if host.is_none() => {
                host = Some(
                    args.next()
                        .and_then(|s| s.to_str()?.parse().ok())
                        .ok_or_else(invalid)?,
                )
            }
            Some("--port") if port.is_none() => {
                port = Some(
                    args.next()
                        .and_then(|s| s.to_str()?.parse().ok())
                        .filter(|p| *p != 0)
                        .ok_or_else(invalid)?,
                )
            }
            _ => return Err(invalid().into()),
        }
    }
    // Re-exec so validation, restarts and trial workers all inherit the same overrides.
    let mut process = Command::new(env::current_exe()?);
    if supervise {
        process.arg("--supervise");
    }
    if host.is_some() || port.is_some() {
        let mut bind: std::net::SocketAddr = env::var_os("HRRDARR_BIND")
            .unwrap_or_else(|| "127.0.0.1:8760".into())
            .to_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(invalid)?;
        if let Some(ip) = host {
            bind.set_ip(ip);
        }
        if let Some(port) = port {
            bind.set_port(port);
        }
        process.env("HRRDARR_BIND", bind.to_string());
    }
    if let Some(path) = data {
        if env::var_os("TURSO_DATABASE_URL").is_some() || env::var_os("TURSO_AUTH_TOKEN").is_some()
        {
            return Err(invalid().into());
        }
        process.env("HRRDARR_DATABASE_PATH", path);
    }
    Err(process.exec())
}
