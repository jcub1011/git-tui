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
use crate::ui::hit::{Hit, Pane};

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
                Err(_) if self.app.running.is_empty() && self.app.auto_fetch.running.is_empty() => break,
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

    fn resize(&mut self, w: u16, h: u16) -> String {
        self.term.backend_mut().resize(w, h);
        self.draw()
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
    // `y` copies the selected lines' code, without line numbers or +/- markers.
    assert_eq!(h.app.focus, Pane::Diff);
    h.key(KeyCode::Char('y'));
    assert_eq!(h.app.last_copy.as_deref(), Some("A\nB\nC"));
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
    assert!(screen.contains("Hotfix Sandbox") && !screen.contains("widget-2"), "{screen}");
    let i = row_of(&h, &|r| matches!(r, crate::workspace::tree::TreeRow::Clone { entry: 1, .. }));
    let tip = h.app.tooltip_for(Hit::TreeRow(i)).unwrap().join("\n");
    assert!(tip.contains("Alias for the folder widget-2"), "{tip}");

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

/// A one-shot OpenAI-compatible server on localhost. Answers `reply` and hands back the request.
fn fake_chat_server(reply: &str) -> (String, std::thread::JoinHandle<String>) {
    fake_server(serde_json::json!({ "choices": [{ "message": { "content": reply }, "finish_reason": "stop" }] }))
}

/// A one-shot HTTP server on localhost that answers any request with `body` as JSON and hands
/// back the request it got.
fn fake_server(body: serde_json::Value) -> (String, std::thread::JoinHandle<String>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let body = body.to_string();
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut r = BufReader::new(stream);
        let mut head = String::new();
        let mut len = 0;
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                len = v.trim().parse().unwrap();
            }
            head.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        let mut req = vec![0; len];
        r.read_exact(&mut req).unwrap();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        r.get_mut().write_all(resp.as_bytes()).unwrap();
        format!("{head}{}", String::from_utf8_lossy(&req))
    });
    (base, handle)
}

fn wait_for_ai(h: &mut Harness) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while h.app.view.as_ref().unwrap().ai_pending {
        if let Ok(ev) = h.rx.recv_timeout(Duration::from_millis(100))
            && !matches!(ev, AppEvent::FsChanged(_))
        {
            h.app.handle_event(ev);
        }
        assert!(Instant::now() < deadline, "generation did not finish");
    }
    h.draw();
}

#[test]
fn generate_commit_message_with_ai() {
    use crate::config::AiProvider;
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    h.key(KeyCode::Char('S'));
    h.settle();

    // Nothing to do without staged changes is covered by the guard; here everything is staged.
    let (base, server) = fake_chat_server("```\nUpdate a and b\n\nBump both files to 2.\n```");
    h.app.config.ai.provider = AiProvider::OpenaiCompatible;
    h.app.config.ai.openai.base_url = base;
    h.app.config.ai.openai.model = "test-model".into();
    h.app.config.ai.openai.api_key_env = String::new();

    // A typed hint goes along with the request and is restorable afterwards.
    h.key(KeyCode::Char('c'));
    for ch in "bump".chars() {
        h.key(KeyCode::Char(ch));
    }
    h.key_mod(KeyCode::Char('g'), KeyModifiers::CONTROL);
    assert!(h.app.view.as_ref().unwrap().ai_pending);
    let screen = h.draw();
    assert!(screen.contains("Generating a commit message with openai-compatible"), "{screen}");
    assert!(screen.contains("✕ Cancel") && !screen.contains("Generate "), "{screen}");
    // While generating, the box is read-only and nothing can be committed or amended.
    h.key(KeyCode::Char('x'));
    h.key(KeyCode::Backspace);
    h.key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL);
    h.key_mod(KeyCode::Char('a'), KeyModifiers::CONTROL);
    let v = h.app.view.as_ref().unwrap();
    assert_eq!(v.message.text(), "bump");
    assert!(!v.amend);
    assert!(h.app.running.is_empty(), "commit must not start");
    wait_for_ai(&mut h);

    let request = server.join().unwrap();
    assert!(request.starts_with("POST /v1/chat/completions"), "{request}");
    assert!(!request.to_ascii_lowercase().contains("authorization:"), "no key configured: {request}");
    for needle in ["test-model", "bump", "a.txt", "+2"] {
        assert!(request.contains(needle), "request lacks {needle:?}: {request}");
    }
    let v = h.app.view.as_ref().unwrap();
    assert_eq!(v.message.text(), "Update a and b\n\nBump both files to 2.");
    let screen = h.draw();
    assert!(screen.contains("Generate "), "{screen}");

    // Ctrl+Z puts the hint back.
    h.key_mod(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(h.app.view.as_ref().unwrap().message.text(), "bump");

    // ✕ Cancel stops a generation: the box is editable again and its late result is dropped.
    let hung = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    h.app.config.ai.openai.base_url = format!("http://{}/v1", hung.local_addr().unwrap());
    h.key_mod(KeyCode::Char('g'), KeyModifiers::CONTROL);
    assert!(h.app.view.as_ref().unwrap().ai_pending);
    h.click_hit(Hit::Button(crate::ui::hit::Button::AiGenerate), MouseButton::Left);
    assert!(!h.app.view.as_ref().unwrap().ai_pending);
    let screen = h.draw();
    assert!(screen.contains("✨") && !screen.contains("✕ Cancel"), "{screen}");
    h.key(KeyCode::Char('!'));
    assert_eq!(h.app.view.as_ref().unwrap().message.text(), "bump!");
    h.key(KeyCode::Backspace);

    // A result for a canceled (older) generation is dropped.
    let v = h.app.view.as_mut().unwrap();
    v.ai_gen += 1;
    let (epoch, stale) = (v.epoch, v.ai_gen - 1);
    h.app.handle_event(AppEvent::Job(crate::event::JobMsg::AiCommitMessage {
        epoch,
        ai_gen: stale,
        result: Ok(crate::ai::commit::Generated { message: "stale".into(), note: None }),
    }));
    assert_eq!(h.app.view.as_ref().unwrap().message.text(), "bump");
}

#[test]
fn generate_button_is_dimmed_until_something_can_be_committed() {
    use crate::ui::hit::Button;
    use crate::ui::{Emphasis, action_style};
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    let check = |h: &mut Harness, enabled: bool| {
        h.draw();
        let r = h.app.hits.rect_of(Hit::Button(Button::AiGenerate)).unwrap();
        let text = rect_text(h, r);
        assert!(text.contains(if enabled { "✨" } else { "✧" }), "{text}");
        let want = action_style(if enabled { Emphasis::Normal } else { Emphasis::Disabled });
        assert_eq!(h.term.backend().buffer()[(r.x + 1, r.y)].fg, want.fg.unwrap());
        r
    };
    let dimmed = check(&mut h, false);
    // Clicking it only says why nothing happens.
    h.click_hit(Hit::Button(Button::AiGenerate), MouseButton::Left);
    assert!(!h.app.view.as_ref().unwrap().ai_pending);

    h.app.dispatch(crate::app::actions::Action::StageAll);
    h.settle();
    assert_eq!(check(&mut h, true), dimmed, "the layout must not shift");
    h.app.dispatch(crate::app::actions::Action::UnstageAll);
    h.settle();
    check(&mut h, false);

    // Amending can reword a commit with nothing staged.
    h.app.view.as_mut().unwrap().amend = true;
    check(&mut h, true);
}

#[test]
fn ai_settings_form_swaps_provider_fields() {
    use crate::config::AiProvider;
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    h.app.dispatch(crate::app::actions::Action::OpenAiSettings);
    let Some(Modal::Form(f)) = h.app.modals.last_mut() else { panic!("form not open") };
    assert_eq!(f.value(0), "claude-cli");
    // Switch to anthropic: its default model appears.
    f.fields[0].input.set("anthropic");
    crate::app::App::form_changed(f);
    assert_eq!(f.value(1), "haiku");
    // Switch to openai-compatible and fill it in.
    f.fields[0].input.set("openai-compatible");
    crate::app::App::form_changed(f);
    f.fields[1].input.set("llama3");
    f.fields[2].input.set("");
    f.fields[3].input.set("http://localhost:11434/v1");
    let screen = h.draw();
    assert!(screen.contains("AI Settings"), "{screen}");
    h.key(KeyCode::Enter);
    let ai = &h.app.config.ai;
    assert_eq!(ai.provider, AiProvider::OpenaiCompatible);
    assert_eq!(ai.openai.model, "llama3");
    assert_eq!(ai.openai.base_url, "http://localhost:11434/v1");
    assert_eq!(ai.anthropic.model, "haiku");
    // Saved to disk.
    let saved = crate::config::Config::load(&t.path().join("cfg").join("config.toml")).unwrap();
    assert_eq!(saved.ai, *ai);
}

/// A repo-local config value, if set.
fn local_config(repo: &Path, key: &str) -> Option<String> {
    let out = cli::run(&GitCmd::new(repo, ["config", "--local", "--get", key])).unwrap();
    out.success.then(|| out.stdout.trim().to_string())
}

