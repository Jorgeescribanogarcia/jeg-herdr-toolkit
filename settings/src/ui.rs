//! The panel's interface. Each change is validated at once and applied to herdr half a second after
//! the last one (so holding → does not reload herdr twenty times). `u` goes back to what there was
//! when the panel was opened.

use std::cell::Cell;
use std::fs;
use std::io;
use std::time::{Duration, Instant};

use common::autostart::{Agent, AutostartSettings, Mode as AutostartMode, Profile};
use common::publish::label;
use common::settings::{CHECK_INTERVALS, Color as SettingsColor, Marketplace, Sort};
use common::{ICON_SETS, Settings, State, theme};
use ratatui::DefaultTerminal;
use ratatui::Frame;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton,
    MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::apply::{Env, save_and_reload};
use crate::herdr_config;
use crate::shortcuts::{clashes, key_to_herdr};

const DELAY: Duration = Duration::from_millis(500);

const fn rgb(c: [u8; 3]) -> Color {
    Color::Rgb(c[0], c[1], c[2])
}
const TEXT: Color = rgb(theme::TEXT);
const DIM: Color = rgb(theme::DIM);
const ACCENT: Color = rgb(theme::ACCENT);
const ERROR: Color = rgb(theme::ERROR);
const OK: Color = rgb(theme::OK);
const SELECTION_BG: Color = rgb(theme::SELECTION_BG);

/// One Dark.
const PALETTE: &[&str] =
    &["#e5c07b", "#e06c75", "#98c379", "#61afef", "#c678dd", "#56b6c2", "#abb2bf", "#5c6370", "#4b5263"];

/// Glyphs offered when changing a single icon: those of every set and a few more.
fn suggestions() -> Vec<char> {
    let extra = ['\u{f04b2}', '\u{f140b}', '\u{f06a9}', '\u{f0772}', '\u{f051f}', '\u{f03e6}', '\u{f0028}'];
    let mut all: Vec<char> = ICON_SETS.iter().flat_map(|s| s.glyphs).chain(extra).collect();
    let mut seen = std::collections::HashSet::new();
    all.retain(|g| seen.insert(*g));
    all
}

const SECTIONS: [&str; 7] = ["Icons", "Colours", "Viewer", "Shortcuts", "Marketplace", "Notes", "Autostart"];
const SHORTCUTS: [&str; 8] = [
    "Viewer on the right",
    "Viewer popup",
    "This panel",
    "Paste files / image",
    "Marketplace",
    "Repair moved folders",
    "VS Code",
    "Notes",
];
const MARKETPLACE_ROWS: [&str; 6] =
    ["Check at startup", "Also check every", "Mark all updates", "Default sort", "Hide non-Windows", "Hide installed"];
const NOTES_ROWS: [&str; 1] = ["Todo header"];

enum Mode {
    Normal,
    /// Typing a glyph code (`f05e0`) or a colour (`#rrggbb`).
    Typing {
        field: Field,
        text: String,
    },
    /// Waiting for the key combination of a shortcut.
    Capturing {
        which: usize,
        with_prefix: bool,
        candidate: Option<String>,
    },
    /// Editing one autostart profile's fields (workspace, folder, agent, mode, and, for Claude,
    /// remote control and skipping permissions).
    Profile {
        index: usize,
        row: usize,
    },
    /// Confirming that `skip_permissions` really should go on, before it does.
    ConfirmSkipPermissions {
        index: usize,
    },
}

#[derive(Clone, Copy)]
enum Field {
    Glyph(State),
    Color(State),
    TodoHeader,
    ProfileWorkspace(usize),
    ProfileFolder(usize),
}

/// How many fields a profile's sub-editor shows: the two Claude-only ones are hidden for any other
/// agent, matching `common::autostart::validate`'s rule instead of letting the UI build a state it rejects.
fn profile_field_rows(agent: Agent) -> usize {
    if agent == Agent::Claude { 6 } else { 4 }
}

fn cycle_agent(agent: Agent, step: i32) -> Agent {
    const ALL: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::Agy];
    let i = ALL.iter().position(|&a| a == agent).unwrap_or(0);
    ALL[(i as i32 + step).rem_euclid(ALL.len() as i32) as usize]
}

fn cycle_mode(mode: AutostartMode, step: i32) -> AutostartMode {
    const ALL: [AutostartMode; 3] = [AutostartMode::ResumeLast, AutostartMode::OpenPicker, AutostartMode::New];
    let i = ALL.iter().position(|&m| m == mode).unwrap_or(0);
    ALL[(i as i32 + step).rem_euclid(ALL.len() as i32) as usize]
}

fn agent_label(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "claude",
        Agent::Codex => "codex",
        Agent::Agy => "agy",
    }
}

fn mode_label(mode: AutostartMode) -> &'static str {
    match mode {
        AutostartMode::ResumeLast => "resume last",
        AutostartMode::OpenPicker => "open picker",
        AutostartMode::New => "new",
    }
}

/// Pure editing operations on the autostart profile list, wrapped so they can be tested without a
/// terminal (same pattern as the other sections' pure helpers).
struct AutostartEditor {
    settings: AutostartSettings,
}

impl AutostartEditor {
    fn toggle_enabled(&mut self) {
        self.settings.enabled = !self.settings.enabled;
    }

    /// A new profile with a unique placeholder workspace and folder, so it starts out valid: the
    /// user edits those in place instead of the panel rejecting an empty profile at once. The
    /// placeholder is the lowest-numbered `profile-N` not already in use, rather than one derived from
    /// the current list length: deleting a profile and adding another must not reuse a number still
    /// held by a profile that is still there.
    fn add_profile(&mut self) {
        let used: std::collections::HashSet<&str> =
            self.settings.profiles.iter().map(|p| p.workspace.as_str()).collect();
        let workspace = (1..)
            .map(|n| format!("profile-{n}"))
            .find(|candidate| !used.contains(candidate.as_str()))
            .expect("an infinite sequence of candidates always finds one not in a finite used set");
        self.settings.profiles.push(Profile {
            workspace,
            folder: ".".into(),
            agent: Agent::Claude,
            mode: AutostartMode::New,
            remote_control: false,
            skip_permissions: false,
        });
    }

    fn remove_profile(&mut self, index: usize) {
        if index < self.settings.profiles.len() {
            self.settings.profiles.remove(index);
        }
    }
}

