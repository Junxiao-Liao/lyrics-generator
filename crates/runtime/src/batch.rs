use crate::api_keys::ResolvedApiKey;
use crate::audio_api::{
    transcribe_audio_with_context, StreamEvent, StreamEventHandler, TranscriptionContext,
};
use crate::chunked_transcription::{transcribe_audio_in_chunks, ChunkedTranscriptionInput};
use anyhow::{Context, Result};
use lyrics_audio::audio_activity::analyze_mono_audio_activity;
use lyrics_audio::audio_chunking::plan_audio_chunks;
use lyrics_audio::audio_preparation::{
    decode_audio_to_mono_samples, prepare_audio_for_upload, PreparedAudio,
};
use lyrics_audio::lyric_embedding::{export_song_lyrics, LyricExportResult};
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::song_queue::{
    resolve_use_chunked_windows, ExportPreferences, GenerationDiagnostics,
    GenerationTranscriptBlockKind, SongQueueItem, SongQueueStatus,
};
use lyrics_core::synced_lyrics::{snap_timestamps_to_onsets, SyncedLyrics};
use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub enum BatchEvent {
    JobStatus {
        song_id: Uuid,
        status: SongQueueStatus,
        message: String,
    },
    GenerationTranscriptChunk {
        song_id: Uuid,
        clip_index: Option<usize>,
        kind: GenerationTranscriptBlockKind,
        reasoning_summary: bool,
        chunk: String,
    },
    PartialLyricsDelta {
        song_id: Uuid,
        chunk: String,
    },
    PartialLyricsSnapshot {
        song_id: Uuid,
        text: String,
    },
    GenerationDiagnosticsUpdated {
        song_id: Uuid,
        diagnostics: GenerationDiagnostics,
    },
    TranscriptionFinished {
        song_id: Uuid,
        lyrics: SyncedLyrics,
    },
    ExportFinished {
        song_id: Uuid,
        result: LyricExportResult,
    },
    BatchFinished {
        cancelled: bool,
        failed_count: usize,
        completed_count: usize,
        cancelled_count: usize,
    },
}

#[derive(Clone)]
pub struct BatchRunnerHandle {
    state: Arc<Mutex<BatchRunnerState>>,
}

struct BatchRunnerState {
    active: bool,
    batch_cancelled: Arc<AtomicBool>,
    song_tokens: HashMap<Uuid, Arc<AtomicBool>>,
}

#[derive(Debug)]
struct BatchCancelled;

impl std::fmt::Display for BatchCancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("cancelled")
    }
}

impl std::error::Error for BatchCancelled {}

struct SongJob {
    item: SongQueueItem,
    cancellation: Arc<AtomicBool>,
}

