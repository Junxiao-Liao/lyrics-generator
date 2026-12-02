use crate::audio_file::AudioBuffer;

pub fn mix_mono_vocal(
    backing: &AudioBuffer,
    vocal: &[f32],
    vocal_sample_rate: u32,
    vocal_gain: f32,
    backing_gain: f32,
) -> AudioBuffer {
    let vocal = AudioBuffer {
        sample_rate: vocal_sample_rate,
        channels: 1,
        planar_samples: vec![vocal.to_vec()],
    }
    .resample_linear(backing.sample_rate);
    let frames = backing.frame_count();
    let vocal_channel = &vocal.planar_samples[0];
    let planar_samples = backing
        .planar_samples
        .iter()
        .map(|backing_channel| {
            (0..frames)
                .map(|frame| {
                    let backing_sample = backing_channel[frame] * backing_gain;
                    let vocal_sample = vocal_channel.get(frame).copied().unwrap_or(0.0) * vocal_gain;
                    (backing_sample + vocal_sample).clamp(-1.0, 1.0)
                })
                .collect()
        })
        .collect();
    AudioBuffer {
        sample_rate: backing.sample_rate,
        channels: backing.channels,
        planar_samples,
    }
}

pub fn normalize(audio: &mut AudioBuffer, target_peak: f32) {
    let peak = audio.peak();
    if peak > target_peak && peak > 0.0 {
        let scale = target_peak / peak;
        for channel in &mut audio.planar_samples {
            for sample in channel {
                *sample *= scale;
            }
        }
    }
}
