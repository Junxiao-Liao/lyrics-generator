use anyhow::{Context, Result};
use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

#[derive(Debug)]
pub enum PlaybackCommand {
    Load(PathBuf),
    Play,
    Pause,
    Seek(u64),
    SetVolume(f32),
    Stop,
    Shutdown,
}

#[derive(Clone, Debug)]
pub enum PlaybackEvent {
    Loaded { duration_milliseconds: u64 },
    Position { milliseconds: u64 },
    Ended,
    Error(String),
}

pub struct AudioPlaybackHandle {
    pub commands: mpsc::SyncSender<PlaybackCommand>,
    pub events: async_channel::Receiver<PlaybackEvent>,
    pub position_milliseconds: Arc<AtomicU64>,
    pub duration_milliseconds: Arc<AtomicU64>,
    pub is_playing: Arc<AtomicBool>,
}

impl AudioPlaybackHandle {
    pub fn spawn() -> Self {
        let (command_sender, command_receiver) = mpsc::sync_channel::<PlaybackCommand>(64);
        let (event_sender, event_receiver) = async_channel::bounded(32);
        let position_milliseconds = Arc::new(AtomicU64::new(0));
        let duration_milliseconds = Arc::new(AtomicU64::new(0));
        let is_playing = Arc::new(AtomicBool::new(false));
        std::thread::spawn({
            let position_milliseconds = position_milliseconds.clone();
            let duration_milliseconds = duration_milliseconds.clone();
            let is_playing = is_playing.clone();
            move || {
                playback_worker(
                    command_receiver,
                    event_sender,
                    position_milliseconds,
                    duration_milliseconds,
                    is_playing,
                );
            }
        });
        Self {
            commands: command_sender,
            events: event_receiver,
            position_milliseconds,
            duration_milliseconds,
            is_playing,
        }
    }

    pub fn load(&self, path: PathBuf) {
        let _ = self.commands.try_send(PlaybackCommand::Load(path));
    }

    pub fn play(&self) {
        let _ = self.commands.try_send(PlaybackCommand::Play);
    }

    pub fn pause(&self) {
        let _ = self.commands.try_send(PlaybackCommand::Pause);
    }

    pub fn seek(&self, milliseconds: u64) {
        let _ = self.commands.try_send(PlaybackCommand::Seek(milliseconds));
    }

    pub fn set_volume(&self, volume: f32) {
        let _ = self.commands.try_send(PlaybackCommand::SetVolume(volume));
    }

    pub fn stop(&self) {
        let _ = self.commands.try_send(PlaybackCommand::Stop);
    }
}

impl Drop for AudioPlaybackHandle {
    fn drop(&mut self) {
        let _ = self.commands.try_send(PlaybackCommand::Shutdown);
    }
}

struct PlaybackOutput {
    _stream: OutputStream,
    handle: OutputStreamHandle,
}