struct Panel<'a> {
    env: &'a Env<'a>,
    defaults: &'a str,
    settings: Settings,
    at_open: Settings,
    /// The last thing herdr accepted: if a change fails, it goes back here.
    applied: Settings,
    section: usize,
    row: usize,
    mode: Mode,
    message: Option<(String, bool)>,
    pending: Option<Instant>,
    quit: bool,
    /// Whether the warning for turning `skip_permissions` on has already been shown and accepted
    /// once this session, so it is shown once per session rather than once per profile.
    skip_permissions_warned: bool,
    // Where each part was drawn in the last frame, to know what the mouse hits.
    menu_area: Cell<Rect>,
    options_area: Cell<Rect>,
}

pub fn run(env: &Env, defaults: &str) -> Result<(), Box<dyn std::error::Error>> {
    let (settings, warning) = Settings::load(&env.settings_dir);
    // If `config.toml` does not already hold what these settings generate (new install, or edited by
    // hand), it is applied without waiting for a change: opening the panel is enough to set things up.
    let config = fs::read_to_string(&env.config).unwrap_or_default();
    let out_of_date = herdr_config::apply(&config, &settings, &env.plugin).is_ok_and(|new| new != config);
    let mut panel = Panel::new(env, defaults, settings);
    panel.message = warning.map(|w| (format!("{w}. Showing the defaults."), true));
    panel.pending = out_of_date.then(Instant::now);
    let mut terminal = ratatui::init();
    execute!(io::stdout(), EnableMouseCapture)?;
    let result = panel.run(&mut terminal);
    // On exit the popup closes; if this fails there is no terminal to give the mouse back to.
    let _ = execute!(io::stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}

impl<'a> Panel<'a> {
    fn new(env: &'a Env<'a>, defaults: &'a str, settings: Settings) -> Panel<'a> {
        Panel {
            env,
            defaults,
            at_open: settings.clone(),
            applied: settings.clone(),
            settings,
            section: 0,
            row: 0,
            mode: Mode::Normal,
            message: None,
            pending: None,
            quit: false,
            skip_permissions_warned: false,
            menu_area: Cell::default(),
            options_area: Cell::default(),
        }
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<(), Box<dyn std::error::Error>> {
        while !self.quit {
            terminal.draw(|f| self.draw(f))?;
            if event::poll(Duration::from_millis(100))? {
                match event::read()? {
                    Event::Key(k) if k.kind == KeyEventKind::Press => self.key(k),
                    Event::Mouse(m) => self.mouse(m),
                    _ => {}
                }
            }
            if self.pending.is_some_and(|t| t.elapsed() >= DELAY) {
                self.apply();
            }
        }
        // Closing with a change not yet applied applies it: closing is not undoing.
        if self.pending.is_some() {
            self.apply();
        }
        Ok(())
    }

    fn apply(&mut self) {
        self.pending = None;
        match save_and_reload(self.env, &self.applied, &self.settings) {
            Ok(()) => {
                self.applied = self.settings.clone();
                self.message = Some(("Applied.".into(), false));
            }
            Err(e) => {
                self.settings = self.applied.clone();
                self.message = Some((e, true));
            }
        }
    }

    /// Tries a change: if it leaves the settings in an invalid state, it is not made and the reason is shown.
    fn change(&mut self, change: impl FnOnce(&mut Settings)) {
        let mut new = self.settings.clone();
        change(&mut new);
        // Picking the set's own icon again means «follow the set», not a custom icon that looks the same.
        new.normalize();
        match new.validate() {
            Ok(()) => {
                self.settings = new;
                self.pending = Some(Instant::now());
                self.message = None;
            }
            Err(e) => self.message = Some((e, true)),
        }
    }

    fn rows(&self) -> usize {
        match self.section {
            0 => 1 + State::ALL.len(),
            1 => State::ALL.len(),
            2 => 5,
            3 => SHORTCUTS.len(),
            4 => MARKETPLACE_ROWS.len(),
            5 => NOTES_ROWS.len(),
            // "Enabled", one row per profile, and the "Add profile" row.
            6 => 2 + self.settings.autostart.profiles.len(),
            section => unreachable!("there is no section {section}"),
        }
    }

    // --- Keyboard -------------------------------------------------------------------------------

    fn key(&mut self, k: KeyEvent) {
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => self.normal_key(k),
            Mode::Typing { field, text } => self.typing_key(k, field, text),
            Mode::Capturing { which, with_prefix, candidate } => self.capturing_key(k, which, with_prefix, candidate),
            Mode::Profile { index, row } => self.profile_key(k, index, row),
            Mode::ConfirmSkipPermissions { index } => self.confirm_skip_key(k, index),
        }
    }

    fn normal_key(&mut self, k: KeyEvent) {
        let last = self.rows() - 1;
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => self.quit = true,
            KeyCode::Up | KeyCode::Char('k') => self.row = self.row.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.row = (self.row + 1).min(last),
            KeyCode::Tab => self.go_to_section((self.section + 1) % SECTIONS.len()),
            KeyCode::BackTab => self.go_to_section((self.section + SECTIONS.len() - 1) % SECTIONS.len()),
            KeyCode::Char(c @ '1'..='7') => self.go_to_section(c as usize - '1' as usize),
            KeyCode::Left | KeyCode::Char('h') => self.adjust(-1),
            KeyCode::Right | KeyCode::Char('l') => self.adjust(1),
            KeyCode::Enter => self.edit(),
            KeyCode::Backspace | KeyCode::Delete => self.reset(),
            KeyCode::Char('b') if self.section == 1 => {
                let state = State::ALL[self.row];
                self.change(|s| {
                    let mut color = s.color(state);
                    color.bold = !color.bold;
                    s.colors.insert(state, color);
                });
            }
            KeyCode::Char('u') => {
                self.settings = self.at_open.clone();
                self.pending = Some(Instant::now());
                self.message = Some(("Undone: back to what there was when the panel opened.".into(), false));
            }
            _ => {}
        }
    }

    /// The selected row is a status icon with a custom glyph (not the set's).
    fn on_custom_icon(&self) -> bool {
        self.section == 0 && self.row > 0 && self.settings.icons.overrides.contains_key(&State::ALL[self.row - 1])
    }

    fn go_to_section(&mut self, section: usize) {
        self.section = section;
        self.row = 0;
        self.message = None;
    }

    /// Click on the menu: that section. Click on an option: selects it; if it was already selected,
    /// changes it like Enter (on the set's `◀`, backwards). Right click: changes backwards. Wheel: moves.
    fn mouse(&mut self, m: MouseEvent) {
        if !matches!(self.mode, Mode::Normal) {
            return;
        }
        let point = Position::new(m.column, m.row);
        let (menu, options) = (self.menu_area.get(), self.options_area.get());
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) if menu.contains(point) => {
                let i = (m.row - menu.y) as usize;
                if i < SECTIONS.len() {
                    self.go_to_section(i);
                }
            }
            MouseEventKind::Down(button @ (MouseButton::Left | MouseButton::Right)) if options.contains(point) => {
                let row = (m.row - options.y) as usize;
                if row >= self.rows() {
                    return;
                }
                let already_selected = row == self.row;
                self.row = row;
                // The value starts after the indent and the name (`  {name:<20}`); the set's `◀` is there.
                let on_back_arrow = m.column == options.x + 22;
                match button {
                    MouseButton::Right => self.adjust(-1),
                    _ if !already_selected => {}
                    _ if (self.section, row) == (0, 0) && on_back_arrow => self.adjust(-1),
                    _ => self.edit(),
                }
            }
            MouseEventKind::ScrollDown => self.row = (self.row + 1).min(self.rows() - 1),
            MouseEventKind::ScrollUp => self.row = self.row.saturating_sub(1),
            _ => {}
        }
    }

    /// ←→: the set, the single icon, the colour or the row's number, backwards or forwards.
    fn adjust(&mut self, step: i32) {
        let wrap = |i: usize, n: usize| ((i as i32 + step).rem_euclid(n as i32)) as usize;
        match (self.section, self.row) {
            (0, 0) => {
                let i = ICON_SETS.iter().position(|s| s.id == self.settings.icons.set).unwrap_or(0);
                let next = ICON_SETS[wrap(i, ICON_SETS.len())].id;
                self.change(|s| s.icons.set = next.into());
            }
            (0, row) => {
                let state = State::ALL[row - 1];
                let options = suggestions();
                let i = options.iter().position(|&g| g == self.settings.glyph(state)).unwrap_or(0);
                // Skips the ones another state already uses, to avoid hitting «same icon» at every step.
                for turn in 1..=options.len() as i32 {
                    let glyph = options[(i as i32 + step * turn).rem_euclid(options.len() as i32) as usize];
                    if State::ALL.iter().all(|&s| s == state || self.settings.glyph(s) != glyph) {
                        self.change(|s| {
                            s.icons.overrides.insert(state, glyph);
                        });
                        return;
                    }
                }
            }
            (1, row) => {
                let state = State::ALL[row];
                let current = self.settings.color(state);
                let i = PALETTE.iter().position(|&c| c == current.hex).unwrap_or(PALETTE.len() - 1);
                let hex = PALETTE[wrap(i, PALETTE.len())];
                self.change(|s| {
                    s.colors.insert(state, SettingsColor { hex: hex.into(), bold: current.bold });
                });
            }
            (2, 0) => self.change(|s| s.viewer.popup_width = add(s.viewer.popup_width, step * 5, 30, 100)),
            (2, 1) => self.change(|s| s.viewer.popup_height = add(s.viewer.popup_height, step * 5, 30, 100)),
            (2, 2) => self.change(|s| s.viewer.tree_width = add(s.viewer.tree_width, step * 5, 20, 60)),
            (2, 3) => self.change(|s| s.viewer.show_ignored = !s.viewer.show_ignored),
            (2, 4) => self.change(|s| s.viewer.refresh_secs = add(s.viewer.refresh_secs as u8, step, 1, 60).into()),
            (4, row) => self.change(|s| adjust_marketplace(&mut s.marketplace, row, step)),
            (6, 0) => self.change(|s| {
                let mut e = AutostartEditor { settings: std::mem::take(&mut s.autostart) };
                e.toggle_enabled();
                s.autostart = e.settings;
            }),
            _ => {}
        }
    }

    fn edit(&mut self) {
        self.message = None;
        self.mode = match (self.section, self.row) {
            (0, 0) => return self.adjust(1),
            (0, row) => Mode::Typing { field: Field::Glyph(State::ALL[row - 1]), text: String::new() },
            (1, row) => Mode::Typing { field: Field::Color(State::ALL[row]), text: String::new() },
            (2, _) | (4, _) => return self.adjust(1),
            (3, which) => Mode::Capturing { which, with_prefix: true, candidate: None },
            // The only free text: typing starts from what there is, to correct it instead of retyping it.
            (5, _) => Mode::Typing { field: Field::TodoHeader, text: self.settings.notes.todo_header.clone() },
            (6, 0) => return self.adjust(1),
            (6, row) if row == self.settings.autostart.profiles.len() + 1 => {
                self.change(|s| {
                    let mut e = AutostartEditor { settings: std::mem::take(&mut s.autostart) };
                    e.add_profile();
                    s.autostart = e.settings;
                });
                return;
            }
            (6, row) => Mode::Profile { index: row - 1, row: 0 },
            (section, _) => unreachable!("there is no section {section}"),
        };
    }

    /// ⌫ returns a single icon to its set's, or a colour to the default.
    fn reset(&mut self) {
        match (self.section, self.row) {
            (0, row) if row > 0 => {
                let state = State::ALL[row - 1];
                self.change(|s| {
                    s.icons.overrides.remove(&state);
                });
            }
            (1, row) => {
                let state = State::ALL[row];
                self.change(|s| {
                    s.colors.remove(&state);
                });
            }
            (4, row) => self.change(|s| reset_marketplace(&mut s.marketplace, row)),
            (5, _) => self.change(|s| s.notes.todo_header.clear()),
            (6, row) if row >= 1 && row <= self.settings.autostart.profiles.len() => {
                let index = row - 1;
                self.change(|s| {
                    let mut e = AutostartEditor { settings: std::mem::take(&mut s.autostart) };
                    e.remove_profile(index);
                    s.autostart = e.settings;
                });
                self.row = self.row.min(self.rows().saturating_sub(1));
            }
            _ => {}
        }
    }

    fn typing_key(&mut self, k: KeyEvent, field: Field, mut text: String) {
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Backspace => drop(text.pop()),
            KeyCode::Char(c) => text.push(c),
            KeyCode::Enter => {
                match field {
                    Field::Glyph(state) => {
                        let mut error = None;
                        self.change(|s| error = set_glyph_from_text(s, state, &text).err());
                        if let Some(e) = error {
                            self.message = Some((e, true));
                        }
                    }
                    Field::Color(state) => {
                        let hex = format!("#{}", text.trim_start_matches('#').to_lowercase());
                        let bold = self.settings.color(state).bold;
                        self.change(|s| {
                            s.colors.insert(state, SettingsColor { hex, bold });
                        });
                    }
                    Field::TodoHeader => self.change(|s| s.notes.todo_header = text.trim().to_string()),
                    Field::ProfileWorkspace(index) => {
                        self.change(|s| {
                            if let Some(p) = s.autostart.profiles.get_mut(index) {
                                p.workspace = text.trim().to_string();
                            }
                        });
                        self.mode = Mode::Profile { index, row: 0 };
                    }
                    Field::ProfileFolder(index) => {
                        self.change(|s| {
                            if let Some(p) = s.autostart.profiles.get_mut(index) {
                                p.folder = text.trim().to_string();
                            }
                        });
                        self.mode = Mode::Profile { index, row: 1 };
                    }
                }
                return;
            }
            _ => {}
        }
        self.mode = Mode::Typing { field, text };
    }

    fn capturing_key(&mut self, k: KeyEvent, which: usize, mut with_prefix: bool, mut candidate: Option<String>) {
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Tab => {
                with_prefix = !with_prefix;
                candidate = None;
            }
            KeyCode::Enter if candidate.is_some() => {
                let shortcut = candidate.unwrap_or_default();
                let used_by = self.clashes(&shortcut);
                if !used_by.is_empty() {
                    self.message = Some((format!("{shortcut} is already used by: {}", used_by.join(", ")), true));
                    return;
                }
                self.change(|s| s.shortcuts.set(which, shortcut));
                return;
            }
            _ => candidate = key_to_herdr(k, with_prefix),
        }
        self.mode = Mode::Capturing { which, with_prefix, candidate };
    }

    fn clashes(&self, shortcut: &str) -> Vec<String> {
        let config = fs::read_to_string(&self.env.config).unwrap_or_default();
        clashes(shortcut, &config, self.defaults, &self.env.plugin)
    }

    fn profile(&self, index: usize) -> Option<&Profile> {
        self.settings.autostart.profiles.get(index)
    }

    fn profile_key(&mut self, k: KeyEvent, index: usize, row: usize) {
        let last = self.profile(index).map_or(0, |p| profile_field_rows(p.agent) - 1);
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return,
            KeyCode::Up | KeyCode::Char('k') => self.mode = Mode::Profile { index, row: row.saturating_sub(1) },
            KeyCode::Down | KeyCode::Char('j') => self.mode = Mode::Profile { index, row: (row + 1).min(last) },
            KeyCode::Left | KeyCode::Char('h') => self.profile_adjust(index, row, -1),
            KeyCode::Right | KeyCode::Char('l') => self.profile_adjust(index, row, 1),
            KeyCode::Enter => self.profile_edit(index, row),
            _ => self.mode = Mode::Profile { index, row },
        }
    }

    /// ←→ on a profile's sub-editor row.
    fn profile_adjust(&mut self, index: usize, row: usize, step: i32) {
        match row {
            2 => {
                let next = cycle_agent(self.profile(index).map_or(Agent::Claude, |p| p.agent), step);
                self.change(|s| {
                    if let Some(p) = s.autostart.profiles.get_mut(index) {
                        p.agent = next;
                        if next != Agent::Claude {
                            p.remote_control = false;
                            p.skip_permissions = false;
                        }
                    }
                });
                self.mode = Mode::Profile { index, row };
            }
            3 => {
                let next = cycle_mode(self.profile(index).map_or(AutostartMode::New, |p| p.mode), step);
                self.change(|s| {
                    if let Some(p) = s.autostart.profiles.get_mut(index) {
                        p.mode = next;
                    }
                });
                self.mode = Mode::Profile { index, row };
            }
            4 => {
                self.change(|s| {
                    if let Some(p) = s.autostart.profiles.get_mut(index) {
                        p.remote_control = !p.remote_control;
                    }
                });
                self.mode = Mode::Profile { index, row };
            }
            5 => self.toggle_skip_permissions(index),
            _ => self.mode = Mode::Profile { index, row },
        }
    }

    /// Enter on a profile's sub-editor row: free text opens typing, everything else is the same as ←→.
    fn profile_edit(&mut self, index: usize, row: usize) {
        match row {
            0 => {
                let text = self.profile(index).map_or_else(String::new, |p| p.workspace.clone());
                self.mode = Mode::Typing { field: Field::ProfileWorkspace(index), text };
            }
            1 => {
                let text = self.profile(index).map_or_else(String::new, |p| p.folder.clone());
                self.mode = Mode::Typing { field: Field::ProfileFolder(index), text };
            }
            row => self.profile_adjust(index, row, 1),
        }
    }

    /// Turning `skip_permissions` off never needs a confirmation; turning it on does, once per session.
    fn toggle_skip_permissions(&mut self, index: usize) {
        let currently_on = self.profile(index).is_some_and(|p| p.skip_permissions);
        if currently_on {
            self.change(|s| {
                if let Some(p) = s.autostart.profiles.get_mut(index) {
                    p.skip_permissions = false;
                }
            });
            self.mode = Mode::Profile { index, row: 5 };
        } else if self.skip_permissions_warned {
            self.change(|s| {
                if let Some(p) = s.autostart.profiles.get_mut(index) {
                    p.skip_permissions = true;
                }
            });
            self.mode = Mode::Profile { index, row: 5 };
        } else {
            self.mode = Mode::ConfirmSkipPermissions { index };
        }
    }

    fn confirm_skip_key(&mut self, k: KeyEvent, index: usize) {
        match k.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                self.skip_permissions_warned = true;
                self.change(|s| {
                    if let Some(p) = s.autostart.profiles.get_mut(index) {
                        p.skip_permissions = true;
                    }
                });
                self.mode = Mode::Profile { index, row: 5 };
            }
            KeyCode::Char('n') | KeyCode::Esc => self.mode = Mode::Profile { index, row: 5 },
            _ => self.mode = Mode::ConfirmSkipPermissions { index },
        }
    }

    // --- Drawing ------------------------------------------------------------------------------

    fn draw(&self, f: &mut Frame) {
        let [header, body, footer] =
            Layout::vertical([Constraint::Length(2), Constraint::Fill(1), Constraint::Length(2)]).areas(f.area());
        let title = Line::from(vec![
            Span::styled(" SETTINGS", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(" · herdr toolkit", Style::new().fg(DIM)),
        ]);
        f.render_widget(Paragraph::new(title).block(Block::new().borders(Borders::BOTTOM).border_style(DIM)), header);

        let [menu, options] = Layout::horizontal([Constraint::Length(18), Constraint::Fill(1)]).areas(body);
        self.menu_area.set(menu);
        self.options_area.set(options.inner(ratatui::layout::Margin::new(1, 0)));
        let lines: Vec<Line> = SECTIONS
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let selected = i == self.section;
                let style =
                    if selected { Style::new().fg(ACCENT).add_modifier(Modifier::BOLD) } else { Style::new().fg(TEXT) };
                Line::styled(format!(" {} {} {s}", if selected { '▸' } else { ' ' }, i + 1), style)
            })
            .collect();
        f.render_widget(Paragraph::new(lines).block(Block::new().borders(Borders::RIGHT).border_style(DIM)), menu);
        match self.mode {
            Mode::Profile { index, row } => self.draw_profile_editor(f, options, index, row),
            Mode::ConfirmSkipPermissions { index } => self.draw_profile_editor(f, options, index, 5),
            _ => self.draw_options(f, options),
        }

        let (text, color) = match (&self.mode, &self.message) {
            (Mode::Typing { field: Field::Glyph(_), text }, _) => {
                (format!(" Glyph code (e.g. f05e0), empty for the set's icon: {text}▏  ⏎ accept  Esc cancel"), ACCENT)
            }
            (Mode::Typing { field: Field::Color(_), text }, _) => {
                (format!(" Colour #rrggbb: {text}▏  ⏎ accept  Esc cancel"), ACCENT)
            }
            (Mode::Typing { field: Field::TodoHeader, text }, _) => {
                // A long header shows its end, where the cursor is.
                let room = usize::from(footer.width.saturating_sub(16));
                let tail: String = text.chars().skip(text.chars().count().saturating_sub(room)).collect();
                (format!(" Todo header: {tail}▏  ⏎ accept  Esc cancel"), ACCENT)
            }
            (Mode::Typing { field: Field::ProfileWorkspace(_), text }, _) => {
                (format!(" Workspace label: {text}▏  ⏎ accept  Esc cancel"), ACCENT)
            }
            (Mode::Typing { field: Field::ProfileFolder(_), text }, _) => {
                (format!(" Folder the agent opens in: {text}▏  ⏎ accept  Esc cancel"), ACCENT)
            }
            (Mode::ConfirmSkipPermissions { .. }, _) => (
                " ⚠ Like Claude Code's own --dangerously-skip-permissions: the agent runs without confirming \
                 anything. Turn it on? y/⏎ yes · n/Esc no"
                    .into(),
                ERROR,
            ),
            (Mode::Profile { .. }, _) => (
                " Autostart profile · ↑↓ field · ←→ change · ⏎ edit/change · Esc back to the list".into(),
                DIM,
            ),
            (Mode::Capturing { with_prefix, candidate, .. }, _) => {
                // Before any key is pressed it says whether the prefix will be used; after, the shortcut shows it.
                let before = match (candidate.is_some(), *with_prefix) {
                    (true, _) => "",
                    (false, true) => "with prefix: ",
                    (false, false) => "without prefix: ",
                };
                let shortcut = candidate.clone().unwrap_or_else(|| "…".into());
                let used_by = candidate.as_deref().map(|c| self.clashes(c)).unwrap_or_default();
                let state = if candidate.is_none() {
                    String::new()
                } else if used_by.is_empty() {
                    "  free".into()
                } else {
                    format!("  already used by: {}", used_by.join(", "))
                };
                (
                    format!(" Press the key ({before}{shortcut}){state}   Tab with/without prefix  ⏎ accept  Esc cancel"),
                    if used_by.is_empty() { ACCENT } else { ERROR },
                )
            }
            (_, Some((m, error))) => (format!(" {m}"), if *error { ERROR } else { OK }),
            _ if self.on_custom_icon() => (
                " Custom icon · ⌫ back to the set's icon · ←→ other icons · ⏎ type a code (empty: back to the set)"
                    .into(),
                ACCENT,
            ),
            _ => (
                " Click or 1-6: section · click: select and change (right: back) · ↑↓ ←→ ⏎ · ⌫ default · u undo · q close"
                    .into(),
                DIM,
            ),
        };
        f.render_widget(
            Paragraph::new(text)
                .style(Style::new().fg(color))
                .block(Block::new().borders(Borders::TOP).border_style(DIM)),
            footer,
        );
    }

    fn draw_options(&self, f: &mut Frame, area: Rect) {
        let s = &self.settings;
        let mut values: Vec<Vec<Span>> = Vec::new();
        match self.section {
            0 => {
                let set = ICON_SETS.iter().find(|i| i.id == s.icons.set).map_or("?", |i| i.name);
                values.push(vec![Span::raw(format!("◀ {set} ▶"))]);
                for state in State::ALL {
                    let origin = if s.icons.overrides.contains_key(&state) { "custom" } else { "from the set" };
                    values.push(vec![
                        Span::styled(s.glyph(state).to_string(), style_of(&s.color(state))),
                        Span::styled(format!("   ({origin})"), Style::new().fg(DIM)),
                    ]);
                }
            }
            1 => {
                for state in State::ALL {
                    let c = s.color(state);
                    let bold = if c.bold { "  bold" } else { "" };
                    values.push(vec![Span::styled("██ ", style_of(&c)), Span::raw(format!("{}{bold}", c.hex))]);
                }
            }
            2 => {
                let v = &s.viewer;
                for text in [
                    format!("{} %", v.popup_width),
                    format!("{} %", v.popup_height),
                    format!("{} %", v.tree_width),
                    if v.show_ignored { "shown, greyed out".into() } else { "hidden".into() },
                    format!("{} s", v.refresh_secs),
                ] {
                    values.push(vec![Span::raw(text)]);
                }
            }
            3 => {
                for shortcut in s.shortcuts.all() {
                    values.push(vec![Span::raw(shortcut.to_string())]);
                }
            }
            4 => values.extend(marketplace_values(&s.marketplace).map(|v| vec![Span::raw(format!("◀ {v} ▶"))])),
            5 => values.push(vec![match s.notes.todo_header.as_str() {
                "" => Span::styled("(none)", Style::new().fg(DIM)),
                header => Span::raw(header.to_string()),
            }]),
            6 => {
                values.push(vec![Span::raw(if s.autostart.enabled { "on" } else { "off" })]);
                for p in &s.autostart.profiles {
                    values.push(vec![Span::raw(format!(
                        "{} — {} — {}",
                        p.workspace,
                        agent_label(p.agent),
                        mode_label(p.mode)
                    ))]);
                }
                values.push(vec![Span::styled("⏎ to add", Style::new().fg(DIM))]);
            }
            section => unreachable!("there is no section {section}"),
        }
        let names: Vec<String> = match self.section {
            0 => std::iter::once("Style".to_string()).chain(State::ALL.iter().map(|s| s.label().to_string())).collect(),
            1 => State::ALL.iter().map(|s| s.label().to_string()).collect(),
            2 => ["Popup width", "Popup height", "Tree width", "Ignored by git", "Re-read every"]
                .map(String::from)
                .to_vec(),
            3 => SHORTCUTS.map(String::from).to_vec(),
            4 => MARKETPLACE_ROWS.map(String::from).to_vec(),
            5 => NOTES_ROWS.map(String::from).to_vec(),
            6 => std::iter::once("Enabled".to_string())
                .chain((1..=s.autostart.profiles.len()).map(|i| format!("Profile {i}")))
                .chain(std::iter::once("Add profile".to_string()))
                .collect(),
            section => unreachable!("there is no section {section}"),
        };
        let mut lines: Vec<Line> = names
            .into_iter()
            .zip(values)
            .enumerate()
            .map(|(i, (name, value))| {
                let mut parts = vec![Span::styled(format!("  {name:<20}"), Style::new().fg(TEXT))];
                parts.extend(value);
                let line = Line::from(parts);
                if i == self.row { line.style(Style::new().bg(SELECTION_BG)) } else { line }
            })
            .collect();
        if self.section <= 1 {
            // Preview: how the sidebar will look.
            lines.push(Line::raw(""));
            let mut sample = vec![Span::styled("  Preview:  ", Style::new().fg(DIM))];
            for (state, name) in
                [(State::Working, "Dev"), (State::Blocked, "Api"), (State::Done, "Docs"), (State::Idle, "Web")]
            {
                sample.push(Span::styled(label(s, state, Some(name)), style_of(&s.color(state))));
                sample.push(Span::raw("   "));
            }
            lines.push(Line::from(sample));
        }
        f.render_widget(Paragraph::new(lines), area.inner(ratatui::layout::Margin::new(1, 0)));
    }

    /// The sub-editor for one autostart profile: its five fields, two of them hidden for anything
    /// but Claude (`profile_field_rows`).
    fn draw_profile_editor(&self, f: &mut Frame, area: Rect, index: usize, row: usize) {
        let Some(p) = self.settings.autostart.profiles.get(index) else { return };
        let mut rows = vec![
            ("Workspace".to_string(), p.workspace.clone()),
            ("Folder".to_string(), p.folder.clone()),
            ("Agent".to_string(), format!("◀ {} ▶", agent_label(p.agent))),
            ("Mode".to_string(), format!("◀ {} ▶", mode_label(p.mode))),
        ];
        if p.agent == Agent::Claude {
            rows.push(("Remote control".to_string(), if p.remote_control { "on".into() } else { "off".into() }));
            rows.push(("Skip permissions".to_string(), if p.skip_permissions { "on".into() } else { "off".into() }));
        }
        let lines: Vec<Line> = rows
            .into_iter()
            .enumerate()
            .map(|(i, (name, value))| {
                let line = Line::from(vec![
                    Span::styled(format!("  {name:<20}", name = name), Style::new().fg(TEXT)),
                    Span::raw(value),
                ]);
                if i == row { line.style(Style::new().bg(SELECTION_BG)) } else { line }
            })
            .collect();
        f.render_widget(Paragraph::new(lines), area.inner(ratatui::layout::Margin::new(1, 0)));
    }
}

