use super::*;

const PNG: &[u8] = include_bytes!("fixtures/alpha.png");
const JPEG: &[u8] = include_bytes!("fixtures/solid.jpg");
const WEBP: &[u8] = include_bytes!("fixtures/alpha.webp");
const LOSSY_WEBP: &[u8] = include_bytes!("fixtures/alpha-lossy.webp");
const BMP: &[u8] = include_bytes!("fixtures/colors.bmp");
const GIF: &[u8] = include_bytes!("fixtures/first.gif");

#[test]
fn decodes_png_transparency_and_opaque_jpeg() {
    let png = decode(PNG).unwrap();
    assert_eq!(
        (png.width, png.height, png.format),
        (3, 2, ImagePreviewFormat::Png)
    );
    assert_eq!(
        &png.rgba[..12],
        &[255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0]
    );
    assert!(png.has_transparency);
    assert_eq!(png.bytes(), 24);

    let jpeg = decode(JPEG).unwrap();
    assert_eq!(
        (jpeg.width, jpeg.height, jpeg.format),
        (16, 16, ImagePreviewFormat::Jpeg)
    );
    assert_eq!(jpeg.rgba.len(), 16 * 16 * 4);
    assert!(!jpeg.has_transparency);
    for px in jpeg.rgba.as_chunks::<4>().0 {
        assert_eq!(px[3], 255);
        assert!(
            px[..3]
                .iter()
                .zip([40u8, 120, 200])
                .all(|(value, expected)| value.abs_diff(expected) <= 3)
        );
    }
}

#[test]
fn decodes_bmp_and_lossless_and_lossy_webp() {
    let bmp = decode(BMP).unwrap();
    assert_eq!(
        (bmp.width, bmp.height, bmp.format),
        (3, 2, ImagePreviewFormat::Bmp)
    );
    assert_eq!(
        &bmp.rgba[..12],
        &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255]
    );
    assert!(!bmp.has_transparency);
    let webp = decode(WEBP).unwrap();
    assert!(webp.has_transparency);
    assert_eq!(
        (webp.width, webp.height, webp.format),
        (3, 2, ImagePreviewFormat::WebP)
    );
    assert_eq!(&webp.rgba[..8], &[255, 0, 0, 255, 0, 255, 0, 128]);
    assert_eq!(webp.rgba[11], 0);
    let lossy = decode(LOSSY_WEBP).unwrap();
    assert_eq!((lossy.width, lossy.height), (3, 2));
    assert_eq!(
        [lossy.rgba[3], lossy.rgba[7], lossy.rgba[11]],
        [255, 128, 0]
    );
}

#[test]
fn animated_images_have_only_first_static_frame() {
    for (bytes, format) in [
        (GIF, ImagePreviewFormat::Gif),
        (
            include_bytes!("fixtures/first.webp").as_slice(),
            ImagePreviewFormat::WebP,
        ),
        (
            include_bytes!("fixtures/first.png").as_slice(),
            ImagePreviewFormat::Png,
        ),
    ] {
        let preview = decode(bytes).unwrap();
        assert_eq!(
            (preview.width, preview.height, preview.format),
            (3, 2, format)
        );
        assert!(!preview.has_transparency);
        assert_eq!(preview.rgba, [255, 0, 0, 255].repeat(6));
    }
}

#[test]
fn rejects_unsupported_and_corrupt_data_without_text_false_positive() {
    for bytes in [
        b"".as_slice(),
        b"BMhello, this is a text file",
        "GIF89a обычный текст".as_bytes(),
        b"RIFF1234WEBP Ordinary text",
        b"RIFFabcdWEBPVP8X ordinary text",
        b"<svg xmlns='http://www.w3.org/2000/svg'/>",
        b"PK\x03\x04\0",
        b"\0\0\x01\0",
    ] {
        assert!(probe(bytes).is_none());
        assert_eq!(
            decode(bytes).unwrap_err(),
            ImagePreviewError::UnsupportedFormat
        );
    }
    assert!(is_image_path(Path::new("server-icon.PNG")));
    assert!(is_image_path(Path::new("name.JpEg")));
    assert!(!is_image_path(Path::new("image.txt")));
    for bytes in [PNG, JPEG, WEBP, LOSSY_WEBP, GIF, BMP] {
        let len = bytes.len().min(18);
        assert!(decode(&bytes[..len]).is_err());
        assert!(probe(&bytes[..bytes.len().min(64)]).is_some());
    }
}

