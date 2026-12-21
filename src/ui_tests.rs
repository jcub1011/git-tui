//! End-to-end UI tests: drive the real App with synthetic input and render into a TestBackend.

use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::app::App;
use crate::app::modal::Modal;
use crate::event::AppEvent;
use crate::git::cli::{self, GitCmd};
use crate::ui::hit::Hit;

fn git(dir: &Path, args: &[&str]) {
    let out = cli::run(&GitCmd::new(dir, args.iter().copied())).unwrap();
    assert!(out.success, "git {args:?}: {}", out.combined());
}

fn setup_repo(dir: &Path) {
    for (k, v) in
        [("user.name", "T"), ("user.email", "t@e.com"), ("commit.gpgsign", "false"), ("core.autocrlf", "false")]
    {
        git(dir, &["config", k, v]);
    }
}

static FRAME: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A terminal color as CSS, for the HTML frame dump; `None` means the terminal default.
fn css_color(c: ratatui::style::Color) -> Option<String> {
    use ratatui::style::Color as C;
    const BASE: [u32; 16] = [
        0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xc0c0c0, 0x808080, 0xff0000, 0x00ff00,
        0xffff00, 0x0000ff, 0xff00ff, 0x00ffff, 0xffffff,
    ];
    let hex = match c {
        C::Reset => return None,
        C::Rgb(r, g, b) => (r as u32) << 16 | (g as u32) << 8 | b as u32,
        C::Indexed(i) if i < 16 => BASE[i as usize],
        C::Indexed(i) if i >= 232 => {
            let v = 8 + 10 * (i as u32 - 232);
            v << 16 | v << 8 | v
        }
        C::Indexed(i) => {
            let i = i as u32 - 16;
            let s = |v: u32| if v == 0 { 0 } else { 55 + 40 * v };
            s(i / 36) << 16 | s(i / 6 % 6) << 8 | s(i % 6)
        }
        C::Black => BASE[0],
        C::Red => BASE[1],
        C::Green => BASE[2],
        C::Yellow => BASE[3],
        C::Blue => BASE[4],
        C::Magenta => BASE[5],
        C::Cyan => BASE[6],
        C::Gray => BASE[7],
        C::DarkGray => BASE[8],
        C::LightRed => BASE[9],
        C::LightGreen => BASE[10],
        C::LightYellow => BASE[11],
        C::LightBlue => BASE[12],
        C::LightMagenta => BASE[13],
        C::LightCyan => BASE[14],
        C::White => BASE[15],
    };
    Some(format!("#{hex:06x}"))
}

fn buffer_html(buf: &ratatui::buffer::Buffer) -> String {
    use ratatui::style::Modifier;
    let mut out = String::from(
        "<!doctype html><meta charset=utf-8><body style='margin:0;background:#12151d'><pre style=\"margin:0;\
         padding:8px;font:14px/1.25 'Cascadia Mono',Consolas,monospace;color:#c5cede\">",
    );
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let c = &buf[(x, y)];
            let mut css = String::new();
            if let Some(fg) = css_color(c.fg) {
                css += &format!("color:{fg};");
            }
            if let Some(bg) = css_color(c.bg) {
                css += &format!("background:{bg};");
            }
            if c.modifier.contains(Modifier::BOLD) {
                css += "font-weight:bold;";
            }
            if c.modifier.contains(Modifier::ITALIC) {
                css += "font-style:italic;";
            }
            if c.modifier.contains(Modifier::UNDERLINED) {
                css += "text-decoration:underline;";
            }
            if c.modifier.contains(Modifier::CROSSED_OUT) {
                css += "text-decoration:line-through;";
            }
            let sym = match c.symbol() {
                "<" => "&lt;",
                ">" => "&gt;",
                "&" => "&amp;",
                s => s,
            };
            if css.is_empty() {
                out += sym;
            } else {
                out += &format!("<span style=\"{css}\">{sym}</span>");
            }
        }
        out.push('\n');
    }
    out + "</pre>"
}

struct Harness {
    app: App,
    rx: Receiver<AppEvent>,
    term: Terminal<TestBackend>,
}

impl Harness {
    fn new(config: &Path) -> Self {
        let mut h = Self::unsettled(config);
        h.settle();
        h
    }

    /// Start the app without handling any background results yet. The disk cache lives next
    /// to the config, so each test has its own.
    fn unsettled(config: &Path) -> Self {
        let (tx, rx) = mpsc::channel();
        let cache = config.parent().unwrap().join("cache");
        let app = App::new(config.to_path_buf(), Some(cache), tx);
        let term = Terminal::new(TestBackend::new(170, 48)).unwrap();
        Self { app, rx, term }
    }

    /// Process events until nothing has arrived for a while and no ops are running.
    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match self.rx.recv_timeout(Duration::from_millis(400)) {
                Ok(ev) => {
                    // Ignore file-watcher noise so tests are deterministic.
                    if !matches!(ev, AppEvent::FsChanged(_)) {
                        self.app.handle_event(ev);
                    }
                }
                Err(_) if self.app.running.is_empty() => break,
                Err(_) => {}
            }
            assert!(Instant::now() < deadline, "app did not settle");
        }
        self.draw();
    }

    fn draw(&mut self) -> String {
        let app = &mut self.app;
        self.term.draw(|f| crate::ui::draw(app, f)).unwrap();
        let buf = self.term.backend().buffer().clone();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf[(x, y)].symbol());
            }
            s.push('\n');
        }
        // Set GIT_TUI_DUMP=<file> to append every rendered frame for visual inspection.
        if let Ok(p) = std::env::var("GIT_TUI_DUMP") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "{s}\n{}", "=".repeat(170));
            }
        }
        // Set GIT_TUI_HTML=<dir> to write every frame as a colored HTML page (frame-NNNN.html).
        if let Ok(dir) = std::env::var("GIT_TUI_HTML") {
            let n = FRAME.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(Path::new(&dir).join(format!("frame-{n:04}.html")), buffer_html(&buf));
        }
        s
    }

    fn key(&mut self, code: KeyCode) {
        self.key_mod(code, KeyModifiers::NONE);
    }

    fn key_mod(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.app.handle_event(AppEvent::Input(Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        })));
        self.draw();
    }

    fn click_hit(&mut self, hit: Hit, button: MouseButton) {
        let r = self.app.hits.rect_of(hit).unwrap_or_else(|| panic!("{hit:?} not on screen"));
        let ev =
            MouseEvent { kind: MouseEventKind::Down(button), column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE };
        self.app.handle_event(AppEvent::Input(Event::Mouse(ev)));
        let up = MouseEvent { kind: MouseEventKind::Up(button), ..ev };
        self.app.handle_event(AppEvent::Input(Event::Mouse(up)));
        self.draw();
    }
}

