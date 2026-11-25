//! Bounded image decoding off the UI thread; pixels leave in GPUI BGRA order.
use crate::pdf::{Page, Request};
use anyhow::{Context, Result};
use image::{DynamicImage, ImageReader, RgbaImage};
use std::{
    fs::File,
    io::{BufReader, Read, Seek},
    path::Path,
};

const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;
pub struct Document {
    frames: Vec<RgbaImage>,
    delays: Vec<image::Delay>,
}
fn check_dimensions(width: u32, height: u32) -> Result<()> {
    anyhow::ensure!(
        width > 0 && height > 0 && u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "Image exceeds 32 megapixels"
    );
    Ok(())
}
fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(MAX_BYTES);
    limits
}
pub fn read(path: &Path) -> Result<Document> {
    let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    anyhow::ensure!(file.metadata()?.len() <= MAX_BYTES, "Image exceeds 128 MiB");
    decode(file)
}
fn decode(file: impl std::io::Read + std::io::Seek) -> Result<Document> {
    let mut reader = ImageReader::new(BufReader::new(file)).with_guessed_format()?;
    reader.limits(limits());
    use image::{AnimationDecoder, ImageDecoder};
    if reader.format() == Some(image::ImageFormat::Gif) {
        let mut decoder = image::codecs::gif::GifDecoder::new(reader.into_inner())?;
        decoder.set_limits(limits())?;
        check_dimensions(decoder.dimensions().0, decoder.dimensions().1)?;
        return animation(decoder.into_frames());
    }
    if reader.format() == Some(image::ImageFormat::WebP) {
        let mut decoder = image::codecs::webp::WebPDecoder::new(reader.into_inner())?;
        decoder.set_limits(limits())?;
        check_dimensions(decoder.dimensions().0, decoder.dimensions().1)?;
        if decoder.has_animation() {
            return animation(decoder.into_frames());
        }
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        return Ok(Document {
            frames: vec![image.into_rgba8()],
            delays: Vec::new(),
        });
    }
    if reader.format() == Some(image::ImageFormat::Tiff) {
        let mut bytes = Vec::new();
        reader
            .into_inner()
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() as u64 <= MAX_BYTES, "TIFF exceeds 128 MiB");
        return tiff_pages(bytes);
    }
    static_image(reader)
}
fn static_image<R: std::io::BufRead + Seek>(mut reader: ImageReader<R>) -> Result<Document> {
    use image::ImageDecoder;
    reader.limits(limits());
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height)?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(Document {
        frames: vec![image.into_rgba8()],
        delays: Vec::new(),
    })
}
fn tiff_pages(mut bytes: Vec<u8>) -> Result<Document> {
    let mut decoder = tiff::decoder::Decoder::new(std::io::Cursor::new(&bytes))?;
    let mut offsets = Vec::new();
    let mut total = 0u64;
    loop {
        let (width, height) = decoder.dimensions()?;
        check_dimensions(width, height)?;
        total += u64::from(width) * u64::from(height) * 4;
        anyhow::ensure!(
            total <= MAX_BYTES && offsets.len() < 1024,
            "TIFF exceeds 128 MiB decoded or 1024 pages"
        );
        offsets.push(
            decoder
                .ifd_pointer()
                .context("Missing TIFF page directory")?
                .0,
        );
        if !decoder.more_images() {
            break;
        }
        decoder.next_image()?;
    }
    drop(decoder);
    let little = bytes.starts_with(b"II");
    let big_tiff = bytes.get(2..4) == Some(if little { &[43, 0] } else { &[0, 43] });
    let mut frames = Vec::new();
    for offset in offsets {
        // TIFF offsets are absolute. Point the in-memory header at each validated
        // directory so image's decoder handles all pixel types and orientation.
        // The source file and remaining directories are never modified.
        if big_tiff {
            bytes[8..16].copy_from_slice(&if little {
                offset.to_le_bytes()
            } else {
                offset.to_be_bytes()
            });
        } else {
            let offset = u32::try_from(offset)?;
            bytes[4..8].copy_from_slice(&if little {
                offset.to_le_bytes()
            } else {
                offset.to_be_bytes()
            });
        }
        let reader =
            ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Tiff);
        frames.extend(static_image(reader)?.frames);
    }
    Ok(Document {
        frames,
        delays: Vec::new(),
    })
}
fn animation(frames: image::Frames<'_>) -> Result<Document> {
    let mut document = Document {
        frames: Vec::new(),
        delays: Vec::new(),
    };
    let mut bytes = 0;
    for frame in frames {
        let frame = frame?;
        bytes += frame.buffer().as_raw().len() as u64;
        anyhow::ensure!(
            bytes <= MAX_BYTES && document.frames.len() < 256,
            "Animation exceeds 128 MiB or 256 frames"
        );
        // Zero-delay animations must still give the UI time to present each frame.
        let (n, d) = frame.delay().numer_denom_ms();
        document
            .delays
            .push(image::Delay::from_numer_denom_ms(n.max(20 * d), d));
        document.frames.push(frame.into_buffer());
    }
    anyhow::ensure!(!document.frames.is_empty(), "Image has no frames");
    Ok(document)
}
fn bgra(mut image: RgbaImage) -> RgbaImage {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    image
}
impl Document {
    pub fn ratios(&self) -> Vec<f32> {
        self.frames
            .iter()
            .take(self.pages())
            .map(|f| f.height() as f32 / f.width() as f32)
            .collect()
    }
    fn pages(&self) -> usize {
        if self.delays.is_empty() {
            self.frames.len()
        } else {
            1
        }
    }
    pub fn cover(&self) -> RgbaImage {
        bgra(image::imageops::thumbnail(&self.frames[0], 180, 180))
    }
    pub fn render(&self, request: &Request) -> Result<Page> {
        let animated = self.delays.len() > 1;
        let frames = if animated {
            self.frames.as_slice()
        } else {
            let page = (request.view.page as usize).min(self.pages() - 1);
            &self.frames[page..=page]
        };
        let mut rendered = Vec::new();
        for (index, source) in frames.iter().enumerate() {
            let rotated = match request.view.rotation % 4 {
                1 => image::imageops::rotate90(source),
                2 => image::imageops::rotate180(source),
                3 => image::imageops::rotate270(source),
                _ => source.clone(),
            };
            let width = request.width.clamp(64, 4096) as u32;
            let height = (u64::from(width) * u64::from(rotated.height())
                / u64::from(rotated.width()))
            .clamp(1, 4096) as u32;
            // Bound the whole rendered animation, not only each frame.
            let factor = ((64. * 1024. * 1024.)
                / (4. * width as f64 * height as f64 * frames.len() as f64))
                .sqrt()
                .min(1.);
            let mut output = bgra(image::imageops::thumbnail(
                &rotated,
                (width as f64 * factor).max(1.) as u32,
                (height as f64 * factor).max(1.) as u32,
            ));
            if request.view.dark {
                for pixel in output.pixels_mut() {
                    for channel in &mut pixel.0[..3] {
                        *channel = 255 - *channel;
                    }
                }
            }
            rendered.push(image::Frame::from_parts(
                output,
                0,
                0,
                self.delays
                    .get(index)
                    .copied()
                    .unwrap_or_else(|| image::Delay::from_numer_denom_ms(100, 1)),
            ));
        }
        let first = rendered[0].buffer();
        Ok(Page {
            pages: self.pages() as u32,
            width: first.width(),
            height: first.height(),
            pixels: first.as_raw().clone(),
            animation: animated.then_some(rendered),
            cover: None,
            text: Default::default(),
            links: Vec::new(),
            outline: None,
            ratios: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::View;
    #[test]
    fn tiff_pages_decode_in_order_with_different_sizes_and_depths() -> Result<()> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        {
            let mut encoder = tiff::encoder::TiffEncoder::new(&mut bytes)?;
            encoder.write_image::<tiff::encoder::colortype::RGB8>(2, 1, &[255, 0, 0, 0, 255, 0])?;
            encoder.write_image::<tiff::encoder::colortype::Gray16>(1, 2, &[0, 65535])?;
        }
        let doc = decode(std::io::Cursor::new(bytes.into_inner()))?;
        assert_eq!(doc.pages(), 2);
        assert_eq!(doc.frames[0].dimensions(), (2, 1));
        assert_eq!(doc.frames[1].dimensions(), (1, 2));
        assert_eq!(doc.frames[1].get_pixel(0, 1).0, [255, 255, 255, 255]);
        let request = Request {
            generation: 1,
            path: "scan.tif".into(),
            view: View {
                page: 1,
                ..View::default()
            },
            width: 64,
        };
        let page = doc.render(&request)?;
        assert_eq!(page.pages, 2);
        assert_eq!((page.width, page.height), (64, 128));
        assert!(page.animation.is_none());
        Ok(())
    }
    #[test]
    fn gif_animation_preserves_frames_delays_and_colors() -> Result<()> {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
                encoder.encode_frame(image::Frame::from_parts(
                    RgbaImage::from_pixel(3, 2, image::Rgba(color)),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(80, 1),
                ))?;
            }
        }
        let doc = decode(std::io::Cursor::new(bytes))?;
        assert_eq!(doc.frames.len(), 2);
        let request = Request {
            generation: 1,
            path: "test.gif".into(),
            view: View::default(),
            width: 64,
        };
        let page = doc.render(&request)?;
        assert_eq!(page.pages, 1);
        let frames = page.animation.unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].delay().numer_denom_ms(), (80, 1));
        assert_eq!(frames[0].buffer().get_pixel(0, 0).0, [0, 0, 255, 255]);
        assert_eq!(frames[1].buffer().get_pixel(0, 0).0, [0, 255, 0, 255]);
        assert!(animation(image::Frames::new(Box::new(std::iter::empty()))).is_err());
        Ok(())
    }
    #[test]
    fn webp_transparency_roundtrips() -> Result<()> {
        let source = RgbaImage::from_pixel(3, 2, image::Rgba([20, 40, 60, 128]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        source.write_to(&mut bytes, image::ImageFormat::WebP)?;
        let doc = decode(std::io::Cursor::new(bytes.into_inner()))?;
        assert_eq!(doc.frames[0], source);
        Ok(())
    }
    #[test]
    fn jpeg_decodes_without_pdfium() -> Result<()> {
        let source = image::RgbImage::from_pixel(3, 2, image::Rgb([200, 40, 10]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        source.write_to(&mut bytes, image::ImageFormat::Jpeg)?;
        let doc = decode(std::io::Cursor::new(bytes.into_inner()))?;
        assert_eq!(doc.frames[0].dimensions(), (3, 2));
        let pixel = doc.frames[0].get_pixel(0, 0).0;
        assert!(pixel[0] > 190 && pixel[1] < 50 && pixel[2] < 20);
        assert_eq!(pixel[3], 255);
        assert!(decode(std::io::Cursor::new(b"not an image")).is_err());
        Ok(())
    }
    #[test]
    fn png_pixels_rotation_cover_and_limits() -> Result<()> {
        let source = RgbaImage::from_pixel(3, 2, image::Rgba([20, 40, 60, 128]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        source.write_to(&mut bytes, image::ImageFormat::Png)?;
        let doc = decode(std::io::Cursor::new(bytes.into_inner()))?;
        let mut request = Request {
            generation: 1,
            path: "test.png".into(),
            view: View::default(),
            width: 64,
        };
        let page = doc.render(&request)?;
        assert_eq!((page.width, page.height), (64, 42));
        assert_eq!(&page.pixels[..4], &[60, 40, 20, 128]);
        assert_eq!(doc.cover().get_pixel(0, 0).0, [60, 40, 20, 128]);
        request.view.rotation = 1;
        request.view.dark = true;
        let page = doc.render(&request)?;
        assert_eq!((page.width, page.height), (64, 96));
        assert_eq!(&page.pixels[..4], &[195, 215, 235, 128]);
        assert!(check_dimensions(u32::MAX, u32::MAX).is_err());
        assert!(check_dimensions(0, 1).is_err());
        Ok(())
    }
}
