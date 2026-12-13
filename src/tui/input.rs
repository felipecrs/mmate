//! One line of text being typed, for the forms of the Providers tab. A secret one (an API key) is
//! never drawn: `parts` gives a bullet for each character, so what reaches the terminal is how many
//! were typed and nothing else. ADR 0023 has the choice of writing this instead of taking a crate.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub struct Input {
    text: String,
    /// Where the next character goes, in characters.
    cursor: usize,
    secret: bool,
}

/// Prints how long a secret is, never what it says: a `{:?}` in a log or a failed assertion must not
/// carry a key.
impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.secret {
            write!(f, "Input(<hidden: {} characters>)", self.len())
        } else {
            f.debug_tuple("Input").field(&self.text).finish()
        }
    }
}

impl Input {
    pub fn new(text: &str, secret: bool) -> Input {
        let mut input = Input {
            text: String::new(),
            cursor: 0,
            secret,
        };
        input.paste(text);
        input
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn len(&self) -> usize {
        self.text.chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn is_secret(&self) -> bool {
        self.secret
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    fn byte(&self, chars: usize) -> usize {
        self.text
            .char_indices()
            .nth(chars)
            .map_or(self.text.len(), |(i, _)| i)
    }

    /// Adds typed or pasted text at the cursor. A line break or another control character is left out:
    /// a paste that ends in one is a whole line, and none of them belongs in a URL or a key.
    pub fn paste(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            let at = self.byte(self.cursor);
            self.text.insert(at, c);
            self.cursor += 1;
        }
    }

    /// What a key does to the text. `false` when it is not one the text takes (Enter, Tab, Esc).
    pub fn key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            // AltGr is Ctrl+Alt on Windows, and types the characters a European keyboard needs for `/` and `@`.
            KeyCode::Char('u') if ctrl && !alt => {
                self.clear();
                true
            }
            KeyCode::Char(_) if ctrl != alt => false,
            KeyCode::Char(c) => {
                self.paste(c.encode_utf8(&mut [0; 4]));
                true
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let at = self.byte(self.cursor);
                self.text.remove(at);
                true
            }
            KeyCode::Delete if self.cursor < self.len() => {
                let at = self.byte(self.cursor);
                self.text.remove(at);
                true
            }
            KeyCode::Backspace | KeyCode::Delete => true,
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                true
            }
            KeyCode::Right => {
                self.cursor = (self.cursor + 1).min(self.len());
                true
            }
            KeyCode::Home => {
                self.cursor = 0;
                true
            }
            KeyCode::End => {
                self.cursor = self.len();
                true
            }
            _ => false,
        }
    }

    /// What is drawn before and after the cursor: the text, or a bullet for each character of a secret.
    pub fn parts(&self) -> (String, String) {
        let shown = |s: &str| {
            if self.secret {
                "•".repeat(s.chars().count())
            } else {
                s.to_string()
            }
        };
        let at = self.byte(self.cursor);
        (shown(&self.text[..at]), shown(&self.text[at..]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyEventKind, KeyEventState};

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn typed(input: &mut Input, text: &str) {
        for c in text.chars() {
            assert!(input.key(press(KeyCode::Char(c), KeyModifiers::NONE)));
        }
    }

    #[test]
    fn text_is_edited_at_the_cursor_by_characters_not_bytes() {
        let mut i = Input::new("", false);
        typed(&mut i, "caf\u{e9}\u{1F600}x");
        assert_eq!(i.len(), 6);
        i.key(press(KeyCode::Left, KeyModifiers::NONE));
        i.key(press(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(i.text(), "caf\u{e9}x");
        i.key(press(KeyCode::Home, KeyModifiers::NONE));
        typed(&mut i, ">");
        i.key(press(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(i.text(), ">af\u{e9}x");
        assert_eq!(i.parts(), (">".to_string(), "af\u{e9}x".to_string()));
        i.key(press(KeyCode::End, KeyModifiers::NONE));
        for _ in 0..9 {
            i.key(press(KeyCode::Backspace, KeyModifiers::NONE));
        }
        assert!(i.is_empty());
        typed(&mut i, "abc");
        assert!(i.key(press(KeyCode::Char('u'), KeyModifiers::CONTROL)));
        assert!(i.is_empty());
    }

    #[test]
    fn a_paste_is_one_line_and_other_keys_are_left_for_the_form() {
        let mut i = Input::new("", false);
        i.paste("  https://x/v1\r\n");
        assert_eq!(i.text(), "  https://x/v1");
        for code in [KeyCode::Enter, KeyCode::Tab, KeyCode::Esc, KeyCode::F(1)] {
            assert!(!i.key(press(code, KeyModifiers::NONE)), "{code:?}");
        }
        // Ctrl and Alt alone are shortcuts, not characters; Shift and AltGr (Ctrl+Alt) type one.
        assert!(!i.key(press(KeyCode::Char('x'), KeyModifiers::CONTROL)));
        assert!(!i.key(press(KeyCode::Char('x'), KeyModifiers::ALT)));
        assert!(i.key(press(
            KeyCode::Char('/'),
            KeyModifiers::CONTROL | KeyModifiers::ALT
        )));
        assert!(i.key(press(KeyCode::Char('A'), KeyModifiers::SHIFT)));
        assert!(i.text().ends_with("/A"), "{}", i.text());
    }

    #[test]
    fn a_secret_shows_its_length_and_nothing_else_even_when_printed() {
        let secret = "sk-or-v1-KEEP-ME-OFF-THE-SCREEN";
        let mut i = Input::new("", true);
        i.paste(secret);
        let (before, after) = i.parts();
        assert_eq!((before.chars().count(), after.as_str()), (secret.len(), ""));
        assert!(before.chars().all(|c| c == '•'));
        i.key(press(KeyCode::Left, KeyModifiers::NONE));
        let (before, after) = i.parts();
        assert_eq!(before.chars().count() + after.chars().count(), secret.len());
        assert!(!format!("{i:?}").contains("KEEP"), "{i:?}");
        assert!(format!("{i:?}").contains(&secret.len().to_string()));
        assert_eq!(i.text(), secret, "it still holds the key to store");
    }
}