impl BatchRunnerHandle {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(BatchRunnerState {
                active: false,
                batch_cancelled: Arc::new(AtomicBool::new(false)),
                song_tokens: HashMap::new(),
            })),
        }
    }

    pub fn is_active(&self) -> bool {
        self.state.lock().map(|state| state.active).unwrap_or(false)
    }

    pub fn start_generation(
        &self,
        items: Vec<SongQueueItem>,
        profile: ApiProviderProfile,
        api_key: Option<ResolvedApiKey>,
        concurrency: usize,
        temp_audio_dir: PathBuf,
        sender: async_channel::Sender<BatchEvent>,
    ) -> bool {
        self.start_song_jobs(items, sender, move |jobs, batch_cancelled, sender| {
            run_generation_batch(
                jobs,
                profile,
                api_key,
                concurrency.clamp(1, 4),
                temp_audio_dir,
                batch_cancelled,
                sender,
            );
        })
    }

    pub fn start_export(
        &self,
        items: Vec<SongQueueItem>,
        preferences: ExportPreferences,
        sender: async_channel::Sender<BatchEvent>,
    ) -> bool {
        self.start_song_jobs(items, sender, move |jobs, batch_cancelled, sender| {
            run_export_batch(jobs, preferences, batch_cancelled, sender);
        })
    }

    fn start_song_jobs(
        &self,
        items: Vec<SongQueueItem>,
        sender: async_channel::Sender<BatchEvent>,
        run_batch: impl FnOnce(VecDeque<SongJob>, Arc<AtomicBool>, async_channel::Sender<BatchEvent>)
            + Send
            + 'static,
    ) -> bool {
        if items.is_empty() {
            return false;
        }
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(_) => return false,
        };
        if state.active {
            return false;
        }
        state.active = true;
        state.batch_cancelled = Arc::new(AtomicBool::new(false));
        state.song_tokens.clear();
        let batch_cancelled = state.batch_cancelled.clone();
        let jobs = items
            .into_iter()
            .map(|item| {
                let cancellation = Arc::new(AtomicBool::new(false));
                state.song_tokens.insert(item.id, cancellation.clone());
                SongJob { item, cancellation }
            })
            .collect::<VecDeque<_>>();
        let state_handle = self.state.clone();
        drop(state);
        std::thread::spawn(move || {
            run_batch(jobs, batch_cancelled, sender);
            if let Ok(mut state) = state_handle.lock() {
                state.active = false;
                state.song_tokens.clear();
            }
        });
        true
    }

    pub fn cancel_batch(&self) {
        if let Ok(state) = self.state.lock() {
            state.batch_cancelled.store(true, Ordering::Relaxed);
            for token in state.song_tokens.values() {
                token.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn cancel_song(&self, song_id: Uuid) {
        if let Ok(state) = self.state.lock() {
            if let Some(token) = state.song_tokens.get(&song_id) {
                token.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl Default for BatchRunnerHandle {
    fn default() -> Self {
        Self::new()
    }
}

fn run_generation_batch(
    jobs: VecDeque<SongJob>,
    profile: ApiProviderProfile,
    api_key: Option<ResolvedApiKey>,
    concurrency: usize,
    temp_audio_dir: PathBuf,
    batch_cancelled: Arc<AtomicBool>,
    sender: async_channel::Sender<BatchEvent>,
) {
    let total = jobs.len();
    let queue = Arc::new(Mutex::new(jobs));
    let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let failed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cancelled_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_count = concurrency.min(total.max(1));
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let queue = queue.clone();
            let completed = completed.clone();
            let failed = failed.clone();
            let cancelled_count = cancelled_count.clone();
            let batch_cancelled = batch_cancelled.clone();
            let sender = sender.clone();
            let profile = profile.clone();
            let api_key = api_key.clone();
            let temp_audio_dir = temp_audio_dir.clone();
            scope.spawn(move || loop {
                let job = {
                    let Ok(mut queue) = queue.lock() else {
                        break;
                    };
                    queue.pop_front()
                };
                let Some(job) = job else {
                    break;
                };
                let song_id = job.item.id;
                let result = catch_unwind(AssertUnwindSafe(|| {
                    process_generation_job(
                        &job,
                        &profile,
                        api_key.as_ref(),
                        &temp_audio_dir,
                        &batch_cancelled,
                        &sender,
                    )
                }));
                handle_job_result(
                    result,
                    song_id,
                    &sender,
                    &completed,
                    &failed,
                    &cancelled_count,
                );
            });
        }
    });
    send_event(
        &sender,
        BatchEvent::BatchFinished {
            cancelled: batch_cancelled.load(Ordering::Relaxed),
            failed_count: failed.load(Ordering::Relaxed),
            completed_count: completed.load(Ordering::Relaxed),
            cancelled_count: cancelled_count.load(Ordering::Relaxed),
        },
    );
}

fn process_generation_job(
    job: &SongJob,
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    temp_audio_dir: &std::path::Path,
    batch_cancelled: &Arc<AtomicBool>,
    sender: &async_channel::Sender<BatchEvent>,
) -> Result<()> {
    ensure_not_cancelled(job, batch_cancelled)?;
    send_event(
        sender,
        BatchEvent::JobStatus {
            song_id: job.item.id,
            status: SongQueueStatus::PreparingAudio,
            message: "Preparing audio".to_string(),
        },
    );
    let decoded_audio = if matches!(
        profile.protocol,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleTranscription
    ) {
        None
    } else {
        decode_audio_to_mono_samples(&job.item.source_path, 16_000).ok()
    };
    let audio_activity = decoded_audio
        .as_ref()
        .map(|decoded| analyze_mono_audio_activity(&decoded.samples, decoded.sample_rate_hz));
    let track_duration_milliseconds = decoded_audio
        .as_ref()
        .map(|decoded| decoded.duration_milliseconds())
        .or(job.item.metadata.duration_milliseconds)
        .unwrap_or(0);
    let use_chunked_windows = decoded_audio.is_some()
        && resolve_use_chunked_windows(
            job.item.generation_hints.timestamp_alignment_mode,
            profile.protocol,
            track_duration_milliseconds,
        );
    let windows = if use_chunked_windows {
        let audio_activity = audio_activity
            .as_ref()
            .expect("chunking requires audio activity analysis");
        plan_audio_chunks(
            track_duration_milliseconds,
            &audio_activity.active_regions,
            50_000,
            8_000,
        )
    } else {
        Vec::new()
    };
    let chunked_windows_active = windows.len() > 1;
    let prepared_audio = if chunked_windows_active {
        None
    } else {
        Some(
            prepare_audio_for_upload(&job.item.source_path, profile.protocol, temp_audio_dir)
                .context("failed to prepare audio for upload")?,
        )
    };
    ensure_not_cancelled(job, batch_cancelled)?;
    send_event(
        sender,
        BatchEvent::JobStatus {
            song_id: job.item.id,
            status: SongQueueStatus::WaitingForModel,
            message: "Waiting for model".to_string(),
        },
    );
    let diagnostics = prepared_audio
        .as_ref()
        .map(generation_diagnostics_for_prepared_audio)
        .unwrap_or_else(|| generation_diagnostics_for_chunked_windows(&windows));
    send_event(
        sender,
        BatchEvent::GenerationDiagnosticsUpdated {
            song_id: job.item.id,
            diagnostics: diagnostics.clone(),
        },
    );
    let mut stream_forwarder = StreamEventForwarder::new(job.item.id, sender.clone(), diagnostics);
    let result = {
        let mut event_callback = |event: StreamEvent<'_>| stream_forwarder.push_event(event);
        let event_callback: &mut StreamEventHandler<'_> = &mut event_callback;
        let transcription_result = if chunked_windows_active {
            let decoded_audio = decoded_audio
                .as_ref()
                .expect("chunking requires decoded audio");
            let audio_activity = audio_activity
                .as_ref()
                .expect("chunking requires audio activity analysis");
            transcribe_audio_in_chunks(
                profile,
                api_key,
                ChunkedTranscriptionInput {
                    decoded_audio,
                    windows: &windows,
                    audio_activity,
                },
                TranscriptionContext {
                    generation_hints: Some(&job.item.generation_hints),
                    metadata: Some(&job.item.metadata),
                    ..TranscriptionContext::default()
                },
                Some(job.cancellation.as_ref()),
                Some(event_callback),
            )
        } else {
            let prepared_audio = prepared_audio
                .as_ref()
                .expect("single-pass transcription requires prepared audio");
            transcribe_audio_with_context(
                profile,
                api_key,
                prepared_audio,
                TranscriptionContext {
                    generation_hints: Some(&job.item.generation_hints),
                    metadata: Some(&job.item.metadata),
                    audio_activity: audio_activity.as_ref(),
                    chunk_window: None,
                },
                Some(job.cancellation.as_ref()),
                Some(event_callback),
            )
        };
        transcription_result.map(|lyrics| {
            if job.item.generation_hints.snap_timestamps_to_onsets {
                if let Some(activity) = audio_activity.as_ref() {
                    return snap_timestamps_to_onsets(&lyrics, &activity.onset_milliseconds, 350);
                }
            }
            lyrics
        })
    };
    stream_forwarder.flush();
    let lyrics = result.context("audio model transcription failed")?;
    ensure_not_cancelled(job, batch_cancelled)?;
    send_event(
        sender,
        BatchEvent::TranscriptionFinished {
            song_id: job.item.id,
            lyrics,
        },
    );
    send_event(
        sender,
        BatchEvent::JobStatus {
            song_id: job.item.id,
            status: SongQueueStatus::ReadyForReview,
            message: "Ready for review".to_string(),
        },
    );
    Ok(())
}

fn run_export_batch(
    jobs: VecDeque<SongJob>,
    preferences: ExportPreferences,
    batch_cancelled: Arc<AtomicBool>,
    sender: async_channel::Sender<BatchEvent>,
) {
    let total = jobs.len();
    let mut completed = 0usize;
    let mut failed = 0usize;
    let mut cancelled_count = 0usize;
    for job in jobs {
        let song_id = job.item.id;
        let result = catch_unwind(AssertUnwindSafe(|| {
            process_export_job(&job, &preferences, &batch_cancelled, &sender)
        }));
        match result {
            Ok(Ok(())) => completed += 1,
            Ok(Err(error)) if is_cancellation_error(&error) => {
                cancelled_count += 1;
                send_event(
                    &sender,
                    BatchEvent::JobStatus {
                        song_id,
                        status: SongQueueStatus::Cancelled,
                        message: "Cancelled".to_string(),
                    },
                );
            }
            Ok(Err(error)) => {
                failed += 1;
                send_event(
                    &sender,
                    BatchEvent::JobStatus {
                        song_id,
                        status: SongQueueStatus::Failed(format!("{error:#}")),
                        message: format!("{error:#}"),
                    },
                );
            }
            Err(_) => {
                failed += 1;
                send_event(
                    &sender,
                    BatchEvent::JobStatus {
                        song_id,
                        status: SongQueueStatus::Failed(
                            "worker task panicked; other songs continue".to_string(),
                        ),
                        message: "worker task panicked; other songs continue".to_string(),
                    },
                );
            }
        }
    }
    send_event(
        &sender,
        BatchEvent::BatchFinished {
            cancelled: batch_cancelled.load(Ordering::Relaxed),
            failed_count: failed,
            completed_count: completed,
            cancelled_count,
        },
    );
    let _ = total;
}

fn process_export_job(
    job: &SongJob,
    preferences: &ExportPreferences,
    batch_cancelled: &Arc<AtomicBool>,
    sender: &async_channel::Sender<BatchEvent>,
) -> Result<()> {
    ensure_not_cancelled(job, batch_cancelled)?;
    let lyrics = job
        .item
        .editable_lyrics()
        .context("song has no lyrics available for export")?;
    send_event(
        sender,
        BatchEvent::JobStatus {
            song_id: job.item.id,
            status: SongQueueStatus::Exporting,
            message: "Exporting".to_string(),
        },
    );
    let result = export_song_lyrics(
        &job.item.source_path,
        &job.item.metadata,
        &lyrics,
        preferences,
    )
    .context("lyric export failed")?;
    ensure_not_cancelled(job, batch_cancelled)?;
    send_event(
        sender,
        BatchEvent::ExportFinished {
            song_id: job.item.id,
            result,
        },
    );
    send_event(
        sender,
        BatchEvent::JobStatus {
            song_id: job.item.id,
            status: SongQueueStatus::Exported,
            message: "Exported".to_string(),
        },
    );
    Ok(())
}

fn handle_job_result(
    result: std::thread::Result<Result<()>>,
    song_id: Uuid,
    sender: &async_channel::Sender<BatchEvent>,
    completed: &Arc<std::sync::atomic::AtomicUsize>,
    failed: &Arc<std::sync::atomic::AtomicUsize>,
    cancelled_count: &Arc<std::sync::atomic::AtomicUsize>,
) {
    match result {
        Ok(Ok(())) => {
            completed.fetch_add(1, Ordering::Relaxed);
        }
        Ok(Err(error)) if is_cancellation_error(&error) => {
            cancelled_count.fetch_add(1, Ordering::Relaxed);
            send_event(
                sender,
                BatchEvent::JobStatus {
                    song_id,
                    status: SongQueueStatus::Cancelled,
                    message: "Cancelled".to_string(),
                },
            );
        }
        Ok(Err(error)) => {
            failed.fetch_add(1, Ordering::Relaxed);
            send_event(
                sender,
                BatchEvent::JobStatus {
                    song_id,
                    status: SongQueueStatus::Failed(format!("{error:#}")),
                    message: format!("{error:#}"),
                },
            );
        }
        Err(_) => {
            failed.fetch_add(1, Ordering::Relaxed);
            send_event(
                sender,
                BatchEvent::JobStatus {
                    song_id,
                    status: SongQueueStatus::Failed(
                        "worker task panicked; other songs continue".to_string(),
                    ),
                    message: "worker task panicked; other songs continue".to_string(),
                },
            );
        }
    }
}

fn generation_diagnostics_for_chunked_windows(
    windows: &[lyrics_audio::audio_chunking::AudioChunkWindow],
) -> GenerationDiagnostics {
    GenerationDiagnostics {
        prepared_format: "wav chunks".to_string(),
        prepared_size_bytes: windows
            .iter()
            .map(|window| {
                let samples = window
                    .end_milliseconds
                    .saturating_sub(window.start_milliseconds)
                    .saturating_mul(16);
                samples as usize * 2 + 44
            })
            .sum(),
        prepared_sample_rate_hz: Some(16_000),
        passed_through_original: false,
        finish_reason: None,
        completed_chunks: Some(0),
        total_chunks: Some(windows.len()),
    }
}

fn generation_diagnostics_for_prepared_audio(
    prepared_audio: &PreparedAudio,
) -> GenerationDiagnostics {
    GenerationDiagnostics {
        prepared_format: prepared_audio.file_extension.clone(),
        prepared_size_bytes: prepared_audio.bytes.len(),
        prepared_sample_rate_hz: prepared_audio.sample_rate_hz,
        passed_through_original: prepared_audio.passed_through_original,
        finish_reason: None,
        completed_chunks: None,
        total_chunks: None,
    }
}

struct StreamEventForwarder {
    song_id: Uuid,
    sender: async_channel::Sender<BatchEvent>,
    buffered_transcript_clip_index: Option<usize>,
    buffered_transcript_kind: Option<GenerationTranscriptBlockKind>,
    buffered_transcript_reasoning_summary: bool,
    buffered_transcript_text: String,
    buffered_partial_lyrics: String,
    diagnostics: GenerationDiagnostics,
    last_transcript_flush: Instant,
    last_partial_lyrics_flush: Instant,
    thinking_status_sent: bool,
    streaming_status_sent: bool,
    active_chunk_progress: Option<(usize, usize)>,
}

impl StreamEventForwarder {
    fn new(
        song_id: Uuid,
        sender: async_channel::Sender<BatchEvent>,
        diagnostics: GenerationDiagnostics,
    ) -> Self {
        Self {
            song_id,
            sender,
            buffered_transcript_clip_index: None,
            buffered_transcript_kind: None,
            buffered_transcript_reasoning_summary: false,
            buffered_transcript_text: String::new(),
            buffered_partial_lyrics: String::new(),
            diagnostics,
            last_transcript_flush: Instant::now(),
            last_partial_lyrics_flush: Instant::now(),
            thinking_status_sent: false,
            streaming_status_sent: false,
            active_chunk_progress: None,
        }
    }

    fn push_event(&mut self, event: StreamEvent<'_>) {
        match event {
            StreamEvent::TranscriptChunk {
                clip_index,
                kind,
                reasoning_summary,
                text,
            } => self.push_transcript_chunk(clip_index, kind, reasoning_summary, text),
            StreamEvent::PartialLyricsDelta(chunk) => self.push_partial_lyrics_delta(chunk),
            StreamEvent::PartialLyricsSnapshot(text) => self.record_partial_lyrics_snapshot(text),
            StreamEvent::FinishReason(reason) => self.record_finish_reason(reason),
            StreamEvent::ChunkProgress {
                completed_chunks,
                total_chunks,
            } => self.record_chunk_progress(completed_chunks, total_chunks),
        }
    }

    fn push_transcript_chunk(
        &mut self,
        clip_index: Option<usize>,
        kind: GenerationTranscriptBlockKind,
        reasoning_summary: bool,
        chunk: &str,
    ) {
        if chunk.is_empty() {
            return;
        }
        let identity_changed = self.buffered_transcript_kind.is_some()
            && (self.buffered_transcript_clip_index != clip_index
                || self.buffered_transcript_kind != Some(kind)
                || self.buffered_transcript_reasoning_summary != reasoning_summary);
        if identity_changed {
            self.flush_transcript();
        }
        if self.buffered_transcript_kind.is_none() {
            self.buffered_transcript_clip_index = clip_index;
            self.buffered_transcript_kind = Some(kind);
            self.buffered_transcript_reasoning_summary = reasoning_summary;
        }
        match kind {
            GenerationTranscriptBlockKind::ProviderReasoning => {
                if !self.thinking_status_sent && !self.streaming_status_sent {
                    self.thinking_status_sent = true;
                    send_event(
                        &self.sender,
                        BatchEvent::JobStatus {
                            song_id: self.song_id,
                            status: SongQueueStatus::Thinking,
                            message: self.status_message("Thinking"),
                        },
                    );
                }
            }
            GenerationTranscriptBlockKind::ProviderAnswer
            | GenerationTranscriptBlockKind::FormattedTranscriptionFallback => {
                if !self.streaming_status_sent {
                    self.streaming_status_sent = true;
                    send_event(
                        &self.sender,
                        BatchEvent::JobStatus {
                            song_id: self.song_id,
                            status: SongQueueStatus::StreamingLyrics,
                            message: self.status_message("Streaming lyrics"),
                        },
                    );
                }
            }
        }
        self.buffered_transcript_text.push_str(chunk);
        if self.buffered_transcript_text.len() >= 256
            || self.buffered_transcript_text.contains('\n')
            || self.last_transcript_flush.elapsed() >= Duration::from_millis(40)
        {
            self.flush_transcript();
        }
    }

    fn push_partial_lyrics_delta(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.buffered_partial_lyrics.push_str(chunk);
        if self.buffered_partial_lyrics.len() >= 256
            || self.buffered_partial_lyrics.contains('\n')
            || self.last_partial_lyrics_flush.elapsed() >= Duration::from_millis(40)
        {
            self.flush_partial_lyrics();
        }
    }

    fn record_partial_lyrics_snapshot(&mut self, text: &str) {
        self.flush_partial_lyrics();
        send_event(
            &self.sender,
            BatchEvent::PartialLyricsSnapshot {
                song_id: self.song_id,
                text: text.to_string(),
            },
        );
    }

    fn record_chunk_progress(&mut self, completed_chunks: usize, total_chunks: usize) {
        self.flush();
        self.diagnostics.completed_chunks = Some(completed_chunks);
        self.diagnostics.total_chunks = Some(total_chunks);
        self.active_chunk_progress =
            (completed_chunks < total_chunks).then_some((completed_chunks + 1, total_chunks));
        send_event(
            &self.sender,
            BatchEvent::GenerationDiagnosticsUpdated {
                song_id: self.song_id,
                diagnostics: self.diagnostics.clone(),
            },
        );
        if let Some((current_chunk, total_chunks)) = self.active_chunk_progress {
            send_event(
                &self.sender,
                BatchEvent::JobStatus {
                    song_id: self.song_id,
                    status: SongQueueStatus::WaitingForModel,
                    message: format!("Chunk {current_chunk}/{total_chunks} · Waiting"),
                },
            );
        }
        self.thinking_status_sent = false;
        self.streaming_status_sent = false;
    }

    fn status_message(&self, phase: &str) -> String {
        self.active_chunk_progress
            .map(|(current_chunk, total_chunks)| {
                format!("Chunk {current_chunk}/{total_chunks} · {phase}")
            })
            .unwrap_or_else(|| phase.to_string())
    }

    fn record_finish_reason(&mut self, reason: &str) {
        if reason.trim().is_empty() {
            return;
        }
        self.flush();
        self.diagnostics.finish_reason = Some(reason.to_string());
        send_event(
            &self.sender,
            BatchEvent::GenerationDiagnosticsUpdated {
                song_id: self.song_id,
                diagnostics: self.diagnostics.clone(),
            },
        );
    }

    fn flush(&mut self) {
        self.flush_transcript();
        self.flush_partial_lyrics();
    }

    fn flush_transcript(&mut self) {
        if self.buffered_transcript_text.is_empty() {
            return;
        }
        let Some(kind) = self.buffered_transcript_kind.take() else {
            self.buffered_transcript_text.clear();
            return;
        };
        let chunk = std::mem::take(&mut self.buffered_transcript_text);
        let clip_index = self.buffered_transcript_clip_index;
        let reasoning_summary = self.buffered_transcript_reasoning_summary;
        self.buffered_transcript_clip_index = None;
        self.buffered_transcript_reasoning_summary = false;
        self.last_transcript_flush = Instant::now();
        send_event(
            &self.sender,
            BatchEvent::GenerationTranscriptChunk {
                song_id: self.song_id,
                clip_index,
                kind,
                reasoning_summary,
                chunk,
            },
        );
    }

    fn flush_partial_lyrics(&mut self) {
        if self.buffered_partial_lyrics.is_empty() {
            return;
        }
        let chunk = std::mem::take(&mut self.buffered_partial_lyrics);
        self.last_partial_lyrics_flush = Instant::now();
        send_event(
            &self.sender,
            BatchEvent::PartialLyricsDelta {
                song_id: self.song_id,
                chunk,
            },
        );
    }
}

fn ensure_not_cancelled(job: &SongJob, batch_cancelled: &Arc<AtomicBool>) -> Result<()> {
    if job.cancellation.load(Ordering::Relaxed) || batch_cancelled.load(Ordering::Relaxed) {
        return Err(BatchCancelled.into());
    }
    Ok(())
}

fn is_cancellation_error(error: &anyhow::Error) -> bool {
    error.downcast_ref::<BatchCancelled>().is_some()
        || error
            .downcast_ref::<crate::http::OperationCancelled>()
            .is_some()
}

fn send_event(sender: &async_channel::Sender<BatchEvent>, event: BatchEvent) {
    let _ = sender.send_blocking(event);
}