#[test]
fn checks_png_jpeg_gif_and_bmp_dimensions_before_pixel_allocation() {
    let mut huge = PNG.to_vec();
    huge[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(
        decode(&huge).unwrap_err(),
        ImagePreviewError::DimensionsTooLarge
    );
    let mut product = PNG.to_vec();
    product[16..20].copy_from_slice(&8192u32.to_be_bytes());
    product[20..24].copy_from_slice(&8192u32.to_be_bytes());
    assert_eq!(
        decode(&product).unwrap_err(),
        ImagePreviewError::DimensionsTooLarge
    );

    let sof = JPEG
        .windows(2)
        .position(|bytes| bytes == [0xff, 0xc0])
        .unwrap();
    let mut huge = JPEG.to_vec();
    huge[sof + 5..sof + 7].copy_from_slice(&65535u16.to_be_bytes());
    huge[sof + 7..sof + 9].copy_from_slice(&65535u16.to_be_bytes());
    assert_eq!(
        decode(&huge).unwrap_err(),
        ImagePreviewError::DimensionsTooLarge
    );

    let mut huge = GIF.to_vec();
    huge[6..10].copy_from_slice(&[0xff; 4]);
    assert_eq!(
        decode(&huge).unwrap_err(),
        ImagePreviewError::DimensionsTooLarge
    );

    // Маленький logical screen не должен обходить бюджет, если сам
    // вложенный GIF-кадр заявляет огромные размеры.
    let mut frame = GIF.to_vec();
    let separator = frame.iter().position(|&byte| byte == 0x2c).unwrap();
    frame[separator + 5..separator + 9].copy_from_slice(&[0xff; 4]);
    assert!(decode(&frame).is_err());

    let mut huge = BMP.to_vec();
    huge[18..22].copy_from_slice(&8192u32.to_le_bytes());
    huge[22..26].copy_from_slice(&8192u32.to_le_bytes());
    assert_eq!(
        decode(&huge).unwrap_err(),
        ImagePreviewError::DimensionsTooLarge
    );
}

#[test]
fn rejects_webp_mismatched_bitstream_header_and_invalid_chunks() {
    // У lossу WebP с прозрачностью VP8X описывает canvas, а VP8 — отдельный кадр.
    let mut large = LOSSY_WEBP.to_vec();
    let vp8 = large.windows(4).position(|bytes| bytes == b"VP8 ").unwrap();
    large[vp8 + 14..vp8 + 16].copy_from_slice(&16383u16.to_le_bytes());
    large[vp8 + 16..vp8 + 18].copy_from_slice(&16383u16.to_le_bytes());
    assert_eq!(
        decode(&large).unwrap_err(),
        ImagePreviewError::DimensionsTooLarge
    );
    let mut mismatched = LOSSY_WEBP.to_vec();
    mismatched[vp8 + 14..vp8 + 16].copy_from_slice(&4u16.to_le_bytes());
    assert_eq!(
        decode(&mismatched).unwrap_err(),
        ImagePreviewError::DecodeFailed
    );
    let mut invalid = WEBP.to_vec();
    invalid[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode(&invalid).is_err());
    let mut invalid = WEBP.to_vec();
    invalid.extend_from_slice(b"VP8L\xff\xff\xff\xff");
    assert_eq!(
        decode(&invalid).unwrap_err(),
        ImagePreviewError::DecodeFailed
    );
}

#[test]
fn input_budget_is_independent_of_decoded_dimensions() {
    let mut large = vec![0; MAX_IMAGE_INPUT_BYTES + 1];
    large[..PNG.len()].copy_from_slice(PNG);
    assert_eq!(
        decode(&large).unwrap_err(),
        ImagePreviewError::InputTooLarge
    );
}