#[test]
fn git_config_form_sets_and_clears_the_local_identity() {
    let t = tempfile::tempdir().unwrap();
    let (mut h, repo) = staging_harness(t.path());
    let open = |h: &mut Harness| {
        h.app.dispatch(crate::app::actions::Action::OpenGitConfig(repo.clone()));
        h.draw()
    };

    // setup_repo sets a local identity, so local mode is on with its values.
    let screen = open(&mut h);
    assert!(screen.contains("Git Config: pending") && screen.contains("☑ Use a local Git config"), "{screen}");
    let f = settings_form(&mut h);
    assert_eq!((f.value(1), f.value(2)), ("T".to_string(), "t@e.com".to_string()));
    assert!(!f.fields[1].disabled);

    // Empty email is refused.
    f.fields[2].input.set("");
    h.key(KeyCode::Enter);
    assert!(settings_form(&mut h).error.is_some());

    // Type a new name, then save.
    h.key(KeyCode::Tab);
    assert_eq!(settings_form(&mut h).focus, 1);
    h.key(KeyCode::Backspace);
    for c in "Ada".chars() {
        h.key(KeyCode::Char(c));
    }
    settings_form(&mut h).fields[2].input.set("ada@example.com");
    h.key(KeyCode::Enter);
    h.settle();
    assert!(h.app.modals.iter().all(|m| !matches!(m, Modal::Form(_))));
    assert_eq!(local_config(&repo, "user.name").as_deref(), Some("Ada"));
    assert_eq!(local_config(&repo, "user.email").as_deref(), Some("ada@example.com"));

    // Unchecking disables the fields (Tab skips them); checking again restores what was typed.
    open(&mut h);
    settings_form(&mut h).fields[1].input.set("Draft");
    assert_eq!(settings_form(&mut h).focus, 0);
    h.key(KeyCode::Char(' '));
    let f = settings_form(&mut h);
    assert!(!f.checked(0) && f.fields[1].disabled && f.fields[2].disabled);
    assert_ne!(f.value(1), "Draft");
    h.key(KeyCode::Tab);
    assert_eq!(settings_form(&mut h).focus, 0);
    h.key(KeyCode::Char(' '));
    let f = settings_form(&mut h);
    assert_eq!((f.value(1), f.value(2)), ("Draft".to_string(), "ada@example.com".to_string()));

    // Back to global and save: the local identity is removed.
    h.key(KeyCode::Char(' '));
    h.key(KeyCode::Enter);
    h.settle();
    assert_eq!(local_config(&repo, "user.name"), None);
    assert_eq!(local_config(&repo, "user.email"), None);

    // Reopened with no local identity: global mode, and saving again runs nothing.
    open(&mut h);
    assert!(!settings_form(&mut h).checked(0));
    h.key(KeyCode::Enter);
    assert!(h.app.running.is_empty());
}

#[test]
fn clicking_an_error_toast_opens_the_full_text_in_the_log() {
    use crate::ui::hit::Button;
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    let long = format!("fatal: something broke {}", "x".repeat(300));
    h.app.toast_err(long.clone());
    let screen = h.draw();
    assert!(screen.contains("L for details"), "{screen}");
    h.click_hit(Hit::Button(Button::ErrorToast), MouseButton::Left);
    let Some(Modal::Log(lv)) = h.app.modals.last() else { panic!("log not open") };
    assert!(lv.lines.iter().any(|l| l.contains(&long)), "{:?}", lv.lines);
    let screen = h.draw();
    assert!(screen.contains(" Copy ") && screen.contains("c copies"), "{screen}");
}

fn settings_form(h: &mut Harness) -> &mut crate::app::modal::Form {
    match h.app.modals.last_mut() {
        Some(Modal::Form(f)) => f,
        _ => panic!("form not open"),
    }
}

#[test]
fn ai_settings_dropdowns_and_provider_fields() {
    use crate::ui::hit::ModalHit;
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    h.app.dispatch(crate::app::actions::Action::OpenAiSettings);

    // claude-cli needs neither a key nor a URL.
    let screen = h.draw();
    assert!(screen.contains("Provider") && screen.contains("▾"), "{screen}");
    assert!(!screen.contains("Base URL") && !screen.contains("API key"), "{screen}");

    // Keyboard: Down opens the provider list on the current value; Down + Enter picks the next.
    h.key(KeyCode::Down);
    let screen = h.draw();
    assert!(screen.contains("openai-compatible"), "{screen}");
    h.key(KeyCode::Down);
    h.key(KeyCode::Enter);
    let f = settings_form(&mut h);
    assert_eq!(f.value(0), "anthropic");
    assert!(f.dropdown.is_none());
    assert_eq!(f.value(1), "haiku");
    let screen = h.draw();
    assert!(screen.contains("API key") && !screen.contains("Base URL"), "{screen}");
    // The Anthropic model list is the aliases only, with nothing to fetch.
    assert_eq!(settings_form(&mut h).fields[1].options, crate::ai::ALIASES);
    assert!(settings_form(&mut h).fields[1].options_note.is_none());
    assert!(h.app.ai_models.is_empty());

    // Typing in the model field filters its list; Enter picks the match.
    h.key(KeyCode::Tab);
    for _ in 0.."haiku".len() {
        h.key(KeyCode::Backspace);
    }
    for c in "son".chars() {
        h.key(KeyCode::Char(c));
    }
    let f = settings_form(&mut h);
    assert_eq!(f.filtered_options(1), ["sonnet"]);
    assert!(f.dropdown.is_some());
    h.key(KeyCode::Enter);
    let f = settings_form(&mut h);
    assert_eq!(f.value(1), "sonnet");
    // A custom model can still be typed and kept.
    f.fields[1].input.set("claude-custom-1");
    // Esc closes only the list.
    h.key(KeyCode::Down);
    assert!(settings_form(&mut h).dropdown.is_some());
    h.key(KeyCode::Esc);
    let f = settings_form(&mut h);
    assert!(f.dropdown.is_none());
    assert_eq!(f.value(1), "claude-custom-1");

    // Mouse: ▾ then a row picks openai-compatible, which shows the URL too.
    h.click_hit(Hit::Modal(ModalHit::DropToggle(0)), MouseButton::Left);
    h.click_hit(Hit::Modal(ModalHit::Option(2)), MouseButton::Left);
    let f = settings_form(&mut h);
    assert_eq!(f.value(0), "openai-compatible");
    let screen = h.draw();
    assert!(screen.contains("Base URL") && screen.contains("API key"), "{screen}");

    // The model list comes from the server once the Model dropdown opens.
    let (base, server) = fake_server(serde_json::json!({ "data": [{ "id": "qwen3:8b" }, { "id": "llama3.2" }] }));
    let f = settings_form(&mut h);
    f.fields[2].input.set("");
    f.fields[3].input.set(&base);
    h.click_hit(Hit::Modal(ModalHit::DropToggle(1)), MouseButton::Left);
    let request = server.join().unwrap();
    assert!(request.starts_with("GET /v1/models"), "{request}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while settings_form(&mut h).fields[1].options.is_empty() {
        if let Ok(ev) = h.rx.recv_timeout(Duration::from_millis(100))
            && !matches!(ev, AppEvent::FsChanged(_))
        {
            h.app.handle_event(ev);
        }
        assert!(Instant::now() < deadline, "model list did not arrive");
    }
    let screen = h.draw();
    assert!(screen.contains("llama3.2") && screen.contains("qwen3:8b"), "{screen}");
    assert_eq!(settings_form(&mut h).fields[1].options, ["llama3.2", "qwen3:8b"]);
    h.click_hit(Hit::Modal(ModalHit::Option(0)), MouseButton::Left);
    h.key(KeyCode::Enter);
    let ai = &h.app.config.ai;
    assert_eq!(ai.openai.model, "llama3.2");
    assert_eq!(ai.anthropic.model, "claude-custom-1");
}

#[test]
fn commit_message_wraps_to_the_box() {
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    let words: Vec<String> = (0..40).map(|i| format!("w{i:02}")).collect();
    let body = words.join(" ");
    h.key(KeyCode::Char('c'));
    h.app.view.as_mut().unwrap().message.set_text(&format!("Subject\n\n{body}"));
    let screen = h.draw();
    // Every word is on screen (wrapped onto several rows), none cut at the pane edge.
    for w in &words {
        assert!(screen.contains(w.as_str()), "{w} missing:\n{screen}");
    }
    let v = h.app.view.as_ref().unwrap();
    assert!(v.message.visual_rows().len() > 3, "body should wrap");
    // The cursor (at the end of the text) is drawn on the last wrapped row.
    let (row, x) = v.message.cursor_visual();
    assert_eq!(row, v.message.visual_rows().len() - 1);
    assert!(x <= v.message.wrap_width);
    // The text itself keeps its own line breaks.
    assert_eq!(v.message.text(), format!("Subject\n\n{body}"));
}

#[test]
fn commit_message_scrolls_with_the_wheel() {
    use crate::ui::hit::Pane;
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    let lines: Vec<String> = (0..60).map(|i| format!("line{i:02}")).collect();
    h.key(KeyCode::Char('c'));
    h.app.view.as_mut().unwrap().message.set_text(&lines.join("\n"));
    let screen = h.draw();
    // The cursor is at the end, so the end shows first.
    assert!(screen.contains("line59") && !screen.contains("line00"), "{screen}");
    let r = h.app.hits.rect_of(Hit::Pane(Pane::Message)).unwrap();
    // Wheel all the way to the top: the view stays there even though the cursor is at the end.
    for _ in 0..80 {
        mouse_at(&mut h, MouseEventKind::ScrollUp, r.x + 1, r.y + 1);
    }
    let screen = h.draw();
    assert!(screen.contains("line00") && !screen.contains("line59"), "{screen}");
    assert_eq!(h.app.view.as_ref().unwrap().message.scroll, 0);
    // And back down to the end, without scrolling past it.
    for _ in 0..80 {
        mouse_at(&mut h, MouseEventKind::ScrollDown, r.x + 1, r.y + 1);
    }
    let screen = h.draw();
    assert!(screen.contains("line59") && !screen.contains("line00"), "{screen}");
    let v = h.app.view.as_ref().unwrap();
    assert_eq!(v.message.scroll + r.height as usize, 60, "the last row sits at the bottom");
    // Typing brings the view back to the cursor.
    for _ in 0..80 {
        mouse_at(&mut h, MouseEventKind::ScrollUp, r.x + 1, r.y + 1);
    }
    h.key(KeyCode::Char('!'));
    assert!(h.draw().contains("line59!"));
}

