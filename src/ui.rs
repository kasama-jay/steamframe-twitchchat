use crate::{Settings, chat::MAX_CHANNEL_LEN};
use font8x8::{BASIC_FONTS, GREEK_FONTS, LATIN_FONTS, UnicodeFonts};
use std::collections::VecDeque;

type Color = [u8; 4];
const INK: Color = [249, 245, 255, 255];
const MUTED: Color = [200, 188, 219, 255];
const ACCENT: Color = [206, 168, 255, 255];
const ACTIVE: Color = [93, 49, 153, 255];
const BUTTON: Color = [54, 45, 72, 255];
const BORDER: Color = [144, 85, 230, 255];
pub const DASH_W: usize = 640;
pub const DASH_H: usize = 336;

pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: usize, height: usize, color: Color) -> Self {
        let mut pixels = vec![0; width * height * 4];
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&color);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: Color) {
        for row in y..(y + h).min(self.height) {
            for col in x..(x + w).min(self.width) {
                let i = (row * self.width + col) * 4;
                self.pixels[i..i + 4].copy_from_slice(&color);
            }
        }
    }

    fn text(&mut self, x: usize, y: usize, scale: usize, text: &str, color: Color) {
        for (index, c) in text
            .chars()
            .take(self.width.saturating_sub(x) / (8 * scale))
            .enumerate()
        {
            let bitmap = BASIC_FONTS
                .get(c)
                .or_else(|| LATIN_FONTS.get(c))
                .or_else(|| GREEK_FONTS.get(c))
                .or_else(|| BASIC_FONTS.get('?'))
                .unwrap();
            for (row, bits) in bitmap.into_iter().enumerate() {
                for col in 0..8 {
                    if bits & (1 << col) != 0 {
                        self.rect(
                            x + (index * 8 + col) * scale,
                            y + row * scale,
                            scale,
                            scale,
                            color,
                        );
                    }
                }
            }
        }
    }

    fn button(&mut self, r: Rect, label: &str, active: bool) {
        self.rect(r.x, r.y, r.w, r.h, if active { ACTIVE } else { BUTTON });
        let text_w = label.chars().count() * 16;
        self.text(
            r.x + r.w.saturating_sub(text_w) / 2,
            r.y + (r.h - 16) / 2,
            2,
            label,
            INK,
        );
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Channel,
    Left,
    Right,
    Dimmer,
    Brighter,
    Toggle,
    Quit,
}

#[derive(Copy, Clone)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}
const fn r(x: usize, y: usize, w: usize, h: usize) -> Rect {
    Rect { x, y, w, h }
}
const CONTROLS: [(Action, Rect); 7] = [
    (Action::Channel, r(24, 94, 592, 44)),
    (Action::Left, r(208, 153, 194, 40)),
    (Action::Right, r(422, 153, 194, 40)),
    (Action::Dimmer, r(256, 208, 68, 40)),
    (Action::Brighter, r(548, 208, 68, 40)),
    (Action::Toggle, r(24, 280, 286, 40)),
    (Action::Quit, r(330, 280, 286, 40)),
];

impl Rect {
    fn contains(self, x: f32, vr_y: f32) -> bool {
        let y = DASH_H as f32 - vr_y;
        x >= self.x as f32
            && x < (self.x + self.w) as f32
            && y >= self.y as f32
            && y < (self.y + self.h) as f32
    }
}

pub fn hit(x: f32, vr_y: f32) -> Option<Action> {
    CONTROLS
        .iter()
        .find_map(|(action, r)| r.contains(x, vr_y).then_some(*action))
}

