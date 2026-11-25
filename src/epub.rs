//! Local, bounded EPUB 2/3 import. No extraction, network, scripts, or CSS execution.
use crate::{
    docx::{Block, Document},
    text::Heading,
};
use anyhow::{Context, Result};
use gpui::RenderImage;
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use std::{
    collections::HashMap,
    fs::File,
    io::{Cursor, Read, Seek},
    path::Path,
    sync::Arc,
};

const MIB: u64 = 1024 * 1024;
type Archive<R> = zip::ZipArchive<R>;

fn part<R: Read + Seek>(zip: &mut Archive<R>, name: &str, limit: u64) -> Result<Vec<u8>> {
    let file = zip
        .by_name(name)
        .with_context(|| format!("Missing EPUB part {name}"))?;
    anyhow::ensure!(file.size() <= limit, "EPUB part too large: {name}");
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= limit, "EPUB part too large: {name}");
    Ok(bytes)
}
fn attrs(
    e: &BytesStart<'_>,
    decoder: quick_xml::encoding::Decoder,
) -> Result<HashMap<String, String>> {
    e.attributes()
        .map(|a| {
            let a = a?;
            Ok((
                String::from_utf8_lossy(a.key.local_name().as_ref()).into_owned(),
                a.decode_and_unescape_value(decoder)?.into_owned(),
            ))
        })
        .collect()
}
// Resolve archive-relative URIs, including parent references and encoded names.
// Return only ZIP entry names, never filesystem paths or external URLs.
fn resolve(base: &str, href: &str) -> Option<String> {
    let decoded = percent_encoding::percent_decode_str(href)
        .decode_utf8()
        .ok()?;
    if decoded.contains([':', '\\', '\0']) || decoded.starts_with("//") {
        return None;
    }
    let (path, fragment) = decoded.split_once('#').unwrap_or((&decoded, ""));
    let path = path.split('?').next()?;
    let joined = if path.is_empty() {
        base.to_owned()
    } else if path.starts_with('/') {
        path.trim_start_matches('/').to_owned()
    } else {
        format!(
            "{}{path}",
            base.rsplit_once('/')
                .map(|(p, _)| format!("{p}/"))
                .unwrap_or_default()
        )
    };
    let mut components = Vec::new();
    for component in joined.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            other => components.push(other),
        }
    }
    if components.is_empty() {
        return None;
    }
    let mut result = components.join("/");
    if !fragment.is_empty() {
        result.push('#');
        result.push_str(fragment);
    }
    Some(result)
}

pub fn read(path: &Path) -> Result<Document> {
    let file = File::open(path)?;
    anyhow::ensure!(file.metadata()?.len() <= 128 * MIB, "EPUB exceeds 128 MiB");
    import(Archive::new(file).context("Not a supported EPUB ZIP container")?)
}