#[test]
fn commit_message_box_resizes_vertically() {
    use crate::ui::hit::Split;
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    let message_top = |h: &Harness| h.app.hits.rect_of(Hit::Splitter(Split::Message)).unwrap();
    let wip = h.app.areas.wip;
    let bottom = wip.y + wip.height;
    let start = message_top(&h);
    assert_eq!(bottom - start.y, crate::config::DEFAULT_MESSAGE_HEIGHT);

    // Drag the title row up: the box grows by the same amount and the file lists shrink.
    let x = start.x + 2;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), x, start.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), x, start.y - 6);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), x, start.y - 6);
    assert_eq!(h.app.config.ui.message_height, crate::config::DEFAULT_MESSAGE_HEIGHT + 6);
    assert_eq!(message_top(&h).y, start.y - 6);
    let text = h.app.hits.rect_of(Hit::Pane(crate::ui::hit::Pane::Message)).unwrap();
    assert_eq!(text.height, crate::config::DEFAULT_MESSAGE_HEIGHT + 6 - 2, "title and button rows excluded");
    // Saved with the other layout settings.
    let saved = crate::config::Config::load(&t.path().join("cfg").join("config.toml")).unwrap();
    assert_eq!(saved.ui.message_height, crate::config::DEFAULT_MESSAGE_HEIGHT + 6);

    // Dragging past either end stops at a usable size. (Forget the last click, or pressing the
    // same spot again so soon is a double-click.)
    h.app.last_click = None;
    let top = message_top(&h);
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), x, top.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), x, 0);
    assert_eq!(bottom - message_top(&h).y, wip.height - 2, "file lists keep two rows");
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), x, bottom + 5);
    assert_eq!(h.app.config.ui.message_height, crate::ui::detail::MIN_MESSAGE_HEIGHT);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), x, bottom + 5);

    // Double-click restores the default.
    h.app.last_click = None;
    let top = message_top(&h);
    h.click_hit(Hit::Splitter(Split::Message), MouseButton::Left);
    h.click_hit(Hit::Splitter(Split::Message), MouseButton::Left);
    assert_eq!(h.app.config.ui.message_height, crate::config::DEFAULT_MESSAGE_HEIGHT);
    assert_ne!(message_top(&h).y, top.y);
}

#[test]
fn headers_collapse_and_tree_view_groups_folders() {
    use crate::app::view::{DetailRow, FileSection};
    use crate::ui::hit::Button;
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("tree");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    let names = ["src/a.rs", "src/b.rs", "top.txt"];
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
    let unstaged_files = |h: &Harness| {
        h.app
            .view
            .as_ref()
            .unwrap()
            .detail_rows
            .iter()
            .filter(|r| matches!(r, DetailRow::File(FileSection::Unstaged, _)))
            .count()
    };
    let header = |h: &Harness, sec: FileSection| {
        let v = h.app.view.as_ref().unwrap();
        v.detail_rows.iter().position(|r| matches!(r, DetailRow::Header(s, _) if *s == sec)).unwrap()
    };
    let click_row = |h: &mut Harness, i: usize| {
        h.app.last_click = None;
        h.click_hit(Hit::DetailRow(i), MouseButton::Left);
        h.app.last_click = None;
    };
    assert_eq!(unstaged_files(&h), 3);

    // Clicking the Unstaged header collapses it without staging anything; again expands it.
    let u = header(&h, FileSection::Unstaged);
    click_row(&mut h, u);
    h.settle();
    assert_eq!(unstaged_files(&h), 0);
    assert!(staged_paths(&repo).is_empty());
    assert_eq!(h.app.config.ui.collapsed_change_sections, ["section:Unstaged"]);
    // Stage All on a collapsed section still stages everything.
    h.click_hit(Hit::Button(Button::StageAll), MouseButton::Left);
    h.settle();
    assert_eq!(staged_paths(&repo), ["src/a.rs", "src/b.rs", "top.txt"]);
    h.click_hit(Hit::Button(Button::UnstageAll), MouseButton::Left);
    h.settle();
    let u = header(&h, FileSection::Unstaged);
    click_row(&mut h, u);
    assert_eq!(unstaged_files(&h), 3);
    assert!(h.app.config.ui.collapsed_change_sections.is_empty());

    // Tree view: the src files sit under a src folder; the cursor stays on its file.
    {
        let v = h.app.view.as_mut().unwrap();
        v.detail_list.sel =
            v.detail_rows.iter().position(|r| v.detail_row_path(r).as_deref() == Some("top.txt")).unwrap();
    }
    h.key(KeyCode::Char('4'));
    h.key(KeyCode::Char('t'));
    assert!(h.app.config.ui.file_tree);
    let v = h.app.view.as_ref().unwrap();
    assert_eq!(v.detail_row_path(&v.detail_rows[v.detail_list.sel]).as_deref(), Some("top.txt"));
    let folder = v
        .detail_rows
        .iter()
        .position(
            |r| matches!(r, DetailRow::Folder { section: FileSection::Unstaged, path, count: 2 } if path == "src"),
        )
        .expect("src folder row");
    assert_eq!(v.detail_row_path(&v.detail_rows[folder + 1]).as_deref(), Some("src/a.rs"));
    // At the default pane width the folder buttons fit beside an icon-only toggle.
    let screen = h.draw();
    for label in ["Collapse All", "Expand All", " ⊞ "] {
        assert!(screen.contains(label), "{label} missing:\n{screen}");
    }

    // Clicking the folder collapses it; `s` on it stages both of its files.
    click_row(&mut h, folder);
    assert_eq!(unstaged_files(&h), 1);
    h.key(KeyCode::Char('s'));
    h.settle();
    assert_eq!(staged_paths(&repo), ["src/a.rs", "src/b.rs"]);

    // Collapse All hides every file inside a folder (the staged src files here); Expand All
    // brings them back. The top-level file stays visible throughout.
    let visible = |h: &Harness| -> Vec<String> {
        let v = h.app.view.as_ref().unwrap();
        v.detail_rows.iter().filter_map(|r| v.detail_row_path(r)).collect()
    };
    h.click_hit(Hit::Button(Button::CollapseAllFolders), MouseButton::Left);
    assert_eq!(visible(&h), ["top.txt"]);
    h.click_hit(Hit::Button(Button::ExpandAllFolders), MouseButton::Left);
    assert_eq!(visible(&h), ["top.txt", "src/a.rs", "src/b.rs"]);

    // The title button switches back to the flat list.
    h.click_hit(Hit::Button(Button::ToggleFileTree), MouseButton::Left);
    assert!(!h.app.config.ui.file_tree);
    assert!(!h.app.view.as_ref().unwrap().detail_rows.iter().any(|r| matches!(r, DetailRow::Folder { .. })));
    assert!(h.app.hits.rect_of(Hit::Button(Button::CollapseAllFolders)).is_none());
}

/// A repo whose older commit has `message` (and touches several files) under a short newer
/// one, with that older commit selected in History.
fn commit_view_harness(t: &Path, message: &str) -> Harness {
    let repo = t.join("history");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    for i in 0..5 {
        std::fs::write(repo.join(format!("f{i}.txt")), "1\n").unwrap();
    }
    git(&repo, &["add", "-A"]);
    let msg_file = t.join("msg.txt");
    std::fs::write(&msg_file, message).unwrap();
    git(&repo, &["commit", "-q", "--cleanup=verbatim", "-F", msg_file.to_str().unwrap()]);
    std::fs::write(repo.join("f0.txt"), "2\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "short"]);
    let repo = crate::workspace::registry::normalize_path(&repo);
    let config_path = t.join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo);
    h.settle();
    select_commit(&mut h, 1);
    h
}

/// Select the `n`th commit in History (0 = newest) and wait for its details.
fn select_commit(h: &mut Harness, n: usize) {
    let row = usize::from(h.app.view.as_ref().unwrap().has_wip_row()) + n;
    h.click_hit(Hit::GraphRow(row), MouseButton::Left);
    h.settle();
    assert!(matches!(h.app.view.as_ref().unwrap().detail, crate::app::view::DetailMode::Commit(_)));
}

/// The text drawn inside `r`, one line per row.
fn rect_text(h: &Harness, r: ratatui::layout::Rect) -> String {
    let buf = h.term.backend().buffer();
    let mut s = String::new();
    for y in r.y..r.y + r.height {
        for x in r.x..r.x + r.width {
            s.push_str(buf[(x, y)].symbol());
        }
        s.push('\n');
    }
    s
}

#[test]
fn commit_view_message_scrolls_instead_of_truncating() {
    let t = tempfile::tempdir().unwrap();
    let lines: Vec<String> = (0..60).map(|i| format!("line{i:02}")).collect();
    let mut h = commit_view_harness(t.path(), &lines.join("\n"));
    h.draw();
    let r = h.app.areas.commit_msg;
    assert!(r.height >= 3, "{r:?}");
    let text = rect_text(&h, r);
    assert!(text.contains("line00") && !text.contains("line59") && !text.contains('…'), "{text}");
    let max = h.app.view.as_ref().unwrap().commit_msg_max;
    assert_eq!(max, 60 - r.height as usize);

    // Wheel to the bottom, without scrolling past it.
    for _ in 0..80 {
        mouse_at(&mut h, MouseEventKind::ScrollDown, r.x + 1, r.y + 1);
    }
    let text = rect_text(&h, r);
    assert!(text.contains("line59") && !text.contains("line00"), "{text}");
    assert_eq!(h.app.view.as_ref().unwrap().commit_msg_scroll, max);
    // And back to the top.
    for _ in 0..80 {
        mouse_at(&mut h, MouseEventKind::ScrollUp, r.x + 1, r.y + 1);
    }
    assert!(rect_text(&h, r).contains("line00"));
    assert_eq!(h.app.view.as_ref().unwrap().commit_msg_scroll, 0);

    // The wheel over the file list leaves the message alone.
    let rule = h.app.hits.rect_of(Hit::Splitter(crate::ui::hit::Split::CommitFiles)).unwrap();
    mouse_at(&mut h, MouseEventKind::ScrollDown, rule.x + 1, rule.y + 2);
    assert_eq!(h.app.view.as_ref().unwrap().commit_msg_scroll, 0);

    // Another commit starts at the top of its message.
    for _ in 0..5 {
        mouse_at(&mut h, MouseEventKind::ScrollDown, r.x + 1, r.y + 1);
    }
    assert!(h.app.view.as_ref().unwrap().commit_msg_scroll > 0);
    select_commit(&mut h, 0);
    select_commit(&mut h, 1);
    assert_eq!(h.app.view.as_ref().unwrap().commit_msg_scroll, 0);
}

#[test]
fn commit_view_wraps_a_long_subject() {
    let t = tempfile::tempdir().unwrap();
    let words: Vec<String> = (0..30).map(|i| format!("w{i:02}")).collect();
    let mut h = commit_view_harness(t.path(), &words.join(" "));
    h.draw();
    let text = rect_text(&h, h.app.areas.commit_msg);
    for w in &words {
        assert!(text.contains(w.as_str()), "{w} missing:\n{text}");
    }
}

