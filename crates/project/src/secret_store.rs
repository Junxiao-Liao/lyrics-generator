use anyhow::{Context, Result};

const SERVICE_NAME: &str = "lyrics-generator";

pub fn store_cloud_api_key(account: &str, api_key: &str) -> Result<()> {
    keyring::Entry::new(SERVICE_NAME, account)
        .context("failed to open OS keychain entry")?
        .set_password(api_key)
        .context("failed to store API key in OS keychain")
}

pub fn load_cloud_api_key(account: &str) -> Result<Option<String>> {
    let entry = keyring::Entry::new(SERVICE_NAME, account)
        .context("failed to open OS keychain entry")?;
    match entry.get_password() {
        Ok(secret) if !secret.is_empty() => Ok(Some(secret)),
        Ok(_) => Ok(None),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error).context("failed to read API key from OS keychain"),
    }
}

pub fn delete_cloud_api_key(account: &str) -> Result<()> {
    let entry = keyring::Entry::new(SERVICE_NAME, account)
        .context("failed to open OS keychain entry")?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error).context("failed to delete API key from OS keychain"),
    }
}

pub fn cloud_key_account(base_url: &str, model: &str) -> String {
    format!("cloud-api:{}:{}", base_url.trim(), model.trim())
}
