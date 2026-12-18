use crate::api_keys::ResolvedApiKey;
use crate::audio_api::transcribe_audio;
use anyhow::{Context, Result};
use lyrics_audio::audio_preparation::prepare_audio_for_upload;
use lyrics_audio::lyric_embedding::{embed_synced_lyrics, LyricEmbeddingResult};
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::song_queue::{EmbeddingPreferences, SongQueueItem, SongQueueStatus};
use lyrics_core::synced_lyrics::SyncedLyrics;
use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub enum BatchEvent {
    JobStatus {
        song_id: Uuid,
        status: SongQueueStatus,
        message: String,
        progress_percent: Option<u8>,
    },
    TranscriptionFinished {
        song_id: Uuid,
        lyrics: SyncedLyrics,
    },
    EmbeddingFinished {
        song_id: Uuid,
        result: LyricEmbeddingResult,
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

struct GenerationJob {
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
                GenerationJob { item, cancellation }
            })
            .collect::<VecDeque<_>>();
        let state_handle = self.state.clone();
        drop(state);
        std::thread::spawn(move || {
            run_generation_batch(
                jobs,
                profile,
                api_key,
                concurrency.clamp(1, 4),
                temp_audio_dir,
                batch_cancelled,
                sender,
            );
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
    jobs: VecDeque<GenerationJob>,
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
                match result {
                    Ok(Ok(())) => {
                        completed.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(Err(error)) if is_cancellation_error(&error) => {
                        cancelled_count.fetch_add(1, Ordering::Relaxed);
                        send_event(
                            &sender,
                            BatchEvent::JobStatus {
                                song_id,
                                status: SongQueueStatus::Cancelled,
                                message: "Cancelled".to_string(),
                                progress_percent: None,
                            },
                        );
                    }
                    Ok(Err(error)) => {
                        failed.fetch_add(1, Ordering::Relaxed);
                        send_event(
                            &sender,
                            BatchEvent::JobStatus {
                                song_id,
                                status: SongQueueStatus::Failed(format!("{error:#}")),
                                message: format!("{error:#}"),
                                progress_percent: None,
                            },
                        );
                    }
                    Err(_) => {
                        failed.fetch_add(1, Ordering::Relaxed);
                        send_event(
                            &sender,
                            BatchEvent::JobStatus {
                                song_id,
                                status: SongQueueStatus::Failed(
                                    "worker task panicked; other songs continue".to_string(),
                                ),
                                message: "worker task panicked; other songs continue".to_string(),
                                progress_percent: None,
                            },
                        );
                    }
                }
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
    job: &GenerationJob,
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
            progress_percent: Some(10),
        },
    );
    let prepared_audio =
        prepare_audio_for_upload(&job.item.source_path, profile.protocol, temp_audio_dir)
            .context("failed to prepare audio for upload")?;
    ensure_not_cancelled(job, batch_cancelled)?;
    send_event(
        sender,
        BatchEvent::JobStatus {
            song_id: job.item.id,
            status: SongQueueStatus::GeneratingLyrics,
            message: "Generating lyrics".to_string(),
            progress_percent: Some(35),
        },
    );
    let lyrics = transcribe_audio(
        profile,
        api_key,
        &prepared_audio,
        Some(job.cancellation.as_ref()),
    )
    .context("audio model transcription failed")?;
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
            progress_percent: Some(100),
        },
    );
    Ok(())
}

pub fn embed_finished_lyrics(
    song_path: &std::path::Path,
    metadata: &lyrics_core::song_metadata::SongMetadata,
    lyrics: &SyncedLyrics,
    preferences: &EmbeddingPreferences,
) -> Result<LyricEmbeddingResult> {
    embed_synced_lyrics(song_path, metadata, lyrics, preferences)
}

fn ensure_not_cancelled(job: &GenerationJob, batch_cancelled: &Arc<AtomicBool>) -> Result<()> {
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