#[test]
fn commit_view_file_list_resizes_and_takes_spare_rows() {
    use crate::config::DEFAULT_COMMIT_FILES_HEIGHT;
    use crate::ui::hit::Split;
    let t = tempfile::tempdir().unwrap();
    let lines: Vec<String> = (0..60).map(|i| format!("line{i:02}")).collect();
    let mut h = commit_view_harness(t.path(), &lines.join("\n"));
    let rule = |h: &Harness| h.app.hits.rect_of(Hit::Splitter(Split::CommitFiles)).unwrap();
    let area = h.app.areas.commit;
    let bottom = area.y + area.height;
    let start = rule(&h);
    assert_eq!(bottom - start.y - 1, DEFAULT_COMMIT_FILES_HEIGHT);
    let msg_h = h.app.areas.commit_msg.height;

    // Drag the rule up: the list grows and the message shrinks by the same amount.
    let x = start.x + 2;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), x, start.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), x, start.y - 4);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), x, start.y - 4);
    assert_eq!(h.app.config.ui.commit_files_height, DEFAULT_COMMIT_FILES_HEIGHT + 4);
    assert_eq!(rule(&h).y, start.y - 4);
    assert_eq!(h.app.areas.commit_msg.height, msg_h - 4);
    let saved = crate::config::Config::load(&t.path().join("cfg").join("config.toml")).unwrap();
    assert_eq!(saved.ui.commit_files_height, DEFAULT_COMMIT_FILES_HEIGHT + 4);

    // Past either end it stops at a usable size.
    h.app.last_click = None;
    let top = rule(&h);
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), x, top.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), x, 0);
    assert_eq!(h.app.areas.commit_msg.height, 3, "the message keeps three rows");
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), x, bottom + 5);
    assert_eq!(h.app.config.ui.commit_files_height, 2);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), x, bottom + 5);

    // Double-click restores the default.
    h.app.last_click = None;
    h.click_hit(Hit::Splitter(Split::CommitFiles), MouseButton::Left);
    h.click_hit(Hit::Splitter(Split::CommitFiles), MouseButton::Left);
    assert_eq!(h.app.config.ui.commit_files_height, DEFAULT_COMMIT_FILES_HEIGHT);
    assert_eq!(rule(&h).y, start.y);

    // A one-line message leaves its spare rows to the file list.
    select_commit(&mut h, 0);
    assert_eq!(h.app.areas.commit_msg.height, 1);
    assert!(bottom - rule(&h).y - 1 > DEFAULT_COMMIT_FILES_HEIGHT);
}

#[test]
fn scrollbars_drag_and_jump() {
    use crate::app::modal::{LogView, Modal};
    use crate::ui::hit::ScrollTarget;
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("scroll");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    std::fs::write(repo.join("f.txt"), "x\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    for i in 0..60 {
        git(&repo, &["commit", "-q", "--allow-empty", "-m", &format!("commit {i}")]);
    }
    let long: String = (0..200).map(|i| format!("line {i}\n")).collect();
    std::fs::write(repo.join("f.txt"), long).unwrap();
    let repo = crate::workspace::registry::normalize_path(&repo);

    let config_path = t.path().join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();
    let bar = |h: &Harness, t: ScrollTarget| h.app.hits.bar(t);

    // Content that fits has no scrollbar.
    assert!(bar(&h, ScrollTarget::Diff).is_none(), "no diff open yet");
    assert!(bar(&h, ScrollTarget::Repos).is_none(), "one repo fits");

    // History: the bar sits right of every column, and dragging it to the end scrolls there.
    let g = bar(&h, ScrollTarget::Graph).expect("history overflows");
    for (_, end) in h.app.areas.history_cols.iter().flatten() {
        assert!(*end <= g.track.x, "a column runs under the scrollbar");
    }
    let start = g.track.y + g.thumb_start() as u16;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), g.track.x, start);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), g.track.x, g.track.y + g.track.height + 5);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), g.track.x, g.track.y + g.track.height + 5);
    let v = h.app.view.as_ref().unwrap();
    assert_eq!(v.graph.offset, v.graph_len() - v.graph.height);
    assert_eq!(v.graph.sel, 0, "scrolling leaves the selection alone");

    // Open the long diff.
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
    let diff_state = |h: &Harness| {
        let d = h.app.view.as_ref().unwrap().diff.as_ref().unwrap();
        (d.list.offset, d.list.sel, d.rows.len() - d.list.height)
    };
    let (_, sel, max) = diff_state(&h);
    let g = bar(&h, ScrollTarget::Diff).expect("diff overflows");

    // Drag the thumb past the bottom, then back past the top.
    let start = g.track.y + g.thumb_start() as u16;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), g.track.x, start);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), g.track.x, g.track.y + g.track.height + 5);
    assert_eq!(diff_state(&h).0, max);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), g.track.x, 0);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), g.track.x, 0);
    assert_eq!(diff_state(&h).0, 0);
    assert_eq!(diff_state(&h).1, sel, "scrolling leaves the selection alone");

    // A press on the track below the thumb jumps there.
    let bottom = g.track.y + g.track.height - 1;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), g.track.x, bottom);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), g.track.x, bottom);
    assert_eq!(diff_state(&h).0, max);

    // Help: its scrollbar scrolls it and doesn't close it.
    h.app.dispatch(crate::app::actions::Action::Help);
    h.draw();
    let g = bar(&h, ScrollTarget::Help).expect("help overflows");
    let bottom = g.track.y + g.track.height - 1;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), g.track.x, bottom);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), g.track.x, bottom);
    match h.app.modals.last() {
        Some(Modal::Help { offset }) => assert!(*offset > 0),
        other => panic!("help closed: {other:?}"),
    }
    h.key(KeyCode::Esc);

    // Log: dragging to the end turns following back on.
    let mut lv = LogView::new("Log", None);
    lv.lines = (0..100).map(|i| format!("output {i}")).collect();
    lv.done = Some(true);
    lv.follow = false;
    h.app.modals.push(Modal::Log(lv));
    h.draw();
    let g = bar(&h, ScrollTarget::Log).expect("log overflows");
    let start = g.track.y + g.thumb_start() as u16;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), g.track.x, start);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), g.track.x, g.track.y + g.track.height);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), g.track.x, g.track.y + g.track.height);
    match h.app.modals.last() {
        Some(Modal::Log(lv)) => {
            assert!(lv.follow);
            assert_eq!(lv.offset, lv.lines.len() - lv.height);
        }
        other => panic!("log closed: {other:?}"),
    }
}

#[test]
fn dragging_over_the_commit_message_copies_just_the_text() {
    use crate::ui::hit::TextArea;
    let t = tempfile::tempdir().unwrap();
    let mut h = commit_view_harness(t.path(), "Subject line\n\nBody one\nBody two");
    h.draw();
    let r = h.app.hits.rect_of(Hit::Text(TextArea::CommitMessage)).unwrap();
    assert!(r.height >= 4, "{r:?}");

    // Across three rows: the blank row stays, padding doesn't.
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), r.x, r.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), r.x + 3, r.y + 2);
    // Highlighted while held, not copied yet.
    let buf = h.term.backend().buffer();
    assert_eq!(buf[(r.x + 1, r.y)].bg, crate::ui::SEL_FOCUSED);
    assert!(h.app.last_copy.is_none());
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), r.x + 3, r.y + 2);
    assert_eq!(h.app.last_copy.as_deref(), Some("Subject line\n\nBody"));
    assert_eq!(h.app.focus, Pane::Detail);
    // The highlight stays until the next key.
    assert!(h.app.text_sel.is_some());
    h.key(KeyCode::Char('x'));
    assert!(h.app.text_sel.is_none());

    // Dragging out of the message stays in it: nothing from the details below.
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), r.x, r.y + 2);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), r.x + 60, r.y + r.height + 3);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), r.x + 60, r.y + r.height + 3);
    assert_eq!(h.app.last_copy.as_deref(), Some("Body one\nBody two"));

    // A plain click copies nothing.
    h.app.last_copy = None;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), r.x + 2, r.y);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), r.x + 2, r.y);
    assert!(h.app.last_copy.is_none());
    assert!(h.app.text_sel.is_none());

    // The details are selectable too, from the author line down to the id line.
    let d = h.app.hits.rect_of(Hit::Text(TextArea::CommitDetails)).unwrap();
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), d.x, d.y + 1);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), d.x + d.width - 1, d.y + d.height - 1);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), d.x + d.width - 1, d.y + d.height - 1);
    let copied = h.app.last_copy.clone().unwrap();
    assert!(copied.contains('@') && copied.contains("root commit"), "{copied}");
    assert!(!copied.contains('─') && !copied.contains('│'), "{copied}");
}

#[test]
fn dragging_in_the_log_copies_without_the_frame() {
    use crate::ui::hit::{Button, TextArea};
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    h.app.toast_err("fatal: something broke");
    h.draw();
    h.click_hit(Hit::Button(Button::ErrorToast), MouseButton::Left);
    h.draw();
    let r = h.app.hits.rect_of(Hit::Text(TextArea::Log)).unwrap();
    let Some(Modal::Log(lv)) = h.app.modals.last() else { panic!("log not open") };
    let first = lv.lines[0].clone();
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), r.x, r.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), r.x + r.width + 5, r.y);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), r.x + r.width + 5, r.y);
    let copied = h.app.last_copy.clone().unwrap();
    assert!(!copied.is_empty() && first.starts_with(&copied), "{copied:?} vs {first:?}");
    // Still open: selecting doesn't dismiss the modal.
    assert!(matches!(h.app.modals.last(), Some(Modal::Log(_))));
}

