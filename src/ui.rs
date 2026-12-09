use crate::Settings;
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

pub fn hit(x: f32, vr_y: f32) -> Option<Action> {
    let y = DASH_H as f32 - vr_y;
    CONTROLS.iter().find_map(|(action, r)| {
        (x >= r.x as f32 && x < (r.x + r.w) as f32 && y >= r.y as f32 && y < (r.y + r.h) as f32)
            .then_some(*action)
    })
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
}
