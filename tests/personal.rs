//! Disposable two-project fixtures. User never reads an
//! installed account, past conversation or the actual user's preferences.

#![allow(clippy::disallowed_methods, reason = "tests make their own throwaway files")]

use serde_json::{Value, json};
use std::{
    fs,
    io::Write as _,
    path::PathBuf,
    process::{Command, Stdio},
};
use tempfile::TempDir;

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        let f = Self(tempfile::tempdir().unwrap());
        for dir in ["harbor", "orchard", "profile", "tmp"] {
            fs::create_dir(f.0.path().join(dir)).unwrap();
        }
        for code in ["harbor", "orchard"] {
            f.pg(code, &["open", code], true);
        }
        f
    }

    fn prefs(&self) -> PathBuf {
        self.0.path().join("memory/preferences.md")
    }

    fn cli(&self, code: &str) -> Command {
        let profile = self.0.path().join("profile");
        let tmp = self.0.path().join("tmp");
        let mut c = Command::new(env!("CARGO_BIN_EXE_pg"));
        c.env_clear();
        for key in ["PATH", "SystemRoot", "WINDIR", "ComSpec", "PATHEXT"] {
            if let Some(val) = std::env::var_os(key) {
                c.env(key, val);
            }
        }
        c.env("HOME", &profile)
            .env("USERPROFILE", &profile)
            .env("XDG_CONFIG_HOME", &profile)
            .env("GIT_CONFIG_GLOBAL", profile.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("TMPDIR", &tmp)
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .env("PARAGMA_HOME", self.0.path().join("memory"))
            .env("PARAGMA_SESSION", format!("test-{code}"))
            .env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_SLEEP", "off")
            .env("PARAGMA_VECTORS", "now")
            .env("PARAGMA_AUTONOMY", "off")
            .current_dir(self.0.path().join(code));
        c
    }

    fn pg(&self, code: &str, args: &[&str], success: bool) -> String {
        let out = self.cli(code).args(args).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.success(), success, "{args:?}\n{text}\n{err}");
        format!("{text}{err}")
    }

    fn mcp(&self, messages: &[Value]) -> String {
        let mut child = self.cli("orchard").arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        for v in messages {
            writeln!(input, "{v}").unwrap();
        }
        drop(input);
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{:?}", out.status);
        String::from_utf8(out.stdout).unwrap()
    }

    fn add(&self, text: &str) -> String {
        self.pg("harbor", &["personal", "add", text, "--source", "Example feedback", "--origin", "stated"], true)
    }
}

const ORIGINAL: &str = "Prefer emerald calendar labels";
const CORRECTED: &str = "Prefer cobalt calendar labels";
const PROJECT_FACT: &str = "Harbor uses lattice staging";

#[test]
fn personal_scope_works_across_projects_without_indexing_project_facts_or_preferences() {
    let f = Fixture::new();
    f.pg("harbor", &["write", "--decision", PROJECT_FACT], true);
    assert!(f.add(ORIGINAL).contains("p1"));
    for code in ["harbor", "orchard"] {
        let found = f.pg(code, &["personal", "find", "emerald"], true);
        assert!(found.contains(ORIGINAL) && found.contains("stated by the user"), "{found}");
        assert!(f.pg(code, &["open"], true).contains(ORIGINAL), "the card holds in every project");
        assert!(f.pg(code, &["find", "emerald calendar"], false).contains("from personal memory"));
        assert!(!f.pg(code, &["personal", "find", "lattice"], true).contains(PROJECT_FACT));
    }
}

