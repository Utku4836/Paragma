//! Owner-local, deliberately selected synthetic records only.
use super::*;
use crate::project::Home;
use crate::settings::Settings;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn record(category: &str, origin: Origin, tags: &[&str]) -> Preference {
    Preference {
        id: 1,
        text: "Synthetic body".into(),
        title: Some("Synthetic title".into()),
        category: category.into(),
        tags: tags.iter().map(|s| (*s).into()).collect(),
        origin,
        source: "Synthetic source".into(),
        reason: Some("Synthetic reason".into()),
        example: Some("Synthetic example".into()),
        created: 1,
        updated: 1,
    }
}
fn press(app: &mut App, key: KeyCode) {
    app.key(KeyEvent::new(key, KeyModifiers::NONE));
}
fn files(root: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    fn visit(root: &std::path::Path, list: &mut Vec<(std::path::PathBuf, Vec<u8>)>) {
        for file in std::fs::read_dir(root).unwrap() {
            let path = file.unwrap().path();
            if path.is_dir() {
                visit(&path, list);
            } else {
                list.push((path.clone(), std::fs::read(path).unwrap()));
            }
        }
    }
    let mut all = Vec::new();
    visit(root, &mut all);
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

#[test]
fn explains_stated_guess_private_and_disabled_without_emitting_note_fields() {
    let s = Settings::default();
    let text = |r: Preference, cfg: &Settings| {
        let lines = applicability(&r, cfg).join("\n");
        for private in ["Synthetic", "unrelated tag"] {
            assert!(!lines.contains(private), "{lines}");
        }
        lines
    };
    let tagged = || record("Rules", Origin::Stated, &["unrelated tag", "before build", "before push", "MUST"]);
    let stated = text(tagged(), &s);
    assert!(stated.contains("build, push") && stated.contains("can pause once") && stated.contains("not evidence"));
    let phrase = text(record("Rules", Origin::Stated, &["before cargo build", "must"]), &s);
    assert!(
        phrase.contains("cargo build")
            && phrase.contains("Ordered words within one command")
            && phrase.contains("can pause once")
    );
    let bad = text(record("Rules", Origin::Stated, &["before --flag", "before /tmp", "must"]), &s);
    assert!(bad.contains("nonmatching flags or punctuation") && !bad.contains("can pause"));
    let mixed = text(record("Rules", Origin::Stated, &["before build", "before /tmp", "must"]), &s);
    assert!(mixed.contains("won't match") && mixed.contains("can pause once"));
    let no_word = text(record("Rules", Origin::Stated, &["must"]), &s);
    assert!(no_word.contains("alone does not pause") && !no_word.contains("can pause once"));
    let guess = text(record("Rules", Origin::Inferred, &["before push", "must"]), &s);
    assert!(guess.contains("eligible in a relevant message or local project search") && !guess.contains("push"));
    let private = text(record("pRivAte/Journal", Origin::Stated, &["before push"]), &s);
    assert!(private.contains("never offered unasked") && !private.contains("push"));
    let sub = text(record("Rules/Private", Origin::Stated, &["before push"]), &s);
    assert!(sub.contains("reminder") && !sub.contains("never offered unasked"));
    for (cfg, reason) in
        [(Settings { personal: false, ..s.clone() }, "Settings"), (Settings { mode: "manual".into(), ..s }, "manual")]
    {
        let off = text(tagged(), &cfg);
        assert!(off.contains(reason) && !off.contains("eligible") && !off.contains("push"));
        assert_eq!(off.contains("Explicit pg open"), cfg.mode == "manual");
        assert_eq!(off.contains("Relevant local project searches"), cfg.mode == "manual");
        assert_eq!(off.contains("read --user still works"), !cfg.personal);
    }
}
#[test]
fn current_multiword_patterns_match_one_command_not_quoted_payload_or_separate_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let home = Home { root: tmp.path().into() };
    Personal::change(&home, |p| {
        let mut r = record("Rules", Origin::Stated, &[]);
        r.category = p.add_label(Label::Category, "Rules")?;
        r.tags = recall::tags(p, Some("cargo build,--flag"), true)?;
        p.add(r)
    })
    .unwrap();
    let fresh = std::collections::HashSet::new();
    for command in ["cargo build", "cargo --verbose build", "eval 'cargo build'", "ssh server 'cargo build'"] {
        assert!(
            matches!(recall::before(&home, &fresh, command).unwrap().as_slice(), [(id, _, true)] if id=="p1"),
            "{command}"
        );
    }
    for command in ["build cargo", "cargo check; build", "echo 'cargo build'", "test --flag"] {
        assert!(recall::before(&home, &fresh, command).unwrap().is_empty(), "{command}");
    }
    let note = Personal::read_note(&home, 1).unwrap();
    let view = applicability(&note, &Settings::default()).join("\n");
    assert!(
        view.contains("cargo build")
            && view.contains("Ordered words within one command")
            && view.contains("can pause once")
    );
    assert!(view.contains("flags or punctuation won't match"));
}

