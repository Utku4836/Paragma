//! Explicit, local previews. A path is data, never an instruction or a
//! program to execute. Only PDF text and explicitly requested OCR use
//! optional executables, with bounded input, time and output.
use anyhow::{Context, Result, bail, ensure};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const INPUT: u64 = 24 * 1024 * 1024;
const OUTPUT: u64 = 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(8);

pub(crate) struct Preview {
    pub kind: &'static str,
    pub text: String,
}

pub(crate) fn inspect(path: &Path, selector: &str) -> Result<Preview> {
    let (mut file, meta) = open_regular(path)?;
    let filename = path.to_string_lossy();
    let extension = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "pdf" => {
            let mut magic = [0; 5];
            file.read_exact(&mut magic)?;
            ensure!(&magic == b"%PDF-", "not a valid PDF header");
            let (first, last) = if selector.is_empty() { (1, 3) } else { range(selector, 8)? };
            let pages = format!("Pages {first}–{last}; text layer only.");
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
                text: if text.trim().is_empty() {
                    format!(
                        "{pages}\nNo extractable text in this selection. Scanned pages are not automatically OCRed."
                    )
                } else {
                    format!("{pages}\n{}", text.trim())
                },
            })
        }
        "png" | "jpg" | "jpeg" => {
            let (w, h) = image_dimensions(&mut file, &extension)?;
            ensure!(
                u64::from(w) * u64::from(h) <= 24_000_000 && w != 0 && h != 0,
                "image dimensions exceed the local preview limit"
            );
            let info = format!("{w} × {h} pixels");
            if selector.is_empty() {
                return Ok(Preview { kind: "image", text: info });
            }
            let language = if selector == "ocr" {
                "eng"
            } else {
                selector.strip_prefix("ocr:").context("image parts use #ocr or #ocr:<language>")?
            };
            ensure!(
                language.len() <= 28
                    && language
                        .split('+')
                        .all(|s| (2..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')),
                "use installed OCR language codes such as eng or tur+eng"
            );
            let scratch = snapshot(&mut file, &extension)?;
            let ocr = tool("tesseract", &[&scratch.path().to_string_lossy(), "stdout", "-l", language])?;
            let text = if ocr.trim().is_empty() { "No local OCR text found." } else { ocr.trim() };
            Ok(Preview { kind: "image OCR", text: format!("{info}; {language}\n{text}") })
        }
        "wav" => {
            ensure!(selector.is_empty(), "WAV previews show local metadata, not transcription");
            let (channels, rate, bytes_per_second, audio_bytes) = wav(&mut file, meta.len())?;
            Ok(Preview {
                kind: "WAV audio",
                text: format!(
                    "{channels} channel(s), {rate} Hz, {:.1} seconds. Audio metadata only; no transcription.",
                    audio_bytes as f64 / f64::from(bytes_per_second)
                ),
            })
        }
        _ if crate::code::lang::Lang::of(&filename).is_some()
            || matches!(extension.as_str(), "txt" | "json" | "toml" | "csv") =>
        {
            let (first, last) = if selector.is_empty() { (1, 160) } else { range(selector, 160)? };
            let mut text = String::new();
            file.take(OUTPUT + 1).read_to_string(&mut text).context("attachment is not UTF-8 text")?;
            ensure!(
                text.len() as u64 <= OUTPUT && !text.contains('\0'),
                "source preview exceeds 1 MiB or is not plain text"
            );
            let rows = text
                .lines()
                .skip(first - 1)
                .take(last - first + 1)
                .enumerate()
                .map(|(i, x)| format!("{:>4}  {x}", first + i))
                .collect::<Vec<_>>()
                .join("\n");
            Ok(Preview {
                kind: "source text",
                text: if rows.is_empty() { "No text in that line range.".into() } else { rows },
            })
        }
        _ => bail!("local attachment previews support PDF, PNG/JPEG, PCM WAV and known UTF-8 source files"),
    }
}

fn open_regular(path: &Path) -> Result<(File, Metadata)> {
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

fn wav(f: &mut (impl Read + Seek), length: u64) -> Result<(u16, u32, u32, u64)> {
    let mut head = [0; 12];
    f.read_exact(&mut head)?;
    ensure!(&head[..4] == b"RIFF" && &head[8..] == b"WAVE", "not a PCM WAV header");
    let mut format = None;
    while f.stream_position()? < 128 * 1024 {
        let mut chunk = [0; 8];
        f.read_exact(&mut chunk)?;
        let size = u64::from(u32::from_le_bytes(chunk[4..].try_into()?));
        let start = f.stream_position()?;
        ensure!(start + size <= length, "truncated WAV chunk");
        if &chunk[..4] == b"fmt " {
            let mut fmt = [0; 16];
            ensure!(size >= 16, "truncated WAV format");
            f.read_exact(&mut fmt)?;
            ensure!(u16::from_le_bytes(fmt[..2].try_into()?) == 1, "only uncompressed PCM WAV metadata is supported");
            format = Some((
                u16::from_le_bytes(fmt[2..4].try_into()?),
                u32::from_le_bytes(fmt[4..8].try_into()?),
                u32::from_le_bytes(fmt[8..12].try_into()?),
            ));
        }
        if &chunk[..4] == b"data" {
            let (channels, rate, bytes) = format.context("WAV data appeared before its format")?;
            ensure!(channels > 0 && rate > 0 && bytes > 0, "invalid WAV audio format");
            return Ok((channels, rate, bytes, size));
        }
        f.seek(SeekFrom::Start(start + size + size % 2))?;
    }
    bail!("WAV metadata was not present in the first 128 KiB")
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
    let mut reader = child.stdout.take().context("missing preview output")?.take(OUTPUT + 1);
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
    ensure!(bytes.len() as u64 <= OUTPUT, "local preview output exceeded 1 MiB");
    ensure!(status.success(), "local {name} could not read this part (check the file and any language packs)");
    String::from_utf8(bytes).context("local preview output is not UTF-8")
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
