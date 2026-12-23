#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use fedis::media::images::{Failure, normalize};
use image::{
    ExtendedColorType, ImageEncoder,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
};
use std::path::Path;

fn fedis() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_fedis"))
}

#[tokio::test]
async fn rotates_strips_and_resizes() {
    let exif = b"II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0secret-location";
    let mut pixels = vec![0; 1600 * 64 * 3];
    pixels[..1600 * 32 * 3].fill(255);
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new(&mut jpeg);
    encoder.set_exif_metadata(exif.to_vec()).unwrap();
    encoder
        .write_image(&pixels, 1600, 64, ExtendedColorType::Rgb8)
        .unwrap();
    let mut png = Vec::new();
    let mut encoder = PngEncoder::new(&mut png);
    encoder.set_exif_metadata(exif.to_vec()).unwrap();
    encoder
        .write_image(&pixels, 1600, 64, ExtendedColorType::Rgb8)
        .unwrap();
    for (input, mime) in [(jpeg, "image/jpeg"), (png, "image/png")] {
        assert!(input.windows(15).any(|s| s == b"secret-location"));
        let images = normalize(fedis(), &input).await.unwrap();
        // Drawings and screenshots arrive as PNG and stay exact in full size.
        for (file, w, h, mime) in [
            (images.full, 64, 1600, mime),
            (images.preview, 32, 800, "image/jpeg"),
        ] {
            assert_eq!((file.width, file.height, file.mime), (w, h, mime));
            for tag in [b"eXIf".as_slice(), b"Exif", b"secret-location"] {
                assert!(!file.bytes.windows(tag.len()).any(|s| s == tag));
            }
            let decoded = image::load_from_memory(&file.bytes).unwrap().to_rgba8();
            assert_eq!(decoded.dimensions(), (w, h));
            assert!(decoded.get_pixel(1, 1)[0] < 10);
            assert!(decoded.get_pixel(w - 2, 1)[0] > 245);
        }
    }
}

#[tokio::test]
async fn keeps_transparency() {
    let encode = |w, h, pixel: fn(u32, u32) -> [u8; 4]| {
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(
                &image::RgbaImage::from_fn(w, h, |x, y| image::Rgba(pixel(x, y))),
                w,
                h,
                ExtendedColorType::Rgba8,
            )
            .unwrap();
        bytes
    };
    for (w, h) in [(40, 20), (1000, 500)] {
        // Transparent on the left and half transparent on the right.
        let input = if w == 40 {
            encode(w, h, |x, _| [200, 40, 0, if x < 20 { 0 } else { 128 }])
        } else {
            encode(w, h, |x, _| [200, 40, 0, if x < 500 { 0 } else { 128 }])
        };
        let images = normalize(fedis(), &input).await.unwrap();
        for file in [images.full, images.preview] {
            assert_eq!(file.mime, "image/png");
            let decoded = image::load_from_memory(&file.bytes).unwrap().to_rgba8();
            assert_eq!(decoded.get_pixel(1, 1)[3], 0);
            assert_eq!(decoded.get_pixel(file.width - 2, 1)[3], 128);
        }
    }
    // An unused alpha channel does not make a preview heavier.
    let images = normalize(fedis(), &encode(40, 20, |x, y| [x as u8, y as u8, 0, 255]))
        .await
        .unwrap();
    assert_eq!(
        (images.full.mime, images.preview.mime),
        ("image/png", "image/jpeg")
    );
}

#[tokio::test]
async fn rejects_invalid_and_oversize() {
    for (w, h) in [(8193, 1), (2049, 2048), (2048, 2048)] {
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(&vec![0; (w * h) as usize], w, h, ExtendedColorType::L8)
            .unwrap();
        if w == 2048 {
            let pair = normalize(fedis(), &bytes).await.unwrap();
            assert_eq!(pair.full.width, w);
            continue;
        }
        assert_eq!(
            normalize(fedis(), &bytes).await.err(),
            Some(Failure::Invalid)
        );
    }
    for bytes in [
        b"GIF89a".to_vec(),
        b"\xff\xd8\xffcorrupt\xff\xd9".to_vec(),
        vec![0; 8388609],
    ] {
        assert_eq!(
            normalize(fedis(), &bytes).await.err(),
            Some(Failure::Invalid)
        );
    }
}
