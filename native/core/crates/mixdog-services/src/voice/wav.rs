//! Converted recordings are cut to their speech, and given leading silence so a clipped onset still
//! decodes as the first word. The bundled ffmpeg has no delay filter, so both are done on the wav here.

pub const ONSET_SILENCE_SECONDS: f64 = 0.3;
/// Non-speech kept on each side of speech, so word edges and short pauses survive the cut.
pub const SPEECH_PAD_SECONDS: f64 = 0.45;
/// Less speech than this is not worth a recognition pass: Whisper invents text for it.
pub const MIN_SPEECH_SECONDS: f64 = 0.25;
/// Fine enough that the speech minimum is measured to 10 ms, not rounded up to a coarser frame.
const FRAME_SECONDS: f64 = 0.01;
/// Frames under this level are never speech, however quiet the room.
const SPEECH_FLOOR_DBFS: f64 = -55.0;
/// How far over the room's noise a frame must rise to count as speech.
const SPEECH_OVER_NOISE_DB: f64 = 10.0;
/// The share of the quietest frames the noise level is read from.
const NOISE_PERCENTILE: f64 = 0.15;

#[derive(Debug, PartialEq, Eq)]
pub struct NoPcmData;

impl std::fmt::Display for NoPcmData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no PCM data chunk in wav")
    }
}

fn u32_at(wav: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(wav.get(at..at + 4)?.try_into().ok()?))
}

fn u16_at(wav: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(wav.get(at..at + 2)?.try_into().ok()?))
}

/// Where a wav's PCM data is and how its samples are laid out.
struct PcmLayout {
    /// Offset of the `data` chunk header.
    data: usize,
    size: usize,
    sample_rate: u32,
    block_align: usize,
    bits: u16,
}

impl PcmLayout {
    fn read(wav: &[u8]) -> Result<Self, NoPcmData> {
        if wav.len() < 12 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
            return Err(NoPcmData);
        }
        let (mut sample_rate, mut block_align, mut bits) = (0u32, 0usize, 0u16);
        let mut offset = 12usize;
        while offset + 8 <= wav.len() {
            let id = &wav[offset..offset + 4];
            let size = u32_at(wav, offset + 4).ok_or(NoPcmData)? as usize;
            if id == b"fmt " {
                sample_rate = u32_at(wav, offset + 12).ok_or(NoPcmData)?;
                block_align = usize::from(u16_at(wav, offset + 20).ok_or(NoPcmData)?);
                bits = u16_at(wav, offset + 22).ok_or(NoPcmData)?;
            } else if id == b"data" {
                let size = size.min(wav.len() - offset - 8);
                return Ok(Self { data: offset, size, sample_rate, block_align, bits });
            }
            offset = (offset + 8).checked_add(size).and_then(|end| end.checked_add(size % 2)).ok_or(NoPcmData)?;
        }
        Err(NoPcmData)
    }

    fn pcm<'a>(&self, wav: &'a [u8]) -> &'a [u8] {
        &wav[self.data + 8..self.data + 8 + self.size]
    }

    /// The wav with its PCM data replaced by `pcm`.
    fn with_pcm(&self, wav: &[u8], pcm: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(wav.len() - self.size + pcm.len());
        out.extend_from_slice(&wav[..self.data + 8]);
        out.extend_from_slice(pcm);
        out.extend_from_slice(&wav[self.data + 8 + self.size..]);
        out[self.data + 4..self.data + 8].copy_from_slice(&(pcm.len() as u32).to_le_bytes());
        let riff = (out.len() - 8) as u32;
        out[4..8].copy_from_slice(&riff.to_le_bytes());
        out
    }
}

/// The wav with `seconds` of zero samples in front of its PCM data.
pub fn prepend_wav_silence(wav: &[u8], seconds: f64) -> Result<Vec<u8>, NoPcmData> {
    let layout = PcmLayout::read(wav)?;
    let mut pcm = vec![0u8; (f64::from(layout.sample_rate) * seconds).round() as usize * layout.block_align];
    pcm.extend_from_slice(layout.pcm(wav));
    Ok(layout.with_pcm(wav, &pcm))
}