#[test]
fn full_workflow_through_the_ui() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let bare = root.join("Widget.git");
    git(root, &["init", "-q", "--bare", "-b", "main", &bare.to_string_lossy()]);
    let seed = root.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    setup_repo(&seed);
    std::fs::write(seed.join("app.txt"), "alpha\nbeta\ngamma\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "Initial widget"]);
    git(&seed, &["push", "-q", &bare.to_string_lossy(), "main"]);

    let clones = root.join("clones");
    std::fs::create_dir_all(&clones).unwrap();
    for name in ["widget-main", "widget-2"] {
        git(&clones, &["clone", "-q", &bare.to_string_lossy(), name]);
        setup_repo(&clones.join(name));
        git(&clones.join(name), &["reset", "-q", "--hard"]);
    }
    let a = crate::workspace::registry::normalize_path(&clones.join("widget-main"));
    let b = crate::workspace::registry::normalize_path(&clones.join("widget-2"));
    std::fs::write(a.join("app.txt"), "alpha\nBETA\ngamma\ndelta\n").unwrap();

    // Register both clones in a fresh config.
    let config_path = root.join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &a).unwrap();
    crate::workspace::registry::add(&mut cfg, &b).unwrap();
    cfg.save(&config_path).unwrap();

    let mut h = Harness::new(&config_path);
    let screen = h.draw();
    assert!(screen.contains("Widget"), "group header missing:\n{screen}");
    assert!(screen.contains("widget-main") && screen.contains("widget-2"), "{screen}");
    assert!(screen.contains('*'), "dirty badge missing:\n{screen}");

    // Double-click the first clone (sorted: widget-2, widget-main) to open widget-main.
    let row = h
        .app
        .tree_rows
        .iter()
        .position(
            |r| matches!(r, crate::workspace::tree::TreeRow::Clone { entry, .. } if h.app.entries[*entry].path == a),
        )
        .unwrap();
    h.click_hit(Hit::TreeRow(row), MouseButton::Left);
    h.click_hit(Hit::TreeRow(row), MouseButton::Left);
    h.settle();
    let screen = h.draw();
    assert!(screen.contains("Initial widget"), "commit missing:\n{screen}");
    assert!(screen.contains("WIP"), "WIP row missing:\n{screen}");
    assert!(screen.contains("Unstaged"), "{screen}");
    assert!(screen.contains("[main]"), "branch label missing:\n{screen}");

    // Click the changed file: the diff opens.
    let file_row = {
        let v = h.app.view.as_ref().unwrap();
        v.detail_rows
            .iter()
            .position(|r| matches!(r, crate::app::view::DetailRow::File(crate::app::view::FileSection::Unstaged, _)))
            .unwrap()
    };
    h.click_hit(Hit::DetailRow(file_row), MouseButton::Left);
    h.settle();
    let screen = h.draw();
    assert!(screen.contains("BETA") && screen.contains("delta"), "diff missing:\n{screen}");

    // Keyboard: move to the "+delta" line and stage just that line.
    h.app.focus = crate::ui::hit::Pane::Diff;
    let target = {
        let d = h.app.view.as_ref().unwrap().diff.as_ref().unwrap();
        let diff = d.diff.as_ref().unwrap();
        d.rows
            .iter()
            .position(
                |r| matches!(r, crate::app::view::DiffRow::Line(hh, l) if diff.hunks[*hh].lines[*l].text == "delta"),
            )
            .unwrap()
    };
    h.app.view.as_mut().unwrap().diff.as_mut().unwrap().list.sel = target;
    h.key(KeyCode::Char(' '));
    h.settle();
    let out = cli::run(&GitCmd::new(&a, ["show", ":app.txt"])).unwrap();
    assert_eq!(out.stdout, "alpha\nbeta\ngamma\ndelta\n");
    assert_eq!(h.app.view.as_ref().unwrap().status.staged.len(), 1);

    // Write a message and commit with Ctrl+S.
    h.key(KeyCode::Char('c'));
    assert_eq!(h.app.focus, crate::ui::hit::Pane::Message);
    for ch in "Add delta".chars() {
        h.key(KeyCode::Char(ch));
    }
    h.key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL);
    h.settle();
    let screen = h.draw();
    assert!(screen.contains("Add delta"), "new commit missing:\n{screen}");
    assert!(h.app.view.as_ref().unwrap().message.is_blank());

    // Right-click a commit: the context menu offers history operations.
    let v = h.app.view.as_ref().unwrap();
    let commit_row = usize::from(v.has_wip_row()) + 1;
    h.click_hit(Hit::GraphRow(commit_row), MouseButton::Right);
    let screen = h.draw();
    assert!(
        screen.contains("Cherry-Pick") && screen.contains("Revert") && screen.contains("Reset main to Here"),
        "{screen}"
    );
    h.key(KeyCode::Esc);
    assert!(h.app.modals.is_empty());

    // Remove the second clone from the list: files stay.
    let row_b = h
        .app
        .tree_rows
        .iter()
        .position(
            |r| matches!(r, crate::workspace::tree::TreeRow::Clone { entry, .. } if h.app.entries[*entry].path == b),
        )
        .unwrap();
    h.app.focus = crate::ui::hit::Pane::Repos;
    h.app.tree_list.sel = row_b;
    h.key(KeyCode::Char('x'));
    assert!(matches!(h.app.modals.last(), Some(Modal::Confirm(_))));
    h.key(KeyCode::Enter);
    assert!(b.exists());
    assert!(!h.app.entries.iter().any(|e| e.path == b));

    // Add it back via the Add Existing form, then delete it from disk with typed confirmation.
    h.key(KeyCode::Char('a'));
    if let Some(Modal::Form(f)) = h.app.modals.last_mut() {
        f.fields[0].input.set(b.display().to_string());
    } else {
        panic!("form expected");
    }
    h.key(KeyCode::Enter);
    h.settle();
    assert!(h.app.entries.iter().any(|e| e.path == b));
    let row_b = h
        .app
        .tree_rows
        .iter()
        .position(
            |r| matches!(r, crate::workspace::tree::TreeRow::Clone { entry, .. } if h.app.entries[*entry].path == b),
        )
        .unwrap();
    h.app.tree_list.sel = row_b;
    h.key(KeyCode::Char('D'));
    h.settle();
    let screen = h.draw();
    assert!(screen.contains("Type the folder name"), "{screen}");
    h.key(KeyCode::Enter); // not typed yet: stays open
    assert!(matches!(h.app.modals.last(), Some(Modal::Confirm(_))));
    for ch in "widget-2".chars() {
        h.key(KeyCode::Char(ch));
    }
    h.key(KeyCode::Enter);
    h.settle();
    assert!(!b.exists(), "folder should be deleted");
    assert!(!h.app.entries.iter().any(|e| e.path == b));

    // The registry on disk reflects the removal.
    let saved = crate::config::Config::load(&config_path).unwrap();
    assert_eq!(saved.repos.len(), 1);
}

