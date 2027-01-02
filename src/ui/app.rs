//! The interface's state and what keys and clicks do. Drawing is in
//! ui/draw.rs; what is shown comes from ui/data.rs; the Home, Agents,
//! Sync and Setup sections, the palette, the search and the work done in
//! the background are in ui/panels.rs.

use super::data::{self, ActRow, AgentRow, FileRow, ProjectRow, SetupRow, TreeRow};
use super::editor::{Editor, Pos};
use super::theme::mark;
use crate::project::{Home, Project};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Home,
    Projects,
    Notes,
    Plan,
    Files,
    Agents,
    Activity,
    Sync,
    Setup,
    User,
}

/// How many sections there are.
pub const N: usize = 10;

/// The five tabs across the top, each with the sections it holds. A tab
/// opens at its first section; its number again goes to the next one.
pub const TABS: [(&str, &[Section]); 5] = [
    ("Home", &[Section::Home, Section::Projects, Section::Agents, Section::Activity]),
    ("Notes", &[Section::Notes, Section::Files]),
    ("Plan", &[Section::Plan]),
    ("Memory", &[Section::User]),
    ("Settings", &[Section::Setup, Section::Sync]),
];

/// The tab a section is in.
pub fn tab_of(s: Section) -> usize {
    TABS.iter().position(|(_, sections)| sections.contains(&s)).unwrap_or(0)
}

pub const SECTIONS: [(Section, &str, &str); N] = [
    (Section::Home, mark::HOME, "Home"),
    (Section::Projects, mark::PROJECTS, "Projects"),
    (Section::Notes, mark::NOTES, "Notes"),
    (Section::Plan, mark::PLAN, "Plan"),
    (Section::Files, mark::FILES, "Files"),
    (Section::Agents, mark::AGENTS, "Agents"),
    (Section::Activity, mark::ACTIVITY, "Activity"),
    (Section::Sync, mark::SYNC, "Sync"),
    (Section::Setup, mark::SETUP, "Agents and apps"),
    (Section::User, "○", "Memory"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    Main,
}

/// What a typed answer is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Goal,
    NewNote,
    UserQuery,
    UserNewTitle,
    UserNewBody(String),
    /// A User note rewritten.
    UserEdit(u64),
    UserDisplayName,
    NewFolder,
    Move(String),
    NewProject,
    AddStep,
    EditStep(usize),
    Answer(usize),
    Question,
    Attach,
    AttachTo(String),
    FileValue(super::file_actions::Edit),
    FileFind(String),
    /// A note to every conversation here (pg write --tell).
    Tell,
    /// The name of a new private repository; moving the memory there or not.
    NewRepo {
        moving: bool,
    },
    /// The address of a place: a git repository's, a folder's path, a
    /// WebDAV address.
    Place {
        kind: String,
        moving: bool,
    },
    /// WebDAV: the user name, then the password (shown as dots).
    DavUser,
    DavPassword,
    /// A new folder in the folder picker.
    PickerFolder,
    /// Where a backup goes; where the daily ones go; a backup's zip.
    BackupFolder,
    DailyFolder,
    RestorePath,
}

/// What a yes is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Confirm {
    Archive(String),
    DropStep(usize),
    CloseUnsaved,
    QuitUnsaved,
    FilesOn,
    FileChange(super::file_actions::Edit, String),
    FileBatch(Batch, String),
    Undo(i64),
    /// A note (or folder) dragged onto a folder.
    MoveInto(String, String),
    Disconnect,
}

/// What a choice in a window does.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// A User note taken out, after it was asked.
    UserRemove(u64),
    Nothing,
    SelectFile(String, String),
    /// A pg command in the background; for the project shown or not; what
    /// is done with what it said.
    Pg {
        args: Vec<String>,
        project: bool,
        then: Then,
    },
    /// Sign in to GitHub (the terminal is GitHub's meanwhile), then list
    /// the repositories (to move the memory to one, or to connect).
    SignIn {
        moving: bool,
    },
    /// The repositories to choose from (to connect, or to move to).
    Repos {
        moving: bool,
    },
    /// Text put in the note as it is (a dropped path, pasted after all).
    Insert(String),
    /// Files kept with a note (dropped on the window).
    Attach {
        note: String,
        paths: Vec<String>,
    },
    /// Connecting or moving to a kind of place: github, git, a cloud's id,
    /// folder, webdav.
    Place {
        kind: String,
        moving: bool,
    },
    /// The .env files go to the new place, or not; then the old place
    /// emptied, or not (a transfer).
    PlaceEnv(bool),
    PlaceOld(bool),
    /// A backup now with the .env files or without; the daily ones too.
    BackupEnv(bool),
    DailyEnv(bool),
    /// A backup chosen to restore; then joined with the memory, or put in
    /// its place.
    RestoreFrom(String),
    RestoreMode(String, bool),
    /// A note both computers changed: merged in the editor, this one kept,
    /// or the other one taken. The note and its copy (name.conflict.md).
    ResolveMerge(String, String),
    ResolveKeep(String),
    ResolveTake(String, String),
    /// Something said in a window of its own: its title and lines.
    Tell(String, Vec<String>),
    /// The folder picker again (another folder chosen); a folder made in
    /// it and chosen.
    Picker(Box<super::folders::Picker>),
    PickerMake(Box<super::folders::Picker>, String),
    /// A GitHub repository chosen (a public one, after all): its folders.
    PickRepo(crate::sync::github::Repo),
    /// A shared git repository: the memory on its own branch, or not.
    Branch(bool),
    /// A memory found at the place chosen: join, update, replace, take.
    Found(String),
    /// An older copy of the memory at the place chosen taken out.
    RemoveThere,
    /// Checked and summed up: connect or move now (the old place emptied
    /// or not); back up now (with the keys or not); restore now.
    PlaceRun(bool),
    BackupGo(bool),
    RestoreGo(String, bool),
    /// A project sent from this computer, or kept here only.
    ToggleProject(String, bool),
    /// The decision models of a provider, by its id, to choose from.
    Models(&'static str),
}

/// What is done with a background pg command's answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    /// Its first line in the status bar.
    Status,
    /// All of it in a window with this title.
    Message(String),
    /// Never deliver a preview into a different project or row.
    FilePreview(String, String),
    /// Its first line, then the agents' setup read again.
    Setup,
    /// All of it in a window; the Sync section back to its settings.
    Synced,
}

/// An entry of the palette (Ctrl+K).
#[derive(Clone, Debug, PartialEq)]
pub struct PItem {
    pub label: String,
    pub hint: String,
    pub act: PAct,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PAct {
    Section(Section),
    /// A project selected explicitly in the palette.
    Project(String),
    /// A note, by its path without .md.
    Note(String),
    Cmd(&'static str),
    /// Search the memory for the text.
    Search(String),
}

/// A note found by the search.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// Its path, without .md.
    pub path: String,
    pub tag: String,
    pub heading: String,
    pub snippet: String,
}

#[derive(Clone, Debug)]
pub enum Modal {
    Input {
        ask: Ask,
        title: String,
        text: String,
    },
    Confirm {
        what: Confirm,
        title: String,
        lines: Vec<String>,
    },
    /// Several ways to go on; the first is the usual one.
    Choose {
        title: String,
        lines: Vec<String>,
        options: Vec<(String, Act)>,
        cur: usize,
    },
    /// The note changed outside the editor. Keep the exact conflicting
    /// snapshot, distinguishing a removed note from an empty one.
    Changed {
        theirs: Option<String>,
    },
    /// Where the memory goes: folders gone through, one chosen.
    Folders(Box<super::folders::Picker>),
    /// Lines to read, closed by any key.
    Message {
        title: String,
        lines: Vec<String>,
    },
    /// Everything there is to do and go to, by typing a part of its name.
    Palette {
        text: String,
        items: Vec<PItem>,
        cur: usize,
    },
    /// One of many, found by typing a part of its name.
    Pick {
        title: String,
        text: String,
        /// Its name, what is said of it, what it does.
        all: Vec<(String, String, Act)>,
        cur: usize,
    },
    /// The subjects with several decisions in force, one after the other:
    /// each decision is kept or archived by itself.
    Settle {
        groups: Vec<Vec<super::data::InForce>>,
        at: usize,
        cur: usize,
    },
    /// The memory searched as the words are typed.
    Search {
        text: String,
        results: Vec<Found>,
        cur: usize,
        /// "3 notes", "nothing on it", "searching…"
        note: String,
    },
    Help,
}

/// What the save may replace: the editor's base, or the particular
/// revision the user agreed to replace in the conflict dialog.
enum SaveBase<'a> {
    Opened,
    Reviewed(Option<&'a str>),
}

/// A note open in the editor.
pub struct Open {
    pub project: String,
    pub rel: String,
    pub ed: Editor,
    /// The note's text when it was opened (or saved): what an outside
    /// change is told against.
    pub base: String,
    /// Reading (Markdown shown) instead of editing.
    pub reading: bool,
    /// The search being typed (Ctrl+F), and the last one.
    pub find: Option<String>,
    pub last_find: String,
    /// Notes offered for a [[link]] being typed, and the chosen one.
    pub links: Vec<String>,
    pub link_cur: usize,
    /// Changed outside meanwhile (seen by the watch).
    pub outside: bool,
    pub checked: Instant,
    /// Merging the other computer's copy (name.conflict.md): taken out
    /// once this is saved.
    pub resolving: Option<String>,
}

/// A place on the screen a click means something, as the last frame drew it.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    /// One of the five tabs, and a section in the one shown.
    Group(usize),
    Section(usize),
    Row(usize),
    Button(String),
    Editor,
    /// The note shown beside the tree: the wheel scrolls it.
    Preview,
    ModalButton(usize),
    /// A tab of an open note, and its ×.
    Tab(usize),
    TabClose(usize),
    /// The line between two panes: dragged, it makes one wider.
    Split(Split),
}

/// Two panes side by side whose share of the width the mouse sets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Split {
    /// The notes' tree and the note shown beside it.
    Notes,
}

/// A row of the Home section.
#[derive(Clone, Debug, PartialEq)]
pub enum HomeRow {
    /// The version at work now: its name, its steps done and all.
    Version(String, usize, usize),
    Title(String),
    Line(String),
    Blank,
    Goal(String),
    Step(usize, String, String),
    Question(usize, String),
    /// Something memory holds: its file, what it says, its id, when.
    Record(String, String, String, i64),
    Jump(Section, String),
    /// How memory stands: a name, what is said of it, whether it needs the
    /// user, the page it opens.
    Link(String, String, bool, Section),
    /// So many subjects have several decisions in force.
    Settle(usize),
    /// So many notes about the user wait for a yes.
    Guesses(usize),
    /// So many records do not come with the user's messages yet.
    Unasked(usize),
    /// What changed in memory, to take back.
    Undo,
    /// In a wide window what follows stands in a second column.
    Column,
    Due(String, String, i64),
    /// A note opened lately: its path and its title.
    Recent(String, String),
    Agent(String, String),
    /// A line of the last handoff.
    Handoff(String),
    Projects,
}

impl HomeRow {
    pub fn acts(&self) -> bool {
        !matches!(self, HomeRow::Title(_) | HomeRow::Line(_) | HomeRow::Blank | HomeRow::Version(..) | HomeRow::Column)
    }
}