#[test]
fn corrections_keep_identity_and_rejections_remove_the_old_text_from_lookup() {
    let f = Fixture::new();
    f.pg("harbor", &["personal", "add", ORIGINAL, "--origin", "inferred", "--source", "Draft example"], true);
    let old = f.pg("orchard", &["personal", "show", "p1"], true);
    assert!(old.contains("agent inference") && old.contains("Draft example"));
    f.pg("orchard", &["personal", "edit", "p1", CORRECTED, "--origin", "stated", "--source", "User correction"], true);
    assert!(!f.pg("harbor", &["personal", "find", "emerald"], true).contains(ORIGINAL));
    let new = f.pg("harbor", &["personal", "show", "p1"], true);
    assert!(new.contains(CORRECTED) && new.contains("stated by the user") && new.contains("User correction"));
    assert!(new.contains("created:") && new.contains("updated:"));
    f.pg("orchard", &["personal", "remove", "p1"], true);
    assert!(!f.pg("harbor", &["personal", "find", "cobalt"], true).contains(CORRECTED));
    assert!(f.add("Prefer postcards").contains("p2"));
}

#[test]
fn categories_and_tags_can_be_renamed_merged_and_moved_without_changing_ids() {
    let f = Fixture::new();
    for (axis, label) in [("category", "Writing"), ("category", "Design"), ("tag", "Web"), ("tag", "Docs")] {
        f.pg("harbor", &["personal", axis, "add", label], true);
    }
    f.pg(
        "harbor",
        &[
            "personal",
            "add",
            ORIGINAL,
            "--origin",
            "stated",
            "--source",
            "Example feedback",
            "--category",
            "Writing",
            "--tag",
            "web",
            "--tag",
            "Docs",
        ],
        true,
    );
    f.pg("harbor", &["personal", "category", "remove", "Writing"], false);
    f.pg("orchard", &["personal", "category", "rename", "Writing", "Copy"], true);
    f.pg("harbor", &["personal", "category", "merge", "Copy", "Design"], true);
    f.pg("orchard", &["personal", "tag", "merge", "Web", "Docs"], true);
    let text = f.pg("harbor", &["personal", "find", "emerald", "--category", "design", "--tag", "docs"], true);
    assert!(text.contains("p1"));
    f.pg("harbor", &["personal", "move", "p1", "General"], true);
    f.pg("orchard", &["personal", "tag", "remove", "Docs"], true);
    let text = f.pg("harbor", &["personal", "show", "p1"], true);
    assert!(text.contains("category: General") && text.contains("tags: none") && text.contains(ORIGINAL), "{text}");
}

