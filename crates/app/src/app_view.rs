use crate::text_input::TextInput;
use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, ClickEvent, Context, Entity, Render, Window,
};
use lyrics_core::job::PipelineStage;
use lyrics_core::lyrics::{phoneme_for_syllable, split_syllables, AlignedSyllable};
use lyrics_core::model::{CloudApiModelConfig, ModelPackage, ModelRole, RuntimeFamily};
use lyrics_core::pipeline::{enhanced_lrc, singing_metadata, standard_lrc, RhythmDensity};
use lyrics_model_hub::api::HuggingFaceClient;
use lyrics_model_hub::catalog::curated_model_catalog;
use lyrics_model_hub::discovery::{search_cloud_model_packages, search_model_packages};
use lyrics_model_hub::download::{DownloadHandle, DownloadManager, DownloadState};
use lyrics_project::localization::{translate, UiLanguage};
use lyrics_project::project_file::{load_project, save_project, Project};
use lyrics_runtime::external_llm::cached_model_file;
use lyrics_runtime::jobs::{start_pipeline_job, JobEvent};
use lyrics_runtime::orchestrator::PipelineOutput;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppTab {
    Project,
    Lyrics,
    Models,
    Render,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloudProviderPreset {
    Custom,
    HuggingFace,
    OpenAi,
    OpenRouter,
    Groq,
    Together,
    DeepSeek,
}

impl CloudProviderPreset {
    fn label(self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::HuggingFace => "Hugging Face",
            Self::OpenAi => "OpenAI",
            Self::OpenRouter => "OpenRouter",
            Self::Groq => "Groq",
            Self::Together => "Together",
            Self::DeepSeek => "DeepSeek",
        }
    }

    fn default_base_url(self) -> &'static str {
        match self {
            Self::Custom => "",
            Self::HuggingFace => "https://router.huggingface.co/v1",
            Self::OpenAi => "https://api.openai.com/v1",
            Self::OpenRouter => "https://openrouter.ai/api/v1",
            Self::Groq => "https://api.groq.com/openai/v1",
            Self::Together => "https://api.together.xyz/v1",
            Self::DeepSeek => "https://api.deepseek.com/v1",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Custom => Self::HuggingFace,
            Self::HuggingFace => Self::OpenAi,
            Self::OpenAi => Self::OpenRouter,
            Self::OpenRouter => Self::Groq,
            Self::Groq => Self::Together,
            Self::Together => Self::DeepSeek,
            Self::DeepSeek => Self::Custom,
        }
    }
}

pub struct LyricsGeneratorApp {
    project: Option<Project>,
    project_path: Option<PathBuf>,
    output: Option<PipelineOutput>,
    ui_language: UiLanguage,
    active_tab: AppTab,
    theme_input: Entity<TextInput>,
    lyric_edit_input: Entity<TextInput>,
    model_search_input: Entity<TextInput>,
    cloud_endpoint_input: Entity<TextInput>,
    cloud_model_input: Entity<TextInput>,
    cloud_api_key_input: Entity<TextInput>,
    cloud_provider_preset: CloudProviderPreset,
    selected_line: Option<usize>,
    job_events: Option<Receiver<JobEvent>>,
    job_running: bool,
    progress: f32,
    status_message: String,
    catalog: Vec<ModelPackage>,
    active_download: Option<DownloadHandle>,
    download_message: String,
    search_results: Vec<ModelPackage>,
    search_events: Option<Receiver<Result<Vec<ModelPackage>, String>>>,
    search_running: bool,
}

impl LyricsGeneratorApp {
    pub fn new(
        theme_input: Entity<TextInput>,
        lyric_edit_input: Entity<TextInput>,
        model_search_input: Entity<TextInput>,
        cloud_endpoint_input: Entity<TextInput>,
        cloud_model_input: Entity<TextInput>,
        cloud_api_key_input: Entity<TextInput>,
    ) -> Self {
        Self {
            project: None,
            project_path: None,
            output: None,
            ui_language: UiLanguage::English,
            active_tab: AppTab::Project,
            theme_input,
            lyric_edit_input,
            model_search_input,
            cloud_endpoint_input,
            cloud_model_input,
            cloud_api_key_input,
            cloud_provider_preset: CloudProviderPreset::HuggingFace,
            selected_line: None,
            job_events: None,
            job_running: false,
            progress: 0.0,
            status_message: "Ready".to_string(),
            catalog: curated_model_catalog(),
            active_download: None,
            download_message: String::new(),
            search_results: Vec::new(),
            search_events: None,
            search_running: false,
        }
    }

