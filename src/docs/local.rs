//! Explicit, local previews. A path is data, never an instruction or a
//! program to execute. PDF text and explicitly requested image or speech
//! extraction use bounded local adapters. No models or tools are downloaded.
use anyhow::{Context, Result, bail, ensure};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const INPUT: u64 = 24 * 1024 * 1024;
const OUTPUT: u64 = 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(8);

pub(crate) struct Preview {
    pub kind: &'static str,
    pub text: String,
    evidence: bool,
}

impl Preview {
    /// False when the text is only an unavailable/empty status, not material
    /// returned by an adapter. Status strings must not enter a content index.
    pub(crate) fn has_evidence(&self) -> bool {
        self.evidence
    }
}

mod audio;
mod image;

#[derive(Clone, Copy)]
enum Format {
    Pdf,
    Image,
    Audio,
    EncodedAudio(&'static str),
    Text,
    Other,
}

impl Format {
    fn of(path: &Path) -> Self {
        let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "pdf" => Self::Pdf,
            "png" | "jpg" | "jpeg" => Self::Image,
            "wav" | "wave" => Self::Audio,
            "flac" => Self::EncodedAudio("flac"),
            "ogg" | "oga" | "opus" => Self::EncodedAudio("ogg"),
            "md" | "markdown" | "yml" | "yaml" | "txt" | "csv" | "tsv" | "toml" | "json" | "jsonl" | "ndjson"
            | "rst" | "tex" | "ini" | "log" => Self::Text,
            _ if crate::code::lang::Lang::of(&path.to_string_lossy()).is_some() => Self::Text,
            _ => Self::Other,
        }
    }
}

/// The caller must still verify regular, bounded UTF-8 text before any edit.
pub(crate) fn editable_text(path: &Path) -> bool {
    matches!(Format::of(path), Format::Text)
}

/// Describes *local* affordances, never a grant for extraction, transfer or remote reads.
pub(crate) fn capabilities(path: &Path) -> &'static str {
    match Format::of(path) {
        Format::Pdf => "PDF: page text; local page OCR on request",
        Format::Image => "image: dimensions, region; local OCR on request",
        Format::Audio => "PCM WAV: metadata, selected time span; local transcription if configured",
        Format::EncodedAudio(_) => "audio container: header, explicit local time preview if FFmpeg is installed",
        Format::Text => "UTF-8 text: numbered lines; never executed",
        Format::Other if super::Kind::of(path).is_some() => "Office: use pg read with a document part",
        Format::Other => "stored bytes; no content preview or extraction",
    }
}

/// A discoverable, non-OCR example. Small images/short audio may need smaller coordinates.
pub(crate) fn selector_example(path: &Path) -> Option<&'static str> {
    match Format::of(path) {
        Format::Pdf => Some("page=1"),
        Format::Image => Some("region=0,0,1,1"),
        Format::Audio | Format::EncodedAudio(_) => Some("time=0-1000"),
        Format::Text => Some("line=1-8"),
        Format::Other => None,
    }
}

