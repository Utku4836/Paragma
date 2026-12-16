//! The same exercise runs against the old and new workspace. No user's home,
//! no clipboard interaction, no provider or sync. Rendering goes to a fixed
//! in-memory terminal so measurements don't include emulator or network lag.
use super::app::{App, Section};
use super::draw;
use crate::project::{Home, Project};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

fn fixture() -> (tempfile::TempDir, Home, Project) {
    let tmp = tempfile::tempdir().unwrap();
    let home = Home { root: tmp.path().into() };
    let project = Project { name: "Atlas".into(), dir: home.projects_dir().join("Atlas") };
    std::fs::create_dir_all(project.meta_dir()).unwrap();
    (tmp, home, project)
}

fn press(app: &mut App, code: KeyCode) {
    app.key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn frame(term: &mut Terminal<TestBackend>, app: &mut App) {
    term.draw(|f| draw::draw(f, app)).unwrap();
}

#[test]
#[ignore = "manual benchmark on 5000 on-disk notes; run with --ignored --nocapture"]
fn measure_notebook() {
    let (_tmp, home, project) = fixture();
    for i in 0..5000 {
        let body = format!("# Memo {i}\nChoose a block. [[memo-{:04}]] and [[memo-0001]]\n", (i + 1) % 5000);
        std::fs::write(project.dir.join(format!("memo-{i:04}.md")), body).unwrap();
    }
    let start = Instant::now();
    let mut app = App::new(home, Some(project));
    app.go(Section::Notes);
    let mut term = Terminal::new(TestBackend::new(120, 34)).unwrap();
    frame(&mut term, &mut app);
    println!("notebook: open through first frame {} us", start.elapsed().as_micros());
    // Don't time the initial index build with the scrolling.
    if let Some(rx) = app.index_rx.take() {
        app.index = rx.recv().ok();
    }
    let measure = |label: &str, count: usize, op: &mut dyn FnMut()| {
        let mut samples = Vec::new();
        for _ in 0..count {
            let start = Instant::now();
            op();
            samples.push(start.elapsed().as_micros());
        }
        samples.sort_unstable();
        println!(
            "notebook: {label} p50={} us p95={} us ({count} samples)",
            samples[count / 2],
            samples[count * 95 / 100]
        );
    };
    measure("navigate", 100, &mut || {
        press(&mut app, KeyCode::Down);
        frame(&mut term, &mut app);
    });
    measure("redraw", 50, &mut || frame(&mut term, &mut app));
    measure("palette", 40, &mut || {
        std::hint::black_box(app.palette_items("memo-0025"));
    });
    press(&mut app, KeyCode::Enter);
    assert!(app.open.is_some());
    measure("type + draw", 100, &mut || {
        press(&mut app, KeyCode::Char('x'));
        frame(&mut term, &mut app);
    });
}

use super::app::{Hit, Modal};
use super::data;
use super::editor::{Editor, Pos};
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

fn library() -> (tempfile::TempDir, App, Project) {
    let (tmp, home, project) = fixture();
    std::fs::write(
        project.dir.join("first.md"),
        "---\ntitle: First note\ntags: [design, ideas]\n---\nReview [[Orion#Plan|the plan]].\n",
    )
    .unwrap();
    std::fs::write(project.dir.join("second.md"), "---\ntitle: Second note\naliases: [Orion]\n---\nTarget\n").unwrap();
    let mut app = App::new(home, Some(project.clone()));
    app.go(Section::Notes);
    if let Some(rx) = app.index_rx.take() {
        app.index = rx.recv().ok();
    }
    (tmp, app, project)
}

fn screen(app: &mut App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    frame(&mut term, app);
    let mut out = String::new();
    for row in term.backend().buffer().content.chunks(w as usize) {
        let line = row.iter().map(|cell| cell.symbol()).collect::<String>();
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn ctrl(app: &mut App, c: char) {
    app.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
}

#[test]
fn follow_aliased_links_and_refresh_the_preview_on_external_writes() {
    let (_tmp, mut app, project) = library();
    let rendered = screen(&mut app, 120, 24);
    assert!(rendered.contains("Review the plan."), "{rendered}");
    assert!(rendered.contains("First note") && rendered.contains("Second note"));
    assert_eq!(app.catalog.connections("second.md").unwrap().from, ["first"]);
    press(&mut app, KeyCode::Char('l'));
    assert!(matches!(app.modal, Some(Modal::Palette { .. })));
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.open.as_ref().unwrap().rel, "second.md");
    ctrl(&mut app, 'g');
    app.set_cur(0);
    std::fs::write(project.dir.join("first.md"), "A completely different note.\n").unwrap();
    app.reload_if_changed();
    assert!(screen(&mut app, 120, 24).contains("completely different"));
    assert!(app.catalog.connections("second").is_none());
}

#[test]
fn mouse_navigation_parks_unsaved_work_and_modals_block_background_clicks() {
    let (_tmp, mut app, project) = library();
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('Z'));
    let draft = app.open.as_ref().unwrap().ed.text();
    let visible = screen(&mut app, 120, 32);
    assert!(visible.contains("unsaved"), "{visible}");
    let (r, _) = app.hits.iter().find(|(_, hit)| matches!(hit, Hit::Row(1))).unwrap();
    app.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: r.x + 2,
        row: r.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.open.as_ref().unwrap().rel, "second.md");
    assert!(app.unsaved());
    ctrl(&mut app, 'g');
    app.set_cur(0);
    assert!(screen(&mut app, 112, 26).contains("Unsaved draft"));
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.open.as_ref().unwrap().ed.text(), draft);
    ctrl(&mut app, 'b');
    screen(&mut app, 120, 32);
    assert!(!app.hits.iter().any(|(_, h)| matches!(h, Hit::Row(_))));
    ctrl(&mut app, 'n');
    screen(&mut app, 120, 32);
    assert!(matches!(app.modal, Some(Modal::Input { .. })));
    assert!(!app.hits.iter().any(|(_, h)| matches!(h, Hit::Editor | Hit::Section(_) | Hit::TabClose(_))));
    press(&mut app, KeyCode::Esc);
    std::fs::write(project.dir.join("first.md"), "External update").unwrap();
    ctrl(&mut app, 's');
    assert!(matches!(app.modal, Some(Modal::Changed { .. })));
    assert_eq!(std::fs::read_to_string(project.dir.join("first.md")).unwrap(), "External update");
    assert!(app.unsaved());
}