fn style_of(color: &SettingsColor) -> Style {
    let rgb = u32::from_str_radix(color.hex.trim_start_matches('#'), 16).unwrap_or(0xabb2bf);
    let style = Style::new().fg(Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8));
    if color.bold { style.add_modifier(Modifier::BOLD) } else { style }
}

/// ←→ on a row of the Marketplace section (in `MARKETPLACE_ROWS` order): yes/no flips, the interval and
/// the order go round their values.
fn adjust_marketplace(m: &mut Marketplace, row: usize, step: i32) {
    const SORTS: [Sort; 3] = [Sort::Newest, Sort::Popular, Sort::Active];
    let next = |i: usize, n: usize| (i as i32 + step).rem_euclid(n as i32) as usize;
    match row {
        0 => m.check_at_startup = !m.check_at_startup,
        1 => {
            let i = CHECK_INTERVALS.iter().position(|&h| h == m.check_every_hours).unwrap_or(0);
            m.check_every_hours = CHECK_INTERVALS[next(i, CHECK_INTERVALS.len())];
        }
        2 => m.mark_all = !m.mark_all,
        3 => m.sort = SORTS[next(SORTS.iter().position(|&s| s == m.sort).unwrap_or(0), SORTS.len())],
        4 => m.hide_other_platforms = !m.hide_other_platforms,
        _ => m.hide_installed = !m.hide_installed,
    }
}

