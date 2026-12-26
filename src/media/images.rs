//! One fresh, single-threaded process per input. No database or object-store access.
use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, RgbImage,
    codecs::{
        jpeg::{JpegDecoder, JpegEncoder},
        png::{PngDecoder, PngEncoder},
    },
};
use rustix::process::{Resource, Rlimit};
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule, TargetArch,
};
use std::{
    io::{self, Cursor, Read, Write},
    path::Path,
    process::{ExitCode, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
    time::timeout,
};

const MIB: usize = 1 << 20;
const INPUT: usize = super::UPLOAD_LIMIT as usize;
// A full image and its preview as PNG, if neither compresses at all.
const OUTPUT: usize = 19 * MIB;
/// Twice the width of a phone in CSS pixels, for dense displays.
pub(super) const PREVIEW: u32 = 800;
/// Without visible loss on photographs. Text and drawings arrive as PNG.
const FULL_QUALITY: u8 = 90;
pub(super) const PREVIEW_QUALITY: u8 = 75;
const INVALID: u8 = 2;
static VIDEO: Semaphore = Semaphore::const_new(1);
static SLOTS: Semaphore = Semaphore::const_new(2);
// Uploads and remote files take turns in order of arrival.
const TURN: Duration = Duration::from_secs(5);

pub struct Still {
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}
pub struct Images {
    pub full: Still,
    pub preview: Still,
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    Invalid,
    Unavailable,
}

/// Pass the trusted Fedis executable and the bounded staged input.
/// Only a complete, successful attempt returns publishable bytes.
pub async fn normalize(executable: &Path, input: &[u8]) -> Result<Images, Failure> {
    if super::video::candidate(input) || input.starts_with(b"RIFF") {
        return Err(Failure::Invalid);
    }
    unpack(run(executable, input).await?).ok_or(Failure::Unavailable)
}

pub(crate) async fn wav(executable: &Path, input: &[u8]) -> Result<(Vec<u8>, i64), Failure> {
    let output = run(executable, input).await?;
    let ms = super::audio::validate(&output).ok_or(Failure::Unavailable)?;
    Ok((output, ms))
}

pub(super) async fn run(executable: &Path, input: &[u8]) -> Result<Vec<u8>, Failure> {
    if input.is_empty() || input.len() > INPUT {
        return Err(Failure::Invalid);
    }
    let slots = if super::video::candidate(input) {
        &VIDEO
    } else {
        &SLOTS
    };
    let _slot = timeout(TURN, slots.acquire())
        .await
        .map_err(|_| Failure::Unavailable)?
        .map_err(|_| Failure::Unavailable)?;
    timeout(Duration::from_secs(12), attempt(executable, input))
        .await
        .map_err(|_| Failure::Unavailable)?
}

async fn attempt(executable: &Path, input: &[u8]) -> Result<Vec<u8>, Failure> {
    // The isolated pair runs a test binary, which cannot start itself as this child.
    #[cfg(test)]
    let pair = std::env::var_os("FEDIS_PAIR_IMAGES");
    #[cfg(test)]
    let executable = pair.as_deref().map_or(executable, Path::new);
    let mut child = Command::new(executable)
        .arg("--image-child")
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| Failure::Unavailable)?;
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(input)
        .await
        .map_err(|_| Failure::Unavailable)?;
    drop(stdin);
    let mut output = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .take((OUTPUT + 1) as u64)
        .read_to_end(&mut output)
        .await
        .map_err(|_| Failure::Unavailable)?;
    if output.len() > OUTPUT {
        return Err(Failure::Unavailable);
    }
    let status = child.wait().await.map_err(|_| Failure::Unavailable)?;
    if status.code() == Some(INVALID as i32) {
        return Err(Failure::Invalid);
    }
    if !status.success() {
        return Err(Failure::Unavailable);
    }
    Ok(output)
}

fn valid(width: u32, height: u32) -> bool {
    (1..=super::MAX_AXIS).contains(&width)
        && (1..=super::MAX_AXIS).contains(&height)
        && width * height <= super::PIXELS
}

fn unpack(mut bytes: Vec<u8>) -> Option<Images> {
    let split = u32::from_be_bytes(bytes.split_last_chunk::<4>()?.1.to_owned()) as usize;
    bytes.truncate(bytes.len() - 4);
    if split > bytes.len() {
        return None;
    }
    let preview = still(bytes.split_off(split), PREVIEW_QUALITY)?;
    let full = still(bytes, FULL_QUALITY)?;
    if preview.width > PREVIEW.min(full.width) || preview.height > PREVIEW.min(full.height) {
        return None;
    }
    Some(Images { full, preview })
}

