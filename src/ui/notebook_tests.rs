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
        ..Default::default()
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
fn quick_open_has_scoped_targets_and_switches_project_from_the_keyboard() {
    use super::app::PAct;
    let (_tmp, mut app, project) = library();
    let other = app.home.create_project("orchard").unwrap();
    app.projects = data::projects(&app.home);
    let folder = crate::project::skills::folder(&project);
    std::fs::create_dir_all(project.dir.join(&folder)).unwrap();
    std::fs::write(project.dir.join(format!("{folder}/refund-window.md")), "# Refund window\n\nA synthetic procedure.")
        .unwrap();
    app.reload();
    let items = app.palette_items("refund-window");
    assert!(
        items.iter().any(|item| matches!(&item.act, PAct::Note(p) if p.ends_with("refund-window"))
            && item.hint.starts_with("skill ·"))
    );
    assert!(app.palette_items("open user").iter().any(|item| item.act == PAct::Cmd("personal")));
    assert!(app.palette_items("context use").iter().any(|item| item.act == PAct::Cmd("context")));
    assert!(app.palette_items("zzqxvzzqxv").iter().all(|item| matches!(item.act, PAct::Search(_))));
    ctrl(&mut app, 'k');
    for ch in "orchard".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    assert!(screen(&mut app, 74, 15).contains("Open project orchard"));
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.project_name().as_deref(), Some(other.name.as_str()));
    assert_eq!(app.section, Section::Home);
}

#[test]
fn quick_open_keeps_history_stable_while_typing_and_refreshes_on_reopen() {
    use super::app::PAct;
    let (_tmp, mut app, _p) = library();
    let history = app.home.root.join("palette.txt");
    std::fs::write(&history, "cmd:new-note\n").unwrap();
    ctrl(&mut app, 'k');
    assert!(matches!(app.modal, Some(Modal::Palette { ref items, .. }) if items[0].act == PAct::Cmd("new-note")));
    std::fs::write(&history, "cmd:new-folder\n").unwrap();
    for ch in "new".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    assert!(matches!(app.modal, Some(Modal::Palette { ref items, .. }) if items[0].act == PAct::Cmd("new-note")));
    press(&mut app, KeyCode::Esc);
    ctrl(&mut app, 'k');
    assert!(matches!(app.modal, Some(Modal::Palette { ref items, .. }) if items[0].act == PAct::Cmd("new-folder")));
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

#[test]
fn responsive_header_and_private_user_navigation_keep_context_separate() {
    use crate::project::personal::Personal;
    let (_tmp, mut app, _) = library();
    Personal::change(&app.home, |p| p.rename("Fixture Desk")).unwrap();
    for width in [132, 74] {
        app.go(Section::Home);
        let home = screen(&mut app, width, 26);
        assert!(home.contains("Home · Atlas") && home.contains("Ctrl+K Open"), "{home}");
        assert!(home.contains("Memory") && !home.contains("Fixture Desk"), "{home}");
        assert!(app.user.rows.is_empty());
        press(&mut app, KeyCode::Char('4'));
        assert_eq!(app.section, Section::User);
        let user = screen(&mut app, width, 26);
        assert!(user.contains("Fixture Desk") && user.contains("/ Find") && user.contains("n Add"), "{user}");
        press(&mut app, KeyCode::Char('/'));
        assert!(matches!(app.modal, Some(Modal::Input { ask: super::app::Ask::UserQuery, .. })));
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('1'));
        assert!(!app.user.active && app.user.rows.is_empty());
        assert!(!screen(&mut app, width, 26).contains("Fixture Desk"));
    }
}