#[test]
fn dragging_in_the_commit_message_selects_copies_and_edits() {
    use crate::ui::hit::ModalHit;
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    let words: Vec<String> = (0..40).map(|i| format!("w{i:02}")).collect();
    let body = words.join(" ");
    h.key(KeyCode::Char('c'));
    h.app.view.as_mut().unwrap().message.set_text(&format!("Subject\n\n{body}"));
    h.draw();
    let r = h.app.hits.rect_of(Hit::Pane(Pane::Message)).unwrap();
    let msg = |h: &Harness| h.app.view.as_ref().unwrap().message.clone();
    for _ in 0..10 {
        mouse_at(&mut h, MouseEventKind::ScrollUp, r.x + 1, r.y + 1);
    }
    assert_eq!(msg(&h).scroll, 0);

    // Across the subject, the blank line and into the body: the text's own line breaks.
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), r.x, r.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), r.x + 3, r.y + 2);
    assert_eq!(h.term.backend().buffer()[(r.x + 1, r.y)].bg, crate::ui::SEL_FOCUSED);
    assert!(h.app.last_copy.is_none(), "copied on release");
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), r.x + 3, r.y + 2);
    assert_eq!(h.app.last_copy.as_deref(), Some("Subject\n\nw00"));

    // Across a soft wrap: no line break is added where the box wrapped.
    assert!(msg(&h).visual_rows()[3].line == 2, "the body wraps onto a fourth row");
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), r.x, r.y + 2);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), r.x + 3, r.y + 3);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), r.x + 3, r.y + 3);
    let copied = h.app.last_copy.clone().unwrap();
    assert!(copied.len() > 3 && !copied.contains('\n') && body.starts_with(&copied), "{copied:?}");

    // Typing replaces the selection.
    h.key(KeyCode::Char('X'));
    let m = msg(&h);
    assert_eq!(m.text(), format!("Subject\n\nX{}", &body[copied.len()..]));
    assert!(m.anchor.is_none());

    // A plain click only moves the cursor.
    h.app.last_copy = None;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), r.x + 2, r.y);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), r.x + 2, r.y);
    assert!(h.app.last_copy.is_none());
    assert_eq!((msg(&h).row, msg(&h).col, msg(&h).anchor), (0, 2, None));

    // Cut from the context menu.
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), r.x, r.y);
    mouse_at(&mut h, MouseEventKind::Drag(MouseButton::Left), r.x + 3, r.y);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), r.x + 3, r.y);
    h.app.last_copy = None;
    mouse_at(&mut h, MouseEventKind::Down(MouseButton::Right), r.x + 1, r.y);
    mouse_at(&mut h, MouseEventKind::Up(MouseButton::Right), r.x + 1, r.y);
    let Some(Modal::Menu(menu)) = h.app.modals.last() else { panic!("no menu") };
    let cut = menu.items.iter().position(|i| i.label == "Cut").expect("Cut in the menu");
    h.click_hit(Hit::Modal(ModalHit::Item(cut)), MouseButton::Left);
    assert_eq!(h.app.last_copy.as_deref(), Some("Sub"));
    assert!(msg(&h).text().starts_with("ject\n"), "{}", msg(&h).text());
}

#[test]
fn ctrl_c_copies_a_commit_message_selection_and_otherwise_quits() {
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    h.key(KeyCode::Char('c'));
    h.app.view.as_mut().unwrap().message.set_text("Fix the parser");
    h.draw();
    // Select "parser" from the keyboard.
    for _ in 0..6 {
        h.key_mod(KeyCode::Left, KeyModifiers::SHIFT);
    }
    let screen_has_highlight = {
        let r = h.app.hits.rect_of(Hit::Pane(Pane::Message)).unwrap();
        h.term.backend().buffer()[(r.x + 8, r.y)].bg == crate::ui::SEL_FOCUSED
    };
    assert!(screen_has_highlight);
    h.key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(h.app.last_copy.as_deref(), Some("parser"));
    assert!(!h.app.quit, "Ctrl+C copied instead of quitting");
    // Ctrl+X cuts it.
    h.app.last_copy = None;
    h.key_mod(KeyCode::Char('x'), KeyModifiers::CONTROL);
    assert_eq!(h.app.last_copy.as_deref(), Some("parser"));
    assert_eq!(h.app.view.as_ref().unwrap().message.text(), "Fix the ");
    // With nothing selected, Ctrl+C quits as always.
    h.key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(h.app.quit);
}

/// Drag from `(x, y)` to `(x2, y2)` with the left button. Never counts as a double-click.
fn drag(h: &mut Harness, (x, y): (u16, u16), (x2, y2): (u16, u16)) {
    h.app.last_click = None;
    mouse_at(h, MouseEventKind::Down(MouseButton::Left), x, y);
    mouse_at(h, MouseEventKind::Drag(MouseButton::Left), x2, y2);
    mouse_at(h, MouseEventKind::Up(MouseButton::Left), x2, y2);
    h.app.last_click = None;
}

/// Whether the Commit pane is a full-width row at the bottom of the main area.
fn detail_is_row(h: &Harness) -> bool {
    let (m, d) = (h.app.areas.main, h.app.areas.detail);
    assert_eq!(d.y + d.height, if d.x == 0 { m.height } else { h.app.areas.columns.height });
    d.x == m.x && d.width == m.width
}

#[test]
fn narrow_window_moves_commit_pane_to_a_bottom_row() {
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    assert!(!detail_is_row(&h));
    h.resize(120, 40);
    assert!(detail_is_row(&h));
    let (g, d) = (h.app.areas.graph, h.app.areas.detail);
    assert_eq!((g.x + g.width, g.y + g.height), (120, d.y), "History takes the freed width, above the row");
    assert_eq!(d.height, crate::config::DEFAULT_DETAIL_HEIGHT);

    // The switch is where History would drop under its minimum.
    h.resize(156, 40);
    assert!(!detail_is_row(&h));
    assert_eq!(h.app.areas.graph.width, crate::ui::MIN_HISTORY_WIDTH);
    h.resize(155, 40);
    assert!(detail_is_row(&h));
    // Hiding a pane makes room for the column again.
    h.resize(130, 40);
    assert!(detail_is_row(&h));
    h.app.toggle_repos_pane();
    h.draw();
    assert!(!detail_is_row(&h));
    h.app.toggle_repos_pane();

    // Widening the column stops short of flipping the layout.
    h.resize(170, 48);
    let d = h.app.areas.detail;
    drag(&mut h, (d.x, d.y + 3), (62, d.y + 3));
    assert!(!detail_is_row(&h));
    assert_eq!(h.app.areas.graph.width, crate::ui::MIN_HISTORY_WIDTH);
}

#[test]
fn bottom_row_stacks_under_the_diff_and_resizes() {
    use crate::app::view::FileSection;
    use crate::ui::hit::{Button, Split};
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = staging_harness(t.path());
    h.resize(120, 40);

    // Files on the left, the message box on the right.
    let file = h.app.hits.rect_of(Hit::DetailRow(0)).unwrap();
    let msg = h.app.hits.rect_of(Hit::Pane(Pane::Message)).unwrap();
    assert!(file.x + file.width < msg.x, "{file:?} {msg:?}");
    assert!(h.app.hits.rect_of(Hit::Splitter(Split::Message)).is_none());

    // The header resizes the row, and its buttons still work.
    let d = h.app.areas.detail;
    drag(&mut h, (60, d.y), (60, d.y - 5));
    assert_eq!(h.app.areas.detail.y, d.y - 5);
    let saved = crate::config::Config::load(&t.path().join("cfg").join("config.toml")).unwrap();
    assert_eq!(saved.ui.detail_height, d.height + 5);
    for _ in 0..2 {
        mouse_at(&mut h, MouseEventKind::Down(MouseButton::Left), 60, d.y - 5);
        mouse_at(&mut h, MouseEventKind::Up(MouseButton::Left), 60, d.y - 5);
    }
    assert_eq!(h.app.areas.detail, d, "double-click resets");
    let tree = h.app.config.ui.file_tree;
    h.click_hit(Hit::Button(Button::ToggleFileTree), MouseButton::Left);
    assert_ne!(h.app.config.ui.file_tree, tree);

    // With a file open: columns, diff, Commit pane, top to bottom.
    select_file(&mut h, FileSection::Unstaged, "a.txt");
    let row = h.app.view.as_ref().unwrap().detail_list.sel;
    h.click_hit(Hit::DetailRow(row), MouseButton::Left);
    h.settle();
    let a = h.app.areas;
    assert!(h.app.view.as_ref().unwrap().diff.is_some());
    assert!(detail_is_row(&h));
    assert_eq!(a.columns.y + a.columns.height, a.diff.y);
    assert_eq!(a.diff.y + a.diff.height, a.detail.y);
    for y in [a.diff.y - 3, a.diff.y + 2] {
        let from = h.app.areas.diff.y;
        drag(&mut h, (60, from), (60, y));
        assert_eq!(h.app.areas.diff.y, y, "the diff's border follows the pointer");
        assert_eq!(h.app.areas.detail, a.detail);
    }

    // Maximized, the diff covers everything.
    h.click_hit(Hit::Button(Button::DiffMaximize), MouseButton::Left);
    assert_eq!(h.app.areas.diff, h.app.areas.main);
    assert!(h.app.hits.rect_of(Hit::Pane(Pane::Detail)).is_none());
    h.click_hit(Hit::Button(Button::DiffMaximize), MouseButton::Left);
    assert!(detail_is_row(&h));

    for (w, rows) in [(80, 24), (40, 10), (10, 4), (3, 2), (1, 1)] {
        h.resize(w, rows);
    }
}

#[test]
fn bottom_row_shows_a_commit_side_by_side() {
    use crate::ui::hit::Split;
    let t = tempfile::tempdir().unwrap();
    let lines: Vec<String> = (0..60).map(|i| format!("line{i:02}")).collect();
    let mut h = commit_view_harness(t.path(), &lines.join("\n"));
    h.resize(120, 40);
    let r = h.app.areas.commit_msg;
    let file = h.app.hits.rect_of(Hit::DetailRow(0)).unwrap();
    assert!(r.x + r.width < file.x, "{r:?} {file:?}");
    assert_eq!(file.y, r.y, "both start at the top");
    assert!(h.app.hits.rect_of(Hit::Splitter(Split::CommitFiles)).is_none());
    let details = rect_text(&h, h.app.areas.detail);
    assert!(details.contains("t@e.com") && details.contains("root commit"), "{details}");
    for _ in 0..80 {
        mouse_at(&mut h, MouseEventKind::ScrollDown, r.x + 1, r.y + 1);
    }
    assert!(rect_text(&h, r).contains("line59"));
    for (w, rows) in [(80, 24), (40, 10), (10, 4), (3, 2), (1, 1)] {
        h.resize(w, rows);
    }
}

/// A dirty repo with two more branches, one in a folder, in a half-screen window.
fn compact_harness(t: &Path) -> (Harness, std::path::PathBuf) {
    let (mut h, repo) = staging_harness(t);
    for b in ["feature/long-branch-name-for-testing", "other"] {
        git(&repo, &["branch", b]);
    }
    h.app.dispatch(crate::app::actions::Action::Refresh);
    h.settle();
    h.resize(84, 53);
    (h, repo)
}

fn row_text(h: &Harness, y: u16) -> String {
    rect_text(h, ratatui::layout::Rect { x: 0, y, width: h.app.areas.main.width, height: 1 })
}

