//! Prove selectors and trust boundaries through the actual public CLI. No
//! plugins, models, network, real accounts or real Paragma profiles.

#![allow(clippy::disallowed_methods, reason = "tests make their own throwaway files")]

use std::{fs, path::Path, process::Command};

fn read(dir: &Path, target: &str, success: bool) -> String {
    read_with(dir, target, success, false)
}

fn read_with(dir: &Path, target: &str, success: bool, allow_installed_tools: bool) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pg"));
    let path = if allow_installed_tools {
        std::env::var_os("PATH").unwrap_or_default()
    } else {
        dir.join("empty-bin").into_os_string()
    };
    cmd.env_clear();
    for key in ["SystemRoot", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let out = cmd
        .current_dir(dir.join("work"))
        .env("PARAGMA_HOME", dir.join("memory"))
        .env("HOME", dir.join("home"))
        .env("USERPROFILE", dir.join("home"))
        .env("TEMP", dir.join("tmp"))
        .env("TMP", dir.join("tmp"))
        .env("TMPDIR", dir.join("tmp"))
        .env("PATH", path)
        .env("PARAGMA_NO_SYNC", "1")
        .env("PARAGMA_VECTORS", "off")
        .env("PARAGMA_AUTONOMY", "off")
        .args(["read", "--attachment", target])
        .output()
        .unwrap();
    let txt = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.success(), success, "{target}: {txt}");
    txt
}

#[test]
fn citations_keep_their_selection_without_implicit_tools_or_profile_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["home", "tmp", "work", "empty-bin"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let work = root.join("work");
    fs::write(work.join("note.md"), "# unselected\r\nthe witness line\r\nelsewhere\r\n").unwrap();
    let shown = read(root, "note.md#line=2", true);
    assert!(shown.contains("[#line=2-2]") && shown.contains("witness line"), "{shown}");
    assert!(!shown.contains("unselected") && !shown.contains("elsewhere"), "{shown}");

    let mut img = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    img.extend(25u32.to_be_bytes());
    img.extend(30u32.to_be_bytes());
    fs::write(work.join("sample.png"), &img).unwrap();
    let shown = read(root, "sample.png#region=2,3,20,24", true);
    assert!(
        shown.contains("[#region=2,3,20,24]")
            && shown.contains("Open the file itself to see it")
            && shown.contains("File: "),
        "{shown}"
    );
    assert!(read(root, "sample.png#region=2,3,25,24", false).contains("fit inside"));
    assert!(read(root, "sample.png#ocr", false).contains("#region=x,y,width,height"));
    assert_eq!(fs::read(work.join("sample.png")).unwrap(), img);

    fs::write(work.join("opaque.bin"), b"private fixture\0bytes").unwrap();
    let shown = read(root, "opaque.bin", true);
    assert!(shown.contains("no content preview") && !shown.contains("private fixture"), "{shown}");
    assert!(!root.join("memory").exists());
}

fn fixtures() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for name in ["home", "tmp", "work", "empty-bin"] {
        fs::create_dir(root.path().join(name)).unwrap();
    }
    let work = root.path().join("work");
    for name in ["words.png", "pages.pdf", "clip.flac", "clip.ogg"] {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/previews").join(name);
        fs::copy(src, work.join(name)).unwrap();
    }
    // 300 ms, 16 kHz: silence / exactly half scale / negative full scale.
    let mut wave = Vec::new();
    for p in [
        &b"RIFF"[..],
        &9636u32.to_le_bytes(),
        b"WAVEfmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(),
        &1u16.to_le_bytes(),
        &16000u32.to_le_bytes(),
        &32000u32.to_le_bytes(),
        &2u16.to_le_bytes(),
        &16u16.to_le_bytes(),
        b"data",
        &9600u32.to_le_bytes(),
    ] {
        wave.extend_from_slice(p);
    }
    for level in [0i16, 16384, -32768] {
        for _ in 0..1600 {
            wave.extend(level.to_le_bytes());
        }
    }
    fs::write(work.join("clip.wav"), wave).unwrap();
    root
}
#[test]
fn recordings_say_their_length_and_where_they_are_and_a_pdf_what_it_needs() {
    let tmp = fixtures();
    let root = tmp.path();
    let out = read(root, "clip.wav#time=100-200", true);
    assert!(
        out.contains("0.3 seconds") && out.contains("Open the file itself to hear it") && out.contains("clip.wav"),
        "{out}"
    );
    assert!(read(root, "clip.wav#time=100-400", false).contains("inside the recording"));
    assert!(read(root, "clip.wav#transcribe=100-200", false).contains("#time=start-end"));
    assert!(read(root, "pages.pdf#page=2", false).contains("pdftotext"));
    for f in ["clip.flac", "clip.ogg"] {
        assert!(read(root, f, true).contains("bytes. Open the file itself"));
    }
    assert!(!root.join("memory").exists());
}

#[test]
#[ignore = "requires an installed Poppler; never downloads it"]
fn a_pdf_gives_only_the_pages_asked_for() {
    let tmp = fixtures();
    let root = tmp.path();
    let out = read_with(root, "pages.pdf#page=1-3", true, true).to_lowercase();
    assert!(
        out.contains("[#page=1]")
            && out.contains("north compass")
            && out.contains("[#page=2]")
            && out.contains("no text on this page")
            && out.contains("[#page=3]")
            && out.contains("south aster"),
        "{out}"
    );
    assert!(!out.contains("orange compass"));
    assert!(!root.join("memory").exists());
}