pub(crate) fn inspect(path: &Path, selector: &str) -> Result<Preview> {
    let (mut file, meta) = open_regular(path)?;
    match Format::of(path) {
        Format::Pdf => {
            let mut magic = [0; 5];
            file.read_exact(&mut magic)?;
            ensure!(&magic == b"%PDF-", "not a valid PDF header");
            if selector.starts_with("ocr") {
                return image::pdf_ocr(&mut file, selector);
            }
            let (first, last) = if selector.is_empty() {
                (1, 3)
            } else {
                range(selector.strip_prefix("page=").unwrap_or(selector), 8)?
            };
            let scratch = snapshot(&mut file, "pdf")?;
            let text = tool(
                "pdftotext",
                &[
                    "-q",
                    "-enc",
                    "UTF-8",
                    "-f",
                    &first.to_string(),
                    "-l",
                    &last.to_string(),
                    &scratch.path().to_string_lossy(),
                    "-",
                ],
            )?;
            Ok(Preview {
                kind: "PDF",
                evidence: text.split('\u{c}').any(|p| !p.trim().is_empty()),
                text: pdf_pages(&text, first, last),
            })
        }
        Format::Image => image::inspect(&mut file, path, selector),
        Format::Audio => audio::inspect(&mut file, meta.len(), selector),
        Format::EncodedAudio(demux) => audio::inspect_encoded(&mut file, meta.len(), selector, demux),
        Format::Text => {
            let (first, last) = if selector.is_empty() {
                (1, 160)
            } else {
                range(selector.strip_prefix("line=").unwrap_or(selector), 160)?
            };
            let (rows, evidence) = text_rows(file, first, last)?;
            let text = if rows.is_empty() {
                "No text in that line range.".into()
            } else {
                format!("[#line={first}-{}] original text\n{}", first + rows.len() - 1, rows.join("\n"))
            };
            Ok(Preview { kind: "source text", text, evidence })
        }
        Format::Other => {
            ensure!(selector.is_empty(), "no evidence selector is available for this format");
            Ok(Preview {
                evidence: false,
                kind: "file metadata",
                text: format!("{} bytes. {}.", meta.len(), capabilities(path)),
            })
        }
    }
}

fn text_rows(file: File, first: usize, last: usize) -> Result<(Vec<String>, bool)> {
    // Stop as soon as the requested lines are read; opening line 1 of
    // a 20 MiB source file need not read and decode the entire file.
    let mut reader = BufReader::new(file.take(INPUT + 1));
    let mut buf = Vec::new();
    let mut rows = Vec::new();
    let mut kept = 0;
    let mut substantive = false;
    for n in 1..=last {
        buf.clear();
        if (&mut reader).take(OUTPUT + 1).read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        ensure!(buf.len() as u64 <= OUTPUT && !buf.contains(&0), "source line exceeds 1 MiB or is not plain text");
        let line = std::str::from_utf8(&buf).context("attachment is not UTF-8 text")?;
        if n >= first {
            kept += buf.len() + 10;
            ensure!(kept as u64 <= OUTPUT, "selected source exceeds 1 MiB; choose fewer lines");
            let line = line.strip_suffix('\n').unwrap_or(line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            substantive |= !line.trim().is_empty();
            rows.push(format!("{n:>4}  {line}"));
        }
    }
    Ok((rows, substantive))
}

/// Validate the physical anchor, not a transcription or language-model guess.
/// The OCR and speech selectors are recognized but their engines are not run.
pub(crate) fn validate_anchor(path: &Path, selector: &str) -> Result<()> {
    ensure!(!selector.is_empty(), "choose a source anchor");
    let (mut file, meta) = open_regular(path)?;
    match Format::of(path) {
        Format::Text => {
            let (first, last) = range(selector.strip_prefix("line=").unwrap_or(selector), 160)?;
            let (rows, _) = text_rows(file, first, last)?;
            ensure!(rows.len() == last - first + 1, "line range extends past the end of the original");
        }
        Format::Pdf => {
            let mut head = [0; 5];
            file.read_exact(&mut head)?;
            ensure!(&head == b"%PDF-", "not a valid PDF header");
            let last = if selector.starts_with("ocr") {
                image::page_request(selector)?.1
            } else {
                range(selector.strip_prefix("page=").unwrap_or(selector), 8)?.1
            };
            let scratch = snapshot(&mut file, "pdf")?;
            let p = last.to_string();
            // Ask for one concrete physical page. Poppler rejects a first page
            // beyond EOF. Do not infer the count from user-supplied metadata.
            tool("pdfinfo", &["-f", &p, "-l", &p, &scratch.path().to_string_lossy()])?;
        }
        Format::Image => image::validate(&mut file, path, selector)?,
        Format::Audio => audio::validate(&mut file, meta.len(), selector)?,
        Format::EncodedAudio(demux) => {
            let span = selector
                .strip_prefix("time=")
                .or_else(|| selector.strip_prefix("transcribe="))
                .context("choose an audio interval")?;
            // Decode just this interval to check every requested frame exists.
            // Do not use a potentially rounded container duration or run ASR.
            audio::inspect_encoded(&mut file, meta.len(), &format!("time={span}"), demux)?;
        }
        Format::Other => bail!("no evidence anchors are supported for this format"),
    }
    Ok(())
}
fn pdf_pages(text: &str, first: usize, last: usize) -> String {
    // Poppler terminates every returned page with a form feed, including empty pages.
    let pages: Vec<_> = text
        .split_terminator('\u{c}')
        .take(last - first + 1)
        .enumerate()
        .map(|(offset, page)| {
            let text = page.trim();
            let text = if text.is_empty() { "No extractable text on this page; OCR was not requested." } else { text };
            format!("[#page={}] text layer\n{text}", first + offset)
        })
        .collect();
    if pages.is_empty() { "No pages returned for that selection.".into() } else { pages.join("\n\n") }
}

pub(crate) fn open_regular(path: &Path) -> Result<(File, Metadata)> {
    let check = |meta: &Metadata| {
        ensure!(meta.is_file() && meta.len() <= INPUT, "preview requires a regular file of at most 24 MiB");
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            ensure!(
                meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "preview requires a regular local file"
            );
        }
        Ok(())
    };
    let before = std::fs::symlink_metadata(path)?;
    check(&before)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    check(&opened)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(before.dev() == opened.dev() && before.ino() == opened.ino(), "attachment changed before opening");
    }
    Ok((file, opened))
}

