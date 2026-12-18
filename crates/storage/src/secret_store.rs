use anyhow::{Context, Result};
use uuid::Uuid;

const SERVICE_NAME: &str = "lyrics-generator";

pub fn profile_key_account(profile_id: Uuid) -> String {
    format!("api-profile:{profile_id}")
}

pub fn store_profile_api_key(profile_id: Uuid, api_key: &str) -> Result<()> {
    keyring::Entry::new(SERVICE_NAME, &profile_key_account(profile_id))
        .context("failed to open OS keychain entry")?
        .set_password(api_key)
        .context("failed to store API key in OS keychain")
}

pub fn load_profile_api_key(profile_id: Uuid) -> Result<Option<String>> {
    let entry = keyring::Entry::new(SERVICE_NAME, &profile_key_account(profile_id))
        .context("failed to open OS keychain entry")?;
    match entry.get_password() {
        Ok(secret) if !secret.is_empty() => Ok(Some(secret)),
        Ok(_) => Ok(None),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error).context("failed to read API key from OS keychain"),
    }
}

pub fn delete_profile_api_key(profile_id: Uuid) -> Result<()> {
    let entry = keyring::Entry::new(SERVICE_NAME, &profile_key_account(profile_id))
        .context("failed to open OS keychain entry")?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error).context("failed to delete API key from OS keychain"),
    }
}