#[test]
fn editor_saves_body_keeps_properties_and_refreshes_reader_after_undo() {
    let (_tmp, mut app, project) = library();
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('Z'));
    ctrl(&mut app, 'p');
    assert!(screen(&mut app, 106, 23).contains("ZReview"));
    press(&mut app, KeyCode::Char('e'));
    ctrl(&mut app, 'z');
    ctrl(&mut app, 'p');
    assert!(!screen(&mut app, 106, 23).contains("ZReview"));
    press(&mut app, KeyCode::Char('e'));
    press(&mut app, KeyCode::Char('Q'));
    ctrl(&mut app, 's');
    let saved = std::fs::read_to_string(project.dir.join("first.md")).unwrap();
    assert!(saved.contains("title: First note") && saved.contains("QReview [[Orion#Plan|the plan]]."), "{saved}");
    assert!(!app.unsaved());
}

#[test]
fn wrapped_read_view_reaches_last_word_and_file_cards_are_local_metadata() {
    let (_tmp, mut app, project) = library();
    std::fs::write(project.dir.join("first.md"), format!("{}END", "long line ".repeat(300))).unwrap();
    app.reload();
    app.preview_scroll = usize::MAX;
    app.preview_of = "first.md".into();
    assert!(screen(&mut app, 94, 14).contains("END"));
    app.go(Section::Files);
    app.files = vec![data::FileRow {
        rel: "sample.PDF".into(),
        note: "second".into(),
        size: 2048,
        date: "2026-01-01".into(),
        versions: 2,
        source: "only/a/card".into(),
    }];
    let pdf = screen(&mut app, 112, 25);
    assert!(
        pdf.contains("PDF") && pdf.contains("v3") && pdf.contains("With note") && pdf.contains("only/a/card"),
        "{pdf}"
    );
    app.files[0].rel = "sample.webp".into();
    assert!(screen(&mut app, 112, 25).contains("Image"));
    for (width, height) in [(10, 4), (40, 14), (80, 24), (120, 32)] {
        app.go(Section::Notes);
        screen(&mut app, width, height);
        press(&mut app, KeyCode::Enter);
        screen(&mut app, width, height);
        ctrl(&mut app, 'g');
    }
}

