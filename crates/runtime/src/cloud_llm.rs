use crate::external_llm::{lyric_prompt, parse_lines, replace_line_text};
use anyhow::{Context, Result};
use lyrics_core::model::CloudApiModelConfig;
use lyrics_core::music::MusicalAnalysis;
use lyrics_core::pipeline::{GeneratedSong, GenerationPreferences};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub fn cloud_lyric_model_enabled(preferences: &GenerationPreferences) -> bool {
    preferences
        .cloud_lyric_model
        .as_ref()
        .map(|config| config.enabled)
        .unwrap_or(false)
}

pub fn apply_cloud_lyric_model(
    analysis: &MusicalAnalysis,
    preferences: &GenerationPreferences,
    mut generated: GeneratedSong,
) -> Result<GeneratedSong> {
    let Some(config) = preferences
        .cloud_lyric_model
        .clone()
        .filter(|config| config.enabled)
    else {
        return Ok(generated);
    };
    if config.base_url.trim().is_empty() {
        anyhow::bail!("cloud lyric API base URL is empty");
    }
    if config.model.trim().is_empty() {
        anyhow::bail!("cloud lyric API model is empty");
    }
    let line_count = generated.lyrics.lines.len();
    if line_count == 0 {
        return Ok(generated);
    }
    let syllable_counts = generated
        .lyrics
        .lines
        .iter()
        .map(|line| line.syllables.len())
        .collect::<Vec<_>>();
    let prompt = lyric_prompt(analysis, preferences, &syllable_counts);
    let response_text = invoke_chat_completion(&config, &prompt)?;
    let lines = parse_lines(&response_text, line_count);
    if lines.is_empty() {
        anyhow::bail!("cloud lyric model returned no usable lyric lines");
    }
    let language = generated.lyrics.language.clone();
    for (line, text) in generated.lyrics.lines.iter_mut().zip(lines) {
        replace_line_text(line, &text, &language);
    }
    generated.singing_metadata = lyrics_core::pipeline::singing_metadata(&generated.lyrics);
    generated.validation_issues = lyrics_core::lyrics::validate_alignment(&generated.lyrics);
    Ok(generated)
}

#[derive(Serialize)]
struct ChatCompletionRequest<'a> {
    model: &'a str,
    messages: Vec<ChatCompletionMessageRequest<'a>>,
    temperature: f32,
    max_tokens: u32,
}

#[derive(Serialize)]
struct ChatCompletionMessageRequest<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatCompletionChoice>,
}

#[derive(Deserialize)]
struct ChatCompletionChoice {
    message: ChatCompletionMessage,
}

#[derive(Deserialize)]
struct ChatCompletionMessage {
    content: Option<ChatCompletionContent>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ChatCompletionContent {
    Text(String),
    Parts(Vec<ChatCompletionContentPart>),
}

#[derive(Deserialize)]
struct ChatCompletionContentPart {
    text: Option<String>,
}

impl ChatCompletionContent {
    fn into_text(self) -> String {
        match self {
            Self::Text(text) => text,
            Self::Parts(parts) => parts
                .into_iter()
                .filter_map(|part| part.text)
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

fn invoke_chat_completion(config: &CloudApiModelConfig, prompt: &str) -> Result<String> {
    let client = Client::builder()
        .timeout(Duration::from_secs(config.timeout_seconds.max(1)))
        .build()
        .context("failed to construct cloud lyric API client")?;
    let system_prompt = "You are a songwriting assistant. Write original singable lyrics only; never reproduce existing copyrighted lyrics.";
    let request_body = ChatCompletionRequest {
        model: config.model.trim(),
        messages: vec![
            ChatCompletionMessageRequest {
                role: "system",
                content: system_prompt,
            },
            ChatCompletionMessageRequest {
                role: "user",
                content: prompt,
            },
        ],
        temperature: config.temperature,
        max_tokens: config.max_output_tokens,
    };
    let endpoint = chat_completions_url(&config.base_url);
    let api_key = resolve_api_key(config);
    let mut request = client.post(endpoint.clone()).json(&request_body);
    if let Some(api_key) = api_key.as_deref() {
        request = request.bearer_auth(api_key);
    }
    let response = request
        .send()
        .with_context(|| format!("cloud lyric API request to {} failed", endpoint))?;
    let status = response.status();
    let body = response
        .text()
        .context("failed to read cloud lyric API response body")?;
    if !status.is_success() {
        anyhow::bail!(
            "cloud lyric API returned {}: {}",
            status,
            error_body_preview(&body, api_key.as_deref())
        );
    }
    let response_body: ChatCompletionResponse = serde_json::from_str(&body)
        .context("failed to decode OpenAI-compatible chat completion response")?;
    let text = response_body
        .choices
        .into_iter()
        .filter_map(|choice| choice.message.content)
        .map(ChatCompletionContent::into_text)
        .find(|text| !text.trim().is_empty())
        .context("cloud lyric API response did not contain message content")?;
    Ok(text)
}

fn chat_completions_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{}/chat/completions", trimmed)
    }
}

fn resolve_api_key(config: &CloudApiModelConfig) -> Option<String> {
    if let Some(api_key) = config
        .api_key
        .as_ref()
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
    {
        return Some(api_key);
    }
    endpoint_environment_variables(&config.base_url)
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|value| value.trim().to_string())
        .find(|value| !value.is_empty())
}

fn endpoint_environment_variables(base_url: &str) -> Vec<&'static str> {
    let normalized = base_url.to_ascii_lowercase();
    if normalized.contains("router.huggingface.co") {
        vec!["HF_TOKEN", "HUGGING_FACE_HUB_TOKEN", "LYRICS_CLOUD_API_KEY"]
    } else if normalized.contains("openrouter.ai") {
        vec!["OPENROUTER_API_KEY", "LYRICS_CLOUD_API_KEY"]
    } else if normalized.contains("api.groq.com") {
        vec!["GROQ_API_KEY", "LYRICS_CLOUD_API_KEY"]
    } else if normalized.contains("api.together.xyz") {
        vec!["TOGETHER_API_KEY", "LYRICS_CLOUD_API_KEY"]
    } else if normalized.contains("api.deepseek.com") {
        vec!["DEEPSEEK_API_KEY", "LYRICS_CLOUD_API_KEY"]
    } else if normalized.contains("api.openai.com") {
        vec!["OPENAI_API_KEY", "LYRICS_CLOUD_API_KEY"]
    } else {
        vec!["LYRICS_CLOUD_API_KEY"]
    }
}

fn error_body_preview(body: &str, api_key: Option<&str>) -> String {
    let redacted = api_key
        .filter(|key| !key.is_empty())
        .map(|key| body.replace(key, "[redacted]"))
        .unwrap_or_else(|| body.to_string());
    let collapsed = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    let character_count = collapsed.chars().count();
    let mut preview = collapsed.chars().take(500).collect::<String>();
    if character_count > 500 {
        preview.push('…');
    }
    preview
}