/// ⌫ on a row of the Marketplace section: that row's default.
fn reset_marketplace(m: &mut Marketplace, row: usize) {
    let d = Marketplace::default();
    match row {
        0 => m.check_at_startup = d.check_at_startup,
        1 => m.check_every_hours = d.check_every_hours,
        2 => m.mark_all = d.mark_all,
        3 => m.sort = d.sort,
        4 => m.hide_other_platforms = d.hide_other_platforms,
        _ => m.hide_installed = d.hide_installed,
    }
}

fn marketplace_values(m: &Marketplace) -> [String; 6] {
    let yes_no = |b: bool| if b { "yes" } else { "no" }.to_string();
    [
        if m.check_at_startup { "on" } else { "off" }.into(),
        if m.check_every_hours == 0 { "off".into() } else { format!("{} h", m.check_every_hours) },
        yes_no(m.mark_all),
        match m.sort {
            Sort::Newest => "newest",
            Sort::Popular => "most stars",
            Sort::Active => "recently active",
        }
        .into(),
        yes_no(m.hide_other_platforms),
        yes_no(m.hide_installed),
    ]
}

fn add(value: u8, step: i32, min: u8, max: u8) -> u8 {
    (value as i32 + step).clamp(min.into(), max.into()) as u8
}

/// What Enter does after typing a glyph: empty text goes back to the set's icon; otherwise the code or
/// character becomes the state's icon.
fn set_glyph_from_text(settings: &mut Settings, state: State, text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        settings.icons.overrides.remove(&state);
        return Ok(());
    }
    let glyph = parse_glyph(text).ok_or_else(|| format!("“{text}” is not a glyph code (e.g. f05e0)"))?;
    settings.icons.overrides.insert(state, glyph);
    Ok(())
}

