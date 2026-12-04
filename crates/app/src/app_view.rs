use crate::text_input::{TextInput, TextInputEvent};
use crate::theme::Theme;
use gpui::{
    actions, div, prelude::*, ClipboardItem, Context, Entity, ExternalPaths, Focusable,
    Render, Window,
};
use lyrics_core::job::PipelineStage;
use lyrics_core::lyrics::{
    phoneme_for_syllable, split_syllables, syllable_count, AlignedSyllable, LyricLanguage,
};
use lyrics_core::model::{CloudApiModelConfig, ModelPackage, ModelRole, RuntimeFamily};
use lyrics_core::pipeline::{singing_metadata, RhythmDensity};
use lyrics_model_hub::api::HuggingFaceClient;
use lyrics_model_hub::catalog::curated_model_catalog;
use lyrics_model_hub::discovery::{search_cloud_model_packages, search_model_packages};
use lyrics_model_hub::download::{DownloadHandle, DownloadManager, DownloadSnapshot, DownloadState};
use lyrics_project::localization::{translate, UiLanguage};
use lyrics_project::project_file::{load_project, save_project, Project};
use lyrics_project::secret_store::{
    cloud_key_account, delete_cloud_api_key, load_cloud_api_key, store_cloud_api_key,
};
use lyrics_project::settings::{
    effective_models_directory, load_settings, load_state, save_settings, save_state,
    with_recent_project, AppSettings, AppState, BackendPreference, CloudProviderPreset,
    FontScalePreference, LyricEngineMode, ThemePreference,
};
use lyrics_project::paths::{
    clear_directory_contents, legacy_models_directory_needs_migration, move_directory_contents,
    open_in_file_manager, AppPaths,
};
use lyrics_runtime::cloud_llm::test_cloud_api_connection;
use lyrics_runtime::external_llm::cached_model_file;
use lyrics_runtime::jobs::{start_pipeline_job_with_options, start_rerender_job, JobEvent};
use lyrics_runtime::orchestrator::{PipelineOutput, RuntimeExecutionOptions};
use rfd::{MessageButtons, MessageDialogResult};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Instant;