fn ref_row(h: &Harness, f: impl Fn(&crate::app::view::RefRow) -> bool) -> usize {
    h.app.view.as_ref().unwrap().ref_rows.iter().position(f).unwrap()
}

#[test]
fn compact_window_gives_history_the_full_width() {
    use crate::app::view::FileSection;
    use crate::ui::hit::{Button, Split};
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = compact_harness(t.path());
    let (g, d) = (h.app.areas.graph, h.app.areas.detail);
    assert_eq!((g.x, g.y, g.width), (0, 1, 84));
    assert_eq!((d.x, d.width), (0, 84));
    for hit in [
        Hit::Pane(Pane::Repos),
        Hit::Pane(Pane::Refs),
        Hit::Splitter(Split::Repos),
        Hit::Splitter(Split::Refs),
        // Nothing staged is selected, so there is nothing to unstage.
        Hit::Button(Button::UnstageSelected),
    ] {
        assert!(h.app.hits.rect_of(hit).is_none(), "{hit:?}");
    }
    let top = row_text(&h, 0);
    assert!(top.contains("pending * ▾") && top.contains("⎇ main ▾"), "{top}");
    let bottom = row_text(&h, 52);
    assert!(!bottom.contains("pending") && !bottom.contains("Branches") && bottom.contains("? Help"), "{bottom}");
    let screen = h.draw();
    assert!(screen.contains("✧") && screen.contains("Generate ") && !screen.contains("Generat…"), "{screen}");
    let r = h.app.hits.rect_of(Hit::Button(Button::AiGenerate)).unwrap();
    assert!(!row_text(&h, r.y).contains('…'), "{}", row_text(&h, r.y));

    // Tab stays among the panes on screen.
    for want in [Pane::Graph, Pane::Detail, Pane::Graph] {
        h.key(KeyCode::Tab);
        assert_eq!(h.app.focus, want);
    }

    // With a diff open, and in windows of any size, with and without a drawer.
    select_file(&mut h, FileSection::Unstaged, "a.txt");
    let row = h.app.view.as_ref().unwrap().detail_list.sel;
    h.click_hit(Hit::DetailRow(row), MouseButton::Left);
    h.settle();
    assert!(h.app.view.as_ref().unwrap().diff.is_some());
    for focus in [Pane::Detail, Pane::Repos, Pane::Refs] {
        h.app.set_focus(focus);
        for (w, rows) in [(84, 53), (80, 24), (40, 10), (24, 9), (10, 4), (3, 2), (1, 1)] {
            h.resize(w, rows);
            assert_eq!(h.app.focus, focus);
        }
    }
    // Too short for the top bar: the status bar names the repo and has the toggles.
    h.app.set_focus(Pane::Detail);
    h.resize(84, 7);
    let bottom = row_text(&h, 6);
    assert!(bottom.contains("pending") && bottom.contains("Branches"), "{bottom}");
}

#[test]
fn compact_drawers_open_and_close() {
    use crate::ui::hit::Button;
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = compact_harness(t.path());
    let graph_sel = h.app.view.as_ref().unwrap().graph.sel;

    for (key, pane, button) in [
        (KeyCode::Char('1'), Pane::Repos, Button::ShowRepos),
        (KeyCode::F(2), Pane::Repos, Button::ShowRepos),
        (KeyCode::Char('2'), Pane::Refs, Button::ShowRefs),
        (KeyCode::F(3), Pane::Refs, Button::ShowRefs),
    ] {
        h.key(key);
        assert_eq!(h.app.focus, pane);
        let r = h.app.hits.rect_of(Hit::Pane(pane)).unwrap();
        assert_eq!((r.x, r.y, r.width), (0, 1, crate::ui::DRAWER_WIDTH));
        h.key(KeyCode::Esc);
        assert!(!h.app.drawer_open() && h.app.hits.rect_of(Hit::Pane(pane)).is_none());

        // The name in the top bar opens it and closes it again.
        h.app.last_click = None;
        h.click_hit(Hit::Button(button), MouseButton::Left);
        assert_eq!(h.app.focus, pane);
        h.click_hit(Hit::Button(button), MouseButton::Left);
        assert!(!h.app.drawer_open());

        // A click beside it only closes it, and the wheel does not reach what is behind.
        for b in [MouseButton::Left, MouseButton::Right] {
            h.key(key);
            assert_eq!(h.app.hits.pane_at(80, 4), None);
            mouse_at(&mut h, MouseEventKind::Down(b), 80, 4);
            mouse_at(&mut h, MouseEventKind::Up(b), 80, 4);
            assert!(!h.app.drawer_open() && h.app.modals.is_empty());
            assert_eq!(h.app.view.as_ref().unwrap().graph.sel, graph_sel);
        }
    }
    // One drawer replaces the other.
    h.key(KeyCode::Char('1'));
    h.click_hit(Hit::Button(Button::ShowRefs), MouseButton::Left);
    assert_eq!(h.app.focus, Pane::Refs);
    let ui = &h.app.config.ui;
    assert!(ui.show_repos && ui.show_refs, "drawers leave the saved settings alone");

    // Opening a repo closes the drawer.
    h.key(KeyCode::Char('1'));
    let row = h.app.tree_rows.iter().position(|r| matches!(r, crate::workspace::tree::TreeRow::Clone { .. })).unwrap();
    h.app.last_click = None;
    h.click_hit(Hit::TreeRow(row), MouseButton::Left);
    assert!(h.app.drawer_open(), "a single click only selects");
    h.click_hit(Hit::TreeRow(row), MouseButton::Left);
    assert!(!h.app.drawer_open());
    h.settle();
}

#[test]
fn compact_branches_drawer_checks_out_and_filters() {
    use crate::app::view::RefRow;
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = compact_harness(t.path());

    // Folding a folder keeps the drawer open.
    h.key(KeyCode::Char('2'));
    let folder = ref_row(&h, |r| matches!(r, RefRow::Folder { .. }));
    h.app.view.as_mut().unwrap().refs_list.sel = folder;
    h.key(KeyCode::Enter);
    assert!(h.app.drawer_open());

    // Esc clears a filter first, then closes.
    h.key(KeyCode::Char('/'));
    for c in "oth".chars() {
        h.key(KeyCode::Char(c));
    }
    h.key(KeyCode::Enter);
    h.key(KeyCode::Esc);
    assert!(h.app.drawer_open() && h.app.view.as_ref().unwrap().filter.value.is_empty());
    h.key(KeyCode::Esc);
    assert!(!h.app.drawer_open());

    // Checking out a branch closes it.
    h.key(KeyCode::Char('2'));
    let other = ref_row(&h, |r| matches!(r, RefRow::Local(i) if *i == 2));
    h.app.view.as_mut().unwrap().refs_list.sel = other;
    h.key(KeyCode::Enter);
    assert!(!h.app.drawer_open());
    h.settle();
    assert!(row_text(&h, 0).contains("⎇ other ▾"), "{}", row_text(&h, 0));
}

#[test]
fn resizing_across_the_compact_width_and_splitter_limit() {
    use crate::ui::hit::Split;
    let t = tempfile::tempdir().unwrap();
    let (mut h, _repo) = compact_harness(t.path());
    h.resize(170, 48);
    h.key(KeyCode::Char('1'));
    h.resize(84, 53);
    assert_eq!(h.app.focus, Pane::Graph, "shrinking does not leave a drawer open");
    h.resize(170, 48);
    assert!(h.app.hits.rect_of(Hit::Splitter(Split::Repos)).is_some());
    assert!(h.app.hits.rect_of(Hit::Splitter(Split::Refs)).is_some());

    // Exactly wide enough for the default columns.
    h.resize(110, 48);
    assert!(!h.app.compact);
    h.resize(109, 48);
    assert!(h.app.compact);

    // Dragging a splitter stops before the columns would turn into drawers.
    for split in [Split::Repos, Split::Refs] {
        h.resize(120, 48);
        let r = h.app.hits.rect_of(Hit::Splitter(split)).unwrap();
        drag(&mut h, (r.x, 5), (r.x + 40, 5));
        assert!(!h.app.compact);
    }
    assert_eq!(h.app.config.ui.repo_width + h.app.config.ui.refs_width, 70);

    // Growing with a drawer open for a hidden pane does not strand the focus there.
    h.resize(170, 48);
    h.app.toggle_repos_pane();
    h.resize(84, 53);
    h.key(KeyCode::Char('1'));
    assert!(h.app.drawer_open());
    h.resize(170, 48);
    assert_eq!(h.app.focus, Pane::Graph);
}

#[test]
fn repo_rows_show_the_branch_only_when_it_fits() {
    let t = tempfile::tempdir().unwrap();
    let (mut h, repo) = compact_harness(t.path());
    git(&repo, &["checkout", "-q", "feature/long-branch-name-for-testing"]);
    h.app.dispatch(crate::app::actions::Action::Refresh);
    h.settle();
    let row = h.app.tree_rows.iter().position(|r| matches!(r, crate::workspace::tree::TreeRow::Clone { .. })).unwrap();
    for (width, shown) in [(30, false), (60, true)] {
        h.app.config.ui.repo_width = width;
        h.resize(200, 48);
        let text = rect_text(&h, h.app.hits.rect_of(Hit::TreeRow(row)).unwrap());
        assert!(text.contains("pending") && text.trim_end().ends_with(" *"), "{text}");
        assert_eq!(text.contains("feature/long-branch-name-for-testing"), shown, "{text}");
        assert!(!text.contains('…') && text.contains("feature") == shown, "{text}");
    }
}

/// A bare remote cloned as `names` under `root`, each registered in a config saved with
/// `auto_fetch`. Returns the config path, a clone to push from, and the registered clones.
fn auto_fetch_setup(
    root: &Path,
    names: &[&str],
    auto_fetch: crate::config::AutoFetchConfig,
) -> (std::path::PathBuf, std::path::PathBuf, Vec<std::path::PathBuf>) {
    let bare = root.join("remote.git");
    git(root, &["init", "-q", "--bare", "-b", "main", &bare.to_string_lossy()]);
    let source = root.join("source");
    git(root, &["clone", "-q", &bare.to_string_lossy(), "source"]);
    setup_repo(&source);
    git(&source, &["checkout", "-q", "-B", "main"]);
    git(&source, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&source, &["push", "-q", "-u", "origin", "main"]);
    let mut cfg = crate::config::Config { auto_fetch, ..Default::default() };
    let mut clones = Vec::new();
    for n in names {
        git(root, &["clone", "-q", &bare.to_string_lossy(), n]);
        setup_repo(&root.join(n));
        clones.push(crate::workspace::registry::normalize_path(&root.join(n)));
        crate::workspace::registry::add(&mut cfg, &root.join(n)).unwrap();
    }
    let config_path = root.join("cfg").join("config.toml");
    cfg.save(&config_path).unwrap();
    (config_path, source, clones)
}