/// A row of the Sync section, by its parts: the status, where the memory
/// goes, what goes with it, backups, notes changed on two computers.
#[derive(Clone, Debug, PartialEq)]
pub enum SyncRow {
    Head(&'static str),
    /// A line to read; red when something is wrong.
    Info(String, bool),
    SyncNow,
    Connect,
    Transfer,
    Disconnect,
    Env(bool),
    Files(bool),
    Limit(u64),
    BackupNow,
    /// The daily backup: on or off, and its folder.
    Daily(bool, String),
    Restore,
    /// A note both computers changed: its copy.
    Conflict(String),
    /// Syncing paused here (the row resumes it), or not (it pauses).
    Pause(bool),
    /// Which projects go from this computer: how many stay here.
    Projects(usize),
    /// What sync did here: all of it.
    History,
    /// The repositories to choose from: a new private one first.
    NewRepo,
    Repo(crate::sync::github::Repo),
}

impl SyncRow {
    pub fn acts(&self) -> bool {
        !matches!(self, SyncRow::Head(_) | SyncRow::Info(..))
    }
}

/// A connection or a transfer being chosen, step by step: where (pg sync's
/// words for it), whether the .env files go, whether the old place is
/// emptied, a WebDAV user and password.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pending {
    pub moving: bool,
    pub target: Vec<String>,
    pub env: bool,
    pub user: String,
    pub password: String,
    /// A backup's folder, waiting for the .env answer.
    pub folder: String,
    /// What is done with a memory found at the place (pg sync --there).
    pub there: String,
    /// The folder picker, while a new folder's name is typed.
    pub picker: Option<Box<super::folders::Picker>>,
}

/// What the Sync section shows: the settings, or the repositories.
#[derive(Clone, Debug, PartialEq)]
pub enum SyncView {
    Main,
    Repos { login: String, repos: Vec<crate::sync::github::Repo>, filter: String, moving: bool },
}

/// Something to do with the terminal given away meanwhile.
#[derive(Clone, Debug, PartialEq)]
pub enum Outside {
    /// Signing in to GitHub; then the repositories, to move to or not.
    SignIn(bool),
}

/// Work done in the background: what it is, and its answer when it ends.
pub struct Job {
    pub what: String,
    pub rx: std::sync::mpsc::Receiver<JobDone>,
    /// When it started: how long it has been going is shown.
    pub started: Instant,
}

/// The exact UI origin for a batch. A preview completed after leaving this
/// project/tab is discarded; no input or attachment list follows the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    pub project: String,
    pub note: String,
    paths: Vec<PathBuf>,
    section: Section,
    open: Option<String>,
}
pub enum JobDone {
    Ran(data::Ran, Then),
    FileReview(Batch, Result<(String, Vec<String>), String>),
    FileApplied(Batch, Result<usize, String>),
    /// The GitHub account, its repositories, and a memory found in one.
    Account(Result<Option<Accounted>, String>, bool),
    /// The decision models a provider offers the key.
    Models(&'static crate::advisor::Provider, Result<Vec<crate::advisor::Model>, String>),
    /// A git repository read for the folder picker (None: empty).
    Opened(Result<Option<(crate::sync::browse::Source, String)>, String>, super::folders::For),
}

pub struct Accounted {
    pub login: String,
    pub repos: Vec<crate::sync::github::Repo>,
    pub found: Option<(crate::sync::github::Repo, String, String)>,
}

pub struct App {
    pub home: Home,
    pub exe: PathBuf,
    pub section: Section,
    pub focus: Focus,
    pub project: Option<Project>,
    pub projects: Vec<ProjectRow>,
    pub tree: Vec<TreeRow>,
    pub expanded: HashSet<String>,
    pub files: Vec<FileRow>,
    pub activity: Vec<ActRow>,
    pub agents: Vec<AgentRow>,
    pub setup: Vec<SetupRow>,
    pub user: super::user::View,
    /// The chosen row of each section's list.
    pub cur: [usize; N],
    /// The first row shown of each section's list.
    pub top: [usize; N],
    /// How many rows each section's list showed last: a page.
    pub page: [usize; N],
    pub open: Option<Open>,
    /// The other notes open, behind the one shown, and the tabs' order
    /// (project, path).
    pub tabs: Vec<Open>,
    pub tab_order: Vec<(String, String)>,
    pub modal: Option<Modal>,
    pub status: Option<(String, bool, Instant)>,
    pub clipboard: Option<arboard::Clipboard>,
    /// Kept when the system clipboard cannot be reached.
    pub copied: String,
    pub hits: Vec<(Rect, Hit)>,
    pub last_click: Option<(Instant, u16, u16)>,
    pub dragging: bool,
    /// A row of the notes tree being dragged, and the row it is over.
    pub drag_from: Option<usize>,
    pub drag_over: Option<usize>,
    pub quit: bool,
    /// Something outside the interface (signing in to GitHub), with the
    /// screen given to it meanwhile.
    pub run_outside: Option<Outside>,
    /// The editor's text area.
    pub ed_area: Rect,
    /// A file's path typed in the Files section, waiting for its note.
    pub pending_path: String,
    /// Where the mouse is: the row under it is lit.
    pub hover: Option<(u16, u16)>,
    /// How far the preview is scrolled, and the note it is of.
    pub preview_scroll: usize,
    pub message_scroll: usize,
    pub preview_of: String,
    /// Notes read once, by their time and size.
    pub cache: data::Cache,
    /// The notes opened last in this project, the last first.
    pub recent: Vec<String>,
    /// Command history snapshot for the current picker; filtering does no disk I/O.
    pub(super) palette_recent: Vec<String>,
    pub sync_view: SyncView,
    /// A connection, transfer or backup being chosen.
    pub pending: Pending,
    pub jobs: Vec<Job>,
    /// The search index, opened once for the project searched.
    pub index: Option<(String, crate::index::Index)>,
    /// When the search typed is due to run.
    pub search_due: Option<Instant>,
    /// The project's files and state as last seen: a change reads again.
    pub sig: u64,
    pub watched: Instant,
    /// Notes changed here after the last sync.
    pub unsent: usize,
    /// The Home section's rows, made at each reload.
    pub home_list: Vec<HomeRow>,
    /// The other computer's copies of notes here (name.conflict.md).
    pub conflicts: Vec<String>,
    /// Whether the memory's files are in the cloud (a cloud folder), looked
    /// at in the background while Sync is shown: the line, all well.
    pub cloud_line: Option<(String, bool)>,
    pub cloud_rx: Option<std::sync::mpsc::Receiver<Option<(String, bool)>>>,
    pub cloud_at: Option<Instant>,
    pub catalog: data::Catalog,
    /// Current, already laid out reading surface. Invalidated by reload/resize.
    pub preview: Option<super::markdown::Page>,
    pub hide_library: bool,
    /// The Setup rows being looked at in the background (the agents'
    /// files, the MCP servers): they take a tenth of a second and more.
    pub setup_rx: Option<std::sync::mpsc::Receiver<Vec<SetupRow>>>,
    /// The search index opened in the background at the start: the
    /// first search does not wait for it.
    pub index_rx: Option<std::sync::mpsc::Receiver<(String, crate::index::Index)>>,
    /// The projects' rows (their notes counted) read in the background.
    pub projects_rx: Option<std::sync::mpsc::Receiver<Vec<ProjectRow>>>,
    /// Plan: the steps left for later shown, the done ones shown.
    pub plan_later: bool,
    pub plan_done: bool,
    /// The titles of the notes opened, by (project, path): their tabs and
    /// the header name them by title, not by file name.
    pub titles: std::collections::HashMap<(String, String), String>,
    /// The left pane's share of the width, in percent: Notes, Home.
    pub notes_split: u16,
    /// A split being dragged, and the area it divides.
    pub resizing: Option<(Split, Rect)>,
    /// Where each split's panes were drawn last (for a drag), and the edge
    /// between them (made a target after everything else is drawn).
    pub split_areas: Vec<(Split, Rect)>,
    pub split_edges: Vec<(Split, Rect)>,
}

pub fn index(s: Section) -> usize {
    SECTIONS.iter().position(|x| x.0 == s).unwrap_or(0)
}

impl App {
    pub fn new(home: Home, project: Option<Project>) -> App {
        let mut app = App {
            home,
            exe: data::exe(),
            section: if project.is_some() { Section::Home } else { Section::Projects },
            focus: Focus::Main,
            project,
            projects: Vec::new(),
            tree: Vec::new(),
            expanded: HashSet::new(),
            files: Vec::new(),
            activity: Vec::new(),
            agents: Vec::new(),
            setup: Vec::new(),
            user: super::user::View::default(),
            cur: [0; N],
            top: [0; N],
            page: [10; N],
            open: None,
            tabs: Vec::new(),
            tab_order: Vec::new(),
            modal: None,
            status: None,
            clipboard: arboard::Clipboard::new().ok(),
            copied: String::new(),
            hits: Vec::new(),
            last_click: None,
            dragging: false,
            drag_from: None,
            drag_over: None,
            quit: false,
            run_outside: None,
            ed_area: Rect::default(),
            pending_path: String::new(),
            hover: None,
            preview_scroll: 0,
            message_scroll: 0,
            preview_of: String::new(),
            cache: data::Cache::default(),
            recent: Vec::new(),
            palette_recent: Vec::new(),
            sync_view: SyncView::Main,
            pending: Pending::default(),
            jobs: Vec::new(),
            index: None,
            search_due: None,
            sig: 0,
            watched: Instant::now(),
            unsent: 0,
            home_list: Vec::new(),
            conflicts: Vec::new(),
            cloud_line: None,
            cloud_rx: None,
            cloud_at: None,
            catalog: data::Catalog::default(),
            preview: None,
            hide_library: false,
            setup_rx: None,
            index_rx: None,
            projects_rx: None,
            plan_later: false,
            plan_done: false,
            titles: std::collections::HashMap::new(),
            notes_split: 34,
            resizing: None,
            split_areas: Vec::new(),
            split_edges: Vec::new(),
        };
        {
            let s = crate::settings::Settings::load(&app.home);
            app.notes_split = s.notes_split;
        }
        app.load_recent();
        app.reload_project(true);
        app.move_cur(0);
        app.open_index_later();
        app
    }

