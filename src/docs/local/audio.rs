//! Native, bounded PCM evidence. Numeric previews need neither a codec
//! binary nor a speech model. An explicitly selected slice is the only audio
//! ever passed to a separately installed and configured local transcriber.
use super::{Preview, snapshot, tool, tool_bytes};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
};

struct Wav {
    rate: u32,
    channels: u16,
    frame: u16,
    bits: u16,
    offset: u64,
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
                format = Some((channels, rate, frame, bits));
            }
            if &chunk[..4] == b"data" {
                let (channels, rate, frame, bits) = format.context("WAV data appeared before its format")?;
                ensure!(size.is_multiple_of(u32::from(frame)), "incomplete PCM frame");
                return Ok(Self { channels, rate, frame, bits, offset: start, bytes: size });
            }
            f.seek(SeekFrom::Start(start + u64::from(size) + u64::from(size % 2)))?;
        }
        bail!("WAV metadata was not present in the first 128 KiB")
    }

    fn frames(&self) -> u64 {
        u64::from(self.bytes) / u64::from(self.frame)
    }

    fn bounds(&self, selector: &str) -> Result<(u64, u64, u64, u64)> {
        let (a, b) = selector.split_once('-').context("use start-end in integer milliseconds")?;
        let (a, b) = (a.parse::<u64>()?, b.parse::<u64>()?);
        let duration = self.frames() * 1000 / u64::from(self.rate);
        ensure!(
            a < b && b - a <= 30_000 && b <= duration,
            "select a nonempty interval of at most 30 seconds inside the recording"
        );
        let first = (a * u64::from(self.rate)).div_ceil(1000);
        let end = (b * u64::from(self.rate)).div_ceil(1000);
        ensure!(end > first && end <= self.frames(), "no samples in that interval");
        Ok((a, b, first, end))
    }
    fn selection(&self, f: &mut File, selector: &str) -> Result<(u64, u64, Vec<u8>)> {
        let (a, b, first, end) = self.bounds(selector)?;
        ensure!(matches!(self.bits, 8 | 16 | 24 | 32), "sample previews support 8, 16, 24 or 32 bit integer PCM");
        f.seek(SeekFrom::Start(self.offset + first * u64::from(self.frame)))?;
        let mut data = vec![0; usize::try_from((end - first) * u64::from(self.frame))?];
        f.read_exact(&mut data)?;
        Ok((a, b, data))
    }

    fn sample(&self, b: &[u8]) -> f64 {
        match self.bits {
            8 => (f64::from(b[0]) - 128.0) / 128.0,
            16 => f64::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0,
            24 => f64::from(i32::from_le_bytes([0, b[0], b[1], b[2]])) / 2147483648.0,
            32 => f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 2147483648.0,
            _ => unreachable!(),
        }
    }

    /// Produce only the selected interval, downmixed and resampled for whisper.cpp.
    fn speech_clip(&self, data: &[u8]) -> Result<tempfile::NamedTempFile> {
        let frames = data.len() / usize::from(self.frame);
        let count = (frames as u64 * 16000).div_ceil(u64::from(self.rate));
        ensure!(count > 0 && count <= 480_016, "selected speech clip exceeds bounds");
        let n = u32::try_from(count * 2)?;
        let mut out = Vec::with_capacity(44 + n as usize);
        out.extend(b"RIFF");
        out.extend((n + 36).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(16000u32.to_le_bytes());
        out.extend(32000u32.to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend(n.to_le_bytes());
        let width = usize::from(self.bits / 8);
        let mix = |frame: usize| {
            let a = frame * usize::from(self.frame);
            data[a..a + usize::from(self.frame)].chunks_exact(width).map(|b| self.sample(b)).sum::<f64>()
                / f64::from(self.channels)
        };
        // Upsampling must not repeatedly mix a large multichannel input frame.
        // Decode at most two source frames per changed index, regardless of
        // the ratio between the source rate and the fixed output rate.
        let mut cached = (usize::MAX, 0.0, 0.0);
        for i in 0..count {
            let pos = i * u64::from(self.rate);
            let a = ((pos / 16000) as usize).min(frames - 1);
            if a != cached.0 {
                cached = (a, mix(a), mix((a + 1).min(frames - 1)));
            }
            let t = (pos % 16000) as f64 / 16000.0;
            let sample = cached.1 * (1.0 - t) + cached.2 * t;
            out.extend(((sample * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes());
        }
        let mut temp = tempfile::Builder::new().suffix(".wav").tempfile()?;
        temp.write_all(&out)?;
        temp.flush()?;
        Ok(temp)
    }
}

pub(super) fn validate(f: &mut File, length: u64, selector: &str) -> Result<()> {
    let span = selector
        .strip_prefix("time=")
        .or_else(|| selector.strip_prefix("transcribe="))
        .context("choose an audio time interval")?;
    Wav::read(f, length)?.bounds(span)?;
    Ok(())
}

pub(super) fn inspect(f: &mut File, length: u64, selector: &str) -> Result<Preview> {
    let wav = Wav::read(f, length)?;
    if selector.is_empty() {
        return Ok(Preview {
            evidence: true,
            kind: "WAV audio",
            text: format!(
                "{} channel(s), {} Hz, {:.1} seconds. Audio metadata only; no transcription.",
                wav.channels,
                wav.rate,
                wav.frames() as f64 / f64::from(wav.rate)
            ),
        });
    }
    let transcription = selector.strip_prefix("transcribe=");
    let span = transcription
        .or_else(|| selector.strip_prefix("time="))
        .context("use #time=start-end or explicit #transcribe=start-end (milliseconds)")?;
    let (a, b, data) = wav.selection(f, span)?;
    interval(&wav, &data, a, b, transcription.is_some(), false)
}

pub(super) fn inspect_encoded(f: &mut File, length: u64, selector: &str, demux: &str) -> Result<Preview> {
    let mut magic = [0; 4];
    f.read_exact(&mut magic)?;
    let (label, codecs) = match demux {
        "flac" if &magic == b"fLaC" => ("FLAC", "flac"),
        "ogg" if &magic == b"OggS" => ("Ogg", "vorbis,opus,flac"),
        _ => bail!("audio container signature does not match this format"),
    };
    if selector.is_empty() {
        return Ok(Preview {
            evidence: false,
            kind: "audio container",
            text: format!("{label} container header, {length} bytes. No stream decoded or transcribed."),
        });
    }
    let transcription = selector.strip_prefix("transcribe=");
    let span = transcription
        .or_else(|| selector.strip_prefix("time="))
        .context("use #time=start-end or explicit #transcribe=start-end (milliseconds)")?;
    let (a, b) = span.split_once('-').context("use start-end in integer milliseconds")?;
    let (a, b) = (a.parse::<u64>()?, b.parse::<u64>()?);
    ensure!(a < b && b - a <= 30_000 && b <= 86_400_000, "select up to 30 seconds within the first 24 hours");
    let snap = snapshot(f, demux)?;
    let seconds = |ms: u64| format!("{}.{:03}", ms / 1000, ms % 1000);
    let bytes = (b - a) * 16 * 2;
    // Fixed demuxer + codec allowlist. The converter receives only a snapshot and
    // cannot borrow a URL from metadata as an alternative input. The bounded
    // PCM pipe is never replayed or written into the original file.
    let data = tool_bytes(
        "ffmpeg",
        &[
            "-v",
            "error",
            "-nostdin",
            "-max_alloc",
            "33554432",
            "-threads",
            "1",
            "-protocol_whitelist",
            "file,pipe",
            "-format_whitelist",
            demux,
            "-codec_whitelist",
            codecs,
            "-f",
            demux,
            "-i",
            &snap.path().to_string_lossy(),
            "-ss",
            &seconds(a),
            "-t",
            &seconds(b - a),
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "pcm_s16le",
            "-threads",
            "1",
            "-f",
            "s16le",
            "pipe:1",
        ],
        bytes,
    )?;
    ensure!(
        data.len() as u64 == bytes,
        "recording does not contain the entire requested interval; choose a smaller span"
    );
    let wav = Wav { rate: 16_000, channels: 1, bits: 16, frame: 2, bytes: u32::try_from(bytes)?, offset: 0 };
    interval(&wav, &data, a, b, transcription.is_some(), true)
}

fn interval(wav: &Wav, data: &[u8], a: u64, b: u64, transcription: bool, decoded: bool) -> Result<Preview> {
    let anchor = format!("[#time={a}-{b}]");
    if transcription {
        let model = std::env::var_os("PARAGMA_WHISPER_MODEL").map(PathBuf::from).context("local transcription is not configured; set PARAGMA_WHISPER_MODEL to an installed model; no download was attempted")?;
        ensure!(
            model.is_absolute() && model.symlink_metadata().is_ok_and(|m| m.is_file()),
            "local speech model must be an explicitly configured absolute regular file"
        );
        let clip = wav.speech_clip(data)?;
        let text = tool(
            "whisper-cli",
            &[
                "--no-prints",
                "--no-timestamps",
                "-l",
                "auto",
                "-t",
                "1",
                "-m",
                &model.to_string_lossy(),
                "-f",
                &clip.path().to_string_lossy(),
            ],
        )?;
        let evidence = !text.trim().is_empty();
        let text = if text.trim().is_empty() { "No transcript returned." } else { text.trim() };
        return Ok(Preview {
            evidence,
            kind: "local audio transcript",
            text: format!("{anchor} speech-model output for this interval; verify against original\n{text}"),
        });
    }
    let mut peak: f64 = 0.0;
    let mut squares = 0.0;
    let samples = data.chunks_exact(usize::from(wav.bits / 8));
    let count = samples.len();
    for bytes in samples {
        let v = wav.sample(bytes);
        peak = peak.max(v.abs());
        squares += v * v;
    }
    Ok(Preview {
        evidence: true,
        kind: if decoded { "decoded mono time range" } else { "WAV time range" },
        text: format!(
            "{anchor} milliseconds{}; {} frames, {} channel(s)\nPeak {:.1}% · RMS {:.1}% of full scale. Signal levels only; no transcription.",
            if decoded { "; locally decoded to 16 kHz mono" } else { "" },
            data.len() / usize::from(wav.frame),
            wav.channels,
            100.0 * peak,
            100.0 * (squares / count as f64).sqrt()
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn write_test_wav(samples: &[i16], rate: u32) -> Result<tempfile::NamedTempFile> {
        let mut f = tempfile::Builder::new().suffix(".wav").tempfile()?;
        let n = (samples.len() * 2) as u32;
        f.write_all(b"RIFF")?;
        f.write_all(&(n + 36).to_le_bytes())?;
        f.write_all(b"WAVEfmt ")?;
        for s in [
            &16u32.to_le_bytes()[..],
            &1u16.to_le_bytes(),
            &1u16.to_le_bytes(),
            &rate.to_le_bytes(),
            &(rate * 2).to_le_bytes(),
            &2u16.to_le_bytes(),
            &16u16.to_le_bytes(),
            b"data",
            &n.to_le_bytes(),
        ] {
            f.write_all(s)?;
        }
        for s in samples {
            f.write_all(&s.to_le_bytes())?;
        }
        f.flush()?;
        Ok(f)
    }

    #[test]
    fn selected_interval_does_not_measure_or_send_adjacent_samples() -> Result<()> {
        let samples = [vec![0i16; 100], vec![16384; 100], vec![-32768; 100]].concat();
        let wave = write_test_wav(&samples, 1000)?;
        let selected = super::super::inspect(wave.path(), "time=100-200")?;
        assert!(selected.text.contains("[#time=100-200]"));
        assert!(selected.text.contains("Peak 50.0% · RMS 50.0%"), "{}", selected.text);
        for s in ["time=0-301", "time=200-100", "time=-1-3", "time=0-0"] {
            assert!(super::super::inspect(wave.path(), s).is_err(), "{s}");
        }
        let mut f = File::open(wave.path())?;
        let bytes = f.metadata()?.len();
        let format = Wav::read(&mut f, bytes)?;
        let (_, _, chunk) = format.selection(&mut f, "100-200")?;
        let converted = format.speech_clip(&chunk)?;
        let reported = super::super::inspect(converted.path(), "time=0-100")?;
        assert!(reported.text.contains("1600 frames") && reported.text.contains("Peak 50.0%"));
        assert!(super::super::inspect(converted.path(), "time=0-101").is_err());
        Ok(())
    }
}
