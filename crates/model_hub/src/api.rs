use anyhow::{Context, Result};
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, USER_AGENT};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone)]
pub struct HuggingFaceClient {
    client: Client,
    endpoint: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HfSibling {
    pub rfilename: String,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HfModelInfo {
    pub id: String,
    #[serde(default)]
    pub sha: Option<String>,
    #[serde(default, rename = "lastModified")]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub siblings: Vec<HfSibling>,
    #[serde(default, rename = "cardData")]
    pub card_data: Option<serde_json::Value>,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub gated: Option<serde_json::Value>,
    #[serde(default)]
    pub downloads: Option<u64>,
    #[serde(default)]
    pub likes: Option<u64>,
}

impl HuggingFaceClient {
    pub fn new(token: Option<String>) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static("lyrics-generator/0.1"));
        if let Some(token) = token.filter(|token| !token.trim().is_empty()) {
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {}", token.trim()))
                    .context("invalid Hugging Face token characters")?,
            );
        }
        let client = Client::builder()
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(600))
            .build()
            .context("failed to construct Hugging Face HTTP client")?;
        Ok(Self {
            client,
            endpoint: "https://huggingface.co".to_string(),
        })
    }

    pub fn search_models(&self, query: &str, limit: usize) -> Result<Vec<HfModelInfo>> {
        let url = format!("{}/api/models", self.endpoint);
        let response = self
            .client
            .get(url)
            .query(&[
                ("search", query),
                ("limit", &limit.min(100).to_string()),
                ("full", "true"),
            ])
            .send()
            .context("Hugging Face model search request failed")?
            .error_for_status()
            .context("Hugging Face model search returned an error")?;
        response.json().context("failed to decode Hugging Face search results")
    }

    pub fn search_inference_models(&self, query: &str, limit: usize) -> Result<Vec<HfModelInfo>> {
        let limit = limit.min(100).to_string();
        let url = format!("{}/api/models", self.endpoint);
        let response = self
            .client
            .get(url)
            .query(&[
                ("search", query),
                ("limit", limit.as_str()),
                ("full", "true"),
                ("inference_provider", "all"),
                ("pipeline_tag", "text-generation"),
            ])
            .send()
            .context("Hugging Face inference model search request failed")?
            .error_for_status()
            .context("Hugging Face inference model search returned an error")?;
        response
            .json()
            .context("failed to decode Hugging Face inference search results")
    }

    pub fn model_info(&self, repository: &str, revision: Option<&str>) -> Result<HfModelInfo> {
        let mut url = format!("{}/api/models/{}", self.endpoint, repository);
        if let Some(revision) = revision {
            url.push_str("?revision=");
            url.push_str(revision);
        }
        let response = self
            .client
            .get(url)
            .query(&[("files_metadata", "true")])
            .send()
            .with_context(|| format!("failed to fetch model metadata for {}", repository))?
            .error_for_status()
            .with_context(|| format!("Hugging Face metadata request failed for {}", repository))?;
        response.json().context("failed to decode Hugging Face model metadata")
    }

    pub fn resolve_url(&self, repository: &str, revision: &str, file_path: &str) -> String {
        format!(
            "{}/{}/resolve/{}/{}",
            self.endpoint, repository, revision, file_path
        )
    }

    pub fn get(&self, url: &str) -> reqwest::blocking::RequestBuilder {
        self.client.get(url)
    }
}
