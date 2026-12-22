//! PCM WAV. Rebuild the container from a checked format and sample frames.
//! Never forward ancillary chunks, even if they precede the format chunk.
use super::{AUDIO_SECONDS, UPLOAD_LIMIT};

fn number(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

fn duration(format: &[u8], size: usize) -> Option<i64> {
    let channels = u16::from_le_bytes(format[2..4].try_into().ok()?);
    let rate = number(&format[4..8]);
    let align = channels.checked_mul(2)?;
    if format[..2] != [1, 0]
        || !(1..=2).contains(&channels)
        || !(8000..=48000).contains(&rate)
        || format[14..] != [16, 0]
        || format[12..14] != align.to_le_bytes()
        || number(&format[8..12]) != rate * u32::from(align)
        || size == 0
        || !size.is_multiple_of(align as usize)
    {
        return None;
    }
    let frames = size as u64 / u64::from(align);
    (frames <= AUDIO_SECONDS * u64::from(rate))
        .then(|| (frames * 1000).div_ceil(u64::from(rate)) as i64)
}

fn chunks(input: &[u8]) -> Option<&[u8]> {
    if input.len() as u64 > UPLOAD_LIMIT
        || input.get(..4)? != b"RIFF"
        || input.get(8..12)? != b"WAVE"
        || number(&input[4..8]) as usize != input.len() - 8
    {
        return None;
    }
    Some(&input[12..])
}

pub(super) fn normalize(input: &[u8]) -> Option<Vec<u8>> {
    let mut rest = chunks(input)?;
    let mut format = None;
    let mut samples = None;
    while !rest.is_empty() {
        let n = number(rest.get(4..8)?) as usize;
        let payload = rest.get(8..8 + n)?;
        match &rest[..4] {
            b"fmt " if n == 16 && format.is_none() => format = Some(payload),
            b"data" if samples.is_none() => {
                duration(format?, n)?;
                samples = Some(payload);
            }
            b"fmt " | b"data" => return None,
            _ => {}
        }
        rest = rest.get(8 + n + (n % 2)..)?;
    }
    let data = samples?;
    let size = data.len() as u32;
    let mut out = Vec::with_capacity(data.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt \x10\0\0\0");
    out.extend_from_slice(format?);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(data);
    Some(out)
}

// The parent accepts only the fixed 44-byte envelope.
pub(super) fn validate(input: &[u8]) -> Option<i64> {
    let body = chunks(input)?;
    if body.get(..8)? != b"fmt \x10\0\0\0"
        || body.get(24..28)? != b"data"
        || number(body.get(28..32)?) as usize != body.len() - 32
    {
        return None;
    }
    duration(&body[8..24], body.len() - 32)
}

#[test]
fn stereo_and_corrupt_headers() {
    let mut wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0".to_vec();
    wav.extend(48000_u32.to_le_bytes());
    wav.extend(192000_u32.to_le_bytes());
    wav.extend(b"\x04\0\x10\0data\x04\0\0\0abcd");
    assert_eq!(validate(&wav), Some(1));
    assert_eq!(normalize(&wav).unwrap(), wav);
    for end in 0..wav.len() {
        assert_eq!(normalize(&wav[..end]), None);
        assert_eq!(validate(&wav[..end]), None);
    }
    for offset in [4, 16, 20, 22, 24, 28, 32, 34, 40] {
        let mut bad = wav.clone();
        bad[offset] ^= 1;
        assert_eq!(normalize(&bad), None);
        assert_eq!(validate(&bad), None);
    }
}
