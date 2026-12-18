use crate::app_paths::AppPaths;
use crate::atomic_file::{replace_file_atomically, temporary_neighbor_path};
use anyhow::{bail, Context, Result};
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;
use zeroize::Zeroizing;

const VAULT_SCHEMA_VERSION: u32 = 1;
const VAULT_KEY_DERIVATION_INFO: &[u8] = b"lyrics-generator-secret-vault-v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SecretVaultFile {
    schema_version: u32,
    salt_base64: String,
    #[serde(default)]
    entries: HashMap<String, SecretVaultEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SecretVaultEntry {
    nonce_base64: String,
    ciphertext_base64: String,
    fingerprint: String,
}

pub fn vault_file_path(paths: &AppPaths) -> PathBuf {
    paths.config_dir.join("secrets.vault.json")
}

pub fn vault_key_file_path(paths: &AppPaths) -> PathBuf {
    paths.config_dir.join(".vault.key")
}

pub fn masked_api_key_fingerprint(secret: &str) -> String {
    if secret.chars().count() >= 8 {
        let suffix = secret
            .chars()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>();
        format!("••••{suffix}")
    } else {
        "••••".to_string()
    }
}

pub fn store_secret(paths: &AppPaths, profile_id: Uuid, secret: &str) -> Result<String> {
    if secret.trim().is_empty() {
        bail!("cannot store an empty API key");
    }
    let mut vault = load_vault(paths)?.unwrap_or_else(new_vault);
    let master_key = load_or_create_master_key(paths)?;
    let encryption_key = derive_encryption_key(&master_key, &vault_salt(&vault)?)?;
    let cipher = XChaCha20Poly1305::new_from_slice(&encryption_key)
        .context("failed to initialize secret vault cipher")?;
    let mut nonce_bytes = [0_u8; 24];
    OsRng.fill_bytes(&mut nonce_bytes);
    let associated_data = profile_key_account(profile_id);
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce_bytes),
            Payload {
                msg: secret.as_bytes(),
                aad: associated_data.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("failed to encrypt API key"))?;
    let fingerprint = masked_api_key_fingerprint(secret);
    vault.entries.insert(
        profile_id.to_string(),
        SecretVaultEntry {
            nonce_base64: base64::engine::general_purpose::STANDARD.encode(nonce_bytes),
            ciphertext_base64: base64::engine::general_purpose::STANDARD.encode(ciphertext),
            fingerprint: fingerprint.clone(),
        },
    );
    save_vault(paths, &vault)?;
    Ok(fingerprint)
}

pub fn load_secret(paths: &AppPaths, profile_id: Uuid) -> Result<Option<String>> {
    let Some(vault) = load_vault(paths)? else {
        return Ok(None);
    };
    let Some(entry) = vault.entries.get(&profile_id.to_string()) else {
        return Ok(None);
    };
    let nonce = base64::engine::general_purpose::STANDARD
        .decode(&entry.nonce_base64)
        .context("secret vault nonce is not valid base64")?;
    if nonce.len() != 24 {
        bail!("secret vault nonce has an invalid length");
    }
    let ciphertext = base64::engine::general_purpose::STANDARD
        .decode(&entry.ciphertext_base64)
        .context("secret vault ciphertext is not valid base64")?;
    let master_key = load_or_create_master_key(paths)?;
    let encryption_key = derive_encryption_key(&master_key, &vault_salt(&vault)?)?;
    let cipher = XChaCha20Poly1305::new_from_slice(&encryption_key)
        .context("failed to initialize secret vault cipher")?;
    let associated_data = profile_key_account(profile_id);
    let plaintext = cipher
        .decrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: ciphertext.as_slice(),
                aad: associated_data.as_bytes(),
            },
        )
        .map_err(|_| {
            anyhow::anyhow!(
                "secret vault authentication failed; the vault may have been tampered with"
            )
        })?;
    let secret = Zeroizing::new(
        String::from_utf8(plaintext).context("secret vault plaintext is not valid UTF-8")?,
    );
    Ok(Some(secret.to_string()))
}