#[test]
fn watcher_refreshes_and_open_repo_can_be_deleted() {
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("solo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let repo = crate::workspace::registry::normalize_path(&repo);

    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();

    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();
    assert!(h.app.view.as_ref().unwrap().status.is_clean());

    // An external edit is picked up by the file watcher without any input.
    std::fs::write(repo.join("b.txt"), "new\n").unwrap();
    // Wait for both: a late refresh from opening the repo can show b.txt before the watcher's
    // event arrives, so seeing the file alone does not prove the watcher works.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut saw_fs_event = false;
    while Instant::now() < deadline {
        if let Ok(ev) = h.rx.recv_timeout(Duration::from_millis(200)) {
            saw_fs_event |= matches!(ev, AppEvent::FsChanged(_));
            h.app.handle_event(ev);
        }
        let shows = h.app.view.as_ref().is_some_and(|v| v.status.unstaged.iter().any(|f| f.path == "b.txt"));
        if saw_fs_event && shows {
            break;
        }
    }
    assert!(saw_fs_event, "no file-watcher event arrived");
    assert!(h.app.view.as_ref().unwrap().status.unstaged.iter().any(|f| f.path == "b.txt"));

    // Delete the repo that is currently open: its handles must be released first.
    h.app.dispatch(crate::app::actions::Action::DeleteRepo { path: repo.clone(), worktree_of: None });
    assert!(h.app.view.is_none(), "deleting the open repo closes it");
    h.settle();
    assert!(!repo.exists(), "folder should be gone");
    assert!(h.app.entries.is_empty());
}

#[test]
fn mouse_drag_resizes_panes_and_selects_diff_lines() {
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("drag");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    std::fs::write(repo.join("f.txt"), "1\n2\n3\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    std::fs::write(repo.join("f.txt"), "1\nA\nB\nC\n3\n").unwrap();
    let repo = crate::workspace::registry::normalize_path(&repo);

    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();

    let mouse = |h: &mut Harness, kind: MouseEventKind, x: u16, y: u16| {
        h.app.handle_event(AppEvent::Input(Event::Mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        })));
        h.draw();
    };

    // Drag the Repos pane's right border 10 columns to the right.
    let before = h.app.config.ui.repo_width;
    let r = h.app.hits.rect_of(Hit::Splitter(crate::ui::hit::Split::Repos)).unwrap();
    mouse(&mut h, MouseEventKind::Down(MouseButton::Left), r.x, r.y + 2);
    mouse(&mut h, MouseEventKind::Drag(MouseButton::Left), r.x + 10, r.y + 2);
    mouse(&mut h, MouseEventKind::Up(MouseButton::Left), r.x + 10, r.y + 2);
    assert_eq!(h.app.config.ui.repo_width, before + 10);
    // The new width is persisted.
    assert_eq!(crate::config::Config::load(&config_path).unwrap().ui.repo_width, before + 10);

    // Open the file's diff and drag-select the three added lines, then stage them.
    let row = h
        .app
        .view
        .as_ref()
        .unwrap()
        .detail_rows
        .iter()
        .position(|r| matches!(r, crate::app::view::DetailRow::File(..)))
        .unwrap();
    h.click_hit(Hit::DetailRow(row), MouseButton::Left);
    h.settle();
    let (first, last) = {
        let d = h.app.view.as_ref().unwrap().diff.as_ref().unwrap();
        let diff = d.diff.as_ref().unwrap();
        let idx = |t: &str| {
            d.rows
                .iter()
                .position(|r| matches!(r, crate::app::view::DiffRow::Line(a, b) if diff.hunks[*a].lines[*b].text == t))
                .unwrap()
        };
        (idx("A"), idx("C"))
    };
    let r1 = h.app.hits.rect_of(Hit::DiffRow(first)).unwrap();
    let r2 = h.app.hits.rect_of(Hit::DiffRow(last)).unwrap();
    mouse(&mut h, MouseEventKind::Down(MouseButton::Left), r1.x + 5, r1.y);
    mouse(&mut h, MouseEventKind::Drag(MouseButton::Left), r2.x + 5, r2.y);
    mouse(&mut h, MouseEventKind::Up(MouseButton::Left), r2.x + 5, r2.y);
    let sel = h.app.view.as_ref().unwrap().diff.as_ref().unwrap().selection();
    assert_eq!(sel.len(), 3, "{sel:?}");
    let screen = h.draw();
    assert!(screen.contains("Stage Lines"), "{screen}");
    h.click_hit(Hit::Button(crate::ui::hit::Button::DiffApplyLines), MouseButton::Left);
    h.settle();
    let out = cli::run(&GitCmd::new(&repo, ["show", ":f.txt"])).unwrap();
    assert_eq!(out.stdout, "1\n2\nA\nB\nC\n3\n");
}

fn az_repo(project: &str, name: &str, size: u64) -> crate::azure::AzRepo {
    crate::azure::AzRepo {
        org: "contoso".into(),
        project: project.into(),
        name: name.into(),
        https_url: format!("https://contoso@dev.azure.com/contoso/{project}/_git/{name}"),
        ssh_url: format!("git@ssh.dev.azure.com:v3/contoso/{project}/{name}"),
        default_branch: Some("main".into()),
        size,
    }
}

#[test]
fn azure_devops_picker_fills_the_clone_form() {
    let t = tempfile::tempdir().unwrap();
    // One registered clone of contoso/Beam/Widget, so the picker can show it is already cloned.
    let repo = t.path().join("widget-main");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["remote", "add", "origin", "https://contoso@dev.azure.com/contoso/Beam/_git/Widget"]);
    let repo = crate::workspace::registry::normalize_path(&repo);
    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.ui.azure_orgs = vec!["contoso".into()];
    cfg.ui.last_clone_parent = Some(t.path().to_path_buf());
    cfg.save(&config_path).unwrap();

    let mut h = Harness::new(&config_path);
    // Seed the session cache so nothing goes to the network.
    h.app.azure_cache.insert(
        "contoso".into(),
        crate::azure::RepoList {
            repos: vec![
                az_repo("Beam", "Gadget", 3 * 1024 * 1024),
                az_repo("Beam", "Widget", 1024),
                az_repo("Core", "Tools", 0),
            ],
            auth: "Git Credential Manager",
        },
    );

    // Clone form: the URL field offers Azure DevOps, the parent folder offers the folder picker.
    h.app.set_focus(crate::ui::hit::Pane::Repos);
    h.key(KeyCode::Char('c'));
    let screen = h.draw();
    assert!(screen.contains("Azure DevOps…") && screen.contains("Browse…"), "{screen}");

    // Ctrl+O on the (focused, empty) URL field opens the picker, which loads the recent org.
    h.key_mod(KeyCode::Char('o'), KeyModifiers::CONTROL);
    let screen = h.draw();
    assert!(screen.contains("Clone From Azure DevOps"), "{screen}");
    assert!(screen.contains("Gadget") && screen.contains("Tools") && screen.contains("3.0 MB"), "{screen}");
    assert!(screen.contains("● 1 clone"), "Widget is already cloned once: {screen}");
    assert!(screen.contains("signed in with Git Credential Manager"), "{screen}");
    assert!(screen.contains("3 of 3"), "{screen}");

    // Filtering narrows the list; Enter fills the form underneath.
    for c in "core".chars() {
        h.key(KeyCode::Char(c));
    }
    assert!(h.draw().contains("1 of 3"));
    h.key(KeyCode::Enter);
    let Some(Modal::Form(form)) = h.app.modals.last() else { panic!("expected the clone form") };
    assert_eq!(h.app.modals.len(), 1, "picker closed, clone form remains");
    assert_eq!(form.value(0), "https://contoso@dev.azure.com/contoso/Core/_git/Tools");
    assert_eq!(form.value(2), "Tools", "folder name is suggested from the chosen repo");
    assert_eq!(form.focus, 2);

    // Picking again replaces the URL and re-suggests the folder (clicks, double-click to choose).
    h.click_hit(Hit::Modal(crate::ui::hit::ModalHit::Browse(0)), MouseButton::Left);
    let gadget = h.app.modals.iter().find_map(|m| match m {
        Modal::Azure(p) => p.rows.iter().position(|&i| p.repos[i].name == "Gadget"),
        _ => None,
    });
    let row = Hit::Modal(crate::ui::hit::ModalHit::Item(gadget.unwrap()));
    h.click_hit(row, MouseButton::Left);
    h.click_hit(row, MouseButton::Left);
    let Some(Modal::Form(form)) = h.app.modals.last() else { panic!("expected the clone form") };
    assert!(form.value(0).ends_with("/Beam/_git/Gadget"));
    assert_eq!(form.value(2), "Gadget");

    // Standalone: C in the Repos pane opens the picker; choosing opens a new Clone form.
    std::fs::create_dir_all(t.path().join("Widget").join("taken")).unwrap();
    h.key(KeyCode::Esc);
    assert!(h.app.modals.is_empty());
    h.key(KeyCode::Char('C'));
    h.key(KeyCode::Down);
    h.key(KeyCode::Enter);
    let Some(Modal::Form(form)) = h.app.modals.last() else { panic!("expected the clone form") };
    assert!(form.value(0).ends_with("/Beam/_git/Widget"));
    assert_eq!(form.value(2), "Widget-2", "a second clone gets a free folder name");
    h.key(KeyCode::Esc);

    // Errors are shown in the picker, not lost.
    h.key(KeyCode::Char('C'));
    if let Some(Modal::Azure(p)) = h.app.modals.last_mut() {
        p.loading = Some("fabrikam".into());
    }
    h.app.handle_event(AppEvent::Job(crate::event::JobMsg::AzureRepos {
        org: "fabrikam".into(),
        result: Err("could not sign in to fabrikam: Azure CLI: az is not installed".into()),
    }));
    let screen = h.draw();
    assert!(screen.contains("could not sign in to fabrikam"), "{screen}");
}

