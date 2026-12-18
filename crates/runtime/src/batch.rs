use crate::api_keys::ResolvedApiKey;
use crate::audio_api::{transcribe_audio, StreamChunkHandler};
use anyhow::{Context, Result};
use lyrics_audio::audio_preparation::prepare_audio_for_upload;
use lyrics_audio::lyric_embedding::{export_song_lyrics, LyricExportResult};
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::song_queue::{ExportPreferences, SongQueueItem, SongQueueStatus};
use lyrics_core::synced_lyrics::SyncedLyrics;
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
    TranscriptionStreamChunk {
        song_id: Uuid,
        chunk: String,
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
    let prepared_audio =
        prepare_audio_for_upload(&job.item.source_path, profile.protocol, temp_audio_dir)
            .context("failed to prepare audio for upload")?;
    ensure_not_cancelled(job, batch_cancelled)?;
    send_event(
        sender,
        BatchEvent::JobStatus {
            song_id: job.item.id,
            status: SongQueueStatus::WaitingForModel,
            message: "Waiting for model".to_string(),
        },
    );
    let mut stream_forwarder = StreamChunkForwarder::new(job.item.id, sender.clone());
    let lyrics = {
        let mut chunk_callback = |chunk: &str| stream_forwarder.push_chunk(chunk);
        let chunk_callback: &mut StreamChunkHandler<'_> = &mut chunk_callback;
        let result = transcribe_audio(
            profile,
            api_key,
            &prepared_audio,
            Some(job.cancellation.as_ref()),
            Some(chunk_callback),
        );
        stream_forwarder.flush();
        result.context("audio model transcription failed")?
    };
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

struct StreamChunkForwarder {
    song_id: Uuid,
    sender: async_channel::Sender<BatchEvent>,
    buffered_chunk: String,
    last_flush: Instant,
    streaming_status_sent: bool,
}

impl StreamChunkForwarder {
    fn new(song_id: Uuid, sender: async_channel::Sender<BatchEvent>) -> Self {
        Self {
            song_id,
            sender,
            buffered_chunk: String::new(),
            last_flush: Instant::now(),
            streaming_status_sent: false,
        }
    }

    fn push_chunk(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        if !self.streaming_status_sent {
            self.streaming_status_sent = true;
            send_event(
                &self.sender,
                BatchEvent::JobStatus {
                    song_id: self.song_id,
                    status: SongQueueStatus::StreamingLyrics,
                    message: "Streaming lyrics".to_string(),
                },
            );
        }
        self.buffered_chunk.push_str(chunk);
        if self.buffered_chunk.len() >= 256
            || self.buffered_chunk.contains('\n')
            || self.last_flush.elapsed() >= Duration::from_millis(40)
        {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.buffered_chunk.is_empty() {
            return;
        }
        let chunk = std::mem::take(&mut self.buffered_chunk);
        self.last_flush = Instant::now();
        send_event(
            &self.sender,
            BatchEvent::TranscriptionStreamChunk {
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
