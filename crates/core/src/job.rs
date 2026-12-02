use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum PipelineStage {
    Decode,
    AnalyzeMusic,
    PlanVocalScore,
    GenerateLyrics,
    ValidateLyrics,
    RenderSinging,
    Mix,
    Export,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum JobStatus {
    Queued,
    Running { stage: PipelineStage, progress: f32 },
    Completed,
    Failed { message: String },
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PipelineJob {
    pub id: Uuid,
    pub project_id: Uuid,
    pub status: JobStatus,
    pub created_at: chrono::DateTime<chrono::Utc>,
}