#[test]
fn search_indices_are_character_offsets_and_wrapping_uses_terminal_cells() {
    let mut ed = Editor::new("İabc");
    assert!(ed.find("b", false));
    assert_eq!(ed.selected_text().as_deref(), Some("b"));
    assert_eq!(ed.selection().unwrap().0.col, 2);
    let mut ed = Editor::new("ab界cd");
    let rows = ed.rows(4);
    assert_eq!(rows, [(0, 0, 3), (0, 3, 5)]);
    assert_eq!(ed.place(&rows, 0, 3).col, 2);
    ed.click(Pos { row: 0, col: 3 }, false);
    assert_eq!(ed.cursor_row(&rows), (1, 0));
    ed.scroll = 0;
    ed.manual_scroll = true;
    ed.follow(&rows, 1);
    assert_eq!(ed.scroll, 0);
    ed.insert("!");
    ed.follow(&ed.rows(4), 1);
    assert_eq!(ed.scroll, 1);
}

#[test]
fn activity_summary_includes_agent_writes_only_and_draft_never_lists_pending_work() {
    use crate::project::plan;
    use crate::state::journal::{Did, Entry};
    let event = |who: &str, did| Entry { seq: 1, at: 10, conversation: who.into(), did };
    let events = [
        event("codex:abc", Did::Edit { file: "src/view.rs".into() }),
        event("codex:abc", Did::Secret { title: "not for sharing".into(), new: true }),
        event("interface", Did::Edit { file: "user.md".into() }),
        event("codex:abc", Did::Write { kind: "rule".into(), id: "r1".into(), what: "created".into() }),
    ];
    let lines = data::change_lines(&events, &Default::default(), 20);
    assert_eq!(lines.len(), 3);
    assert!(lines[1].contains("r1") && lines[2].contains("src/view.rs"));
    let mut note = crate::note::Note::default();
    for item in ["0.8.5: Before", "0.8.7: Saved", "0.8.7: Pending", "0.8.8: Later"] {
        assert!(plan::add_step(&mut note, item));
    }
    assert!(plan::close_step(&mut note, "0.8.5: Before"));
    assert!(plan::close_step(&mut note, "0.8.7: Saved"));
    let (title, body) = data::release_draft(&note);
    assert_eq!(title, "Release draft · 0.8.7");
    assert_eq!(body, ["- Saved"]);
}

#[test]
fn nested_folders_keep_depth_first_order_and_collapsed_status() {
    use std::collections::HashSet;
    let (_tmp, _home, p) = fixture();
    for dir in ["a/empty", "a/sub", "b", ".obsidian"] {
        std::fs::create_dir_all(p.dir.join(dir)).unwrap();
    }
    for file in ["a/sub/report.conflict.md", "a/readme.md", "root.md", "project.md", ".obsidian/settings.md"] {
        std::fs::write(p.dir.join(file), "Local fixture").unwrap();
    }
    let mut cache = data::Cache::default();
    let expanded = HashSet::from(["a/".into(), "a/sub/".into()]);
    let visible = data::tree(&p, &expanded, &mut cache, 1);
    let names: Vec<_> = visible.iter().map(|row| (row.rel.as_str(), row.depth)).collect();
    assert_eq!(
        names,
        [
            ("a/", 0),
            ("a/empty/", 1),
            ("a/sub/", 1),
            ("a/sub/report.conflict.md", 2),
            ("a/readme.md", 1),
            ("b/", 0),
            ("root.md", 0)
        ]
    );
    let collapsed = data::tree(&p, &HashSet::new(), &mut cache, 1);
    assert_eq!(collapsed.len(), 3);
    assert_eq!(collapsed[0].count, 2);
    assert!(collapsed[0].conflict && collapsed[0].unsent);
}