/// Check the wire envelope without decoding in the parent. Accept only the
/// layout of our own encoders, with no metadata or trailing payload.
pub(super) fn still(bytes: Vec<u8>, quality: u8) -> Option<Still> {
    if bytes.starts_with(b"\xff\xd8") {
        jpeg(bytes, quality)
    } else {
        png(bytes)
    }
}

/// What the encoder writes before the scan. Only the size varies.
fn preamble(quality: u8) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, quality)
        .encode_image(&RgbImage::new(1, 1))
        .ok()?;
    let scan = bytes.windows(4).position(|s| s == b"\xff\xda\0\x0c")?;
    bytes.truncate(scan + 14);
    Some(bytes)
}

fn jpeg(bytes: Vec<u8>, quality: u8) -> Option<Still> {
    // SOI, 18 bytes of JFIF, then marker, length and depth of the frame.
    const SIZE: usize = 25;
    let mut expected = preamble(quality)?;
    let (head, scan) = bytes.split_at_checked(expected.len())?;
    let size = head[SIZE..].first_chunk::<4>()?;
    expected[SIZE..SIZE + 4].copy_from_slice(size);
    let height = u16::from_be_bytes([size[0], size[1]]).into();
    let width = u16::from_be_bytes([size[2], size[3]]).into();
    // An escaped 0xff is data. Anything else would start another segment.
    let data = scan.strip_suffix(b"\xff\xd9")?;
    let marker = data
        .split(|&b| b == 0xff)
        .skip(1)
        .any(|rest| rest.first() != Some(&0));
    if head != expected || !valid(width, height) || data.is_empty() || marker {
        return None;
    }
    Some(Still {
        width,
        height,
        bytes,
        mime: "image/jpeg",
    })
}

// Only RGBA8 and critical chunks.
fn png(bytes: Vec<u8>) -> Option<Still> {
    let mut chunks = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut dimensions = None;
    let mut data = false;
    loop {
        let n = u32::from_be_bytes(chunks.get(..4)?.try_into().ok()?) as usize;
        let payload = chunks.get(8..8 + n)?;
        match chunks.get(4..8)? {
            b"IHDR" if dimensions.is_none() && payload.get(8..)? == [8, 6, 0, 0, 0] => {
                let w = u32::from_be_bytes(payload[..4].try_into().ok()?);
                let h = u32::from_be_bytes(payload[4..8].try_into().ok()?);
                if !valid(w, h) {
                    return None;
                }
                dimensions = Some((w, h));
            }
            b"IDAT" if dimensions.is_some() => data |= n > 0,
            b"IEND" if data && n == 0 && chunks.len() == 12 => break,
            _ => return None,
        }
        chunks = chunks.get(12 + n..)?;
    }
    let (width, height) = dimensions?;
    Some(Still {
        width,
        height,
        bytes,
        mime: "image/png",
    })
}

fn sandbox() -> Result<(), Box<dyn std::error::Error>> {
    for (resource, limit) in [
        (Resource::As, 256 * MIB as u64),
        (Resource::Cpu, 8),
        (Resource::Fsize, 0),
        (Resource::Core, 0),
    ] {
        rustix::process::setrlimit(
            resource,
            Rlimit {
                current: Some(limit),
                maximum: Some(limit),
            },
        )?;
    }
    use libc::*;
    let only = |arg, value| {
        SeccompRule::new(vec![SeccompCondition::new(
            arg,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::Eq,
            value,
        )?])
    };
    let rules = [
        (SYS_read, vec![only(0, 0)?]),
        (SYS_write, vec![only(0, 1)?]),
        (SYS_mmap, vec![only(4, u32::MAX as u64)?]),
        (SYS_brk, vec![]),
        (SYS_munmap, vec![]),
        (SYS_mremap, vec![]),
        (SYS_madvise, vec![]),
        (SYS_futex, vec![]),
        (SYS_exit, vec![]),
        (SYS_exit_group, vec![]),
    ];
    let filter: BpfProgram = SeccompFilter::new(
        rules.into_iter().collect(),
        SeccompAction::Errno(EPERM as u32),
        SeccompAction::Allow,
        TargetArch::x86_64,
    )?
    .try_into()?;
    seccompiler::apply_filter(&filter)?;
    // Fail closed if the installed filter permits either forbidden operation.
    if std::fs::File::open("/")
        .err()
        .and_then(|e| e.raw_os_error())
        != Some(EPERM)
        || std::os::unix::net::UnixDatagram::unbound()
            .err()
            .and_then(|e| e.raw_os_error())
            != Some(EPERM)
    {
        return Err("sandbox probe failed".into());
    }
    Ok(())
}