/// A hex code (`f05e0`, `U+F05E0`) or a character as it is.
fn parse_glyph(text: &str) -> Option<char> {
    let text = text.trim();
    let mut chars = text.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(c);
    }
    let code = text.trim_start_matches("U+").trim_start_matches("u+").trim_start_matches("\\u");
    u32::from_str_radix(code, 16).ok().and_then(char::from_u32)
}

#[cfg(test)]
mod autostart_panel_tests {
    use super::*;

    #[test]
    fn autostart_panel_toggle_enabled_flips_the_flag() {
        let mut e = AutostartEditor { settings: AutostartSettings::default() };
        assert!(!e.settings.enabled);
        e.toggle_enabled();
        assert!(e.settings.enabled);
        e.toggle_enabled();
        assert!(!e.settings.enabled);
    }

    #[test]
    fn autostart_panel_add_profile_appends_a_valid_claude_new_profile() {
        let mut e = AutostartEditor { settings: AutostartSettings::default() };
        e.add_profile();
        assert_eq!(e.settings.profiles.len(), 1);
        let p = &e.settings.profiles[0];
        assert_eq!(p.agent, Agent::Claude);
        assert_eq!(p.mode, AutostartMode::New);
        assert!(!p.workspace.trim().is_empty());
        assert!(!p.folder.trim().is_empty());
        assert!(common::autostart::validate(&e.settings.profiles).is_ok());

        e.add_profile();
        assert_eq!(e.settings.profiles.len(), 2);
        assert_ne!(e.settings.profiles[0].workspace, e.settings.profiles[1].workspace);
        assert!(common::autostart::validate(&e.settings.profiles).is_ok());
    }