    fn text(&self, key: &str) -> &'static str {
        translate(key, self.ui_language)
    }

    fn import_audio(&mut self, cx: &mut Context<Self>) {
        let audio_path = rfd::FileDialog::new()
            .add_filter("Audio", &["wav", "flac", "mp3", "ogg", "opus", "aiff", "m4a", "aac"])
            .pick_file();
        if let Some(audio_path) = audio_path {
            let name = audio_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("untitled-song")
                .to_string();
            let output_directory = default_output_root().join(&name);
            self.project = Some(Project::new(name, audio_path, output_directory));
            self.output = None;
            self.status_message = self.text("status-idle").to_string();
            cx.notify();
        }
    }

    fn choose_output_directory(&mut self, cx: &mut Context<Self>) {
        if let (Some(project), Some(directory)) = (
            self.project.as_mut(),
            rfd::FileDialog::new().pick_folder(),
        ) {
            project.output_directory = directory;
            cx.notify();
        }
    }

    fn save_current_project(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let path = rfd::FileDialog::new()
            .set_file_name(format!("{}.lyricproj", project.name))
            .save_file();
        if let Some(path) = path {
            match save_project(&path, &project) {
                Ok(()) => {
                    self.project_path = Some(path);
                    self.status_message = "Project saved".to_string();
                }
                Err(error) => self.status_message = error.to_string(),
            }
            cx.notify();
        }
    }

    fn load_project_file(&mut self, cx: &mut Context<Self>) {
        let path = rfd::FileDialog::new()
            .add_filter("Lyrics project", &["lyricproj"])
            .pick_file();
        if let Some(path) = path {
            match load_project(&path) {
                Ok(project) => {
                    let cloud_config = project.preferences.cloud_lyric_model.clone();
                    if let Some(generated) = &project.generated {
                        self.output = None;
                        self.selected_line = None;
                        self.status_message = format!("Loaded {} lyric lines", generated.lyrics.lines.len());
                    } else {
                        self.status_message = "Project loaded".to_string();
                    }
                    self.project = Some(project);
                    self.project_path = Some(path);
                    self.populate_cloud_inputs(cloud_config, cx);
                }
                Err(error) => self.status_message = error.to_string(),
            }
            cx.notify();
        }
    }

    fn populate_cloud_inputs(
        &mut self,
        config: Option<CloudApiModelConfig>,
        cx: &mut Context<Self>,
    ) {
        let endpoint = config
            .as_ref()
            .map(|config| config.base_url.clone())
            .unwrap_or_default();
        let model = config
            .as_ref()
            .map(|config| config.model.clone())
            .unwrap_or_default();
        self.cloud_provider_preset = infer_cloud_provider_preset(&endpoint);
        self.cloud_endpoint_input
            .update(cx, |input, _cx| input.set_content(&endpoint));
        self.cloud_model_input
            .update(cx, |input, _cx| input.set_content(&model));
        self.cloud_api_key_input
            .update(cx, |input, _cx| input.set_content(""));
    }

    fn cycle_cloud_provider_preset(&mut self, cx: &mut Context<Self>) {
        self.cloud_provider_preset = self.cloud_provider_preset.next();
        let base_url = self.cloud_provider_preset.default_base_url();
        if !base_url.is_empty() {
            self.cloud_endpoint_input
                .update(cx, |input, _cx| input.set_content(base_url));
        }
        self.download_message = format!(
            "Cloud provider preset: {}",
            self.cloud_provider_preset.label()
        );
        cx.notify();
    }

    fn apply_cloud_settings(&mut self, cx: &mut Context<Self>) {
        let endpoint = self.cloud_endpoint_input.read(cx).content();
        let model = self.cloud_model_input.read(cx).content();
        let api_key = self.cloud_api_key_input.read(cx).content();
        let Some(project) = self.project.as_mut() else {
            self.download_message = self.text("no-project").to_string();
            cx.notify();
            return;
        };
        if endpoint.trim().is_empty() || model.trim().is_empty() {
            self.download_message = "Cloud endpoint and model are required".to_string();
            cx.notify();
            return;
        }
        let mut config = project
            .preferences
            .cloud_lyric_model
            .clone()
            .unwrap_or_default();
        config.enabled = true;
        config.base_url = endpoint.trim().to_string();
        config.model = model.trim().to_string();
        config.api_key = if api_key.trim().is_empty() {
            None
        } else {
            Some(api_key.trim().to_string())
        };
        self.cloud_provider_preset = infer_cloud_provider_preset(&config.base_url);
        project.preferences.cloud_lyric_model = Some(config);
        self.download_message = format!("Cloud lyric API enabled: {}", model.trim());
        cx.notify();
    }

    fn disable_cloud_api(&mut self, cx: &mut Context<Self>) {
        if let Some(config) = self
            .project
            .as_mut()
            .and_then(|project| project.preferences.cloud_lyric_model.as_mut())
        {
            config.enabled = false;
            config.api_key = None;
        }
        self.download_message = "Cloud lyric API disabled".to_string();
        cx.notify();
    }

    fn use_hugging_face_cloud_model(&mut self, package: ModelPackage, cx: &mut Context<Self>) {
        self.cloud_provider_preset = CloudProviderPreset::HuggingFace;
        self.cloud_endpoint_input.update(cx, |input, _cx| {
            input.set_content(CloudProviderPreset::HuggingFace.default_base_url())
        });
        self.cloud_model_input.update(cx, |input, _cx| {
            input.set_content(&package.repository)
        });
        self.download_message = format!(
            "Cloud model set to {}; enter a Hugging Face token and enable the API",
            package.repository
        );
        cx.notify();
    }

    fn start_generation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.job_running {
            return;
        }
        let theme = self.theme_input.read(cx).content();
        let Some(project) = self.project.as_mut() else {
            self.status_message = self.text("no-project").to_string();
            cx.notify();
            return;
        };
        if !theme.trim().is_empty() {
            project.preferences.theme = theme;
        }
        let handle = start_pipeline_job(
            project.audio_path.clone(),
            project.output_directory.clone(),
            project.preferences.clone(),
        );
        self.job_events = Some(handle.events);
        self.job_running = true;
        self.progress = 0.0;
        self.output = None;
        self.status_message = self.text("status-running").to_string();
        cx.on_next_frame(window, |this, window, cx| this.poll_job(window, cx));
        cx.notify();
    }

    fn poll_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut events = Vec::new();
        if let Some(receiver) = &self.job_events {
            while let Ok(event) = receiver.try_recv() {
                events.push(event);
            }
        }
        let mut finished = false;
        for event in events {
            match event {
                JobEvent::Started => self.status_message = self.text("status-running").to_string(),
                JobEvent::Stage(stage) => {
                    self.status_message = format!("{}: {}", self.text("status-running"), stage_name(&stage));
                }
                JobEvent::Progress(progress) => self.progress = progress,
                JobEvent::Completed(output) => {
                    self.progress = 1.0;
                    self.job_running = false;
                    self.status_message = self.text("status-complete").to_string();
                    if let Some(project) = self.project.as_mut() {
                        project.generated = Some(output.generated.clone());
                    }
                    self.output = Some(output);
                    self.active_tab = AppTab::Lyrics;
                    finished = true;
                }
                JobEvent::Failed(message) => {
                    self.job_running = false;
                    self.status_message = format!("{}: {}", self.text("status-failed"), message);
                    finished = true;
                }
            }
        }
        if !finished && self.job_running {
            cx.on_next_frame(window, |this, window, cx| this.poll_job(window, cx));
        }
        cx.notify();
    }

    fn toggle_ui_language(&mut self, cx: &mut Context<Self>) {
        self.ui_language = match self.ui_language {
            UiLanguage::English => UiLanguage::SimplifiedChinese,
            UiLanguage::SimplifiedChinese => UiLanguage::English,
        };
        cx.notify();
    }

    fn cycle_density(&mut self, cx: &mut Context<Self>) {
        if let Some(project) = self.project.as_mut() {
            project.preferences.density = match project.preferences.density {
                RhythmDensity::Sparse => RhythmDensity::Balanced,
                RhythmDensity::Balanced => RhythmDensity::Dense,
                RhythmDensity::Dense => RhythmDensity::Sparse,
            };
            cx.notify();
        }
    }

    fn cycle_lyric_language(&mut self, cx: &mut Context<Self>) {
        if let Some(project) = self.project.as_mut() {
            project.preferences.language = match project.preferences.language {
                lyrics_core::lyrics::LyricLanguage::English => {
                    lyrics_core::lyrics::LyricLanguage::SimplifiedChinese
                }
                _ => lyrics_core::lyrics::LyricLanguage::English,
            };
            cx.notify();
        }
    }

    fn select_line(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected_line = Some(index);
        let text = self
            .project
            .as_ref()
            .and_then(|project| project.generated.as_ref())
            .and_then(|generated| generated.lyrics.lines.get(index))
            .map(|line| line.text.clone())
            .unwrap_or_default();
        self.lyric_edit_input.update(cx, |input, _cx| input.set_content(&text));
        cx.notify();
    }

    fn apply_line_edit(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_line else {
            return;
        };
        let new_text = self.lyric_edit_input.read(cx).content();
        let Some(generated) = self
            .project
            .as_mut()
            .and_then(|project| project.generated.as_mut())
        else {
            return;
        };
        let language = generated.lyrics.language.clone();
        let Some(line) = generated.lyrics.lines.get_mut(index) else {
            return;
        };
        line.text = new_text.trim().to_string();
        line.user_edited = true;
        retime_edited_line(line, &language);
        generated.singing_metadata = singing_metadata(&generated.lyrics);
        self.status_message = "Line updated".to_string();
        cx.notify();
    }


    fn start_model_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_model_search_with_mode(window, cx, false);
    }

    fn start_cloud_model_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_model_search_with_mode(window, cx, true);
    }

    fn start_model_search_with_mode(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        cloud_only: bool,
    ) {
        if self.search_running {
            return;
        }
        let query = self.model_search_input.read(cx).content();
        if query.trim().is_empty() {
            self.download_message = "Enter a Hugging Face search query".to_string();
            cx.notify();
            return;
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = HuggingFaceClient::new(None)
                .and_then(|client| {
                    if cloud_only {
                        search_cloud_model_packages(&client, &query, 20)
                    } else {
                        search_model_packages(&client, &query, 20)
                    }
                })
                .map_err(|error| error.to_string());
            let _ = sender.send(result);
        });
        self.search_events = Some(receiver);
        self.search_running = true;
        self.download_message = if cloud_only {
            "Searching Hugging Face cloud models".to_string()
        } else {
            "Searching Hugging Face".to_string()
        };
        cx.on_next_frame(window, |this, window, cx| this.poll_model_search(window, cx));
        cx.notify();
    }

    fn poll_model_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut result = None;
        if let Some(receiver) = &self.search_events {
            if let Ok(value) = receiver.try_recv() {
                result = Some(value);
            }
        }
        if let Some(result) = result {
            self.search_running = false;
            match result {
                Ok(packages) => {
                    self.download_message = format!("{} models found", packages.len());
                    self.search_results = packages;
                }
                Err(error) => self.download_message = error,
            }
        } else if self.search_running {
            cx.on_next_frame(window, |this, window, cx| this.poll_model_search(window, cx));
        }
        cx.notify();
    }

    fn start_download(&mut self, package: ModelPackage, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_download.is_some() {
            self.download_message = "Another download is already running".to_string();
            cx.notify();
            return;
        }
        match HuggingFaceClient::new(None) {
            Ok(client) => {
                let manager = DownloadManager::new(client, default_cache_root());
                self.active_download = Some(manager.start_download(package.clone()));
                self.download_message = format!("Downloading {}", package.repository);
                cx.on_next_frame(window, |this, window, cx| this.poll_download(window, cx));
            }
            Err(error) => self.download_message = error.to_string(),
        }
        cx.notify();
    }

    fn poll_download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handle) = self.active_download.take() else {
            return;
        };
        let snapshot = handle.snapshot();
        self.download_message = format!(
            "{} / {} MB {}",
            snapshot.downloaded_bytes / 1_000_000,
            snapshot.total_bytes / 1_000_000,
            snapshot.current_file
        );
        let running = matches!(snapshot.state, DownloadState::Running);
        if running {
            self.active_download = Some(handle);
            cx.on_next_frame(window, |this, window, cx| this.poll_download(window, cx));
        } else {
            let state = snapshot.state.clone();
            if let Err(error) = handle.finish() {
                self.download_message = error.to_string();
            } else {
                self.download_message = match state {
                    DownloadState::Completed => "Download complete".to_string(),
                    DownloadState::Cancelled => "Download cancelled".to_string(),
                    DownloadState::Failed(message) => message,
                    DownloadState::Running => unreachable!(),
                };
            }
        }
        cx.notify();
    }



    fn select_lyric_model(&mut self, package: ModelPackage, cx: &mut Context<Self>) {
        if package.contract.role != ModelRole::LyricGenerator
            || !package
                .contract
                .runtime_families
                .contains(&RuntimeFamily::LlamaCppGguf)
        {
            self.download_message = "Selected package is not a llama.cpp-compatible lyric generator".to_string();
            cx.notify();
            return;
        }
        let Some(file) = package
            .files
            .iter()
            .find(|file| !file.path.to_lowercase().contains("mmproj"))
        else {
            self.download_message = "Package has no primary model file".to_string();
            cx.notify();
            return;
        };
        let path = cached_model_file(
            &default_cache_root(),
            &package.repository,
            &package.revision,
            &file.path,
        );
        if let Some(project) = self.project.as_mut() {
            project.preferences.lyric_model_path = Some(path.clone());
        }
        self.download_message = format!("Lyric model selected: {}", path.display());
        cx.notify();
    }

    fn cancel_download(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = &self.active_download {
            handle.cancel();
            self.download_message = "Cancelling download".to_string();
            cx.notify();
        }
    }

    fn export_edited_lyrics(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else {
            return;
        };
        let Some(generated) = &project.generated else {
            self.status_message = "No generated lyrics to export".to_string();
            cx.notify();
            return;
        };
        let result = (|| -> anyhow::Result<()> {
            std::fs::create_dir_all(&project.output_directory)?;
            std::fs::write(
                project.output_directory.join("lyrics.json"),
                serde_json::to_string_pretty(generated)?,
            )?;
            std::fs::write(
                project.output_directory.join("lyrics.lrc"),
                standard_lrc(&generated.lyrics),
            )?;
            std::fs::write(
                project.output_directory.join("lyrics.enhanced.lrc"),
                enhanced_lrc(&generated.lyrics),
            )?;
            std::fs::write(
                project.output_directory.join("singing-metadata.json"),
                serde_json::to_string_pretty(&generated.singing_metadata)?,
            )?;
            Ok(())
        })();
        self.status_message = match result {
            Ok(()) => "Edited lyrics exported".to_string(),
            Err(error) => error.to_string(),
        };
        cx.notify();
    }

    fn open_output_directory(&mut self, _cx: &mut Context<Self>) {
        if let Some(project) = &self.project {
            open_directory(&project.output_directory);
        }
    }

    fn project_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let project = self.project.clone();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(section_title(self.text("project")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button_with_handler(self.text("import-audio"), cx.listener(|this, _, _, cx| this.import_audio(cx))))
                    .child(button_with_handler(self.text("save-project"), cx.listener(|this, _, _, cx| this.save_current_project(cx))))
                    .child(button_with_handler(self.text("load-project"), cx.listener(|this, _, _, cx| this.load_project_file(cx)))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(label(self.text("audio-file")))
                    .child(label(project.as_ref().map(|project| project.audio_path.display().to_string()).unwrap_or_else(|| self.text("no-project").to_string()))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(label(self.text("output-directory")))
                    .child(label(project.as_ref().map(|project| project.output_directory.display().to_string()).unwrap_or_default()))
                    .child(button_with_handler("Choose output directory", cx.listener(|this, _, _, cx| this.choose_output_directory(cx)))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(label(self.text("theme")))
                    .child(self.theme_input.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button_with_handler(
                        format!("{}: {}", self.text("language"), lyric_language_name(project.as_ref())),
                        cx.listener(|this, _, _, cx| this.cycle_lyric_language(cx)),
                    ))
                    .child(button_with_handler(
                        format!("{}: {}", self.text("density"), density_name(project.as_ref())),
                        cx.listener(|this, _, _, cx| this.cycle_density(cx)),
                    )),
            )
            .child(button_with_handler(
                self.text("generate"),
                cx.listener(|this, _, window, cx| this.start_generation(window, cx)),
            ))
            .into_any_element()
    }

    fn lyrics_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let generated = self
            .project
            .as_ref()
            .and_then(|project| project.generated.clone());
        let mut list = div().flex().flex_col().gap_2();
        if let Some(generated) = generated {
            list = list.child(label(format!(
                "{}: {:?} · {} syllables",
                self.text("vocal-score"),
                generated.vocal_score.origin,
                generated.singing_metadata.len()
            )));
            for (index, line) in generated.lyrics.lines.iter().enumerate() {
                let selected = self.selected_line == Some(index);
                list = list.child(
                    div()
                        .id(("line", index))
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(if selected { rgb(0x31517d) } else { rgb(0x263241) })
                        .child(format!(
                            "{} [{} {:.2}s] {}",
                            index + 1,
                            if line.user_edited { "edited" } else { "generated" },
                            line.start_seconds,
                            line.text
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| this.select_line(index, cx))),
                );
            }
        } else {
            list = list.child(label("No generated lyrics yet."));
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title(self.text("lyrics")))
            .child(
                div()
                    .id("lyrics-list")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .overflow_y_scroll()
                    .max_h(px(420.0))
                    .child(list),
            )
            .child(label("Selected line"))
            .child(self.lyric_edit_input.clone())
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button_with_handler("Apply line edit", cx.listener(|this, _, _, cx| this.apply_line_edit(cx))))
                    .child(button_with_handler("Export edited lyrics", cx.listener(|this, _, _, cx| this.export_edited_lyrics(cx)))),
            )
            .into_any_element()
    }

    fn models_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let cloud_status = match self
            .project
            .as_ref()
            .and_then(|project| project.preferences.cloud_lyric_model.as_ref())
        {
            Some(config) if config.enabled => format!(
                "{}: {} ({})",
                self.text("cloud-enabled"),
                config.model,
                config.base_url
            ),
            Some(config) => format!(
                "{}: {} ({})",
                self.text("cloud-configured-disabled"),
                config.model,
                config.base_url
            ),
            None => self.text("cloud-disabled").to_string(),
        };
        let mut list = div().flex().flex_col().gap_3();
        for package in &self.catalog {
            let package_for_click = package.clone();
            let package_for_select = package_for_click.clone();
            let package_for_cloud = package_for_click.clone();
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(0x263241))
                    .child(label(package.repository.clone()))
                    .child(label(format!(
                        "role {:?} · {:.2} GB · license {}",
                        package.contract.role,
                        package.total_size_bytes() as f64 / 1_000_000_000.0,
                        package.license.identifier
                    )))
                    .child(button_with_id(
                        format!("download-{}", package.repository).into(),
                        self.text("download").into(),
                        cx.listener(move |this, _, window, cx| {
                            this.start_download(package_for_click.clone(), window, cx)
                        }),
                    ))
                    .child(button_with_id(
                        format!("select-{}", package.repository).into(),
                        "Use for lyrics".into(),
                        cx.listener(move |this, _, _, cx| {
                            this.select_lyric_model(package_for_select.clone(), cx)
                        }),
                    ))
                    .when(
                        package
                            .contract
                            .runtime_families
                            .contains(&RuntimeFamily::OpenAiCompatibleApi),
                        |this| {
                            this.child(button_with_id(
                                format!("cloud-{}", package.repository).into(),
                                self.text("use-cloud-api").into(),
                                cx.listener(move |this, _, _, cx| {
                                    this.use_hugging_face_cloud_model(package_for_cloud.clone(), cx)
                                }),
                            ))
                        },
                    ),
            );
        }
        let mut results = div().flex().flex_col().gap_3();
        for package in self.search_results.clone() {
            let package_for_click = package.clone();
            let package_for_select = package_for_click.clone();
            let package_for_cloud = package_for_click.clone();
            results = results.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(0x20313d))
                    .child(label(format!("search result: {}", package.repository)))
                    .child(label(format!(
                        "role {:?} · runtime {:?} · {} files · license {}",
                        package.contract.role,
                        package.contract.runtime_families,
                        package.files.len(),
                        package.license.identifier
                    )))
                    .child(button_with_id(
                        format!("download-search-{}", package.repository).into(),
                        self.text("download").into(),
                        cx.listener(move |this, _, window, cx| {
                            this.start_download(package_for_click.clone(), window, cx)
                        }),
                    ))
                    .child(button_with_id(
                        format!("select-search-{}", package.repository).into(),
                        "Use for lyrics".into(),
                        cx.listener(move |this, _, _, cx| {
                            this.select_lyric_model(package_for_select.clone(), cx)
                        }),
                    ))
                    .when(
                        package
                            .contract
                            .runtime_families
                            .contains(&RuntimeFamily::OpenAiCompatibleApi),
                        |this| {
                            this.child(button_with_id(
                                format!("cloud-search-{}", package.repository).into(),
                                self.text("use-cloud-api").into(),
                                cx.listener(move |this, _, _, cx| {
                                    this.use_hugging_face_cloud_model(package_for_cloud.clone(), cx)
                                }),
                            ))
                        },
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title(self.text("models")))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(0x1e2d3a))
                    .child(section_title(self.text("cloud-api")))
                    .child(label(self.text("cloud-privacy")))
                    .child(button_with_handler(
                        format!(
                            "{}: {}",
                            self.text("cloud-provider"),
                            self.cloud_provider_preset.label()
                        ),
                        cx.listener(|this, _, _, cx| this.cycle_cloud_provider_preset(cx)),
                    ))
                    .child(label(self.text("cloud-endpoint")))
                    .child(self.cloud_endpoint_input.clone())
                    .child(label(self.text("cloud-model")))
                    .child(self.cloud_model_input.clone())
                    .child(label(self.text("cloud-api-key")))
                    .child(self.cloud_api_key_input.clone())
                    .child(label(self.text("cloud-key-storage")))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button_with_handler(
                                self.text("enable-cloud-api"),
                                cx.listener(|this, _, _, cx| this.apply_cloud_settings(cx)),
                            ))
                            .child(button_with_handler(
                                self.text("disable-cloud-api"),
                                cx.listener(|this, _, _, cx| this.disable_cloud_api(cx)),
                            )),
                    )
                    .child(label(cloud_status)),
            )
            .child(label(self.text("search-hugging-face")))
            .child(self.model_search_input.clone())
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button_with_handler(
                        self.text("search-models"),
                        cx.listener(|this, _, window, cx| this.start_model_search(window, cx)),
                    ))
                    .child(button_with_handler(
                        self.text("search-cloud-models"),
                        cx.listener(|this, _, window, cx| this.start_cloud_model_search(window, cx)),
                    )),
            )
            .child(results)
            .child(label("Curated compatible packages"))
            .child(list)
            .child(label(self.download_message.clone()))
            .when(self.active_download.is_some(), |this| {
                this.child(button_with_handler(
                    self.text("cancel"),
                    cx.listener(|this, _, _, cx| this.cancel_download(cx)),
                ))
            })
            .into_any_element()
    }

    fn render_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let output = self.output.clone();
        let mut content = div().flex().flex_col().gap_2();
        if let Some(output) = output {
            content = content
                .child(label(format!("mixed duration: {:.2}s", output.mixed_duration_seconds)))
                .child(label(format!("vocal: {}", output.artifacts.vocal_wav.display())))
                .child(label(format!("mix: {}", output.artifacts.mixed_wav.display())))
                .child(label(format!("lyrics: {}", output.artifacts.lyrics_json.display())))
                .child(label(format!("standard LRC: {}", output.artifacts.standard_lrc.display())))
                .child(label(format!("enhanced LRC: {}", output.artifacts.enhanced_lrc.display())))
                .child(label(format!(
                    "validation issues: {}",
                    output.generated.validation_issues.len()
                )));
        } else {
            content = content.child(label("No render output yet."));
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title(self.text("render")))
            .child(content)
            .child(button_with_handler(
                self.text("open-output"),
                cx.listener(|this, _, _, cx| this.open_output_directory(cx)),
            ))
            .into_any_element()
    }
}

