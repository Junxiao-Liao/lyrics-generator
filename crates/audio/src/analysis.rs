use crate::audio_file::AudioBuffer;
use lyrics_core::music::{
    AudioMetadata, Beat, BeatGrid, ChordEvent, ChordQuality, EnergyPoint, GuideMelody, KeyEstimate,
    MelodyNote, MusicalAnalysis, MusicalMode, Section, SectionKind,
};
use num_complex::Complex;
use rustfft::FftPlanner;

pub fn analyze_audio(audio: &AudioBuffer) -> MusicalAnalysis {
    let mono = audio.mono();
    let sample_rate = audio.sample_rate as f32;
    let frame_size = 1024usize;
    let hop_size = 512usize;
    let frames = frame_features(&mono, sample_rate, frame_size, hop_size);
    let energies = frames.iter().map(|frame| frame.energy).collect::<Vec<_>>();
    let onset_strengths = onset_strengths(&energies);
    let tempo = estimate_tempo(&onset_strengths, hop_size, audio.sample_rate);
    let beat_grid = build_beat_grid(tempo, audio.duration_seconds(), &onset_strengths, hop_size, audio.sample_rate);
    let energy_curve = frames
        .iter()
        .map(|frame| EnergyPoint {
            time_seconds: frame.time_seconds as f64,
            energy: frame.energy,
        })
        .collect::<Vec<_>>();
    let sections = infer_sections(audio.duration_seconds(), &beat_grid, &energy_curve);
    let chroma = average_chroma(&frames);
    let key = estimate_key(&chroma);
    let chords = estimate_chords(&frames, &beat_grid, audio.duration_seconds());
    let guide_melody = infer_guide_melody(&frames);
    MusicalAnalysis {
        audio: AudioMetadata {
            duration_seconds: audio.duration_seconds(),
            sample_rate: audio.sample_rate,
            channels: audio.channels,
            peak_amplitude: audio.peak(),
            integrated_loudness_lufs: None,
        },
        beat_grid,
        sections,
        key,
        chords,
        energy_curve,
        onset_density_per_second: onset_strengths
            .iter()
            .filter(|strength| **strength > 0.05)
            .count() as f32
            / audio.duration_seconds().max(0.1) as f32,
        guide_melody: Some(guide_melody),
    }
}

#[derive(Clone)]
struct FrameFeature {
    time_seconds: f32,
    energy: f32,
    chroma: [f32; 12],
    dominant_midi: Option<u8>,
    pitch_confidence: f32,
}

fn frame_features(
    mono: &[f32],
    sample_rate: f32,
    frame_size: usize,
    hop_size: usize,
) -> Vec<FrameFeature> {
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(frame_size);
    let window = (0..frame_size)
        .map(|index| {
            0.5 - 0.5
                * (2.0 * std::f32::consts::PI * index as f32 / (frame_size - 1) as f32).cos()
        })
        .collect::<Vec<_>>();
    (0..mono.len().saturating_sub(frame_size))
        .step_by(hop_size)
        .map(|start| {
            let mut spectrum = mono[start..start + frame_size]
                .iter()
                .zip(&window)
                .map(|(sample, window)| Complex::new(sample * window, 0.0))
                .collect::<Vec<_>>();
            fft.process(&mut spectrum);
            let energy = (mono[start..start + frame_size]
                .iter()
                .map(|sample| sample * sample)
                .sum::<f32>()
                / frame_size as f32)
                .sqrt();
            let mut chroma = [0.0f32; 12];
            let mut best_bin = 0usize;
            let mut best_magnitude = 0.0f32;
            for (bin, value) in spectrum.iter().enumerate().take(frame_size / 2).skip(2) {
                let frequency = bin as f32 * sample_rate / frame_size as f32;
                if !(55.0..1500.0).contains(&frequency) {
                    continue;
                }
                let magnitude = value.norm();
                let midi = frequency_to_midi(frequency);
                chroma[(midi % 12) as usize] += magnitude;
                if magnitude > best_magnitude && frequency > 80.0 {
                    best_magnitude = magnitude;
                    best_bin = bin;
                }
            }
            let dominant_midi = if best_bin > 0 && best_magnitude > 0.01 {
                let frequency = best_bin as f32 * sample_rate / frame_size as f32;
                Some(frequency_to_midi(frequency))
            } else {
                None
            };
            FrameFeature {
                time_seconds: start as f32 / sample_rate,
                energy,
                chroma: normalize_chroma(chroma),
                dominant_midi,
                pitch_confidence: (best_magnitude * 20.0).min(1.0),
            }
        })
        .collect()
}

