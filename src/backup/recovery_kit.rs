//! Explicit encrypted provider-key and config export/recovery kit.
//!
//! Unencrypted database backups never include `HRRDARR_PROVIDER_KEY`. Operators can export a
//! passphrase-protected recovery kit (Argon2id + AES-256-GCM) via the authenticated API or
//! `hrrdarr export-provider-key`, and recover or verify it offline via `hrrdarr recover-provider-key`.
//! Plaintext key bytes and passphrases are never logged, persisted unencrypted, or returned by HTTP.
use crate::providers::CredentialKey;
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ring::{
    aead, hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, BufRead, IsTerminal, Read, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use ts_rs::TS;

pub const RECOVERY_KIT_FORMAT: u32 = 1;
pub const MIN_PASSPHRASE_BYTES: usize = 12;
pub const MAX_PASSPHRASE_BYTES: usize = 1024;
pub const MAX_KIT_BYTES: u64 = 64 * 1024;
pub const DEFAULT_MEMORY_KIB: u32 = 65_536;
pub const MIN_MEMORY_KIB: u32 = 16_384;
pub const MAX_MEMORY_KIB: u32 = 262_144;
pub const DEFAULT_ITERATIONS: u32 = 3;
pub const MIN_ITERATIONS: u32 = 2;
pub const MAX_ITERATIONS: u32 = 16;
pub const DEFAULT_PARALLELISM: u32 = 1;
pub const MIN_PARALLELISM: u32 = 1;
pub const MAX_PARALLELISM: u32 = 4;

fn zeroize(bytes: &mut [u8]) {
    for b in bytes {
        // Volatile write prevents dead-store elimination on secret buffers.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Raw 32-byte provider key held solely for explicit encrypted recovery-kit export/verification.
/// Never implements Debug, Display, Clone, or Serialize; zeroized on drop.
pub struct RecoveryKeyMaterial([u8; 32]);

impl Drop for RecoveryKeyMaterial {
    fn drop(&mut self) {
        zeroize(&mut self.0);
    }
}

impl RecoveryKeyMaterial {
    pub fn from_hex(value: &str) -> Result<Self, &'static str> {
        if value.len() != 64 {
            return Err("Provider key must contain 64 hexadecimal characters");
        }
        let mut bytes = [0u8; 32];
        for (i, pair) in value.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            let digit = |c: u8| (c as char).to_digit(16).map(|n| n as u8);
            bytes[i] = digit(pair[0])
                .zip(digit(pair[1]))
                .map(|(a, b)| a * 16 + b)
                .ok_or("Provider key must contain 64 hexadecimal characters")?;
        }
        // Confirm the key is also accepted by CredentialKey.
        let _ = CredentialKey::from_hex(value)?;
        Ok(Self(bytes))
    }

    /// Stable non-secret 16-hex fingerprint derived via domain-separated HMAC-SHA256.
    pub fn fingerprint(&self) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.0);
        let tag = hmac::sign(&key, b"hrrdarr/provider-key-fingerprint/v1");
        tag.as_ref()[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    pub fn to_credential_key(&self) -> Result<CredentialKey, &'static str> {
        let mut hex = self.encode_hex();
        let res = CredentialKey::from_hex(&hex);
        unsafe { zeroize(hex.as_bytes_mut()) };
        res
    }

    fn encode_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecoveryKitKdf {
    pub algorithm: String,
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
    pub salt_b64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecoveryKit {
    pub format: u32,
    pub application: String,
    pub application_version: String,
    pub created_at: i64,
    pub key_fingerprint: String,
    pub kdf: RecoveryKitKdf,
    pub cipher: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecoveryKitConfig {
    pub database_name: Option<String>,
    pub backup_folder: Option<String>,
    pub encrypted_credentials: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaintextPayload {
    key_hex: String,
    key_fingerprint: String,
    config: RecoveryKitConfig,
}

#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecoveryKitExportRequest {
    pub passphrase: String,
}

#[derive(Debug, Serialize, TS)]
pub struct RecoveryKitExportResponse {
    pub kit: RecoveryKit,
    pub encrypted_credentials: u64,
}

#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecoveryKitVerifyRequest {
    pub kit: RecoveryKit,
    pub passphrase: String,
}

#[derive(Debug, Serialize, TS)]
pub struct RecoveryKitVerifyResponse {
    pub valid: bool,
    pub key_fingerprint: String,
    pub matches_active_key: bool,
    pub credentials_verified: u64,
    pub config: RecoveryKitConfig,
}

pub struct RecoveredKit {
    pub key: RecoveryKeyMaterial,
    pub key_fingerprint: String,
    pub config: RecoveryKitConfig,
}

pub fn validate_passphrase(passphrase: &str) -> Result<(), &'static str> {
    if passphrase.len() < MIN_PASSPHRASE_BYTES
        || passphrase.len() > MAX_PASSPHRASE_BYTES
        || passphrase.trim().is_empty()
        || passphrase.contains('\0')
    {
        return Err("Passphrase must be 12 to 1024 non-NUL bytes and not blank");
    }
    Ok(())
}

fn kit_aad(fingerprint: &str, kdf: &RecoveryKitKdf) -> String {
    format!(
        "hrrdarr/provider-key-recovery-kit/v1|{}|{}|{}|{}|{}",
        fingerprint, kdf.memory_kib, kdf.iterations, kdf.parallelism, kdf.salt_b64
    )
}

fn derive_kek(
    passphrase: &str,
    salt: &[u8],
    kdf: &RecoveryKitKdf,
) -> Result<[u8; 32], &'static str> {
    if kdf.algorithm != "argon2id"
        || !(MIN_MEMORY_KIB..=MAX_MEMORY_KIB).contains(&kdf.memory_kib)
        || !(MIN_ITERATIONS..=MAX_ITERATIONS).contains(&kdf.iterations)
        || !(MIN_PARALLELISM..=MAX_PARALLELISM).contains(&kdf.parallelism)
    {
        return Err("Unsupported recovery kit KDF parameters");
    }
    let params = Params::new(kdf.memory_kib, kdf.iterations, kdf.parallelism, Some(32))
        .map_err(|_| "Invalid recovery kit KDF parameters")?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; 32];
    argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .map_err(|_| "Key derivation failed")?;
    Ok(out)
}