#[test]
fn folder_picker_result_adds_existing_clone() {
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("picked");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let config_path = t.path().join("cfg").join("config.toml");
    crate::config::Config::default().save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);

    h.key(KeyCode::Char('a'));
    assert!(h.draw().contains("Browse…"));
    let Some(Modal::Form(form)) = h.app.modals.last() else { panic!("expected the form") };
    assert_eq!(form.browse_target(), Some((0, crate::app::modal::Browse::Folder)));
    let title = form.title.clone();

    // What the picker thread sends when the user chooses a folder: the repo is added at once.
    h.app.picker_open = true;
    h.app.handle_event(AppEvent::Job(crate::event::JobMsg::FolderPicked {
        form: title,
        field: 0,
        path: Some(repo.clone()),
    }));
    assert!(!h.app.picker_open);
    assert!(h.app.modals.is_empty(), "single-field form submits itself");
    assert_eq!(h.app.entries.len(), 1);
    assert_eq!(h.app.entries[0].path, crate::workspace::registry::normalize_path(&repo));

    // A cancelled picker leaves the form as it was.
    h.key(KeyCode::Char('a'));
    let before = match h.app.modals.last() {
        Some(Modal::Form(f)) => f.value(0),
        _ => panic!(),
    };
    h.app.handle_event(AppEvent::Job(crate::event::JobMsg::FolderPicked {
        form: "Add Existing Clone".into(),
        field: 0,
        path: None,
    }));
    match h.app.modals.last() {
        Some(Modal::Form(f)) => assert_eq!(f.value(0), before),
        _ => panic!("form should still be open"),
    }
}

#[test]
fn aliases_for_clones_and_groups() {
    let t = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for name in ["widget-main", "widget-2"] {
        let p = t.path().join(name);
        std::fs::create_dir_all(&p).unwrap();
        git(&p, &["init", "-q", "-b", "main"]);
        git(&p, &["remote", "add", "origin", "https://dev.azure.com/contoso/Beam/_git/Widget"]);
        paths.push(crate::workspace::registry::normalize_path(&p));
    }
    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    for p in &paths {
        crate::workspace::registry::add(&mut cfg, p).unwrap();
    }
    cfg.ui.repo_width = 60;
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.set_focus(crate::ui::hit::Pane::Repos);
    let row_of =
        |h: &Harness, f: &dyn Fn(&crate::workspace::tree::TreeRow) -> bool| h.app.tree_rows.iter().position(f).unwrap();

    // Alias the second clone with R on its row.
    let i = row_of(&h, &|r| matches!(r, crate::workspace::tree::TreeRow::Clone { entry: 1, .. }));
    h.app.tree_list.sel = i;
    h.key(KeyCode::Char('R'));
    assert!(h.draw().contains("Set Alias for Clone"));
    for c in "Hotfix Sandbox".chars() {
        h.key(KeyCode::Char(c));
    }
    h.key(KeyCode::Enter);
    let screen = h.draw();
    assert!(screen.contains("Hotfix Sandbox  widget-2"), "alias shown with the real folder dimmed: {screen}");

    // Alias the group from its context menu.
    let g = row_of(&h, &|r| matches!(r, crate::workspace::tree::TreeRow::Group { .. }));
    h.click_hit(Hit::TreeRow(g), MouseButton::Right);
    let item = match h.app.modals.last() {
        Some(Modal::Menu(m)) => m.items.iter().position(|i| i.label == "Set Group Alias…").unwrap(),
        _ => panic!("expected the group menu"),
    };
    h.click_hit(Hit::Modal(crate::ui::hit::ModalHit::Item(item)), MouseButton::Left);
    for c in "Widget (Prod)".chars() {
        h.key(KeyCode::Char(c));
    }
    h.key(KeyCode::Enter);
    let screen = h.draw();
    assert!(screen.contains("Widget (Prod)  Widget  contoso/Beam"), "{screen}");

    // The aliased clone sorts first, and the status bar uses the alias once it is open.
    assert!(matches!(h.app.tree_rows[g + 1], crate::workspace::tree::TreeRow::Clone { entry: 1, .. }));
    h.app.open_repo(paths[1].clone());
    h.settle();
    assert!(h.draw().lines().last().unwrap().contains(" Hotfix Sandbox "));

    // Both aliases survive a restart.
    let saved = crate::config::Config::load(&config_path).unwrap();
    assert_eq!(saved.repos.iter().find(|r| r.path == paths[1]).unwrap().alias.as_deref(), Some("Hotfix Sandbox"));
    assert_eq!(saved.group_aliases.get("dev.azure.com/contoso/beam/widget").map(String::as_str), Some("Widget (Prod)"));
    let h2 = Harness::new(&config_path);
    assert_eq!(h2.app.entries.iter().find(|e| e.path == paths[1]).unwrap().display_name(), "Hotfix Sandbox");

    // Clearing the text removes the alias.
    let i = row_of(&h, &|r| matches!(r, crate::workspace::tree::TreeRow::Clone { entry: 1, .. }));
    h.app.tree_list.sel = i;
    h.app.set_focus(crate::ui::hit::Pane::Repos);
    h.key(KeyCode::Char('R'));
    for _ in 0.."Hotfix Sandbox".len() {
        h.key(KeyCode::Backspace);
    }
    h.key(KeyCode::Enter);
    assert!(h.app.entries[1].alias.is_none());
    assert!(!h.draw().contains("Hotfix Sandbox"));
    assert!(!std::fs::read_to_string(&config_path).unwrap().contains("alias = "), "cleared aliases are not written");
}

fn mouse_at(h: &mut Harness, kind: MouseEventKind, x: u16, y: u16) {
    h.app.handle_event(AppEvent::Input(Event::Mouse(MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    })));
    h.draw();
}

