use anyhow::{bail, Context, Result};
use hound::{SampleFormat, WavSpec, WavWriter};
use lyrics_core::api_provider::AudioApiProtocol;
use rubato::audioadapter_buffers::owned::InterleavedOwned;
use rubato::{Fft, FixedSync, Indexing, Resampler};
use std::io::{Cursor, Seek, Write};
use std::path::{Path, PathBuf};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use uuid::Uuid;

pub const DEFAULT_INLINE_LIMIT_BYTES: usize = 12 * 1024 * 1024;
pub const TRANSCRIPTION_INLINE_LIMIT_BYTES: usize = 24 * 1024 * 1024;

#[derive(Debug)]
pub struct PreparedAudio {
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub file_extension: String,
    pub file_name: String,
    pub openai_input_audio_format: Option<String>,
    pub duration_milliseconds: Option<u64>,
    pub sample_rate_hz: Option<u32>,
    pub passed_through_original: bool,
    pub(crate) temporary_path: Option<PathBuf>,
}

impl Drop for PreparedAudio {
    fn drop(&mut self) {
        if let Some(path) = self.temporary_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub fn prepare_audio_for_upload(
    source_path: &Path,
    protocol: AudioApiProtocol,
    temp_audio_dir: &Path,
) -> Result<PreparedAudio> {
    let inline_limit = match protocol {
        AudioApiProtocol::OpenAiCompatibleTranscription => TRANSCRIPTION_INLINE_LIMIT_BYTES,
        AudioApiProtocol::OpenAiCompatibleChatAudio | AudioApiProtocol::GoogleGeminiNative => {
            DEFAULT_INLINE_LIMIT_BYTES
        }
    };
    let source_size = std::fs::metadata(source_path)
        .with_context(|| format!("failed to inspect audio file {}", source_path.display()))?
        .len() as usize;
    let extension = source_path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_default();
    let gemini_file_upload_supports_large_source =
        matches!(protocol, AudioApiProtocol::GoogleGeminiNative);
    if (source_size <= inline_limit || gemini_file_upload_supports_large_source)
        && protocol_supports_extension(protocol, &extension)
    {
        let bytes = std::fs::read(source_path)
            .with_context(|| format!("failed to read audio file {}", source_path.display()))?;
        let inspection = crate::audio_inspection::inspect_audio(source_path).ok();
        return Ok(PreparedAudio {
            bytes,
            mime_type: mime_type_for_extension(&extension).to_string(),
            file_extension: extension.clone(),
            file_name: source_path
                .file_name()
                .and_then(|name| name.to_str())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("audio.{extension}")),
            openai_input_audio_format: openai_audio_format(&extension),
            duration_milliseconds: inspection
                .as_ref()
                .and_then(|inspection| inspection.metadata.duration_milliseconds),
            sample_rate_hz: inspection.and_then(|inspection| inspection.sample_rate_hz),
            passed_through_original: true,
            temporary_path: None,
        });
    }
    transcode_for_upload(source_path, protocol, inline_limit, temp_audio_dir)
}

fn transcode_for_upload(
    source_path: &Path,
    protocol: AudioApiProtocol,
    inline_limit: usize,
    temp_audio_dir: &Path,
) -> Result<PreparedAudio> {
    std::fs::create_dir_all(temp_audio_dir).with_context(|| {
        format!(
            "failed to create temporary audio directory {}",
            temp_audio_dir.display()
        )
    })?;
    let file_name = format!("prepared-{}.wav", Uuid::new_v4());
    let temporary_path = temp_audio_dir.join(file_name);
    let prepared_bytes = (|| {
        let mut output_sample_rate_hz = 16_000;
        decode_audio_to_mono_wav(source_path, &temporary_path, output_sample_rate_hz)?;
        let mut bytes = std::fs::read(&temporary_path).with_context(|| {
            format!("failed to read prepared audio {}", temporary_path.display())
        })?;
        if matches!(protocol, AudioApiProtocol::OpenAiCompatibleChatAudio)
            && bytes.len() > inline_limit
        {
            output_sample_rate_hz = 8_000;
            decode_audio_to_mono_wav(source_path, &temporary_path, output_sample_rate_hz)?;
            bytes = std::fs::read(&temporary_path).with_context(|| {
                format!("failed to read prepared audio {}", temporary_path.display())
            })?;
        }
        if bytes.len() > inline_limit && !matches!(protocol, AudioApiProtocol::GoogleGeminiNative) {
            bail!(
                "prepared audio is {} MiB, exceeding the {} MiB inline upload limit; use a Gemini profile with file upload support or a transcription API profile for long tracks",
                bytes.len() / (1024 * 1024),
                inline_limit / (1024 * 1024)
            );
        }
        Ok((bytes, output_sample_rate_hz))
    })();
    let (bytes, output_sample_rate_hz) = match prepared_bytes {
        Ok(prepared) => prepared,
        Err(error) => {
            let _ = std::fs::remove_file(&temporary_path);
            return Err(error);
        }
    };
    Ok(PreparedAudio {
        bytes,
        mime_type: "audio/wav".to_string(),
        file_extension: "wav".to_string(),
        file_name: source_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(|stem| format!("{stem}.wav"))
            .unwrap_or_else(|| "prepared.wav".to_string()),
        openai_input_audio_format: Some("wav".to_string()),
        duration_milliseconds: crate::audio_inspection::inspect_audio(source_path)
            .ok()
            .and_then(|inspection| inspection.metadata.duration_milliseconds),
        sample_rate_hz: Some(output_sample_rate_hz),
        passed_through_original: false,
        temporary_path: Some(temporary_path),
    })
}

fn protocol_supports_extension(protocol: AudioApiProtocol, extension: &str) -> bool {
    match protocol {
        AudioApiProtocol::OpenAiCompatibleChatAudio => matches!(extension, "mp3" | "wav"),
        AudioApiProtocol::GoogleGeminiNative => matches!(
            extension,
            "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" | "mp4" | "aac" | "aiff" | "aif"
        ),
        AudioApiProtocol::OpenAiCompatibleTranscription => matches!(
            extension,
            "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" | "mp4" | "aac"
        ),
    }
}

fn mime_type_for_extension(extension: &str) -> &'static str {
    match extension {
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "opus" => "audio/opus",
        "m4a" | "mp4" => "audio/mp4",
        "aac" => "audio/aac",
        "aiff" | "aif" => "audio/aiff",
        _ => "application/octet-stream",
    }
}