struct Item {
    path: String,
    media: String,
    properties: String,
}
fn import<R: Read + Seek>(mut zip: Archive<R>) -> Result<Document> {
    anyhow::ensure!(zip.len() <= 20_000, "EPUB has too many parts");
    let expanded: u64 = (0..zip.len())
        .map(|i| zip.by_index(i).map(|f| f.size()))
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .try_fold(0u64, |sum, size| sum.checked_add(size))
        .context("EPUB size overflow")?;
    anyhow::ensure!(expanded <= 256 * MIB, "EPUB expands beyond 256 MiB");
    anyhow::ensure!(
        part(&mut zip, "mimetype", 128)? == b"application/epub+zip",
        "Invalid EPUB mimetype"
    );
    let container = part(&mut zip, "META-INF/container.xml", MIB)?;
    let mut reader = Reader::from_reader(container.as_slice());
    let mut package = None;
    loop {
        match reader.read_event()? {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"rootfile" => {
                let a = attrs(&e, reader.decoder())?;
                if a.get("media-type")
                    .is_some_and(|s| s == "application/oebps-package+xml")
                {
                    package = a.get("full-path").and_then(|s| resolve("", s));
                    break;
                }
            }
            Event::DocType(_) => anyhow::bail!("EPUB container DTD is unsupported"),
            Event::Eof => break,
            _ => {}
        }
    }
    let package = package.context("No EPUB package found")?;
    let xml = part(&mut zip, &package, 4 * MIB)?;
    let mut reader = Reader::from_reader(xml.as_slice());
    let mut manifest = HashMap::new();
    let mut spine = Vec::new();
    let mut ncx = None;
    loop {
        match reader.read_event()? {
            Event::Start(e) | Event::Empty(e) => {
                let a = attrs(&e, reader.decoder())?;
                match e.local_name().as_ref() {
                    b"item" => {
                        if let (Some(id), Some(href), Some(media)) =
                            (a.get("id"), a.get("href"), a.get("media-type"))
                            && let Some(path) = resolve(&package, href)
                        {
                            manifest.insert(
                                id.clone(),
                                Item {
                                    path,
                                    media: media.clone(),
                                    properties: a.get("properties").cloned().unwrap_or_default(),
                                },
                            );
                        }
                    }
                    b"spine" => ncx = a.get("toc").cloned(),
                    b"itemref" if a.get("linear").is_none_or(|s| s != "no") => {
                        spine.push(a.get("idref").context("Missing EPUB spine idref")?.clone());
                    }
                    _ => {}
                }
            }
            Event::DocType(_) => anyhow::bail!("EPUB package DTD is unsupported"),
            Event::Eof => break,
            _ => {}
        }
    }
    anyhow::ensure!(
        !spine.is_empty() && spine.len() <= 2048,
        "EPUB has no readable spine or too many chapters"
    );
    let mut document = Document {
        blocks: Vec::new(),
        outline: None,
        targets: HashMap::new(),
    };
    let mut imported_bytes = 0;
    let mut image_bytes = 0;
    let mut fallback = Vec::new();
    for id in spine {
        let item = manifest
            .get(&id)
            .context("EPUB spine references a missing manifest item")?;
        anyhow::ensure!(
            matches!(item.media.as_str(), "application/xhtml+xml" | "text/html"),
            "Unsupported EPUB spine media: {}",
            item.media
        );
        let xml = part(&mut zip, &item.path, 16 * MIB)?;
        imported_bytes += xml.len() as u64;
        anyhow::ensure!(imported_bytes <= 64 * MIB, "EPUB text exceeds 64 MiB");
        let start = document.blocks.len();
        document.targets.insert(item.path.clone(), start as u32);
        chapter(&xml, &item.path, &mut zip, &mut document, &mut image_bytes).with_context(
            || {
                format!(
                    "Cannot read EPUB chapter {} (encrypted books are unsupported)",
                    item.path
                )
            },
        )?;
        if document.blocks.len() > start {
            let title = document.blocks[start..]
                .iter()
                .find_map(|b| match b {
                    Block::Paragraph { text, heading, .. } if *heading > 0 => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| {
                    item.path
                        .rsplit('/')
                        .next()
                        .unwrap_or(&item.path)
                        .to_owned()
                });
            fallback.push(Heading {
                title,
                page: start as u32,
                depth: 0,
            });
        }
    }
    anyhow::ensure!(
        !document.blocks.is_empty(),
        "EPUB contains no supported content"
    );
    let nav = manifest
        .values()
        .find(|i| i.properties.split_whitespace().any(|p| p == "nav"))
        .or_else(|| ncx.as_ref().and_then(|id| manifest.get(id)));
    let mut outline = if let Some(nav) = nav {
        let xml = part(&mut zip, &nav.path, 4 * MIB)?;
        navigation(&xml, &nav.path, &document.targets)?
    } else {
        Vec::new()
    };
    if outline.is_empty() {
        outline = fallback;
    }
    document.outline = Some(outline);
    Ok(document)
}

#[derive(Default)]
struct Paragraph {
    text: String,
    heading: u8,
    list: bool,
    links: Vec<String>,
}
impl Paragraph {
    fn flush(&mut self, blocks: &mut Vec<Block>) {
        let text = self.text.trim().to_owned();
        if !text.is_empty() {
            blocks.push(Block::Paragraph {
                text,
                heading: self.heading,
                list: self.list,
                links: std::mem::take(&mut self.links),
            });
        }
        self.text.clear();
        self.links.clear();
    }
    fn append(&mut self, text: &str) {
        for c in text.chars() {
            if c.is_whitespace() {
                if !self.text.ends_with(char::is_whitespace) {
                    self.text.push(' ');
                }
            } else {
                self.text.push(c);
            }
        }
    }
}
fn block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "section"
            | "article"
            | "li"
            | "blockquote"
            | "pre"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
    )
}
fn chapter<R: Read + Seek>(
    xml: &[u8],
    path: &str,
    zip: &mut Archive<R>,
    doc: &mut Document,
    image_bytes: &mut u64,
) -> Result<()> {
    let mut reader = Reader::from_reader(xml);
    let mut stack: Vec<String> = Vec::new();
    let mut p = Paragraph::default();
    loop {
        let event = reader.read_event()?;
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                let empty = matches!(event, Event::Empty(_));
                let a = attrs(e, reader.decoder())?;
                let readable = stack.iter().any(|s| s == "body")
                    && !stack.iter().any(|s| {
                        matches!(s.as_str(), "head" | "script" | "style" | "noscript" | "svg")
                    });
                if readable {
                    if block_tag(&name) {
                        p.flush(&mut doc.blocks);
                        p.heading = name
                            .strip_prefix('h')
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0);
                        p.list = name == "li" || stack.iter().any(|s| s == "li");
                    }
                    if let Some(id) = a.get("id") {
                        doc.targets
                            .insert(format!("{path}#{id}"), doc.blocks.len() as u32);
                    }
                    if name == "a"
                        && let Some(href) = a.get("href")
                    {
                        if ["https:", "http:", "mailto:"]
                            .iter()
                            .any(|s| href.to_ascii_lowercase().starts_with(s))
                        {
                            p.links.push(href.clone());
                        } else if let Some(target) = resolve(path, href) {
                            p.links.push(format!("epub:{target}"));
                        }
                    }
                    if name == "br" {
                        p.text.push('\n');
                    }
                    if matches!(name.as_str(), "td" | "th") && !p.text.is_empty() {
                        p.text.push_str(" | ");
                    }
                    if name == "tr" {
                        p.flush(&mut doc.blocks);
                    }
                    if name == "img" {
                        p.flush(&mut doc.blocks);
                        let image = a
                            .get("src")
                            .and_then(|s| resolve(path, s))
                            .and_then(|name| part(zip, &name, 8 * MIB).ok())
                            .and_then(|bytes| embedded_image(bytes).ok());
                        if let Some(image) = image {
                            *image_bytes += image.as_raw().len() as u64;
                            anyhow::ensure!(*image_bytes <= 32 * MIB, "EPUB images exceed 32 MiB");
                            doc.blocks.push(Block::Image(Arc::new(RenderImage::new(vec![
                                image::Frame::new(image),
                            ]))));
                        } else if let Some(alt) = a.get("alt") {
                            p.append(alt);
                        }
                    }
                }
                if !empty {
                    stack.push(name);
                }
                anyhow::ensure!(stack.len() <= 128, "EPUB markup nesting exceeds 128");
            }
            Event::End(e) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if block_tag(&name) || name == "tr" {
                    p.flush(&mut doc.blocks);
                    p.heading = 0;
                }
                stack.pop();
            }
            Event::Text(e) if visible(&stack) => p.append(&e.decode()?),
            Event::CData(e) if visible(&stack) => p.append(&e.decode()?),
            Event::GeneralRef(e) if visible(&stack) => {
                p.append(&quick_xml::escape::unescape(&format!("&{};", e.decode()?))?);
            }
            // EPUB 2 commonly includes a public XHTML DOCTYPE. Never resolve it;
            // reject custom/internal declarations rather than expanding entities.
            Event::DocType(e) => {
                anyhow::ensure!(!e.contains(&b'['), "EPUB internal DTD is unsupported")
            }
            Event::Eof => break,
            _ => {}
        }
        anyhow::ensure!(
            doc.blocks.len() <= 100_000 && p.text.len() <= 8 * MIB as usize,
            "EPUB content exceeds reader limits"
        );
    }
    anyhow::ensure!(stack.is_empty(), "Unclosed EPUB markup");
    p.flush(&mut doc.blocks);
    Ok(())
}
fn visible(stack: &[String]) -> bool {
    stack.iter().any(|s| s == "body")
        && !stack
            .iter()
            .any(|s| matches!(s.as_str(), "head" | "script" | "style" | "noscript" | "svg"))
}
fn embedded_image(bytes: Vec<u8>) -> Result<image::RgbaImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * MIB);
    reader.limits(limits);
    let mut pixels = reader.decode()?.thumbnail(1024, 1024).into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(pixels)
}

