//! Leading silence for converted recordings, so a clipped onset still decodes as the first word. The
//! bundled ffmpeg has no delay filter, so the pad is spliced into the wav here. Non-speech is cut by
//! the server's voice-activity detection, not here.

pub const ONSET_SILENCE_SECONDS: f64 = 0.3;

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
}

impl PcmLayout {
    fn read(wav: &[u8]) -> Result<Self, NoPcmData> {
        if wav.len() < 12 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
            return Err(NoPcmData);
        }
        let (mut sample_rate, mut block_align) = (0u32, 0usize);
        let mut offset = 12usize;
        while offset + 8 <= wav.len() {
            let id = &wav[offset..offset + 4];
            let size = u32_at(wav, offset + 4).ok_or(NoPcmData)? as usize;
            if id == b"fmt " {
                sample_rate = u32_at(wav, offset + 12).ok_or(NoPcmData)?;
                block_align = usize::from(u16_at(wav, offset + 20).ok_or(NoPcmData)?);
            } else if id == b"data" {
                let size = size.min(wav.len() - offset - 8);
                return Ok(Self { data: offset, size, sample_rate, block_align });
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

/// Whether the wav holds at least one whole sample: a take of none has nothing to recognise.
pub fn has_samples(wav: &[u8]) -> Result<bool, NoPcmData> {
    let layout = PcmLayout::read(wav)?;
    Ok(layout.size >= layout.block_align.max(1))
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
        assert_eq!(has_samples(&wav(16000, &[])[..36]), Err(NoPcmData));
    }

    #[test]
    fn a_take_of_no_samples_is_empty_and_one_sample_is_not() {
        assert_eq!(has_samples(&wav(16000, &[])), Ok(false));
        assert_eq!(has_samples(&wav(16000, &[0])), Ok(true));
    }
}

impl std::error::Error for NoPcmData {}