#[test]
fn quick_open_matches_alias_and_pending_search_never_opens_a_stale_hit() {
    let (_tmp, mut app, _p) = library();
    assert_eq!(app.palette_items("ORION")[0].label, "second");
    press(&mut app, KeyCode::Enter);
    for c in "[[Ori".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    assert_eq!(app.open.as_ref().unwrap().links, ["second"]);
    press(&mut app, KeyCode::Enter);
    assert!(app.open.as_ref().unwrap().ed.text().contains("[[second]]"));
    ctrl(&mut app, 'g');
    app.modal = Some(Modal::Search {
        text: "".into(),
        cur: 0,
        note: "".into(),
        results: vec![super::app::Found {
            path: "second".into(),
            tag: "".into(),
            heading: "".into(),
            snippet: "".into(),
        }],
    });
    app.search_due = Some(Instant::now());
    press(&mut app, KeyCode::Enter);
    assert!(app.open.is_none());
    assert!(matches!(app.modal,Some(Modal::Search {ref results,..}) if results.is_empty()));
}

#[test]
fn activity_draft_is_reachable_with_an_empty_journal_and_scrolls_in_small_terminals() {
    let (_tmp, mut app, _p) = library();
    app.go(Section::Activity);
    app.activity.clear();
    press(&mut app, KeyCode::Char('r'));
    assert!(screen(&mut app, 74, 12).contains("Release draft"));
    press(&mut app, KeyCode::Esc);
    app.modal = Some(Modal::Message { title: "Review".into(), lines: (0..90).map(|n| format!("entry {n}")).collect() });
    press(&mut app, KeyCode::End);
    assert!(screen(&mut app, 64, 12).contains("entry 89"));
    press(&mut app, KeyCode::Home);
    assert!(screen(&mut app, 64, 12).contains("entry 0"));
}

#[test]
fn failed_reads_keep_edits_and_do_not_trigger_attachment_side_effects() {
    let (_tmp, mut app, p) = library();
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('X'));
    let disk = p.dir.join("first.md");
    std::fs::rename(&disk, p.dir.join("moved.md")).unwrap();
    std::fs::create_dir(&disk).unwrap();
    app.attach("first", &["not-a-real-file".into()]);
    assert!(app.unsaved() && app.modal.is_none());
    assert!(app.open.as_ref().unwrap().ed.text().starts_with('X'));
    assert!(disk.is_dir());
    assert!(app.status.as_ref().is_some_and(|(msg, bad, _)| *bad && msg.contains("Draft kept")));
}

#[test]
fn saved_snapshot_remains_the_editor_base_after_the_next_completed_write() {
    let (_tmp, mut app, p) = library();
    let path = p.dir.join("first.md");
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('X'));
    ctrl(&mut app, 's');
    let saved = std::fs::read_to_string(&path).unwrap();
    assert_eq!(app.open.as_ref().unwrap().base, saved);
    assert!(saved.starts_with("---\nid: "));
    assert!(saved.ends_with("XReview [[Orion#Plan|the plan]].\n"));

    crate::index::update_note(&p, "first.md", |n, _, _| {
        n.body = "The next writer's saved paragraph.".into();
        Ok(())
    })
    .unwrap();
    let later = std::fs::read_to_string(&path).unwrap();
    press(&mut app, KeyCode::Char('Y'));
    let mine = app.open.as_ref().unwrap().ed.text();
    ctrl(&mut app, 's');
    assert!(matches!(&app.modal, Some(Modal::Changed { theirs: Some(theirs) }) if theirs == &later));
    let open = app.open.as_ref().unwrap();
    assert!(open.ed.dirty);
    assert_eq!(open.ed.text(), mine);
    assert_eq!(open.base, saved);
    assert_eq!(std::fs::read_to_string(path).unwrap(), later);
}

