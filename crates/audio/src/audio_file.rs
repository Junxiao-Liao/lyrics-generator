use anyhow::{Context, Result, bail};
use hound::{SampleFormat, WavSpec, WavWriter};
use std::path::Path;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

#[derive(Clone, Debug, PartialEq)]
pub struct AudioBuffer {
    pub sample_rate: u32,
    pub channels: u16,
    pub planar_samples: Vec<Vec<f32>>,
}

impl AudioBuffer {
    pub fn frame_count(&self) -> usize {
        self.planar_samples.first().map(|channel| channel.len()).unwrap_or(0)
    }

    pub fn duration_seconds(&self) -> f64 {
        self.frame_count() as f64 / self.sample_rate as f64
    }

    pub fn mono(&self) -> Vec<f32> {
        let frames = self.frame_count();
        if frames == 0 || self.planar_samples.is_empty() {
            return Vec::new();
        }
        let channels = self.planar_samples.len() as f32;
        (0..frames)
            .map(|frame| {
                self.planar_samples
                    .iter()
                    .map(|channel| channel.get(frame).copied().unwrap_or(0.0))
                    .sum::<f32>()
                    / channels
            })
            .collect()
    }

    pub fn peak(&self) -> f32 {
        self.planar_samples
            .iter()
            .flat_map(|channel| channel.iter())
            .map(|sample| sample.abs())
            .fold(0.0, f32::max)
    }

    pub fn resample_linear(&self, target_sample_rate: u32) -> Self {
        if target_sample_rate == self.sample_rate || self.frame_count() == 0 {
            return self.clone();
        }
        let ratio = self.sample_rate as f64 / target_sample_rate as f64;
        let target_frames = (self.frame_count() as f64 / ratio).round().max(1.0) as usize;
        let planar_samples = self
            .planar_samples
            .iter()
            .map(|channel| {
                (0..target_frames)
                    .map(|target_index| {
                        let source_position = target_index as f64 * ratio;
                        let left_index = source_position.floor() as usize;
                        let right_index = (left_index + 1).min(channel.len().saturating_sub(1));
                        let fraction = (source_position - left_index as f64) as f32;
                        let left = channel.get(left_index).copied().unwrap_or(0.0);
                        let right = channel.get(right_index).copied().unwrap_or(0.0);
                        left + (right - left) * fraction
                    })
                    .collect()
            })
            .collect();
        Self {
            sample_rate: target_sample_rate,
            channels: self.channels,
            planar_samples,
        }
    }
}

pub fn decode_audio(path: &Path) -> Result<AudioBuffer> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("failed to open audio file {}", path.display()))?;
    let media_source = Box::new(file);
    let stream = MediaSourceStream::new(media_source, Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .context("failed to probe audio format")?;
    let mut format = probed.format;
    let track = format
        .default_track()
        .context("audio file has no default track")?;
    let track_id = track.id;
    let sample_rate = track.codec_params.sample_rate.unwrap_or(44_100);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context("failed to create audio decoder")?;
    let mut planar_samples: Vec<Vec<f32>> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(_) => continue,
        };
        let spec = *decoded.spec();
        let channel_count = spec.channels.count();
        if planar_samples.len() != channel_count {
            planar_samples = vec![Vec::new(); channel_count];
        }
        let frames = decoded.frames();
        let mut sample_buffer = SampleBuffer::<f32>::new(frames as u64, spec);
        sample_buffer.copy_interleaved_ref(decoded);
        let interleaved = sample_buffer.samples();
        for frame in 0..frames {
            for channel in 0..channel_count {
                planar_samples[channel].push(interleaved[frame * channel_count + channel]);
            }
        }
    }
    if planar_samples.is_empty() || planar_samples[0].is_empty() {
        bail!("audio file decoded to zero samples");
    }
    Ok(AudioBuffer {
        sample_rate,
        channels: planar_samples.len() as u16,
        planar_samples,
    })
}

pub fn write_wav(path: &Path, audio: &AudioBuffer) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let spec = WavSpec {
        channels: audio.channels,
        sample_rate: audio.sample_rate,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };
    let mut writer = WavWriter::create(path, spec)
        .with_context(|| format!("failed to create wav file {}", path.display()))?;
    let frames = audio.frame_count();
    for frame in 0..frames {
        for channel in &audio.planar_samples {
            writer.write_sample(channel.get(frame).copied().unwrap_or(0.0))?;
        }
    }
    writer.finalize()?;
    Ok(())
}

pub fn silence(sample_rate: u32, channels: u16, duration_seconds: f64) -> AudioBuffer {
    let frames = (sample_rate as f64 * duration_seconds).round().max(0.0) as usize;
    AudioBuffer {
        sample_rate,
        channels,
        planar_samples: vec![vec![0.0; frames]; channels as usize],
    }
}