/// Mean power of a run of 16-bit samples, in dB below full scale.
fn level_dbfs(pcm: &[u8]) -> f64 {
    let (sum, count) = pcm.chunks_exact(2).fold((0.0f64, 0usize), |(sum, count), b| {
        let sample = f64::from(i16::from_le_bytes([b[0], b[1]]));
        (sum + sample * sample, count + 1)
    });
    if sum == 0.0 { -120.0 } else { 10.0 * (sum / count as f64 / (32768.0 * 32768.0)).log10() }
}

/// The 16-bit wav cut to its speech, each stretch keeping [`SPEECH_PAD_SECONDS`] of what surrounds it, or `None`
/// when it holds less than [`MIN_SPEECH_SECONDS`] of speech. A frame is speech when it rises
/// [`SPEECH_OVER_NOISE_DB`] over the recording's quiet frames and over [`SPEECH_FLOOR_DBFS`]. Other sample
/// formats are returned whole.
pub fn keep_speech(wav: &[u8]) -> Result<Option<Vec<u8>>, NoPcmData> {
    let layout = PcmLayout::read(wav)?;
    if layout.bits != 16 || layout.block_align == 0 {
        return Ok(Some(wav.to_vec()));
    }
    let frame_bytes = ((f64::from(layout.sample_rate) * FRAME_SECONDS).round() as usize).max(1) * layout.block_align;
    let frames: Vec<&[u8]> = layout.pcm(wav).chunks(frame_bytes).collect();
    let levels: Vec<f64> = frames.iter().map(|frame| level_dbfs(frame)).collect();
    let mut sorted = levels.clone();
    sorted.sort_by(f64::total_cmp);
    let Some(noise) = sorted.get((sorted.len().saturating_sub(1) as f64 * NOISE_PERCENTILE) as usize) else {
        return Ok(None);
    };
    let threshold = (noise + SPEECH_OVER_NOISE_DB).max(SPEECH_FLOOR_DBFS);
    let speech: Vec<usize> = levels.iter().enumerate().filter(|(_, level)| **level >= threshold).map(|(at, _)| at).collect();
    let speech_samples: usize = speech.iter().map(|at| frames[*at].len() / layout.block_align).sum();
    if (speech_samples as f64) < MIN_SPEECH_SECONDS * f64::from(layout.sample_rate) {
        return Ok(None);
    }
    let pad = (SPEECH_PAD_SECONDS / FRAME_SECONDS).round() as usize;
    let mut keep = vec![false; frames.len()];
    for at in speech {
        keep[at.saturating_sub(pad)..=(at + pad).min(frames.len() - 1)].fill(true);
    }
    let pcm: Vec<u8> = frames.iter().zip(&keep).filter(|(_, kept)| **kept).flat_map(|(frame, _)| frame.iter().copied()).collect();
    Ok(Some(layout.with_pcm(wav, &pcm)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, samples: &[i16]) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let mut w = b"RIFF".to_vec();
        w.extend((36 + data_len).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend(1u16.to_le_bytes());
        w.extend(1u16.to_le_bytes());
        w.extend(rate.to_le_bytes());
        w.extend((rate * 2).to_le_bytes());
        w.extend(2u16.to_le_bytes());
        w.extend(16u16.to_le_bytes());
        w.extend(b"data");
        w.extend(data_len.to_le_bytes());
        for s in samples {
            w.extend(s.to_le_bytes());
        }
        w
    }

    #[test]
    fn pads_pcm_and_rewrites_both_sizes() {
        let out = prepend_wav_silence(&wav(16000, &[1, 2, 3]), 0.3).unwrap();
        let pad = 4800 * 2;
        assert_eq!(out.len(), 44 + 6 + pad);
        assert_eq!(u32_at(&out, 40).unwrap() as usize, 6 + pad);
        assert_eq!(u32_at(&out, 4).unwrap() as usize, out.len() - 8);
        assert!(out[44..44 + pad].iter().all(|b| *b == 0));
        assert_eq!(&out[44 + pad..], &[1, 0, 2, 0, 3, 0]);
    }

    #[test]
    fn rejects_wav_without_data_chunk() {
        assert_eq!(prepend_wav_silence(&wav(16000, &[])[..36], 0.3), Err(NoPcmData));
        assert_eq!(keep_speech(&wav(16000, &[])[..36]), Err(NoPcmData));
    }

    /// `seconds` of a 200 Hz square wave at `amplitude`, at 16 kHz.
    fn tone(seconds: f64, amplitude: i16) -> Vec<i16> {
        (0..(16000.0 * seconds) as usize).map(|i| if (i / 40) % 2 == 0 { amplitude } else { -amplitude }).collect()
    }

    /// Low room noise: a ±`amplitude` pattern that never rises above itself.
    fn hiss(seconds: f64, amplitude: i16) -> Vec<i16> {
        (0..(16000.0 * seconds) as usize).map(|i| [amplitude, -amplitude, amplitude / 2, -amplitude / 2][i % 4]).collect()
    }

    fn samples_of(out: &[u8]) -> usize {
        u32_at(out, 40).unwrap() as usize / 2
    }

    /// Defect caught: a near-silent take (room noise, a click) went to Whisper, which typed a phantom
    /// ("Субтитры создавал DimaTorzok") instead of reporting no speech.
    #[test]
    fn a_take_without_enough_speech_is_none() {
        assert_eq!(keep_speech(&wav(16000, &vec![0; 32000])), Ok(None));
        assert_eq!(keep_speech(&wav(16000, &hiss(3.0, 300))), Ok(None));
        let mut click = hiss(2.0, 300);
        click.extend(tone(0.06, 12000));
        click.extend(hiss(2.0, 300));
        assert_eq!(keep_speech(&wav(16000, &click)), Ok(None));
        assert_eq!(keep_speech(&wav(16000, &[])), Ok(None));
    }

    /// Defect caught: speech was counted in 30 ms frames, so a quiet 250 ms syllable whose edges fell short of a
    /// whole frame counted as 240 ms and was dropped as no speech.
    #[test]
    fn a_quarter_second_of_speech_is_enough_and_less_is_not() {
        let take = |samples: usize| {
            let mut pcm = vec![0; 15_360];
            pcm.extend(tone(samples as f64 / 16000.0, 82));
            pcm.extend(vec![0; 8000]);
            keep_speech(&wav(16000, &pcm)).unwrap()
        };
        assert!(take(4000).is_some(), "250 ms of speech");
        assert!(take(3840).is_none(), "240 ms of speech");
    }

    /// Defect caught: long silence around and inside speech reached Whisper whole, where it decodes as invented text.
    #[test]
    fn speech_is_kept_with_its_pads_and_long_silence_is_cut() {
        let mut take = hiss(3.0, 300);
        take.extend(tone(0.6, 8000));
        take.extend(hiss(4.0, 300));
        take.extend(tone(0.6, 8000));
        take.extend(hiss(3.0, 300));
        let out = keep_speech(&wav(16000, &take)).unwrap().expect("speech");
        // Two 0.6 s stretches, each with at most 0.45 s (plus one frame) on either side.
        let kept = samples_of(&out);
        assert!(kept >= 2 * 9600 + 2 * 2 * 6720 && kept <= 2 * 9600 + 2 * 2 * 7680, "{kept}");
        assert_eq!(u32_at(&out, 4).unwrap() as usize, out.len() - 8);

        // Quiet speech over digital silence is still speech.
        let mut quiet = vec![0; 16000];
        quiet.extend(tone(0.5, 200));
        assert!(keep_speech(&wav(16000, &quiet)).unwrap().is_some());
    }
}

impl std::error::Error for NoPcmData {}
