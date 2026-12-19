//! Explicit local OCR. Select a source page or pixel rectangle before running
//! recognition; never read adjacent pages or return text outside that rectangle.
use super::{Preview, image_dimensions, range, snapshot, tool, tool_bytes};
use anyhow::{Context, Result, ensure};
use std::{fs::File, io::Write, path::Path};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Region {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl Region {
    fn parse(s: &str, width: u32, height: u32) -> Result<Self> {
        let mut values = s.split(',');
        let mut next = || -> Result<u32> { Ok(values.next().context("use x,y,width,height in pixels")?.parse()?) };
        let r = Self { x: next()?, y: next()?, w: next()?, h: next()? };
        ensure!(
            values.next().is_none()
                && r.w != 0
                && r.h != 0
                && r.x < width
                && r.y < height
                && r.w <= width - r.x
                && r.h <= height - r.y,
            "region must fit inside the original image"
        );
        Ok(r)
    }

    fn anchor(self) -> String {
        format!("{},{},{},{}", self.x, self.y, self.w, self.h)
    }
}

fn language(s: &str) -> Result<&str> {
    let lang =
        if s == "ocr" { "eng" } else { s.strip_prefix("ocr:").context("use #ocr or #ocr:<installed language>")? };
    ensure!(
        lang.len() <= 28
            && lang
                .split('+')
                .all(|s| (2..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')),
        "use installed OCR language codes such as eng or tur+eng"
    );
    Ok(lang)
}

pub(super) fn page_request(selector: &str) -> Result<(&str, usize)> {
    let (ocr, page) = selector.split_once("@page=").context("select one page, for example #ocr:eng@page=2")?;
    let lang = language(ocr)?;
    let (page, _) = range(page, 1)?;
    Ok((lang, page))
}

pub(super) fn validate(original: &mut File, path: &Path, selector: &str) -> Result<()> {
    let ext = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) { "png" } else { "jpg" };
    let (w, h) = image_dimensions(original, ext)?;
    ensure!(w != 0 && h != 0 && u64::from(w) * u64::from(h) <= 24_000_000, "unsupported image dimensions");
    if let Some(r) = selector.strip_prefix("region=") {
        Region::parse(r, w, h)?;
    } else {
        let (ocr, r) = selector.split_once('@').map_or((selector, None), |(a, b)| (a, Some(b)));
        language(ocr)?;
        if let Some(r) = r {
            Region::parse(r, w, h)?;
        }
    }
    Ok(())
}

/// One physical page per request; the raster bounds also bound OCR work.
pub(super) fn pdf_ocr(original: &mut File, selector: &str) -> Result<Preview> {
    let (lang, page) = page_request(selector)?;
    let scratch = snapshot(original, "pdf")?;
    let page_s = page.to_string();
    let bytes = tool_bytes(
        "pdftoppm",
        &[
            "-q",
            "-png",
            "-scale-to",
            "1600",
            "-singlefile",
            "-f",
            &page_s,
            "-l",
            &page_s,
            &scratch.path().to_string_lossy(),
        ],
        10 * 1024 * 1024,
    )?;
    let raster = store_png(&bytes)?;
    let text = tool("tesseract", &[&raster.path().to_string_lossy(), "stdout", "-l", lang])?;
    let evidence = !text.trim().is_empty();
    let text = if text.trim().is_empty() { "No OCR text found." } else { text.trim() };
    Ok(Preview {
        evidence,
        kind: "PDF OCR",
        text: format!("[#page={page}] local OCR ({lang}); verify against original\n{text}"),
    })
}

fn store_png(bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    ensure!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "local converter did not produce a PNG");
    let mut tmp = tempfile::Builder::new().suffix(".png").tempfile()?;
    tmp.write_all(bytes)?;
    tmp.flush()?;
    Ok(tmp)
}

pub(super) fn inspect(original: &mut File, path: &Path, selector: &str) -> Result<Preview> {
    let png = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let ext = if png { "png" } else { "jpg" };
    let (w, h) = image_dimensions(original, ext)?;
    ensure!(
        u64::from(w) * u64::from(h) <= 24_000_000 && w != 0 && h != 0,
        "image dimensions exceed the local preview limit"
    );
    let info = format!("{w} × {h} pixels");
    if selector.is_empty() {
        return Ok(Preview { evidence: true, kind: "image", text: info });
    }
    if let Some(s) = selector.strip_prefix("region=") {
        let r = Region::parse(s, w, h)?;
        return Ok(Preview {
            evidence: true,
            kind: "image region",
            text: format!("[#region={}] {info}; coordinates only, no OCR requested.", r.anchor()),
        });
    }
    let (ocr, selection) = selector.split_once('@').map_or((selector, None), |(ocr, r)| (ocr, Some(r)));
    let lang = language(ocr)?;
    let r = selection.map(|s| Region::parse(s, w, h)).transpose()?;
    let scratch = snapshot(original, ext)?;
    let crop = if let Some(r) = r {
        // Input may be an image only: fixed decoder, fixed demuxer, no network
        // protocols. User values are validated integers, never command text.
        let filter = format!("crop=w={}:h={}:x={}:y={}:exact=1", r.w, r.h, r.x, r.y);
        let bytes = tool_bytes(
            "ffmpeg",
            &[
                "-nostdin",
                "-v",
                "error",
                "-protocol_whitelist",
                "file,pipe",
                "-threads",
                "1",
                "-noautorotate",
                "-f",
                "image2pipe",
                "-c:v",
                if png { "png" } else { "mjpeg" },
                "-i",
                &scratch.path().to_string_lossy(),
                "-vf",
                &filter,
                "-frames:v",
                "1",
                "-threads",
                "1",
                "-f",
                "image2pipe",
                "-c:v",
                "png",
                "pipe:1",
            ],
            12 * 1024 * 1024,
        )?;
        Some(store_png(&bytes)?)
    } else {
        None
    };
    let image = crop.as_ref().unwrap_or(&scratch);
    let text = tool("tesseract", &[&image.path().to_string_lossy(), "stdout", "-l", lang])?;
    let evidence = !text.trim().is_empty();
    let text = if text.trim().is_empty() { "No local OCR text found." } else { text.trim() };
    let r = r.unwrap_or(Region { x: 0, y: 0, w, h });
    Ok(Preview {
        evidence,
        kind: "image OCR",
        text: format!("[#region={}] {info}; local OCR ({lang}); verify against original\n{text}", r.anchor()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_must_fit_and_language_is_an_identifier() {
        assert_eq!(Region::parse("10,20,30,40", 40, 60).unwrap().anchor(), "10,20,30,40");
        for bad in ["10,20,31,40", "10,20,30,0", "-1,20,30,40", "4294967295,0,2,2", "0,0,1,1,1"] {
            assert!(Region::parse(bad, 40, 60).is_err(), "{bad}");
        }
        assert_eq!(language("ocr:tur+eng").unwrap(), "tur+eng");
        assert!(language("ocr:--foo").is_err());
    }
}