fn seal_with_kdf(
    key: &RecoveryKeyMaterial,
    passphrase: &str,
    config: RecoveryKitConfig,
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
) -> Result<RecoveryKit, &'static str> {
    validate_passphrase(passphrase)?;
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    let rng = SystemRandom::new();
    rng.fill(&mut salt)
        .map_err(|_| "Random generation failed")?;
    rng.fill(&mut nonce)
        .map_err(|_| "Random generation failed")?;
    let fingerprint = key.fingerprint();
    let kdf = RecoveryKitKdf {
        algorithm: "argon2id".into(),
        memory_kib,
        iterations,
        parallelism,
        salt_b64: BASE64.encode(salt),
    };
    let mut kek = derive_kek(passphrase, &salt, &kdf)?;
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, &kek)
        .map_err(|_| "Encryption initialization failed");
    zeroize(&mut kek);
    let sealing_key = aead::LessSafeKey::new(unbound?);
    let payload = PlaintextPayload {
        key_hex: key.encode_hex(),
        key_fingerprint: fingerprint.clone(),
        config,
    };
    let mut body = serde_json::to_vec(&payload).map_err(|_| "Serialization failed")?;
    // Ensure payload.key_hex is wiped after serialization.
    let mut key_hex_copy = payload.key_hex;
    unsafe { zeroize(key_hex_copy.as_bytes_mut()) };
    let aad = kit_aad(&fingerprint, &kdf);
    let seal_res = sealing_key.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(nonce),
        aead::Aad::from(aad.as_bytes()),
        &mut body,
    );
    if seal_res.is_err() {
        zeroize(&mut body);
        return Err("Recovery kit encryption failed");
    }
    let created_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Ok(RecoveryKit {
        format: RECOVERY_KIT_FORMAT,
        application: super::APPLICATION.into(),
        application_version: env!("CARGO_PKG_VERSION").into(),
        created_at,
        key_fingerprint: fingerprint,
        kdf,
        cipher: "aes-256-gcm".into(),
        nonce_b64: BASE64.encode(nonce),
        ciphertext_b64: BASE64.encode(&body),
    })
}

pub fn seal_recovery_kit(
    key: &RecoveryKeyMaterial,
    passphrase: &str,
    config: RecoveryKitConfig,
) -> Result<RecoveryKit, &'static str> {
    seal_with_kdf(
        key,
        passphrase,
        config,
        DEFAULT_MEMORY_KIB,
        DEFAULT_ITERATIONS,
        DEFAULT_PARALLELISM,
    )
}

