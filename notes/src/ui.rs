//! The Notes/Todo panel: two lists in one popup, notes above and todos below. `a` adds, `Enter`/`e`
//! edits a note or marks a todo done, `d` deletes a note (todos use "mark done" instead of delete),
//! `Space`/`Enter` on a todo marks it done and removes it, `s` sends the todos to the workspace's
//! agent, `q`/`Esc` closes.

use std::time::Duration;

use ratatui::DefaultTerminal;
use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::model::{Note, Todo, WorkspaceNotes, next_id};

const fn rgb(c: [u8; 3]) -> Color {
    Color::Rgb(c[0], c[1], c[2])
}
const TEXT: Color = rgb(common::theme::TEXT);
const DIM: Color = rgb(common::theme::DIM);
const ACCENT: Color = rgb(common::theme::ACCENT);
const ERROR: Color = rgb(common::theme::ERROR);
const SELECTION_BG: Color = rgb(common::theme::SELECTION_BG);

/// Which list has the selection.
#[derive(Clone, Copy, PartialEq)]
enum Section {
    Notes,
    Todos,
}

enum Mode {
    Normal,
    /// Adding a new item, or editing a note's text (`editing` holds its id).
    Typing {
        editing: Option<u64>,
        text: String,
    },
}

pub struct Panel {
    notes: WorkspaceNotes,
    section: Section,
    row: usize,
    mode: Mode,
    message: Option<(String, bool)>,
    /// Set after a mutation, so the caller knows to save; cleared once it has.
    dirty: bool,
    /// Set by `s`, so the caller knows to send; the list itself is left as it is.
    send_requested: bool,
    quit: bool,
}

/// Shows the panel. Saving and sending come from the caller, so `Panel`'s own methods stay pure and
/// testable without a terminal, the disk or herdr.
pub fn run(
    notes: WorkspaceNotes,
    warning: Option<String>,
    mut save: impl FnMut(&WorkspaceNotes) -> Result<(), String>,
    mut send: impl FnMut(&[Todo]) -> Result<(), String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut panel = Panel::new(notes);
    panel.message = warning.map(|w| (format!("{w}. Showing an empty list for this workspace."), true));
    let mut terminal = ratatui::init();
    let result = panel.run(&mut terminal, &mut save, &mut send);
    ratatui::restore();
    result
}

impl Panel {
    fn new(notes: WorkspaceNotes) -> Panel {
        Panel {
            notes,
            section: Section::Notes,
            row: 0,
            mode: Mode::Normal,
            message: None,
            dirty: false,
            send_requested: false,
            quit: false,
        }
    }

    // --- Pure state transitions, tested without a terminal -----------------------------------

    fn add_note(&mut self, text: String) {
        let id = next_id(&self.notes.notes.iter().map(|n| n.id).collect::<Vec<_>>());
        self.notes.notes.push(Note { id, text });
        self.dirty = true;
    }

    fn add_todo(&mut self, text: String) {
        let id = next_id(&self.notes.todos.iter().map(|t| t.id).collect::<Vec<_>>());
        self.notes.todos.push(Todo { id, text });
        self.dirty = true;
    }

    /// Marking a todo done removes it: "done" is never a stored state.
    fn mark_todo_done(&mut self, id: u64) {
        let before = self.notes.todos.len();
        self.notes.todos.retain(|t| t.id != id);
        if self.notes.todos.len() != before {
            self.dirty = true;
        }
    }

    fn edit_note(&mut self, id: u64, text: String) {
        if let Some(note) = self.notes.notes.iter_mut().find(|n| n.id == id) {
            note.text = text;
            self.dirty = true;
        }
    }

    fn delete_note(&mut self, id: u64) {
        let before = self.notes.notes.len();
        self.notes.notes.retain(|n| n.id != id);
        if self.notes.notes.len() != before {
            self.dirty = true;
        }
    }

    // --- Wiring the pure methods to the terminal ----------------------------------------------

