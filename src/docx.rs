//! Bounded, text-first OOXML import. Never extracts archives or follows external resources.
use anyhow::{Context, Result};
use gpui::RenderImage;
use quick_xml::{Reader, events::Event};
use std::{
    collections::HashMap,
    fs::File,
    io::{Cursor, Read},
    path::Path,
    sync::Arc,
};

#[derive(Clone)]
pub enum Block {
    Paragraph {
        text: String,
        heading: u8,
        list: bool,
        links: Vec<String>,
    },
    Table(Vec<Vec<String>>),
    Image(Arc<RenderImage>),
}
impl Block {
    pub fn text(&self) -> String {
        match self {
            Self::Paragraph { text, .. } => text.clone(),
            Self::Table(rows) => rows
                .iter()
                .map(|r| r.join("\t"))
                .collect::<Vec<_>>()
                .join("\n"),
            Self::Image(_) => String::new(),
        }
    }
}
pub struct Document {
    pub blocks: Vec<Block>,
    pub outline: Option<Vec<crate::text::Heading>>,
    pub targets: HashMap<String, u32>,
}

fn entry<R: Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>> {
    let file = zip
        .by_name(name)
        .with_context(|| format!("Missing DOCX part {name}"))?;
    anyhow::ensure!(file.size() <= limit, "DOCX part is too large: {name}");
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= limit,
        "DOCX part is too large: {name}"
    );
    Ok(bytes)
}
fn attributes(
    e: &quick_xml::events::BytesStart<'_>,
    decoder: quick_xml::encoding::Decoder,
) -> HashMap<String, String> {
    e.attributes()
        .filter_map(|a| a.ok())
        .filter_map(|a| {
            Some((
                String::from_utf8_lossy(a.key.local_name().as_ref()).into_owned(),
                a.decode_and_unescape_value(decoder).ok()?.into_owned(),
            ))
        })
        .collect()
}
fn image_path(target: &str) -> Option<String> {
    let target = target.trim_start_matches('/');
    let path = if target.starts_with("word/") {
        target.to_owned()
    } else {
        format!("word/{target}")
    };
    (!path.split('/').any(|p| p == "..") && path.starts_with("word/media/")).then_some(path)
}

