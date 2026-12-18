use crate::app_paths::{AppPaths, StorageMode};
use crate::encrypted_vault::{
    delete_secret, inspect_secret, load_secret, masked_api_key_fingerprint, store_secret,
};
use anyhow::{Context, Result};
use uuid::Uuid;

const SERVICE_NAME: &str = "lyrics-generator";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretStorageBackend {
    OsKeychain,
    EncryptedLocalVault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedApiKeyInfo {
    pub backend: SecretStorageBackend,
    pub masked_fingerprint: String,
}

pub fn profile_key_account(profile_id: Uuid) -> String {
    format!("api-profile:{profile_id}")
}

pub fn store_profile_api_key(
    paths: &AppPaths,
    profile_id: Uuid,
    api_key: &str,
) -> Result<SavedApiKeyInfo> {
    if matches!(paths.storage_mode, StorageMode::Portable) {
        return store_in_encrypted_vault(paths, profile_id, api_key);
    }
    if let Ok(entry) = keychain_entry(profile_id) {
        let stored = entry.set_password(api_key).is_ok()
            && entry.get_password().ok().as_deref() == Some(api_key);
        if stored {
            let _ = delete_secret(paths, profile_id);
            return Ok(SavedApiKeyInfo {
                backend: SecretStorageBackend::OsKeychain,
                masked_fingerprint: masked_api_key_fingerprint(api_key),
            });
        }
        let _ = entry.delete_credential();
    }
    store_in_encrypted_vault(paths, profile_id, api_key)
}

pub fn load_profile_api_key(
    paths: &AppPaths,
    profile_id: Uuid,
) -> Result<Option<(String, SecretStorageBackend)>> {
    if !matches!(paths.storage_mode, StorageMode::Portable) {
        if let Ok(entry) = keychain_entry(profile_id) {
            match entry.get_password() {
                Ok(secret) if !secret.is_empty() => {
                    return Ok(Some((secret, SecretStorageBackend::OsKeychain)))
                }
                Ok(_) => {}
                Err(keyring::Error::NoEntry) => {}
                Err(_) => {}
            }
        }
    }
    Ok(load_secret(paths, profile_id)?
        .map(|secret| (secret, SecretStorageBackend::EncryptedLocalVault)))
}

pub fn inspect_saved_api_key(paths: &AppPaths, profile_id: Uuid) -> Option<SavedApiKeyInfo> {
    if !matches!(paths.storage_mode, StorageMode::Portable) {
        if let Ok(entry) = keychain_entry(profile_id) {
            if let Ok(secret) = entry.get_password() {
                if !secret.is_empty() {
                    return Some(SavedApiKeyInfo {
                        backend: SecretStorageBackend::OsKeychain,
                        masked_fingerprint: masked_api_key_fingerprint(&secret),
                    });
                }
            }
        }
    }
    inspect_secret(paths, profile_id)
        .ok()
        .flatten()
        .map(|masked_fingerprint| SavedApiKeyInfo {
            backend: SecretStorageBackend::EncryptedLocalVault,
            masked_fingerprint,
        })
}

pub fn delete_profile_api_key(paths: &AppPaths, profile_id: Uuid) -> Result<()> {
    if !matches!(paths.storage_mode, StorageMode::Portable) {
        if let Ok(entry) = keychain_entry(profile_id) {
            let _ = entry.delete_credential();
        }
    }
    delete_secret(paths, profile_id)
}

fn store_in_encrypted_vault(
    paths: &AppPaths,
    profile_id: Uuid,
    api_key: &str,
) -> Result<SavedApiKeyInfo> {
    let masked_fingerprint = store_secret(paths, profile_id, api_key)?;
    Ok(SavedApiKeyInfo {
        backend: SecretStorageBackend::EncryptedLocalVault,
        masked_fingerprint,
    })
}

fn keychain_entry(profile_id: Uuid) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE_NAME, &profile_key_account(profile_id))
        .context("failed to open OS keychain entry")
}