fn playback_worker(
    commands: mpsc::Receiver<PlaybackCommand>,
    events: async_channel::Sender<PlaybackEvent>,
    position_milliseconds: Arc<AtomicU64>,
    duration_milliseconds: Arc<AtomicU64>,
    is_playing: Arc<AtomicBool>,
) {
    let mut output: Option<PlaybackOutput> = None;
    let mut sink: Option<Sink> = None;
    let mut current_path: Option<PathBuf> = None;
    let mut had_sound = false;
    let mut volume = 1.0_f32;
    let mut last_position_event = u64::MAX;
    loop {
        let playback_needs_position_updates = sink.as_ref().is_some_and(|active_sink| {
            !active_sink.is_paused() && (!active_sink.empty() || had_sound)
        });
        let command = if playback_needs_position_updates {
            commands.recv_timeout(Duration::from_millis(30)).ok()
        } else {
            match commands.recv() {
                Ok(command) => Some(command),
                Err(mpsc::RecvError) => break,
            }
        };
        match command {
            Some(PlaybackCommand::Load(path)) => {
                current_path = Some(path.clone());
                match load_audio(&mut output, &path) {
                    Ok((new_sink, duration)) => {
                        new_sink.set_volume(volume);
                        if let Some(old_sink) = sink.replace(new_sink) {
                            old_sink.stop();
                        }
                        had_sound = true;
                        position_milliseconds.store(0, Ordering::Relaxed);
                        duration_milliseconds.store(duration, Ordering::Relaxed);
                        is_playing.store(false, Ordering::Relaxed);
                        let _ = events.send_blocking(PlaybackEvent::Loaded {
                            duration_milliseconds: duration,
                        });
                    }
                    Err(error) => {
                        let _ = events.send_blocking(PlaybackEvent::Error(error.to_string()));
                    }
                }
            }
            Some(PlaybackCommand::Play) => {
                let needs_reload = sink.as_ref().map(Sink::empty).unwrap_or(true);
                if needs_reload {
                    if let Some(path) = current_path.clone() {
                        match load_audio(&mut output, &path) {
                            Ok((new_sink, duration)) => {
                                new_sink.set_volume(volume);
                                if let Some(old_sink) = sink.replace(new_sink) {
                                    old_sink.stop();
                                }
                                had_sound = true;
                                position_milliseconds.store(0, Ordering::Relaxed);
                                duration_milliseconds.store(duration, Ordering::Relaxed);
                            }
                            Err(error) => {
                                let _ =
                                    events.send_blocking(PlaybackEvent::Error(error.to_string()));
                                continue;
                            }
                        }
                    }
                }
                if let Some(sink) = &sink {
                    sink.play();
                    is_playing.store(true, Ordering::Relaxed);
                }
            }
            Some(PlaybackCommand::Pause) => {
                if let Some(sink) = &sink {
                    sink.pause();
                    is_playing.store(false, Ordering::Relaxed);
                }
            }
            Some(PlaybackCommand::Seek(milliseconds)) => {
                if let Some(sink) = &sink {
                    if sink.try_seek(Duration::from_millis(milliseconds)).is_ok() {
                        position_milliseconds.store(milliseconds, Ordering::Relaxed);
                    }
                }
            }
            Some(PlaybackCommand::SetVolume(new_volume)) => {
                volume = new_volume.clamp(0.0, 1.5);
                if let Some(sink) = &sink {
                    sink.set_volume(volume);
                }
            }
            Some(PlaybackCommand::Stop) => {
                if let Some(sink) = &sink {
                    sink.stop();
                }
                sink = None;
                had_sound = false;
                position_milliseconds.store(0, Ordering::Relaxed);
                is_playing.store(false, Ordering::Relaxed);
            }
            Some(PlaybackCommand::Shutdown) => break,
            None => {}
        }
        if let Some(active_sink) = &sink {
            let position = active_sink.get_pos().as_millis() as u64;
            position_milliseconds.store(position, Ordering::Relaxed);
            if last_position_event == u64::MAX || position.abs_diff(last_position_event) >= 100 {
                last_position_event = position;
                let _ = events.try_send(PlaybackEvent::Position {
                    milliseconds: position,
                });
            }
            is_playing.store(
                !active_sink.is_paused() && !active_sink.empty(),
                Ordering::Relaxed,
            );
            if had_sound && active_sink.empty() {
                had_sound = false;
                is_playing.store(false, Ordering::Relaxed);
                let _ = events.send_blocking(PlaybackEvent::Ended);
            }
        }
    }
}

fn load_audio(output: &mut Option<PlaybackOutput>, path: &PathBuf) -> Result<(Sink, u64)> {
    if output.is_none() {
        let (stream, handle) =
            OutputStream::try_default().context("no audio output device available")?;
        output.replace(PlaybackOutput {
            _stream: stream,
            handle,
        });
    }
    let output = output.as_ref().context("audio output is unavailable")?;
    let file = std::fs::File::open(path)
        .with_context(|| format!("failed to open audio file {}", path.display()))?;
    let decoder = Decoder::new(std::io::BufReader::new(file))
        .with_context(|| format!("failed to decode audio file {}", path.display()))?;
    let sink = Sink::try_new(&output.handle).context("failed to create audio playback sink")?;
    sink.append(decoder);
    sink.pause();
    let duration = crate::audio_inspection::inspect_audio(path)
        .ok()
        .and_then(|inspection| inspection.metadata.duration_milliseconds)
        .unwrap_or(0);
    Ok((sink, duration))
}