#[test]
fn explicit_migration_preserves_legacy_records_and_keeps_user_off_project_surfaces() {
    let f = Fixture::new();
    let legacy_note = "Use concise descriptions.";
    let legacy = format!(
        "<!-- paragma:personal 1 -->\n{}\n# Personal Brain\n\n```json\n{}\n```\n",
        json!(legacy_note),
        json!({
            "next": 11,
            "categories": ["Writing", "General"],
            "tags": ["docs"],
            "records": [{
                "id": 10, "text": "Use descriptive captions", "category": "Writing",
                "tags": ["docs"], "origin": "stated", "source": "Legacy fixture",
                "reason": "Clarity", "example": "Short caption",
                "created": 100, "updated": 101
            }]
        })
    );
    fs::write(f.prefs(), &legacy).unwrap();
    assert!(!f.pg("harbor", &["open"], true).contains(legacy_note));
    assert!(f.pg("orchard", &["read", "--user", "p10"], true).contains("Use descriptive captions"));
    assert!(!f.0.path().join("memory/user").exists(), "a read must not migrate");
    let first = f.add(ORIGINAL);
    assert!(first.contains("p11") && first.contains("original preferences.md is unchanged"));
    assert_eq!(fs::read_to_string(f.prefs()).unwrap(), legacy);
    assert!(f.pg("orchard", &["personal", "cue"], true).contains(legacy_note));
    assert!(f.pg("orchard", &["read", "--user", "p10"], true).contains("Legacy fixture"));
    assert!(f.add(CORRECTED).contains("p12"));
    assert_eq!(fs::read_to_string(f.prefs()).unwrap(), legacy);
    let output = f.mcp(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"pg","arguments":{"args":["personal","show","p11"]}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"pg","arguments":{"args":["find","--user","emerald"]}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"pg_batch","arguments":{"calls":[["read","--user","p11"]]}}}),
    ]);
    assert!(!output.contains(ORIGINAL), "{output}");
    assert!(output.contains("not project MCP"), "{output}");
    f.pg("harbor", &["personal", "cue", "--clear"], true);
    assert!(!f.pg("orchard", &["open"], true).contains(legacy_note));
    assert_eq!(fs::read_to_string(f.prefs()).unwrap(), legacy);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let root = f.0.path().join("memory/user");
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(root.join(".manifest.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn scoped_verbs_use_one_multifile_store_without_stealing_project_names() {
    fn markdown(dir: &std::path::Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .flat_map(|entry| {
                let path = entry.path();
                if path.is_dir() {
                    markdown(&path)
                } else if path.extension().is_some_and(|x| x == "md") {
                    vec![path]
                } else {
                    Vec::new()
                }
            })
            .collect()
    }
    let f = Fixture::new();
    let root = f.0.path().join("memory/user");
    f.pg("harbor", &["write", "user", "Ordinary project note"], true);
    assert!(f.pg("harbor", &["read", "user"], true).contains("Ordinary project note"));
    fs::write(f.0.path().join("harbor/review.txt"), "Use clear transcript labels").unwrap();
    assert!(
        f.pg(
            "harbor",
            &[
                "write",
                "--user",
                "--file",
                "review.txt",
                "--title",
                "Audio reviews",
                "--source",
                "Selected fixture",
                "--category",
                "Media/Audio"
            ],
            true
        )
        .contains("p1")
    );
    assert!(f.pg("orchard", &["write", "--user", ORIGINAL, "--source", "Owner fixture"], true).contains("p2"));
    assert_eq!(markdown(&root.join("notes")).len(), 2);
    assert!(
        markdown(&root.join("notes")).iter().any(|p| p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("audio-reviews"))
    );
    assert!(f.pg("orchard", &["read", "--user", "p1"], true).contains("Use clear transcript labels"));
    assert!(f.pg("orchard", &["find", "--user", "audio reviews"], true).contains("Audio reviews"));
    assert!(f.pg("orchard", &["ls", "--user", "Media/Audio"], true).contains("p1"));
    let project_only = f.pg("harbor", &["find", "Audio reviews"], false);
    let of_the_project = project_only.split("from personal memory").next().unwrap();
    assert!(!of_the_project.contains("clear transcript labels") && !project_only.contains("Selected fixture"));
    f.pg("harbor", &["mv", "--user", "p1", "Writing/Scripts"], true);
    f.pg("orchard", &["write", "--user", "p1", "Use clear script headings", "--title", "Script notes"], true);
    let updated = f.pg("harbor", &["personal", "show", "p1"], true);
    assert!(updated.contains("Writing/Scripts") && updated.contains("Use clear script headings"));
    f.pg("harbor", &["rm", "--user", "p1"], true);
    f.pg("orchard", &["read", "--user", "p1"], false);
    assert_eq!(markdown(&root.join("notes")).len(), 1);
    assert!(f.pg("harbor", &["personal", "name"], true).contains("User"));
    f.pg("harbor", &["personal", "name", "Reader Desk"], true);
    assert!(f.pg("orchard", &["ls", "--user"], true).contains("Reader Desk"));
    assert!(!f.pg("harbor", &["open"], true).contains("Reader Desk"));
    assert!(f.pg("harbor", &["read", "--user", "p2"], true).contains(ORIGINAL));
    f.pg("harbor", &["personal", "name", "A\nB"], false);
    f.pg("harbor", &["-p", "harbor", "find", "--user", "emerald"], false);
    assert!(root.join(".manifest.json").is_file());
}

#[test]
fn workspace_documents_keep_their_normal_name_and_local_personal_commands_stay_explicit() {
    let f = Fixture::new();
    let doc = f.0.path().join("harbor/preferences.md");
    fs::write(&doc, "# Project document\n\nReview the harbor's map layer choices.\n").unwrap();
    f.add(ORIGINAL);
    let found = f.pg("harbor", &["read", "preferences.md"], true);
    assert!(found.contains("Review the harbor's map layer choices"));
    let local = f.pg("harbor", &["personal", "show", "p1"], true);
    assert!(local.contains(ORIGINAL));
}

#[test]
fn core_uses_scoped_explicit_personal_commands() {
    let f = Fixture::new();
    let core = f.pg("harbor", &["skill", "--core"], true);
    assert!(core.contains("pg find --user") && core.contains("pg read p2"));
    // it keeps what the owner says, at once and openly, and never a key
    assert!(core.contains("say so in one line") && core.contains("--guess") && core.contains("Never keep credentials"));
}

#[test]
fn malformed_personal_file_is_not_replaced() {
    let f = Fixture::new();
    let text = "<!-- paragma:personal 1 -->\nnot valid data";
    fs::write(f.prefs(), text).unwrap();
    f.pg("harbor", &["personal", "category", "add", "Design"], false);
    assert_eq!(fs::read_to_string(f.prefs()).unwrap(), text);
}

#[test]
fn parallel_writers_keep_both_preferences() {
    let f = Fixture::new();
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| f.add(ORIGINAL));
        let b = s.spawn(|| f.add(CORRECTED));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a, b);
    assert!(f.pg("orchard", &["personal", "find", "emerald"], true).contains(ORIGINAL));
    assert!(f.pg("orchard", &["personal", "find", "cobalt"], true).contains(CORRECTED));
}