#[doc(hidden)]
pub fn child() -> ExitCode {
    if std::env::vars_os().next().is_some() || sandbox().is_err() {
        return ExitCode::FAILURE;
    }
    let mut bytes = Vec::new();
    if io::stdin()
        .take((INPUT + 1) as u64)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    let output = if super::video::candidate(&bytes) {
        super::video::normalize(&bytes)
    } else if bytes.starts_with(b"RIFF") {
        super::audio::normalize(&bytes)
    } else {
        process(&bytes)
    };
    let Some(output) = output else {
        return INVALID.into();
    };
    let mut stdout = io::stdout().lock();
    if stdout
        .write_all(&output)
        .and_then(|_| stdout.flush())
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn process(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() > INPUT {
        return None;
    }
    let input = Cursor::new(bytes);
    let format = image::guess_format(bytes).ok()?;
    let mut decoder: Box<dyn ImageDecoder> = match format {
        ImageFormat::Jpeg if bytes.ends_with(&[0xff, 0xd9]) => {
            Box::new(JpegDecoder::new(input).ok()?)
        }
        ImageFormat::Png if bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82") => {
            let png = PngDecoder::new(input).ok()?;
            if png.is_apng().ok()? {
                return None;
            }
            Box::new(png)
        }
        _ => return None,
    };
    let (w, h) = decoder.dimensions();
    if !valid(w, h) {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    let mut out = Vec::new();
    if format == ImageFormat::Jpeg {
        encode_jpeg(&image.to_rgb8(), FULL_QUALITY, &mut out)?;
    } else {
        encode_png(&image, &mut out)?;
    }
    let split = out.len() as u32;
    preview(&image, &mut out)?;
    out.extend(split.to_be_bytes());
    (out.len() <= OUTPUT).then_some(out)
}

pub(super) fn preview(image: &DynamicImage, out: &mut Vec<u8>) -> Option<()> {
    let small;
    let image = if image.width().max(image.height()) > PREVIEW {
        small = image.thumbnail(PREVIEW, PREVIEW);
        &small
    } else {
        image
    };
    if image.color().has_alpha() && image.to_rgba8().pixels().any(|p| p[3] < u8::MAX) {
        encode_png(image, out)
    } else {
        encode_jpeg(&image.to_rgb8(), PREVIEW_QUALITY, out)
    }
}

fn encode_jpeg(image: &RgbImage, quality: u8, out: &mut Vec<u8>) -> Option<()> {
    let start = out.len();
    JpegEncoder::new_with_quality(&mut *out, quality)
        .encode_image(image)
        .ok()?;
    let check = image::load_from_memory_with_format(&out[start..], ImageFormat::Jpeg)
        .ok()?
        .into_rgb8();
    // Compression changes even pure noise by less than this on average.
    let limit = 48 * image.len() as u64;
    let change = || {
        let pairs = image.iter().zip(check.iter());
        pairs.map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>()
    };
    (check.dimensions() == image.dimensions() && change() < limit).then_some(())
}

fn encode_png(image: &DynamicImage, out: &mut Vec<u8>) -> Option<()> {
    let start = out.len();
    let rgba = image.to_rgba8();
    PngEncoder::new(&mut *out)
        .write_image(
            &rgba,
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    let check = image::load_from_memory_with_format(&out[start..], ImageFormat::Png).ok()?;
    (check.into_rgba8() == rgba).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    #[tokio::test]
    async fn discards_partial_output_on_crash() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("crash");
        fs::write(
            &executable,
            b"#!/bin/sh\ncat >/dev/null\nprintf partial\nkill -9 $$\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            normalize(&executable, b"input").await.err(),
            Some(Failure::Unavailable)
        );
    }

    #[test]
    fn refuses_foreign_output() {
        let picture = RgbImage::from_fn(9, 5, |x, y| image::Rgb([x as u8 * 28, y as u8 * 50, 7]));
        let mut photo = Vec::new();
        encode_jpeg(&picture, PREVIEW_QUALITY, &mut photo).unwrap();
        let mut drawing = Vec::new();
        encode_png(&picture.into(), &mut drawing).unwrap();
        let check = |bytes: &[u8]| {
            still(bytes.to_vec(), PREVIEW_QUALITY).map(|s| (s.width, s.height, s.mime))
        };
        assert_eq!(check(&photo), Some((9, 5, "image/jpeg")));
        assert_eq!(check(&drawing), Some((9, 5, "image/png")));
        // Tables of another quality are not what the child was told to write.
        assert!(still(photo.clone(), FULL_QUALITY).is_none());

        let insert =
            |bytes: &[u8], at: usize, extra: &[u8]| [&bytes[..at], extra, &bytes[at..]].concat();
        let end = photo.len() - 2;
        let comment = b"\xff\xfe\0\x08secret";
        let chunk = b"\0\0\0\x03tEXta\0b\0\0\0\0";
        for bad in [
            insert(&photo, 2, comment),
            insert(&photo, 20, b"\xff\xe1\0\x08Exif\0\0"),
            insert(&photo, end, comment),
            insert(&photo, end, b"\xff"),
            insert(&photo, end, b"\xff\xd0"),
            insert(&photo, photo.len(), b"trailing"),
            // A second image after the first.
            insert(&photo, photo.len(), &photo),
            photo[..end].to_vec(),
            photo[..preamble(PREVIEW_QUALITY).unwrap().len()].to_vec(),
            [
                &photo[..preamble(PREVIEW_QUALITY).unwrap().len()],
                b"\xff\xd9",
            ]
            .concat(),
            b"\xff\xd8\xff\xd9".to_vec(),
            insert(&drawing, 33, chunk),
            insert(&drawing, drawing.len(), b"trailing"),
            drawing[..drawing.len() - 12].to_vec(),
        ] {
            assert_eq!(check(&bad), None);
        }
        for size in [[0, 0, 0, 9], [0, 5, 0, 0], [32, 1, 0, 1], [16, 0, 16, 0]] {
            let mut bad = photo.clone();
            bad[25..29].copy_from_slice(&size);
            assert_eq!(check(&bad), None);
        }
        // One more byte in the tables, the frame or the scan header.
        for at in 0..preamble(PREVIEW_QUALITY).unwrap().len() {
            let mut bad = photo.clone();
            bad[at] ^= 1;
            assert_eq!(check(&bad).is_some(), (25..29).contains(&at), "{at}");
        }
    }

    #[test]
    fn output_fits_its_limit() {
        // Noise with transparency compresses worst and stays PNG twice.
        let mut seed = 1_u32;
        let noise = image::RgbaImage::from_fn(2048, 2048, |_, _| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            image::Rgba(seed.to_le_bytes())
        });
        let mut full = Vec::new();
        encode_png(&noise.into(), &mut full).unwrap();
        // The thumbnail averages the noise. Take the worst preview directly.
        let small = 4 * (PREVIEW * PREVIEW) as usize;
        assert!(full.len() + small + small / 64 + 4 <= OUTPUT);

        // Nothing but noise survives the check of the encoder as well.
        let colors = RgbImage::from_fn(256, 256, |_, _| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            image::Rgb([seed as u8, (seed >> 8) as u8, (seed >> 16) as u8])
        });
        for quality in [FULL_QUALITY, PREVIEW_QUALITY] {
            assert!(encode_jpeg(&colors, quality, &mut Vec::new()).is_some());
        }
    }

    #[tokio::test]
    async fn independent_video_capacity_and_interruption() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("child");
        let input = b"YUV4MPEG2 W2 H2 F1:1 Ip A1:1 C420jpeg\nFRAME\nabcdef";
        let result = crate::media::video::normalize(input).unwrap();
        fs::write(dir.path().join("child.result"), result).unwrap();
        fs::write(
            &executable,
            b"#!/bin/sh\ncat >/dev/null\ncat \"$0.result\"\nkill -9 $$\n",
        )
        .unwrap();

        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            crate::media::video::convert(&executable, input).await.err(),
            Some(Failure::Unavailable)
        );
        let _busy = VIDEO.try_acquire().unwrap();
        assert_eq!(
            run(&executable, input).await.err(),
            Some(Failure::Unavailable)
        );
        let mut image = Vec::new();
        encode_png(&DynamicImage::new_rgba8(2, 2), &mut image).unwrap();
        fs::write(dir.path().join("child.result"), process(&image).unwrap()).unwrap();
        fs::write(
            &executable,
            b"#!/bin/sh\ncat >/dev/null\ncat \"$0.result\"\n",
        )
        .unwrap();
        assert_eq!(normalize(&executable, &image).await.unwrap().full.width, 2);
    }
}