#[test]
fn home_keeps_the_same_navigation_and_feed_order_in_full_screen() {
    use super::app::HomeRow;
    use ratatui::style::{Color, Modifier};
    let (_tmp, mut app, _) = library();
    app.go(Section::Home);
    app.home_list = vec![
        HomeRow::Goal("Prepare the atlas".into()),
        HomeRow::Blank,
        HomeRow::Stats(1, 1),
        HomeRow::Title("Next actions".into()),
        HomeRow::Step(1, "Verify the route".into(), String::new()),
        HomeRow::Blank,
        HomeRow::Title("Waiting for input".into()),
        HomeRow::Question(1, "Confirm the date".into()),
        HomeRow::Blank,
        HomeRow::Title("Learned lately".into()),
        HomeRow::Record("decisions/map.md".into(), "Use the local map".into(), "d1".into(), 1),
        HomeRow::Blank,
        HomeRow::Title("Highlights".into()),
    ];
    app.home_list
        .extend((1..=14).map(|i| HomeRow::Record(String::new(), format!("Project event {i:02}"), format!("n{i}"), 1)));
    app.set_cur(4);
    let narrow = screen(&mut app, 76, 23);
    let full = screen(&mut app, 148, 36);
    for output in [&narrow, &full] {
        let tabs = output.lines().next().unwrap();
        for tab in ["Home", "Notes", "Plan", "Memory", "Settings"] {
            assert!(tabs.contains(tab), "{tabs}");
        }
        assert!(output.contains("Home · Atlas") && output.contains("Ctrl+K Open"), "{output}");
        let y: Vec<_> = ["Next actions", "Waiting for input", "Learned lately", "Highlights"]
            .iter()
            .map(|word| output.lines().position(|line| line.contains(word)).unwrap())
            .collect();
        assert_eq!(y, [7, 10, 13, 16]);
    }
    assert!(!narrow.contains("Project event 14") && full.contains("Project event 14"));
    let mut term = Terminal::new(TestBackend::new(148, 36)).unwrap();
    frame(&mut term, &mut app);
    let tab = term.backend().buffer().cell((2, 0)).unwrap();
    assert_eq!(tab.symbol(), "H");
    assert_eq!(tab.bg, Color::Reset);
    assert!(tab.modifier.contains(Modifier::UNDERLINED));
}

#[test]
fn parked_note_title_uses_its_project_after_switching_contexts() {
    let (_tmp, mut app, atlas) = library();
    let other = app.home.create_project("orchard").unwrap();
    app.projects = data::projects(&app.home);
    app.open_note("first.md", true);
    app.park();
    ctrl(&mut app, 'k');
    for ch in "orchard".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.project_name().as_deref(), Some(other.name.as_str()));
    assert!(screen(&mut app, 76, 23).contains("Home · orchard"));
    app.activate(0);
    assert_eq!(app.open.as_ref().unwrap().project, atlas.name);
    for width in [76, 148] {
        let visible = screen(&mut app, width, 26);
        assert!(visible.contains("Notes · Atlas") && !visible.contains("Notes · orchard"), "{visible}");
    }
    app.park();
    assert!(screen(&mut app, 148, 26).contains("Home · orchard"));
}

#[test]
fn palette_hints_match_the_tab_numbers() {
    use super::app::{PAct, index};
    let (_tmp, mut app, _) = library();
    assert!(app.palette_items("go to memory").iter().any(|i| i.act == PAct::Section(Section::User) && i.hint == "4"));
    app.palette_recent = vec![format!("section:{}", index(Section::User))];
    assert_eq!(app.palette_items("")[0].hint, "used last · 4");
    press(&mut app, KeyCode::Char('4'));
    assert_eq!(app.section, Section::User);
    // a tab's number again: the next page in it
    for section in [Section::Home, Section::Projects, Section::Agents, Section::Activity, Section::Home] {
        press(&mut app, KeyCode::Char('1'));
        assert_eq!(app.section, section);
    }
}