impl Render for LyricsGeneratorApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.active_tab {
            AppTab::Project => self.project_view(cx),
            AppTab::Lyrics => self.lyrics_view(cx),
            AppTab::Models => self.models_view(cx),
            AppTab::Render => self.render_view(cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x141a22))
            .text_color(rgb(0xe7edf5))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .px_4()
                    .py_3()
                    .bg(rgb(0x1d2733))
                    .child(section_title(self.text("app-title")))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(label(format!("{} {:.0}%", self.status_message, self.progress * 100.0)))
                            .child(button_with_handler(
                                self.ui_language.label(),
                                cx.listener(|this, _, _, cx| this.toggle_ui_language(cx)),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x18202a))
                    .child(tab_button(self.text("project"), self.active_tab == AppTab::Project, cx.listener(|this, _, _, cx| {
                        this.active_tab = AppTab::Project;
                        cx.notify();
                    })))
                    .child(tab_button(self.text("lyrics"), self.active_tab == AppTab::Lyrics, cx.listener(|this, _, _, cx| {
                        this.active_tab = AppTab::Lyrics;
                        cx.notify();
                    })))
                    .child(tab_button(self.text("models"), self.active_tab == AppTab::Models, cx.listener(|this, _, _, cx| {
                        this.active_tab = AppTab::Models;
                        cx.notify();
                    })))
                    .child(tab_button(self.text("render"), self.active_tab == AppTab::Render, cx.listener(|this, _, _, cx| {
                        this.active_tab = AppTab::Render;
                        cx.notify();
                    }))),
            )
            .child(
                div()
                    .id("main-content")
                    .flex_1()
                    .overflow_y_scroll()
                    .p_4()
                    .child(content),
            )
    }
}

