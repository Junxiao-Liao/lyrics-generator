use crate::orchestrator::{run_offline_pipeline_with_reporter, PipelineOutput};
use lyrics_core::job::PipelineStage;
use lyrics_core::pipeline::GenerationPreferences;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::thread::JoinHandle;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum JobEvent {
    Started,
    Stage(PipelineStage),
    Progress(f32),
    Completed(PipelineOutput),
    Failed(String),
}

pub struct PipelineJobHandle {
    pub id: Uuid,
    pub events: Receiver<JobEvent>,
    pub join: Option<JoinHandle<()>>,
}

pub fn start_pipeline_job(
    input_audio_path: PathBuf,
    output_directory: PathBuf,
    preferences: GenerationPreferences,
) -> PipelineJobHandle {
    let (sender, events) = std::sync::mpsc::channel();
    let id = Uuid::new_v4();
    let join = std::thread::spawn(move || {
        run_pipeline_with_events(input_audio_path, output_directory, preferences, sender);
    });
    PipelineJobHandle {
        id,
        events,
        join: Some(join),
    }
}

fn run_pipeline_with_events(
    input_audio_path: PathBuf,
    output_directory: PathBuf,
    preferences: GenerationPreferences,
    sender: Sender<JobEvent>,
) {
    let _ = sender.send(JobEvent::Started);
    let event_sender = sender.clone();
    let result = run_offline_pipeline_with_reporter(
        &input_audio_path,
        &output_directory,
        &preferences,
        move |stage, progress| {
            let _ = event_sender.send(JobEvent::Stage(stage));
            let _ = event_sender.send(JobEvent::Progress(progress));
        },
    );
    match result {
        Ok(output) => {
            let _ = sender.send(JobEvent::Completed(output));
        }
        Err(error) => {
            let _ = sender.send(JobEvent::Failed(error.to_string()));
        }
    }
}