#[test]
fn home_latest_decision_uses_current_records_and_recorded_order() {
    use crate::state::{State, journal::Did};
    let (_tmp, mut app, project) = library();
    let now = crate::output::now();
    let day = now.div_euclid(86_400) * 86_400 - 86_400;
    let recorded_day = crate::output::date(day);
    let earlier_day = crate::output::date(day - 86_400);
    let write = |name: &str, id: &str, title: &str, date: &str, flags: &str| {
        std::fs::write(
            project.dir.join(name),
            format!("---\nid: {id}\ntype: decision\ntitle: {title}\n{date}{flags}---\n\n## Decision\n{title}\n"),
        )
        .unwrap();
    };
    write("a-current.md", "d3", "Use documented tide times", &format!("date: {recorded_day}\n"), "status: active\n");
    write("z-prior.md", "d2", "Keep the schedule local", &format!("date: {recorded_day}\n"), "status: active\n");
    write("draft.md", "d4", "Unconfirmed route", &format!("date: {recorded_day}\n"), "status: draft\n");
    write(
        "replaced.md",
        "d5",
        "Old maps only",
        &format!("date: {recorded_day}\n"),
        "status: active\nsuperseded_by: d3\n",
    );
    write("unknown-date.md", "d6", "No dated record", "", "status: active\n");
    write("edited-last.md", "d1", "Use preliminary tide times", &format!("date: {earlier_day}\n"), "status: active\n");
    // A filesystem edit or sync can occur after the other notes were saved.
    let future = std::time::UNIX_EPOCH + std::time::Duration::from_secs(now as u64 + 86_400);
    std::fs::File::options()
        .write(true)
        .open(project.dir.join("edited-last.md"))
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(future))
        .unwrap();

    let journal = State::open(&project).unwrap();
    let db = rusqlite::Connection::open(project.state_path()).unwrap();
    for (i, id) in ["d2", "d3", "d4", "d5", "d1"].into_iter().enumerate() {
        let seq = journal
            .record_numbered(Did::Write { kind: "decision".into(), id: id.into(), what: "created".into() })
            .unwrap();
        db.execute("UPDATE events SET at=?1 WHERE rowid=?2", (day + i as i64, seq)).unwrap();
    }
    // A same-day edit of an older decision is not a new decision.
    let edit = journal
        .record_numbered(Did::Write {
            kind: "decision".into(),
            id: "d2".into(),
            what: "updated: the same decision as before".into(),
        })
        .unwrap();
    db.execute("UPDATE events SET at=?1 WHERE rowid=?2", (day + 100, edit)).unwrap();
    app.reload();
    app.go(Section::Home);
    assert_eq!(app.catalog.latest_decision.as_ref().unwrap().2, "d3");
    assert!(screen(&mut app, 76, 23).contains("Use documented tide times"));

    // An edit on a later day cannot date an undated decision; its actual
    // creation event remains the fallback. An edit-only record is undated.
    write("z-prior.md", "d2", "Keep the schedule local", "", "status: active\n");
    for id in ["d2", "d6"] {
        journal
            .record(Did::Write {
                kind: "decision".into(),
                id: id.into(),
                what: "updated: the same decision as before".into(),
            })
            .unwrap();
    }
    app.reload();
    assert_eq!(app.catalog.latest_decision.as_ref().unwrap().2, "d3");

    write("a-current.md", "d3", "Use documented tide times", &format!("date: {recorded_day}\n"), "status: stale\n");
    app.reload();
    assert_eq!(app.catalog.latest_decision.as_ref().unwrap().2, "d2");

    let imported = format!("date: {}\n", crate::output::date(day + 86_400));
    write("import-a.md", "d12", "Use printed calendars", &imported, "status: active\n");
    write("import-z.md", "d11", "Use a listed time", &imported, "status: active\n");
    app.reload();
    assert_eq!(app.catalog.latest_decision.as_ref().unwrap().2, "d12");
    std::fs::rename(project.dir.join("import-a.md"), project.dir.join("relabelled.md")).unwrap();
    app.reload();
    assert_eq!(app.catalog.latest_decision.as_ref().unwrap().2, "d12");
}

#[test]
fn file_actions_keep_the_reference_and_preview_metadata_changes_before_saving() {
    let (_library, mut app, project) = library();
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("specimen.txt");
    std::fs::write(&input, "first line\nsecond line\n").unwrap();
    crate::project::attach::keep(&project, "field", &input).unwrap();
    app.reload();
    app.go(Section::Files);
    let reference = app.files[0].reference.clone().expect("the file has a reference");
    for (w, h) in [(110, 32), (44, 12)] {
        assert!(screen(&mut app, w, h).contains("specimen"), "file must be selectable on both terminal sizes");
        press(&mut app, KeyCode::Char('i'));
        assert!(matches!(&app.modal,Some(Modal::Message{lines,..}) if lines.iter().any(|s| s.contains(&reference))));
        press(&mut app, KeyCode::Esc);
    }
    press(&mut app, KeyCode::Char('e'));
    let Some(Modal::Input { text, .. }) = &mut app.modal else { panic!("expected the file title prompt") };
    *text = "Reviewed field report".into();
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
    press(&mut app, KeyCode::Esc);
    assert_ne!(crate::project::assets::resolve(&project, &reference).unwrap().title, "Reviewed field report");
    press(&mut app, KeyCode::Char('t'));
    let Some(Modal::Input { text, .. }) = &mut app.modal else { panic!("expected tags") };
    *text = "report, draft".into();
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('y'));
    let current = crate::project::assets::resolve(&project, &reference).unwrap();
    assert_eq!(current.tags, ["report", "draft"]);
    assert_eq!(std::fs::read(project.dir.join(&current.rel)).unwrap(), b"first line\nsecond line\n");
    press(&mut app, KeyCode::Char('r'));
    let Some(Modal::Input { text, .. }) = &mut app.modal else { panic!("expected destination") };
    *text = "field-renamed.txt".into();
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('y'));
    let moved = crate::project::assets::resolve(&project, &reference).unwrap();
    assert_eq!(moved.rel, "field-renamed.txt");
    assert!(!project.dir.join("specimen.txt").exists());
    assert_eq!(std::fs::read(project.dir.join(&moved.rel)).unwrap(), std::fs::read(input).unwrap());
    assert_eq!(app.files[app.cur()].reference.as_ref(), Some(&reference));
}