#[test]
fn history_columns_resize_and_tooltips() {
    use crate::ui::hit::{Button, Column};
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("cols");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    git(&repo, &["config", "user.name", "Ada Lovelace-Byron"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(
        &repo,
        &["commit", "-q", "-m", "A deliberately long commit summary that will not fit in a narrow message column"],
    );
    let repo = crate::workspace::registry::normalize_path(&repo);
    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    // Room for the History columns to grow.
    cfg.ui.show_repos = false;
    cfg.ui.show_refs = false;
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();

    let screen = h.draw();
    // One lane: the graph is too narrow for its title, which is left out rather than clipped.
    for title in ["Message", "SHA", "Author", "Date"] {
        assert!(screen.contains(title), "missing {title} header: {screen}");
    }
    let author = h.app.areas.history_cols[Column::Author.index()].unwrap();
    assert_eq!(author.1 - author.0, 14);

    // Drag the Author divider 6 columns left: Author widens by 6 and the setting is saved.
    let d = h.app.hits.rect_of(Hit::ColumnDivider(Column::Author)).unwrap();
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), d.x, d.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), d.x - 6, d.y);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), d.x - 6, d.y);
    assert_eq!(h.app.config.ui.history.author, 20);
    let author = h.app.areas.history_cols[Column::Author.index()].unwrap();
    assert_eq!(author.1 - author.0, 20);
    assert_eq!(crate::config::Config::load(&config_path).unwrap().ui.history.author, 20);

    // Dragging can't crush the message column: a huge drag stops at the message minimum.
    let d = h.app.hits.rect_of(Hit::ColumnDivider(Column::Author)).unwrap();
    let graph_x = h.app.areas.history_cols[0].unwrap().0;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), d.x, d.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), graph_x + 1, d.y);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), graph_x + 1, d.y);
    let msg = h.app.areas.history_cols[Column::Message.index()].unwrap();
    assert!(msg.1 - msg.0 >= crate::ui::graph::MIN_MESSAGE as u16, "{msg:?}");
    assert!(h.app.areas.history_cols[Column::Sha.index()].is_some(), "no column was pushed out");

    // Double-clicking the divider restores the default width.
    let d = h.app.hits.rect_of(Hit::ColumnDivider(Column::Author)).unwrap();
    for _ in 0..2 {
        mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), d.x, d.y);
        mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), d.x, d.y);
    }
    assert_eq!(h.app.config.ui.history.author, 14);

    // The graph column can be dragged wider than its lanes.
    let d = h.app.hits.rect_of(Hit::ColumnDivider(Column::Graph)).unwrap();
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), d.x, d.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), d.x + 8, d.y);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), d.x + 8, d.y);
    let g = h.app.areas.history_cols[0].unwrap();
    assert_eq!(g.1 - g.0, h.app.config.ui.history.graph);
    assert!(h.app.config.ui.history.graph >= 10);
    assert!(h.draw().contains("Graph"), "the title appears once there is room");

    // Right-click the header to hide the SHA column.
    h.click_hit(Hit::ColumnHeader(Column::Message), MouseButton::Right);
    let item = match h.app.modals.last() {
        Some(Modal::Menu(m)) => m.items.iter().position(|i| i.label == "☑ SHA").unwrap(),
        _ => panic!("expected the column menu"),
    };
    h.click_hit(Hit::Modal(crate::ui::hit::ModalHit::Item(item)), MouseButton::Left);
    assert!(!h.app.config.ui.history.show_sha);
    assert!(h.app.areas.history_cols[Column::Sha.index()].is_none());

    // Tooltips: nothing until the mouse has rested, then the explanation appears.
    let fetch = h.app.hits.rect_of(Hit::Button(Button::Fetch)).unwrap();
    mouse_at(&mut h, MouseEventKind::Moved, fetch.x + 1, fetch.y);
    assert!(!h.draw().contains("Fetch all remotes"), "no tooltip before the delay");
    assert!(h.app.wake_after() <= crate::app::tooltip::TOOLTIP_DELAY + Duration::from_millis(10));
    std::thread::sleep(crate::app::tooltip::TOOLTIP_DELAY + Duration::from_millis(50));
    assert!(h.draw().contains("Fetch all remotes and prune deleted branches (f)"));

    // Over a commit: the whole summary and the full author, which the columns truncate.
    let row = h.app.hits.rect_of(Hit::GraphRow(0)).unwrap();
    mouse_at(&mut h, MouseEventKind::Moved, row.x + 12, row.y);
    if let Some(hv) = &mut h.app.hover {
        hv.since -= Duration::from_secs(1);
    }
    let screen = h.draw();
    assert!(screen.contains("A deliberately long commit summary that will not fit in a narrow message"), "{screen}");
    assert!(screen.contains("Ada Lovelace-Byron"), "{screen}");

    // A key press dismisses it; turning tooltips off suppresses them.
    h.key(KeyCode::Down);
    assert!(h.app.hover.is_none());
    mouse_at(&mut h, MouseEventKind::Moved, fetch.x + 1, fetch.y);
    h.app.config.ui.tooltips = false;
    if let Some(hv) = &mut h.app.hover {
        hv.since -= Duration::from_secs(1);
    }
    assert!(!h.draw().contains("Fetch all remotes"));
}

#[test]
fn branch_tree_priority_and_submodule_names() {
    let t = tempfile::tempdir().unwrap();
    let sub = t.path().join("core-lib");
    std::fs::create_dir_all(&sub).unwrap();
    git(&sub, &["init", "-q", "-b", "main"]);
    setup_repo(&sub);
    std::fs::write(sub.join("x"), "x\n").unwrap();
    git(&sub, &["add", "-A"]);
    git(&sub, &["commit", "-q", "-m", "lib"]);

    let repo = t.path().join("tree");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "master"]);
    setup_repo(&repo);
    std::fs::write(repo.join("a"), "a\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "root"]);
    for b in ["feature/login", "feature/api", "feature/ui/menu", "release/2.10", "release/2.9", "bugfix/crash", "zeta"]
    {
        git(&repo, &["branch", b]);
    }
    git(&repo, &["checkout", "-q", "feature/login"]);
    let sub_url = sub.to_string_lossy().replace('\\', "/");
    git(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &sub_url, "libs/vendor/core-lib"]);
    git(&repo, &["commit", "-q", "-m", "add submodule"]);
    let repo = crate::workspace::registry::normalize_path(&repo);

    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.ui.collapsed_ref_sections.clear();
    cfg.ui.show_repos = false;
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();

    // The Branches pane, as text: the column between the borders.
    let pane = |h: &mut Harness| -> Vec<String> {
        let screen = h.draw();
        let r = h.app.areas.refs;
        screen
            .lines()
            .skip(r.y as usize + 1)
            .take(r.height.saturating_sub(2) as usize)
            .map(|l| {
                l.chars().skip(r.x as usize + 1).take(r.width as usize - 2).collect::<String>().trim_end().to_string()
            })
            .collect()
    };
    let lines = pane(&mut h);
    let local: Vec<&str> = lines
        .iter()
        .skip_while(|l| !l.contains("Local"))
        .skip(1)
        .take_while(|l| !l.contains("Remotes"))
        .map(|l| l.split("  ").find(|s| !s.is_empty()).unwrap_or("").trim())
        .collect();
    assert_eq!(
        local,
        vec![
            "master",
            "▾ release",
            "2.9",
            "2.10",
            "▾ bugfix",
            "crash",
            "▾ feature",
            "▾ ui",
            "menu",
            "api",
            "● login",
            "zeta"
        ],
        "{lines:#?}"
    );
    assert!(lines.iter().any(|l| l.trim_start().starts_with("▣ core-lib")), "submodule shows its name: {lines:#?}");
    assert!(!lines.iter().any(|l| l.contains("libs/vendor")), "not its path: {lines:#?}");

    // Collapsing the folder holding HEAD hides its branches and marks it.
    let feature = h
        .app
        .view
        .as_ref()
        .unwrap()
        .ref_rows
        .iter()
        .position(|r| matches!(r, crate::app::view::RefRow::Folder { path, .. } if path == "feature"))
        .unwrap();
    // A click toggles a folder, like section headers.
    h.click_hit(Hit::RefRow(feature), MouseButton::Left);
    let lines = pane(&mut h);
    let row = lines.iter().find(|l| l.contains("▸ feature")).expect("collapsed");
    assert!(row.contains("● 3"), "{row}");
    assert!(!lines.iter().any(|l| l.contains("login")));
    assert!(h.app.config.ui.collapsed_ref_sections.iter().any(|k| k == "folder:L:feature"), "remembered");

    // Filtering opens folders so matches are visible.
    h.key(KeyCode::Char('/'));
    for c in "log".chars() {
        h.key(KeyCode::Char(c));
    }
    let lines = pane(&mut h);
    assert!(lines.iter().any(|l| l.contains("● login")), "{lines:#?}");
    h.key(KeyCode::Esc);
    h.key(KeyCode::Esc);

    // Edit the priority list: bugfix first, then zeta.
    let local_sec = h
        .app
        .view
        .as_ref()
        .unwrap()
        .ref_rows
        .iter()
        .position(|r| matches!(r, crate::app::view::RefRow::Section(crate::app::view::RefSection::Local, _)))
        .unwrap();
    h.click_hit(Hit::RefRow(local_sec), MouseButton::Right);
    let item = match h.app.modals.last() {
        Some(Modal::Menu(m)) => m.items.iter().position(|i| i.label == "Priority Branches…").unwrap(),
        _ => panic!("expected the Local menu"),
    };
    h.click_hit(Hit::Modal(crate::ui::hit::ModalHit::Item(item)), MouseButton::Left);
    h.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL);
    for c in "bugfix/*, zeta".chars() {
        h.key(KeyCode::Char(c));
    }
    h.key(KeyCode::Enter);
    assert_eq!(h.app.config.ui.priority_branches, vec!["bugfix/*".to_string(), "zeta".to_string()]);
    let lines = pane(&mut h);
    let first: Vec<&str> = lines
        .iter()
        .skip_while(|l| !l.contains("Local"))
        .skip(1)
        .take(3)
        .map(|l| l.split("  ").find(|s| !s.is_empty()).unwrap_or("").trim())
        .collect();
    assert_eq!(first, vec!["▾ bugfix", "crash", "zeta"], "{lines:#?}");
    assert_eq!(
        crate::config::Config::load(&config_path).unwrap().ui.priority_branches,
        vec!["bugfix/*".to_string(), "zeta".to_string()]
    );
}

