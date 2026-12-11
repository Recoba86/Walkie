// SPDX-License-Identifier: GPL-3.0-or-later
//
// WAV reading — only the one format tinyasr accepts: 16 kHz mono, 16-bit PCM or
// 32-bit float. The library does no resampling and no channel mixing, so every
// other file is refused with the ffmpeg command that would fix it.

use std::fs;
use std::path::Path;

use crate::SR;

pub struct Wav {
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub samples: Vec<f32>,
    /// Samples that were NaN/inf/out of range and had to be repaired.
    pub repaired: usize,
}

pub fn read_wav(path: &Path) -> Result<Wav, String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(format!("{}: not a RIFF/WAVE file", path.display()));
    }

    let le16 = |o: usize| u16::from_le_bytes([bytes[o], bytes[o + 1]]);
    let le32 = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);

    let mut pos = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16)> = None; // tag, channels, rate, bits
    let mut data: Option<(usize, usize)> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = le32(pos + 4) as usize;
        let body = pos + 8;
        let end = body.saturating_add(size).min(bytes.len());
        if id == b"fmt " && size >= 16 && body + 16 <= bytes.len() {
            let mut tag = le16(body);
            if tag == 0xFFFE && size >= 40 && body + 40 <= bytes.len() {
                tag = le16(body + 24); // WAVE_FORMAT_EXTENSIBLE: the sub-format
            }
            fmt = Some((tag, le16(body + 2), le32(body + 4), le16(body + 14)));
        } else if id == b"data" {
            data = Some((body, end));
        }
        pos = body.saturating_add(size).saturating_add(size & 1);
    }

    let (tag, channels, rate, bits) =
        fmt.ok_or_else(|| format!("{}: no fmt chunk", path.display()))?;
    let (start, end) = data.ok_or_else(|| format!("{}: no data chunk", path.display()))?;

    // Validate the engine's 16 kHz mono contract before allocating and decoding samples.
    if rate != SR as u32 || channels != 1 {
        return Err(format!(
            "{}: {} Hz, {} channel(s) — tinyasr requires exactly {} Hz mono\n  \
             the library does no resampling and no channel mixing; convert with:\n  \
             ffmpeg -i <in> -ar 16000 -ac 1 -c:a pcm_s16le <out>",
            path.display(),
            rate,
            channels,
            SR
        ));
    }

    let raw = &bytes[start..end];
    let bytes_per_sample = (bits as usize / 8).max(1);
    let mut samples: Vec<f32> = Vec::with_capacity(raw.len() / bytes_per_sample);
    match (tag, bits) {
        (1, 16) => samples.extend(
            raw.chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32_768.0),
        ),
        (3, 32) => samples.extend(
            raw.chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])),
        ),
        _ => {
            return Err(format!(
                "{}: {} Hz, {} channel(s), {} bit, format tag {}\n  \
                 only 16-bit PCM or 32-bit float WAVs are read; convert with:\n  \
                 ffmpeg -i <in> -ar 16000 -ac 1 -c:a pcm_s16le <out>",
                path.display(),
                rate,
                channels,
                bits,
                tag
            ));
        }
    }

    let mut repaired = 0usize;
    for s in &mut samples {
        if !s.is_finite() || *s < -1.0 || *s > 1.0 {
            *s = s.clamp(-1.0, 1.0);
            if !s.is_finite() {
                *s = 0.0;
            }
            repaired += 1;
        }
    }

    Ok(Wav { rate, channels, bits, samples, repaired })
}

/// Write mono 16 kHz samples as a 32-bit float WAV.
///
/// The live-vs-WAV gate compares the microphone with "the same audio from a
/// WAV", so the tap has to be bit-exact: 16-bit PCM would quantise the samples
/// and the comparison would then also be testing the quantiser. Float WAVs are
/// what `read_wav` reads back unchanged.
pub fn write_f32_wav(path: &Path, samples: &[f32], rate: u32) -> Result<(), String> {
    let data_bytes = samples
        .len()
        .checked_mul(4)
        .ok_or_else(|| String::from("WAV payload length overflow"))?;
    let data_len = u32::try_from(data_bytes)
        .map_err(|_| String::from("WAV payload exceeds 4 GiB RIFF limit"))?;
    let riff_len = 36u32
        .checked_add(data_len)
        .ok_or_else(|| String::from("WAV RIFF size exceeds 4 GiB limit"))?;
    let byte_rate = rate
        .checked_mul(4)
        .ok_or_else(|| String::from("WAV sample rate overflow"))?;
    let mut out = Vec::with_capacity(44 + data_bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes()); // WAVE_FORMAT_IEEE_FLOAT
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes()); // block align
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, &out).map_err(|e| format!("{}: {e}", path.display()))
}

/// The first `seconds` of a clip at exactly the requested length.
pub fn clip_audio(wav: &Wav, seconds: u32, path: &Path) -> Result<Vec<f32>, String> {
    let want = SR * seconds as usize;
    if wav.samples.len() < want {
        return Err(format!(
            "{}: only {:.2} s of audio, needed {} s for the {} s benchmark",
            path.display(),
            wav.samples.len() as f64 / SR as f64,
            seconds,
            seconds
        ));
    }
    Ok(wav.samples[..want].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_truncated_extensible_fmt_chunk() {
        // fmt chunk declares 0xFFFE (WAVE_FORMAT_EXTENSIBLE) with size=16 (too short for subformat).
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&44u32.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&0xFFFEu16.to_le_bytes()); // tag
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&(SR as u32).to_le_bytes());
        wav.extend_from_slice(&((SR * 2) as u32).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&8u32.to_le_bytes());
        // Put 0x0001 at offset 24 from fmt body to ensure it is NOT read as PCM sub-format!
        wav.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0]);

        let p = std::env::temp_dir().join(format!("walkie-wav-test-{}.wav", std::process::id()));
        fs::write(&p, &wav).unwrap();
        let res = read_wav(&p);
        let _ = fs::remove_file(&p);
        assert!(res.is_err(), "truncated 0xFFFE fmt chunk must be rejected");
    }
}