#[test]
fn file_edit_detects_competing_annotation_and_delayed_preview_stays_in_its_project() {
    let (_library, mut app, project) = library();
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("draft.txt");
    std::fs::write(&input, "sample").unwrap();
    crate::project::attach::keep(&project, "field", &input).unwrap();
    app.reload();
    app.go(Section::Files);
    let reference = app.files[0].reference.clone().unwrap();
    press(&mut app, KeyCode::Char('d'));
    let Some(Modal::Input { text, .. }) = &mut app.modal else { panic!("expected description") };
    *text = "Earlier review".into();
    press(&mut app, KeyCode::Enter);
    crate::project::assets::annotate(&project, &reference, None, Some("Latest review"), None).unwrap();
    press(&mut app, KeyCode::Char('y'));
    assert_eq!(crate::project::assets::resolve(&project, &reference).unwrap().description, "Latest review");
    assert!(app.status.as_ref().is_some_and(|(msg, bad, _)| *bad && msg.contains("changed")));
    app.finish_file_preview("Another project", &reference, data::Ran { ok: true, out: "foreign line".into() });
    assert!(app.modal.is_none());
    app.finish_file_preview(&project.name, &reference, data::Ran { ok: true, out: "explicit line".into() });
    assert!(
        matches!(&app.modal,Some(Modal::Message{title,lines}) if title=="Local file preview" && lines.iter().any(|s|s=="explicit line"))
    );
    press(&mut app, KeyCode::Esc);
    app.go(Section::User);
    app.finish_file_preview(&project.name, &reference, data::Ran { ok: true, out: "old line".into() });
    assert!(app.modal.is_none());
}

#[test]
fn unmanaged_file_cards_show_only_metadata_without_launching_a_program() {
    let (_tmp, mut app, _project) = library();
    app.go(Section::Files);
    app.files = vec![data::FileRow { rel: "old.pdf".into(), note: "field".into(), ..Default::default() }];
    press(&mut app, KeyCode::Enter);
    assert!(
        matches!(&app.modal,Some(Modal::Message{title,lines}) if title=="File details" && lines.iter().any(|s|s.contains("No file was opened")))
    );
    assert!(app.jobs.is_empty());
}

#[test]
fn files_line_edit_preserves_bytes_and_requires_confirmation() {
    let (_home, mut app, project) = library();
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("specimen.py");
    let original = b"alpha\r\n\tbeta  \r\nlast";
    std::fs::write(&input, original).unwrap();
    let reference =
        crate::project::assets::import_many(&project, "field", std::slice::from_ref(&input), true).unwrap().remove(0);
    let before = crate::project::assets::resolve(&project, &reference).unwrap();
    app.reload();
    app.go(Section::Files);
    assert_eq!(app.files[0].rel, "specimen.py");
    assert!(!screen(&mut app, 110, 32).contains(".pg-files"));
    let request = |app: &mut App, replacement: &str| {
        press(app, KeyCode::Char('u'));
        let Some(Modal::Input { text, .. }) = &mut app.modal else { panic!("line selection missing") };
        *text = "2".into();
        press(app, KeyCode::Enter);
        let Some(Modal::Input { text, .. }) = &mut app.modal else { panic!("editable text missing") };
        assert_eq!(text, "\tbeta  ");
        *text = replacement.into();
        press(app, KeyCode::Enter);
        assert!(matches!(&app.modal,Some(Modal::Confirm{lines,..}) if lines.iter().any(|s|s.contains("#line=2"))));
    };
    request(&mut app, "  revised  ");
    press(&mut app, KeyCode::Esc);
    assert_eq!(crate::project::assets::resolve(&project, &reference).unwrap().revision, before.revision);
    request(&mut app, "  revised  ");
    press(&mut app, KeyCode::Char('y'));
    let after = crate::project::assets::resolve(&project, &reference).unwrap();
    assert_ne!(after.revision, before.revision);
    assert_eq!(std::fs::read(project.dir.join(after.rel)).unwrap(), b"alpha\r\n  revised  \r\nlast");
    let prior = crate::project::assets::resolve(&project, &format!("{reference}@{}", before.revision)).unwrap();
    assert_eq!(std::fs::read(project.dir.join(prior.rel)).unwrap(), original);
    assert_eq!(std::fs::read(input).unwrap(), original);
    assert_eq!(app.files[app.cur()].rel, "specimen.py");
}