pub fn open_recovery_kit(
    kit: &RecoveryKit,
    passphrase: &str,
) -> Result<RecoveredKit, &'static str> {
    validate_passphrase(passphrase)?;
    if kit.format != RECOVERY_KIT_FORMAT
        || kit.application != super::APPLICATION
        || kit.cipher != "aes-256-gcm"
        || kit.key_fingerprint.len() != 16
        || !kit
            .key_fingerprint
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("Unsupported or malformed recovery kit");
    }
    let salt = BASE64
        .decode(&kit.kdf.salt_b64)
        .map_err(|_| "Malformed recovery kit salt")?;
    if salt.len() != 16 {
        return Err("Malformed recovery kit salt");
    }
    let nonce_vec = BASE64
        .decode(&kit.nonce_b64)
        .map_err(|_| "Malformed recovery kit nonce")?;
    let nonce: [u8; 12] = nonce_vec
        .try_into()
        .map_err(|_| "Malformed recovery kit nonce")?;
    let mut ciphertext = BASE64
        .decode(&kit.ciphertext_b64)
        .map_err(|_| "Malformed recovery kit ciphertext")?;
    if ciphertext.len() < 16 || ciphertext.len() > MAX_KIT_BYTES as usize {
        return Err("Malformed recovery kit ciphertext");
    }
    let mut kek = derive_kek(passphrase, &salt, &kit.kdf)?;
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, &kek)
        .map_err(|_| "Decryption initialization failed");
    zeroize(&mut kek);
    let opening_key = aead::LessSafeKey::new(unbound?);
    let aad = kit_aad(&kit.key_fingerprint, &kit.kdf);
    let plain_len = opening_key
        .open_in_place(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(aad.as_bytes()),
            &mut ciphertext,
        )
        .map_err(|_| "Recovery kit decryption failed; verify passphrase and integrity")?
        .len();
    let parsed: Result<PlaintextPayload, _> = serde_json::from_slice(&ciphertext[..plain_len]);
    zeroize(&mut ciphertext);
    let mut payload = parsed.map_err(|_| "Recovery kit payload is malformed")?;
    let material = RecoveryKeyMaterial::from_hex(&payload.key_hex);
    unsafe { zeroize(payload.key_hex.as_bytes_mut()) };
    let material = material?;
    let computed_fp = material.fingerprint();
    if computed_fp != kit.key_fingerprint || computed_fp != payload.key_fingerprint {
        return Err("Recovery kit key fingerprint mismatch");
    }
    Ok(RecoveredKit {
        key: material,
        key_fingerprint: computed_fp,
        config: payload.config,
    })
}

/// Verifies that `key` unlocks every sealed credential row in a local database (read-only).
pub async fn verify_database_credentials(
    db_path: &Path,
    key: &CredentialKey,
) -> Result<u64, &'static str> {
    let db = libsql::Builder::new_local(db_path)
        .flags(libsql::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .build()
        .await
        .map_err(|_| "Could not open database for credential verification")?;
    let c = db
        .connect()
        .map_err(|_| "Could not connect to database for credential verification")?;
    verify_connection_credentials(&c, key).await
}

async fn table_exists(c: &libsql::Connection, table: &str) -> Result<bool, &'static str> {
    let exists: i64 = c
        .query(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name=?1",
            [table],
        )
        .await
        .map_err(|_| "Credential verification query failed")?
        .next()
        .await
        .map_err(|_| "Credential verification query failed")?
        .ok_or("Credential verification query failed")?
        .get(0)
        .map_err(|_| "Credential verification query failed")?;
    Ok(exists > 0)
}

