use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum LyricLanguage {
    English,
    SimplifiedChinese,
    Other(String),
}

impl LyricLanguage {
    pub fn code(&self) -> String {
        match self {
            Self::English => "en".to_string(),
            Self::SimplifiedChinese => "zh-Hans".to_string(),
            Self::Other(code) => code.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SyllableSlot {
    pub start_seconds: f64,
    pub duration_seconds: f64,
    pub midi_pitch: u8,
    pub strong_beat: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LyricLineDraft {
    pub section_index: usize,
    pub line_index: usize,
    pub slots: Vec<SyllableSlot>,
    pub repetition_group: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LyricLine {
    pub section_index: usize,
    pub line_index: usize,
    pub text: String,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub syllables: Vec<AlignedSyllable>,
    pub user_edited: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AlignedSyllable {
    pub text: String,
    pub phoneme: String,
    pub start_seconds: f64,
    pub duration_seconds: f64,
    pub midi_pitch: u8,
    pub strong_beat: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AlignedLyrics {
    pub language: LyricLanguage,
    pub lines: Vec<LyricLine>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ValidationSeverity {
    Error,
    Warning,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ValidationIssue {
    pub severity: ValidationSeverity,
    pub line_index: usize,
    pub code: String,
    pub message: String,
}

pub fn syllable_count(text: &str, language: &LyricLanguage) -> usize {
    match language {
        LyricLanguage::SimplifiedChinese => text
            .graphemes(true)
            .filter(|grapheme| grapheme.chars().any(|character| character.is_alphanumeric()))
            .count(),
        LyricLanguage::English | LyricLanguage::Other(_) => text
            .split_whitespace()
            .map(english_word_syllables)
            .sum(),
    }
}

pub fn split_syllables(text: &str, language: &LyricLanguage) -> Vec<String> {
    match language {
        LyricLanguage::SimplifiedChinese => text
            .graphemes(true)
            .filter(|grapheme| grapheme.chars().any(|character| character.is_alphanumeric()))
            .map(ToOwned::to_owned)
            .collect(),
        LyricLanguage::English | LyricLanguage::Other(_) => text
            .split_whitespace()
            .flat_map(split_english_word)
            .collect(),
    }
}

fn english_word_syllables(word: &str) -> usize {
    let letters = word
        .chars()
        .filter(|character| character.is_ascii_alphabetic())
        .collect::<String>()
        .to_lowercase();
    if letters.is_empty() {
        return if word.chars().any(|character| character.is_ascii_digit()) {
            1
        } else {
            0
        };
    }
    let vowels = ['a', 'e', 'i', 'o', 'u', 'y'];
    let mut groups = 0usize;
    let mut in_vowel_group = false;
    for character in letters.chars() {
        let is_vowel = vowels.contains(&character);
        if is_vowel && !in_vowel_group {
            groups += 1;
        }
        in_vowel_group = is_vowel;
    }
    if letters.ends_with('e')
        && !letters.ends_with("le")
        && letters.len() > 2
        && groups > 1
    {
        groups -= 1;
    }
    groups.max(1)
}

fn split_english_word(word: &str) -> Vec<String> {
    let clean = word
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || *character == '\'')
        .collect::<String>();
    let count = english_word_syllables(&clean);
    if count <= 1 || clean.len() < 4 {
        return if clean.is_empty() { vec![] } else { vec![clean] };
    }
    let characters = clean.chars().collect::<Vec<_>>();
    let chunk_size = characters.len().div_ceil(count);
    characters
        .chunks(chunk_size.max(1))
        .map(|chunk| chunk.iter().collect::<String>())
        .collect()
}

pub fn phoneme_for_syllable(syllable: &str, language: &LyricLanguage) -> String {
    match language {
        LyricLanguage::SimplifiedChinese => syllable.to_string(),
        LyricLanguage::English | LyricLanguage::Other(_) => syllable
            .chars()
            .filter(|character| character.is_ascii_alphabetic())
            .collect::<String>()
            .to_uppercase(),
    }
}

pub fn validate_alignment(lyrics: &AlignedLyrics) -> Vec<ValidationIssue> {
    lyrics
        .lines
        .iter()
        .enumerate()
        .flat_map(|(line_index, line)| {
            let mut issues = Vec::new();
            if line.text.trim().is_empty() {
                issues.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    line_index,
                    code: "empty-line".to_string(),
                    message: "line has no lyric text".to_string(),
                });
            }
            if line.syllables.is_empty() {
                issues.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    line_index,
                    code: "missing-alignment".to_string(),
                    message: "line has no aligned syllables".to_string(),
                });
            }
            let mut previous_end = line.start_seconds;
            for syllable in &line.syllables {
                if syllable.start_seconds < previous_end - 0.001 {
                    issues.push(ValidationIssue {
                        severity: ValidationSeverity::Error,
                        line_index,
                        code: "overlap".to_string(),
                        message: "aligned syllables overlap in time".to_string(),
                    });
                    break;
                }
                previous_end = syllable.start_seconds + syllable.duration_seconds;
            }
            if line.end_seconds <= line.start_seconds {
                issues.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    line_index,
                    code: "invalid-duration".to_string(),
                    message: "line end must be after line start".to_string(),
                });
            }
            issues
        })
        .collect()
}