#[test]
fn files_line_edit_rejects_concurrent_changes_and_non_text() {
    let (_home, mut app, project) = library();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("markers.txt");
    std::fs::write(&path, "first\n").unwrap();
    let reference = crate::project::assets::import_many(&project, "field", &[path], true).unwrap().remove(0);
    app.reload();
    app.go(Section::Files);
    press(&mut app, KeyCode::Char('u'));
    press(&mut app, KeyCode::Char('1'));
    press(&mut app, KeyCode::Enter);
    let Some(Modal::Input { text, .. }) = &mut app.modal else { panic!("expected a line") };
    *text = String::new();
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
    let asset = crate::project::assets::resolve(&project, &reference).unwrap();
    crate::project::assets::revise_text(&project, &format!("{reference}@{}", asset.revision), "a newer revision\n")
        .unwrap();
    press(&mut app, KeyCode::Char('y'));
    assert!(app.status.as_ref().is_some_and(|(msg, bad, _)| *bad && msg.contains("changed")));
    let latest = crate::project::assets::resolve(&project, &reference).unwrap();
    assert_eq!(std::fs::read(project.dir.join(latest.rel)).unwrap(), b"a newer revision\n");
    let path = tmp.path().join("cover.png");
    std::fs::write(&path, [0x89, b'P', b'N', b'G', 0]).unwrap();
    let picture = crate::project::assets::import_many(&project, "field", &[path], true).unwrap().remove(0);
    app.reload();
    app.set_cur(app.files.iter().position(|f| f.reference.as_ref() == Some(&picture)).unwrap());
    press(&mut app, KeyCode::Char('u'));
    assert!(app.modal.is_none() && app.jobs.is_empty());
    assert!(app.status.as_ref().is_some_and(|(msg, _, _)| msg.contains("not editable text")));
}

#[test]
fn files_batch_preview_cancel_and_changed_input_never_partially_import() {
    let (_home, mut app, project) = library();
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("first.txt");
    let b = tmp.path().join("second.txt");
    std::fs::write(&a, "one").unwrap();
    std::fs::write(&b, "two").unwrap();
    let paths = vec![a.display().to_string(), b.display().to_string()];
    app.go(Section::Files);
    app.attach("field", &paths);
    app.finish_jobs();
    assert!(
        matches!(&app.modal,Some(Modal::Confirm{lines,..}) if lines.iter().any(|l|l.contains("first.txt")) && lines.iter().any(|l|l.contains("second.txt")))
    );
    assert!(crate::project::assets::list(&project).unwrap().is_empty());
    press(&mut app, KeyCode::Esc);
    assert!(crate::project::assets::list(&project).unwrap().is_empty());
    app.attach("field", &paths);
    app.finish_jobs();
    std::fs::write(&b, "changed after preview").unwrap();
    press(&mut app, KeyCode::Char('y'));
    app.finish_jobs();
    assert!(app.status.as_ref().is_some_and(|(_, bad, _)| *bad));
    assert!(crate::project::assets::list(&project).unwrap().is_empty());
    app.attach("field", &paths);
    app.finish_jobs();
    press(&mut app, KeyCode::End);
    assert!(screen(&mut app, 60, 12).contains("second.txt"));
    press(&mut app, KeyCode::Char('y'));
    app.finish_jobs();
    assert_eq!(app.files.len(), 2);
    assert!(!app.files.iter().any(|f| f.rel.contains(".pg-files")));
}

