use std::io::Cursor;

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, ImageFormat, ImageReader, Limits, RgbImage};

pub(crate) const MAX_SOURCE_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_NATIVE_EDGE_PX: u32 = 8000;
const NORMALIZED_EDGE_PX: u32 = 2048;
const MAX_DECODE_EDGE_PX: u32 = 30_000;
const MAX_DECODE_ALLOC_BYTES: u64 = 1024 * 1024 * 1024;
const JPEG_QUALITIES: [u8; 3] = [90, 75, 55];

pub(crate) fn prepare_for_vision(
    bytes: Vec<u8>,
    max_bytes: u64,
) -> Option<(&'static str, Vec<u8>)> {
    let format = image::guess_format(&bytes).ok()?;
    let (width, height) = reader(&bytes, format).into_dimensions().ok()?;
    if let Some(media_type) = native_media_type(format) {
        if bytes.len() as u64 <= max_bytes && width.max(height) <= MAX_NATIVE_EDGE_PX {
            return Some((media_type, bytes));
        }
    }
    if is_animated(&bytes, format)? {
        return None;
    }
    let flattened = on_white(&fit_edge(reader(&bytes, format).decode().ok()?));
    JPEG_QUALITIES
        .into_iter()
        .filter_map(|quality| encode_jpeg(&flattened, quality))
        .find(|encoded| encoded.len() as u64 <= max_bytes)
        .map(|encoded| ("image/jpeg", encoded))
}

fn native_media_type(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::WebP => Some("image/webp"),
        _ => None,
    }
}

fn decode_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE_PX);
    limits.max_image_height = Some(MAX_DECODE_EDGE_PX);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    limits
}

fn reader(bytes: &[u8], format: ImageFormat) -> ImageReader<Cursor<&[u8]>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(decode_limits());
    reader
}

fn is_animated(bytes: &[u8], format: ImageFormat) -> Option<bool> {
    match format {
        ImageFormat::Gif => {
            let frames = GifDecoder::new(Cursor::new(bytes)).ok()?.into_frames();
            Some(frames.take(2).count() > 1)
        }
        ImageFormat::Png => PngDecoder::new(Cursor::new(bytes)).ok()?.is_apng().ok(),
        ImageFormat::WebP => Some(WebPDecoder::new(Cursor::new(bytes)).ok()?.has_animation()),
        _ => Some(false),
    }
}

fn fit_edge(image: DynamicImage) -> DynamicImage {
    if image.width().max(image.height()) > NORMALIZED_EDGE_PX {
        image.resize(NORMALIZED_EDGE_PX, NORMALIZED_EDGE_PX, FilterType::Triangle)
    } else {
        image
    }
}

fn on_white(image: &DynamicImage) -> RgbImage {
    let rgba = image.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let blend = |channel: u8| {
            let alpha = u16::from(a);
            ((u16::from(channel) * alpha + 255 * (255 - alpha)) / 255) as u8
        };
        image::Rgb([blend(r), blend(g), blend(b)])
    })
}

fn encode_jpeg(image: &RgbImage, quality: u8) -> Option<Vec<u8>> {
    let mut encoded = Vec::new();
    JpegEncoder::new_with_quality(&mut encoded, quality)
        .encode_image(image)
        .ok()?;
    Some(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, Rgba, RgbaImage};

    fn encoded(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), format)
            .expect("encode fixture");
        bytes
    }

    fn noisy(width: u32, height: u32) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
            let seed = x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503);
            let [a, b, c, _] = seed.to_le_bytes();
            Rgba([a, b, c, 255])
        }))
    }

    fn dimensions(bytes: &[u8]) -> (u32, u32) {
        ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .expect("format")
            .into_dimensions()
            .expect("dimensions")
    }

    #[test]
    fn fitting_native_image_passes_unchanged() {
        let png = encoded(&noisy(32, 16), ImageFormat::Png);
        let prepared = prepare_for_vision(png.clone(), 1_000_000);
        assert_eq!(prepared, Some(("image/png", png)));
    }

    #[test]
    fn foreign_decodable_formats_become_jpeg() {
        for format in [ImageFormat::Bmp, ImageFormat::Tiff] {
            let source = encoded(&noisy(40, 30), format);
            let (media_type, bytes) = prepare_for_vision(source, 1_000_000).expect("judgeable");
            assert_eq!(media_type, "image/jpeg");
            assert_eq!(dimensions(&bytes), (40, 30));
        }
    }

    #[test]
    fn oversized_screenshot_is_shrunk_below_the_cap() {
        let source = encoded(&noisy(2600, 1400), ImageFormat::Png);
        let cap = 2_000_000;
        assert!(source.len() as u64 > cap);
        let (media_type, bytes) = prepare_for_vision(source, cap).expect("judgeable");
        assert_eq!(media_type, "image/jpeg");
        assert!(bytes.len() as u64 <= cap);
        let (width, height) = dimensions(&bytes);
        assert_eq!(width, NORMALIZED_EDGE_PX);
        assert!(height < 1400);
    }

    #[test]
    fn image_wider_than_the_api_allows_is_shrunk() {
        let source = encoded(
            &DynamicImage::new_rgb8(MAX_NATIVE_EDGE_PX + 1, 4),
            ImageFormat::Png,
        );
        let (_, bytes) = prepare_for_vision(source, 1_000_000).expect("judgeable");
        assert!(dimensions(&bytes).0 <= NORMALIZED_EDGE_PX);
    }

    #[test]
    fn transparent_pixels_turn_white_not_black() {
        let source = encoded(
            &DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 8, Rgba([0, 0, 0, 0]))),
            ImageFormat::Bmp,
        );
        let (_, bytes) = prepare_for_vision(source, 1_000_000).expect("judgeable");
        let decoded = image::load_from_memory(&bytes).expect("jpeg").to_rgb8();
        assert!(decoded
            .pixels()
            .all(|pixel| pixel.0.iter().all(|&c| c > 240)));
    }

    #[test]
    fn oversized_animation_is_not_flattened_to_one_frame() {
        let mut source = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut source);
            for _ in 0..2 {
                let frame = Frame::from_parts(
                    noisy(64, 64).to_rgba8(),
                    0,
                    0,
                    Delay::from_numer_denom_ms(100, 1),
                );
                encoder.encode_frame(frame).expect("frame");
            }
        }
        assert!(prepare_for_vision(source.clone(), 1_000_000).is_some());
        assert_eq!(prepare_for_vision(source, 100), None);
    }

    #[test]
    fn unknown_or_broken_data_is_not_judgeable() {
        let avif_header = b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf".to_vec();
        assert_eq!(prepare_for_vision(avif_header, 1_000_000), None);
        assert_eq!(
            prepare_for_vision(b"not an image".to_vec(), 1_000_000),
            None
        );
        assert_eq!(prepare_for_vision(vec![0; 64], 1_000_000), None);
    }
}
