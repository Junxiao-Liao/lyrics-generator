use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioMetadata {
    pub duration_seconds: f64,
    pub sample_rate: u32,
    pub channels: u16,
    pub peak_amplitude: f32,
    pub integrated_loudness_lufs: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Beat {
    pub time_seconds: f64,
    pub bar_index: u32,
    pub beat_index: u32,
    pub is_downbeat: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BeatGrid {
    pub tempo_bpm: f64,
    pub meter_numerator: u8,
    pub meter_denominator: u8,
    pub beats: Vec<Beat>,
    pub confidence: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum SectionKind {
    Intro,
    Verse,
    PreChorus,
    Chorus,
    Bridge,
    Instrumental,
    Outro,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Section {
    pub kind: SectionKind,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub repetition_group: Option<u32>,
    pub average_energy: f32,
}

impl Section {
    pub fn duration_seconds(&self) -> f64 {
        (self.end_seconds - self.start_seconds).max(0.0)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct KeyEstimate {
    pub tonic_midi_class: u8,
    pub mode: MusicalMode,
    pub confidence: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum MusicalMode {
    Major,
    Minor,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChordEvent {
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub root_midi_class: u8,
    pub quality: ChordQuality,
    pub confidence: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ChordQuality {
    Major,
    Minor,
    Diminished,
    Augmented,
    DominantSeventh,
    MajorSeventh,
    MinorSeventh,
    Unknown,
}

impl ChordQuality {
    pub fn intervals(&self) -> &'static [u8] {
        match self {
            Self::Major => &[0, 4, 7],
            Self::Minor => &[0, 3, 7],
            Self::Diminished => &[0, 3, 6],
            Self::Augmented => &[0, 4, 8],
            Self::DominantSeventh => &[0, 4, 7, 10],
            Self::MajorSeventh => &[0, 4, 7, 11],
            Self::MinorSeventh => &[0, 3, 7, 10],
            Self::Unknown => &[0, 4, 7],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EnergyPoint {
    pub time_seconds: f64,
    pub energy: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MelodyNote {
    pub start_seconds: f64,
    pub duration_seconds: f64,
    pub midi_pitch: u8,
    pub confidence: f32,
}

impl MelodyNote {
    pub fn end_seconds(&self) -> f64 {
        self.start_seconds + self.duration_seconds
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GuideMelody {
    pub notes: Vec<MelodyNote>,
    pub extraction_confidence: f32,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MusicalAnalysis {
    pub audio: AudioMetadata,
    pub beat_grid: BeatGrid,
    pub sections: Vec<Section>,
    pub key: KeyEstimate,
    pub chords: Vec<ChordEvent>,
    pub energy_curve: Vec<EnergyPoint>,
    pub onset_density_per_second: f32,
    pub guide_melody: Option<GuideMelody>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum VocalScoreOrigin {
    Extracted,
    ModelCompleted,
    FallbackPlanned,
    UserEdited,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct VocalScore {
    pub origin: VocalScoreOrigin,
    pub notes: Vec<MelodyNote>,
    pub range_low_midi: u8,
    pub range_high_midi: u8,
}

impl VocalScore {
    pub fn clamp_range(mut self, low: u8, high: u8) -> Self {
        for note in &mut self.notes {
            while note.midi_pitch < low {
                note.midi_pitch = note.midi_pitch.saturating_add(12);
            }
            while note.midi_pitch > high {
                note.midi_pitch = note.midi_pitch.saturating_sub(12);
            }
        }
        self.range_low_midi = low;
        self.range_high_midi = high;
        self
    }
}