/// Staged paths, sorted, as git sees them.
fn staged_paths(repo: &Path) -> Vec<String> {
    let out = cli::run(&GitCmd::new(repo, ["diff", "--cached", "--name-only"])).unwrap();
    out.stdout.lines().map(str::to_string).collect()
}

#[test]
fn file_ranges_stage_and_unstage_together() {
    use crate::app::view::{DetailRow, FileSection};
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("ranges");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    for f in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        std::fs::write(repo.join(f), "1\n").unwrap();
    }
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    for f in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        std::fs::write(repo.join(f), "2\n").unwrap();
    }
    let repo = crate::workspace::registry::normalize_path(&repo);

    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();
    let row_of = |h: &Harness, sec: FileSection, path: &str| {
        let v = h.app.view.as_ref().unwrap();
        v.detail_rows
            .iter()
            .position(|r| {
                matches!(r, DetailRow::File(s, _) if *s == sec) && v.detail_row_path(r).as_deref() == Some(path)
            })
            .unwrap_or_else(|| panic!("{path} not in {sec:?}"))
    };

    // Keyboard: Shift+Down twice from a.txt selects a..c; `s` stages exactly those.
    h.key(KeyCode::Char('4'));
    let a = row_of(&h, FileSection::Unstaged, "a.txt");
    h.app.view.as_mut().unwrap().detail_list.sel = a;
    h.key_mod(KeyCode::Down, KeyModifiers::SHIFT);
    h.key_mod(KeyCode::Down, KeyModifiers::SHIFT);
    assert_eq!(h.app.view.as_ref().unwrap().detail_range(), Some((a, a + 2)));
    h.key(KeyCode::Char('s'));
    h.settle();
    assert_eq!(staged_paths(&repo), ["a.txt", "b.txt", "c.txt"]);
    assert_eq!(h.app.view.as_ref().unwrap().detail_anchor, None);

    // Mouse: drag from staged a.txt to b.txt, then `u` unstages both.
    let r1 = h.app.hits.rect_of(Hit::DetailRow(row_of(&h, FileSection::Staged, "a.txt"))).unwrap();
    let r2 = h.app.hits.rect_of(Hit::DetailRow(row_of(&h, FileSection::Staged, "b.txt"))).unwrap();
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), r1.x + 3, r1.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), r2.x + 3, r2.y);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), r2.x + 3, r2.y);
    assert!(h.app.view.as_ref().unwrap().detail_anchor.is_some());
    h.key(KeyCode::Char('u'));
    h.settle();
    assert_eq!(staged_paths(&repo), ["c.txt"]);

    // A range over unstaged files, the Staged header and a staged file: `s` stages only the
    // unstaged files in it, never "everything".
    let b = row_of(&h, FileSection::Unstaged, "b.txt");
    let c = row_of(&h, FileSection::Staged, "c.txt");
    {
        let v = h.app.view.as_mut().unwrap();
        v.detail_anchor = Some(b);
        v.detail_list.sel = c;
    }
    h.key(KeyCode::Char('s'));
    h.settle();
    // b and d were the unstaged files from b's row on; a sits above the range.
    assert_eq!(staged_paths(&repo), ["b.txt", "c.txt", "d.txt"]);
}