    #[test]
    fn autostart_panel_add_profile_after_delete_reuses_the_lowest_free_number() {
        let mut e = AutostartEditor { settings: AutostartSettings::default() };
        e.add_profile(); // profile-1
        e.add_profile(); // profile-2
        e.remove_profile(0); // drops profile-1; profile-2 remains at index 0
        e.add_profile();

        let workspaces: Vec<_> = e.settings.profiles.iter().map(|p| p.workspace.clone()).collect();
        assert_eq!(workspaces, vec!["profile-2".to_string(), "profile-1".to_string()]);
        assert!(common::autostart::validate(&e.settings.profiles).is_ok());
    }

    #[test]
    fn autostart_panel_remove_profile_drops_only_that_index() {
        let mut e = AutostartEditor { settings: AutostartSettings::default() };
        e.add_profile();
        e.add_profile();
        let kept = e.settings.profiles[1].workspace.clone();
        e.remove_profile(0);
        assert_eq!(e.settings.profiles.len(), 1);
        assert_eq!(e.settings.profiles[0].workspace, kept);
    }

    #[test]
    fn autostart_panel_remove_profile_out_of_range_is_a_no_op() {
        let mut e = AutostartEditor { settings: AutostartSettings::default() };
        e.add_profile();
        e.remove_profile(5);
        assert_eq!(e.settings.profiles.len(), 1);
    }