    fn run(
        &mut self,
        terminal: &mut DefaultTerminal,
        save: &mut impl FnMut(&WorkspaceNotes) -> Result<(), String>,
        send: &mut impl FnMut(&[Todo]) -> Result<(), String>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        while !self.quit {
            terminal.draw(|f| self.draw(f))?;
            if event::poll(Duration::from_millis(100))?
                && let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
            {
                self.key(k);
            }
            if self.dirty {
                self.dirty = false;
                if let Err(e) = save(&self.notes) {
                    self.message = Some((e, true));
                }
            }
            if self.send_requested {
                self.send_requested = false;
                self.message = Some(match send(&self.notes.todos) {
                    Ok(()) => ("Sent to the agent.".into(), false),
                    Err(e) => (e, true),
                });
            }
        }
        Ok(())
    }

    fn rows(&self) -> usize {
        match self.section {
            Section::Notes => self.notes.notes.len(),
            Section::Todos => self.notes.todos.len(),
        }
    }

    fn selected_note(&self) -> Option<&Note> {
        (self.section == Section::Notes).then(|| self.notes.notes.get(self.row)).flatten()
    }

    fn selected_todo(&self) -> Option<&Todo> {
        (self.section == Section::Todos).then(|| self.notes.todos.get(self.row)).flatten()
    }

