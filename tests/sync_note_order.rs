//! Two genuine CLI homes, one plain temporary folder, no cloud client,
//! provider, personal profile, or background jobs.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};

struct Device {
    root: PathBuf,
}

impl Device {
    fn new(root: &Path, name: &str) -> Self {
        let root = root.join(name);
        for sub in ["work", "memory", "profile", "tmp"] {
            fs::create_dir_all(root.join(sub)).unwrap();
        }
        Self { root }
    }

    fn pg(&self, args: &[&str]) -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pg"));
        cmd.env_clear();
        for key in ["PATH", "WINDIR", "SystemRoot", "COMSPEC", "PATHEXT", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let profile = self.root.join("profile");
        let tmp = self.root.join("tmp");
        let got = cmd
            .args(args)
            .current_dir(self.root.join("work"))
            .env("PARAGMA_HOME", self.root.join("memory"))
            .env("HOME", &profile)
            .env("USERPROFILE", &profile)
            .env("XDG_CONFIG_HOME", &profile)
            .env("TMPDIR", &tmp)
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_SLEEP", "off")
            .env("PARAGMA_VECTORS", "off")
            .output()
            .unwrap();
        let text = String::from_utf8(got.stdout).unwrap();
        assert!(got.status.success(), "{args:?}: {text} {}", String::from_utf8_lossy(&got.stderr));
        text
    }

    fn note(&self, name: &str) -> String {
        fs::read_to_string(self.project_folder().join(format!("{name}.md"))).unwrap()
    }

    fn project_folder(&self) -> PathBuf {
        self.root.join("memory/projects/orchard")
    }

    fn write(&self, name: &str, text: &str) {
        self.pg(&["write", name, text]);
    }

    fn sync(&self) -> String {
        self.pg(&["sync", "now"])
    }
}

// Folder::new waits for an incoming file to be at least two seconds old;
// use real elapsed time rather than editing remote stamps or bypassing it.
fn settle() {
    thread::sleep(Duration::from_millis(2150));
}

#[test]
fn folder_sync_preserves_independent_runbook_replacements() {
    let temp = tempfile::tempdir().unwrap();
    let a = Device::new(temp.path(), "a");
    let b = Device::new(temp.path(), "b");
    let mirror = temp.path().join("mirror");
    let path = mirror.to_str().unwrap();
    fs::create_dir_all(&mirror).unwrap();
    a.pg(&["open", "orchard"]);

    let cases = [
        (
            "runbook",
            "1. Confirm old input.\n2. Publish old output.\n3. Retain audit record.",
            "1. Confirm old input.\n2. Publish NEW OUTPUT.\n3. Retain audit record.",
            "1. Confirm NEW INPUT.\n2. Publish old output.\n3. Retain audit record.",
            "1. Confirm NEW INPUT.\n2. Publish NEW OUTPUT.\n3. Retain audit record.",
        ),
        (
            "reverse",
            "Check old source.\nStore old result.",
            "Check new source.\nStore old result.",
            "Check old source.\nStore new result.",
            "Check new source.\nStore new result.",
        ),
        (
            "alternating",
            "1. Old prepare.\n2. Old verify.\n3. Old save.\n4. Old publish.",
            "1. Old prepare.\n2. New verify.\n3. Old save.\n4. New publish.",
            "1. New prepare.\n2. Old verify.\n3. New save.\n4. Old publish.",
            "1. New prepare.\n2. New verify.\n3. New save.\n4. New publish.",
        ),
        (
            "equal",
            "Prepare unique A.\nPrepare unique B.\nRetain audit record.",
            "Ready.\nPrepare unique B.\nRetain audit record.",
            "Prepare unique A.\nReady.\nRetain audit record.",
            "Ready.\nReady.\nRetain audit record.",
        ),
        (
            "checklist",
            "## Run\n- [ ] First\n- [ ] Second",
            "## Run\n- [ ] First\n- [x] Second",
            "## Run\n- [x] First\n- [ ] Second",
            "## Run\n- [x] First\n- [x] Second",
        ),
        (
            "repeat",
            "Same marker.\nOld first.\nSame marker.\nOld second.\nFinal marker.",
            "Same marker.\nOld first.\nSame marker.\nNew second.\nFinal marker.",
            "Same marker.\nNew first.\nSame marker.\nOld second.\nFinal marker.",
            "Same marker.\nNew first.\nSame marker.\nNew second.\nFinal marker.",
        ),
        (
            "insert-delete",
            "Keep.\nRemove.\nEnd.",
            "Keep.\nEnd.",
            "Keep.\nRemove.\nNew addition.\nEnd.",
            "Keep.\nNew addition.\nEnd.",
        ),
    ];
    for (name, base, _, _, _) in &cases {
        a.write(name, base);
    }
    a.write("overlap", "Old first.\nOld second.");
    a.pg(&["sync", "connect", "folder", path]);
    settle();
    b.pg(&["sync", "connect", "folder", path]);
    b.pg(&["open", "orchard"]);
    let original: Vec<String> = cases.iter().map(|(n, _, _, _, _)| a.note(n)).collect();
    for ((name, _, _, _, _), old) in cases.iter().zip(&original) {
        assert_eq!(b.note(name), *old);
    }
    for (name, _, here, there, _) in &cases {
        a.write(name, here);
        b.write(name, there);
    }
    a.write("overlap", "A rewrite first.\nOld second.");
    b.write("overlap", "B rewrite first.\nOld second.");
    let a_conflict = a.note("overlap");
    let b_conflict = b.note("overlap");
    b.sync();
    settle();
    let outcome = a.sync();
    assert!(outcome.contains("orchard/overlap.conflict.md"), "{outcome}");
    for (name, _, _, _, _) in &cases {
        assert!(!outcome.contains(&format!("{name}.conflict.md")), "{outcome}");
    }
    settle();
    b.sync();
    for ((name, _, _, _, expected), old) in cases.iter().zip(&original) {
        let note = a.note(name);
        let (header, _) = old.split_once("\n---\n").unwrap();
        assert_eq!(note, format!("{header}\n---\n{expected}\n"), "{name}");
        assert_eq!(b.note(name), note);
        assert_eq!(fs::read_to_string(mirror.join("orchard").join(format!("{name}.md"))).unwrap(), note);
        assert!(!a.project_folder().join(format!("{name}.conflict.md")).exists(), "{name}");
        let read = a.pg(&["read", name]);
        assert!(read.contains(expected), "{name}: {read}");
    }
    for device in [&a, &b] {
        assert_eq!(device.note("overlap"), a_conflict);
        assert_eq!(device.note("overlap.conflict"), b_conflict);
    }
    assert_eq!(fs::read_to_string(mirror.join("orchard/overlap.conflict.md")).unwrap(), b_conflict);
}