fn range(s: &str, max_count: usize) -> Result<(usize, usize)> {
    let (start, end) = s.split_once('-').unwrap_or((s, s));
    let (start, end): (usize, usize) = (start.parse()?, end.parse()?);
    ensure!(
        start >= 1 && end >= start && end <= 100_000 && end - start < max_count,
        "part must be positive and at most {max_count} entries"
    );
    Ok((start, end))
}

fn image_dimensions(f: &mut (impl Read + Seek), ext: &str) -> Result<(u32, u32)> {
    if ext == "png" {
        let mut head = [0; 24];
        f.read_exact(&mut head)?;
        ensure!(&head[..8] == b"\x89PNG\r\n\x1a\n" && &head[8..16] == b"\0\0\0\x0dIHDR", "not a PNG header");
        return Ok((u32::from_be_bytes(head[16..20].try_into()?), u32::from_be_bytes(head[20..24].try_into()?)));
    }
    let mut marker = [0; 2];
    f.read_exact(&mut marker)?;
    ensure!(marker == [0xff, 0xd8], "not a JPEG header");
    while f.stream_position()? < 128 * 1024 {
        f.read_exact(&mut marker)?;
        ensure!(marker[0] == 0xff && !matches!(marker[1], 0xda | 0xd9), "no supported JPEG frame header");
        let kind = marker[1];
        f.read_exact(&mut marker)?;
        let len = u16::from_be_bytes(marker);
        ensure!(len >= 2, "invalid JPEG segment length");
        if matches!(kind, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            let mut axes = [0; 5];
            ensure!(len >= 7, "truncated JPEG frame header");
            f.read_exact(&mut axes)?;
            return Ok((
                u32::from(u16::from_be_bytes(axes[3..5].try_into()?)),
                u32::from(u16::from_be_bytes(axes[1..3].try_into()?)),
            ));
        }
        f.seek(SeekFrom::Current(i64::from(len) - 2))?;
    }
    bail!("JPEG dimensions were not present in the first 128 KiB")
}

fn snapshot(original: &mut std::fs::File, extension: &str) -> Result<tempfile::NamedTempFile> {
    original.rewind()?;
    let mut copy = tempfile::Builder::new().suffix(&format!(".{extension}")).tempfile()?;
    let size = std::io::copy(&mut original.take(INPUT + 1), &mut copy)?;
    ensure!(size <= INPUT, "attachment changed or exceeds 24 MiB");
    Ok(copy)
}