    /// The project's search index opened (and brought up to date) in the
    /// background; tick takes it.
    pub fn open_index_later(&mut self) {
        let Some(p) = self.project.clone() else { return };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok(mut i) = crate::index::Index::open(&p) {
                let _ = i.sync(&p);
                let _ = tx.send((p.name.clone(), i));
            }
        });
        self.index_rx = Some(rx);
    }

    pub fn say(&mut self, text: impl Into<String>, bad: bool) {
        self.status = Some((text.into(), bad, Instant::now()));
    }

    pub fn project_name(&self) -> Option<String> {
        self.project.as_ref().map(|p| p.name.clone())
    }

    /// Reads again what the sections show (the notes only where they changed).
    /// The projects' rows counted again in the background (every project's
    /// notes are walked through); the ones shown stay until then.
    pub fn refresh_projects(&mut self) {
        if self.projects_rx.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let home = Home { root: self.home.root.clone() };
        std::thread::spawn(move || {
            let _ = tx.send(data::projects(&home));
        });
        self.projects_rx = Some(rx);
    }

    /// The Setup rows looked at again in the background; the ones shown
    /// stay until the new ones come (tick takes them).
    pub fn refresh_setup(&mut self) {
        if self.setup_rx.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let settings = crate::settings::Settings::load(&self.home);
        let home = crate::project::Home { root: self.home.root.clone() };
        std::thread::spawn(move || {
            let off = settings.advisor == "off";
            let advisor = match settings.advisor_model.is_empty() || off {
                true => settings.advisor,
                false => settings.advisor_model,
            };
            let advisor = match crate::advisor::pace(&home) {
                Some(pace) if !off => format!("{advisor} \u{b7} {pace}"),
                _ => advisor,
            };
            let _ = tx.send(data::setup_rows(settings.mode, advisor));
        });
        self.setup_rx = Some(rx);
    }

    /// When the memory was last sent (1 when it never was; 0 with no sync).
    fn synced(&self) -> i64 {
        match crate::sync::Config::load(&self.home) {
            Some(_) => crate::sync::Status::load(&self.home).synced.max(1),
            None => 0,
        }
    }

    /// Only the notes' tree again: a folder opened or closed changes
    /// nothing else, and the rest is not read for it.
    fn reload_tree(&mut self) {
        let synced = self.synced();
        if let Some(p) = self.project.clone() {
            self.tree = data::tree(&p, &self.expanded, &mut self.cache, synced);
        }
        let i = index(Section::Notes);
        self.cur[i] = self.cur[i].min(self.tree.len().saturating_sub(1));
    }

    /// Everything read again only when the notes changed since: coming
    /// back to the window costs nothing when nothing did.
    pub fn reload_if_changed(&mut self) {
        if self.project.as_ref().is_none_or(|p| data::signature(p) != self.sig) {
            self.reload();
        }
    }

    pub fn reload(&mut self) {
        self.reload_project(false);
    }

    fn reload_project(&mut self, open_small: bool) {
        if self.projects.is_empty() {
            self.projects = data::projects(&self.home);
        } else if matches!(self.section, Section::Projects | Section::Home) {
            self.refresh_projects();
        }
        if let Some(p) = &self.project {
            self.project = self.home.project(&p.name);
        }
        let synced = self.synced();
        match self.project.clone() {
            Some(p) => {
                let notes = crate::project::scan::notes(&p.dir);
                let folders = crate::project::scan::folders(&p.dir);
                if open_small && notes.len() <= 40 {
                    self.expanded.extend(folders.iter().map(|f| format!("{}/", f.trim_end_matches('/'))));
                }
                self.tree = data::tree_from(&p, &self.expanded, &mut self.cache, synced, &notes, &folders);
                self.files = data::kept_files_from(&p, &mut self.cache, &notes);
                self.catalog = data::Catalog::build(&p, &notes, &mut self.cache);
                self.activity = data::activity(&p, &mut self.catalog);
                self.agents = data::agents(&p);
                let ns = synced.saturating_mul(1_000_000_000);
                self.unsent = if synced > 0 { notes.iter().filter(|n| n.mtime > ns).count() } else { 0 };
                self.sig = data::signature_from(&p, &notes, &folders);
                self.conflicts =
                    notes.into_iter().filter(|n| data::conflict_of(&n.rel).is_some()).map(|n| n.rel).collect();
            }
            None => {
                self.tree.clear();
                self.catalog = data::Catalog::default();
                self.files.clear();
                self.activity.clear();
                self.agents.clear();
                self.unsent = 0;
                self.conflicts.clear();
            }
        }
        self.home_list = self.home_rows();
        self.preview = None;
        if self.section == Section::Setup || self.setup.is_empty() {
            self.refresh_setup();
        }
        for (i, (s, _, _)) in SECTIONS.iter().enumerate() {
            let n = self.rows(*s).max(1);
            if self.cur[i] >= n {
                self.cur[i] = n - 1;
            }
        }
    }

    /// Rows of a section's list.
    pub fn rows(&self, s: Section) -> usize {
        match s {
            Section::Home => self.home_list.len(),
            Section::Projects => self.projects.len(),
            Section::Notes => self.tree.len(),
            Section::Plan => self.plan_rows().len(),
            Section::Files => self.files.len(),
            Section::Agents => self.agents.len() + 1,
            Section::Activity => self.activity_lines().len(),
            Section::Sync => self.sync_rows().len(),
            Section::Setup => self.setup.len(),
            Section::User => self.user.rows.len(),
        }
    }

    pub fn cur(&self) -> usize {
        self.cur[index(self.section)]
    }

    pub fn set_cur(&mut self, v: usize) {
        let n = self.rows(self.section);
        self.cur[index(self.section)] = if n == 0 { 0 } else { v.min(n - 1) };
    }

    /// Whether a key does something on this row (headings are passed over).
    fn acts(&self, row: usize) -> bool {
        match self.section {
            Section::Home => self.home_list.get(row).is_some_and(HomeRow::acts),
            Section::Setup => self.setup.get(row).is_some_and(SetupRow::acts),
            Section::Sync => self.sync_rows().get(row).is_some_and(SyncRow::acts),
            Section::Plan => self.plan_rows().get(row).is_some_and(PlanRow::acts),
            Section::Activity => matches!(self.activity_lines().get(row), Some(ActLine::Row { .. })),
            _ => true,
        }
    }

    /// Moves the cursor by `by` rows, over the rows nothing is done on.
    pub fn move_cur(&mut self, by: isize) {
        let n = self.rows(self.section);
        if n == 0 {
            return;
        }
        let start = self.cur() as isize;
        let mut at = (start + by).clamp(0, n as isize - 1);
        let step = if by < 0 { -1 } else { 1 };
        while !self.acts(at as usize) {
            let next = at + step;
            if next < 0 || next >= n as isize {
                // none that way: the nearest the other way
                let mut back = at;
                while back >= 0 && back < n as isize && !self.acts(back as usize) {
                    back -= step;
                }
                at = if back >= 0 && back < n as isize { back } else { start.clamp(0, n as isize - 1) };
                break;
            }
            at = next;
        }
        self.set_cur(at as usize);
    }

    pub(super) fn select_section(&mut self, s: Section) {
        if self.section == Section::User && s != Section::User {
            self.user = super::user::View::default();
        }
        self.section = s;
    }

    /// A tab chosen: its first section, or the next one when it is shown.
    pub fn go_tab(&mut self, tab: usize) {
        let sections = TABS[tab].1;
        let next = match sections.iter().position(|s| *s == self.section) {
            Some(i) => sections[(i + 1) % sections.len()],
            None => sections[0],
        };
        self.go(next);
    }

    /// The section `by` places along the tabs, all their sections in a row.
    fn beside(&self, by: isize) -> Section {
        let all: Vec<Section> = TABS.iter().flat_map(|(_, sections)| sections.iter().copied()).collect();
        let at = all.iter().position(|s| *s == self.section).unwrap_or(0) as isize;
        all[(at + by).rem_euclid(all.len() as isize) as usize]
    }

    /// A section passed over with the arrows: shown as it is now, the keys
    /// still on the sections.
    fn pass_to(&mut self, s: Section) {
        let focus = self.focus;
        self.go(s);
        self.focus = focus;
    }

    pub fn go(&mut self, s: Section) {
        self.select_section(s);
        self.focus = Focus::Main;
        // what a section shows is read again only when the notes changed
        // (the rest is kept fresh by tick); the slow Setup rows come from
        // the background: the section is shown at once
        match s {
            Section::User => self.refresh_user(),
            Section::Setup => self.refresh_setup(),
            Section::Projects | Section::Home => {
                let changed = self.project.as_ref().is_some_and(|p| data::signature(p) != self.sig);
                if changed {
                    self.reload();
                } else {
                    self.refresh_projects();
                }
            }
            _ => {}
        }
        self.move_cur(0);
    }

    // ---------- the plan's rows ----------

    /// The activity by day, rows alike in a run folded into one.
    pub fn activity_lines(&self) -> Vec<ActLine> {
        let now = crate::output::now();
        let mut out = Vec::new();
        let mut day = String::new();
        let mut i = 0;
        while i < self.activity.len() {
            let a = &self.activity[i];
            let d = day_label(a.at, now);
            if d != day {
                out.push(ActLine::Day(d.clone()));
                day = d;
            }
            let mut n = 1;
            if let Some(kind) = act_kind(&a.what).filter(|_| !a.auto) {
                while let Some(b) = self.activity.get(i + n) {
                    if b.auto
                        || b.who != a.who
                        || act_kind(&b.what).as_ref() != Some(&kind)
                        || day_label(b.at, now) != day
                    {
                        break;
                    }
                    n += 1;
                }
            }
            out.push(ActLine::Row { first: i, count: n });
            i += n;
        }
        out
    }

    /// The plan by the versions its open steps name, the nearest first,
    /// each under its heading with how far it is; then the steps that name
    /// none; the ones left for later and the ones done folded below.
    pub fn plan_rows(&self) -> Vec<PlanRow> {
        use crate::project::plan;
        let Some(p) = &self.project else { return Vec::new() };
        let note = data::plan_note(p);
        let steps = plan::steps(&note);
        let mut out = vec![PlanRow::Goal(plan::goal(&note))];
        let numbered: Vec<(usize, &plan::Step)> =
            steps.iter().enumerate().filter(|(_, s)| !s.dropped).map(|(i, s)| (i + 1, s)).collect();
        let mut shown: Vec<Vec<u32>> = Vec::new();
        let latest = plan::latest_done(&steps);
        for (_, s) in plan::in_order(&steps) {
            let Some(v) = plan::version(&s.text) else { break };
            if shown.contains(&v) {
                continue;
            }
            let of: Vec<&(usize, &plan::Step)> =
                numbered.iter().filter(|(_, s)| plan::version(&s.text).as_ref() == Some(&v) && !s.deferred).collect();
            let done = of.iter().filter(|(_, s)| s.done).count();
            let mut name = plan::version_name(&s.text).unwrap_or_default();
            if latest.as_ref().is_some_and(|l| v < *l) {
                name.push_str("  left open");
            }
            out.push(PlanRow::Version(name, done, of.len()));
            for (n, s) in of.iter().filter(|(_, s)| s.open()) {
                out.push(PlanRow::Step(*n, (*s).clone()));
            }
            shown.push(v);
        }
        let other: Vec<&(usize, &plan::Step)> =
            numbered.iter().filter(|(_, s)| s.open() && plan::version(&s.text).is_none()).collect();
        if !other.is_empty() {
            out.push(PlanRow::Title(if shown.is_empty() { "Steps".into() } else { "Other steps".into() }));
            out.extend(other.iter().map(|(n, s)| PlanRow::Step(*n, (*s).clone())));
        }
        for (what, open) in [(FoldOf::Later, self.plan_later), (FoldOf::Done, self.plan_done)] {
            let of: Vec<&(usize, &plan::Step)> = numbered
                .iter()
                .filter(|(_, s)| if what == FoldOf::Later { s.deferred && !s.done } else { s.done })
                .collect();
            if of.is_empty() {
                continue;
            }
            out.push(PlanRow::Fold(what, of.len(), open));
            if open {
                // the newest first: the work just done is what is looked for
                out.extend(of.iter().rev().map(|(n, s)| PlanRow::Step(*n, (*s).clone())));
            }
        }
        let questions = plan::questions(&note);
        if !questions.is_empty() {
            out.push(PlanRow::Title("Questions".into()));
            out.extend(questions.into_iter().enumerate().map(|(i, q)| PlanRow::Question(i + 1, q)));
        }
        let handoffs: Vec<_> = plan::handoffs(&note).into_iter().take(5).collect();
        if !handoffs.is_empty() {
            out.push(PlanRow::Title("Last handoffs".into()));
            out.extend(handoffs.into_iter().map(PlanRow::Handoff));
        }
        out
    }

    // ---------- keys ----------

    pub fn key(&mut self, mut k: KeyEvent) {
        // Windows says Ctrl+Alt for AltGr: what it types ("@", "[", "€" on
        // many keyboards) is a character, not a command
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        if k.modifiers.contains(altgr) && matches!(k.code, KeyCode::Char(c) if !c.is_ascii_alphanumeric()) {
            k.modifiers -= altgr;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if self.modal.is_some() {
            self.modal_key(k);
            return;
        }
        if let Some(o) = self.open.as_mut() {
            o.ed.manual_scroll = false;
        }
        // everywhere: the palette, and the tabs of the notes open
        match k.code {
            KeyCode::Char('k') if ctrl => return self.palette(),
            KeyCode::Char('g') if ctrl && self.open.is_some() => {
                let note = self.open.as_ref().map(|o| o.rel.clone()).unwrap_or_default();
                self.park();
                self.go(Section::Notes);
                if let Some(i) = self.tree.iter().position(|r| r.rel == note) {
                    self.set_cur(i);
                }
                return;
            }
            KeyCode::Char('b') if ctrl && self.open.is_some() && self.section == Section::Notes => {
                self.hide_library = !self.hide_library;
                return;
            }
            KeyCode::Char('n') if ctrl && self.section == Section::User => return self.user_key('n', self.cur()),
            KeyCode::Char('n') if ctrl && self.project.is_some() => return self.new_in_library(false),
            KeyCode::PageDown if ctrl => return self.next_tab(1),
            KeyCode::PageUp if ctrl => return self.next_tab(-1),
            _ => {}
        }
        if self.open.is_some() {
            self.editor_key(k);
            return;
        }
        if self.section == Section::Sync && self.sync_typing(&k) {
            return;
        }
        match k.code {
            KeyCode::Char('q') if !ctrl => self.quit = true,
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Char('?') | KeyCode::F(1) => self.modal = Some(Modal::Help),
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = if self.focus == Focus::Sidebar { Focus::Main } else { Focus::Sidebar }
            }
            KeyCode::Char(c @ '1'..='5') => self.go_tab((c as u8 - b'1') as usize),
            KeyCode::Char('/') if self.section == Section::User => self.user_key('/', self.cur()),
            KeyCode::Char('/') => self.search(""),
            KeyCode::F(5) if self.section == Section::User => self.refresh_user(),
            KeyCode::F(5) => {
                self.reload();
                self.say("read again", false);
            }
            // the section tabs have the keys: ← → go along them, ↓ or Enter into one
            KeyCode::Left if self.focus == Focus::Sidebar => {
                self.pass_to(self.beside(-1));
                self.move_cur(0);
            }
            KeyCode::Right if self.focus == Focus::Sidebar => {
                self.pass_to(self.beside(1));
                self.move_cur(0);
            }
            KeyCode::Enter | KeyCode::Down if self.focus == Focus::Sidebar => self.go(self.section),
            KeyCode::Left | KeyCode::Esc if self.focus == Focus::Main && !self.in_tree_folder_left(&k) => {
                if self.section == Section::Sync && self.sync_view != SyncView::Main {
                    self.sync_view = SyncView::Main;
                    self.set_cur(0);
                } else {
                    self.focus = Focus::Sidebar
                }
            }
            KeyCode::Up => self.move_cur(-1),
            KeyCode::Down => self.move_cur(1),
            // a page, the list with it: the cursor keeps its place on the screen
            KeyCode::PageUp | KeyCode::PageDown => {
                let i = index(self.section);
                let by = self.page[i].saturating_sub(1).max(1);
                let down = k.code == KeyCode::PageDown;
                self.top[i] = if down { self.top[i] + by } else { self.top[i].saturating_sub(by) };
                self.move_cur(if down { by as isize } else { -(by as isize) });
            }
            KeyCode::Home => {
                self.set_cur(0);
                self.move_cur(0);
            }
            KeyCode::End => {
                self.set_cur(usize::MAX);
                self.move_cur(0);
            }
            _ => self.section_key(k),
        }
    }

    /// Left in the notes tree closes the open folder the cursor is in.
    fn in_tree_folder_left(&mut self, k: &KeyEvent) -> bool {
        if self.section != Section::Notes || k.code != KeyCode::Left {
            return false;
        }
        let Some(row) = self.tree.get(self.cur()).cloned() else { return false };
        if row.folder && self.expanded.remove(&row.rel) {
            self.reload_tree();
            return true;
        }
        // to its folder
        if let Some((parent, _)) = row.rel.trim_end_matches('/').rsplit_once('/') {
            let parent = format!("{parent}/");
            if let Some(i) = self.tree.iter().position(|r| r.rel == parent) {
                self.set_cur(i);
                return true;
            }
        }
        false
    }

    pub fn ask(&mut self, ask: Ask, title: &str, text: &str) {
        let of_a_project = matches!(
            ask,
            Ask::NewNote | Ask::NewFolder | Ask::AddStep | Ask::Question | Ask::Goal | Ask::Tell | Ask::Attach
        );
        if of_a_project && self.project.is_none() {
            return self.say("choose a project first (Projects, on Home: 1)", true);
        }
        self.modal = Some(Modal::Input { ask, title: title.into(), text: text.into() });
    }

    pub fn confirm(&mut self, what: Confirm, title: &str, lines: Vec<String>) {
        self.message_scroll = 0;
        self.modal = Some(Modal::Confirm { what, title: title.into(), lines });
    }

    pub fn choose(&mut self, title: &str, lines: Vec<String>, options: Vec<(&str, Act)>) {
        self.modal = Some(Modal::Choose {
            title: title.into(),
            lines,
            options: options.into_iter().map(|(l, a)| (l.to_string(), a)).collect(),
            cur: 0,
        });
    }

    fn new_in_library(&mut self, folder: bool) {
        let here = if self.section == Section::Notes {
            self.tree.get(self.cur()).map(|r| if r.folder { r.rel.clone() } else { parent(&r.rel) }).unwrap_or_default()
        } else {
            String::new()
        };
        if folder {
            self.ask(Ask::NewFolder, "New folder", &here);
        } else {
            self.ask(Ask::NewNote, "New note (folder/name)", &here);
        }
    }

    fn jump_links(&mut self, rel: &str) {
        let Some(links) = self.catalog.connections(rel) else {
            return self.say("No linked notes yet. Type [[ in the editor to link one.", false);
        };
        let mut seen = std::collections::HashSet::new();
        let items = links
            .to
            .iter()
            .map(|s| (s, "Links to"))
            .chain(links.from.iter().map(|s| (s, "Linked from")))
            .filter(|(path, _)| seen.insert(*path))
            .map(|(path, hint)| PItem {
                label: path.clone(),
                hint: hint.into(),
                act: if path == crate::project::plan::FILE.trim_end_matches(".md") {
                    PAct::Section(Section::Plan)
                } else {
                    PAct::Note(path.clone())
                },
            })
            .collect();
        self.reload_palette_history();
        self.modal = Some(Modal::Palette { text: String::new(), items, cur: 0 });
    }

    /// Keys of the section shown.
    pub fn section_key(&mut self, k: KeyEvent) {
        let c = match k.code {
            KeyCode::Char(c) => c,
            KeyCode::Enter => '\n',
            KeyCode::Right => '→',
            KeyCode::Delete => 'd',
            _ => return,
        };
        let row = self.cur();
        match self.section {
            Section::Home => self.home_key(c, row),
            Section::User => self.user_key(c, row),
            Section::Projects => match c {
                '\n' | '→' => self.choose_project(row),
                'n' => self.ask(Ask::NewProject, "New project: its name", ""),
                _ => {}
            },
            Section::Notes => {
                let Some(r) = self.tree.get(row).cloned() else {
                    if c == 'n' {
                        self.ask(Ask::NewNote, "New note (folder/name)", "");
                    }
                    if c == 'N' {
                        self.ask(Ask::NewFolder, "New folder", "");
                    }
                    return;
                };
                let here = if r.folder { r.rel.clone() } else { parent(&r.rel) };
                match c {
                    '\n' | '→' if r.folder => {
                        if !self.expanded.remove(&r.rel) {
                            self.expanded.insert(r.rel.clone());
                        }
                        self.reload_tree();
                    }
                    '\n' | '→' if r.conflict => self.resolve(&r.rel),
                    '\n' => self.open_note(&r.rel, false),
                    '→' | 'v' => self.open_note(&r.rel, true),
                    'e' => self.open_note(&r.rel, false),
                    'l' if !r.folder => self.jump_links(&r.rel),
                    'n' => self.ask(Ask::NewNote, "New note (folder/name)", &here),
                    'N' => self.ask(Ask::NewFolder, "New folder", &here),
                    'm' | 'r' => {
                        let from = r.rel.trim_end_matches(".md").trim_end_matches('/').to_string();
                        self.ask(Ask::Move(from.clone()), "Rename or move to", &from)
                    }
                    'd' => self.confirm(
                        Confirm::Archive(r.rel.clone()),
                        &format!("Archive {}?", r.rel.trim_end_matches(".md")),
                        vec!["It goes to .archive/ (pg mv brings it back).".into()],
                    ),
                    'a' if !r.folder => self.ask(
                        Ask::AttachTo(r.rel.trim_end_matches(".md").to_string()),
                        "Keep a file with this note: its path (or drop the file on the window)",
                        "",
                    ),
                    _ => {}
                }
            }
            Section::Plan => self.plan_key(c, row),
            Section::Files => self.file_key(c, row),
            Section::Agents => self.agents_key(c, row),
            Section::Activity => {
                if let Some(p) = &self.project {
                    match c {
                        'w' => {
                            self.modal = Some(Modal::Message {
                                title: "What agents wrote".into(),
                                lines: data::recent_changes(p),
                            });
                            return;
                        }
                        'r' => {
                            let (title, lines) = data::release_draft(&data::plan_note(p));
                            self.modal = Some(Modal::Message { title, lines });
                            return;
                        }
                        _ => {}
                    }
                }
                let Some(ActLine::Row { first, count }) = self.activity_lines().get(row).cloned() else { return };
                if c == 'u'
                    && count == 1
                    && let Some(n) = self.activity.get(first).and_then(|a| a.undo)
                {
                    let what = self.activity[first].what.clone();
                    self.confirm(Confirm::Undo(n), "Take it back?", vec![what]);
                } else if c == '\n' || c == '→' {
                    // the row in full: a handoff's whole text, every run of a fold
                    let now = crate::output::now();
                    let rows = &self.activity[first..first + count];
                    let mut lines = Vec::new();
                    for (i, a) in rows.iter().enumerate() {
                        if i > 0 {
                            lines.push(String::new());
                        }
                        if count > 1 {
                            lines.push(crate::output::ago(a.at, now));
                        }
                        lines.extend(a.full.lines().map(str::to_string));
                    }
                    let a = &rows[0];
                    let title = format!("{} · {}", a.who, crate::output::ago(a.at, now));
                    self.modal = Some(Modal::Message { title, lines });
                }
            }
            Section::Sync => {
                if c == '\n' {
                    self.sync_action(row);
                }
            }
            Section::Setup => self.setup_key(c, row),
        }
    }

    fn plan_key(&mut self, c: char, row: usize) {
        let rows = self.plan_rows();
        let Some(r) = rows.get(row).cloned() else { return };
        let pg = |args: &[&str]| Act::Pg {
            args: args.iter().map(|s| s.to_string()).collect(),
            project: true,
            then: Then::Status,
        };
        match (r, c) {
            (_, 'a') => self.ask(Ask::AddStep, "New step", ""),
            (_, '?') => self.ask(Ask::Question, "A question for later", ""),
            (PlanRow::Step(n, s), ' ' | '\n' | 'x') => {
                let flag = if s.done { "--reopen" } else { "--done" };
                self.act(pg(&["steps", flag, &n.to_string()]));
            }
            (PlanRow::Step(n, s), 'l') => {
                let flag = if s.deferred { "--resume" } else { "--defer" };
                self.act(pg(&["steps", flag, &n.to_string()]));
            }
            (PlanRow::Step(n, s), 'e') => self.ask(Ask::EditStep(n), "Step", &s.text),
            (PlanRow::Step(n, s), 'd') => self.confirm(
                Confirm::DropStep(n),
                &format!("Take step {n} out of the plan?"),
                vec![s.text.clone(), "The other steps keep their numbers.".into()],
            ),
            (PlanRow::Fold(what, _, open), ' ' | '\n' | '→' | '←') => match what {
                FoldOf::Later => self.plan_later = !open,
                FoldOf::Done => self.plan_done = !open,
            },
            (PlanRow::Question(n, q), '\n') if q.answer.is_none() => self.ask(Ask::Answer(n), &q.text, ""),
            (PlanRow::Goal(g), '\n' | 'e') => self.ask(Ask::Goal, "The project's goal", &g),
            _ => {}
        }
    }

    pub fn choose_project(&mut self, row: usize) {
        let Some(name) = self.projects.get(row).map(|p| p.name.clone()) else { return };
        self.project = self.home.project(&name);
        self.expanded.clear();
        for s in [Section::Home, Section::Notes, Section::Plan, Section::Files, Section::Agents, Section::Activity] {
            self.cur[index(s)] = 0;
            self.top[index(s)] = 0;
        }
        self.index = None;
        self.load_recent();
        self.reload_project(true);
        self.open_index_later();
        self.go(Section::Home);
        self.say(format!("project {name}"), false);
    }

    /// Opens the folders down to a note and puts the cursor on it.
    pub fn reveal(&mut self, rel: &str) {
        if let Some(i) = self.tree.iter().position(|r| r.rel == rel) {
            self.cur[index(Section::Notes)] = i;
            return;
        }
        let mut acc = String::new();
        for part in rel.split('/').collect::<Vec<_>>().iter().rev().skip(1).rev() {
            acc.push_str(part);
            acc.push('/');
            self.expanded.insert(acc.clone());
        }
        self.reload();
        if let Some(i) = self.tree.iter().position(|r| r.rel == rel) {
            self.cur[index(Section::Notes)] = i;
        }
    }

    // ---------- notes open, in tabs ----------

    /// Opens a note in the editor (reading it, or writing): in its own tab,
    /// or the tab it already has.
    pub fn open_note(&mut self, rel: &str, reading: bool) {
        let Some(p) = self.project.clone() else { return };
        let key = (p.name.clone(), rel.to_string());
        self.remember_recent(rel);
        if let Some(o) = self.open.as_mut()
            && o.project == key.0
            && o.rel == key.1
        {
            o.reading = reading;
            return;
        }
        if let Some(i) = self.tabs.iter().position(|t| t.project == key.0 && t.rel == key.1) {
            self.park();
            let mut t = self.tabs.remove(i);
            t.reading = reading;
            t.checked = Instant::now() - std::time::Duration::from_secs(10);
            self.open = Some(t);
            self.watch_outside();
            return;
        }
        let text = match crate::project::files::read_text(&p.dir.join(rel)) {
            Ok(text) => text,
            Err(e) => return self.say(format!("Cannot open {rel}: {e}"), true),
        };
        let note = crate::note::Note::parse(&text);
        if let Some(t) = note.props.text("title") {
            self.titles.insert(key.clone(), t.to_string());
        }
        self.park();
        self.open = Some(Open {
            project: p.name.clone(),
            rel: rel.to_string(),
            ed: Editor::new(&note.body),
            base: text,
            reading,
            find: None,
            last_find: String::new(),
            links: Vec::new(),
            link_cur: 0,
            outside: false,
            checked: Instant::now(),
            resolving: None,
        });
        if !self.tab_order.contains(&key) {
            self.tab_order.push(key);
        }
    }

    /// The note shown goes behind: its tab stays.
    pub fn park(&mut self) {
        if let Some(o) = self.open.take() {
            self.preview = None;
            self.tabs.push(o);
        }
    }

    /// The tab at `i` (in `tab_order`) shown.
    pub fn activate(&mut self, i: usize) {
        let Some(key) = self.tab_order.get(i).cloned() else { return };
        if self.open.as_ref().is_some_and(|o| o.project == key.0 && o.rel == key.1) {
            return;
        }
        let Some(j) = self.tabs.iter().position(|t| t.project == key.0 && t.rel == key.1) else { return };
        self.park();
        if self.project.as_ref().is_some_and(|p| p.name == key.0)
            && let Some(row) = self.tree.iter().position(|r| r.rel == key.1)
        {
            self.cur[index(Section::Notes)] = row;
        }
        let mut t = self.tabs.remove(j);
        t.checked = Instant::now() - std::time::Duration::from_secs(10);
        self.open = Some(t);
        self.watch_outside();
    }

    /// The tab shown now, in `tab_order`.
    pub fn active_tab(&self) -> Option<usize> {
        let o = self.open.as_ref()?;
        self.tab_order.iter().position(|(p, r)| *p == o.project && *r == o.rel)
    }

    fn next_tab(&mut self, by: isize) {
        let n = self.tab_order.len();
        if n == 0 {
            return;
        }
        let i = match self.active_tab() {
            Some(i) => (i as isize + by).rem_euclid(n as isize) as usize,
            None => 0,
        };
        self.activate(i);
    }

    /// Closes the tab at `i`; asks first when it has changes not saved.
    pub fn close_tab(&mut self, i: usize) {
        if self.active_tab() == Some(i) {
            return self.close_note(false);
        }
        let Some(key) = self.tab_order.get(i).cloned() else { return };
        if let Some(j) = self.tabs.iter().position(|t| t.project == key.0 && t.rel == key.1) {
            if self.tabs[j].ed.dirty {
                // shown first, then asked
                self.activate(i);
                return self.close_note(false);
            }
            self.tabs.remove(j);
        }
        self.tab_order.remove(i);
    }

    /// Whether a note open (shown or behind) has changes not saved.
    pub fn unsaved(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.ed.dirty) || self.tabs.iter().any(|t| t.ed.dirty)
    }

    fn load_recent(&mut self) {
        self.recent = self
            .project
            .as_ref()
            .and_then(|p| crate::state::State::open(p).ok())
            .and_then(|s| s.get("ui.recent"))
            .map(|v| v.lines().map(str::to_string).collect())
            .unwrap_or_default();
    }

    fn remember_recent(&mut self, rel: &str) {
        self.recent.retain(|r| r != rel);
        self.recent.insert(0, rel.to_string());
        self.recent.truncate(12);
        self.home_list = self.home_rows();
        if let Some(p) = &self.project
            && let Ok(s) = crate::state::State::open(p)
        {
            let _ = s.set("ui.recent", &self.recent.join("\n"));
        }
    }

    // ---------- the editor ----------

    fn clipboard_set(&mut self, text: String) {
        if let Some(c) = self.clipboard.as_mut()
            && c.set_text(text.clone()).is_ok()
        {
            self.copied = text;
            return;
        }
        self.copied = text;
    }

    pub fn clipboard_get(&mut self) -> String {
        if let Some(c) = self.clipboard.as_mut()
            && let Ok(t) = c.get_text()
        {
            return t;
        }
        self.copied.clone()
    }

    fn editor_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let height = self.ed_area.height.max(1) as usize;
        let Some(o) = self.open.as_mut() else { return };
        // the search bar takes the keys while it is open
        if let Some(q) = o.find.as_mut() {
            match k.code {
                KeyCode::Esc => {
                    o.find = None;
                }
                KeyCode::Enter | KeyCode::F(3) => {
                    let q = q.clone();
                    o.last_find = q.clone();
                    if !o.ed.find(&q, shift) {
                        self.say(format!("\"{q}\" is not in this note"), true);
                    }
                }
                KeyCode::Backspace => {
                    q.pop();
                }
                KeyCode::Char(c) if !ctrl => q.push(c),
                _ => {}
            }
            return;
        }
        // a [[link]] being typed: its notes offered
        if !o.links.is_empty() {
            match k.code {
                KeyCode::Up => {
                    o.link_cur = o.link_cur.saturating_sub(1);
                    return;
                }
                KeyCode::Down => {
                    o.link_cur = (o.link_cur + 1).min(o.links.len() - 1);
                    return;
                }
                KeyCode::Enter | KeyCode::Tab => {
                    let name = o.links[o.link_cur].clone();
                    o.ed.complete_link(&name);
                    o.links.clear();
                    return;
                }
                KeyCode::Esc => {
                    o.links.clear();
                    return;
                }
                _ => {}
            }
        }
        if k.code == KeyCode::Char('w') && ctrl {
            return self.close_note(false);
        }
        if o.reading {
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') => self.close_note(false),
                KeyCode::Char('e') | KeyCode::Enter => o.reading = false,
                KeyCode::Char('p') if ctrl => o.reading = false,
                KeyCode::Up => o.ed.scroll = o.ed.scroll.saturating_sub(1),
                KeyCode::Down => o.ed.scroll = o.ed.scroll.saturating_add(1),
                KeyCode::PageUp => o.ed.scroll = o.ed.scroll.saturating_sub(height),
                KeyCode::PageDown => o.ed.scroll = o.ed.scroll.saturating_add(height),
                KeyCode::Home => o.ed.scroll = 0,
                KeyCode::End => o.ed.scroll = usize::MAX,
                _ => {}
            }
            return;
        }
        let ed = &mut o.ed;
        match k.code {
            KeyCode::Esc => {
                self.close_note(false);
                return;
            }
            KeyCode::Char('s') if ctrl => {
                self.save_note(SaveBase::Opened);
                return;
            }
            KeyCode::Char('z') if ctrl && shift => {
                ed.redo();
            }
            KeyCode::Char('z') if ctrl => {
                ed.undo();
            }
            KeyCode::Char('y') if ctrl => {
                ed.redo();
            }
            KeyCode::Char('a') if ctrl => ed.select_all(),
            KeyCode::Char('c') if ctrl => {
                let t = ed.copy();
                self.clipboard_set(t);
                self.say("copied", false);
                return;
            }
            KeyCode::Char('x') if ctrl => {
                if let Some(t) = ed.cut() {
                    self.clipboard_set(t);
                }
                return;
            }
            KeyCode::Char('v') if ctrl => {
                let t = self.clipboard_get();
                if let Some(o) = self.open.as_mut() {
                    o.ed.insert(&t);
                }
                return;
            }
            KeyCode::Char('f') if ctrl => {
                let start = ed.selected_text().filter(|s| !s.contains('\n')).unwrap_or_else(|| o.last_find.clone());
                o.find = Some(start);
                return;
            }
            KeyCode::F(3) => {
                let q = o.last_find.clone();
                o.ed.find(&q, shift);
                return;
            }
            KeyCode::Char('d') if ctrl => ed.insert_date(&crate::output::date(crate::output::now())),
            KeyCode::Char('t') if ctrl => ed.insert_table(),
            KeyCode::Char('p') if ctrl => o.reading = true,
            KeyCode::Char('o') if ctrl => {
                let note = o.rel.trim_end_matches(".md").to_string();
                self.ask(
                    Ask::AttachTo(note),
                    "Keep a file with this note: its path (or drop the file on the window)",
                    "",
                );
                return;
            }
            KeyCode::Enter if ctrl || alt => ed.toggle_todo(),
            KeyCode::Char('x') if alt => ed.toggle_todo(),
            KeyCode::Enter => ed.newline(),
            KeyCode::Backspace if ctrl => {
                ed.left(true, true);
                ed.backspace();
            }
            KeyCode::Backspace => ed.backspace(),
            KeyCode::Delete if ctrl => {
                ed.right(true, true);
                ed.delete();
            }
            KeyCode::Delete => ed.delete(),
            KeyCode::Left => ed.left(shift, ctrl),
            KeyCode::Right => ed.right(shift, ctrl),
            KeyCode::Up => ed.up(shift, 1),
            KeyCode::Down => ed.down(shift, 1),
            KeyCode::PageUp => ed.up(shift, height.saturating_sub(1).max(1)),
            KeyCode::PageDown => ed.down(shift, height.saturating_sub(1).max(1)),
            KeyCode::Home => ed.home(shift, ctrl),
            KeyCode::End => ed.end(shift, ctrl),
            KeyCode::Tab => {
                ed.tab(false);
            }
            KeyCode::BackTab => {
                ed.tab(true);
            }
            KeyCode::Char(c) if !ctrl => ed.insert(&c.to_string()),
            _ => {}
        }
        self.offer_links();
    }

    /// The open notes that were moved are open at their new place: what is
    /// typed goes on in the same note.
    fn follow_move(&mut self, from: &str) {
        let Some(p) = self.project.clone() else { return };
        let from = from.trim_end_matches(".md").trim_end_matches('/').to_string();
        let moved = crate::state::State::open(&p).ok().and_then(|s| s.journal_of("mv", crate::output::now() - 60).ok());
        let Some(to) = moved.and_then(|all| {
            all.into_iter().rev().find_map(|e| match e.did {
                crate::state::journal::Did::Mv { from: f, to }
                    if f.trim_end_matches(".md").trim_end_matches('/') == from =>
                {
                    Some(to.trim_end_matches(".md").trim_end_matches('/').to_string())
                }
                _ => None,
            })
        }) else {
            return;
        };
        for o in self.open.iter_mut().chain(self.tabs.iter_mut()).filter(|o| o.project == p.name) {
            let rel = o.rel.trim_end_matches(".md").to_string();
            let new = if rel == from {
                to.clone()
            } else if let Some(rest) = rel.strip_prefix(&format!("{from}/")) {
                format!("{to}/{rest}")
            } else {
                continue;
            };
            o.rel = format!("{new}.md");
            if let Ok(text) = crate::project::files::read_text(&p.dir.join(&o.rel)) {
                o.base = text;
            }
        }
    }

    /// The notes whose names have the [[link]] being typed.
    fn offer_links(&mut self) {
        let Some(typed) = self.open.as_ref().and_then(|o| o.ed.link_prefix()) else {
            if let Some(o) = self.open.as_mut() {
                o.links.clear();
            }
            return;
        };
        // the names are of the project in view; the note may be another one's
        if self.open.as_ref().map(|o| o.project.clone()) != self.project_name() {
            return;
        }
        let t = typed.to_lowercase();
        let names: Vec<String> = self
            .catalog
            .notes
            .iter()
            .filter(|note| note.terms.iter().any(|term| term.contains(&t)))
            .take(8)
            .map(|note| note.rel.clone())
            .collect();
        if let Some(o) = self.open.as_mut() {
            o.link_cur = o.link_cur.min(names.len().saturating_sub(1));
            o.links = names;
        }
    }

    /// Whether the open note changed on disk since it was read.
    pub fn watch_outside(&mut self) {
        let Some(o) = self.open.as_mut() else { return };
        if o.checked.elapsed().as_millis() < 1500 {
            return;
        }
        o.checked = Instant::now();
        let Some(p) = self.home.project(&o.project) else { return };
        let Ok(now) = crate::project::files::read_text(&p.dir.join(&o.rel)) else {
            // Never replace the buffer with a blank page on a transient read failure.
            o.outside = true;
            return;
        };
        o.outside = now != o.base;
        // nothing changed here: just take theirs
        if o.outside && !o.ed.dirty {
            let note = crate::note::Note::parse(&now);
            let cur = o.ed.cur;
            let scroll = o.ed.scroll;
            o.ed = Editor::new(&note.body);
            o.ed.click(cur, false);
            o.ed.scroll = scroll;
            o.base = now;
            o.outside = false;
            self.say("this note was changed outside (an agent?): shown as it is now", false);
        }
    }

    /// Saves the open note; when it changed outside meanwhile, asks first.
    fn save_note(&mut self, base: SaveBase<'_>) {
        let Some(o) = self.open.as_ref() else { return };
        let Some(p) = self.home.project(&o.project) else { return };
        let path = p.dir.join(&o.rel);
        let read = || match crate::project::files::read_text(&path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        };
        let expected = match base {
            SaveBase::Opened => Some(o.base.as_str()),
            SaveBase::Reviewed(theirs) => theirs,
        };
        let now = match read() {
            Ok(text) => text,
            Err(e) => return self.say(format!("Cannot verify the current note: {e}. Draft kept."), true),
        };
        if now.as_deref() != expected {
            self.modal = Some(Modal::Changed { theirs: now });
            return;
        }
        let body = o.ed.text();
        let rel = o.rel.clone();
        let resolving = o.resolving.clone();
        let result = crate::index::update_note_checked(&p, &rel, expected, |n, _, _| {
            crate::project::attach::write_prose(n, &body, false)
        });
        match result {
            Ok((id, (), saved)) => {
                if let Some(o) = self.open.as_mut() {
                    o.base = saved;
                    o.ed.dirty = false;
                    o.outside = false;
                    o.resolving = None;
                }
                if let Ok(s) = crate::state::State::open(&p) {
                    let _ = s.record(crate::state::journal::Did::Write {
                        kind: rel.trim_end_matches(".md").to_string(),
                        id: id.clone(),
                        what: "changed by the user".into(),
                    });
                }
                crate::sync::trigger(&self.home);
                self.say(format!("saved {}", rel.trim_end_matches(".md")), false);
                // the other computer's copy is merged in now: taken out
                if let Some(copy) = resolving {
                    let ran =
                        data::pg(&self.exe, &self.home.root, Some(&p.name), &["rm", copy.trim_end_matches(".md")]);
                    self.say(
                        if ran.ok {
                            "saved; the other computer's copy is merged in and archived".to_string()
                        } else {
                            data::first(&ran.out)
                        },
                        !ran.ok,
                    );
                }
                self.reload();
            }
            Err(e) => {
                // The change may have arrived while waiting for the lock.
                // Review the fresh snapshot rather than applying the old
                // approval to it, and never clear this draft on error.
                if let Ok(latest) = read()
                    && latest != now
                {
                    self.modal = Some(Modal::Changed { theirs: latest });
                }
                self.say(format!("not saved: {e}. Draft kept."), true);
            }
        }
    }

    /// Merges what was changed here and outside since the note was opened
    /// (git merge-file: both changes kept, a clash marked).
    fn merge(&mut self, theirs: &str) {
        let Some(o) = self.open.as_mut() else { return };
        let base = crate::note::Note::parse(&o.base).body;
        let them = crate::note::Note::parse(theirs).body;
        let mine = o.ed.text();
        // a folder only this user can read, gone at the end
        let Ok(dir) = tempfile::tempdir() else {
            return self.say("could not merge (no temporary folder): reload or keep yours", true);
        };
        let (b, m, t) = (dir.path().join("base"), dir.path().join("mine"), dir.path().join("theirs"));
        let ok = crate::safe::write_plain(&b, base).is_ok()
            && crate::safe::write_plain(&m, &mine).is_ok()
            && crate::safe::write_plain(&t, them).is_ok();
        let out = ok.then(|| {
            std::process::Command::new("git")
                .args(["merge-file", "-p", "-L", "yours", "-L", "before", "-L", "outside"])
                .arg(&m)
                .arg(&b)
                .arg(&t)
                .output()
        });
        match out {
            // the number of clashes, at most 127; more is an error, with no text
            Some(Ok(o2)) if o2.status.code().is_some_and(|c| (0..=127).contains(&c)) => {
                let merged = String::from_utf8_lossy(&o2.stdout).to_string();
                let clashes = o2.status.code().unwrap_or(0);
                o.ed.insert_whole(&merged);
                o.base = theirs.to_string();
                o.outside = false;
                if clashes > 0 {
                    self.say(format!("merged: {clashes} place(s) changed on both sides are marked <<<<<<< — keep what is right, then Ctrl+S"), true);
                } else {
                    self.say("merged: both changes kept; Ctrl+S saves", false);
                }
            }
            _ => self.say("could not merge (git missing, or it refused the text): reload or keep yours", true),
        }
    }

    /// Closes the note shown (asks first when it has changes); the next tab
    /// is shown, or the sections when it was the last.
    pub fn close_note(&mut self, force: bool) {
        if !force && self.open.as_ref().is_some_and(|o| o.ed.dirty) {
            self.confirm(
                Confirm::CloseUnsaved,
                "Close without saving?",
                vec!["The changes since the last save are lost.".into()],
            );
            return;
        }
        let at = self.active_tab();
        self.open = None;
        if let Some(i) = at {
            self.tab_order.remove(i);
            if !self.tab_order.is_empty() {
                self.activate(i.min(self.tab_order.len() - 1));
            }
        }
        self.reload();
    }

    // ---------- windows ----------

    pub fn modal_key(&mut self, k: KeyEvent) {
        let Some(m) = self.modal.clone() else { return };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match m {
            Modal::Message { title, lines } if k.code == KeyCode::Char('c') => {
                self.clipboard_set(format!("{title}\n{}", lines.join("\n")));
                self.modal = None;
                self.say("copied", false);
            }
            Modal::Message { .. } => match k.code {
                KeyCode::Down => self.message_scroll = self.message_scroll.saturating_add(1),
                KeyCode::Up => self.message_scroll = self.message_scroll.saturating_sub(1),
                KeyCode::PageDown => self.message_scroll = self.message_scroll.saturating_add(10),
                KeyCode::PageUp => self.message_scroll = self.message_scroll.saturating_sub(10),
                KeyCode::Home => self.message_scroll = 0,
                KeyCode::End => self.message_scroll = usize::MAX,
                _ => self.modal = None,
            },
            Modal::Help => match k.code {
                KeyCode::Down | KeyCode::Char('j') => self.message_scroll = self.message_scroll.saturating_add(1),
                KeyCode::Up | KeyCode::Char('k') => self.message_scroll = self.message_scroll.saturating_sub(1),
                KeyCode::PageDown => self.message_scroll = self.message_scroll.saturating_add(10),
                KeyCode::PageUp => self.message_scroll = self.message_scroll.saturating_sub(10),
                KeyCode::Home => self.message_scroll = 0,
                KeyCode::End => self.message_scroll = usize::MAX,
                _ => self.modal = None,
            },
            Modal::Input { ask, title, mut text } => match k.code {
                KeyCode::Esc => self.modal = None,
                KeyCode::Enter => {
                    self.modal = None;
                    let literal = matches!(&ask, Ask::FileValue(edit) if edit.literal());
                    self.answer(ask, if literal { text } else { text.trim().to_string() });
                }
                KeyCode::Backspace => {
                    text.pop();
                    self.modal = Some(Modal::Input { ask, title, text });
                }
                KeyCode::Char('v') if ctrl => {
                    let t = self.clipboard_get();
                    text.push_str(t.lines().next().unwrap_or(""));
                    self.modal = Some(Modal::Input { ask, title, text });
                }
                KeyCode::Char(c) if !ctrl => {
                    text.push(c);
                    self.modal = Some(Modal::Input { ask, title, text });
                }
                _ => {}
            },
            Modal::Confirm { what, .. } => match k.code {
                KeyCode::Down => self.message_scroll = self.message_scroll.saturating_add(1),
                KeyCode::Up => self.message_scroll = self.message_scroll.saturating_sub(1),
                KeyCode::PageDown => self.message_scroll = self.message_scroll.saturating_add(8),
                KeyCode::PageUp => self.message_scroll = self.message_scroll.saturating_sub(8),
                KeyCode::Home => self.message_scroll = 0,
                KeyCode::End => self.message_scroll = usize::MAX,
                KeyCode::Char('y') | KeyCode::Enter => {
                    self.modal = None;
                    self.confirmed(what);
                }
                KeyCode::Char('n') | KeyCode::Esc => self.modal = None,
                _ => {}
            },
            Modal::Choose { title, lines, options, cur } => match k.code {
                KeyCode::Esc => self.modal = None,
                KeyCode::Left | KeyCode::Up | KeyCode::BackTab => {
                    self.modal = Some(Modal::Choose { title, lines, options, cur: cur.saturating_sub(1) })
                }
                KeyCode::Right | KeyCode::Down | KeyCode::Tab => {
                    let n = options.len().saturating_sub(1);
                    self.modal = Some(Modal::Choose { title, lines, options, cur: (cur + 1).min(n) })
                }
                KeyCode::Enter => {
                    self.modal = None;
                    if let Some((_, a)) = options.get(cur) {
                        self.act(a.clone());
                    }
                }
                KeyCode::Char(c @ '1'..='9') => {
                    let i = (c as u8 - b'1') as usize;
                    if let Some((_, a)) = options.get(i) {
                        self.modal = None;
                        self.act(a.clone());
                    }
                }
                _ => {}
            },
            Modal::Folders(p) => self.picker_key(*p, k),
            Modal::Changed { theirs } => match k.code {
                // gone from its place: there is nothing to join or to read again
                KeyCode::Char('m' | 'r') if theirs.is_none() => {
                    self.modal = None;
                    self.say(
                        "the note was moved or taken out meanwhile; Ctrl+S then k saves your text as a note here",
                        true,
                    );
                }
                KeyCode::Char('m') => {
                    self.modal = None;
                    self.merge(theirs.as_deref().unwrap_or_default());
                }
                KeyCode::Char('r') => {
                    self.modal = None;
                    if let Some(o) = self.open.as_mut() {
                        let theirs = theirs.unwrap_or_default();
                        let note = crate::note::Note::parse(&theirs);
                        o.ed = Editor::new(&note.body);
                        o.base = theirs;
                        o.outside = false;
                    }
                    self.say("reloaded: the note as it is now", false);
                }
                KeyCode::Char('k') => {
                    self.modal = None;
                    self.save_note(SaveBase::Reviewed(theirs.as_deref()));
                }
                KeyCode::Esc => self.modal = None,
                _ => {}
            },
            Modal::Palette { .. } | Modal::Pick { .. } | Modal::Search { .. } => self.finder_key(k),
            Modal::Settle { groups, at, cur } => self.settle_key(k.code, groups, at, cur),
        }
    }

    /// A typed answer.
    fn answer(&mut self, ask: Ask, text: String) {
        let name = self.project_name();
        let run = |app: &mut App, args: Vec<String>| -> bool {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let ran = data::pg(&app.exe, &app.home.root, name.as_deref(), &refs);
            app.say(data::first(&ran.out), !ran.ok);
            app.reload();
            ran.ok
        };
        if text.is_empty() && ask != Ask::UserQuery && !matches!(&ask, Ask::FileValue(_)) {
            return;
        }
        match ask {
            Ask::UserEdit(_) | Ask::UserQuery | Ask::UserDisplayName | Ask::UserNewTitle | Ask::UserNewBody(_) => {
                self.user_answer(ask, text);
            }
            Ask::FileValue(edit) => self.file_input(edit, text),
            Ask::FileFind(project) => self.find_file(&project, &text),
            Ask::Goal => {
                if let Some(n) = name.clone() {
                    // (=: a text may begin with a dash; what went wrong stays said)
                    if run(self, vec!["open".into(), n, format!("--goal={text}")]) {
                        self.say("goal saved", false);
                    }
                }
            }
            Ask::NewNote => {
                let rel = text.trim_matches('/').trim_end_matches(".md").to_string();
                let Some(p) = self.project.clone() else { return };
                if let Some(e) = rel.split('/').find_map(|part| crate::project::check_name(part).err()) {
                    return self.say(e.to_string(), true);
                }
                if let Err(e) = crate::safe::check_new(&p.dir, &format!("{rel}.md")) {
                    return self.say(e.to_string(), true);
                }
                match crate::index::update_note(&p, &format!("{rel}.md"), |n, exists, _| {
                    if !exists {
                        n.props.set_text("type", crate::note::Kind::Note.as_str());
                    }
                    Ok(())
                }) {
                    Ok((id, ())) => {
                        if let Ok(s) = crate::state::State::open(&p) {
                            let _ = s.record(crate::state::journal::Did::Write {
                                kind: rel.clone(),
                                id,
                                what: "created by the user".into(),
                            });
                        }
                        self.select_section(Section::Notes);
                        self.reveal(&format!("{rel}.md"));
                        self.open_note(&format!("{rel}.md"), false);
                    }
                    Err(e) => self.say(e.to_string(), true),
                }
            }
            Ask::NewFolder => {
                let Some(p) = self.project.clone() else { return };
                let f = text.trim_matches('/').to_string();
                if let Some(e) = f.split('/').find_map(|part| crate::project::check_name(part).err()) {
                    return self.say(e.to_string(), true);
                }
                let made = crate::safe::Inside::new(&p, &f)
                    .and_then(|at| crate::safe::check_new(&p.dir, &at.rel).map(|()| at.path))
                    .and_then(|path| crate::safe::create_dir(&path));
                match made {
                    Ok(()) => {
                        self.expanded.insert(format!("{f}/"));
                        self.reload();
                        self.say(format!("ok {f}/"), false);
                    }
                    Err(e) => self.say(e.to_string(), true),
                }
            }
            Ask::Move(from) => {
                if text != from && run(self, vec!["mv".into(), from.clone(), text.clone()]) {
                    self.follow_move(&from);
                }
            }
            Ask::NewProject => {
                if self.home.project(&text).is_some() {
                    return self.say(format!("project {text} is there already"), true);
                }
                match self.home.create_project(&text) {
                    Ok(p) => {
                        self.projects = data::projects(&self.home);
                        if let Some(i) = self.projects.iter().position(|r| r.name == p.name) {
                            self.choose_project(i);
                        }
                        self.say(format!("ok project {}", p.name), false);
                    }
                    Err(e) => self.say(e.to_string(), true),
                }
            }
            Ask::AddStep => {
                if let Some(n) = name.clone()
                    && run(self, vec!["open".into(), n, format!("--step={text}")])
                {
                    self.say("step added", false);
                }
            }
            Ask::EditStep(n) => {
                run(self, vec!["steps".into(), "--edit".into(), n.to_string(), "--".into(), text]);
            }
            Ask::Answer(n) => {
                run(self, vec!["write".into(), "--answer".into(), n.to_string(), "--".into(), text]);
            }
            Ask::Question => {
                run(self, vec!["write".into(), format!("--ask={text}")]);
            }
            Ask::Tell => {
                run(self, vec!["write".into(), format!("--tell={text}")]);
            }
            Ask::Attach => {
                // the path first, then the note it goes with
                self.pending_path = text;
                self.ask(Ask::AttachTo(String::new()), "With which note (folder/name)", "");
            }
            Ask::AttachTo(note) => {
                let (note, file) = if note.is_empty() {
                    // from the Files section: the path came first
                    (text.clone(), std::mem::take(&mut self.pending_path))
                } else {
                    (note, text.clone())
                };
                let paths =
                    super::panels::dropped_paths(&file).unwrap_or_else(|| vec![file.trim_matches('"').to_string()]);
                self.attach(&note, &paths);
            }
            Ask::NewRepo { moving } => self.new_repo(&text, moving),
            Ask::Place { kind, moving } => self.place_address(&kind, &text, moving),
            Ask::DavUser => {
                self.pending.user = text;
                self.ask(Ask::DavPassword, "Its password (an app password from its settings is best)", "");
            }
            Ask::DavPassword => {
                self.pending.password = text;
                let url = self.pending.target.get(1).cloned().unwrap_or_default();
                self.pick_dav(&url);
            }
            Ask::PickerFolder => {
                if let Some(p) = self.pending.picker.take() {
                    self.picker_made(*p, &text, false);
                }
            }
            Ask::BackupFolder => {
                self.pending.folder = text;
                self.choose(
                    "Put the .env files (keys) into the backup too?",
                    vec!["Without them the backup holds no keys; with them, keep it somewhere safe.".into()],
                    vec![("No (recommended)", Act::BackupEnv(false)), ("Yes, the keys go too", Act::BackupEnv(true))],
                );
            }
            Ask::DailyFolder => {
                self.pending.folder = text;
                self.choose(
                    "Put the .env files (keys) into the daily backups too?",
                    vec!["Without them the backups hold no keys.".into()],
                    vec![("No (recommended)", Act::DailyEnv(false)), ("Yes, the keys go too", Act::DailyEnv(true))],
                );
            }
            Ask::RestorePath => self.act(Act::RestoreFrom(text.trim_matches('"').to_string())),
        }
    }

    /// Review the whole batch before exposing a single attachment on its note.
    pub fn attach(&mut self, note: &str, paths: &[String]) {
        // A parked tab can belong to a project other than the active library.
        let name = self.open.as_ref().map(|o| o.project.clone()).or_else(|| self.project_name());
        // a note open with changes: saved first, the card comes after
        if self.open.as_ref().is_some_and(|o| o.ed.dirty) {
            self.save_note(SaveBase::Opened);
            if self.open.as_ref().is_some_and(|o| o.ed.dirty) {
                return; // save rejected or a conflict must be resolved
            }
        }
        let Some(project) = name.as_ref().and_then(|n| self.home.project(n)) else { return };
        const REVIEW: &str = "Reviewing selected files…";
        if self.jobs.iter().any(|j| j.what == REVIEW) {
            self.say("A file review is already running", false);
            return;
        }
        let batch = Batch {
            project: project.name.clone(),
            note: note.into(),
            paths: paths.iter().map(PathBuf::from).collect(),
            section: self.section,
            open: self.open.as_ref().map(|o| o.rel.clone()),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let review =
                crate::project::assets::preview_import(&project, &batch.note, &batch.paths).map_err(|e| e.to_string());
            let _ = tx.send(JobDone::FileReview(batch, review));
        });
        self.jobs.push(Job { what: REVIEW.into(), rx, started: Instant::now() });
    }

    fn batch_is_current(&self, b: &Batch) -> bool {
        let name = self.open.as_ref().map(|o| o.project.clone()).or_else(|| self.project_name());
        name.as_deref() == Some(b.project.as_str())
            && self.section == b.section
            && self.open.as_ref().map(|o| o.rel.as_str()) == b.open.as_deref()
    }

    pub(super) fn file_reviewed(&mut self, b: Batch, review: Result<(String, Vec<String>), String>) {
        if !self.batch_is_current(&b) || self.modal.is_some() || self.open.as_ref().is_some_and(|o| o.ed.dirty) {
            return;
        }
        match review {
            Ok((receipt, preview)) => {
                let mut lines = vec![
                    format!(
                        "Project: {} · note: {}",
                        super::file_actions::visible(&b.project, 80),
                        super::file_actions::visible(&b.note, 160)
                    ),
                    "Review with ↑ / ↓. Esc cancels; changed inputs are never substituted.".into(),
                ];
                lines.extend(preview.iter().map(|s| super::file_actions::visible(s, 1024)));
                self.confirm(Confirm::FileBatch(b, receipt), "Keep these files?", lines);
            }
            Err(e) => self.say(super::file_actions::visible(&e, 256), true),
        }
    }

    fn commit_batch(&mut self, b: Batch, receipt: String) {
        if !self.batch_is_current(&b) || self.open.as_ref().is_some_and(|o| o.ed.dirty) {
            self.say("Project or draft changed; review the import again", true);
            return;
        }
        let Some(project) = self.home.project(&b.project) else { return };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = crate::project::assets::apply_import(&project, &b.note, &b.paths, &receipt)
                .map(|rs| rs.len())
                .map_err(|e| e.to_string());
            let _ = tx.send(JobDone::FileApplied(b, result));
        });
        self.jobs.push(Job { what: "Keeping selected files…".into(), rx, started: Instant::now() });
    }

    pub(super) fn file_applied(&mut self, b: Batch, result: Result<usize, String>) {
        if !self.batch_is_current(&b) {
            return;
        }
        match result {
            Ok(count) => self.say(format!("{count} file(s) linked to the note"), false),
            Err(e) => {
                self.say(super::file_actions::visible(&e, 256), true);
                return;
            }
        }
        let name = Some(b.project);
        if let Some((rel, reading)) = self.open.as_ref().map(|o| (o.rel.clone(), o.reading)) {
            // read again with its new card
            let text = name
                .as_deref()
                .and_then(|n| self.home.project(n))
                .and_then(|p| crate::project::files::read_text(&p.dir.join(&rel)).ok());
            if let Some(text) = text
                && let Some(o) = self.open.as_mut()
                && !o.ed.dirty
            {
                o.ed = Editor::new(&crate::note::Note::parse(&text).body);
                o.base = text;
                o.reading = reading;
            }
        }
        self.reload();
    }

    fn confirmed(&mut self, what: Confirm) {
        let pg = |args: &[&str]| Act::Pg {
            args: args.iter().map(|s| s.to_string()).collect(),
            project: true,
            then: Then::Status,
        };
        match what {
            Confirm::FileChange(edit, text) => self.apply_file_input(edit, &text),
            Confirm::FileBatch(b, receipt) => self.commit_batch(b, receipt),
            // (with its .md or '/': a note and a folder may share a name)
            Confirm::Archive(rel) => self.act(pg(&["rm", &rel])),
            Confirm::DropStep(n) => self.act(pg(&["steps", "--drop", &n.to_string()])),
            Confirm::CloseUnsaved => self.close_note(true),
            Confirm::QuitUnsaved => {
                // the changes are let go: nothing open is kept
                self.open = None;
                self.tabs.clear();
                self.quit = true;
            }
            Confirm::FilesOn => self.act(Act::Pg {
                args: vec!["sync".into(), "files".into(), "on".into()],
                project: false,
                then: Then::Status,
            }),
            Confirm::Undo(n) => self.act(pg(&["undo", "--event", &n.to_string()])),
            Confirm::MoveInto(from, folder) => {
                let name = from.trim_end_matches('/').trim_end_matches(".md");
                let leaf = name.rsplit('/').next().unwrap_or(name);
                let to = format!("{}{leaf}", folder);
                self.act(pg(&["mv", name, &to]));
            }
            Confirm::Disconnect => self.act(Act::Pg {
                args: vec!["sync".into(), "disconnect".into()],
                project: false,
                then: Then::Message("Sync".into()),
            }),
        }
    }

    // ---------- the mouse ----------

    pub fn mouse(&mut self, m: MouseEvent) {
        let (x, y) = (m.column, m.row);
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, _)| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height)
            .cloned();
        match m.kind {
            MouseEventKind::Moved => self.hover = Some((x, y)),
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let down = m.kind == MouseEventKind::ScrollDown;
                self.hover = Some((x, y));
                if self.modal.is_some() {
                    self.modal_key(KeyEvent::new(if down { KeyCode::Down } else { KeyCode::Up }, KeyModifiers::NONE));
                } else if let Some(o) = self.open.as_mut() {
                    o.ed.manual_scroll = true;
                    o.ed.scroll = if down { o.ed.scroll.saturating_add(3) } else { o.ed.scroll.saturating_sub(3) };
                } else if matches!(hit, Some((_, Hit::Preview))) {
                    self.preview_scroll =
                        if down { self.preview_scroll + 3 } else { self.preview_scroll.saturating_sub(3) };
                } else {
                    self.focus = Focus::Main;
                    self.move_cur(if down { 1 } else { -1 });
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let double =
                    self.last_click.is_some_and(|(t, lx, ly)| t.elapsed().as_millis() < 450 && lx == x && ly == y);
                self.last_click = Some((Instant::now(), x, y));
                let Some((rect, h)) = hit else { return };
                match h {
                    Hit::Group(i) if self.modal.is_none() => {
                        self.park();
                        if tab_of(self.section) == i {
                            self.go(self.section);
                        } else {
                            self.go_tab(i);
                        }
                    }
                    Hit::Section(i) if self.modal.is_none() => {
                        // the note shown goes behind its tab
                        self.park();
                        self.go(SECTIONS[i].0);
                    }
                    Hit::Split(which) if self.modal.is_none() => {
                        if let Some((_, area)) = self.split_areas.iter().find(|(w, _)| *w == which) {
                            self.resizing = Some((which, *area));
                        }
                    }
                    Hit::Tab(i) if self.modal.is_none() => self.activate(i),
                    Hit::TabClose(i) if self.modal.is_none() => self.close_tab(i),
                    Hit::Row(i) if self.modal.is_none() && self.open.is_some() && self.section == Section::Notes => {
                        // The rail switches notes without discarding edits. Do
                        // not send the click to the editor as a keystroke.
                        let Some(row) = self.tree.get(i).cloned() else { return };
                        self.set_cur(i);
                        if row.folder {
                            if !self.expanded.remove(&row.rel) {
                                self.expanded.insert(row.rel);
                            }
                            self.reload_tree();
                        } else if row.conflict {
                            self.park();
                            self.resolve(&row.rel);
                        } else {
                            self.open_note(&row.rel, self.open.as_ref().is_some_and(|o| o.reading));
                        }
                    }
                    Hit::Row(i) if self.modal.is_none() && self.open.is_none() => {
                        self.focus = Focus::Main;
                        if !self.acts(i) {
                            return;
                        }
                        self.set_cur(i);
                        if self.section == Section::Notes {
                            self.drag_from = Some(i);
                            self.drag_over = None;
                        }
                        if double {
                            self.drag_from = None;
                            self.section_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                    }
                    Hit::Row(i) => match self.modal.clone() {
                        Some(Modal::Settle { groups, at, .. }) => {
                            self.settle_key(KeyCode::Char(' '), groups, at, i);
                        }
                        Some(Modal::Palette { text, items, .. }) => {
                            self.modal = Some(Modal::Palette { text, items, cur: i });
                            self.modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                        Some(Modal::Pick { title, text, all, .. }) => {
                            self.modal = Some(Modal::Pick { title, text, all, cur: i });
                            self.modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                        Some(Modal::Search { text, results, note, .. }) => {
                            self.modal = Some(Modal::Search { text, results, note, cur: i });
                            self.modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                        _ => {}
                    },
                    Hit::Editor => {
                        let width = rect.width as usize;
                        if let Some(o) = self.open.as_mut()
                            && !o.reading
                        {
                            let rows = o.ed.rows(width);
                            let at = o.ed.place(&rows, o.ed.scroll + (y - rect.y) as usize, (x - rect.x) as usize);
                            let shift = m.modifiers.contains(KeyModifiers::SHIFT);
                            if double {
                                o.ed.select_word(at);
                            } else {
                                o.ed.click(at, shift);
                                self.dragging = true;
                            }
                        }
                    }
                    Hit::Button(b) => self.button(&b),
                    Hit::ModalButton(i) => match self.modal.clone() {
                        Some(Modal::Choose { title, lines, options, .. }) => {
                            self.modal = Some(Modal::Choose { title, lines, options, cur: i });
                            self.modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                        Some(Modal::Folders(mut p)) => {
                            p.cur = i;
                            self.modal = Some(Modal::Folders(p));
                            self.modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                        _ => {
                            let key = match (&self.modal, i) {
                                (Some(Modal::Confirm { .. }), 0) => 'y',
                                (Some(Modal::Confirm { .. }), _) => 'n',
                                (Some(Modal::Changed { .. }), 0) => 'm',
                                (Some(Modal::Changed { .. }), 1) => 'r',
                                (Some(Modal::Changed { .. }), 2) => 'k',
                                _ => '\u{1b}',
                            };
                            let code = if key == '\u{1b}' { KeyCode::Esc } else { KeyCode::Char(key) };
                            self.modal_key(KeyEvent::new(code, KeyModifiers::NONE));
                        }
                    },
                    _ => {}
                }
            }
            // a pane's edge dragged: its share of the width follows the mouse
            MouseEventKind::Drag(MouseButton::Left) if self.resizing.is_some() => {
                if let Some((which, area)) = self.resizing {
                    let pct = ((x.saturating_sub(area.x) as u32 * 100) / area.width.max(1) as u32).clamp(20, 80) as u16;
                    match which {
                        Split::Notes => self.notes_split = pct,
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.dragging => {
                let area = self.ed_area;
                if let Some(o) = self.open.as_mut() {
                    let rows = o.ed.rows(area.width as usize);
                    let vy = y.clamp(area.y, area.y + area.height.saturating_sub(1)) - area.y;
                    let vx = x.saturating_sub(area.x);
                    let at = o.ed.place(&rows, o.ed.scroll + vy as usize, vx as usize);
                    o.ed.click(at, true);
                }
            }
            // a note dragged in the tree: the row under it is where it goes
            MouseEventKind::Drag(MouseButton::Left) if self.drag_from.is_some() => {
                self.hover = Some((x, y));
                if let Some((_, Hit::Row(j))) = hit {
                    self.drag_over = Some(j);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.dragging = false;
                // the widths kept for the next time (config.toml's [screen])
                if let Some((which, _)) = self.resizing.take() {
                    let _ = crate::settings::Settings::edit(&self.home, |s| match which {
                        Split::Notes => s.notes_split = self.notes_split,
                    });
                }
                if let (Some(from), Some(over)) = (self.drag_from.take(), self.drag_over.take()) {
                    self.dropped_on(from, over);
                }
            }
            _ => {}
        }
    }

    /// A row of the tree dropped on another: into that folder (or the
    /// folder of that note).
    fn dropped_on(&mut self, from: usize, over: usize) {
        if from == over || self.section != Section::Notes {
            return;
        }
        let (Some(a), Some(b)) = (self.tree.get(from).cloned(), self.tree.get(over).cloned()) else { return };
        let folder = if b.folder { b.rel.clone() } else { parent(&b.rel) };
        let name = a.rel.trim_end_matches('/');
        // into itself, or where it already is
        if folder.starts_with(&a.rel) || parent(name) == folder {
            return;
        }
        let shown = if folder.is_empty() { "the top of the project".to_string() } else { folder.clone() };
        self.confirm(
            Confirm::MoveInto(a.rel.clone(), folder),
            &format!("Move {} into {shown}?", name.trim_end_matches(".md")),
            vec!["Links to it are changed to its new place (pg mv).".into()],
        );
    }

    /// A button of a toolbar or the header.
    fn button(&mut self, b: &str) {
        let key = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        match b {
            "notebook-new" => self.new_in_library(false),
            "notebook-folder" => self.new_in_library(true),
            "notebook-open" => self.section_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            "notebook-read" => self.section_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)),
            "notebook-links" => self.section_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE)),
            "notebook-attach" => self.section_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)),
            "save" => self.save_note(SaveBase::Opened),
            "close" => self.close_note(false),
            "find" => self.editor_key(key('f')),
            "date" => self.editor_key(key('d')),
            "table" => self.editor_key(key('t')),
            "todo" => self.editor_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)),
            "attach" => self.editor_key(key('o')),
            "read" | "edit" => {
                if let Some(o) = self.open.as_mut() {
                    o.reading = !o.reading;
                }
            }
            "new" => self.section_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)),
            "search" => self.search(""),
            "page-user-find" | "page-user-add" => {
                self.focus = Focus::Main;
                self.user_key(if b == "page-user-find" { '/' } else { 'n' }, self.cur());
            }
            "page-plan" => self.go(Section::Plan),
            "page-refresh" => self.reload(),
            "page-step" => self.section_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)),
            "palette" => self.palette(),
            "help" => self.modal = Some(Modal::Help),
            "quit" => self.quit = true,
            "sync" => self.go(Section::Sync),
            _ => {}
        }
    }
}

