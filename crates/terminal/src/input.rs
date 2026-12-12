//! Crossterm → core input mapping (terminal adapter boundary).

use crossterm::event::{
    KeyCode as CtCode, KeyEvent as CtEvent, KeyEventKind as CtKind, KeyModifiers as CtMods,
};
use operettui_core::input::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

/// Maps a Crossterm key event into a platform-neutral core key event.
#[must_use]
pub fn map_key_event(event: CtEvent) -> KeyEvent {
    KeyEvent::with_kind(
        map_code(event.code),
        map_modifiers(event.modifiers),
        map_kind(event.kind),
    )
}

fn map_code(code: CtCode) -> KeyCode {
    match code {
        CtCode::Backspace => KeyCode::Backspace,
        CtCode::Enter => KeyCode::Enter,
        CtCode::Left => KeyCode::Left,
        CtCode::Right => KeyCode::Right,
        CtCode::Up => KeyCode::Up,
        CtCode::Down => KeyCode::Down,
        CtCode::Home => KeyCode::Home,
        CtCode::End => KeyCode::End,
        CtCode::PageUp => KeyCode::PageUp,
        CtCode::PageDown => KeyCode::PageDown,
        CtCode::Tab => KeyCode::Tab,
        CtCode::BackTab => KeyCode::BackTab,
        CtCode::Delete => KeyCode::Delete,
        CtCode::Insert => KeyCode::Insert,
        CtCode::Esc => KeyCode::Esc,
        CtCode::Char(ch) => KeyCode::Char(ch),
        CtCode::F(n) => KeyCode::F(n),
        CtCode::Null
        | CtCode::CapsLock
        | CtCode::ScrollLock
        | CtCode::NumLock
        | CtCode::PrintScreen
        | CtCode::Pause
        | CtCode::Menu
        | CtCode::KeypadBegin
        | CtCode::Media(_)
        | CtCode::Modifier(_) => KeyCode::Null,
    }
}

fn map_modifiers(mods: CtMods) -> KeyModifiers {
    let mut out = KeyModifiers::NONE;
    if mods.contains(CtMods::SHIFT) {
        out |= KeyModifiers::SHIFT;
    }
    if mods.contains(CtMods::CONTROL) {
        out |= KeyModifiers::CONTROL;
    }
    if mods.contains(CtMods::ALT) {
        out |= KeyModifiers::ALT;
    }
    if mods.contains(CtMods::SUPER) {
        out |= KeyModifiers::SUPER;
    }
    if mods.contains(CtMods::META) {
        out |= KeyModifiers::META;
    }
    if mods.contains(CtMods::HYPER) {
        out |= KeyModifiers::HYPER;
    }
    out
}

fn map_kind(kind: CtKind) -> KeyEventKind {
    match kind {
        CtKind::Press => KeyEventKind::Press,
        CtKind::Repeat => KeyEventKind::Repeat,
        CtKind::Release => KeyEventKind::Release,
    }
}
