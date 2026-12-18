use anyhow::{bail, Context, Result};
use lyrics_core::synced_lyrics::{parse_lrc, SyncedLyrics};
use sha2::{Digest, Sha256};
use std::path::Path;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub(crate) fn verify_embedding_integrity(
    source_path: &Path,
    staged_path: &Path,
    expected_lyrics: &SyncedLyrics,
) -> Result<()> {
    let source_extension = source_path
        .extension()
        .and_then(|extension| extension.to_str());
    let source_audio_checksum = audio_stream_checksum(source_path, source_extension)
        .context("failed to checksum source audio stream")?;
    let staged_audio_checksum = audio_stream_checksum(staged_path, source_extension)
        .context("failed to checksum embedded audio stream")?;
    if source_audio_checksum != staged_audio_checksum {
        bail!("audio stream checksum mismatch after lyric embedding");
    }
    let embedded_text = crate::audio_inspection::inspect_audio(staged_path)
        .context("failed to read embedded lyric tags")?
        .existing_embedded_lyrics
        .context("embedded lyric tag missing after writing")?;
    let embedded_lyrics = parse_lrc(&embedded_text)
        .context("embedded lyric tag could not be parsed as synced lyrics")?;
    if synced_lyrics_checksum(&embedded_lyrics) != synced_lyrics_checksum(expected_lyrics) {
        bail!("embedded lyric tag checksum mismatch");
    }
    Ok(())
}

fn audio_stream_checksum(path: &Path, extension_hint: Option<&str>) -> Result<String> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("failed to open audio file {}", path.display()))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = extension_hint {
        hint.with_extension(extension);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .context("failed to probe audio stream")?;
    let mut format = probed.format;
    let track_id = format
        .default_track()
        .context("audio stream has no default track")?
        .id;
    let mut hasher = Sha256::new();
    let mut stream_byte_count = 0u64;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break
            }
            Err(error) => return Err(error).context("failed to demux audio stream"),
        };
        if packet.track_id() == track_id {
            stream_byte_count += packet.data.len() as u64;
            hasher.update(&packet.data);
        }
    }
    if stream_byte_count == 0 {
        bail!("audio stream checksum found zero audio bytes");
    }
    hasher.update(stream_byte_count.to_le_bytes());
    Ok(hex_digest(&hasher.finalize()))
}

fn synced_lyrics_checksum(lyrics: &SyncedLyrics) -> String {
    let mut lines = lyrics
        .lines
        .iter()
        .map(|line| {
            (
                lrc_representable_milliseconds(line.start_milliseconds),
                canonical_lyric_text(&line.text),
            )
        })
        .collect::<Vec<_>>();
    lines.sort();
    let mut hasher = Sha256::new();
    for (start_milliseconds, text) in lines {
        hasher.update(start_milliseconds.to_le_bytes());
        hasher.update((text.len() as u64).to_le_bytes());
        hasher.update(text.as_bytes());
    }
    hex_digest(&hasher.finalize())
}

fn lrc_representable_milliseconds(milliseconds: u64) -> u64 {
    milliseconds.saturating_add(5) / 10 * 10
}

fn canonical_lyric_text(text: &str) -> String {
    text.trim().replace(['\r', '\n'], " ")
}

fn hex_digest(digest: &[u8]) -> String {
    digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
}