#[test]
fn imports_large_admissible_legacy_profile_without_a_record_count_regression() {
    let f = Fixture::new();
    const COUNT: usize = 4102;
    let records: Vec<_> = (1..=COUNT)
        .map(|id| {
            json!({
                "id": id, "text": "A brief fixture preference", "category": "General",
                "tags": [], "origin": "stated", "source": "Owner feedback",
                "reason": null, "example": null, "created": 30, "updated": 30
            })
        })
        .collect();
    let source = format!(
        "<!-- paragma:personal 1 -->\n\"\"\n# Personal Brain\n\n```json\n{}\n```\n",
        json!({"next": COUNT + 1, "categories": ["General"], "tags": [], "records": records})
    );
    assert!(source.len() < 1024 * 1024);
    fs::write(f.prefs(), &source).unwrap();
    assert!(f.pg("harbor", &["read", "--user", "p4102"], true).contains("brief fixture preference"));
    assert!(!f.0.path().join("memory/user").exists());
    assert!(f.add("A new User note after the import").contains("p4103"));
    assert!(f.pg("orchard", &["read", "--user", "p4102"], true).contains("brief fixture preference"));
    assert!(f.pg("orchard", &["read", "--user", "p4103"], true).contains("after the import"));
    assert_eq!(fs::read_to_string(f.prefs()).unwrap(), source);
}

#[test]
fn reading_one_user_note_does_not_open_an_unrelated_missing_note() {
    fn locate(root: &std::path::Path) -> Option<PathBuf> {
        fs::read_dir(root).ok()?.flatten().find_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                locate(&path)
            } else {
                path.file_name().and_then(|n| n.to_str()).filter(|n| n.starts_with("p2-")).map(|_| path.clone())
            }
        })
    }
    let f = Fixture::new();
    f.add(ORIGINAL);
    f.add(CORRECTED);
    let removed = locate(&f.0.path().join("memory/user/notes")).expect("synthetic second note");
    fs::rename(&removed, removed.with_extension("off")).unwrap();
    assert!(f.pg("harbor", &["read", "--user", "p1"], true).contains(ORIGINAL));
    f.pg("harbor", &["read", "--user", "p2"], false);
    // the others are listed; the one that cannot be read is named on stderr
    let all = f.pg("harbor", &["ls", "--user"], true);
    assert!(all.contains(ORIGINAL) && !all.contains(CORRECTED), "{all}");
}