fn button_with_handler(
    label_text: impl Into<gpui::SharedString>,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = label_text.into();
    button_with_id(label.clone(), label, handler)
}

fn button_with_id(
    id: gpui::SharedString,
    label: gpui::SharedString,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_3()
        .py_2()
        .rounded_md()
        .bg(rgb(0x3568a8))
        .text_color(rgb(0xffffff))
        .cursor_pointer()
        .child(label)
        .hover(|style| style.bg(rgb(0x447cbd)))
        .on_click(handler)
}

fn tab_button(
    label_text: &'static str,
    selected: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(label_text)
        .px_3()
        .py_1()
        .rounded_md()
        .bg(if selected { rgb(0x3568a8) } else { rgb(0x263241) })
        .cursor_pointer()
        .child(label_text)
        .on_click(handler)
}

fn section_title(text: &'static str) -> impl IntoElement {
    div().text_xl().child(text)
}

fn label(text: impl Into<gpui::SharedString>) -> impl IntoElement {
    div().text_sm().child(text.into())
}

fn stage_name(stage: &PipelineStage) -> &'static str {
    match stage {
        PipelineStage::Decode => "decode",
        PipelineStage::AnalyzeMusic => "analyze music",
        PipelineStage::PlanVocalScore => "plan vocal score",
        PipelineStage::GenerateLyrics => "generate lyrics",
        PipelineStage::ValidateLyrics => "validate lyrics",
        PipelineStage::RenderSinging => "render singing",
        PipelineStage::Mix => "mix",
        PipelineStage::Export => "export",
    }
}