actions!(
    lyrics_generator_app,
    [
        ShowStudio,
        ShowModels,
        ShowSettings,
        ImportAudio,
        OpenProject,
        SaveProject,
        GenerateSong,
        UndoProjectChange,
        RedoProjectChange,
        MoveFocusNext,
        MoveFocusPrevious,
    ]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppView {
    Studio,
    Models,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModelsSection {
    LocalModels,
    CloudApi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JobKind {
    Generate,
    Rerender,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub(crate) struct Toast {
    pub _id: u64,
    pub kind: ToastKind,
    pub message: String,
    pub created_at: Instant,
}

pub struct LyricsGeneratorApp {
    pub(crate) paths: AppPaths,
    pub(crate) settings: AppSettings,
    pub(crate) app_state: AppState,
    pub(crate) project: Option<Project>,
    pub(crate) project_path: Option<PathBuf>,
    pub(crate) output: Option<PipelineOutput>,
    pub(crate) active_view: AppView,
    pub(crate) models_section: ModelsSection,
    pub(crate) theme_input: Entity<TextInput>,
    pub(crate) lyric_edit_input: Entity<TextInput>,
    pub(crate) model_search_input: Entity<TextInput>,
    pub(crate) cloud_endpoint_input: Entity<TextInput>,
    pub(crate) cloud_model_input: Entity<TextInput>,
    pub(crate) cloud_api_key_input: Entity<TextInput>,
    pub(crate) cloud_model_search_input: Entity<TextInput>,
    pub(crate) selected_line: Option<usize>,
    pub(crate) editing_original_text: Option<String>,
    pub(crate) job_events: Option<Receiver<JobEvent>>,
    pub(crate) job_running: bool,
    pub(crate) job_kind: Option<JobKind>,
    pub(crate) job_stage: Option<PipelineStage>,
    pub(crate) progress: f32,
    pub(crate) activity_popover_open: bool,
    pub(crate) project_menu_open: bool,
    pub(crate) catalog: Vec<ModelPackage>,
    pub(crate) active_download: Option<DownloadHandle>,
    pub(crate) active_download_package: Option<ModelPackage>,
    pub(crate) download_snapshot: Option<DownloadSnapshot>,
    pub(crate) local_search_results: Vec<ModelPackage>,
    pub(crate) cloud_search_results: Vec<ModelPackage>,
    pub(crate) search_events: Option<Receiver<Result<Vec<ModelPackage>, String>>>,
    pub(crate) search_cloud_only: bool,
    pub(crate) search_running: bool,
    pub(crate) cloud_test_events: Option<Receiver<Result<(), String>>>,
    pub(crate) cloud_test_running: bool,
    pub(crate) export_drawer_open: bool,
    pub(crate) project_dirty: bool,
    pub(crate) undo_stack: Vec<Project>,
    pub(crate) redo_stack: Vec<Project>,
    pub(crate) toasts: Vec<Toast>,
    pub(crate) next_toast_id: u64,
    pub(crate) legacy_models_directory: Option<PathBuf>,
}

impl LyricsGeneratorApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cx: &mut Context<Self>,
        theme_input: Entity<TextInput>,
        lyric_edit_input: Entity<TextInput>,
        model_search_input: Entity<TextInput>,
        cloud_endpoint_input: Entity<TextInput>,
        cloud_model_input: Entity<TextInput>,
        cloud_api_key_input: Entity<TextInput>,
        cloud_model_search_input: Entity<TextInput>,
    ) -> Self {
        let paths = AppPaths::resolve().expect("application storage paths resolve");
        if let Err(error) = paths.ensure_directories() {
            eprintln!("failed to prepare application directories: {error}");
        }
        let settings = load_settings(&paths);
        let app_state = load_state(&paths);
        let legacy_models_directory = legacy_models_directory_needs_migration(&paths)
            .filter(|legacy| app_state.models_directory.as_ref() != Some(legacy));
        let initial_theme = if matches!(settings.ui.theme, ThemePreference::Light) {
            Theme::light()
        } else {
            Theme::dark()
        };
        let font_scale = settings.ui.font_scale.multiplier();
        for input in [
            &theme_input,
            &lyric_edit_input,
            &model_search_input,
            &cloud_endpoint_input,
            &cloud_model_input,
            &cloud_api_key_input,
            &cloud_model_search_input,
        ] {
            input.update(cx, |input, _cx| {
                input.set_theme(initial_theme);
                input.set_font_scale(font_scale);
            });
        }
        cloud_endpoint_input.update(cx, |input, _cx| {
            input.set_content(&settings.lyric_engine.cloud.base_url)
        });
        cloud_model_input.update(cx, |input, _cx| {
            input.set_content(&settings.lyric_engine.cloud.model)
        });
        if settings.lyric_engine.cloud.store_key_in_keychain {
            let account = cloud_key_account(
                &settings.lyric_engine.cloud.base_url,
                &settings.lyric_engine.cloud.model,
            );
            if let Ok(Some(secret)) = load_cloud_api_key(&account) {
                cloud_api_key_input.update(cx, |input, _cx| input.set_content(&secret));
            }
        }
        cx.subscribe(
            &lyric_edit_input,
            |this, _input, event, cx| match event {
                TextInputEvent::Submitted => this.commit_line_edit(cx),
                TextInputEvent::Cancelled => this.cancel_line_edit(cx),
                TextInputEvent::Edited => {}
            },
        )
        .detach();
        Self {
            legacy_models_directory,
            paths,
            settings,
            app_state,
            project: None,
            project_path: None,
            output: None,
            active_view: AppView::Studio,
            models_section: ModelsSection::LocalModels,
            theme_input,
            lyric_edit_input,
            model_search_input,
            cloud_endpoint_input,
            cloud_model_input,
            cloud_api_key_input,
            cloud_model_search_input,
            selected_line: None,
            editing_original_text: None,
            job_events: None,
            job_running: false,
            job_kind: None,
            job_stage: None,
            progress: 0.0,
            activity_popover_open: false,
            project_menu_open: false,
            catalog: curated_model_catalog(),
            active_download: None,
            active_download_package: None,
            download_snapshot: None,
            local_search_results: Vec::new(),
            cloud_search_results: Vec::new(),
            search_events: None,
            search_cloud_only: false,
            search_running: false,
            cloud_test_events: None,
            cloud_test_running: false,
            export_drawer_open: false,
            project_dirty: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            toasts: Vec::new(),
            next_toast_id: 1,
        }
    }

    pub(crate) fn text(&self, key: &str) -> &'static str {
        translate(key, self.settings.ui.language)
    }

    pub(crate) fn theme(&self, window: &Window) -> Theme {
        Theme::resolve(self.settings.ui.theme, window.appearance())
    }

    pub(crate) fn toast(&mut self, kind: ToastKind, message: impl Into<String>, cx: &mut Context<Self>) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(Toast {
            _id: id,
            kind,
            message: message.into(),
            created_at: Instant::now(),
        });
        self.toasts.truncate(5);
        cx.notify();
    }

    pub(crate) fn persist_settings(&mut self, cx: &mut Context<Self>) {
        match save_settings(&self.paths, &self.settings) {
            Ok(()) => cx.notify(),
            Err(error) => self.toast(ToastKind::Error, error.to_string(), cx),
        }
    }

    pub(crate) fn persist_state(&mut self, cx: &mut Context<Self>) {
        match save_state(&self.paths, &self.app_state) {
            Ok(()) => cx.notify(),
            Err(error) => self.toast(ToastKind::Error, error.to_string(), cx),
        }
    }

    pub(crate) fn apply_input_appearance(&mut self, cx: &mut Context<Self>) {
        let theme = if matches!(self.settings.ui.theme, ThemePreference::Light) {
            Theme::light()
        } else {
            Theme::dark()
        };
        let font_scale = self.settings.ui.font_scale.multiplier();
        for input in [
            &self.theme_input,
            &self.lyric_edit_input,
            &self.model_search_input,
            &self.cloud_endpoint_input,
            &self.cloud_model_input,
            &self.cloud_api_key_input,
            &self.cloud_model_search_input,
        ] {
            input.update(cx, |input, _cx| {
                input.set_theme(theme);
                input.set_font_scale(font_scale);
            });
        }
    }

    pub(crate) fn confirm_discarding_unsaved_changes(&self) -> bool {
        if !self.project_dirty {
            return true;
        }
        matches!(
            rfd::MessageDialog::new()
                .set_title("Unsaved project changes")
                .set_description("The current project has unsaved lyric or creative-brief changes. Replace it anyway?")
                .set_buttons(MessageButtons::YesNo)
                .show(),
            MessageDialogResult::Yes
        )
    }

    pub fn confirm_close(&mut self) -> bool {
        self.confirm_discarding_unsaved_changes()
    }

    pub(crate) fn import_audio(&mut self, cx: &mut Context<Self>) {
        if !self.confirm_discarding_unsaved_changes() {
            return;
        }
        let audio_path = rfd::FileDialog::new()
            .add_filter("Audio", &["wav", "flac", "mp3", "ogg", "opus", "aiff", "m4a", "aac"])
            .pick_file();
        if let Some(audio_path) = audio_path {
            self.create_project_from_audio(audio_path, cx);
        }
    }

    pub(crate) fn import_dropped_audio(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        if !self.confirm_discarding_unsaved_changes() {
            return;
        }
        let supported = ["wav", "flac", "mp3", "ogg", "opus", "aiff", "m4a", "aac"];
        if let Some(path) = paths.paths().iter().find(|path| {
            path.extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| supported.contains(&extension.to_ascii_lowercase().as_str()))
                .unwrap_or(false)
        }) {
            self.create_project_from_audio(path.clone(), cx);
        } else {
            self.toast(ToastKind::Warning, self.text("drop-audio-supported"), cx);
        }
    }

    fn create_project_from_audio(&mut self, audio_path: PathBuf, cx: &mut Context<Self>) {
        let name = audio_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("untitled-song")
            .to_string();
        let project_id = uuid::Uuid::new_v4();
        let mut project = Project::new(
            name,
            audio_path,
            self.paths.working_render_directory(project_id),
        );
        project.id = project_id;
        if let Some(path) = self.app_state.active_local_model_path.clone() {
            project.preferences.lyric_model_path = Some(path);
        }
        project.preferences.theme = self.theme_input.read(cx).content();
        self.project = Some(project);
        self.project_path = None;
        self.output = None;
        self.selected_line = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.project_dirty = true;
        self.export_drawer_open = false;
        self.toast(ToastKind::Success, self.text("audio-imported"), cx);
    }

    pub(crate) fn open_project_dialog(&mut self, cx: &mut Context<Self>) {
        if !self.confirm_discarding_unsaved_changes() {
            return;
        }
        let path = rfd::FileDialog::new()
            .add_filter("Lyrics project", &["lyricproj"])
            .pick_file();
        if let Some(path) = path {
            self.open_project_path(path, cx);
        }
    }

    pub(crate) fn open_project_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match load_project(&path) {
            Ok(project) => {
                if let Some(config) = project.preferences.cloud_lyric_model.clone() {
                    self.adopt_project_cloud_settings(config, cx);
                }
                if project.preferences.lyric_model_path.is_some() {
                    self.app_state.active_local_model_path = project.preferences.lyric_model_path.clone();
                }
                self.project = Some(project);
                self.project_path = Some(path.clone());
                self.output = None;
                self.selected_line = None;
                self.undo_stack.clear();
                self.redo_stack.clear();
                self.project_dirty = false;
                self.app_state = with_recent_project(self.app_state.clone(), path);
                self.persist_state(cx);
                self.toast(ToastKind::Success, self.text("project-loaded"), cx);
                cx.notify();
            }
            Err(error) => self.toast(ToastKind::Error, error.to_string(), cx),
        }
    }

    fn adopt_project_cloud_settings(&mut self, config: CloudApiModelConfig, cx: &mut Context<Self>) {
        self.settings.lyric_engine.cloud.enabled = config.enabled;
        self.settings.lyric_engine.cloud.base_url = config.base_url.clone();
        self.settings.lyric_engine.cloud.model = config.model.clone();
        self.settings.lyric_engine.cloud.timeout_seconds = config.timeout_seconds;
        self.settings.lyric_engine.cloud.provider_preset = infer_cloud_provider_preset(&config.base_url);
        self.settings.lyric_engine.mode = if config.enabled {
            LyricEngineMode::Cloud
        } else {
            LyricEngineMode::Local
        };
        self.cloud_endpoint_input.update(cx, |input, _cx| input.set_content(&config.base_url));
        self.cloud_model_input.update(cx, |input, _cx| input.set_content(&config.model));
    }

    pub(crate) fn save_current_project(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.project_path.clone() {
            self.save_project_to_path(path, cx);
        } else {
            self.save_project_as(cx);
        }
    }

    pub(crate) fn save_project_as(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let path = rfd::FileDialog::new()
            .set_file_name(format!("{}.lyricproj", project.name))
            .save_file();
        if let Some(path) = path {
            self.save_project_to_path(path, cx);
        }
    }

    fn save_project_to_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(mut project) = self.project.clone() else {
            return;
        };
        project.preferences.theme = self.theme_input.read(cx).content();
        match save_project(&path, &project) {
            Ok(()) => {
                self.project = Some(project);
                self.project_path = Some(path.clone());
                self.project_dirty = false;
                self.app_state = with_recent_project(self.app_state.clone(), path);
                self.persist_state(cx);
                self.toast(ToastKind::Success, self.text("project-saved"), cx);
            }
            Err(error) => self.toast(ToastKind::Error, error.to_string(), cx),
        }
    }

    pub(crate) fn push_undo_snapshot(&mut self) {
        if let Some(project) = self.project.clone() {
            self.undo_stack.push(project);
            self.undo_stack.truncate(100);
            self.redo_stack.clear();
        }
    }

    pub(crate) fn undo_project_change(&mut self, cx: &mut Context<Self>) {
        let Some(previous) = self.undo_stack.pop() else {
            return;
        };
        if let Some(current) = self.project.clone() {
            self.redo_stack.push(current);
        }
        self.project = Some(previous);
        self.project_dirty = true;
        self.selected_line = None;
        cx.notify();
    }

    pub(crate) fn redo_project_change(&mut self, cx: &mut Context<Self>) {
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        if let Some(current) = self.project.clone() {
            self.undo_stack.push(current);
        }
        self.project = Some(next);
        self.project_dirty = true;
        self.selected_line = None;
        cx.notify();
    }

    pub(crate) fn set_lyric_language(&mut self, language: LyricLanguage, cx: &mut Context<Self>) {
        if let Some(project) = self.project.as_mut() {
            if project.preferences.language != language {
                self.push_undo_snapshot();
                if let Some(project) = self.project.as_mut() {
                    project.preferences.language = language;
                }
                self.project_dirty = true;
                cx.notify();
            }
        }
    }

    pub(crate) fn set_density(&mut self, density: RhythmDensity, cx: &mut Context<Self>) {
        if let Some(project) = self.project.as_mut() {
            if project.preferences.density != density {
                self.push_undo_snapshot();
                if let Some(project) = self.project.as_mut() {
                    project.preferences.density = density;
                }
                self.project_dirty = true;
                cx.notify();
            }
        }
    }

    pub(crate) fn select_line(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .project
            .as_ref()
            .and_then(|project| project.generated.as_ref())
            .and_then(|generated| generated.lyrics.lines.get(index))
            .map(|line| line.text.clone())
            .unwrap_or_default();
        self.selected_line = Some(index);
        self.editing_original_text = Some(text.clone());
        self.lyric_edit_input.update(cx, |input, _cx| input.set_content(&text));
        let focus = self.lyric_edit_input.read(cx).focus_handle(cx);
        window.focus(&focus);
        cx.notify();
    }

    pub(crate) fn commit_line_edit(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_line else {
            return;
        };
        let new_text = self.lyric_edit_input.read(cx).content();
        let Some(generated) = self
            .project
            .as_ref()
            .and_then(|project| project.generated.clone())
        else {
            return;
        };
        let current_text = generated
            .lyrics
            .lines
            .get(index)
            .map(|line| line.text.clone())
            .unwrap_or_default();
        if current_text == new_text.trim() {
            return;
        }
        self.push_undo_snapshot();
        if let Some(generated) = self
            .project
            .as_mut()
            .and_then(|project| project.generated.as_mut())
        {
            let language = generated.lyrics.language.clone();
            if let Some(line) = generated.lyrics.lines.get_mut(index) {
                line.text = new_text.trim().to_string();
                line.user_edited = true;
                retime_edited_line(line, &language);
            }
            generated.singing_metadata = singing_metadata(&generated.lyrics);
            generated.validation_issues = lyrics_core::lyrics::validate_alignment(&generated.lyrics);
        }
        self.project_dirty = true;
        let next_index = index + 1;
        let has_next = self
            .project
            .as_ref()
            .and_then(|project| project.generated.as_ref())
            .map(|generated| next_index < generated.lyrics.lines.len())
            .unwrap_or(false);
        if has_next {
            self.selected_line = Some(next_index);
            let next_text = self
                .project
                .as_ref()
                .and_then(|project| project.generated.as_ref())
                .and_then(|generated| generated.lyrics.lines.get(next_index))
                .map(|line| line.text.clone())
                .unwrap_or_default();
            self.editing_original_text = Some(next_text.clone());
            self.lyric_edit_input.update(cx, |input, _cx| input.set_content(&next_text));
        } else {
            self.selected_line = None;
        }
        self.toast(ToastKind::Success, self.text("line-updated"), cx);
    }

    pub(crate) fn cancel_line_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(original) = self.editing_original_text.clone() {
            self.lyric_edit_input.update(cx, |input, _cx| input.set_content(&original));
        }
        self.selected_line = None;
        cx.notify();
    }

    pub(crate) fn generation_preferences(&self, cx: &Context<Self>) -> Option<GenerationPreferencesForRuntime> {
        let project = self.project.as_ref()?;
        let mut preferences = project.preferences.clone();
        preferences.theme = self.theme_input.read(cx).content();
        if let Some(path) = self.app_state.active_local_model_path.clone() {
            preferences.lyric_model_path = Some(path);
        }
        let cloud = &self.settings.lyric_engine.cloud;
        if matches!(self.settings.lyric_engine.mode, LyricEngineMode::Cloud) && cloud.enabled {
            let entered_key = self.cloud_api_key_input.read(cx).content();
            let account = cloud_key_account(&cloud.base_url, &cloud.model);
            let keychain_key = if cloud.store_key_in_keychain {
                load_cloud_api_key(&account).ok().flatten()
            } else {
                None
            };
            preferences.cloud_lyric_model = Some(CloudApiModelConfig {
                enabled: true,
                base_url: cloud.base_url.clone(),
                model: cloud.model.clone(),
                api_key: if entered_key.trim().is_empty() {
                    keychain_key
                } else {
                    Some(entered_key.trim().to_string())
                },
                timeout_seconds: cloud.timeout_seconds,
                max_output_tokens: None,
                temperature: None,
            });
        } else {
            preferences.cloud_lyric_model = None;
        }
        Some(GenerationPreferencesForRuntime {
            preferences,
            llama_cli_path: self.app_state.llama_cli_path.clone(),
        })
    }

    pub(crate) fn start_generation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.job_running {
            return;
        }
        let Some(project) = self.project.clone() else {
            self.toast(ToastKind::Warning, self.text("no-project"), cx);
            return;
        };
        let Some(runtime_preferences) = self.generation_preferences(cx) else {
            return;
        };
        let output_directory = self.paths.working_render_directory(project.id);
        if let Some(project) = self.project.as_mut() {
            project.preferences = runtime_preferences.preferences.clone();
            project.output_directory = output_directory.clone();
        }
        let handle = start_pipeline_job_with_options(
            project.audio_path.clone(),
            output_directory,
            runtime_preferences.preferences,
            RuntimeExecutionOptions {
                llama_cli_path: runtime_preferences.llama_cli_path,
            },
        );
        self.job_events = Some(handle.events);
        self.job_running = true;
        self.job_kind = Some(JobKind::Generate);
        self.job_stage = None;
        self.progress = 0.0;
        self.output = None;
        cx.on_next_frame(window, |this, window, cx| this.poll_job(window, cx));
        cx.notify();
    }

    pub(crate) fn start_rerender(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.job_running {
            return;
        }
        let Some(project) = self.project.clone() else {
            return;
        };
        let Some(generated) = project.generated.clone() else {
            self.toast(ToastKind::Warning, self.text("no-generated-lyrics"), cx);
            return;
        };
        let output_directory = self.paths.working_render_directory(project.id);
        let handle = start_rerender_job(project.audio_path.clone(), output_directory, generated);
        self.job_events = Some(handle.events);
        self.job_running = true;
        self.job_kind = Some(JobKind::Rerender);
        self.progress = 0.0;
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
                JobEvent::Started => {}
                JobEvent::Stage(stage) => self.job_stage = Some(stage),
                JobEvent::Progress(progress) => self.progress = progress,
                JobEvent::Completed(output) => {
                    self.progress = 1.0;
                    self.job_running = false;
                    self.job_kind = None;
                    if let Some(project) = self.project.as_mut() {
                        project.generated = Some(output.generated.clone());
                    }
                    self.project_dirty = true;
                    self.output = Some(output);
                    self.export_drawer_open = true;
                    self.toast(ToastKind::Success, self.text("render-complete"), cx);
                    finished = true;
                }
                JobEvent::Failed(message) => {
                    self.job_running = false;
                    self.job_kind = None;
                    self.toast(ToastKind::Error, format!("{}: {}", self.text("status-failed"), message), cx);
                    finished = true;
                }
            }
        }
        if !finished && self.job_running {
            cx.on_next_frame(window, |this, window, cx| this.poll_job(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn save_cloud_settings(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let endpoint = self.cloud_endpoint_input.read(cx).content().trim().to_string();
        let model = self.cloud_model_input.read(cx).content().trim().to_string();
        let api_key = self.cloud_api_key_input.read(cx).content().trim().to_string();
        if enabled && (endpoint.is_empty() || model.is_empty()) {
            self.toast(ToastKind::Warning, self.text("cloud-endpoint-model-required"), cx);
            return;
        }
        self.settings.lyric_engine.cloud.enabled = enabled;
        self.settings.lyric_engine.cloud.base_url = endpoint.clone();
        self.settings.lyric_engine.cloud.model = model.clone();
        self.settings.lyric_engine.cloud.provider_preset = infer_cloud_provider_preset(&endpoint);
        self.settings.lyric_engine.mode = if enabled {
            LyricEngineMode::Cloud
        } else {
            LyricEngineMode::Local
        };
        let account = cloud_key_account(&endpoint, &model);
        let key_result = if self.settings.lyric_engine.cloud.store_key_in_keychain {
            if api_key.is_empty() {
                Ok(())
            } else {
                store_cloud_api_key(&account, &api_key)
            }
        } else {
            delete_cloud_api_key(&account)
        };
        if let Err(error) = key_result {
            self.toast(ToastKind::Warning, error.to_string(), cx);
        }
        self.persist_settings(cx);
        self.toast(
            ToastKind::Success,
            if enabled { self.text("cloud-enabled") } else { self.text("cloud-disabled") },
            cx,
        );
    }

    pub(crate) fn set_cloud_provider(&mut self, preset: CloudProviderPreset, cx: &mut Context<Self>) {
        self.settings.lyric_engine.cloud.provider_preset = preset;
        if !matches!(preset, CloudProviderPreset::Custom) {
            let url = preset.default_base_url();
            self.cloud_endpoint_input.update(cx, |input, _cx| input.set_content(url));
        }
        cx.notify();
    }

    pub(crate) fn toggle_keychain_storage(&mut self, cx: &mut Context<Self>) {
        self.settings.lyric_engine.cloud.store_key_in_keychain =
            !self.settings.lyric_engine.cloud.store_key_in_keychain;
        self.persist_settings(cx);
    }

    pub(crate) fn toggle_api_key_visible(&mut self, cx: &mut Context<Self>) {
        self.cloud_api_key_input.update(cx, |input, _cx| {
            let masked = input.masked();
            input.set_masked(!masked);
        });
        cx.notify();
    }

    pub(crate) fn start_cloud_connection_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cloud_test_running {
            return;
        }
        let endpoint = self.cloud_endpoint_input.read(cx).content().trim().to_string();
        let model = self.cloud_model_input.read(cx).content().trim().to_string();
        let api_key = self.cloud_api_key_input.read(cx).content().trim().to_string();
        let keychain_key = if api_key.is_empty() && self.settings.lyric_engine.cloud.store_key_in_keychain {
            load_cloud_api_key(&cloud_key_account(&endpoint, &model)).ok().flatten()
        } else {
            None
        };
        let config = CloudApiModelConfig {
            enabled: true,
            base_url: endpoint,
            model,
            api_key: if api_key.is_empty() { keychain_key } else { Some(api_key) },
            timeout_seconds: self.settings.lyric_engine.cloud.timeout_seconds,
            max_output_tokens: Some(8),
            temperature: Some(0.0),
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(test_cloud_api_connection(&config).map_err(|error| error.to_string()));
        });
        self.cloud_test_events = Some(receiver);
        self.cloud_test_running = true;
        cx.on_next_frame(window, |this, window, cx| this.poll_cloud_connection_test(window, cx));
        cx.notify();
    }

    fn poll_cloud_connection_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self
            .cloud_test_events
            .as_ref()
            .and_then(|receiver| receiver.try_recv().ok());
        if let Some(result) = result {
            self.cloud_test_running = false;
            match result {
                Ok(()) => self.toast(ToastKind::Success, self.text("cloud-test-success"), cx),
                Err(error) => self.toast(ToastKind::Error, error, cx),
            }
        } else if self.cloud_test_running {
            cx.on_next_frame(window, |this, window, cx| this.poll_cloud_connection_test(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn start_model_search(&mut self, window: &mut Window, cx: &mut Context<Self>, cloud_only: bool) {
        if self.search_running {
            return;
        }
        let query = if cloud_only {
            self.cloud_model_search_input.read(cx).content()
        } else {
            self.model_search_input.read(cx).content()
        };
        if query.trim().is_empty() {
            self.toast(ToastKind::Warning, self.text("enter-search-query"), cx);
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
        self.search_cloud_only = cloud_only;
        self.search_running = true;
        cx.on_next_frame(window, |this, window, cx| this.poll_model_search(window, cx));
        cx.notify();
    }

    fn poll_model_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self
            .search_events
            .as_ref()
            .and_then(|receiver| receiver.try_recv().ok());
        if let Some(result) = result {
            self.search_running = false;
            match result {
                Ok(packages) => {
                    if self.search_cloud_only {
                        self.cloud_search_results = packages;
                    } else {
                        self.local_search_results = packages;
                    }
                }
                Err(error) => self.toast(ToastKind::Error, error, cx),
            }
        } else if self.search_running {
            cx.on_next_frame(window, |this, window, cx| this.poll_model_search(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn start_download(&mut self, package: ModelPackage, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_download.is_some() {
            self.toast(ToastKind::Warning, self.text("download-already-running"), cx);
            return;
        }
        match HuggingFaceClient::new(None) {
            Ok(client) => {
                let models_directory = effective_models_directory(&self.paths, &self.app_state);
                let manager = DownloadManager::new(client, models_directory);
                self.active_download = Some(manager.start_download(package.clone()));
                self.active_download_package = Some(package);
                self.download_snapshot = None;
                cx.on_next_frame(window, |this, window, cx| this.poll_download(window, cx));
            }
            Err(error) => self.toast(ToastKind::Error, error.to_string(), cx),
        }
        cx.notify();
    }

    fn poll_download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handle) = self.active_download.take() else {
            return;
        };
        let snapshot = handle.snapshot();
        self.download_snapshot = Some(snapshot.clone());
        let running = matches!(snapshot.state, DownloadState::Running);
        if running {
            self.active_download = Some(handle);
            cx.on_next_frame(window, |this, window, cx| this.poll_download(window, cx));
        } else {
            let state = snapshot.state.clone();
            if let Err(error) = handle.finish() {
                self.toast(ToastKind::Error, error.to_string(), cx);
            } else {
                match state {
                    DownloadState::Completed => self.toast(ToastKind::Success, self.text("download-complete"), cx),
                    DownloadState::Cancelled => self.toast(ToastKind::Info, self.text("download-cancelled"), cx),
                    DownloadState::Failed(message) => self.toast(ToastKind::Error, message, cx),
                    DownloadState::Running => {}
                }
            }
            self.active_download_package = None;
        }
        cx.notify();
    }

    pub(crate) fn cancel_download(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = &self.active_download {
            handle.cancel();
            cx.notify();
        }
    }

    pub(crate) fn select_lyric_model(&mut self, package: ModelPackage, cx: &mut Context<Self>) {
        if package.contract.role != ModelRole::LyricGenerator
            || !package.contract.runtime_families.contains(&RuntimeFamily::LlamaCppGguf)
        {
            self.toast(ToastKind::Warning, self.text("model-not-lyric-compatible"), cx);
            return;
        }
        let Some(file) = package.files.iter().find(|file| !file.path.to_lowercase().contains("mmproj")) else {
            self.toast(ToastKind::Warning, self.text("model-primary-file-missing"), cx);
            return;
        };
        let path = cached_model_file(
            &effective_models_directory(&self.paths, &self.app_state),
            &package.repository,
            &package.revision,
            &file.path,
        );
        self.app_state.active_local_model_path = Some(path.clone());
        if let Some(project) = self.project.as_mut() {
            project.preferences.lyric_model_path = Some(path);
        }
        self.persist_state(cx);
        self.toast(ToastKind::Success, self.text("lyric-model-selected"), cx);
    }

    pub(crate) fn use_hugging_face_cloud_model(&mut self, package: ModelPackage, cx: &mut Context<Self>) {
        self.settings.lyric_engine.cloud.provider_preset = CloudProviderPreset::HuggingFace;
        self.cloud_endpoint_input.update(cx, |input, _cx| {
            input.set_content(CloudProviderPreset::HuggingFace.default_base_url())
        });
        self.cloud_model_input.update(cx, |input, _cx| input.set_content(&package.repository));
        cx.notify();
    }

    pub(crate) fn export_output(&mut self, text_only: bool, cx: &mut Context<Self>) {
        let Some(output) = self.output.clone() else {
            self.toast(ToastKind::Warning, self.text("no-render-output"), cx);
            return;
        };
        let Some(project) = self.project.clone() else {
            return;
        };
        let start_directory = self
            .app_state
            .last_export_directory
            .clone()
            .or_else(|| project.audio_path.parent().map(|path| path.to_path_buf()));
        let mut dialog = rfd::FileDialog::new();
        if let Some(directory) = start_directory {
            dialog = dialog.set_directory(directory);
        }
        let Some(mut target) = dialog.pick_folder() else {
            return;
        };
        let artifacts = export_artifact_paths(&output, text_only);
        let conflicts = artifacts
            .iter()
            .filter(|path| path.file_name().map(|name| target.join(name).exists()).unwrap_or(false))
            .count();
        if conflicts > 0 {
            let choice = rfd::MessageDialog::new()
                .set_title("Export files already exist")
                .set_description(format!("{} files already exist in the selected folder.", conflicts))
                .set_buttons(MessageButtons::YesNoCancelCustom(
                    format!("Create {} subfolder", project.name),
                    "Overwrite existing files".to_string(),
                    "Cancel".to_string(),
                ))
                .show();
            match choice {
                MessageDialogResult::Yes => target = target.join(&project.name),
                MessageDialogResult::No => {}
                _ => return,
            }
        }
        let result = (|| -> anyhow::Result<usize> {
            std::fs::create_dir_all(&target)?;
            let mut copied = 0;
            for source in artifacts {
                if !source.exists() {
                    continue;
                }
                let Some(name) = source.file_name() else {
                    continue;
                };
                std::fs::copy(&source, target.join(name))?;
                copied += 1;
            }
            Ok(copied)
        })();
        match result {
            Ok(copied) => {
                self.app_state.last_export_directory = Some(target);
                self.persist_state(cx);
                self.toast(ToastKind::Success, format!("{} {}", copied, self.text("files-exported")), cx);
            }
            Err(error) => self.toast(ToastKind::Error, error.to_string(), cx),
        }
    }

    pub(crate) fn choose_models_directory(&mut self, cx: &mut Context<Self>) {
        if let Some(directory) = rfd::FileDialog::new().pick_folder() {
            self.app_state.models_directory = Some(directory);
            self.persist_state(cx);
        }
    }

    pub(crate) fn reset_models_directory(&mut self, cx: &mut Context<Self>) {
        self.app_state.models_directory = None;
        self.persist_state(cx);
    }

    pub(crate) fn use_legacy_models_directory(&mut self, cx: &mut Context<Self>) {
        if let Some(directory) = self.legacy_models_directory.clone() {
            self.app_state.models_directory = Some(directory);
            self.persist_state(cx);
            self.legacy_models_directory = None;
        }
    }

    pub(crate) fn move_legacy_models_directory(&mut self, cx: &mut Context<Self>) {
        if let Some(source) = self.legacy_models_directory.clone() {
            let target = self.paths.models_dir.clone();
            match move_directory_contents(&source, &target) {
                Ok(()) => {
                    self.legacy_models_directory = None;
                    self.toast(ToastKind::Success, self.text("models-migrated"), cx);
                }
                Err(error) => self.toast(ToastKind::Error, error.to_string(), cx),
            }
        }
    }

    pub(crate) fn clear_working_cache(&mut self, cx: &mut Context<Self>) {
        let confirmed = matches!(
            rfd::MessageDialog::new()
                .set_title("Clear working cache")
                .set_description("Delete temporary renders, waveform data, and partial downloads? Downloaded models are kept.")
                .set_buttons(MessageButtons::YesNo)
                .show(),
            MessageDialogResult::Yes
        );
        if !confirmed {
            return;
        }
        let result = clear_directory_contents(&self.paths.cache_dir)
            .and_then(|_| self.paths.ensure_directories());
        match result {
            Ok(()) => self.toast(ToastKind::Success, self.text("cache-cleared"), cx),
            Err(error) => self.toast(ToastKind::Error, error.to_string(), cx),
        }
    }

    pub(crate) fn remove_all_local_data(&mut self, cx: &mut Context<Self>) {
        let confirmed = matches!(
            rfd::MessageDialog::new()
                .set_title("Remove all local data and models")
                .set_description("This permanently deletes settings, machine state, downloaded models, working renders, cache, and logs for Lyrics Generator on this machine. Project files outside these folders are kept.")
                .set_buttons(MessageButtons::YesNo)
                .show(),
            MessageDialogResult::Yes
        );
        if !confirmed {
            return;
        }
        let result = [
            &self.paths.config_dir,
            &self.paths.state_dir,
            &self.paths.data_dir,
            &self.paths.cache_dir,
            &self.paths.logs_dir,
        ]
        .into_iter()
        .try_for_each(|directory| clear_directory_contents(directory));
        match result {
            Ok(()) => {
                self.app_state = AppState::default();
                self.settings = AppSettings::default();
                self.toast(ToastKind::Success, self.text("local-data-removed"), cx);
            }
            Err(error) => self.toast(ToastKind::Error, error.to_string(), cx),
        }
    }

    pub(crate) fn choose_llama_cli(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = rfd::FileDialog::new().pick_file() {
            self.app_state.llama_cli_path = Some(path);
            self.persist_state(cx);
        }
    }

    pub(crate) fn clear_llama_cli(&mut self, cx: &mut Context<Self>) {
        self.app_state.llama_cli_path = None;
        self.persist_state(cx);
    }

    pub(crate) fn set_ui_language(&mut self, language: UiLanguage, cx: &mut Context<Self>) {
        self.settings.ui.language = language;
        self.persist_settings(cx);
    }

    pub(crate) fn set_theme_preference(&mut self, theme: ThemePreference, cx: &mut Context<Self>) {
        self.settings.ui.theme = theme;
        self.apply_input_appearance(cx);
        self.persist_settings(cx);
    }

    pub(crate) fn set_font_scale(&mut self, font_scale: FontScalePreference, cx: &mut Context<Self>) {
        self.settings.ui.font_scale = font_scale;
        self.apply_input_appearance(cx);
        self.persist_settings(cx);
    }

    pub(crate) fn set_backend_preference(&mut self, backend: BackendPreference, cx: &mut Context<Self>) {
        self.settings.runtime.preferred_backend = backend;
        self.persist_settings(cx);
    }

    pub(crate) fn copy_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
        self.toast(ToastKind::Info, self.text("path-copied"), cx);
    }

    pub(crate) fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Err(error) = open_in_file_manager(&path) {
            self.toast(ToastKind::Error, error.to_string(), cx);
        }
    }

    pub(crate) fn stale_render(&self) -> bool {
        match (&self.project, &self.output) {
            (Some(project), Some(output)) => project.generated.as_ref() != Some(&output.generated),
            (Some(project), None) => project.generated.is_some(),
            _ => false,
        }
    }

    fn show_studio(&mut self, _: &ShowStudio, _: &mut Window, cx: &mut Context<Self>) {
        self.active_view = AppView::Studio;
        cx.notify();
    }

    fn show_models(&mut self, _: &ShowModels, _: &mut Window, cx: &mut Context<Self>) {
        self.active_view = AppView::Models;
        cx.notify();
    }

    fn show_settings(&mut self, _: &ShowSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.active_view = AppView::Settings;
        cx.notify();
    }

    fn import_audio_action(&mut self, _: &ImportAudio, _: &mut Window, cx: &mut Context<Self>) {
        self.import_audio(cx);
    }

    fn open_project_action(&mut self, _: &OpenProject, _: &mut Window, cx: &mut Context<Self>) {
        self.open_project_dialog(cx);
    }

    fn save_project_action(&mut self, _: &SaveProject, _: &mut Window, cx: &mut Context<Self>) {
        self.save_current_project(cx);
    }

    fn generate_action(&mut self, _: &GenerateSong, window: &mut Window, cx: &mut Context<Self>) {
        self.start_generation(window, cx);
    }

    fn undo_action(&mut self, _: &UndoProjectChange, _: &mut Window, cx: &mut Context<Self>) {
        self.undo_project_change(cx);
    }

    fn redo_action(&mut self, _: &RedoProjectChange, _: &mut Window, cx: &mut Context<Self>) {
        self.redo_project_change(cx);
    }

    fn focus_next_action(&mut self, _: &MoveFocusNext, window: &mut Window, _: &mut Context<Self>) {
        window.focus_next();
    }

    fn focus_previous_action(&mut self, _: &MoveFocusPrevious, window: &mut Window, _: &mut Context<Self>) {
        window.focus_prev();
    }
}

pub(crate) struct GenerationPreferencesForRuntime {
    pub preferences: lyrics_core::pipeline::GenerationPreferences,
    pub llama_cli_path: Option<PathBuf>,
}

impl Render for LyricsGeneratorApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme(window);
        let content = match self.active_view {
            AppView::Studio => self.studio_view(theme, cx),
            AppView::Models => self.models_view(theme, cx),
            AppView::Settings => self.settings_view(theme, cx),
        };
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(theme.canvas)
            .text_color(theme.text_primary)
            .key_context("LyricsGeneratorApp")
            .on_action(cx.listener(Self::show_studio))
            .on_action(cx.listener(Self::show_models))
            .on_action(cx.listener(Self::show_settings))
            .on_action(cx.listener(Self::import_audio_action))
            .on_action(cx.listener(Self::open_project_action))
            .on_action(cx.listener(Self::save_project_action))
            .on_action(cx.listener(Self::generate_action))
            .on_action(cx.listener(Self::undo_action))
            .on_action(cx.listener(Self::redo_action))
            .on_action(cx.listener(Self::focus_next_action))
            .on_action(cx.listener(Self::focus_previous_action))
            .child(self.top_bar(theme, cx))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .child(content),
            )
            .children(self.overlay_elements(theme, cx))
    }
}

