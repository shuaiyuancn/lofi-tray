use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use lofi_tray::engine::Engine;
use lofi_tray::theory::Mood;

pub const DEFAULT_SAMPLE_RATE: u32 = 32_000;

/// Streams a 16-bit stereo PCM WAV file directly to disk without holding the audio in memory.
pub fn render_wav(
    path: &Path,
    seconds: f64,
    seed: u64,
    mood: Mood,
    sample_rate: u32,
) -> io::Result<()> {
    let total_frames = (seconds.max(0.0) * sample_rate as f64).round() as u64;
    let num_channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let block_align = num_channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * block_align as u32;
    let data_bytes = total_frames
        .checked_mul(block_align as u64)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "WAV size overflow"))?;
    let data_bytes_u32 = u32::try_from(data_bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "WAV exceeds 4 GB limit"))?;
    let riff_chunk_size = 36u32
        .checked_add(data_bytes_u32)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "WAV header overflow"))?;

    let file = File::create(path)?;
    let mut writer = BufWriter::with_capacity(64 * 1024, file);

    // 44-byte RIFF/WAVE PCM header
    writer.write_all(b"RIFF")?;
    writer.write_all(&riff_chunk_size.to_le_bytes())?;
    writer.write_all(b"WAVE")?;
    writer.write_all(b"fmt ")?;
    writer.write_all(&16u32.to_le_bytes())?; // PCM fmt chunk size
    writer.write_all(&1u16.to_le_bytes())?; // AudioFormat = 1 (PCM)
    writer.write_all(&num_channels.to_le_bytes())?;
    writer.write_all(&sample_rate.to_le_bytes())?;
    writer.write_all(&byte_rate.to_le_bytes())?;
    writer.write_all(&block_align.to_le_bytes())?;
    writer.write_all(&bits_per_sample.to_le_bytes())?;
    writer.write_all(b"data")?;
    writer.write_all(&data_bytes_u32.to_le_bytes())?;

    let mut engine = Engine::with_mood(seed, sample_rate, mood);

    const CHUNK_FRAMES: usize = 2048;
    let mut float_buf = [0.0f32; CHUNK_FRAMES * 2];
    let mut pcm_buf = [0u8; CHUNK_FRAMES * 4];

    let mut remaining = total_frames;
    while remaining > 0 {
        let frames = remaining.min(CHUNK_FRAMES as u64) as usize;
        engine.render(&mut float_buf[..frames * 2]);
        for i in 0..(frames * 2) {
            let s = float_buf[i].clamp(-1.0, 1.0);
            let q = (s * 32767.0).round() as i16;
            let bytes = q.to_le_bytes();
            pcm_buf[i * 2] = bytes[0];
            pcm_buf[i * 2 + 1] = bytes[1];
        }
        writer.write_all(&pcm_buf[..frames * 4])?;
        remaining -= frames as u64;
    }

    writer.flush()?;
    Ok(())
}
