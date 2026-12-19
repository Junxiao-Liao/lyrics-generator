use crate::audio_preparation::decode_audio_to_mono_samples;
use anyhow::Result;
use lyrics_core::song_queue::{AudioActivityProfile, AudioActivityRegion};
use std::path::Path;

pub fn analyze_audio_activity(source_path: &Path) -> Result<AudioActivityProfile> {
    let decoded = decode_audio_to_mono_samples(source_path, 16_000)?;
    Ok(analyze_mono_audio_activity(
        &decoded.samples,
        decoded.sample_rate_hz,
    ))
}

pub fn analyze_mono_audio_activity(samples: &[f32], sample_rate_hz: u32) -> AudioActivityProfile {
    if samples.is_empty() || sample_rate_hz == 0 {
        return AudioActivityProfile::default();
    }
    let duration_milliseconds = samples.len() as u64 * 1_000 / sample_rate_hz as u64;
    let filtered_samples = filter_vocal_band(samples, sample_rate_hz);
    let frame_length = (sample_rate_hz as usize * 50 / 1_000).max(1);
    let frame_energies = filtered_samples
        .chunks(frame_length)
        .map(|frame| {
            (frame.iter().map(|sample| sample * sample).sum::<f32>() / frame.len() as f32).sqrt()
        })
        .collect::<Vec<_>>();
    if frame_energies.is_empty() {
        return AudioActivityProfile {
            duration_milliseconds,
            active_regions: Vec::new(),
            onset_milliseconds: Vec::new(),
        };
    }
    let noise_floor = percentile(&frame_energies, 0.20);
    let energetic_peak = percentile(&frame_energies, 0.90).max(noise_floor);
    let dynamic_range = energetic_peak - noise_floor;
    let enter_threshold = if dynamic_range > noise_floor * 0.5 {
        noise_floor + dynamic_range * 0.18
    } else {
        noise_floor * 1.15 + 0.00001
    }
    .max(energetic_peak * 0.035)
    .max(0.00001);
    let exit_threshold = (noise_floor + dynamic_range * 0.09)
        .max(enter_threshold * 0.55)
        .min(enter_threshold);
    let mut active_frames = Vec::with_capacity(frame_energies.len());
    let mut active = false;
    for energy in &frame_energies {
        if active {
            if *energy < exit_threshold {
                active = false;
            }
        } else if *energy >= enter_threshold {
            active = true;
        }
        active_frames.push(active);
    }
    let mut frame_regions = Vec::new();
    let mut region_start_index = None;
    for (index, frame_active) in active_frames.iter().copied().enumerate() {
        if frame_active && region_start_index.is_none() {
            region_start_index = Some(index);
        }
        if !frame_active {
            if let Some(start_index) = region_start_index.take() {
                frame_regions.push((start_index, index));
            }
        }
    }
    if let Some(start_index) = region_start_index {
        frame_regions.push((start_index, frame_energies.len()));
    }
    let frame_milliseconds = 50u64;
    let mut merged_regions = Vec::<AudioActivityRegion>::new();
    for (start_index, end_index) in frame_regions {
        let start = start_index as u64 * frame_milliseconds;
        let end = ((end_index as u64) * frame_milliseconds).min(duration_milliseconds);
        if end <= start {
            continue;
        }
        if let Some(last) = merged_regions.last_mut() {
            if start.saturating_sub(last.end_milliseconds) < 1_200 {
                last.end_milliseconds = end;
                continue;
            }
        }
        merged_regions.push(AudioActivityRegion {
            start_milliseconds: start,
            end_milliseconds: end,
        });
    }
    let active_regions = merged_regions
        .into_iter()
        .filter(|region| {
            region
                .end_milliseconds
                .saturating_sub(region.start_milliseconds)
                >= 350
        })
        .collect::<Vec<_>>();
    let flux_threshold = (noise_floor + dynamic_range * 0.10)
        .max(energetic_peak * 0.025)
        .max(0.00001);
    let mut onset_milliseconds = Vec::new();
    for index in 1..frame_energies.len() {
        let increase = frame_energies[index] - frame_energies[index - 1];
        let onset = index as u64 * frame_milliseconds;
        let refractory_passed = onset_milliseconds
            .last()
            .is_none_or(|last: &u64| onset.saturating_sub(*last) >= 300);
        if frame_energies[index] >= exit_threshold
            && increase >= flux_threshold
            && refractory_passed
        {
            onset_milliseconds.push(onset);
        }
    }
    for region in &active_regions {
        if !onset_milliseconds
            .iter()
            .any(|onset| onset.abs_diff(region.start_milliseconds) < 300)
        {
            onset_milliseconds.push(region.start_milliseconds);
        }
    }
    onset_milliseconds.sort_unstable();
    onset_milliseconds.dedup();
    AudioActivityProfile {
        duration_milliseconds,
        active_regions,
        onset_milliseconds,
    }
}

fn percentile(values: &[f32], fraction: f32) -> f32 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.total_cmp(right));
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f32 * fraction.clamp(0.0, 1.0)).round() as usize;
    sorted[index]
}

fn filter_vocal_band(samples: &[f32], sample_rate_hz: u32) -> Vec<f32> {
    let mut high_pass = BiquadFilter::high_pass(sample_rate_hz as f32, 300.0);
    let mut low_pass = BiquadFilter::low_pass(sample_rate_hz as f32, 3_400.0);
    samples
        .iter()
        .map(|sample| low_pass.process(high_pass.process(*sample)))
        .collect()
}

struct BiquadFilter {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl BiquadFilter {
    fn high_pass(sample_rate: f32, cutoff: f32) -> Self {
        let omega = 2.0 * std::f32::consts::PI * cutoff / sample_rate;
        let alpha = omega.sin() / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let cosine = omega.cos();
        let a0 = 1.0 + alpha;
        Self::new(
            ((1.0 + cosine) / 2.0) / a0,
            (-(1.0 + cosine)) / a0,
            ((1.0 + cosine) / 2.0) / a0,
            (-2.0 * cosine) / a0,
            (1.0 - alpha) / a0,
        )
    }

    fn low_pass(sample_rate: f32, cutoff: f32) -> Self {
        let omega = 2.0 * std::f32::consts::PI * cutoff / sample_rate;
        let alpha = omega.sin() / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let cosine = omega.cos();
        let a0 = 1.0 + alpha;
        Self::new(
            ((1.0 - cosine) / 2.0) / a0,
            (1.0 - cosine) / a0,
            ((1.0 - cosine) / 2.0) / a0,
            (-2.0 * cosine) / a0,
            (1.0 - alpha) / a0,
        )
    }

    fn new(b0: f32, b1: f32, b2: f32, a1: f32, a2: f32) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let output = self.b0 * input + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = input;
        self.y2 = self.y1;
        self.y1 = output;
        output
    }
}