pub(crate) fn infer_cloud_provider_preset(base_url: &str) -> CloudProviderPreset {
    let normalized = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    CloudProviderPreset::ordered()
        .iter()
        .copied()
        .filter(|preset| !matches!(preset, CloudProviderPreset::Custom))
        .find(|preset| normalized == preset.default_base_url())
        .unwrap_or(CloudProviderPreset::Custom)
}

pub(crate) fn stage_name(stage: &PipelineStage) -> &'static str {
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

pub(crate) fn retime_edited_line(line: &mut lyrics_core::lyrics::LyricLine, language: &LyricLanguage) {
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

pub(crate) fn export_artifact_paths(output: &PipelineOutput, text_only: bool) -> Vec<PathBuf> {
    let mut paths = vec![
        output.artifacts.lyrics_json.clone(),
        output.artifacts.standard_lrc.clone(),
        output.artifacts.enhanced_lrc.clone(),
        output.artifacts.singing_metadata_json.clone(),
    ];
    if !text_only {
        paths.extend([
            output.artifacts.analysis_json.clone(),
            output.artifacts.vocal_wav.clone(),
            output.artifacts.mixed_wav.clone(),
        ]);
    }
    paths
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1_000_000_000.0)
    } else if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.1} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{} B", bytes)
    }
}

pub(crate) fn syllable_fit_color(count: usize, target: usize, theme: Theme) -> gpui::Rgba {
    if count == target {
        theme.status_success
    } else if count < target {
        theme.status_warning
    } else {
        theme.status_error
    }
}

pub(crate) fn lyric_line_syllable_count(text: &str, language: &LyricLanguage) -> usize {
    syllable_count(text, language)
}


