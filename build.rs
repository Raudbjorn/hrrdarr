use std::env::{self, VarError};
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    println!("cargo::rerun-if-env-changed=SOURCE_DATE_EPOCH");
    for path in ["build.rs", "Cargo.toml", "Cargo.lock", "src", "migrations"] {
        println!("cargo::rerun-if-changed={path}");
    }

    let epoch = match env::var("SOURCE_DATE_EPOCH") {
        Ok(value) => value.parse::<i64>().ok().filter(|v| *v >= 0),
        Err(VarError::NotPresent) => Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("build clock predates Unix epoch")
                .as_secs() as i64,
        ),
        Err(VarError::NotUnicode(_)) => None,
    }
    .expect("SOURCE_DATE_EPOCH must be non-negative Unix seconds");
    println!("cargo::rustc-env=HRRDARR_BUILD_EPOCH={epoch}");
    let compiler = std::process::Command::new(env::var_os("RUSTC").unwrap())
        .arg("--version")
        .output()
        .unwrap();
    let version = std::str::from_utf8(&compiler.stdout)
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap();
    println!("cargo::rustc-env=HRRDARR_RUST_VERSION={version}");
}