impl Fixture {
    /// What a hook says, as Claude Code calls it.
    fn hook(&self, code: &str, event: Value) -> Value {
        let mut e = json!({"session_id": "s1", "cwd": self.0.path().join(code)});
        for (k, v) in event.as_object().unwrap() {
            e[k] = v.clone();
        }
        let mut child = self
            .cli(code)
            .args(["hook", "claude"])
            .env("PARAGMA_PATIENCE_MS", "20000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(e.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
    }
}

#[test]
fn an_agent_keeps_what_the_user_says_once_and_apart_from_its_guesses() {
    let f = Fixture::new();
    let keep = |args: &[&str]| f.pg("harbor", &[&["write", "--user"], args].concat(), true);
    assert!(keep(&["The user wants short answers.", "--why", "said it twice"]).contains("Saved p1"));
    assert!(f.pg("harbor", &["read", "--user", "p1"], true).contains("reason: said it twice"));
    assert!(keep(&["The user wants short answers"]).contains("kept already: p1"));
    assert!(keep(&["The user likes dark themes in every program.", "--guess"]).contains("Saved p2"));
    let card = f.pg("orchard", &["open"], true);
    assert!(card.contains("p1 (Preferences): The user wants short answers."), "{card}");
    assert!(!card.contains("dark themes"), "a guess is not followed: {card}");
    // the user says it: no longer a guess, and not a second note
    assert!(keep(&["The user likes dark themes in every program."]).contains("the user's word now"));
    assert!(f.pg("orchard", &["open"], true).contains("dark themes"));
    // a key is refused; what is private is never given unasked
    f.pg("harbor", &["write", "--user", "My key is ghp_0123456789abcdefghijABCDEFGHIJ012345"], false);
    keep(&["The user moves house in May.", "--category", "Private"]);
    assert!(!f.pg("orchard", &["open"], true).contains("moves house"));
    assert!(f.pg("orchard", &["find", "--user", "house"], true).contains("moves house"));
    // turned off: nothing unasked
    f.pg("harbor", &["setup", "--personal", "off"], true);
    assert!(!f.pg("orchard", &["open"], true).contains("short answers"));
}

#[test]
fn personal_notes_come_with_a_message_and_right_before_a_command() {
    let f = Fixture::new();
    let keep = |args: &[&str]| f.pg("harbor", &[&["write", "--user"], args].concat(), true);
    keep(&["Commit messages carry no name of a tool or a model.", "--before", "commit"]);
    keep(&["Ask the user before anything is published to npm.", "--before", "publish", "--must"]);
    keep(&["The user trains for a marathon and runs four times a week.", "--category", "About me"]);
    let context = |v: &Value| v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string();
    let message = |code: &str, id: &str, text: &str| {
        context(&f.hook(code, json!({"hook_event_name":"UserPromptSubmit","session_id":id,"prompt":text})))
    };
    // in any project, in another language, once in a conversation
    assert!(message("orchard", "m1", "maraton antrenmanım için program yapalım").contains("p3 (About me)"));
    assert!(!message("orchard", "m1", "maraton antrenmanım için program yapalım").contains("p3"));
    assert!(!message("orchard", "m2", "run the tests again").contains("p3"));
    let run = |id: &str, command: &str| {
        f.hook(
            "orchard",
            json!({"hook_event_name":"PreToolUse","session_id":id,"tool_name":"Bash","tool_input":{"command":command}}),
        )
    };
    let said = run("c1", "git commit -m 'Fix totals'");
    assert!(context(&said).contains("no name of a tool") && said["hookSpecificOutput"]["permissionDecision"].is_null());
    assert_eq!(run("c1", "git commit -m 'More'"), Value::Null, "once in a conversation");
    assert_eq!(run("c1", "git status"), Value::Null);
    // very important: stopped once, with the rule, then let through
    let stopped = run("c1", "npm publish");
    assert_eq!(stopped["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(stopped.to_string().contains("Ask the user before anything is published"));
    assert_eq!(run("c1", "npm publish"), Value::Null);
    // a folder without a project: the card, and nothing of a project
    std::fs::create_dir_all(f.0.path().join("elsewhere")).unwrap();
    let start = f.hook("elsewhere", json!({"hook_event_name":"SessionStart","source":"startup"}));
    assert!(context(&start).contains("marathon") && !context(&start).contains("belongs to project"), "{start}");
}

#[test]
fn notes_kept_before_agents_got_them_wait_for_their_owners_word() {
    let f = Fixture::new();
    f.add(ORIGINAL);
    let home = f.0.path().join("memory");
    let _ = fs::remove_file(home.join("config.toml"));
    fs::write(home.join("version"), "1.5.0 0000000000000000\n").unwrap();
    let first = f.pg("harbor", &["open"], true);
    assert!(first.contains("pg setup --personal on") && !first.contains(ORIGINAL), "{first}");
    assert!(!f.pg("harbor", &["open"], true).contains(ORIGINAL));
    f.pg("harbor", &["setup", "--personal", "on"], true);
    assert!(f.pg("harbor", &["open"], true).contains(ORIGINAL));
}

/// Twenty ways to ask for five notes, in other words and languages.
#[test]
fn a_personal_note_is_found_however_it_is_asked_for() {
    let f = Fixture::new();
    for text in [
        "Ask the user before a big piece of work starts; no code before they agree to the plan.",
        "Answers are short: the result first, no filler.",
        "Interfaces must not look generated: one theme, aligned text, no stock icons.",
        "Commit messages carry no name of a tool or a model.",
        "The user is new to Linux and wants each command explained in a few words.",
    ] {
        f.pg("harbor", &["write", "--user", text], true);
    }
    for (query, id) in [
        ("may I start right away", "p1"),
        ("planı onaylamadan başlayayım mı", "p1"),
        ("should I write the code now", "p1"),
        ("büyük işlere nasıl başlıyoruz", "p1"),
        ("how long should my reply be", "p2"),
        ("cevap uzunluğu", "p2"),
        ("uzun mu anlatayım", "p2"),
        ("yazım tarzı kısa mı", "p2"),
        ("what design does he like", "p3"),
        ("arayüz nasıl olsun", "p3"),
        ("icons in the menu", "p3"),
        ("tasarım zevki", "p3"),
        ("commit message style", "p4"),
        ("commit kuralı", "p4"),
        ("may I sign the commit", "p4"),
        ("commit'e model adı yazılır mı", "p4"),
        ("how well does the user know Linux", "p5"),
        ("terminal komutlarını açıklayayım mı", "p5"),
        ("is the user a beginner", "p5"),
        ("linux bilgisi", "p5"),
    ] {
        let found = f.pg("orchard", &["find", "--user", query], true);
        assert!(found.contains(&format!("{id} [")), "{query}: {found}");
    }
    // a word for the place itself, or nothing at all: everything there is
    for args in [&["find", "--user", "zzyzx qwfp"][..], &["find", "--user"], &["read", "--user"], &["ls", "--user"]] {
        let all = f.pg("orchard", args, true);
        assert!((1..=5).all(|n| all.contains(&format!("p{n} ["))), "{args:?}: {all}");
    }
    // the number an agent was given, not the project note that has it too
    assert!(f.pg("orchard", &["read", "p1"], true).contains("before a big piece of work"));
    assert!(f.pg("orchard", &["read", "project"], true).contains("[p1 project]"));
    // a search and the list of a project say that it is there
    let beside = f.pg("orchard", &["find", "commit message style"], false);
    assert!(beside.contains("from personal memory") && beside.contains("p4 (Preferences)"), "{beside}");
    assert!(f.pg("orchard", &["ls"], true).contains("personal memory (about the user, in every project): 5 notes"));
    f.pg("harbor", &["setup", "--personal", "off"], true);
    assert!(!f.pg("orchard", &["find", "commit message style"], false).contains("personal memory"));
}

#[test]
fn an_empty_personal_memory_is_named_and_asked_about_now_and_then() {
    let f = Fixture::new();
    let context = |v: &Value| v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string();
    let start = |source: &str| context(&f.hook("harbor", json!({"hook_event_name":"SessionStart","source":source})));
    assert!(start("startup").contains("nothing kept yet") && start("startup").contains("pg write --user"));
    assert!(f.pg("harbor", &["ls"], true).contains("(about the user, in every project): empty"));
    let say = |n: usize| {
        context(&f.hook("harbor", json!({"hook_event_name":"UserPromptSubmit","prompt":format!("go on, part {n}")})))
    };
    let asked = |range: std::ops::Range<usize>| range.filter(|n| say(*n).contains("nothing about the user")).count();
    assert_eq!(asked(0..9), 0);
    assert_eq!(asked(9..10), 1);
    // rarer each time, and from the start again once something was kept
    assert_eq!(asked(10..29), 0);
    assert_eq!(asked(29..30), 1);
    f.pg("harbor", &["write", "--user", "Answers are short."], true);
    assert_eq!(asked(30..39), 0);
    assert_eq!(asked(39..40), 1);
    // after a summary the user's words are in it
    assert!(start("compact").contains("the summary above holds what the user said"));
    assert!(!start("startup").contains("the summary above"));
}

#[test]
fn a_rule_two_projects_have_is_the_users_own() {
    let f = Fixture::new();
    f.pg("harbor", &["write", "--rule", "Nothing is hardcoded: every value comes from the settings"], true);
    let second = f.pg("orchard", &["write", "--rule", "Never hardcode a value, it always comes from settings"], true);
    assert!(second.contains("harbor:r1 says much the same") && second.contains("pg write --user"), "{second}");
    let other = f.pg("orchard", &["write", "--rule", "Photos stay under two megabytes"], true);
    assert!(!other.contains("says much the same"), "{other}");
}

/// The newer word of the user holds; a guess never writes over it.
#[test]
fn a_correction_of_what_the_user_said_takes_its_place() {
    let f = Fixture::new();
    let keep = |args: &[&str]| f.pg("harbor", &[&["write", "--user"], args].concat(), true);
    keep(&["Always squash commits before merging a pull request"]);
    let said = keep(&["Never squash commits before merging a pull request"]);
    assert!(said.contains("Always squash commits"), "{said}");
    let all = f.pg("orchard", &["ls", "--user"], true);
    assert!(all.contains("Never squash") && !all.contains("Always squash"), "{all}");
    keep(&["Always squash commits before merging a pull request", "--guess"]);
    assert!(f.pg("orchard", &["read", "p1"], true).contains("Never squash"));
    // what is given with an id, or with a note that is there, is kept too
    keep(&["p1", "--why", "history stays readable", "--before", "git merge", "--must"]);
    let one = f.pg("orchard", &["read", "p1"], true);
    assert!(
        one.contains("history stays readable") && one.contains("before git merge") && one.contains("must"),
        "{one}"
    );
    assert!(!f.pg("orchard", &["ls", "--user"], true).contains("p1 [Preferences · stated by the user] p1"));
    f.pg("harbor", &["write", "--user", "p1"], false);
    // several words: a command that holds them in their order
    let run = |id: &str, command: &str| {
        f.hook(
            "orchard",
            json!({"hook_event_name":"PreToolUse","session_id":id,"tool_name":"Bash","tool_input":{"command":command}}),
        )
        .to_string()
    };
    assert!(run("c1", "git -C ../x merge main").contains("Never squash"));
    assert!(!run("c2", "git log && ./merge").contains("Never squash"));
    assert!(!run("c3", "cat > note.md <<'E'\ngit merge\nE").contains("Never squash"));
}