fn push_commit(source: &Path) {
    git(source, &["commit", "-q", "--allow-empty", "-m", "incoming"]);
    git(source, &["push", "-q"]);
}

/// Run the sweep that is due to its end. Returns the repos in the order they started and the
/// most that ran at once.
fn run_sweep(h: &mut Harness) -> (Vec<std::path::PathBuf>, usize) {
    let (mut order, mut most) = (Vec::new(), 0);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.app.auto_fetch_tick();
        let auto = &h.app.auto_fetch;
        most = most.max(auto.running.len());
        for p in &auto.running {
            if !order.contains(p) {
                order.push(p.clone());
            }
        }
        if auto.running.is_empty() && auto.queue.is_empty() {
            break;
        }
        if let Ok(ev) = h.rx.recv_timeout(Duration::from_millis(100)) {
            h.app.handle_event(ev);
        }
        assert!(Instant::now() < deadline, "the sweep did not finish");
    }
    h.settle();
    (order, most)
}

fn behind(h: &Harness, repo: &Path) -> usize {
    h.app.entries[h.app.entry_index(repo).unwrap()].summary.as_ref().unwrap().behind
}

#[test]
fn auto_fetch_shows_incoming_commits_quietly() {
    let t = tempfile::tempdir().unwrap();
    let (config, source, clones) = auto_fetch_setup(t.path(), &["one", "two", "three"], Default::default());
    let mut h = Harness::new(&config);
    h.app.open_repo(clones[1].clone());
    h.settle();
    push_commit(&source);
    h.app.toast = None;

    // Not armed: nothing is fetched.
    assert!(run_sweep(&mut h).0.is_empty());

    h.app.start_auto_fetch();
    let (order, most) = run_sweep(&mut h);
    assert_eq!(order, [clones[1].clone(), clones[0].clone(), clones[2].clone()], "the open repo goes first");
    assert_eq!(most, 1);
    for c in &clones {
        assert_eq!(behind(&h, c), 1, "{}", c.display());
    }
    assert!(h.app.modals.is_empty());
    assert!(h.app.toast.is_none());
    assert!(h.draw().contains("Pull ↓1"));

    // The next one is not due yet.
    assert!(run_sweep(&mut h).0.is_empty());
}

#[test]
fn auto_fetch_honors_parallel_and_off() {
    let t = tempfile::tempdir().unwrap();
    let cfg = crate::config::AutoFetchConfig { interval_minutes: 5, parallel: 2 };
    let (config, _, clones) = auto_fetch_setup(t.path(), &["one", "two", "three"], cfg);
    let mut h = Harness::new(&config);
    h.app.start_auto_fetch();
    h.app.auto_fetch_tick();
    assert_eq!((h.app.auto_fetch.running.len(), h.app.auto_fetch.queue.len()), (2, 1));
    // Its spinner shows, without a status bar label.
    let screen = h.draw();
    assert!(screen.contains(&format!("main {}", crate::ui::spin_frame(h.app.spinner))), "{screen}");
    assert!(!screen.contains("Fetch all"), "{screen}");
    let (order, most) = run_sweep(&mut h);
    assert_eq!((order.len(), most), (3, 2));

    // Opening a repo that is still waiting moves it to the front.
    h.app.start_auto_fetch();
    h.app.config.auto_fetch.parallel = 1;
    h.app.auto_fetch_tick();
    assert_eq!(h.app.auto_fetch.queue, &clones[1..]);
    h.app.open_repo(clones[2].clone());
    assert_eq!(h.app.auto_fetch.queue, [clones[2].clone(), clones[1].clone()]);

    // Turning it off drops what is waiting.
    h.app.config.auto_fetch.interval_minutes = 0;
    h.app.auto_fetch_tick();
    assert!(h.app.auto_fetch.queue.is_empty());
    h.settle();
    h.app.start_auto_fetch();
    assert!(run_sweep(&mut h).0.is_empty());
}

#[test]
fn auto_fetch_failure_is_quiet_and_does_not_stop_the_sweep() {
    let t = tempfile::tempdir().unwrap();
    let (config, source, clones) = auto_fetch_setup(t.path(), &["one", "two"], Default::default());
    let good_url = t.path().join("remote.git").to_string_lossy().into_owned();
    git(&clones[0], &["remote", "set-url", "origin", &t.path().join("nowhere.git").to_string_lossy()]);
    push_commit(&source);
    let mut h = Harness::new(&config);
    for _ in 0..2 {
        h.app.start_auto_fetch();
        assert_eq!(run_sweep(&mut h).0.len(), 2);
    }
    assert_eq!(behind(&h, &clones[1]), 1);
    assert!(h.app.modals.is_empty());
    let logged = h.app.history.iter().filter(|l| l.contains("Auto-fetch failed")).count();
    assert_eq!(logged, 1, "{:?}", h.app.history);
    let row = h.app.tree_index_of(Some(&clones[0])).unwrap();
    let tip = |h: &Harness| h.app.tooltip_for(Hit::TreeRow(row)).unwrap().join("\n");
    assert!(tip(&h).contains("Auto-fetch failed: fatal:"), "{}", tip(&h));

    git(&clones[0], &["remote", "set-url", "origin", &good_url]);
    h.app.start_auto_fetch();
    run_sweep(&mut h);
    assert!(!tip(&h).contains("Auto-fetch failed"));
}

#[test]
fn pull_waits_for_an_auto_fetch_of_the_same_repo() {
    let t = tempfile::tempdir().unwrap();
    let (config, source, clones) = auto_fetch_setup(t.path(), &["one"], Default::default());
    let mut h = Harness::new(&config);
    h.app.open_repo(clones[0].clone());
    h.settle();
    push_commit(&source);
    h.app.start_auto_fetch();
    h.app.auto_fetch_tick();
    assert!(h.app.auto_fetch.is_running(&clones[0]));

    h.app.dispatch(crate::app::actions::Action::Pull);
    assert!(h.app.running.is_empty());
    assert!(h.app.toast.as_ref().unwrap().0.contains("Waiting for auto-fetch"));
    // Nor is a repo deleted under a running fetch.
    h.app.dispatch(crate::app::actions::Action::DeleteRepo { path: clones[0].clone(), worktree_of: None });
    assert!(clones[0].exists() && h.app.view.is_some());

    h.settle();
    let log = cli::run(&GitCmd::new(&clones[0], ["log", "-1", "--format=%s"])).unwrap();
    assert_eq!(log.stdout.trim(), "incoming");
    assert!(h.app.modals.is_empty());

    // The other way round, a sweep passes over a repo with a pull running.
    h.app.dispatch(crate::app::actions::Action::Pull);
    h.app.start_auto_fetch();
    h.app.auto_fetch_tick();
    assert!(h.app.auto_fetch.running.is_empty());
    assert_eq!(h.app.auto_fetch.queue.len(), 1);
    h.settle();
}

#[test]
fn auto_fetch_covers_an_open_worktree_and_its_main_clone_once() {
    let t = tempfile::tempdir().unwrap();
    let (config, _, clones) = auto_fetch_setup(t.path(), &["one", "two"], Default::default());
    let wt = t.path().join("one-wt");
    git(&clones[0], &["worktree", "add", "-q", "-b", "side", &wt.to_string_lossy()]);
    let mut h = Harness::new(&config);
    h.app.open_repo(wt);
    h.settle();
    h.app.start_auto_fetch();
    let open = h.app.repo_path().unwrap();
    assert_eq!(run_sweep(&mut h).0, [open, clones[1].clone()]);
}

#[test]
fn auto_fetch_settings_form() {
    let t = tempfile::tempdir().unwrap();
    let (config, _, _) = auto_fetch_setup(t.path(), &["one"], Default::default());
    let mut h = Harness::new(&config);
    h.app.repos_header_menu(1, 1);
    let item = match h.app.modals.last() {
        Some(Modal::Menu(m)) => m.items.iter().position(|i| i.label == "Auto-Fetch Settings…").unwrap(),
        _ => panic!("expected the Repos menu"),
    };
    h.draw();
    h.click_hit(Hit::Modal(crate::ui::hit::ModalHit::Item(item)), MouseButton::Left);
    let retype = |h: &mut Harness, s: &str| {
        h.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL);
        s.chars().for_each(|c| h.key(KeyCode::Char(c)));
    };
    retype(&mut h, "soon");
    h.key(KeyCode::Enter);
    assert!(h.draw().contains("Minutes must be a whole number"));
    retype(&mut h, "15");
    h.key(KeyCode::Tab);
    retype(&mut h, "0");
    h.key(KeyCode::Enter);
    assert!(h.draw().contains("Fetches at once must be"));
    retype(&mut h, "3");
    h.key(KeyCode::Enter);
    assert!(h.app.modals.is_empty());
    let saved = crate::config::Config::load(&config).unwrap().auto_fetch;
    assert_eq!((saved.interval_minutes, saved.parallel), (15, 3));
    assert!(h.app.auto_fetch.next_sweep.is_some());
}

// ----- History selection follows the checked-out branch -----

/// What is selected in History: "WIP" or the commit's subject. The detail pane must agree.
fn selected(h: &Harness) -> String {
    use crate::app::view::DetailMode;
    let v = h.app.view.as_ref().unwrap();
    assert_eq!(v.pending_select, None);
    match (v.selected_commit(), &v.detail) {
        (Some(c), DetailMode::Commit(d)) if d.oid == c.oid => c.summary.clone(),
        (None, DetailMode::Wip) => "WIP".into(),
        (c, d) => panic!("selected {c:?} but showing {d:?}"),
    }
}

