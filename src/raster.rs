//! Bounded image decoding off the UI thread; pixels leave in GPUI BGRA order.
use crate::pdf::{Page, Request};
use anyhow::{Context, Result};
use image::{DynamicImage, ImageReader, RgbaImage};
use std::{fs::File, io::BufReader, path::Path};

const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;
pub struct Document {
    frames: Vec<RgbaImage>,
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
    let mut decoder = reader.into_decoder()?;
    use image::ImageDecoder;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height)?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(Document {
        frames: vec![image.into_rgba8()],
    })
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
            .map(|f| f.height() as f32 / f.width() as f32)
            .collect()
    }
    pub fn cover(&self) -> RgbaImage {
        bgra(image::imageops::thumbnail(&self.frames[0], 180, 180))
    }
    pub fn render(&self, request: &Request) -> Result<Page> {
        let source = &self.frames[(request.view.page as usize).min(self.frames.len() - 1)];
        let rotated = match request.view.rotation % 4 {
            1 => image::imageops::rotate90(source),
            2 => image::imageops::rotate180(source),
            3 => image::imageops::rotate270(source),
            _ => source.clone(),
        };
        let width = request.width.clamp(64, 4096) as u32;
        let height = ((u64::from(width) * u64::from(rotated.height()) / u64::from(rotated.width()))
            .max(1))
        .min(u64::from(u32::MAX)) as u32;
        let mut output = bgra(image::imageops::thumbnail(
            &rotated,
            width,
            height.min(4096),
        ));
        if request.view.dark {
            for pixel in output.pixels_mut() {
                for channel in &mut pixel.0[..3] {
                    *channel = 255 - *channel;
                }
            }
        }
        Ok(Page {
            pages: self.frames.len() as u32,
            width: output.width(),
            height: output.height(),
            pixels: output.into_raw(),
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
