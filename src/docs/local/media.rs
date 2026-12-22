//! Pictures and recordings: their size, and whether a chosen part of one is
//! inside it. What they show or say, the agent finds by opening the file
//! itself, and keeps as a description or a caption.
use super::{Preview, image_dimensions};
use anyhow::{Context, Result, bail, ensure};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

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
}

/// The picture's size, and the part of it a selector names.
pub(super) fn image(original: &mut File, path: &Path, selector: &str) -> Result<Preview> {
    let ext = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) { "png" } else { "jpg" };
    let (w, h) = image_dimensions(original, ext)?;
    ensure!(w != 0 && h != 0, "the image has no size");
    let mut text = format!("{w} × {h} pixels. Open the file itself to see it.");
    if !selector.is_empty() {
        let region = selector.strip_prefix("region=").context("choose a part with #region=x,y,width,height")?;
        Region::parse(region, w, h)?;
        text = format!("[#{selector}] of {text}");
    }
    Ok(Preview { evidence: false, kind: "image", text })
}

/// The recording's length where its header says it, and the part of it a
/// selector names. `container`: the first bytes of a compressed one.
pub(super) fn audio(f: &mut File, length: u64, selector: &str, container: Option<&[u8; 4]>) -> Result<Preview> {
    let (about, end) = match container {
        None => {
            let wav = Wav::read(f, length)?;
            let ms = wav.milliseconds();
            (format!("{} channel(s), {} Hz, {:.1} seconds", wav.channels, wav.rate, ms as f64 / 1000.0), Some(ms))
        }
        Some(signature) => {
            let mut magic = [0; 4];
            f.read_exact(&mut magic)?;
            ensure!(&magic == signature, "audio container signature does not match this format");
            (format!("audio, {length} bytes"), None)
        }
    };
    let mut text = format!("{about}. Open the file itself to hear it.");
    if !selector.is_empty() {
        let (a, b) = selector
            .strip_prefix("time=")
            .and_then(|span| span.split_once('-'))
            .context("choose a part with #time=start-end, in milliseconds")?;
        let (a, b) = (a.parse::<u64>()?, b.parse::<u64>()?);
        ensure!(a < b && end.is_none_or(|end| b <= end), "the interval must be inside the recording");
        text = format!("[#{selector}] of {text}");
    }
    Ok(Preview { evidence: false, kind: "audio", text })
}

struct Wav {
    rate: u32,
    channels: u16,
    frame: u16,
    bytes: u32,
}

impl Wav {
    fn read(f: &mut (impl Read + Seek), length: u64) -> Result<Self> {
        let mut head = [0; 12];
        f.read_exact(&mut head)?;
        ensure!(&head[..4] == b"RIFF" && &head[8..] == b"WAVE", "not a PCM WAV header");
        let mut format = None;
        while f.stream_position()? < 128 * 1024 {
            let mut chunk = [0; 8];
            f.read_exact(&mut chunk)?;
            let size = u32::from_le_bytes(chunk[4..].try_into()?);
            let start = f.stream_position()?;
            ensure!(start + u64::from(size) <= length, "truncated WAV chunk");
            if &chunk[..4] == b"fmt " {
                let mut fmt = [0; 16];
                ensure!(size >= 16, "truncated WAV format");
                f.read_exact(&mut fmt)?;
                ensure!(u16::from_le_bytes(fmt[..2].try_into()?) == 1, "only integer PCM WAV is supported");
                let channels = u16::from_le_bytes(fmt[2..4].try_into()?);
                let rate = u32::from_le_bytes(fmt[4..8].try_into()?);
                let byte_rate = u32::from_le_bytes(fmt[8..12].try_into()?);
                let frame = u16::from_le_bytes(fmt[12..14].try_into()?);
                let bits = u16::from_le_bytes(fmt[14..16].try_into()?);
                ensure!(
                    channels > 0
                        && rate > 0
                        && frame > 0
                        && bits > 0
                        && rate.checked_mul(u32::from(frame)) == Some(byte_rate)
                        && channels.checked_mul(bits.div_ceil(8)) == Some(frame),
                    "inconsistent PCM WAV format"
                );
                format = Some((channels, rate, frame));
            }
            if &chunk[..4] == b"data" {
                let (channels, rate, frame) = format.context("WAV data appeared before its format")?;
                ensure!(size.is_multiple_of(u32::from(frame)), "incomplete PCM frame");
                return Ok(Self { channels, rate, frame, bytes: size });
            }
            f.seek(SeekFrom::Start(start + u64::from(size) + u64::from(size % 2)))?;
        }
        bail!("WAV metadata was not present in the first 128 KiB")
    }

    fn frames(&self) -> u64 {
        u64::from(self.bytes) / u64::from(self.frame)
    }

    fn milliseconds(&self) -> u64 {
        self.frames() * 1000 / u64::from(self.rate)
    }
}