    fn key(&mut self, k: KeyEvent) {
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => self.normal_key(k),
            Mode::Typing { editing, text } => self.typing_key(k, editing, text),
        }
    }

    fn normal_key(&mut self, k: KeyEvent) {
        self.message = None;
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => self.quit = true,
            KeyCode::Up | KeyCode::Char('k') => self.row = self.row.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                let rows = self.rows();
                if rows > 0 {
                    self.row = (self.row + 1).min(rows - 1);
                }
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.section = if self.section == Section::Notes { Section::Todos } else { Section::Notes };
                self.row = 0;
            }
            KeyCode::Char('a') => self.mode = Mode::Typing { editing: None, text: String::new() },
            KeyCode::Char('e') if self.section == Section::Notes => {
                if let Some(note) = self.selected_note() {
                    self.mode = Mode::Typing { editing: Some(note.id), text: note.text.clone() };
                }
            }
            KeyCode::Char('d') if self.section == Section::Notes => {
                if let Some(id) = self.selected_note().map(|n| n.id) {
                    self.delete_note(id);
                    self.row = self.row.min(self.rows().saturating_sub(1));
                }
            }
            KeyCode::Char('s') if self.section == Section::Todos => {
                if self.notes.todos.is_empty() {
                    self.message = Some(("No todos to send".into(), true));
                } else {
                    self.send_requested = true;
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') if self.section == Section::Todos => {
                if let Some(id) = self.selected_todo().map(|t| t.id) {
                    self.mark_todo_done(id);
                    self.row = self.row.min(self.rows().saturating_sub(1));
                }
            }
            KeyCode::Enter if self.section == Section::Notes => {
                if let Some(note) = self.selected_note() {
                    self.mode = Mode::Typing { editing: Some(note.id), text: note.text.clone() };
                }
            }
            _ => {}
        }
    }

    fn typing_key(&mut self, k: KeyEvent, editing: Option<u64>, mut text: String) {
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Backspace => drop(text.pop()),
            KeyCode::Char(c) => text.push(c),
            KeyCode::Enter => {
                if !text.trim().is_empty() {
                    match editing {
                        Some(id) => self.edit_note(id, text),
                        None if self.section == Section::Notes => self.add_note(text),
                        None => self.add_todo(text),
                    }
                }
                return;
            }
            _ => {}
        }
        self.mode = Mode::Typing { editing, text };
    }

    // --- Drawing -----------------------------------------------------------------------------

    fn draw(&self, f: &mut Frame) {
        let [header, body, footer] =
            Layout::vertical([Constraint::Length(2), Constraint::Fill(1), Constraint::Length(2)]).areas(f.area());
        let title = Line::from(vec![
            Span::styled(" NOTES", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(" · herdr toolkit", Style::new().fg(DIM)),
        ]);
        f.render_widget(Paragraph::new(title).block(Block::new().borders(Borders::BOTTOM).border_style(DIM)), header);

        let [notes_area, todos_area] = Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)]).areas(body);
        self.draw_list(f, notes_area, "Notes", Section::Notes, self.notes.notes.iter().map(|n| n.text.as_str()));
        self.draw_list(f, todos_area, "Todo", Section::Todos, self.notes.todos.iter().map(|t| t.text.as_str()));

        let (text, color) = match &self.mode {
            Mode::Typing { editing: Some(_), text } => (format!(" Editing: {text}▏  ⏎ accept  Esc cancel"), ACCENT),
            Mode::Typing { editing: None, text } => (format!(" New: {text}▏  ⏎ accept  Esc cancel"), ACCENT),
            Mode::Normal => match &self.message {
                Some((m, error)) => (format!(" {m}"), if *error { ERROR } else { TEXT }),
                None if self.section == Section::Notes => {
                    (" Tab switch list · ↑↓ ·  a add · ⏎/e edit · d delete · q close".into(), DIM)
                }
                None => (" Tab switch list · ↑↓ · a add · ⏎/Space mark done · s send to agent · q close".into(), DIM),
            },
        };
        f.render_widget(
            Paragraph::new(text)
                .style(Style::new().fg(color))
                .block(Block::new().borders(Borders::TOP).border_style(DIM)),
            footer,
        );
    }

    fn draw_list<'a>(
        &self,
        f: &mut Frame,
        area: Rect,
        title: &str,
        section: Section,
        items: impl Iterator<Item = &'a str>,
    ) {
        let focused = self.section == section;
        let border = if focused { ACCENT } else { DIM };
        let block = Block::bordered().title(format!(" {title} ")).border_style(border);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let lines: Vec<Line> = items
            .enumerate()
            .map(|(i, text)| {
                let line = Line::styled(format!(" {text}"), Style::new().fg(TEXT));
                if focused && i == self.row { line.style(Style::new().bg(SELECTION_BG)) } else { line }
            })
            .collect();
        let lines = if lines.is_empty() { vec![Line::styled(" (empty)", Style::new().fg(DIM))] } else { lines };
        f.render_widget(Paragraph::new(lines), inner);
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use crate::model::{Note, Todo, WorkspaceNotes};

    #[test]
    fn test_marking_todo_done_removes_it() {
        let mut panel = super::Panel::new(WorkspaceNotes::default());
        panel.add_todo("write the test".into());
        let id = panel.notes.todos[0].id;
        panel.mark_todo_done(id);
        assert!(panel.notes.todos.is_empty());
    }

    #[test]
    fn test_add_note_and_add_todo_are_independent_lists() {
        let mut panel = super::Panel::new(WorkspaceNotes::default());
        panel.add_note("remember the migration".into());
        panel.add_todo("write the test".into());
        assert_eq!(panel.notes.notes, vec![Note { id: 1, text: "remember the migration".into() }]);
        assert_eq!(panel.notes.todos, vec![Todo { id: 1, text: "write the test".into() }]);
    }

    #[test]
    fn test_s_asks_to_send_only_from_a_non_empty_todo_list() {
        let mut panel = super::Panel::new(WorkspaceNotes::default());
        let press = |panel: &mut super::Panel, code| panel.key(KeyEvent::new(code, KeyModifiers::NONE));
        press(&mut panel, KeyCode::Char('s'));
        assert!(!panel.send_requested, "not from the notes list");
        press(&mut panel, KeyCode::Tab);
        press(&mut panel, KeyCode::Char('s'));
        assert!(!panel.send_requested, "nothing to send");
        panel.add_todo("write the test".into());
        press(&mut panel, KeyCode::Char('s'));
        assert!(panel.send_requested);
        assert_eq!(panel.notes.todos.len(), 1);
    }
}