#[test]
fn narrow_inspector_keeps_eligibility_and_wide_command_words_within_visible_rows() {
    let word = "界".repeat(24);
    let record = record("Rules", Origin::Stated, &[&format!("before {word}"), "before second", "must"]);
    let lines = applicability(&record, &Settings::default());
    let rows = inspector_rows(lines.clone());
    assert!(rows.iter().all(|s| ratatui::text::Line::from(s.as_str()).width() <= 38));
    assert_eq!(rows.join(" "), lines.join(" "));
    assert!(rows.join(" ").contains("can pause once."));
    assert!(rows.last().is_some_and(|r| r.ends_with("delivery.")));
}

#[test]
fn very_wide_preview_labels_keep_the_must_and_delivery_lines_on_screen() {
    use ratatui::{Terminal, backend::TestBackend, text::Line};

    let wide = "\u{17d8}".repeat(18); // Khmer sign: three display cells each
    assert!(Line::from(wide.as_str()).width() > 38);
    assert_eq!(command_label("short-word"), "short-word");
    assert_eq!(command_label("abcdefghijklmnopqr"), "abcdefghijklmnopqr");
    assert_eq!(command_label("abcdefghijklmnopqrs"), "abcdefghijklmnopqr…");
    for word in [&wide, &"界".repeat(24)] {
        let displayed = command_label(word);
        assert!(displayed.ends_with('…') && Line::from(displayed.as_str()).width() <= 19);
        assert!(word.starts_with(displayed.trim_end_matches('…')));
    }
    // Store valid but unusually wide tags through the real owner-local path.
    let tmp = tempfile::tempdir().unwrap();
    let home = Home { root: tmp.path().into() };
    let tags = format!("{wide},{},build", "界".repeat(24));
    Personal::change(&home, |p| {
        let mut r = record("Rules", Origin::Stated, &[]);
        r.category = p.add_label(Label::Category, "Rules")?;
        r.tags = recall::tags(p, Some(&tags), true)?;
        p.add(r)
    })
    .unwrap();
    let note_files = files(&home.root.join("user"));
    let note = Personal::read_note(&home, 1).unwrap();
    let lines = applicability(&note, &Settings::default());
    let rows = inspector_rows(lines.clone());
    assert!(rows.iter().all(|s| Line::from(s.as_str()).width() <= 38));
    assert_eq!(rows.join(" "), lines.join(" "));
    assert!(rows.join(" ").contains("can pause once."));
    let fresh = std::collections::HashSet::new();
    assert!(matches!(recall::before(&home,&fresh,"cargo build").unwrap().as_slice(), [(id,_,true)] if id=="p1"));
    let mut app = App::new(Home { root: home.root.clone() }, None);
    app.go(Section::User);
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('i'));
    for width in [62, 92] {
        let mut terminal = Terminal::new(TestBackend::new(width, 36)).unwrap();
        terminal.draw(|f| super::super::draw::draw(f, &mut app)).unwrap();
        let view = terminal
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        for text in [
            "When agents may use p1",
            "marked must",
            "pause once.",
            "Eligibility only, not evidence",
            "delivery.",
            "Close",
        ] {
            assert!(view.contains(text), "{width}: missing {text}\n{view}");
        }
    }
    assert_eq!(note_files, files(&home.root.join("user")));
}

#[test]
fn explicitly_selected_note_inspector_has_only_close_and_leaves_the_original_copy_lines_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let home = Home { root: temp.path().into() };
    Personal::change(&home, |p| {
        let mut r = record("Rules", Origin::Stated, &[]);
        r.category = p.add_label(Label::Category, "Rules")?;
        r.tags = recall::tags(p, Some("build"), true)?;
        p.add(r)
    })
    .unwrap();
    // Anchor the displayed tag and importance against the actual read-only recall path.
    let fresh = std::collections::HashSet::new();
    assert!(matches!(recall::before(&home,&fresh,"cargo build").unwrap().as_slice(), [(id,_,true)] if id=="p1"));
    assert!(recall::before(&home, &fresh, "cargo test").unwrap().is_empty());
    assert!(recall::before(&home, &["p1".into()].into(), "cargo build").unwrap().is_empty());
    let user_root = home.root.join("user");
    let note_files = files(&user_root);
    let mut app = App::new(Home { root: home.root.clone() }, None);
    app.go(Section::User);
    press(&mut app, KeyCode::Char('i')); // first row is a category, never a guess about a note
    assert!(app.modal.is_none());
    press(&mut app, KeyCode::Enter); // enter the category
    press(&mut app, KeyCode::Enter);
    let Some(Modal::Message { title: before, lines: original }) = app.modal.clone() else {
        panic!("expected original note")
    };
    assert!(original.iter().any(|s| s == "Synthetic body") && !original.iter().any(|s| s.contains("build")));
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('i'));
    assert!(
        matches!(&app.modal,Some(Modal::Choose{title,lines,options,..}) if title.ends_with("p1") && lines.iter().any(|l|l.contains("build")) && matches!(options.as_slice(),[(label,Act::Nothing)] if label=="Close"))
    );
    press(&mut app, KeyCode::Char('c'));
    assert!(matches!(app.modal, Some(Modal::Choose { .. })));
    press(&mut app, KeyCode::Enter);
    assert!(app.modal.is_none());
    press(&mut app, KeyCode::Enter);
    assert!(matches!(&app.modal,Some(Modal::Message{title,lines}) if title==&before && lines==&original));
    assert_eq!(note_files, files(&user_root));
    assert!(!home.root.join("user-vectors.db").exists());
}
