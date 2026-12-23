//! One fresh, single-threaded process per input. No database or object-store access.
use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat,
    codecs::{
        jpeg::JpegDecoder,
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
const OUTPUT: usize = 17 * MIB;
pub(super) const PREVIEW: u32 = 400;
const INVALID: u8 = 2;
static VIDEO: Semaphore = Semaphore::const_new(1);
static SLOTS: Semaphore = Semaphore::const_new(2);
// Uploads and remote files take turns in order of arrival.
const TURN: Duration = Duration::from_secs(5);

pub struct Png {
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}
pub struct Images {
    pub full: Png,
    pub preview: Png,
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
    let preview = png(bytes.split_off(split))?;
    let full = png(bytes)?;
    if preview.width > PREVIEW.min(full.width) || preview.height > PREVIEW.min(full.height) {
        return None;
    }
    Some(Images { full, preview })
}

// Check the wire envelope without running a codec in the parent. Accept only
// the encoder's RGBA8 layout and critical chunks, with no trailing payload.
pub(super) fn png(bytes: Vec<u8>) -> Option<Png> {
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
    Some(Png {
        width,
        height,
        bytes,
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
    let mut decoder: Box<dyn ImageDecoder> = match image::guess_format(bytes).ok()? {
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
    encode(&image, &mut out)?;
    let split = out.len() as u32;
    if w.max(h) > PREVIEW {
        encode(&image.thumbnail(PREVIEW, PREVIEW), &mut out)?;
    } else {
        out.extend_from_within(..);
    }
    out.extend(split.to_be_bytes());
    (out.len() <= OUTPUT).then_some(out)
}

pub(super) fn encode(image: &DynamicImage, out: &mut Vec<u8>) -> Option<()> {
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
        encode(&DynamicImage::new_rgba8(2, 2), &mut image).unwrap();
        fs::write(dir.path().join("child.result"), process(&image).unwrap()).unwrap();
        fs::write(
            &executable,
            b"#!/bin/sh\ncat >/dev/null\ncat \"$0.result\"\n",
        )
        .unwrap();
        assert_eq!(normalize(&executable, &image).await.unwrap().full.width, 2);
    }
}
