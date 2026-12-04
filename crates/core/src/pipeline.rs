use crate::lyrics::{
    phoneme_for_syllable, split_syllables, syllable_count, validate_alignment, AlignedLyrics,
    AlignedSyllable, LyricLanguage, LyricLine, LyricLineDraft, SyllableSlot, ValidationIssue,
};
use crate::model::CloudApiModelConfig;
use crate::music::{
    ChordEvent, MelodyNote, MusicalAnalysis, MusicalMode, Section, SectionKind, VocalScore,
    VocalScoreOrigin,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum RhythmDensity {
    Sparse,
    Balanced,
    Dense,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GenerationPreferences {
    pub language: LyricLanguage,
    pub theme: String,
    pub density: RhythmDensity,
    pub vocal_range_low_midi: u8,
    pub vocal_range_high_midi: u8,
    pub seed: u64,
    #[serde(default)]
    pub lyric_model_path: Option<PathBuf>,
    #[serde(default)]
    pub cloud_lyric_model: Option<CloudApiModelConfig>,
}

impl Default for GenerationPreferences {
    fn default() -> Self {
        Self {
            language: LyricLanguage::English,
            theme: "night light".to_string(),
            density: RhythmDensity::Balanced,
            vocal_range_low_midi: 55,
            vocal_range_high_midi: 76,
            seed: 7,
            lyric_model_path: None,
            cloud_lyric_model: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SingingNoteMetadata {
    pub lyric: String,
    pub phoneme: String,
    pub start_seconds: f64,
    pub duration_seconds: f64,
    pub midi_pitch: u8,
    pub note_type: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GeneratedSong {
    #[serde(default)]
    pub sections: Vec<Section>,
    pub vocal_score: VocalScore,
    pub lyrics: AlignedLyrics,
    pub singing_metadata: Vec<SingingNoteMetadata>,
    pub validation_issues: Vec<ValidationIssue>,
}

pub fn generate_song_package(
    analysis: &MusicalAnalysis,
    preferences: &GenerationPreferences,
) -> GeneratedSong {
    let drafts = build_line_drafts(analysis, preferences);
    let vocal_score = plan_vocal_score(analysis, &drafts, preferences);
    let lyrics = generate_aligned_lyrics(&drafts, &vocal_score, analysis, preferences);
    let singing_metadata = singing_metadata(&lyrics);
    let validation_issues = validate_alignment(&lyrics);
    GeneratedSong {
        sections: analysis.sections.clone(),
        vocal_score,
        lyrics,
        singing_metadata,
        validation_issues,
    }
}

pub fn build_line_drafts(
    analysis: &MusicalAnalysis,
    preferences: &GenerationPreferences,
) -> Vec<LyricLineDraft> {
    analysis
        .sections
        .iter()
        .enumerate()
        .filter(|(_, section)| is_vocal_section(section))
        .flat_map(|(section_index, section)| {
            let line_count = if section.duration_seconds() >= 12.0 { 4 } else { 2 };
            let line_duration = section.duration_seconds() / line_count as f64;
            (0..line_count)
                .map(|line_index| {
                    let start = section.start_seconds + line_index as f64 * line_duration;
                    let end = if line_index + 1 == line_count {
                        section.end_seconds
                    } else {
                        start + line_duration
                    };
                    LyricLineDraft {
                        section_index,
                        line_index,
                        slots: rhythm_slots(analysis, preferences, start, end),
                        repetition_group: section.repetition_group,
                    }
                })
                .collect::<Vec<_>>()
        })
        .filter(|draft| !draft.slots.is_empty())
        .collect()
}

fn is_vocal_section(section: &Section) -> bool {
    matches!(
        section.kind,
        SectionKind::Verse
            | SectionKind::PreChorus
            | SectionKind::Chorus
            | SectionKind::Bridge
            | SectionKind::Outro
            | SectionKind::Unknown
    )
}

fn rhythm_slots(
    analysis: &MusicalAnalysis,
    preferences: &GenerationPreferences,
    start: f64,
    end: f64,
) -> Vec<SyllableSlot> {
    let seconds_per_beat = 60.0 / analysis.beat_grid.tempo_bpm.max(40.0);
    let interval = seconds_per_beat
        * match preferences.density {
            RhythmDensity::Sparse => 1.0,
            RhythmDensity::Balanced => 0.5,
            RhythmDensity::Dense => 0.34,
        };
    let usable_start = first_beat_after(analysis, start).unwrap_or(start + 0.05);
    let usable_end = end - seconds_per_beat * 0.35;
    if usable_end <= usable_start {
        return Vec::new();
    }
    let mut slots = Vec::new();
    let mut time = usable_start;
    while time < usable_end {
        let next_time = (time + interval).min(usable_end);
        let duration = ((next_time - time) * 0.82).max(0.12);
        slots.push(SyllableSlot {
            start_seconds: time,
            duration_seconds: duration,
            midi_pitch: 60,
            strong_beat: is_strong_beat(analysis, time),
        });
        time += interval;
    }
    if slots.len() > 18 {
        slots.into_iter().step_by(2).collect()
    } else {
        slots
    }
}

fn first_beat_after(analysis: &MusicalAnalysis, time: f64) -> Option<f64> {
    analysis
        .beat_grid
        .beats
        .iter()
        .map(|beat| beat.time_seconds)
        .find(|beat_time| *beat_time >= time)
}

fn is_strong_beat(analysis: &MusicalAnalysis, time: f64) -> bool {
    analysis
        .beat_grid
        .beats
        .iter()
        .min_by(|left, right| {
            (left.time_seconds - time)
                .abs()
                .partial_cmp(&(right.time_seconds - time).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|beat| {
            beat.is_downbeat && (beat.time_seconds - time).abs() < 0.09
        })
        .unwrap_or(false)
}

pub fn plan_vocal_score(
    analysis: &MusicalAnalysis,
    drafts: &[LyricLineDraft],
    preferences: &GenerationPreferences,
) -> VocalScore {
    let guide = analysis.guide_melody.as_ref();
    let mut guide_matches = 0usize;
    let notes = drafts
        .iter()
        .enumerate()
        .flat_map(|(draft_index, draft)| {
            draft
                .slots
                .iter()
                .enumerate()
                .map(|(slot_index, slot)| {
                    let pitch = guide
                        .and_then(|melody| nearest_guide_pitch(melody, slot.start_seconds))
                        .map(|pitch| {
                            guide_matches += 1;
                            pitch
                        })
                        .unwrap_or_else(|| {
                            fallback_pitch(
                                analysis,
                                draft,
                                draft_index,
                                slot_index,
                                slot.strong_beat,
                                preferences,
                            )
                        });
                    MelodyNote {
                        start_seconds: slot.start_seconds,
                        duration_seconds: slot.duration_seconds,
                        midi_pitch: pitch,
                        confidence: if guide.is_some() { 0.72 } else { 0.48 },
                    }
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let slot_count = drafts.iter().map(|draft| draft.slots.len()).sum::<usize>();
    let origin = if guide_matches * 2 >= slot_count && slot_count > 0 {
        VocalScoreOrigin::Extracted
    } else {
        VocalScoreOrigin::FallbackPlanned
    };
    VocalScore {
        origin,
        notes,
        range_low_midi: preferences.vocal_range_low_midi,
        range_high_midi: preferences.vocal_range_high_midi,
    }
    .clamp_range(
        preferences.vocal_range_low_midi,
        preferences.vocal_range_high_midi,
    )
}

fn nearest_guide_pitch(melody: &crate::music::GuideMelody, time: f64) -> Option<u8> {
    melody
        .notes
        .iter()
        .filter(|note| note.confidence >= 0.25)
        .min_by(|left, right| {
            (left.start_seconds - time)
                .abs()
                .partial_cmp(&(right.start_seconds - time).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .filter(|note| (note.start_seconds - time).abs() < 0.35)
        .map(|note| note.midi_pitch)
}

fn fallback_pitch(
    analysis: &MusicalAnalysis,
    draft: &LyricLineDraft,
    draft_index: usize,
    slot_index: usize,
    strong_beat: bool,
    preferences: &GenerationPreferences,
) -> u8 {
    let time = draft
        .slots
        .get(slot_index)
        .map(|slot| slot.start_seconds)
        .unwrap_or(0.0);
    let chord = chord_at(analysis, time);
    let scale = scale_pitch_classes(analysis);
    let base = match section_kind(analysis, draft.section_index) {
        SectionKind::Chorus => 67,
        SectionKind::Bridge => 64,
        SectionKind::Outro => 62,
        _ => 60,
    } + analysis.key.tonic_midi_class as i32
        - 5;
    let pitch_class = if strong_beat {
        chord
            .map(|event| {
                let intervals = event.quality.intervals();
                (event.root_midi_class + intervals[slot_index % intervals.len()]) % 12
            })
            .unwrap_or(analysis.key.tonic_midi_class)
    } else {
        scale[(slot_index + draft_index) % scale.len()]
    };
    let mut pitch = base + pitch_class as i32 - analysis.key.tonic_midi_class as i32;
    let is_line_end = slot_index + 1 == draft.slots.len();
    if is_line_end {
        pitch = base;
    }
    while pitch < preferences.vocal_range_low_midi as i32 {
        pitch += 12;
    }
    while pitch > preferences.vocal_range_high_midi as i32 {
        pitch -= 12;
    }
    pitch.clamp(
        preferences.vocal_range_low_midi as i32,
        preferences.vocal_range_high_midi as i32,
    ) as u8
}

fn section_kind(analysis: &MusicalAnalysis, section_index: usize) -> SectionKind {
    analysis
        .sections
        .get(section_index)
        .map(|section| section.kind.clone())
        .unwrap_or(SectionKind::Unknown)
}

fn chord_at(analysis: &MusicalAnalysis, time: f64) -> Option<&ChordEvent> {
    analysis
        .chords
        .iter()
        .find(|event| event.start_seconds <= time && time < event.end_seconds)
}

fn scale_pitch_classes(analysis: &MusicalAnalysis) -> Vec<u8> {
    let intervals: &[u8] = match analysis.key.mode {
        MusicalMode::Major => &[0, 2, 4, 5, 7, 9, 11],
        MusicalMode::Minor => &[0, 2, 3, 5, 7, 8, 10],
        MusicalMode::Unknown => &[0, 2, 4, 5, 7, 9, 11],
    };
    intervals
        .iter()
        .map(|interval| (analysis.key.tonic_midi_class + interval) % 12)
        .collect()
}

pub fn generate_aligned_lyrics(
    drafts: &[LyricLineDraft],
    vocal_score: &VocalScore,
    analysis: &MusicalAnalysis,
    preferences: &GenerationPreferences,
) -> AlignedLyrics {
    let mut rng = SimpleRng::new(preferences.seed);
    let mut repeated_lines = HashMap::<(u32, usize), String>::new();
    let mut note_index = 0usize;
    let lines = drafts
        .iter()
        .map(|draft| {
            let slot_count = draft.slots.len();
            let key = draft
                .repetition_group
                .map(|group| (group, draft.line_index));
            let text = key
                .and_then(|key| repeated_lines.get(&key).cloned())
                .unwrap_or_else(|| {
                    let generated = generate_line_text(
                        slot_count,
                        &section_kind(analysis, draft.section_index),
                        &preferences.language,
                        &preferences.theme,
                        &mut rng,
                    );
                    if let Some(key) = key {
                        repeated_lines.insert(key, generated.clone());
                    }
                    generated
                });
            let fitted_text = fit_text_to_slot_count(&text, slot_count, &preferences.language);
            let syllable_texts = split_syllables(&fitted_text, &preferences.language);
            let syllables = syllable_texts
                .iter()
                .take(slot_count)
                .enumerate()
                .map(|(syllable_index, text)| {
                    let slot = &draft.slots[syllable_index];
                    let pitch = vocal_score
                        .notes
                        .get(note_index + syllable_index)
                        .map(|note| note.midi_pitch)
                        .unwrap_or(slot.midi_pitch);
                    AlignedSyllable {
                        text: text.clone(),
                        phoneme: phoneme_for_syllable(text, &preferences.language),
                        start_seconds: slot.start_seconds,
                        duration_seconds: slot.duration_seconds,
                        midi_pitch: pitch,
                        strong_beat: slot.strong_beat,
                    }
                })
                .collect::<Vec<_>>();
            note_index += slot_count;
            LyricLine {
                section_index: draft.section_index,
                line_index: draft.line_index,
                text: fitted_text,
                start_seconds: draft.slots.first().map(|slot| slot.start_seconds).unwrap_or(0.0),
                end_seconds: draft
                    .slots
                    .last()
                    .map(|slot| slot.start_seconds + slot.duration_seconds)
                    .unwrap_or(0.0),
                syllables,
                user_edited: false,
            }
        })
        .collect();
    AlignedLyrics {
        language: preferences.language.clone(),
        lines,
    }
}

fn generate_line_text(
    slot_count: usize,
    section_kind: &SectionKind,
    language: &LyricLanguage,
    theme: &str,
    rng: &mut SimpleRng,
) -> String {
    match language {
        LyricLanguage::SimplifiedChinese => generate_chinese_line(slot_count, section_kind, rng),
        LyricLanguage::English | LyricLanguage::Other(_) => {
            generate_english_line(slot_count, section_kind, theme, rng)
        }
    }
}

fn generate_english_line(
    slot_count: usize,
    section_kind: &SectionKind,
    theme: &str,
    rng: &mut SimpleRng,
) -> String {
    let subjects = ["we", "I", "you", "they"];
    let verbs = ["chase", "carry", "follow", "ignite", "remember", "become"];
    let adjectives = ["fading", "golden", "quiet", "electric", "endless", "tender"];
    let nouns = ["light", "motion", "echo", "horizon", "fire", "memory"];
    let chorus_fragments = ["tonight", "alive", "higher", "forever"];
    let mut remaining = slot_count;
    let mut words = Vec::new();
    let theme_words = theme
        .split_whitespace()
        .filter(|word| syllable_count(word, &LyricLanguage::English) <= remaining)
        .collect::<Vec<_>>();
    if matches!(section_kind, SectionKind::Chorus) && !theme_words.is_empty() {
        let word = theme_words[rng.next_usize(theme_words.len())].to_string();
        remaining = remaining.saturating_sub(syllable_count(&word, &LyricLanguage::English));
        words.push(word);
    }
    let pools: Vec<&[&str]> = if matches!(section_kind, SectionKind::Chorus) {
        vec![&subjects, &verbs, &adjectives, &nouns, &chorus_fragments]
    } else {
        vec![&subjects, &verbs, &adjectives, &nouns]
    };
    for pool in pools {
        if remaining == 0 {
            break;
        }
        let candidates = pool
            .iter()
            .filter(|word| {
                let count = syllable_count(word, &LyricLanguage::English);
                count <= remaining
            })
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            continue;
        }
        let word = candidates[rng.next_usize(candidates.len())].to_string();
        remaining = remaining.saturating_sub(syllable_count(&word, &LyricLanguage::English));
        words.push(word);
    }
    let fillers = ["now", "here", "still", "on", "again"];
    while remaining > 0 {
        let word = fillers[rng.next_usize(fillers.len())];
        words.push(word.to_string());
        remaining -= 1;
    }
    words.join(" ")
}

fn generate_chinese_line(
    slot_count: usize,
    section_kind: &SectionKind,
    rng: &mut SimpleRng,
) -> String {
    let openings = ["我们", "我在", "你曾", "夜色"];
    let actions = ["追逐", "点亮", "收藏", "听见"];
    let images = ["星光", "海浪", "风声", "黎明", "回声", "火焰"];
    let endings = ["不停息", "到天明", "在心里", "向远方"];
    let chorus_hooks = ["此刻发光", "一起飞翔", "别再遗忘", "拥抱愿望"];
    let mut remaining = slot_count;
    let mut text = String::new();
    let parts: Vec<&[&str]> = if matches!(section_kind, SectionKind::Chorus) {
        vec![&openings, &actions, &images, &chorus_hooks]
    } else {
        vec![&openings, &actions, &images, &endings]
    };
    for part in parts {
        if remaining == 0 {
            break;
        }
        let candidates = part
            .iter()
            .filter(|fragment| fragment.chars().count() <= remaining)
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            continue;
        }
        let fragment = candidates[rng.next_usize(candidates.len())];
        remaining -= fragment.chars().count();
        text.push_str(fragment);
    }
    let fillers = ["光", "梦", "风", "心"];
    while remaining > 0 {
        text.push_str(fillers[rng.next_usize(fillers.len())]);
        remaining -= 1;
    }
    text
}

pub fn fit_text_to_slot_count(text: &str, slot_count: usize, language: &LyricLanguage) -> String {
    let mut result = text.trim().to_string();
    for _ in 0..128 {
        let count = syllable_count(&result, language);
        if count == slot_count {
            return result;
        }
        if count < slot_count {
            match language {
                LyricLanguage::SimplifiedChinese => result.push('光'),
                LyricLanguage::English | LyricLanguage::Other(_) => result.push_str(" now"),
            }
        } else {
            match language {
                LyricLanguage::SimplifiedChinese => {
                    result.pop();
                }
                LyricLanguage::English | LyricLanguage::Other(_) => {
                    let mut words = result.split_whitespace().collect::<Vec<_>>();
                    if words.len() <= 1 {
                        break;
                    }
                    words.pop();
                    result = words.join(" ");
                }
            }
        }
        if result.is_empty() {
            break;
        }
    }
    result
}

pub fn singing_metadata(lyrics: &AlignedLyrics) -> Vec<SingingNoteMetadata> {
    lyrics
        .lines
        .iter()
        .flat_map(|line| {
            line.syllables.iter().map(|syllable| SingingNoteMetadata {
                lyric: syllable.text.clone(),
                phoneme: syllable.phoneme.clone(),
                start_seconds: syllable.start_seconds,
                duration_seconds: syllable.duration_seconds,
                midi_pitch: syllable.midi_pitch,
                note_type: if syllable.strong_beat {
                    "accented".to_string()
                } else {
                    "normal".to_string()
                },
            })
        })
        .collect()
}

pub fn standard_lrc(lyrics: &AlignedLyrics) -> String {
    lyrics
        .lines
        .iter()
        .map(|line| format!("{}{}", lrc_timestamp(line.start_seconds), line.text))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn enhanced_lrc(lyrics: &AlignedLyrics) -> String {
    lyrics
        .lines
        .iter()
        .map(|line| {
            let words = line
                .syllables
                .iter()
                .map(|syllable| {
                    format!(
                        "<{}>{}",
                        lrc_timestamp(syllable.start_seconds).trim_matches(|c| c == '[' || c == ']'),
                        syllable.text
                    )
                })
                .collect::<String>();
            format!("{}{}", lrc_timestamp(line.start_seconds), words)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn lrc_timestamp(seconds: f64) -> String {
    let minutes = (seconds / 60.0).floor() as u64;
    let remaining = seconds - minutes as f64 * 60.0;
    format!("[{:02}:{:05.2}]", minutes, remaining)
}

struct SimpleRng {
    state: u64,
}

impl SimpleRng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_mul(6364136223846793005).wrapping_add(1),
        }
    }

    fn next(&mut self) -> u64 {
        self.state = self
            .state
            .wrapping_mul(2862933555777941757)
            .wrapping_add(3037000493);
        self.state >> 11
    }

    fn next_usize(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next() % upper as u64) as usize
        }
    }
}