pub fn dashboard(settings: &Settings, status: &str) -> Canvas {
    let mut c = Canvas::new(DASH_W, DASH_H, [24, 19, 35, 255]);
    c.rect(0, 0, DASH_W, 4, BORDER);
    c.text(24, 24, 3, "Twitch Chat", INK);
    c.text(24, 68, 2, "Channel", ACCENT);
    c.text(24, 165, 2, "Hand", ACCENT);
    c.text(24, 220, 2, "Background", ACCENT);
    c.text(24, 261, 1, status, MUTED);
    c.text(400, 220, 2, &format!("{}%", settings.opacity), INK);
    let channel = if settings.channel.is_empty() {
        "Enter channel name".to_owned()
    } else {
        format!("#{}", settings.channel)
    };
    for (action, rect) in CONTROLS {
        let (label, active) = match action {
            Action::Channel => (channel.as_str(), false),
            Action::Left => ("Left", !settings.right),
            Action::Right => ("Right", settings.right),
            Action::Dimmer => ("-", false),
            Action::Brighter => ("+", false),
            Action::Toggle if settings.visible => ("Hide wrist panel", true),
            Action::Toggle => ("Show wrist panel", false),
            Action::Quit => ("Quit app", false),
        };
        c.button(rect, label, active);
    }
    c
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EditKey {
    Character(u8),
    Clear,
    Backspace,
    Cancel,
    Save,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EditResult {
    Continue,
    Cancel,
    Save(String),
}

pub struct ChannelEditor(String);

impl ChannelEditor {
    pub fn new(channel: &str) -> Self {
        Self(channel.to_owned())
    }

    pub fn press(&mut self, key: EditKey) -> EditResult {
        match key {
            EditKey::Character(c)
                if self.0.len() < MAX_CHANNEL_LEN
                    && (c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_') =>
            {
                self.0.push(char::from(c))
            }
            EditKey::Character(_) => {}
            EditKey::Clear => self.0.clear(),
            EditKey::Backspace => {
                self.0.pop();
            }
            EditKey::Cancel => return EditResult::Cancel,
            EditKey::Save => return EditResult::Save(std::mem::take(&mut self.0)),
        }
        EditResult::Continue
    }
}

const EDIT_ROWS: [&[u8]; 4] = [b"1234567890", b"qwertyuiop", b"asdfghjkl_", b"zxcvbnm"];
const EDIT_BUTTONS: [(EditKey, Rect, &str); 4] = [
    (EditKey::Clear, r(24, 284, 104, 36), "Clear"),
    (EditKey::Backspace, r(138, 284, 152, 36), "Delete"),
    (EditKey::Cancel, r(306, 284, 144, 36), "Cancel"),
    (EditKey::Save, r(466, 284, 150, 36), "Save"),
];

fn editor_chars() -> impl Iterator<Item = (u8, Rect)> {
    EDIT_ROWS.into_iter().enumerate().flat_map(|(row, chars)| {
        chars
            .iter()
            .copied()
            .enumerate()
            .map(move |(col, c)| (c, r(24 + 60 * col, 104 + 42 * row, 52, 36)))
    })
}

pub fn editor_hit(x: f32, vr_y: f32) -> Option<EditKey> {
    editor_chars()
        .find_map(|(c, r)| r.contains(x, vr_y).then_some(EditKey::Character(c)))
        .or_else(|| {
            EDIT_BUTTONS
                .iter()
                .find_map(|(key, r, _)| r.contains(x, vr_y).then_some(*key))
        })
}

pub fn editor(state: &ChannelEditor) -> Canvas {
    let mut c = Canvas::new(DASH_W, DASH_H, [24, 19, 35, 255]);
    c.rect(0, 0, DASH_W, 4, BORDER);
    c.text(24, 22, 3, "Twitch channel", INK);
    c.rect(24, 56, 592, 36, BUTTON);
    c.text(36, 66, 2, &format!("#{}|", state.0), INK);
    c.text(
        540,
        72,
        1,
        &format!("{}/{MAX_CHANNEL_LEN}", state.0.len()),
        MUTED,
    );
    for (key, rect) in editor_chars() {
        c.button(
            rect,
            char::from(key.to_ascii_uppercase()).encode_utf8(&mut [0; 4]),
            false,
        );
    }
    for (key, rect, label) in EDIT_BUTTONS {
        c.button(rect, label, key == EditKey::Save);
    }
    c
}

pub fn icon() -> Canvas {
    let mut c = Canvas::new(96, 96, ACTIVE);
    c.rect(15, 23, 66, 42, INK);
    c.rect(25, 65, 11, 10, INK);
    for x in [28, 44, 60] {
        c.rect(x, 40, 8, 8, ACTIVE);
    }
    c
}

pub fn wrist(settings: &Settings, status: &str, messages: &VecDeque<(String, String)>) -> Canvas {
    let mut c = Canvas::new(
        512,
        252,
        [17, 12, 26, (u16::from(settings.opacity) * 255 / 100) as u8],
    );
    c.rect(16, 43, 480, 2, BORDER);
    c.text(
        16,
        15,
        2,
        if settings.channel.is_empty() {
            "Twitch Chat"
        } else {
            "Chat"
        },
        ACCENT,
    );
    if !settings.channel.is_empty() {
        c.text(88, 15, 2, &format!("#{}", settings.channel), INK);
    }
    c.text(16, 230, 1, status, INK);
    const ROWS: usize = 8;
    let mut lines = VecDeque::new();
    for (name, text) in messages {
        let prefix = format!("{name}: ");
        let prefix_length = prefix.chars().count();
        for (i, line) in wrap(&format!("{prefix}{text}"), 30).into_iter().enumerate() {
            if lines.len() == ROWS {
                lines.pop_front();
            }
            lines.push_back((line, if i == 0 { prefix_length } else { 0 }));
        }
    }
    if lines.is_empty() {
        c.text(
            16,
            72,
            2,
            if settings.channel.is_empty() {
                "Set channel in dashboard"
            } else {
                "Waiting for chat..."
            },
            INK,
        );
    }
    for (row, (line, prefix)) in lines.into_iter().enumerate() {
        let (first, rest): (String, String) = split_chars(&line, prefix);
        c.text(16, 56 + row * 21, 2, &first, ACCENT);
        c.text(
            16 + first.chars().count() * 16,
            56 + row * 21,
            2,
            &rest,
            INK,
        );
    }
    c
}

fn split_chars(s: &str, count: usize) -> (String, String) {
    let end = s.char_indices().nth(count).map_or(s.len(), |(i, _)| i);
    (s[..end].to_owned(), s[end..].to_owned())
}

fn wrap(s: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut lines = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let limit = (start + width).min(chars.len());
        let end = if limit == chars.len() || chars[limit].is_whitespace() {
            limit
        } else {
            chars[start..limit]
                .iter()
                .rposition(|c| c.is_whitespace())
                .filter(|p| *p > 0)
                .map_or(limit, |p| start + p)
        };
        lines.push(chars[start..end].iter().collect());
        start = end;
        while start < chars.len() && chars[start].is_whitespace() {
            start += 1;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renders_alpha_without_dimming_glyphs() {
        let settings = Settings {
            opacity: 40,
            ..Settings::default()
        };
        let panel = wrist(&settings, "Ready", &VecDeque::new());
        assert_eq!(panel.pixels[3], 102);
        assert!(panel.pixels.as_chunks::<4>().0.contains(&INK));
    }
    #[test]
    fn hit_testing_and_wrapping() {
        assert_eq!(hit(28.0, DASH_H as f32 - 100.0), Some(Action::Channel));
        assert_eq!(hit(f32::NAN, 0.0), None);
        assert_eq!(wrap("ééééé éé", 4), ["éééé", "é éé"]);
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
    }

    #[test]
    fn controller_keyboard_can_edit_save_or_cancel_a_channel() {
        let mut editor = ChannelEditor::new("old");
        let click = |x, y| editor_hit(x, DASH_H as f32 - y).unwrap();
        assert_eq!(editor.press(click(30.0, 290.0)), EditResult::Continue); // Clear
        for (x, y) in [(30.0, 112.0), (30.0, 155.0), (568.0, 194.0)] {
            assert_eq!(editor.press(click(x, y)), EditResult::Continue);
        }
        assert_eq!(editor.press(click(146.0, 290.0)), EditResult::Continue); // Delete
        assert_eq!(
            editor.press(click(475.0, 290.0)),
            EditResult::Save("1q".into())
        );
        assert_eq!(editor.press(click(315.0, 290.0)), EditResult::Cancel);
        assert_eq!(editor_hit(79.0, DASH_H as f32 - 112.0), None); // gap
    }

    #[test]
    fn channel_keyboard_enforces_irc_length_and_alphabet() {
        let mut editor = ChannelEditor::new("");
        for ch in std::iter::repeat_n(b'a', MAX_CHANNEL_LEN + 1).chain(*b"\n!") {
            editor.press(EditKey::Character(ch));
        }
        assert_eq!(
            editor.press(EditKey::Save),
            EditResult::Save("a".repeat(MAX_CHANNEL_LEN))
        );
        editor.press(EditKey::Character(b'\n'));
        assert_eq!(editor.press(EditKey::Save), EditResult::Save(String::new()));
    }
}
