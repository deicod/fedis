//! Single-stream progressive YUV4MPEG2 or full-canvas animated GIF.
//! All decoding and output verification runs inside the existing sandbox.
use super::{
    FPS, FRAMES, UPLOAD_LIMIT, VIDEO_MS, VIDEO_PIXELS,
    images::{self, Failure, Png},
};
use image::{DynamicImage, RgbImage, RgbaImage};
use std::path::Path;

pub(crate) struct Video {
    pub full: VideoBytes,
    pub preview: Png,
    pub millis: i64,
    pub kind: &'static str,
}

pub(crate) struct VideoBytes {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub(crate) fn candidate(input: &[u8]) -> bool {
    input.starts_with(b"YUV4MPEG2") || input.starts_with(b"GIF")
}

fn dimensions(w: u32, h: u32) -> Option<()> {
    (w > 0 && h > 0 && w <= super::MAX_AXIS && h <= super::MAX_AXIS && w * h <= VIDEO_PIXELS)
        .then_some(())
}

pub(crate) async fn convert(exe: &Path, input: &[u8]) -> Result<Video, Failure> {
    unpack(images::run(exe, input).await?).ok_or(Failure::Unavailable)
}

fn unpack(mut bytes: Vec<u8>) -> Option<Video> {
    let [split, w, h, ms] = bytes
        .split_last_chunk::<16>()?
        .1
        .as_chunks::<4>()
        .0
        .first_chunk::<4>()?
        .map(u32::from_be_bytes);
    dimensions(w, h)?;
    bytes.truncate(bytes.len() - 16);
    if split as u64 > UPLOAD_LIMIT || split as usize >= bytes.len() || !(1..=VIDEO_MS).contains(&ms)
    {
        return None;
    }
    let preview = images::png(bytes.split_off(split as usize))?;
    if preview.width > w.min(images::PREVIEW) || preview.height > h.min(images::PREVIEW) {
        return None;
    }
    let kind = if bytes.starts_with(b"GIF89a")
        && bytes.ends_with(b";")
        && bytes.get(6..10)? == [w as u16, h as u16].map(u16::to_le_bytes).as_flattened()
    {
        "gifv"
    } else if bytes.starts_with(format!("YUV4MPEG2 W{w} H{h} F").as_bytes()) {
        "video"
    } else {
        return None;
    };
    Some(Video {
        full: VideoBytes {
            bytes,
            width: w,
            height: h,
        },
        preview,
        millis: ms.into(),
        kind,
    })
}

pub(super) fn normalize(input: &[u8]) -> Option<Vec<u8>> {
    if input.len() as u64 > UPLOAD_LIMIT {
        return None;
    }
    let convert = if input.starts_with(b"GIF") {
        animation
    } else {
        video
    };
    let (mut output, first, ms) = convert(input)?;
    if output.len() as u64 > UPLOAD_LIMIT {
        return None;
    }
    let (check, preview, duration) = convert(&output)?;
    if check != output || preview != first || duration != ms {
        return None;
    }
    let header = [output.len() as u32, first.width(), first.height(), ms];
    let limit = images::PREVIEW;
    if first.width().max(first.height()) > limit {
        images::encode(&first.thumbnail(limit, limit), &mut output)?;
    } else {
        images::encode(&first, &mut output)?;
    }
    output.extend(header.map(u32::to_be_bytes).as_flattened());
    Some(output)
}

type Clip = (Vec<u8>, DynamicImage, u32);

fn animation(input: &[u8]) -> Option<Clip> {
    let mut options = gif::DecodeOptions::new();
    options.check_frame_consistency(true);
    options.check_lzw_end_code(true);
    let mut decoder = options.read_info(input).ok()?;
    let (w, h) = (decoder.width(), decoder.height());
    dimensions(w.into(), h.into())?;
    let palette = decoder.global_palette().unwrap_or_default().to_owned();
    let mut encoder = gif::Encoder::new(Vec::new(), w, h, &palette).ok()?;
    encoder.set_repeat(gif::Repeat::Infinite).ok()?;
    let (mut frames, mut ms, mut first) = (0, 0, None);
    while let Some(frame) = decoder.read_next_frame().ok()? {
        frames += 1;
        ms += u32::from(frame.delay) * 10;
        if frames > FRAMES
            || ms > VIDEO_MS
            || u32::from(frame.delay) * 10 * FPS < 1000
            || (frame.width, frame.height) != (w, h)
            || frame.needs_user_input
        {
            return None;
        }
        let colors = frame.palette.as_ref().unwrap_or(&palette);
        if frame.buffer.iter().any(|&i| i as usize * 3 >= colors.len()) {
            return None;
        }
        if first.is_none() {
            let mut image = RgbaImage::new(w.into(), h.into());
            for (p, &i) in image.pixels_mut().zip(frame.buffer.iter()) {
                let n = i as usize * 3;
                if Some(i) != frame.transparent {
                    *p = image::Rgba([colors[n], colors[n + 1], colors[n + 2], 255]);
                }
            }
            first = Some(DynamicImage::ImageRgba8(image));
        }
        encoder.write_frame(frame).ok()?;
        if encoder.get_ref().len() as u64 >= UPLOAD_LIMIT {
            return None;
        }
    }
    if frames < 2 {
        return None;
    }
    Some((encoder.into_inner().ok()?, first?, ms))
}

fn video(input: &[u8]) -> Option<Clip> {
    let end = input.iter().take(256).position(|&b| b == b'\n')?;
    let mut fields = std::str::from_utf8(&input[..end])
        .ok()?
        .split_ascii_whitespace();
    if fields.next()? != "YUV4MPEG2" {
        return None;
    }
    let w = fields.next()?.strip_prefix('W')?.parse::<u32>().ok()?;
    let h = fields.next()?.strip_prefix('H')?.parse::<u32>().ok()?;
    dimensions(w, h)?;
    let (rate, scale) = fields.next()?.strip_prefix('F')?.split_once(':')?;
    let rate = rate.parse::<u32>().ok()? as u64;
    let scale = scale.parse::<u32>().ok()? as u64;
    if !w.is_multiple_of(2)
        || !h.is_multiple_of(2)
        || rate == 0
        || rate > scale * u64::from(FPS)
        || fields.next()? != "Ip"
        || !matches!(fields.next()?, "A1:1" | "A0:0")
        || !matches!(fields.next()?, "C420jpeg" | "C420")
        || fields.any(|f| !f.starts_with('X') || f == "XCOLORRANGE=FULL")
    {
        return None;
    }
    let mut output = format!("YUV4MPEG2 W{w} H{h} F{rate}:{scale} Ip A1:1 C420jpeg\n").into_bytes();
    let mut rest = &input[end + 1..];
    let size = (w * h) as usize;
    let mut frames = 0;
    let mut first = None;
    while !rest.is_empty() {
        frames += 1;
        if frames > FRAMES {
            return None;
        }
        rest = rest.strip_prefix(b"FRAME\n")?;
        let data = rest.get(..size * 3 / 2)?;
        rest = &rest[data.len()..];
        if first.is_none() {
            // Limited-range BT.601 with a shared chroma sample per 2x2 block.
            first = Some(DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| {
                let uv = size + (y / 2 * (w / 2) + x / 2) as usize;
                let l = 298 * (i32::from(data[(y * w + x) as usize]) - 16);
                let u = i32::from(data[uv]) - 128;
                let v = i32::from(data[uv + size / 4]) - 128;
                let channel = |c: i32| ((l + c + 128) >> 8).clamp(0, 255) as u8;
                image::Rgb([
                    channel(409 * v),
                    channel(-100 * u - 208 * v),
                    channel(516 * u),
                ])
            })));
        }
        output.extend(b"FRAME\n");
        output.extend(data);
    }
    let ms = (u64::from(frames) * scale * 1000).div_ceil(rate);
    (ms <= u64::from(VIDEO_MS)).then_some((output, first?, ms as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn clip(rate: &str, n: usize) -> Vec<u8> {
        let mut input = format!("YUV4MPEG2 W2 H2 F{rate} Ip A1:1 C420jpeg\n").into_bytes();
        input.extend(b"FRAME\nabcdef".repeat(n));
        input
    }

    #[test]
    fn bounded_video() {
        let at_limit = normalize(&clip("6:1", 60)).unwrap();
        assert_eq!(unpack(at_limit).unwrap().millis, 10000);
        for invalid in [
            clip("6:1", 0),
            clip("25:1", 61),
            clip("26:1", 1),
            clip("1:11", 1),
            clip("1:0", 1),
            vec![0; UPLOAD_LIMIT as usize + 1],
        ] {
            assert!(normalize(&invalid).is_none());
        }
        assert!(dimensions(512, 512).is_some());
        assert!(dimensions(514, 512).is_none());
        let mut truncated = clip("2:1", 2);
        truncated.pop();
        assert!(normalize(&truncated).is_none());
    }

    #[test]
    fn bounded_animation() {
        for (n, delay, valid) in [
            (1, 10, false),
            (2, 3, false),
            (2, 4, true),
            (2, 501, false),
            (61, 4, false),
        ] {
            let mut encoder = gif::Encoder::new(Vec::new(), 1, 1, &[0, 0, 0, 1, 1, 1]).unwrap();
            for i in 0..n {
                encoder
                    .write_frame(&gif::Frame {
                        width: 1,
                        height: 1,
                        delay,
                        buffer: vec![i % 2].into(),
                        ..Default::default()
                    })
                    .unwrap();
            }
            let bytes = encoder.into_inner().unwrap();
            assert_eq!(normalize(&bytes).is_some(), valid);
            assert!(normalize(&bytes[..bytes.len() - 1]).is_none());
        }
    }
}