/// A clean repo with commits "one", "two", "three" on main, open in a harness.
fn tip_harness(t: &Path) -> (Harness, std::path::PathBuf) {
    let repo = t.join("tip");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    setup_repo(&repo);
    for m in ["one", "two", "three"] {
        std::fs::write(repo.join("a.txt"), m).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", m]);
    }
    let repo = crate::workspace::registry::normalize_path(&repo);
    let config_path = t.join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    let mut h = Harness::new(&config_path);
    h.app.open_repo(repo.clone());
    h.settle();
    (h, repo)
}

fn refresh(h: &mut Harness) {
    h.app.refresh(false);
    h.settle();
}

#[test]
fn opening_a_repo_selects_the_checked_out_tip() {
    let t = tempfile::tempdir().unwrap();
    let (mut h, repo) = tip_harness(t.path());
    assert_eq!(selected(&h), "three");

    // The older commit selected when leaving is not restored.
    select_commit(&mut h, 2);
    assert_eq!(selected(&h), "one");
    h.app.open_repo(repo.clone());
    h.settle();
    assert_eq!(selected(&h), "three");

    // The checked-out branch wins over newer commits on other branches.
    git(&repo, &["checkout", "-q", "-b", "old", "HEAD~1"]);
    h.app.open_repo(repo.clone());
    h.settle();
    assert_eq!(h.app.view.as_ref().unwrap().commits[0].summary, "three");
    assert_eq!(selected(&h), "two");

    std::fs::write(repo.join("a.txt"), "edit").unwrap();
    h.app.open_repo(repo);
    h.settle();
    assert_eq!(selected(&h), "WIP");
}

#[test]
fn committing_selects_the_new_tip() {
    let t = tempfile::tempdir().unwrap();
    let (mut h, repo) = tip_harness(t.path());
    let commit = |h: &mut Harness, msg: &str| {
        h.app.view.as_mut().unwrap().message.set_text(msg);
        h.app.focus = Pane::Message;
        h.key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL);
        h.settle();
    };

    // A partial commit stays on the changes that are left.
    std::fs::write(repo.join("a.txt"), "4").unwrap();
    std::fs::write(repo.join("b.txt"), "4").unwrap();
    git(&repo, &["add", "a.txt"]);
    refresh(&mut h);
    commit(&mut h, "four");
    assert_eq!(h.app.view.as_ref().unwrap().commits[0].summary, "four");
    assert_eq!(selected(&h), "WIP");
    assert_eq!(h.app.focus, Pane::Message);

    // Committing the rest selects the commit, and leaves the hidden message box.
    git(&repo, &["add", "-A"]);
    refresh(&mut h);
    commit(&mut h, "five");
    assert_eq!(selected(&h), "five");
    assert_eq!(h.app.focus, Pane::Graph);

    // So does a commit made outside the app, even from an older commit.
    select_commit(&mut h, 3);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "six"]);
    refresh(&mut h);
    assert_eq!(selected(&h), "six");
}

#[test]
fn new_changes_are_selected_only_from_a_clean_head() {
    let t = tempfile::tempdir().unwrap();
    let (mut h, repo) = tip_harness(t.path());
    std::fs::write(repo.join("a.txt"), "x").unwrap();
    refresh(&mut h);
    assert_eq!(selected(&h), "WIP");

    // Further changes leave the selection alone.
    select_commit(&mut h, 0);
    std::fs::write(repo.join("b.txt"), "x").unwrap();
    refresh(&mut h);
    assert_eq!(selected(&h), "three");

    // Losing the WIP row keeps a selected commit, and moves off the WIP row to HEAD.
    git(&repo, &["stash", "-q", "-u"]);
    refresh(&mut h);
    assert_eq!(selected(&h), "three");
    std::fs::write(repo.join("a.txt"), "y").unwrap();
    refresh(&mut h);
    assert_eq!(selected(&h), "WIP");
    git(&repo, &["checkout", "-q", "--", "a.txt"]);
    refresh(&mut h);
    assert_eq!(selected(&h), "three");

    // An older commit stays selected.
    select_commit(&mut h, 1);
    std::fs::write(repo.join("a.txt"), "z").unwrap();
    refresh(&mut h);
    assert_eq!(selected(&h), "two");
}

#[test]
fn refs_and_status_can_land_in_either_order() {
    use crate::event::JobMsg;
    for refs_first in [true, false] {
        let t = tempfile::tempdir().unwrap();
        let (mut h, repo) = tip_harness(t.path());
        std::fs::write(repo.join("a.txt"), "4").unwrap();
        refresh(&mut h);
        assert_eq!(selected(&h), "WIP");
        git(&repo, &["commit", "-q", "-am", "four"]);

        let v = h.app.view.as_mut().unwrap();
        v.refresh_jobs = 2;
        let (epoch, seq) = (v.epoch, v.refresh_seq);
        let refs = JobMsg::Refs { epoch, result: Ok(crate::git::read::refs(&repo).unwrap()) };
        let status = JobMsg::Status { epoch, seq, result: Ok(crate::git::read::status(&repo).unwrap()) };
        for job in if refs_first { [refs, status] } else { [status, refs] } {
            h.app.handle_event(AppEvent::Job(job));
        }
        h.settle();
        assert_eq!(selected(&h), "four", "refs first: {refs_first}");
    }
}

/// A clone with two uninitialized submodules, registered in a config next to it.
fn submodule_clone(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    for name in ["lib", "super"] {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        setup_repo(&dir);
        std::fs::write(dir.join("x"), "x\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "root"]);
    }
    let sup = root.join("super");
    let url = root.join("lib").to_string_lossy().replace('\\', "/");
    for p in ["deps/one", "deps/two"] {
        git(&sup, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &url, p]);
    }
    git(&sup, &["commit", "-q", "-m", "submodules"]);
    git(root, &["clone", "-q", &sup.to_string_lossy(), "copy"]);
    let repo = crate::workspace::registry::normalize_path(&root.join("copy"));
    let config_path = root.join("cfg").join("config.toml");
    let mut cfg = crate::config::Config::default();
    crate::workspace::registry::add(&mut cfg, &repo).unwrap();
    cfg.save(&config_path).unwrap();
    (config_path, repo)
}

fn submodule_menu_label(h: &mut Harness, repo: &Path) -> Option<String> {
    let row = h
        .app
        .tree_rows
        .iter()
        .position(
            |r| matches!(r, crate::workspace::tree::TreeRow::Clone { entry, .. } if h.app.entries[*entry].path == repo),
        )
        .unwrap();
    h.click_hit(Hit::TreeRow(row), MouseButton::Right);
    let Some(Modal::Menu(m)) = h.app.modals.pop() else { panic!("no menu") };
    m.items.into_iter().map(|i| i.label).find(|l| l.starts_with("Initialize Submodules"))
}

#[test]
fn offers_to_initialize_submodules_on_open() {
    use crate::app::actions::Action;
    let t = tempfile::tempdir().unwrap();
    let (config, repo) = submodule_clone(t.path());
    let mut h = Harness::new(&config);
    assert_eq!(submodule_menu_label(&mut h, &repo).as_deref(), Some("Initialize Submodules (2)"));

    h.app.open_repo(repo.clone());
    h.settle();
    let screen = h.draw();
    for s in ["Initialize Submodules", "deps/one", "deps/two", "Not Now"] {
        assert!(screen.contains(s), "{s} missing:\n{screen}");
    }

    // Accept. Local-path submodules need the file protocol allowed.
    let Some(Modal::Confirm(c)) = h.app.modals.last_mut() else { panic!("no dialog") };
    let Action::Run { op, .. } = &mut c.action else { panic!("not an op") };
    assert!(op.cmds[0].args.ends_with(&["--".into(), "deps/one".into(), "deps/two".into()]));
    op.cmds[0].args.splice(0..0, ["-c".to_string(), "protocol.file.allow=always".to_string()]);
    h.key(KeyCode::Enter);
    h.settle();
    assert!(h.app.modals.is_empty());
    assert!(repo.join("deps/one/x").exists() && repo.join("deps/two/x").exists());
    assert!(h.app.view.as_ref().unwrap().refs.as_ref().unwrap().submodules.iter().all(|s| s.initialized));
    assert!(h.app.config.ui.submodule_prompt_declined.is_empty());

    // Nothing left to offer.
    assert_eq!(submodule_menu_label(&mut h, &repo), None);
    h.app.open_repo(repo);
    h.settle();
    assert!(h.app.modals.is_empty());
}

#[test]
fn declining_submodules_is_remembered() {
    let t = tempfile::tempdir().unwrap();
    let (config, repo) = submodule_clone(t.path());
    let mut h = Harness::new(&config);
    for how in ["esc", "n", "button"] {
        h.app.config.ui.submodule_prompt_declined.clear();
        h.app.open_repo(repo.clone());
        h.settle();
        assert!(matches!(h.app.modals.last(), Some(Modal::Confirm(_))), "{how}");
        match how {
            "esc" => h.key(KeyCode::Esc),
            "n" => h.key(KeyCode::Char('n')),
            _ => h.click_hit(Hit::Modal(crate::ui::hit::ModalHit::Cancel), MouseButton::Left),
        }
        assert!(h.app.modals.is_empty(), "{how}");
        assert_eq!(h.app.config.ui.submodule_prompt_declined, std::slice::from_ref(&repo), "{how}");
    }

    h.app.open_repo(repo.clone());
    h.settle();
    assert!(h.app.modals.is_empty());
    drop(h);
    let mut h = Harness::new(&config);
    h.app.open_repo(repo.clone());
    h.settle();
    assert!(h.app.modals.is_empty());

    // Still available from the menu, and removing the repo forgets the answer.
    assert!(submodule_menu_label(&mut h, &repo).is_some());
    h.app.dispatch(crate::app::actions::Action::RemoveRepo(repo));
    assert!(h.app.config.ui.submodule_prompt_declined.is_empty());
}

#[test]
fn submodule_offer_waits_its_turn() {
    let t = tempfile::tempdir().unwrap();
    let (config, repo) = submodule_clone(t.path());
    let mut h = Harness::new(&config);
    h.app.open_repo(repo);
    h.app.dispatch(crate::app::actions::Action::Help);
    h.settle();
    h.app.tick();
    assert!(matches!(h.app.modals[..], [Modal::Help { .. }]));

    h.key(KeyCode::Esc);
    h.app.focus = Pane::Message;
    h.app.tick();
    assert!(h.app.modals.is_empty());

    h.app.focus = Pane::Graph;
    h.app.tick();
    assert!(matches!(h.app.modals[..], [Modal::Confirm(_)]));
}