fn executable(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let windows_name = format!("{name}.exe");
    #[cfg(windows)]
    let name = windows_name.as_str();
    std::env::split_paths(&paths)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find_map(|p| p.canonicalize().ok().filter(|p| p.is_file()))
}

fn tool(name: &str, args: &[&str]) -> Result<String> {
    String::from_utf8(tool_bytes(name, args, OUTPUT)?).context("local preview output is not UTF-8")
}

fn tool_bytes(name: &str, args: &[&str], limit: u64) -> Result<Vec<u8>> {
    let bin = executable(name)
        .with_context(|| format!("{name} is not installed or not on an absolute PATH entry; no tool was downloaded"))?;
    let scratch = tempfile::tempdir()?;
    let mut process = Command::new(bin);
    process
        .args(args)
        .env_clear()
        .env("HOME", scratch.path())
        .env("TMPDIR", scratch.path())
        .env("TEMP", scratch.path())
        .env("LANG", "C.UTF-8")
        .current_dir(scratch.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        process.env("SystemRoot", root);
    }
    let mut child = process.spawn().with_context(|| format!("start local {name}"))?;
    let mut reader = child.stdout.take().context("missing preview output")?.take(limit + 1);
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut result = Vec::new();
        let _ = send.send(reader.read_to_end(&mut result).map(|_| result));
    });
    let begin = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if begin.elapsed() >= DEADLINE {
            let _ = child.kill();
            let _ = child.wait();
            bail!("local {name} did not finish within 8 seconds");
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    let bytes = receive
        .recv_timeout(DEADLINE.saturating_sub(begin.elapsed()))
        .context("local preview output did not close before the time limit")??;
    ensure!(bytes.len() as u64 <= limit, "local preview output size limit reached");
    ensure!(status.success(), "local {name} could not read this part (check the file and any language packs)");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_checks_regular_input_and_size_before_reading() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let ordinary = tmp.path().join("sample.txt");
        std::fs::write(&ordinary, "A local preview.\n")?;
        assert_eq!(open_regular(&ordinary)?.1.len(), 17);
        assert!(open_regular(tmp.path()).is_err());
        let over_limit = tmp.path().join("over.txt");
        File::create(&over_limit)?.set_len(INPUT + 1)?;
        assert!(open_regular(&over_limit).is_err());
        Ok(())
    }

    #[test]
    fn local_previews_are_bounded_and_make_their_support_clear() -> Result<()> {
        let t = tempfile::tempdir()?;
        let source = t.path().join("preview.rs");
        std::fs::write(&source, "// fixture\nfn subtotal() -> u32 { 2 }\n// last line\n")?;
        let chosen = inspect(&source, "2")?;
        assert_eq!(chosen.kind, "source text");
        assert!(chosen.text.contains("fn subtotal") && !chosen.text.contains("last line"));

        let png = t.path().join("preview.png");
        let mut header = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        header.extend_from_slice(&32_u32.to_be_bytes());
        header.extend_from_slice(&48_u32.to_be_bytes());
        std::fs::write(&png, header)?;
        assert_eq!(inspect(&png, "")?.text, "32 × 48 pixels");

        let audio = t.path().join("preview.wav");
        let mut wave = b"RIFF".to_vec();
        wave.extend_from_slice(&16036_u32.to_le_bytes());
        wave.extend_from_slice(b"WAVEfmt ");
        wave.extend_from_slice(&16_u32.to_le_bytes());
        wave.extend_from_slice(&1_u16.to_le_bytes());
        wave.extend_from_slice(&1_u16.to_le_bytes());
        wave.extend_from_slice(&8000_u32.to_le_bytes());
        wave.extend_from_slice(&16000_u32.to_le_bytes());
        wave.extend_from_slice(&2_u16.to_le_bytes());
        wave.extend_from_slice(&16_u16.to_le_bytes());
        wave.extend_from_slice(b"data");
        wave.extend_from_slice(&16000_u32.to_le_bytes());
        wave.resize(16044, 0);
        std::fs::write(&audio, wave)?;
        let read = inspect(&audio, "")?;
        assert!(read.text.contains("1.0 seconds") && read.text.contains("no transcription"));
        assert!(inspect(&audio, "transcript").is_err());
        assert!(range("0-999", 8).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod evidence_tests {
    use super::*;

    #[test]
    fn pdf_labels_only_returned_pages_including_empty_pages() {
        let text = pdf_pages("Actual page\u{c}\u{c}Last page\u{c}", 4, 8);
        assert!(text.contains("[#page=4] text layer\nActual page"));
        assert!(text.contains("[#page=5] text layer\nNo extractable text"));
        assert!(text.contains("[#page=6] text layer\nLast page"));
        assert!(!text.contains("[#page=7]"));
        assert_eq!(pdf_pages("", 1, 3), "No pages returned for that selection.");
    }

    #[test]
    fn excerpts_require_a_complete_existing_anchor_and_do_not_index_status_strings() -> Result<()> {
        let t = tempfile::tempdir()?;
        let md = t.path().join("source.markdown");
        std::fs::write(&md, "statement\n   \n")?;
        validate_anchor(&md, "line=1-2")?;
        assert!(validate_anchor(&md, "line=1-3").is_err());
        assert!(validate_anchor(&md, "").is_err());
        assert!(inspect(&md, "line=1")?.has_evidence());
        assert!(!inspect(&md, "line=2")?.has_evidence());
        assert!(!inspect(&md, "line=3")?.has_evidence());
        let unknown = t.path().join("source.bin");
        std::fs::write(&unknown, b"opaque")?;
        assert!(validate_anchor(&unknown, "line=1").is_err());
        assert!(!inspect(&unknown, "")?.has_evidence());
        let png = t.path().join("source.png");
        let mut header = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        header.extend(4u32.to_be_bytes());
        header.extend(2u32.to_be_bytes());
        std::fs::write(&png, header)?;
        // Bounds can be verified even with a language pack that is not installed.
        validate_anchor(&png, "ocr:zzz@1,1,3,1")?;
        assert!(validate_anchor(&png, "ocr:zzz@1,1,3,2").is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires local Poppler; never installs tools"]
    fn scanned_physical_pages_exist_without_manufacturing_extracted_evidence() -> Result<()> {
        let pdf = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/previews/pages.pdf");
        validate_anchor(&pdf, "page=1-3")?;
        validate_anchor(&pdf, "ocr:zzz@page=2")?;
        assert!(validate_anchor(&pdf, "page=3-4").is_err());
        assert!(validate_anchor(&pdf, "ocr:zzz@page=4").is_err());
        assert!(inspect(&pdf, "page=1")?.has_evidence());
        assert!(!inspect(&pdf, "page=2")?.has_evidence());
        Ok(())
    }

    #[test]
    fn no_adapter_execution_for_text_or_unknown_and_anchors_stop_at_eof() -> Result<()> {
        let t = tempfile::tempdir()?;
        let md = t.path().join("readme.md");
        std::fs::write(&md, "not selected\n# visible\nthird\n")?;
        assert!(capabilities(&md).contains("never executed"));
        let clip = inspect(&md, "line=2-12")?;
        assert!(clip.text.starts_with("[#line=2-3]"));
        assert!(!clip.text.contains("not selected"));
        // Unselected lines do not have to fit in the 1 MiB excerpt.
        std::fs::write(&md, format!("first evidence\n{}", "second line\n".repeat(120_000)))?;
        assert!(inspect(&md, "line=1")?.text.contains("first evidence"));
        let unknown = t.path().join("record.opaque");
        std::fs::write(&unknown, b"never expose the bytes\0")?;
        assert!(capabilities(&unknown).contains("no content preview"));
        let shown = inspect(&unknown, "")?;
        assert_eq!(shown.kind, "file metadata");
        assert!(!shown.text.contains("never expose"));
        assert!(inspect(&unknown, "ocr").is_err());
        Ok(())
    }
}