pub(crate) async fn verify_connection_credentials(
    c: &libsql::Connection,
    key: &CredentialKey,
) -> Result<u64, &'static str> {
    let mut verified = 0u64;
    type CredentialVerifier = fn(&CredentialKey, &str, &str, &[u8]) -> bool;
    let specs: [(&str, CredentialVerifier); 3] = [
        ("providers", CredentialKey::can_open_provider),
        ("notifications", CredentialKey::can_open_notification),
        ("import_lists", CredentialKey::can_open_import_list),
    ];
    for (table, check) in specs {
        if !table_exists(c, table).await? {
            continue;
        }
        let mut rows = c
            .query(
                &format!(
                    "SELECT id, implementation, credentials FROM {table} WHERE credentials IS NOT NULL"
                ),
                (),
            )
            .await
            .map_err(|_| "Credential verification query failed")?;
        while let Some(row) = rows
            .next()
            .await
            .map_err(|_| "Credential verification query failed")?
        {
            let id: String = row.get(0).map_err(|_| "Invalid credential row")?;
            let implementation: String = row.get(1).map_err(|_| "Invalid credential row")?;
            let blob: Vec<u8> = row.get(2).map_err(|_| "Invalid credential row")?;
            if !check(key, &id, &implementation, &blob) {
                return Err("Recovery key cannot unlock stored credentials in database");
            }
            verified += 1;
        }
    }
    if table_exists(c, "import_list_oauth_connections").await? {
        let mut rows = c
            .query(
                "SELECT conn.list_id, list.implementation, conn.credentials
                 FROM import_list_oauth_connections conn
                 LEFT JOIN import_lists list ON list.id = conn.list_id
                 WHERE conn.credentials IS NOT NULL",
                (),
            )
            .await
            .map_err(|_| "Credential verification query failed")?;
        while let Some(row) = rows
            .next()
            .await
            .map_err(|_| "Credential verification query failed")?
        {
            let id: String = row.get(0).map_err(|_| "Invalid OAuth credential row")?;
            let implementation: Option<String> =
                row.get(1).map_err(|_| "Invalid OAuth credential row")?;
            let blob: Vec<u8> = row.get(2).map_err(|_| "Invalid OAuth credential row")?;
            let provider = implementation
                .as_deref()
                .and_then(crate::import_lists::authorization::Provider::of)
                .ok_or("Recovery key cannot verify unknown import-list OAuth credential")?;
            if !key.can_open_import_list(&id, provider.token_context(), &blob) {
                return Err("Recovery key cannot unlock stored import-list OAuth credentials");
            }
            verified += 1;
        }
    }
    if table_exists(c, "notification_oauth_connections").await? {
        let mut rows = c
            .query(
                "SELECT conn.notification_id, notif.implementation, conn.credentials
                 FROM notification_oauth_connections conn
                 LEFT JOIN notifications notif ON notif.id = conn.notification_id
                 WHERE conn.credentials IS NOT NULL",
                (),
            )
            .await
            .map_err(|_| "Credential verification query failed")?;
        while let Some(row) = rows
            .next()
            .await
            .map_err(|_| "Credential verification query failed")?
        {
            let id: String = row.get(0).map_err(|_| "Invalid OAuth credential row")?;
            let implementation: Option<String> =
                row.get(1).map_err(|_| "Invalid OAuth credential row")?;
            let blob: Vec<u8> = row.get(2).map_err(|_| "Invalid OAuth credential row")?;
            let provider = implementation
                .as_deref()
                .and_then(crate::notifications::authorization::Provider::of)
                .ok_or("Recovery key cannot verify unknown notification OAuth credential")?;
            if !key.can_open_notification(&id, provider.token_context(), &blob) {
                return Err("Recovery key cannot unlock stored notification OAuth credentials");
            }
            verified += 1;
        }
    }
    Ok(verified)
}

#[cfg(unix)]
struct EchoGuard {
    original: rustix::termios::Termios,
}

#[cfg(unix)]
impl EchoGuard {
    fn disable_echo() -> Result<Self, &'static str> {
        let stdin = io::stdin();
        let original = rustix::termios::tcgetattr(&stdin)
            .map_err(|_| "Cannot configure terminal to hide passphrase input")?;
        let mut hidden = original.clone();
        hidden.local_modes.remove(rustix::termios::LocalModes::ECHO);
        rustix::termios::tcsetattr(&stdin, rustix::termios::OptionalActions::Now, &hidden)
            .map_err(|_| "Cannot disable terminal echo for passphrase input")?;
        Ok(Self { original })
    }
}

#[cfg(unix)]
impl Drop for EchoGuard {
    fn drop(&mut self) {
        let _ = rustix::termios::tcsetattr(
            io::stdin(),
            rustix::termios::OptionalActions::Now,
            &self.original,
        );
    }
}

