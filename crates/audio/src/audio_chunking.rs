use crate::audio_preparation::{encode_mono_samples_as_wav_bytes, DecodedMonoAudio, PreparedAudio};
use anyhow::{bail, Result};
use lyrics_core::song_queue::AudioActivityRegion;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioChunkWindow {
    pub index: usize,
    pub total_chunks: usize,
    pub start_milliseconds: u64,
    pub end_milliseconds: u64,
    pub keep_start_milliseconds: u64,
    pub keep_end_milliseconds: u64,
}

pub fn plan_audio_chunks(
    duration_milliseconds: u64,
    activity_regions: &[AudioActivityRegion],
    target_window_milliseconds: u64,
    overlap_milliseconds: u64,
) -> Vec<AudioChunkWindow> {
    if duration_milliseconds == 0 {
        return Vec::new();
    }
    let target_window_milliseconds = target_window_milliseconds.max(10_000);
    let overlap_milliseconds = overlap_milliseconds.min(target_window_milliseconds / 2);
    if duration_milliseconds <= target_window_milliseconds {
        return vec![AudioChunkWindow {
            index: 0,
            total_chunks: 1,
            start_milliseconds: 0,
            end_milliseconds: duration_milliseconds,
            keep_start_milliseconds: 0,
            keep_end_milliseconds: duration_milliseconds,
        }];
    }
    let chunk_count = duration_milliseconds.div_ceil(target_window_milliseconds) as usize;
    let nominal_cuts = (1..chunk_count)
        .map(|index| index as u64 * target_window_milliseconds)
        .filter(|cut| *cut > 1_000 && *cut + 1_000 < duration_milliseconds)
        .collect::<Vec<_>>();
    let search_radius = overlap_milliseconds.max(4_000);
    let mut cuts = Vec::new();
    for nominal_cut in nominal_cuts.iter().copied() {
        let adjusted = adjust_cut_to_low_activity(
            nominal_cut,
            activity_regions,
            search_radius,
            duration_milliseconds,
        );
        let minimum_cut = cuts
            .last()
            .copied()
            .unwrap_or(0_u64)
            .saturating_add(target_window_milliseconds / 3);
        let maximum_cut = duration_milliseconds.saturating_sub(1_000);
        let mut cut = adjusted.clamp(minimum_cut.min(maximum_cut), maximum_cut);
        if cut <= cuts.last().copied().unwrap_or(0_u64) {
            cut = nominal_cut.clamp(minimum_cut.min(maximum_cut), maximum_cut);
        }
        if cut > cuts.last().copied().unwrap_or(0_u64) && cut + 1_000 < duration_milliseconds {
            cuts.push(cut);
        }
    }
    let total_chunks = cuts.len() + 1;
    let half_overlap = overlap_milliseconds / 2;
    (0..total_chunks)
        .map(|index| {
            let keep_start = index
                .checked_sub(1)
                .and_then(|previous| cuts.get(previous))
                .copied()
                .unwrap_or(0);
            let keep_end = cuts.get(index).copied().unwrap_or(duration_milliseconds);
            let start = if index == 0 {
                0
            } else {
                keep_start.saturating_sub(half_overlap)
            };
            let end = if index + 1 == total_chunks {
                duration_milliseconds
            } else {
                keep_end
                    .saturating_add(half_overlap)
                    .min(duration_milliseconds)
            };
            AudioChunkWindow {
                index,
                total_chunks,
                start_milliseconds: start,
                end_milliseconds: end,
                keep_start_milliseconds: keep_start,
                keep_end_milliseconds: keep_end,
            }
        })
        .filter(|window| window.end_milliseconds > window.start_milliseconds)
        .collect()
}

fn adjust_cut_to_low_activity(
    nominal_cut: u64,
    activity_regions: &[AudioActivityRegion],
    search_radius_milliseconds: u64,
    duration_milliseconds: u64,
) -> u64 {
    if !timestamp_is_active(nominal_cut, activity_regions) {
        return nominal_cut;
    }
    let minimum = nominal_cut
        .saturating_sub(search_radius_milliseconds)
        .max(1_000);
    let maximum = nominal_cut
        .saturating_add(search_radius_milliseconds)
        .min(duration_milliseconds.saturating_sub(1_000));
    for distance in (100..=search_radius_milliseconds).step_by(100) {
        for candidate in [
            nominal_cut.saturating_sub(distance),
            nominal_cut.saturating_add(distance),
        ] {
            if candidate >= minimum
                && candidate <= maximum
                && !timestamp_is_active(candidate, activity_regions)
            {
                return candidate;
            }
        }
    }
    nominal_cut
}

fn timestamp_is_active(milliseconds: u64, activity_regions: &[AudioActivityRegion]) -> bool {
    activity_regions.iter().any(|region| {
        milliseconds >= region.start_milliseconds && milliseconds < region.end_milliseconds
    })
}

pub fn slice_audio_chunk_to_prepared_audio(
    decoded_audio: &DecodedMonoAudio,
    window: &AudioChunkWindow,
) -> Result<PreparedAudio> {
    let sample_rate = decoded_audio.sample_rate_hz as u64;
    let start_sample = (window.start_milliseconds * sample_rate / 1_000) as usize;
    let end_sample = (window.end_milliseconds * sample_rate / 1_000) as usize;
    let start_sample = start_sample.min(decoded_audio.samples.len());
    let end_sample = end_sample.min(decoded_audio.samples.len());
    if end_sample <= start_sample {
        bail!("audio chunk window contains no samples");
    }
    let samples = &decoded_audio.samples[start_sample..end_sample];
    let bytes = encode_mono_samples_as_wav_bytes(samples, decoded_audio.sample_rate_hz)?;
    Ok(PreparedAudio {
        bytes,
        mime_type: "audio/wav".to_string(),
        file_extension: "wav".to_string(),
        file_name: format!("chunk-{}-of-{}.wav", window.index + 1, window.total_chunks),
        openai_input_audio_format: Some("wav".to_string()),
        duration_milliseconds: Some(samples.len() as u64 * 1_000 / sample_rate),
        sample_rate_hz: Some(decoded_audio.sample_rate_hz),
        passed_through_original: false,
        temporary_path: None,
    })
}