pub fn inspect_secret(paths: &AppPaths, profile_id: Uuid) -> Result<Option<String>> {
    let Some(vault) = load_vault(paths)? else {
        return Ok(None);
    };
    Ok(vault
        .entries
        .get(&profile_id.to_string())
        .map(|entry| entry.fingerprint.clone()))
}

pub fn delete_secret(paths: &AppPaths, profile_id: Uuid) -> Result<()> {
    let Some(mut vault) = load_vault(paths)? else {
        return Ok(());
    };
    if vault.entries.remove(&profile_id.to_string()).is_some() {
        save_vault(paths, &vault)?;
    }
    Ok(())
}

fn profile_key_account(profile_id: Uuid) -> String {
    format!("api-profile:{profile_id}")
}

fn new_vault() -> SecretVaultFile {
    let mut salt = [0_u8; 32];
    OsRng.fill_bytes(&mut salt);
    SecretVaultFile {
        schema_version: VAULT_SCHEMA_VERSION,
        salt_base64: base64::engine::general_purpose::STANDARD.encode(salt),
        entries: HashMap::new(),
    }
}

fn load_vault(paths: &AppPaths) -> Result<Option<SecretVaultFile>> {
    let path = vault_file_path(paths);
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(None);
    };
    let vault: SecretVaultFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("failed to parse secret vault {}", path.display()))?;
    if vault.schema_version != VAULT_SCHEMA_VERSION {
        bail!("unsupported secret vault schema version");
    }
    Ok(Some(vault))
}

fn save_vault(paths: &AppPaths, vault: &SecretVaultFile) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(vault).context("failed to serialize secret vault")?;
    write_secret_bytes_atomically(&vault_file_path(paths), &bytes)
}

fn vault_salt(vault: &SecretVaultFile) -> Result<Vec<u8>> {
    let salt = base64::engine::general_purpose::STANDARD
        .decode(&vault.salt_base64)
        .context("secret vault salt is not valid base64")?;
    if salt.len() != 32 {
        bail!("secret vault salt has an invalid length");
    }
    Ok(salt)
}

fn load_or_create_master_key(paths: &AppPaths) -> Result<Zeroizing<Vec<u8>>> {
    let path = vault_key_file_path(paths);
    if let Ok(encoded) = std::fs::read_to_string(&path) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .context("secret vault master key is not valid base64")?;
        if bytes.len() != 32 {
            bail!("secret vault master key has an invalid length");
        }
        return Ok(Zeroizing::new(bytes));
    }
    let mut key = Zeroizing::new(vec![0_u8; 32]);
    OsRng.fill_bytes(key.as_mut_slice());
    let encoded = base64::engine::general_purpose::STANDARD.encode(key.as_slice());
    write_secret_bytes_atomically(&path, encoded.as_bytes())?;
    Ok(key)
}

fn derive_encryption_key(master_key: &[u8], salt: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let hkdf = Hkdf::<Sha256>::new(Some(salt), master_key);
    let mut key = Zeroizing::new(vec![0_u8; 32]);
    hkdf.expand(VAULT_KEY_DERIVATION_INFO, key.as_mut_slice())
        .map_err(|_| anyhow::anyhow!("failed to derive secret vault encryption key"))?;
    Ok(key)
}

fn write_secret_bytes_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let temporary_path = temporary_neighbor_path(path, "secret-write");
    let write_result = (|| -> Result<()> {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary_path)
            .with_context(|| format!("failed to create {}", temporary_path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("failed to write {}", temporary_path.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to sync {}", temporary_path.display()))?;
        drop(file);
        replace_file_atomically(&temporary_path, path)?;
        restrict_owner_permissions(path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temporary_path);
    }
    write_result
}

#[cfg(unix)]
fn restrict_owner_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("failed to secure permissions on {}", path.display()))?;
    Ok(())
}

#[cfg(not(unix))]
fn restrict_owner_permissions(_path: &Path) -> Result<()> {
    Ok(())
}