fn navigation(xml: &[u8], path: &str, targets: &HashMap<String, u32>) -> Result<Vec<Heading>> {
    let mut reader = Reader::from_reader(xml);
    let mut outline = Vec::new();
    let mut depth = 0usize;
    let mut href: Option<String> = None;
    let mut text = String::new();
    let mut label = false;
    let mut in_toc = false;
    loop {
        match reader.read_event()? {
            Event::Start(e) | Event::Empty(e) => {
                let a = attrs(&e, reader.decoder())?;
                match e.local_name().as_ref() {
                    b"nav" => {
                        in_toc = a
                            .get("type")
                            .is_some_and(|s| s.split_whitespace().any(|s| s == "toc"))
                    }
                    b"navMap" => in_toc = true,
                    b"li" | b"navPoint" if in_toc => {
                        if let Some(href) = href.take() {
                            add_heading(&mut outline, targets, path, &href, &text, depth);
                        }
                        depth += 1;
                        text.clear();
                    }
                    b"a" if in_toc => {
                        href = a.get("href").cloned();
                        text.clear();
                        label = true;
                    }
                    b"text" if in_toc => {
                        text.clear();
                        label = true;
                    }
                    b"content" if in_toc => {
                        if let Some(href) = a.get("src") {
                            add_heading(&mut outline, targets, path, href, &text, depth);
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(e) if label => text.push_str(&e.decode()?),
            Event::GeneralRef(e) if label => {
                text.push_str(&quick_xml::escape::unescape(&format!("&{};", e.decode()?))?)
            }
            Event::End(e) => match e.local_name().as_ref() {
                b"a" => {
                    if let Some(href) = href.take() {
                        add_heading(&mut outline, targets, path, &href, &text, depth);
                    }
                    label = false;
                }
                b"text" => label = false,
                b"li" | b"navPoint" if in_toc => depth = depth.saturating_sub(1),
                b"nav" | b"navMap" => in_toc = false,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
        anyhow::ensure!(
            depth <= 128 && outline.len() <= 10_000,
            "EPUB contents exceed reader limits"
        );
    }
    Ok(outline)
}
fn add_heading(
    outline: &mut Vec<Heading>,
    targets: &HashMap<String, u32>,
    base: &str,
    href: &str,
    text: &str,
    depth: usize,
) {
    if let Some(target) = resolve(base, href)
        && let Some(page) = targets.get(&target)
    {
        outline.push(Heading {
            title: text.split_whitespace().collect::<Vec<_>>().join(" "),
            page: *page,
            depth: depth.saturating_sub(1),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn book(chapter: &str) -> Result<Document> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let files = [
            ("mimetype", "application/epub+zip"),
            (
                "META-INF/container.xml",
                r#"<container><rootfiles><rootfile full-path="OPS/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "OPS/book.opf",
                r#"<package><manifest><item id="second" href="two.xhtml" media-type="application/xhtml+xml"/><item id="first" href="one.xhtml" media-type="application/xhtml+xml"/><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/></manifest><spine><itemref idref="first"/><itemref idref="second"/></spine></package>"#,
            ),
            ("OPS/one.xhtml", chapter),
            (
                "OPS/two.xhtml",
                "<html><body><h1 id='two'>Second</h1><p>Last chapter.</p></body></html>",
            ),
            (
                "OPS/nav.xhtml",
                "<html><body><nav epub:type='toc'><ol><li><a href='one.xhtml#first'>Start</a><ol><li><a href='two.xhtml#two'>Next</a></li></ol></li></ol></nav></body></html>",
            ),
        ];
        for (name, content) in files {
            zip.start_file(name, zip::write::SimpleFileOptions::default())?;
            zip.write_all(content.as_bytes())?;
        }
        let mut pixels = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(1, 2, image::Rgba([20, 40, 60, 128]))
            .write_to(&mut pixels, image::ImageFormat::Png)?;
        zip.start_file(
            "OPS/images/pic.png",
            zip::write::SimpleFileOptions::default(),
        )?;
        zip.write_all(pixels.get_ref())?;
        import(Archive::new(Cursor::new(zip.finish()?.into_inner()))?)
    }
    #[test]
    fn spine_order_contents_entities_links_and_no_script_text() -> Result<()> {
        let doc = book(
            "<!DOCTYPE html><html><head><title>Hidden</title></head><body><h1 id='first'>First &amp; foremost</h1><p>Hello <em>world</em>&nbsp;again.</p><script>bad()</script><ul><li>Item</li></ul><p><a href='two.xhtml#two'>Next</a><a href='https://example.com'>Web</a><img src='https://example.com/remote.png' alt='diagram'/></p></body></html>",
        )?;
        assert_eq!(doc.blocks[0].text(), "First & foremost");
        assert_eq!(doc.blocks[1].text(), "Hello world again.");
        assert!(
            matches!(&doc.blocks[2], Block::Paragraph { list: true, text, .. } if text == "Item")
        );
        assert!(
            !doc.blocks
                .iter()
                .any(|b| b.text().contains("bad()") || b.text().contains("Hidden"))
        );
        assert!(
            matches!(&doc.blocks[3], Block::Paragraph { links, .. } if links == &["epub:OPS/two.xhtml#two", "https://example.com"])
        );
        let outline = doc.outline.as_ref().unwrap();
        assert_eq!(outline.len(), 2);
        assert_eq!(outline[0].title, "Start");
        assert_eq!(outline[1].depth, 1);
        assert_eq!(doc.blocks[outline[1].page as usize].text(), "Second");
        Ok(())
    }
    #[test]
    fn local_images_render_and_deep_markup_is_rejected() -> Result<()> {
        let doc = book(
            "<html><body><h1 id='first'>Pictures</h1><img src='images/pic.png'/><p>After image</p></body></html>",
        )?;
        let Block::Image(image) = &doc.blocks[1] else {
            panic!("missing embedded image")
        };
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[60, 40, 20, 128]);
        assert_eq!(doc.blocks[2].text(), "After image");
        let nested = format!(
            "<html><body>{}text{}</body></html>",
            "<div>".repeat(129),
            "</div>".repeat(129)
        );
        assert!(book(&nested).is_err());
        Ok(())
    }
    #[test]
    fn archive_paths_are_local_and_normalized() {
        assert_eq!(
            resolve("OPS/text/one.xhtml", "../images/a%20b.png"),
            Some("OPS/images/a b.png".into())
        );
        assert_eq!(
            resolve("OPS/one.xhtml", "#chapter"),
            Some("OPS/one.xhtml#chapter".into())
        );
        for href in [
            "../../outside",
            "https://example.com/a",
            "file:///etc/passwd",
            "//host/file",
            "%2e%2e/%2e%2e/etc/passwd",
            "a%00b",
        ] {
            assert!(resolve("OPS/one.xhtml", href).is_none(), "{href}");
        }
    }
    #[test]
    fn custom_entities_and_malformed_chapters_fail() {
        assert!(
            book("<!DOCTYPE html [<!ENTITY x 'expand'>]><html><body>&x;</body></html>").is_err()
        );
        assert!(book("<html><body><p>broken</body></html>").is_err());
    }
    #[test]
    fn epub_two_ncx_contents_resolve_anchors() -> Result<()> {
        let targets = HashMap::from([("OPS/one.xhtml#first".into(), 4)]);
        let headings = navigation(br#"<ncx><navMap><navPoint><navLabel><text>Chapter &amp; one</text></navLabel><content src="one.xhtml#first"/></navPoint></navMap></ncx>"#, "OPS/toc.ncx", &targets)?;
        assert_eq!(headings.len(), 1);
        assert_eq!(headings[0].title, "Chapter & one");
        assert_eq!(headings[0].page, 4);
        Ok(())
    }
}
