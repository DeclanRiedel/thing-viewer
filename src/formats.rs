//! One extension registry for opening, completion, and format labels.
use std::path::Path;

pub const IMAGES: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "tif", "tiff"];

pub fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}
pub fn is_image(path: &Path) -> bool {
    IMAGES.contains(&extension(path).as_str())
}
pub fn is_reflow(path: &Path) -> bool {
    matches!(extension(path).as_str(), "docx" | "epub")
}
pub fn supported(path: &Path) -> bool {
    extension(path) == "pdf" || is_reflow(path) || is_image(path)
}
pub fn label(path: &Path) -> String {
    extension(path).to_ascii_uppercase()
}
pub fn description() -> String {
    format!(
        "PDF, DOCX, EPUB, {}",
        IMAGES.join(", ").to_ascii_uppercase()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registered_images_are_case_insensitive() {
        for ext in IMAGES {
            assert!(supported(Path::new(&format!("image.{ext}"))));
            assert!(is_image(Path::new(&format!(
                "image.{}",
                ext.to_ascii_uppercase()
            ))));
        }
        assert!(!supported(Path::new("file.exe")));
    }
}