pub fn read(path: &Path) -> Result<Document> {
    let file = File::open(path)?;
    anyhow::ensure!(
        file.metadata()?.len() <= 128 * 1024 * 1024,
        "DOCX exceeds 128 MiB"
    );
    import(zip::ZipArchive::new(file).context("Not a supported DOCX ZIP container")?)
}
fn import<R: Read + std::io::Seek>(mut zip: zip::ZipArchive<R>) -> Result<Document> {
    anyhow::ensure!(zip.len() <= 20_000, "DOCX has too many parts");
    let mut relationships = HashMap::new();
    if let Ok(xml) = entry(&mut zip, "word/_rels/document.xml.rels", 2 * 1024 * 1024) {
        let mut reader = Reader::from_reader(xml.as_slice());
        loop {
            match reader.read_event()? {
                Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"Relationship" => {
                    let a = attributes(&e, reader.decoder());
                    if let (Some(id), Some(target)) = (a.get("Id"), a.get("Target")) {
                        relationships.insert(
                            id.clone(),
                            (
                                target.clone(),
                                a.get("TargetMode").is_some_and(|v| v == "External"),
                            ),
                        );
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
    }
    let xml = entry(&mut zip, "word/document.xml", 16 * 1024 * 1024)?;
    let mut reader = Reader::from_reader(xml.as_slice());
    let mut blocks = Vec::new();
    let mut text = String::new();
    let mut heading = 0;
    let mut list = false;
    let mut links = Vec::new();
    let mut text_node = false;
    let mut deleted = 0usize;
    let mut table: Option<Vec<Vec<String>>> = None;
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut pictures = Vec::new();
    let mut image_bytes = 0usize;
    let mut in_paragraph = false;
    loop {
        match reader.read_event().context("Malformed Word XML")? {
            Event::Empty(e) if e.local_name().as_ref() == b"t" => {}
            Event::Start(e) | Event::Empty(e) => {
                let name = e.local_name();
                let name = name.as_ref();
                let a = attributes(&e, reader.decoder());
                match name {
                    b"del" => deleted += 1,
                    b"p" => {
                        in_paragraph = true;
                        text.clear();
                        heading = 0;
                        list = false;
                        links.clear();
                    }
                    b"t" => text_node = true,
                    b"pStyle" => {
                        if let Some(style) = a.get("val") {
                            heading = style
                                .to_ascii_lowercase()
                                .strip_prefix("heading")
                                .and_then(|n| n.parse::<u8>().ok())
                                .unwrap_or(0)
                                .min(6);
                        }
                    }
                    b"numPr" => list = true,
                    b"tab" if deleted == 0 => text.push('\t'),
                    b"br" | b"cr" if deleted == 0 => text.push('\n'),
                    b"tbl" => {
                        anyhow::ensure!(table.is_none(), "Nested DOCX tables are not supported");
                        table = Some(Vec::new());
                    }
                    b"tr" => row.clear(),
                    b"tc" => cell.clear(),
                    b"hyperlink" => {
                        if let Some((uri, true)) = a.get("id").and_then(|id| relationships.get(id))
                        {
                            links.push(uri.clone());
                        }
                    }
                    b"blip" => {
                        if let Some((target, false)) =
                            a.get("embed").and_then(|id| relationships.get(id))
                            && let Some(path) = image_path(target)
                            && let Ok(bytes) = entry(&mut zip, &path, 8 * 1024 * 1024)
                        {
                            let mut limits = image::Limits::default();
                            limits.max_image_width = Some(4096);
                            limits.max_image_height = Some(4096);
                            limits.max_alloc = Some(32 * 1024 * 1024);
                            let mut image = image::ImageReader::new(Cursor::new(bytes))
                                .with_guessed_format()?;
                            image.limits(limits);
                            if let Ok(image) = image.decode() {
                                let mut pixels = image.thumbnail(1024, 1024).into_rgba8();
                                image_bytes += pixels.as_raw().len();
                                anyhow::ensure!(
                                    image_bytes <= 32 * 1024 * 1024,
                                    "DOCX embedded images exceed 32 MiB"
                                );
                                for p in pixels.pixels_mut() {
                                    p.0.swap(0, 2);
                                }
                                pictures.push(Block::Image(Arc::new(RenderImage::new(vec![
                                    image::Frame::new(pixels),
                                ]))));
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(e) if text_node && deleted == 0 => {
                text.push_str(&quick_xml::escape::unescape(&e.decode()?)?)
            }
            Event::GeneralRef(e) if text_node && deleted == 0 => {
                let value = format!("&{};", e.decode()?);
                text.push_str(&quick_xml::escape::unescape(&value)?);
            }
            Event::End(e) => match e.local_name().as_ref() {
                b"t" => text_node = false,
                b"del" => deleted = deleted.saturating_sub(1),
                b"p" if in_paragraph => {
                    if table.is_some() {
                        if !cell.is_empty() {
                            cell.push('\n')
                        }
                        cell.push_str(&text);
                    } else if !text.is_empty() {
                        blocks.push(Block::Paragraph {
                            text: std::mem::take(&mut text),
                            heading,
                            list,
                            links: std::mem::take(&mut links),
                        });
                    }
                    blocks.append(&mut pictures);
                    in_paragraph = false;
                }
                b"tc" => row.push(std::mem::take(&mut cell)),
                b"tr" => {
                    if let Some(table) = &mut table {
                        table.push(std::mem::take(&mut row));
                    }
                }
                b"tbl" => {
                    if let Some(rows) = table.take() {
                        blocks.push(Block::Table(rows));
                    }
                }
                _ => {}
            },
            Event::DocType(_) => anyhow::bail!("DOCX DTDs are not supported"),
            Event::Eof => break,
            _ => {}
        }
        anyhow::ensure!(
            blocks.len() <= 100_000 && text.len() <= 8 * 1024 * 1024,
            "DOCX content exceeds reader limits"
        );
    }
    anyhow::ensure!(!blocks.is_empty(), "Document contains no supported content");
    Ok(Document {
        blocks,
        outline: None,
        targets: HashMap::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn word_semantics_entities_tables_and_no_external_fetch() -> Result<()> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )?;
        zip.write_all(br#"<w:document xmlns:w="w"><w:body><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Title &amp; more</w:t></w:r></w:p><w:p><w:pPr><w:numPr/></w:pPr><w:r><w:t>Item</w:t></w:r><w:del><w:r><w:t>removed</w:t></w:r></w:del></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#)?;
        let bytes = zip.finish()?.into_inner();
        let doc = import(zip::ZipArchive::new(Cursor::new(bytes))?)?;
        assert!(
            matches!(&doc.blocks[0],Block::Paragraph{heading:1,text,..} if text=="Title & more")
        );
        assert!(matches!(&doc.blocks[1],Block::Paragraph{list:true,text,..} if text=="Item"));
        assert_eq!(doc.blocks[2].text(), "Cell");
        assert!(image_path("../outside.png").is_none());
        Ok(())
    }
}