fn frequency_to_midi(frequency: f32) -> u8 {
    (69.0 + 12.0 * (frequency / 440.0).log2()).round().clamp(0.0, 127.0) as u8
}

fn normalize_chroma(mut chroma: [f32; 12]) -> [f32; 12] {
    let sum = chroma.iter().sum::<f32>();
    if sum > 0.0 {
        for value in &mut chroma {
            *value /= sum;
        }
    }
    chroma
}

fn onset_strengths(energies: &[f32]) -> Vec<f32> {
    energies
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).max(0.0))
        .collect()
}

fn estimate_tempo(onsets: &[f32], hop_size: usize, sample_rate: u32) -> f64 {
    if onsets.len() < 8 {
        return 120.0;
    }
    let frame_rate = sample_rate as f32 / hop_size as f32;
    let mut best_bpm = 120.0f32;
    let mut best_score = 0.0f32;
    for bpm_times_ten in 600..=2000 {
        let bpm = bpm_times_ten as f32 / 10.0;
        let lag = (60.0 * frame_rate / bpm).round().max(1.0) as usize;
        if lag >= onsets.len() / 2 {
            continue;
        }
        let mut score = 0.0;
        for index in lag..onsets.len() {
            score += onsets[index] * onsets[index - lag];
        }
        let normalized = score / (onsets.len() - lag) as f32;
        let preference = 1.0 - ((bpm - 118.0).abs() / 180.0) * 0.2;
        let weighted = normalized * preference;
        if weighted > best_score {
            best_score = weighted;
            best_bpm = bpm;
        }
    }
    best_bpm as f64
}

fn build_beat_grid(
    tempo_bpm: f64,
    duration_seconds: f64,
    onsets: &[f32],
    hop_size: usize,
    sample_rate: u32,
) -> BeatGrid {
    let seconds_per_beat = 60.0 / tempo_bpm.max(40.0);
    let first_beat = strongest_early_onset(onsets, hop_size, sample_rate).unwrap_or(0.0);
    let mut beats = Vec::new();
    let mut time = first_beat;
    let mut beat_number = 0u32;
    while time < duration_seconds {
        beats.push(Beat {
            time_seconds: time,
            bar_index: beat_number / 4,
            beat_index: beat_number % 4,
            is_downbeat: beat_number % 4 == 0,
        });
        time += seconds_per_beat;
        beat_number += 1;
    }
    let confidence = if beats.len() > 8 { 0.55 } else { 0.25 };
    BeatGrid {
        tempo_bpm,
        meter_numerator: 4,
        meter_denominator: 4,
        beats,
        confidence,
    }
}

fn strongest_early_onset(onsets: &[f32], hop_size: usize, sample_rate: u32) -> Option<f64> {
    let frame_rate = sample_rate as f32 / hop_size as f32;
    let limit = (frame_rate * 4.0) as usize;
    onsets
        .iter()
        .take(limit.max(1))
        .enumerate()
        .max_by(|(_, left), (_, right)| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal))
        .filter(|(_, strength)| **strength > 0.005)
        .map(|(index, _)| index as f64 / frame_rate as f64)
}

fn infer_sections(
    duration_seconds: f64,
    beat_grid: &BeatGrid,
    energy_curve: &[EnergyPoint],
) -> Vec<Section> {
    let seconds_per_bar = 60.0 / beat_grid.tempo_bpm.max(40.0) * 4.0;
    let segment_count = (duration_seconds / (seconds_per_bar * 8.0)).ceil().max(1.0) as usize;
    let segment_duration = duration_seconds / segment_count as f64;
    let average_energy = energy_curve.iter().map(|point| point.energy).sum::<f32>()
        / energy_curve.len().max(1) as f32;
    (0..segment_count)
        .map(|index| {
            let start = index as f64 * segment_duration;
            let end = if index + 1 == segment_count {
                duration_seconds
            } else {
                start + segment_duration
            };
            let energy = energy_curve
                .iter()
                .filter(|point| point.time_seconds >= start && point.time_seconds < end)
                .map(|point| point.energy)
                .sum::<f32>()
                / energy_curve
                    .iter()
                    .filter(|point| point.time_seconds >= start && point.time_seconds < end)
                    .count()
                    .max(1) as f32;
            let kind = if index == 0 && energy < average_energy * 0.8 {
                SectionKind::Intro
            } else if index + 1 == segment_count && energy < average_energy * 0.9 {
                SectionKind::Outro
            } else if energy > average_energy * 1.15 {
                SectionKind::Chorus
            } else if index > segment_count / 2 && energy < average_energy * 0.85 {
                SectionKind::Bridge
            } else {
                SectionKind::Verse
            };
            Section {
                kind,
                start_seconds: start,
                end_seconds: end,
                repetition_group: if energy > average_energy * 1.15 { Some(1) } else { None },
                average_energy: energy,
            }
        })
        .collect()
}

