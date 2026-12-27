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

impl std::error::Error for NoPcmData {}