#[test]
fn files_find_searches_project_metadata_without_opening_payloads() {
    let (_tmp, mut app, project) = library();
    app.go(Section::Files);
    app.files = vec![
        data::FileRow {
            reference: Some("file:n1:a".into()),
            rel: "alpha.bin".into(),
            note: "proposal".into(),
            ..Default::default()
        },
        data::FileRow {
            reference: Some("file:n2:b".into()),
            rel: "beta.bin".into(),
            title: "Meeting".into(),
            tags: vec!["route".into()],
            note: "planning".into(),
            ..Default::default()
        },
    ];
    press(&mut app, KeyCode::Char('f'));
    let Some(Modal::Input { text, .. }) = &mut app.modal else { panic!("missing file search") };
    *text = "route meeting".into();
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.cur(), 1);
    assert!(app.jobs.is_empty() && app.modal.is_none());
    app.find_file(&project.name, ".bin");
    assert!(matches!(&app.modal,Some(Modal::Choose{options,..}) if options.len()==2));
    press(&mut app, KeyCode::Esc);
    app.select_found_file("different project", "file:n1:a");
    assert_eq!(app.cur(), 1);
}

#[test]
fn altgr_types_its_character_and_ctrl_still_commands() {
    let (_tmp, mut app, _project) = library();
    press(&mut app, KeyCode::Enter);
    app.open.as_mut().unwrap().ed = Editor::new("");
    // Windows: AltGr is Ctrl+Alt
    for c in ['[', '@', '€'] {
        app.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL | KeyModifiers::ALT));
    }
    assert_eq!(app.open.as_ref().unwrap().ed.text(), "[@€");
    ctrl(&mut app, 'z');
    assert_ne!(app.open.as_ref().unwrap().ed.text(), "[@€");
}

#[test]
fn a_merge_git_refuses_keeps_the_draft() {
    let (_tmp, mut app, project) = library();
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('Z'));
    let (rel, draft) = app.open.as_ref().map(|o| (o.rel.clone(), o.ed.text())).unwrap();
    // git merges no text with a NUL in it
    std::fs::write(project.dir.join(&rel), "changed\0outside\n").unwrap();
    ctrl(&mut app, 's');
    assert!(matches!(app.modal, Some(Modal::Changed { .. })));
    press(&mut app, KeyCode::Char('m'));
    assert_eq!(app.open.as_ref().unwrap().ed.text(), draft);
    assert!(app.status.as_ref().is_some_and(|(said, bad, _)| *bad && said.starts_with("could not merge")));
}

/// Types a line into the box that is open, and gives it.
fn give(app: &mut App, text: &str) {
    for c in text.chars() {
        press(app, KeyCode::Char(c));
    }
    press(app, KeyCode::Enter);
}

#[test]
fn a_new_project_is_a_project_also_while_another_is_shown() {
    use super::app::Ask;
    let (_tmp, mut app, atlas) = library();
    app.ask(Ask::NewProject, "New project", "");
    give(&mut app, "Web Shop");
    assert_eq!(app.project_name().as_deref(), Some("Web Shop"));
    assert!(!atlas.dir.join("Web Shop").exists());
    app.ask(Ask::NewProject, "New project", "");
    give(&mut app, "../out");
    assert_eq!(app.project_name().as_deref(), Some("Web Shop"));
    assert!(!app.home.root.join("out").exists());
}

#[test]
fn new_notes_and_folders_stay_inside_the_project() {
    use super::app::Ask;
    let (_tmp, mut app, atlas) = library();
    for (ask, name) in [(Ask::NewNote, "../../escaped"), (Ask::NewNote, ".archive/hidden"), (Ask::NewFolder, "../side")]
    {
        app.ask(ask, "New", "");
        give(&mut app, name);
    }
    assert!(!app.home.root.join("escaped.md").exists() && !atlas.dir.join(".archive/hidden.md").exists());
    assert!(!app.home.projects_dir().join("side").exists());
    app.ask(Ask::NewFolder, "New", "");
    give(&mut app, "Design Ideas");
    assert!(atlas.dir.join("Design Ideas").is_dir());
    app.ask(Ask::NewNote, "New", "");
    give(&mut app, "Design Ideas/first");
    assert!(atlas.dir.join("Design Ideas/first.md").is_file());
}