    #[test]
    fn cycling_agent_and_mode_wraps_both_ways() {
        assert_eq!(cycle_agent(Agent::Claude, 1), Agent::Codex);
        assert_eq!(cycle_agent(Agent::Agy, 1), Agent::Claude);
        assert_eq!(cycle_agent(Agent::Claude, -1), Agent::Agy);
        assert_eq!(cycle_mode(AutostartMode::New, 1), AutostartMode::ResumeLast);
        assert_eq!(cycle_mode(AutostartMode::ResumeLast, -1), AutostartMode::New);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_by_code_or_as_is() {
        assert_eq!(parse_glyph("f05e0"), Some('\u{f05e0}'));
        assert_eq!(parse_glyph("U+F05E0"), Some('\u{f05e0}'));
        assert_eq!(parse_glyph("✓"), Some('✓'));
        assert_eq!(parse_glyph("zz"), None);
    }

    #[test]
    fn typing_a_glyph() {
        let mut s = Settings::default();
        set_glyph_from_text(&mut s, State::Working, "✦").unwrap();
        assert_eq!(s.glyph(State::Working), '✦');
        // Empty text goes back to the set's icon instead of being an error.
        set_glyph_from_text(&mut s, State::Working, "  ").unwrap();
        assert!(s.icons.overrides.is_empty());
        assert!(set_glyph_from_text(&mut s, State::Working, "zz").is_err());
    }

    #[test]
    fn marketplace_interval_cycles_through_the_allowed_values() {
        let mut m = Marketplace::default(); // 6 h
        adjust_marketplace(&mut m, 1, 1);
        assert_eq!(m.check_every_hours, 12);
        adjust_marketplace(&mut m, 1, 1);
        adjust_marketplace(&mut m, 1, 1);
        assert_eq!(m.check_every_hours, 0);
        adjust_marketplace(&mut m, 1, -1);
        assert_eq!(m.check_every_hours, 24);
        assert_eq!(marketplace_values(&Marketplace { check_every_hours: 0, ..m.clone() })[1], "off");
    }

    #[test]
    fn marketplace_toggles_sort_and_reset() {
        let mut m = Marketplace::default();
        for row in [0, 2, 4, 5] {
            adjust_marketplace(&mut m, row, 1);
        }
        assert!(!m.check_at_startup && !m.mark_all && !m.hide_other_platforms && m.hide_installed);
        adjust_marketplace(&mut m, 3, 1);
        assert_eq!(m.sort, Sort::Popular);
        adjust_marketplace(&mut m, 3, -1);
        adjust_marketplace(&mut m, 3, -1);
        assert_eq!(m.sort, Sort::Active);
        for row in 0..MARKETPLACE_ROWS.len() {
            reset_marketplace(&mut m, row);
        }
        assert_eq!(m, Marketplace::default());
    }

    #[test]
    fn suggestions_have_no_repeats() {
        let s = suggestions();
        let unique: std::collections::HashSet<_> = s.iter().collect();
        assert_eq!(unique.len(), s.len());
    }

    /// A section must never fall through to another one's rows or keys.
    #[test]
    fn every_section_draws_its_own_rows_and_notes_edits_text() {
        let env = Env {
            settings_dir: std::env::temp_dir(),
            config: std::env::temp_dir().join("herdr-settings-tests-no-config.toml"),
            plugin: "test".into(),
            autostart_exe: std::env::temp_dir().join("herdr-autostart.exe"),
            herdr: &|_| Err("no herdr in tests".into()),
            publish: &|_| Ok(()),
        };
        let mut panel = Panel::new(&env, "", Settings::default());
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let mut screen = |panel: &Panel| -> String {
            terminal.draw(|f| panel.draw(f)).unwrap();
            terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect()
        };
        for (section, first_row) in
            ["Style", "Working", "Popup width", "Viewer on the right", "Check at startup", "Todo header", "Enabled"]
                .into_iter()
                .enumerate()
        {
            panel.go_to_section(section);
            let text = screen(&panel);
            assert!(text.contains(first_row), "section {section} does not show {first_row}");
            assert_eq!(text.contains("Check at startup"), section == 4, "section {section}");
        }

        let press = |panel: &mut Panel, code| panel.key(KeyEvent::new(code, KeyModifiers::NONE));
        press(&mut panel, KeyCode::Char('1'));
        press(&mut panel, KeyCode::Char('6'));
        assert_eq!(panel.section, 5);
        press(&mut panel, KeyCode::Enter);
        for c in "Do these:".chars() {
            press(&mut panel, KeyCode::Char(c));
        }
        press(&mut panel, KeyCode::Enter);
        assert_eq!(panel.settings.notes.todo_header, "Do these:");
        // Editing again starts from the current text.
        press(&mut panel, KeyCode::Enter);
        press(&mut panel, KeyCode::Backspace);
        press(&mut panel, KeyCode::Enter);
        assert_eq!(panel.settings.notes.todo_header, "Do these");
        press(&mut panel, KeyCode::Delete);
        assert_eq!(panel.settings.notes.todo_header, "");
    }

    #[test]
    fn autostart_section_add_edit_confirm_and_remove_a_profile() {
        let env = Env {
            settings_dir: std::env::temp_dir(),
            config: std::env::temp_dir().join("herdr-settings-tests-autostart-no-config.toml"),
            plugin: "test".into(),
            autostart_exe: std::env::temp_dir().join("herdr-autostart.exe"),
            herdr: &|_| Err("no herdr in tests".into()),
            publish: &|_| Ok(()),
        };
        let mut panel = Panel::new(&env, "", Settings::default());
        let press = |panel: &mut Panel, code| panel.key(KeyEvent::new(code, KeyModifiers::NONE));

        panel.go_to_section(6);
        assert_eq!(panel.rows(), 2); // Enabled + Add profile, no profiles yet.

        // Add a profile (the only other row so far, "Add profile") and open its sub-editor: the new
        // profile takes the row the control was on, since it is inserted right before it.
        press(&mut panel, KeyCode::Down); // row 1: Add profile
        press(&mut panel, KeyCode::Enter);
        assert_eq!(panel.settings.autostart.profiles.len(), 1);
        press(&mut panel, KeyCode::Enter); // row 1 is now the new profile: open its sub-editor
        assert!(matches!(panel.mode, Mode::Profile { index: 0, row: 0 }));
        press(&mut panel, KeyCode::Enter); // row 0 (workspace): start typing

        // Rename the workspace: clear the "profile-1" placeholder, then type the real label.
        for _ in 0.."profile-1".len() {
            press(&mut panel, KeyCode::Backspace);
        }
        for c in "api".chars() {
            press(&mut panel, KeyCode::Char(c));
        }
        press(&mut panel, KeyCode::Enter);
        assert_eq!(panel.settings.autostart.profiles[0].workspace, "api");

        // Move to the skip-permissions row (Claude by default) and turn it on: first attempt opens
        // the confirmation instead of toggling it.
        press(&mut panel, KeyCode::Down); // row 1: folder
        press(&mut panel, KeyCode::Down); // row 2: agent
        press(&mut panel, KeyCode::Down); // row 3: mode
        press(&mut panel, KeyCode::Down); // row 4: remote control
        press(&mut panel, KeyCode::Down); // row 5: skip permissions
        press(&mut panel, KeyCode::Right);
        assert!(!panel.settings.autostart.profiles[0].skip_permissions, "must not toggle before confirming");
        press(&mut panel, KeyCode::Char('y'));
        assert!(panel.settings.autostart.profiles[0].skip_permissions);

        // Switching the agent away from Claude clears both Claude-only flags: they only make sense
        // for Claude, so keeping them set for another agent would be stale state.
        press(&mut panel, KeyCode::Up); // row 4: remote control
        press(&mut panel, KeyCode::Up); // row 3: mode
        press(&mut panel, KeyCode::Up); // row 2: agent
        press(&mut panel, KeyCode::Right); // Codex
        assert_eq!(panel.settings.autostart.profiles[0].agent, Agent::Codex);
        assert!(!panel.settings.autostart.profiles[0].skip_permissions);
        assert!(!panel.settings.autostart.profiles[0].remote_control);

        // Back to the list and remove the profile.
        press(&mut panel, KeyCode::Esc);
        assert_eq!(panel.section, 6);
        press(&mut panel, KeyCode::Backspace);
        assert!(panel.settings.autostart.profiles.is_empty());
    }
}