#[test]
fn fetch_in_progress_is_shown_in_branches_and_repos() {
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("syncing");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    std::fs::write(repo.join("f.txt"), "1\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let repo = crate::workspace::registry::normalize_path(&repo);

    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();
    assert!(!h.draw().contains("Fetching…"));

    // A fetch in flight for this repo (inserted directly so it never finishes mid-test).
    h.app.running.insert(
        u64::MAX,
        crate::app::RunningOp {
            label: "Fetch all".into(),
            repo: repo.clone(),
            after: crate::app::actions::After::Nothing,
            sync: Some(crate::git::ops::SyncKind::Fetch),
            index: false,
        },
    );
    let spin = crate::ui::spin_frame(h.app.spinner);
    let screen = h.draw();
    assert!(screen.contains(&format!("{spin} Fetching…")), "{screen}");
    // The Repos pane row for the clone shows the spinner next to its branch.
    assert!(screen.contains(&format!("main {spin}")), "{screen}");

    h.app.running.clear();
    let screen = h.draw();
    assert!(!screen.contains("Fetching…"), "{screen}");
}

#[test]
fn ctrl_click_toggles_individual_files() {
    use crate::app::view::{DetailRow, FileSection};
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("picks");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    let names = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"];
    for f in names {
        std::fs::write(repo.join(f), "1\n").unwrap();
    }
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    for f in names {
        std::fs::write(repo.join(f), "2\n").unwrap();
    }
    let repo = crate::workspace::registry::normalize_path(&repo);

    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();
    let row_of = |h: &Harness, path: &str| {
        let v = h.app.view.as_ref().unwrap();
        v.detail_rows
            .iter()
            .position(|r| {
                matches!(r, DetailRow::File(FileSection::Unstaged, _)) && v.detail_row_path(r).as_deref() == Some(path)
            })
            .unwrap()
    };
    let click = |h: &mut Harness, path: &str, modifiers: KeyModifiers| {
        let r = h.app.hits.rect_of(Hit::DetailRow(row_of(h, path))).unwrap();
        for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
            h.app.handle_event(AppEvent::Input(Event::Mouse(MouseEvent {
                kind,
                column: r.x + 3,
                row: r.y,
                modifiers,
            })));
        }
        // Keep successive clicks on one row from counting as a double-click.
        h.app.last_click = None;
        h.draw();
    };

    // Click a, Ctrl+click c and e: a stays selected alongside them.
    click(&mut h, "a.txt", KeyModifiers::NONE);
    click(&mut h, "c.txt", KeyModifiers::CONTROL);
    click(&mut h, "e.txt", KeyModifiers::CONTROL);
    // The row under the cursor shows its own selection state: selected rows (cursor included)
    // get the selection background, and the cursor is marked with ▸.
    let cell = |h: &Harness, path: &str, dx: u16| {
        let r = h.app.hits.rect_of(Hit::DetailRow(row_of(h, path))).unwrap();
        h.term.backend().buffer()[(r.x + dx, r.y)].clone()
    };
    use crate::ui::{RANGE_BG, SEL_FOCUSED};
    assert_eq!(cell(&h, "e.txt", 6).bg, SEL_FOCUSED, "selected cursor row");
    assert_eq!(cell(&h, "e.txt", 0).symbol(), "▸");
    assert_eq!(cell(&h, "a.txt", 6).bg, SEL_FOCUSED, "selected row");
    assert_ne!(cell(&h, "b.txt", 6).bg, SEL_FOCUSED, "unselected row");
    // Ctrl+click e again removes it: the cursor stays there but the row no longer looks selected.
    click(&mut h, "e.txt", KeyModifiers::CONTROL);
    assert_eq!(cell(&h, "e.txt", 6).bg, RANGE_BG, "unselected cursor row");
    assert_eq!(cell(&h, "e.txt", 0).symbol(), "▸");
    h.key(KeyCode::Char('s'));
    h.settle();
    assert_eq!(staged_paths(&repo), ["a.txt", "c.txt"]);
    assert!(!h.app.view.as_ref().unwrap().has_multi_select());

    // A Shift range plus a Ctrl+click outside it: both are kept.
    click(&mut h, "b.txt", KeyModifiers::NONE);
    h.key_mod(KeyCode::Down, KeyModifiers::SHIFT);
    click(&mut h, "e.txt", KeyModifiers::CONTROL);
    h.key(KeyCode::Char('s'));
    h.settle();
    assert_eq!(staged_paths(&repo), ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]);

    // A plain click drops the picks.
    git(&repo, &["reset", "-q"]);
    h.app.refresh(false);
    h.settle();
    click(&mut h, "a.txt", KeyModifiers::NONE);
    click(&mut h, "b.txt", KeyModifiers::CONTROL);
    assert!(h.app.view.as_ref().unwrap().has_multi_select());
    click(&mut h, "d.txt", KeyModifiers::NONE);
    assert!(!h.app.view.as_ref().unwrap().has_multi_select());
}

#[test]
fn selection_and_discard_buttons() {
    use crate::app::view::{DetailRow, FileSection};
    use crate::ui::hit::Button;
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("buttons");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    for f in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(repo.join(f), "1\n").unwrap();
    }
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    for f in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(repo.join(f), "2\n").unwrap();
    }
    let repo = crate::workspace::registry::normalize_path(&repo);

    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();
    let row_of = |h: &Harness, sec: FileSection, path: &str| {
        let v = h.app.view.as_ref().unwrap();
        v.detail_rows
            .iter()
            .position(|r| {
                matches!(r, DetailRow::File(s, _) if *s == sec) && v.detail_row_path(r).as_deref() == Some(path)
            })
            .unwrap()
    };
    let screen = h.draw();
    for label in ["Stage All", "Discard All", "Stage (", "Unstage (0)", "Discard ("] {
        assert!(screen.contains(label), "{label} missing:\n{screen}");
    }

    // With the cursor on the Unstaged header nothing is selected: Stage Selected must not
    // behave like Stage All.
    let header = h
        .app
        .view
        .as_ref()
        .unwrap()
        .detail_rows
        .iter()
        .position(|r| matches!(r, DetailRow::Header(FileSection::Unstaged, _)))
        .unwrap();
    h.app.view.as_mut().unwrap().detail_list.sel = header;
    h.draw();
    h.click_hit(Hit::Button(Button::StageSelected), MouseButton::Left);
    h.settle();
    assert!(staged_paths(&repo).is_empty());

    // Select a and c, then Stage Selected stages just those.
    {
        let a = row_of(&h, FileSection::Unstaged, "a.txt");
        let c = row_of(&h, FileSection::Unstaged, "c.txt");
        let v = h.app.view.as_mut().unwrap();
        v.detail_list.sel = a;
        v.toggle_pick(c);
    }
    h.draw();
    assert!(h.draw().contains("Stage (2)"));
    h.click_hit(Hit::Button(Button::StageSelected), MouseButton::Left);
    h.settle();
    assert_eq!(staged_paths(&repo), ["a.txt", "c.txt"]);

    // Unstage Selected on the cursor's staged file.
    let c = row_of(&h, FileSection::Staged, "c.txt");
    h.app.view.as_mut().unwrap().detail_list.sel = c;
    h.draw();
    h.click_hit(Hit::Button(Button::UnstageSelected), MouseButton::Left);
    h.settle();
    assert_eq!(staged_paths(&repo), ["a.txt"]);

    // Discard Selected asks first and discards just the selected file.
    let b = row_of(&h, FileSection::Unstaged, "b.txt");
    h.app.view.as_mut().unwrap().detail_list.sel = b;
    h.draw();
    h.click_hit(Hit::Button(Button::DiscardSelected), MouseButton::Left);
    let Some(Modal::Confirm(c)) = h.app.modals.last() else { panic!("no confirmation") };
    assert!(c.lines.iter().any(|l| l.contains("b.txt")) && !c.lines.iter().any(|l| l.contains("c.txt")));
    h.app.modals.clear();
    h.draw();

    // Discard All asks about every unstaged file.
    h.click_hit(Hit::Button(Button::DiscardAll), MouseButton::Left);
    let Some(Modal::Confirm(c)) = h.app.modals.last() else { panic!("no confirmation") };
    assert!(c.lines.iter().any(|l| l.contains("b.txt")) && c.lines.iter().any(|l| l.contains("c.txt")));
}

/// A repo with `a.txt` and `b.txt` modified, open in a harness with the Changes pane focused.
fn staging_harness(t: &Path) -> (Harness, std::path::PathBuf) {
    let repo = t.join("pending");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    for f in ["a.txt", "b.txt"] {
        std::fs::write(repo.join(f), "1\n").unwrap();
    }
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    for f in ["a.txt", "b.txt"] {
        std::fs::write(repo.join(f), "2\n").unwrap();
    }
    let repo = crate::workspace::registry::normalize_path(&repo);
    let config_path = t.join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();
    h.key(KeyCode::Char('4'));
    (h, repo)
}

/// Put the Changes cursor on `path` in `sec`.
fn select_file(h: &mut Harness, sec: crate::app::view::FileSection, path: &str) {
    use crate::app::view::DetailRow;
    let v = h.app.view.as_mut().unwrap();
    let row = v
        .detail_rows
        .iter()
        .position(|r| matches!(r, DetailRow::File(s, _) if *s == sec) && v.detail_row_path(r).as_deref() == Some(path))
        .unwrap_or_else(|| panic!("{path} not in {sec:?}"));
    v.detail_list.sel = row;
}

