//! Browsing a file and its history side by side.
//!
//! [`app`] decides what happens, [`view`] what it looks like, and this module is the only one that
//! touches the terminal.

mod app;
mod view;

use std::io::{self, IsTerminal, Write};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::style::{
    Attribute, Color, Print, ResetColor, SetAttribute, SetForegroundColor, StyledContent, Stylize,
};
use crossterm::terminal::{
    self, Clear, ClearType, DisableLineWrap, EnableLineWrap, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use crossterm::{cursor, execute, queue};
use why_core::{Error, Options, Repo, Target};

use self::app::{Action, App};
use self::view::{Look, Row};

const COLORS: [Color; 6] =
    [Color::Cyan, Color::Magenta, Color::Green, Color::Blue, Color::Yellow, Color::Red];

/// Shows the browser until the user leaves.
pub fn run(repo: Repo, target: &Target, options: Options) -> Result<(), Error> {
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        return Err(Error::Io(io::Error::other("--tui needs a terminal to draw on")));
    }
    // Loaded first, so that an error is printed on the normal screen.
    let mut app = App::new(repo, target, options)?;
    let _screen = Screen::enter()?;
    loop {
        let (width, height) = size()?;
        app.view_mut().scroll(view::file_height(width, height));
        paint(&view::draw(&app, width, height))?;

        let Event::Key(key) = event::read()? else {
            continue;
        };
        let page = isize::try_from(view::file_height(width, height)).unwrap_or(1).max(1);
        let Some(action) = action_for(key, page) else {
            continue;
        };
        if action == Action::Before {
            app.message = Some("looking further back…".to_owned());
            paint(&view::draw(&app, width, height))?;
        }
        if !app.act(action) {
            return Ok(());
        }
    }
}

fn size() -> io::Result<(usize, usize)> {
    let (width, height) = terminal::size()?;
    Ok((usize::from(width), usize::from(height)))
}

fn action_for(key: KeyEvent, page: isize) -> Option<Action> {
    // Windows also reports keys being let go of.
    if key.kind == KeyEventKind::Release {
        return None;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') => Some(Action::Quit),
            KeyCode::Char('d') => Some(Action::Move(page / 2)),
            KeyCode::Char('u') => Some(Action::Move(-(page / 2))),
            _ => None,
        };
    }
    Some(match key.code {
        KeyCode::Up | KeyCode::Char('k') => Action::Move(-1),
        KeyCode::Down | KeyCode::Char('j') => Action::Move(1),
        KeyCode::PageUp => Action::Move(-page),
        KeyCode::PageDown | KeyCode::Char(' ') => Action::Move(page),
        KeyCode::Home | KeyCode::Char('g') => Action::First,
        KeyCode::End | KeyCode::Char('G') => Action::Last,
        KeyCode::Char('n') => Action::NextChange,
        KeyCode::Char('p') => Action::PreviousChange,
        KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => Action::Before,
        KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => Action::Back,
        KeyCode::Char('q') | KeyCode::Esc => Action::Quit,
        _ => return None,
    })
}

/// Puts rows on the screen, without clearing it first, which would flicker.
fn paint(rows: &[Row]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    for (index, row) in rows.iter().enumerate() {
        queue!(out, cursor::MoveTo(0, u16::try_from(index).unwrap_or(u16::MAX)))?;
        for (look, text) in row {
            match look {
                Look::Plain => queue!(out, Print(text))?,
                Look::Dim => styled(&mut out, text.as_str().dim())?,
                Look::Bold => styled(&mut out, text.as_str().bold())?,
                Look::Selected => styled(&mut out, text.as_str().reverse())?,
                Look::Commit(number) => queue!(
                    out,
                    SetForegroundColor(COLORS[number % COLORS.len()]),
                    Print(text),
                    ResetColor
                )?,
            }
        }
        queue!(out, SetAttribute(Attribute::Reset), Clear(ClearType::UntilNewLine))?;
    }
    queue!(out, Clear(ClearType::FromCursorDown))?;
    out.flush()
}

fn styled(out: &mut impl Write, text: StyledContent<&str>) -> io::Result<()> {
    queue!(out, Print(text), SetAttribute(Attribute::Reset))
}

/// The terminal while the browser has it. Gives it back however the browser ends.
struct Screen;

impl Screen {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        // From here on, dropping this undoes whatever was done.
        let screen = Self;
        execute!(io::stdout(), EnterAlternateScreen, cursor::Hide, DisableLineWrap)?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), EnableLineWrap, cursor::Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

    use super::{Action, action_for};

    #[test]
    fn keys_do_what_the_help_says() {
        let pressed = |code| action_for(KeyEvent::new(code, KeyModifiers::NONE), 10);
        assert_eq!(pressed(KeyCode::Down), Some(Action::Move(1)));
        assert_eq!(pressed(KeyCode::Char('n')), Some(Action::NextChange));
        assert_eq!(pressed(KeyCode::Enter), Some(Action::Before));
        assert_eq!(pressed(KeyCode::Left), Some(Action::Back));
        assert_eq!(pressed(KeyCode::Char('q')), Some(Action::Quit));
        assert_eq!(pressed(KeyCode::Char('z')), None);
    }

    #[test]
    fn control_c_quits_and_released_keys_do_nothing() {
        let mut key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(action_for(key, 10), Some(Action::Quit));
        key.kind = KeyEventKind::Release;
        assert_eq!(action_for(key, 10), None);
    }
}