#[test]
fn guarded_write_reports_its_own_bytes_and_does_not_run_a_stale_edit() {
    let (_tmp, _home, p) = fixture();
    let mut edit_ran = false;
    let (id, (), saved) = crate::index::update_note_checked(&p, "timeline.md", None, |n, exists, _| {
        assert!(!exists);
        n.props.set_text("title", "Timeline");
        n.body = "First revision".into();
        Ok(())
    })
    .unwrap();
    let path = p.dir.join("timeline.md");
    assert_eq!(saved, std::fs::read_to_string(&path).unwrap());
    assert_eq!(crate::note::Note::parse(&saved).id(), Some(id.as_str()));
    assert!(saved.ends_with("First revision\n"));
    let (_, (), later) = crate::index::update_note_checked(&p, "timeline.md", Some(&saved), |n, _, _| {
        n.body = "Second revision".into();
        Ok(())
    })
    .unwrap();
    let rejected = crate::index::update_note_checked(&p, "timeline.md", Some(&saved), |_, _, _| {
        edit_ran = true;
        Ok(())
    });
    assert!(rejected.is_err());
    assert!(!edit_ran);
    assert_ne!(later, saved);
    assert_eq!(std::fs::read_to_string(path).unwrap(), later);
}

#[test]
fn only_not_found_is_treated_as_a_new_note() {
    let (_tmp, _home, p) = fixture();
    let path = p.dir.join("not-a-note.md");
    std::fs::create_dir(&path).unwrap();
    let change = |_: &mut crate::note::Note, _, _: &crate::index::Index| -> anyhow::Result<()> {
        panic!("a read error must not reach the mutation")
    };
    assert!(crate::index::update_note(&p, "not-a-note.md", change).is_err());
    assert!(crate::index::update_note_checked(&p, "not-a-note.md", None, change).is_err());
    assert!(path.is_dir());
}

#[test]
fn keep_mine_only_overwrites_the_revision_checked_in_the_conflict() {
    let (_tmp, mut app, p) = library();
    let path = p.dir.join("first.md");
    let original = std::fs::read_to_string(&path).unwrap();
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('X'));
    let draft = app.open.as_ref().unwrap().ed.text();
    let second = "External revision one.\n";
    std::fs::write(&path, second).unwrap();
    ctrl(&mut app, 's');
    assert!(matches!(&app.modal, Some(Modal::Changed { theirs: Some(text) }) if text == second));

    let third = "---\ntitle: Confirmed title\n---\nExternal revision two.\n";
    std::fs::write(&path, third).unwrap();
    press(&mut app, KeyCode::Char('k'));
    assert!(matches!(&app.modal, Some(Modal::Changed { theirs: Some(text) }) if text == third));
    let open = app.open.as_ref().unwrap();
    assert!(open.ed.dirty);
    assert_eq!(open.ed.text(), draft);
    assert_eq!(open.base, original);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), third);

    // A fresh confirmation may replace exactly the reviewed revision.
    press(&mut app, KeyCode::Char('k'));
    assert!(app.modal.is_none());
    let saved = std::fs::read_to_string(&path).unwrap();
    let note = crate::note::Note::parse(&saved);
    assert_eq!(note.body, draft);
    assert_eq!(note.props.text("title"), Some("Confirmed title"));
    assert!(!app.unsaved());
    assert_eq!(app.open.as_ref().unwrap().base, saved);
}

#[test]
fn keep_mine_distinguishes_a_missing_note_from_a_new_empty_revision() {
    let (_tmp, mut app, p) = library();
    let path = p.dir.join("first.md");
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('X'));
    let draft = app.open.as_ref().unwrap().ed.text();
    std::fs::remove_file(&path).unwrap();
    ctrl(&mut app, 's');
    assert!(matches!(&app.modal, Some(Modal::Changed { theirs: None })));

    std::fs::write(&path, "").unwrap();
    press(&mut app, KeyCode::Char('k'));
    assert!(matches!(&app.modal, Some(Modal::Changed { theirs: Some(text) }) if text.is_empty()));
    assert!(app.unsaved());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "");

    std::fs::remove_file(&path).unwrap();
    press(&mut app, KeyCode::Char('k'));
    assert!(matches!(&app.modal, Some(Modal::Changed { theirs: None })));
    assert!(app.unsaved());
    assert!(!path.exists());

    press(&mut app, KeyCode::Char('k'));
    assert!(app.modal.is_none());
    assert_eq!(crate::note::Note::parse(&std::fs::read_to_string(&path).unwrap()).body, draft);
    assert!(!app.unsaved());
}