fn openai_audio_format(extension: &str) -> Option<String> {
    match extension {
        "mp3" => Some("mp3".to_string()),
        "wav" => Some("wav".to_string()),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct DecodedMonoAudio {
    pub samples: Vec<f32>,
    pub sample_rate_hz: u32,
}

impl DecodedMonoAudio {
    pub fn duration_milliseconds(&self) -> u64 {
        self.samples.len() as u64 * 1_000 / self.sample_rate_hz as u64
    }
}

struct StreamingMonoResampler {
    resampler: Fft<f32>,
    pending_input_frames: Vec<f32>,
    input_frame_count: usize,
    output_samples: Vec<f32>,
    written_output_frame_count: usize,
    startup_frames_still_to_skip: usize,
    expected_output_frame_count: Option<usize>,
}

impl StreamingMonoResampler {
    fn new(source_sample_rate: u32, target_sample_rate: u32) -> Result<Self> {
        let resampler = Fft::<f32>::new(
            source_sample_rate as usize,
            target_sample_rate as usize,
            4_096,
            1,
            FixedSync::Both,
        )
        .context("failed to create audio resampler")?;
        let pending_input_frames = Vec::with_capacity(resampler.input_frames_next());
        let startup_frames_still_to_skip = resampler.output_delay();
        Ok(Self {
            resampler,
            pending_input_frames,
            input_frame_count: 0,
            output_samples: Vec::new(),
            written_output_frame_count: 0,
            startup_frames_still_to_skip,
            expected_output_frame_count: None,
        })
    }

    fn push_frame(&mut self, sample: f32) -> Result<()> {
        self.pending_input_frames.push(sample);
        self.input_frame_count += 1;
        if self.pending_input_frames.len() == self.resampler.input_frames_next() {
            let valid_input_frames = self.pending_input_frames.len();
            self.process_input_frames(valid_input_frames)?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<f32>> {
        let expected_output_frames =
            (self.resampler.resample_ratio() * self.input_frame_count as f64).ceil() as usize;
        self.expected_output_frame_count = Some(expected_output_frames);
        if !self.pending_input_frames.is_empty() {
            let valid_input_frames = self.pending_input_frames.len();
            self.process_input_frames(valid_input_frames)?;
        }
        let mut flush_attempts = 0usize;
        while self.written_output_frame_count < expected_output_frames {
            flush_attempts += 1;
            if flush_attempts > 10_000 {
                bail!("audio resampler did not produce the expected output frames");
            }
            self.process_input_frames(0)?;
        }
        self.output_samples.truncate(expected_output_frames);
        Ok(self.output_samples)
    }

    fn process_input_frames(&mut self, valid_input_frames: usize) -> Result<()> {
        let required_input_frames = self.resampler.input_frames_next();
        let mut input = if valid_input_frames == 0 {
            vec![0.0; required_input_frames]
        } else {
            std::mem::take(&mut self.pending_input_frames)
        };
        input.resize(required_input_frames, 0.0);
        let input = InterleavedOwned::new_from(input, 1, required_input_frames)
            .context("failed to prepare resampler input")?;
        let indexing = (valid_input_frames < required_input_frames)
            .then(|| Indexing::new().partial_len(valid_input_frames));
        let output = self
            .resampler
            .process(&input, indexing.as_ref())
            .context("failed to resample audio")?;
        let output_samples = output.take_data();
        let startup_skip = self.startup_frames_still_to_skip.min(output_samples.len());
        self.startup_frames_still_to_skip -= startup_skip;
        let remaining_expected = self
            .expected_output_frame_count
            .map(|expected| expected.saturating_sub(self.written_output_frame_count))
            .unwrap_or(usize::MAX);
        let writable_count = (output_samples.len() - startup_skip).min(remaining_expected);
        self.output_samples.extend(
            output_samples
                .iter()
                .skip(startup_skip)
                .take(writable_count)
                .copied(),
        );
        self.written_output_frame_count += writable_count;
        Ok(())
    }
}

pub fn decode_audio_to_mono_samples(
    source_path: &Path,
    target_sample_rate: u32,
) -> Result<DecodedMonoAudio> {
    let file = std::fs::File::open(source_path)
        .with_context(|| format!("failed to open audio file {}", source_path.display()))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = source_path
        .extension()
        .and_then(|extension| extension.to_str())
    {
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
    let mut resampler = (sample_rate != target_sample_rate)
        .then(|| StreamingMonoResampler::new(sample_rate, target_sample_rate))
        .transpose()?;
    let mut direct_samples = Vec::new();
    let mut decoded_frame_count = 0usize;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break
            }
            Err(error) => return Err(error).context("failed to demux audio packets"),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(error) => return Err(error).context("failed to decode audio packet"),
        };
        let spec = *decoded.spec();
        let channel_count = spec.channels.count().max(1);
        let frames = decoded.frames();
        let mut sample_buffer = SampleBuffer::<f32>::new(frames as u64, spec);
        sample_buffer.copy_interleaved_ref(decoded);
        let interleaved = sample_buffer.samples();
        for frame in 0..frames {
            let frame_start = frame * channel_count;
            let sample_sum = interleaved[frame_start..frame_start + channel_count]
                .iter()
                .sum::<f32>();
            let mono_sample = sample_sum / channel_count as f32;
            decoded_frame_count += 1;
            if let Some(resampler) = &mut resampler {
                resampler.push_frame(mono_sample)?;
            } else {
                direct_samples.push(mono_sample);
            }
        }
    }
    if decoded_frame_count == 0 {
        bail!("audio file decoded to zero samples");
    }
    let samples = if let Some(resampler) = resampler {
        resampler.finish()?
    } else {
        direct_samples
    };
    if samples.is_empty() {
        bail!("audio file decoded to zero output samples");
    }
    Ok(DecodedMonoAudio {
        samples,
        sample_rate_hz: target_sample_rate,
    })
}

fn decode_audio_to_mono_wav(
    source_path: &Path,
    output_path: &Path,
    target_sample_rate: u32,
) -> Result<()> {
    let decoded = decode_audio_to_mono_samples(source_path, target_sample_rate)?;
    write_mono_samples_to_wav(output_path, &decoded.samples, decoded.sample_rate_hz)
}

fn write_mono_samples_to_wav(
    output_path: &Path,
    samples: &[f32],
    sample_rate_hz: u32,
) -> Result<()> {
    let spec = mono_wav_spec(sample_rate_hz);
    let mut writer = WavWriter::create(output_path, spec)
        .with_context(|| format!("failed to create wav file {}", output_path.display()))?;
    for sample in samples {
        write_pcm_sample(&mut writer, *sample)?;
    }
    writer.finalize()?;
    Ok(())
}

pub fn encode_mono_samples_as_wav_bytes(samples: &[f32], sample_rate_hz: u32) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    {
        let cursor = Cursor::new(&mut bytes);
        let mut writer = WavWriter::new(cursor, mono_wav_spec(sample_rate_hz))
            .context("failed to create in-memory wav encoder")?;
        for sample in samples {
            write_pcm_sample(&mut writer, *sample)?;
        }
        writer.finalize()?;
    }
    Ok(bytes)
}

fn mono_wav_spec(sample_rate_hz: u32) -> WavSpec {
    WavSpec {
        channels: 1,
        sample_rate: sample_rate_hz,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    }
}

fn write_pcm_sample<W: Write + Seek>(writer: &mut WavWriter<W>, sample: f32) -> Result<()> {
    let scaled = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
    writer.write_sample(scaled)?;
    Ok(())
}

pub fn prepared_test_tone() -> PreparedAudio {
    let sample_rate = 16_000usize;
    let frames = sample_rate / 4;
    let mut bytes = Vec::with_capacity(frames * 2 + 44);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&((36 + frames * 2) as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate as u32).to_le_bytes());
    bytes.extend_from_slice(&((sample_rate * 2) as u32).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&((frames * 2) as u32).to_le_bytes());
    for frame in 0..frames {
        let sample = ((frame as f32 / sample_rate as f32 * 440.0 * std::f32::consts::TAU).sin()
            * i16::MAX as f32
            * 0.2) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    PreparedAudio {
        bytes,
        mime_type: "audio/wav".to_string(),
        file_extension: "wav".to_string(),
        file_name: "connection-test.wav".to_string(),
        openai_input_audio_format: Some("wav".to_string()),
        duration_milliseconds: Some(250),
        sample_rate_hz: Some(sample_rate as u32),
        passed_through_original: false,
        temporary_path: None,
    }
}