fn shown_in(h: &Harness, path: &str) -> (bool, bool) {
    let s = &h.app.view.as_ref().unwrap().status;
    (s.unstaged.iter().any(|f| f.path == path), s.staged.iter().any(|f| f.path == path))
}

fn failure_shown(h: &Harness) -> bool {
    h.app.modals.iter().any(|m| matches!(m, Modal::Log(_))) || h.app.toast.as_ref().is_some_and(|(_, err, _)| *err)
}

#[test]
fn staging_moves_files_at_once_and_serializes_git() {
    use crate::app::view::FileSection;
    let t = tempfile::tempdir().unwrap();
    let (mut h, repo) = staging_harness(t.path());

    // `s` moves a.txt to Staged before git has run, with a spinner instead of its kind.
    select_file(&mut h, FileSection::Unstaged, "a.txt");
    h.key(KeyCode::Char('s'));
    assert_eq!(shown_in(&h, "a.txt"), (false, true));
    assert!(h.app.view.as_ref().unwrap().is_pending("a.txt"));
    let spin = crate::ui::spin_frame(h.app.spinner);
    let screen = h.draw();
    assert!(screen.contains(&format!("{spin} a.txt")), "{screen}");
    h.settle();
    assert_eq!(staged_paths(&repo), ["a.txt"]);
    assert!(!h.app.view.as_ref().unwrap().is_pending("a.txt"));
    assert!(h.draw().contains("M a.txt"));

    // Stage b.txt and unstage it again before git catches up: the unstage waits for the stage,
    // nothing fails, and it ends up unstaged.
    select_file(&mut h, FileSection::Unstaged, "b.txt");
    h.key(KeyCode::Char('s'));
    select_file(&mut h, FileSection::Staged, "b.txt");
    h.key(KeyCode::Char('u'));
    assert_eq!(shown_in(&h, "b.txt"), (true, false));
    h.settle();
    assert!(!failure_shown(&h));
    assert_eq!(staged_paths(&repo), ["a.txt"]);
    assert_eq!(shown_in(&h, "b.txt"), (true, false));
    assert!(h.app.view.as_ref().unwrap().pending_index.is_empty());

    // Unstage All moves everything at once too.
    h.key(KeyCode::Char('U'));
    assert_eq!(shown_in(&h, "a.txt"), (true, false));
    h.settle();
    assert!(staged_paths(&repo).is_empty());
}

#[test]
fn failed_stage_moves_files_back() {
    use crate::app::view::FileSection;
    let t = tempfile::tempdir().unwrap();
    let (mut h, repo) = staging_harness(t.path());

    // Another process holds the index lock, so `git add` fails.
    let lock = repo.join(".git").join("index.lock");
    std::fs::write(&lock, "").unwrap();
    select_file(&mut h, FileSection::Unstaged, "a.txt");
    h.key(KeyCode::Char('s'));
    assert_eq!(shown_in(&h, "a.txt"), (false, true));
    h.settle();
    std::fs::remove_file(&lock).unwrap();
    assert!(failure_shown(&h));
    assert_eq!(shown_in(&h, "a.txt"), (true, false));
    assert!(h.app.view.as_ref().unwrap().pending_index.is_empty());
}

#[test]
fn stale_refresh_does_not_undo_a_finished_stage() {
    use crate::app::view::FileSection;
    use crate::event::JobMsg;
    let t = tempfile::tempdir().unwrap();
    let (mut h, repo) = staging_harness(t.path());
    let before = h.app.view.as_ref().unwrap().status_base.clone();

    select_file(&mut h, FileSection::Unstaged, "a.txt");
    h.key(KeyCode::Char('s'));
    // Handle events until git has finished, but not the refresh that follows.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !h.app.running.is_empty() {
        let ev = h.rx.recv_timeout(Duration::from_secs(5)).expect("op did not finish");
        if !matches!(ev, AppEvent::FsChanged(_) | AppEvent::Job(JobMsg::Refs { .. } | JobMsg::Status { .. })) {
            h.app.handle_event(ev);
        }
        assert!(Instant::now() < deadline);
    }
    assert_eq!(staged_paths(&repo), ["a.txt"]);

    // A refresh started before git finished arrives with the old status: a.txt stays staged.
    let v = h.app.view.as_ref().unwrap();
    let settle = v.pending_index[0].settle_seq.expect("settled after success");
    let epoch = v.epoch;
    h.app.view.as_mut().unwrap().refresh_jobs = 1;
    h.app.handle_event(AppEvent::Job(JobMsg::Status { epoch, seq: settle - 1, result: Ok(before) }));
    assert_eq!(shown_in(&h, "a.txt"), (false, true));
    assert!(h.app.view.as_ref().unwrap().is_pending("a.txt"));

    // The real refresh settles it.
    h.app.refresh(false);
    h.settle();
    assert_eq!(shown_in(&h, "a.txt"), (false, true));
    assert!(h.app.view.as_ref().unwrap().pending_index.is_empty());
}

#[test]
fn restart_shows_the_cached_repo_until_fresh_reads_land() {
    use crate::app::view::FileSection;
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("cached");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    std::fs::write(repo.join("a.txt"), "1\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "Cached one"]);
    std::fs::write(repo.join("a.txt"), "2\n").unwrap();
    let repo = crate::workspace::registry::normalize_path(&repo);
    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    let snapshot = crate::cache::snapshot_path(&t.path().join("cfg").join("cache"), &repo);

    // First run: open the repo and let everything load; quitting saves the cache.
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();
    drop(h);
    assert!(snapshot.exists());

    // Meanwhile history moves on.
    git(&repo, &["commit", "-q", "-am", "Fresh two"]);
    std::fs::write(repo.join("a.txt"), "3\n").unwrap();

    // Second run, before any background read has been handled: the cached state is on screen.
    let mut h = Harness::unsettled(&config_path);
    assert!(h.app.entries[0].summary.as_ref().is_some_and(|s| s.dirty), "badge from the cache");
    let screen = h.draw();
    assert!(screen.contains("Cached one"), "{screen}");
    assert!(!screen.contains("Fresh two"), "{screen}");
    assert!(screen.contains("a.txt"), "{screen}");
    assert!(screen.contains("refreshing"), "{screen}");

    // The cached file lists cannot drive a stage.
    h.key(KeyCode::Char('4'));
    select_file(&mut h, FileSection::Unstaged, "a.txt");
    h.key(KeyCode::Char('s'));
    assert!(h.app.running.is_empty());
    assert!(h.app.view.as_ref().unwrap().pending_index.is_empty());
    assert!(h.app.toast.as_ref().is_some_and(|(m, _, _)| m.contains("Still checking")));

    // Fresh reads replace it all.
    h.settle();
    let screen = h.draw();
    assert!(!screen.contains("refreshing"), "{screen}");
    assert!(screen.contains("Fresh two"), "{screen}");
    select_file(&mut h, FileSection::Unstaged, "a.txt");
    h.key(KeyCode::Char('s'));
    assert_eq!(shown_in(&h, "a.txt"), (false, true));
    h.settle();

    // Removing the repo from the list forgets its snapshot.
    h.app.dispatch(crate::app::actions::Action::RemoveRepo(repo.clone()));
    drop(h);
    assert!(!snapshot.exists());
}
