//! One extension registry for opening, completion, and format labels.
use std::path::Path;

pub const IMAGES: &[&str] = &["png"];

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
    extension(path) == "docx"
}
pub fn supported(path: &Path) -> bool {
    extension(path) == "pdf" || is_reflow(path) || is_image(path)
}
pub fn label(path: &Path) -> String {
    extension(path).to_ascii_uppercase()
}
pub fn description() -> String {
    format!("PDF, DOCX, {}", IMAGES.join(", ").to_ascii_uppercase())
}