fn read_passphrase_env_or_stdin() -> Result<String, &'static str> {
    if let Ok(value) = std::env::var("HRRDARR_RECOVERY_PASSPHRASE") {
        validate_passphrase(&value)?;
        return Ok(value);
    }
    let stdin = io::stdin();
    let is_tty = stdin.is_terminal();
    #[cfg(unix)]
    let _echo_guard = if is_tty {
        let guard = EchoGuard::disable_echo()?;
        let _ = write!(io::stderr(), "Recovery passphrase: ");
        let _ = io::stderr().flush();
        Some(guard)
    } else {
        None
    };
    #[cfg(not(unix))]
    if is_tty {
        return Err(
            "Refusing to read passphrase with echo enabled on an interactive terminal; set HRRDARR_RECOVERY_PASSPHRASE or pipe via stdin",
        );
    }
    let mut line = String::new();
    let read_res = stdin.lock().read_line(&mut line);
    if is_tty {
        let _ = writeln!(io::stderr());
    }
    read_res.map_err(|_| "Failed to read passphrase")?;
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    validate_passphrase(&line)?;
    Ok(line)
}

fn write_private_new(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let mut file = options
        .open(path)
        .map_err(|_| "Could not create private output file (must not already exist)")?;
    file.write_all(bytes)
        .map_err(|_| "Could not write private output file")?;
    file.sync_all()
        .map_err(|_| "Could not sync private output file")?;
    Ok(())
}

fn read_private_kit(path: &Path) -> Result<RecoveryKit, &'static str> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = options
        .open(path)
        .map_err(|_| "Could not open recovery kit file")?;
    let meta = file
        .metadata()
        .map_err(|_| "Could not stat recovery kit file")?;
    if !meta.is_file() || meta.len() > MAX_KIT_BYTES {
        return Err("Recovery kit file is not a bounded regular file");
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_KIT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read recovery kit file")?;
    if bytes.len() as u64 > MAX_KIT_BYTES {
        return Err("Recovery kit file exceeds maximum size");
    }
    serde_json::from_slice(&bytes).map_err(|_| "Recovery kit JSON is malformed")
}

/// Offline CLI: `hrrdarr export-provider-key <output.json> [--database <path>]`
pub async fn run_export_cli(args: &[std::ffi::OsString]) -> Result<(), &'static str> {
    let (out_path, db_path) = match args {
        [out] => (Path::new(out), None),
        [out, flag, db] if flag == "--database" => (Path::new(out), Some(Path::new(db))),
        _ => {
            eprintln!("usage: hrrdarr export-provider-key <output-kit.json> [--database <db>]");
            return Err("invalid export-provider-key arguments");
        }
    };
    let mut raw_key = std::env::var("HRRDARR_PROVIDER_KEY")
        .map_err(|_| "HRRDARR_PROVIDER_KEY must be set in the environment")?;
    let material = RecoveryKeyMaterial::from_hex(&raw_key);
    unsafe { zeroize(raw_key.as_bytes_mut()) };
    let material = material?;
    let mut passphrase = read_passphrase_env_or_stdin()?;
    let mut config = RecoveryKitConfig::default();
    if let Some(db) = db_path {
        let cred_key = material.to_credential_key()?;
        let count = verify_database_credentials(db, &cred_key).await?;
        config.database_name = db.file_name().and_then(|n| n.to_str()).map(str::to_owned);
        config.encrypted_credentials = Some(count);
    }
    let kit = seal_recovery_kit(&material, &passphrase, config);
    unsafe { zeroize(passphrase.as_bytes_mut()) };
    let kit = kit?;
    let json = serde_json::to_vec_pretty(&kit).map_err(|_| "Could not encode recovery kit")?;
    write_private_new(out_path, &json)?;
    println!(
        "event=provider_key_kit_exported fingerprint={}",
        kit.key_fingerprint
    );
    Ok(())
}