fn average_chroma(frames: &[FrameFeature]) -> [f32; 12] {
    let mut result = [0.0f32; 12];
    for frame in frames {
        for index in 0..12 {
            result[index] += frame.chroma[index];
        }
    }
    normalize_chroma(result)
}

fn estimate_key(chroma: &[f32; 12]) -> KeyEstimate {
    let major_profile = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    let minor_profile = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let mut best_score = f32::MIN;
    let mut best_root = 0u8;
    let mut best_mode = MusicalMode::Unknown;
    for root in 0..12u8 {
        for (profile, mode) in [(major_profile, MusicalMode::Major), (minor_profile, MusicalMode::Minor)] {
            let score = profile
                .iter()
                .enumerate()
                .map(|(interval, weight)| chroma[(root as usize + interval) % 12] * weight)
                .sum::<f32>();
            if score > best_score {
                best_score = score;
                best_root = root;
                best_mode = mode;
            }
        }
    }
    KeyEstimate {
        tonic_midi_class: best_root,
        mode: best_mode,
        confidence: 0.55,
    }
}

fn estimate_chords(
    frames: &[FrameFeature],
    beat_grid: &BeatGrid,
    duration_seconds: f64,
) -> Vec<ChordEvent> {
    let seconds_per_bar = 60.0 / beat_grid.tempo_bpm.max(40.0) * 4.0;
    let count = (duration_seconds / seconds_per_bar).ceil().max(1.0) as usize;
    (0..count)
        .map(|index| {
            let start = index as f64 * seconds_per_bar;
            let end = ((index + 1) as f64 * seconds_per_bar).min(duration_seconds);
            let mut chroma = [0.0f32; 12];
            let mut used = 0usize;
            for frame in frames {
                if frame.time_seconds as f64 >= start && (frame.time_seconds as f64) < end {
                    for pitch_class in 0..12 {
                        chroma[pitch_class] += frame.chroma[pitch_class];
                    }
                    used += 1;
                }
            }
            if used > 0 {
                chroma = normalize_chroma(chroma);
            }
            let (root, quality, confidence) = best_chord(&chroma);
            ChordEvent {
                start_seconds: start,
                end_seconds: end,
                root_midi_class: root,
                quality,
                confidence,
            }
        })
        .collect()
}

fn best_chord(chroma: &[f32; 12]) -> (u8, ChordQuality, f32) {
    let mut best = (0u8, ChordQuality::Major, 0.0f32);
    for root in 0..12u8 {
        for (intervals, quality) in [
            (&[0, 4, 7][..], ChordQuality::Major),
            (&[0, 3, 7][..], ChordQuality::Minor),
            (&[0, 4, 7, 10][..], ChordQuality::DominantSeventh),
        ] {
            let score = intervals
                .iter()
                .map(|interval| chroma[(root as usize + *interval as usize) % 12])
                .sum::<f32>()
                / intervals.len() as f32;
            if score > best.2 {
                best = (root, quality, score);
            }
        }
    }
    (best.0, best.1, best.2.min(1.0))
}

fn infer_guide_melody(frames: &[FrameFeature]) -> GuideMelody {
    let mut notes = Vec::<MelodyNote>::new();
    let minimum_energy = frames
        .iter()
        .map(|frame| frame.energy)
        .sum::<f32>()
        / frames.len().max(1) as f32
        * 0.65;
    for frame in frames {
        if frame.energy < minimum_energy || frame.pitch_confidence < 0.25 {
            continue;
        }
        if let Some(pitch) = frame.dominant_midi {
            if let Some(last) = notes.last_mut() {
                let close_pitch = (last.midi_pitch as i16 - pitch as i16).abs() <= 1;
                let continuous = frame.time_seconds as f64 - last.end_seconds() < 0.2;
                if close_pitch && continuous {
                    last.duration_seconds = frame.time_seconds as f64 + 0.1 - last.start_seconds;
                    last.confidence = (last.confidence + frame.pitch_confidence) / 2.0;
                    continue;
                }
            }
            notes.push(MelodyNote {
                start_seconds: frame.time_seconds as f64,
                duration_seconds: 0.12,
                midi_pitch: pitch,
                confidence: frame.pitch_confidence,
            });
        }
    }
    GuideMelody {
        extraction_confidence: if notes.len() > 8 { 0.42 } else { 0.18 },
        notes,
        source: "deterministic-dominant-spectral-pitch".to_string(),
    }
}