#[test]
fn without_a_project_a_new_note_says_what_is_missing() {
    use super::app::Ask;
    let (_tmp, home, _project) = fixture();
    let mut app = App::new(home, None);
    app.ask(Ask::NewNote, "New note", "");
    assert!(app.modal.is_none() && screen(&mut app, 100, 20).contains("choose a project first"));
}

#[test]
fn a_draft_outlives_the_removal_of_its_note() {
    let (_tmp, mut app, atlas) = library();
    app.open_note("first.md", false);
    press(&mut app, KeyCode::Char('Z'));
    let draft = app.open.as_ref().unwrap().ed.text();
    std::fs::remove_file(atlas.dir.join("first.md")).unwrap();
    for key in ['r', 'm'] {
        ctrl(&mut app, 's');
        assert!(app.modal.is_some(), "said that it changed outside");
        press(&mut app, KeyCode::Char(key));
        assert_eq!(app.open.as_ref().unwrap().ed.text(), draft, "{key}");
    }
    ctrl(&mut app, 's');
    press(&mut app, KeyCode::Char('k'));
    assert!(std::fs::read_to_string(atlas.dir.join("first.md")).unwrap().contains('Z'));
}

#[test]
fn a_pasted_line_ends_at_a_bare_carriage_return_and_the_key_list_scrolls() {
    use super::app::{Ask, Modal};
    let (_tmp, mut app, _atlas) = library();
    app.ask(Ask::AddStep, "New step", "");
    app.paste("first line\rsecond line");
    assert!(matches!(&app.modal, Some(Modal::Input { text, .. }) if text == "first line"));
    app.modal = Some(Modal::Help);
    let top = screen(&mut app, 90, 16);
    assert!(top.contains("commands and notes: type"));
    for _ in 0..4 {
        press(&mut app, KeyCode::Down);
        screen(&mut app, 90, 16);
    }
    let below = screen(&mut app, 90, 16);
    assert!(!below.contains("commands and notes: type") && below.contains("Keys"), "{below}");
    press(&mut app, KeyCode::Char('x'));
    assert!(app.modal.is_none());
}

#[test]
fn the_advisor_is_chosen_in_a_window() {
    let (_tmp, home, project) = fixture();
    let config = home.root.join("config.toml");
    let env = project.dir.join("Atlas.env");
    let mut app = App::new(home, Some(project));
    app.go(Section::Setup);
    let mut term = Terminal::new(TestBackend::new(120, 34)).unwrap();
    let mut shown = |app: &mut App| {
        frame(&mut term, app);
        term.backend().to_string()
    };
    let open = |app: &mut App| {
        app.modal = None;
        app.setup = vec![super::data::SetupRow::Advisor("off".into())];
        app.setup_key('\n', 0);
    };
    open(&mut app);
    let screen = shown(&mut app);
    for text in ["Google Gemini  · no key yet", "OpenRouter  · no key yet", "Jev", "OpenAI", "decides alone  (now)"] {
        assert!(screen.contains(text), "{text}\n{screen}");
    }
    std::fs::write(&env, "OPENROUTER_API_KEY=key-of-the-test\n").unwrap();
    std::fs::write(&config, "[memory]\nadvisor = \"openrouter\"\nadvisor_model = \"shop/judge-7\"\n").unwrap();
    open(&mut app);
    assert!(shown(&mut app).contains("OpenRouter  (now: shop/judge-7)"));
    // more models than fit: the one in use is in view, typing narrows them
    let provider = crate::advisor::PROVIDERS.iter().find(|p| p.id == "openrouter").unwrap();
    let model = |i: usize| crate::advisor::Model { name: format!("shop/judge-{i}"), price: Some(0.042) };
    let offered = || Ok((0..60).map(model).collect());
    app.modal = None;
    app.models_came(provider, offered());
    let screen = shown(&mut app);
    assert!(screen.contains("60 decision models") && screen.contains("$0.042 per million"), "{screen}");
    assert!(screen.contains("now  $0.042"), "{screen}");
    for c in "SHOP 59".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    let screen = shown(&mut app);
    assert!(screen.contains("shop/judge-59") && !screen.contains("shop/judge-7 "), "{screen}");
    press(&mut app, KeyCode::Esc);
    app.models_came(provider, Err("the advisor refused: no such key".into()));
    assert!(shown(&mut app).contains("no such key"));
    // left meanwhile: no window over another section
    app.modal = None;
    app.go(Section::Home);
    app.models_came(provider, offered());
    assert!(app.modal.is_none());
}