/// Offline CLI: `hrrdarr recover-provider-key <kit.json> [--env-out <path>] [--verify-db <db>]`
pub async fn run_recover_cli(args: &[std::ffi::OsString]) -> Result<(), &'static str> {
    let Some(kit_path) = args.first().map(Path::new) else {
        eprintln!(
            "usage: hrrdarr recover-provider-key <kit.json> [--env-out <env-file>] [--verify-db <db>]"
        );
        return Err("invalid recover-provider-key arguments");
    };
    let mut env_out: Option<&Path> = None;
    let mut verify_db: Option<&Path> = None;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--env-out" && i + 1 < args.len() {
            env_out = Some(Path::new(&args[i + 1]));
            i += 2;
        } else if args[i] == "--verify-db" && i + 1 < args.len() {
            verify_db = Some(Path::new(&args[i + 1]));
            i += 2;
        } else {
            return Err("unknown recover-provider-key argument");
        }
    }
    let kit = read_private_kit(kit_path)?;
    let mut passphrase = read_passphrase_env_or_stdin()?;
    let recovered = open_recovery_kit(&kit, &passphrase);
    unsafe { zeroize(passphrase.as_bytes_mut()) };
    let recovered = recovered?;
    let mut verified = 0u64;
    if let Some(db) = verify_db {
        let cred_key = recovered.key.to_credential_key()?;
        verified = verify_database_credentials(db, &cred_key).await?;
    }
    if let Some(out) = env_out {
        let mut line = format!("HRRDARR_PROVIDER_KEY={}\n", recovered.key.encode_hex());
        let res = write_private_new(out, line.as_bytes());
        unsafe { zeroize(line.as_bytes_mut()) };
        res?;
    }
    println!(
        "event=provider_key_recovered fingerprint={} credentials_verified={}",
        recovered.key_fingerprint, verified
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recovery_verifies_both_oauth_stores_without_static_credentials() {
        let db = libsql::Builder::new_local(":memory:")
            .build()
            .await
            .unwrap();
        let c = db.connect().unwrap();
        c.execute_batch(
            "CREATE TABLE import_lists(id TEXT, implementation TEXT, credentials BLOB);
            CREATE TABLE notifications(id TEXT, implementation TEXT, credentials BLOB);
            CREATE TABLE import_list_oauth_connections(list_id TEXT, credentials BLOB);
            CREATE TABLE notification_oauth_connections(notification_id TEXT, credentials BLOB);
            INSERT INTO import_lists VALUES('l','trakt',NULL);
            INSERT INTO notifications VALUES('n','trakt',NULL);",
        )
        .await
        .unwrap();
        let key = CredentialKey::from_hex(&"5a".repeat(32)).unwrap();
        let wrong = CredentialKey::from_hex(&"6b".repeat(32)).unwrap();
        let list = key
            .seal_import_list(
                "l",
                crate::import_lists::authorization::Provider::Trakt.token_context(),
                b"test",
            )
            .unwrap();
        let notification = key
            .seal_notification(
                "n",
                crate::notifications::authorization::Provider::Trakt.token_context(),
                b"test",
            )
            .unwrap();
        c.execute(
            "INSERT INTO import_list_oauth_connections VALUES('l',?1)",
            [list],
        )
        .await
        .unwrap();
        assert!(verify_connection_credentials(&c, &wrong).await.is_err());
        c.execute(
            "INSERT INTO notification_oauth_connections VALUES('n',?1)",
            [notification],
        )
        .await
        .unwrap();
        assert_eq!(verify_connection_credentials(&c, &key).await.unwrap(), 2);
        c.execute("DELETE FROM import_list_oauth_connections", ())
            .await
            .unwrap();
        assert!(verify_connection_credentials(&c, &wrong).await.is_err());
    }

    #[test]
    fn recovery_kit_round_trips_and_rejects_wrong_passphrase_or_tampering() {
        let hex_key = "5a".repeat(32);
        let material = RecoveryKeyMaterial::from_hex(&hex_key).unwrap();
        let passphrase = "correct-horse-battery-staple";
        let kit = seal_with_kdf(
            &material,
            passphrase,
            RecoveryKitConfig {
                database_name: Some("hrrdarr.db".into()),
                backup_folder: None,
                encrypted_credentials: Some(3),
            },
            MIN_MEMORY_KIB,
            MIN_ITERATIONS,
            MIN_PARALLELISM,
        )
        .unwrap();
        let serialized = serde_json::to_string(&kit).unwrap();
        assert!(!serialized.contains(&hex_key));
        assert!(!serialized.contains(passphrase));
        assert_eq!(kit.key_fingerprint, material.fingerprint());

        let recovered = open_recovery_kit(&kit, passphrase).unwrap();
        assert_eq!(recovered.key_fingerprint, material.fingerprint());
        assert_eq!(recovered.config.encrypted_credentials, Some(3));
        assert_eq!(recovered.key.encode_hex(), hex_key);

        assert!(open_recovery_kit(&kit, "wrong-passphrase-value").is_err());

        let mut tampered_fp = kit.clone();
        tampered_fp.key_fingerprint = "0000000000000000".into();
        assert!(open_recovery_kit(&tampered_fp, passphrase).is_err());

        let mut tampered_kdf = kit.clone();
        tampered_kdf.kdf.iterations += 1;
        assert!(open_recovery_kit(&tampered_kdf, passphrase).is_err());

        assert!(validate_passphrase("short").is_err());
        assert!(validate_passphrase("            ").is_err());
    }
}