fn infer_cloud_provider_preset(base_url: &str) -> CloudProviderPreset {
    let normalized = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    if normalized.is_empty() {
        return CloudProviderPreset::Custom;
    }
    [
        CloudProviderPreset::HuggingFace,
        CloudProviderPreset::OpenAi,
        CloudProviderPreset::OpenRouter,
        CloudProviderPreset::Groq,
        CloudProviderPreset::Together,
        CloudProviderPreset::DeepSeek,
    ]
    .into_iter()
    .find(|preset| normalized == preset.default_base_url())
    .unwrap_or(CloudProviderPreset::Custom)
}

fn lyric_language_name(project: Option<&Project>) -> &'static str {
    match project.map(|project| &project.preferences.language) {
        Some(lyrics_core::lyrics::LyricLanguage::English) => "English",
        Some(lyrics_core::lyrics::LyricLanguage::SimplifiedChinese) => "简体中文",
        _ => "Model default",
    }
}

fn density_name(project: Option<&Project>) -> &'static str {
    match project.map(|project| &project.preferences.density) {
        Some(RhythmDensity::Sparse) => "sparse",
        Some(RhythmDensity::Dense) => "dense",
        _ => "balanced",
    }
}

fn retime_edited_line(line: &mut lyrics_core::lyrics::LyricLine, language: &lyrics_core::lyrics::LyricLanguage) {
    let syllable_texts = split_syllables(&line.text, language);
    if syllable_texts.is_empty() {
        line.syllables.clear();
        return;
    }
    let duration = (line.end_seconds - line.start_seconds).max(0.2);
    let syllable_duration = duration / syllable_texts.len() as f64;
    line.syllables = syllable_texts
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let existing = line.syllables.get(index).or_else(|| line.syllables.last());
            AlignedSyllable {
                text: text.clone(),
                phoneme: phoneme_for_syllable(text, language),
                start_seconds: line.start_seconds + index as f64 * syllable_duration,
                duration_seconds: syllable_duration * 0.86,
                midi_pitch: existing.map(|syllable| syllable.midi_pitch).unwrap_or(60),
                strong_beat: existing.map(|syllable| syllable.strong_beat).unwrap_or(false),
            }
        })
        .collect();
}

fn default_output_root() -> PathBuf {
    home_directory().join("lyrics-generator-output")
}

fn default_cache_root() -> PathBuf {
    home_directory().join(".cache").join("lyrics-generator-models")
}

fn home_directory() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn open_directory(path: &PathBuf) {
    let _ = std::fs::create_dir_all(path);
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(path).spawn()
    } else if cfg!(target_os = "windows") {
        std::process::Command::new("explorer").arg(path).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(path).spawn()
    };
    let _ = result;
}