/// The folder a note is in, with '/' ("" at the top).
pub fn parent(rel: &str) -> String {
    rel.trim_end_matches('/').rsplit_once('/').map(|(f, _)| format!("{f}/")).unwrap_or_default()
}

#[derive(Clone, Debug)]
pub enum PlanRow {
    Goal(String),
    /// A version's heading: its name, its steps done and all of them.
    Version(String, usize, usize),
    /// A heading of the rows below it (other steps, questions, handoffs).
    Title(String),
    /// The steps left for later, or the ones done: folded into this row
    /// (how many; open or not), Enter shows them.
    Fold(FoldOf, usize, bool),
    Step(usize, crate::project::plan::Step),
    Question(usize, crate::project::plan::Question),
    Handoff(crate::project::plan::Handoff),
}

/// A line of the Activity section: a day's heading, or rows of the
/// activity (one, or several alike in a run: "ran …" five times).
#[derive(Clone, Debug, PartialEq)]
pub enum ActLine {
    Day(String),
    Row { first: usize, count: usize },
}

/// What rows of the activity are alike by: "ran", "added a step", "wrote
/// decision"; None for a row never folded with others.
fn act_kind(what: &str) -> Option<String> {
    if what.starts_with("ran ") {
        return Some("ran".into());
    }
    if what.starts_with("added a step") {
        return Some("added a step".into());
    }
    if let Some(rest) = what.strip_prefix("wrote ") {
        return rest.split_whitespace().next().map(|k| format!("wrote {k}"));
    }
    None
}

/// "Today", "Yesterday" or the date.
fn day_label(at: i64, now: i64) -> String {
    let d = crate::output::date(at);
    if d == crate::output::date(now) {
        "Today".into()
    } else if d == crate::output::date(now - 86_400) {
        "Yesterday".into()
    } else {
        d
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FoldOf {
    Later,
    Done,
}

impl PlanRow {
    /// Whether anything is done on the row (headings are passed over).
    pub fn acts(&self) -> bool {
        !matches!(self, PlanRow::Version(..) | PlanRow::Title(_))
    }
}

impl Editor {
    /// The whole text replaced (a merge), as one step to undo.
    pub fn insert_whole(&mut self, text: &str) {
        self.select_all();
        self.insert(text);
        self.click(Pos::default(), false);
    }
}
