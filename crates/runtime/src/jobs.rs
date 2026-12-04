use crate::orchestrator::{
    rerender_singing_with_reporter, run_offline_pipeline_with_reporter_and_options,
    PipelineOutput, RuntimeExecutionOptions,
};
use lyrics_core::job::PipelineStage;
use lyrics_core::pipeline::{GeneratedSong, GenerationPreferences};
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
    start_pipeline_job_with_options(
        input_audio_path,
        output_directory,
        preferences,
        RuntimeExecutionOptions::default(),
    )
}

pub fn start_pipeline_job_with_options(
    input_audio_path: PathBuf,
    output_directory: PathBuf,
    preferences: GenerationPreferences,
    options: RuntimeExecutionOptions,
) -> PipelineJobHandle {
    start_job(move |sender| {
        let event_sender = sender.clone();
        let result = run_offline_pipeline_with_reporter_and_options(
            &input_audio_path,
            &output_directory,
            &preferences,
            &options,
            move |stage, progress| report_progress(&event_sender, stage, progress),
        );
        finish_job(sender, result);
    })
}

pub fn start_rerender_job(
    input_audio_path: PathBuf,
    output_directory: PathBuf,
    generated: GeneratedSong,
) -> PipelineJobHandle {
    start_job(move |sender| {
        let event_sender = sender.clone();
        let result = rerender_singing_with_reporter(
            &input_audio_path,
            &output_directory,
            generated,
            move |stage, progress| report_progress(&event_sender, stage, progress),
        );
        finish_job(sender, result);
    })
}

fn start_job(run: impl FnOnce(Sender<JobEvent>) + Send + 'static) -> PipelineJobHandle {
    let (sender, events) = std::sync::mpsc::channel();
    let id = Uuid::new_v4();
    let join = std::thread::spawn(move || {
        let _ = sender.send(JobEvent::Started);
        run(sender);
    });
    PipelineJobHandle {
        id,
        events,
        join: Some(join),
    }
}

fn report_progress(sender: &Sender<JobEvent>, stage: PipelineStage, progress: f32) {
    let _ = sender.send(JobEvent::Stage(stage));
    let _ = sender.send(JobEvent::Progress(progress));
}

fn finish_job(sender: Sender<JobEvent>, result: anyhow::Result<PipelineOutput>) {
    match result {
        Ok(output) => {
            let _ = sender.send(JobEvent::Completed(output));
        }
        Err(error) => {
            let _ = sender.send(JobEvent::Failed(error.to_string()));
        }
    }
}
