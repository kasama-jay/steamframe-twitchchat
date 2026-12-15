use crate::{
    Anchor, Settings,
    chat::{MAX_CHANNEL_LEN, Message},
    emotes::{Assets, Catalog, Key, Provider},
    update,
};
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

    fn sprite(&mut self, x: usize, y: usize, sprite: &image::RgbaImage) {
        for (sx, sy, pixel) in sprite.enumerate_pixels() {
            let (x, y) = (x + sx as usize, y + sy as usize);
            if x < self.width && y < self.height {
                let i = (y * self.width + x) * 4;
                over(&mut self.pixels[i..i + 4], pixel.0);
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

// Source-over compositing for straight-alpha overlays (text and emote edges
// must stay opaque even if the user chooses a transparent background).
fn over(dst: &mut [u8], src: Color) {
    let a = u32::from(src[3]);
    if a == 0 {
        return;
    }
    if a == 255 {
        dst.copy_from_slice(&src);
        return;
    }
    let bg = u32::from(dst[3]) * (255 - a);
    let fg = a * 255;
    let total = fg + bg;
    for i in 0..3 {
        dst[i] = ((u32::from(src[i]) * fg + u32::from(dst[i]) * bg + total / 2) / total) as u8;
    }
    dst[3] = ((total + 127) / 255) as u8;
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Channel,
    Anchor(Anchor),
    Placement,
    Updates,
    CheckUpdate,
    InstallUpdate,
    RestartUpdated,
    Back,
    OffsetX(i16),
    OffsetY(i16),
    ResetOffset,
    Rows(i8),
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
const CONTROLS: [(Action, Rect); 10] = [
    (Action::Updates, r(400, 18, 216, 40)),
    (Action::Channel, r(24, 94, 592, 44)),
    (Action::Anchor(Anchor::Left), r(154, 153, 144, 40)),
    (Action::Anchor(Anchor::Right), r(312, 153, 144, 40)),
    (Action::Anchor(Anchor::Head), r(470, 153, 146, 40)),
    (Action::Dimmer, r(256, 208, 68, 40)),
    (Action::Brighter, r(548, 208, 68, 40)),
    (Action::Placement, r(24, 280, 184, 40)),
    (Action::Toggle, r(222, 280, 188, 40)),
    (Action::Quit, r(424, 280, 192, 40)),
];

const PLACEMENT: [(Action, Rect, &str); 8] = [
    (Action::OffsetX(-2), r(256, 92, 68, 40), "-"),
    (Action::OffsetX(2), r(548, 92, 68, 40), "+"),
    (Action::OffsetY(-2), r(256, 145, 68, 40), "-"),
    (Action::OffsetY(2), r(548, 145, 68, 40), "+"),
    (Action::Rows(-1), r(256, 198, 68, 40), "-"),
    (Action::Rows(1), r(548, 198, 68, 40), "+"),
    (Action::ResetOffset, r(24, 280, 286, 40), "Reset offsets"),
    (Action::Back, r(330, 280, 286, 40), "Back"),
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

pub fn dashboard(settings: &Settings, status: &str, newer_release: bool) -> Canvas {
    let mut c = Canvas::new(DASH_W, DASH_H, [24, 19, 35, 255]);
    c.rect(0, 0, DASH_W, 4, BORDER);
    c.text(24, 24, 3, "Twitch Chat", INK);
    c.text(24, 68, 2, "Channel", ACCENT);
    c.text(24, 165, 2, "Anchor", ACCENT);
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
            Action::Anchor(anchor) => (anchor.label(), settings.anchor == anchor),
            Action::Placement => ("Placement", false),
            Action::Updates if newer_release => ("Update ready", true),
            Action::Updates => ("Updates", false),
            Action::Dimmer => ("-", false),
            Action::Brighter => ("+", false),
            Action::Toggle if settings.visible => ("Hide chat", true),
            Action::Toggle => ("Show chat", false),
            Action::Quit => ("Quit app", false),
            _ => unreachable!("placement action on dashboard"),
        };
        c.button(rect, label, active);
    }
    c
}

pub fn placement_hit(x: f32, vr_y: f32) -> Option<Action> {
    PLACEMENT
        .iter()
        .find_map(|(action, r, _)| r.contains(x, vr_y).then_some(*action))
}

pub fn placement(settings: &Settings) -> Canvas {
    let mut c = Canvas::new(DASH_W, DASH_H, [24, 19, 35, 255]);
    c.rect(0, 0, DASH_W, 4, BORDER);
    c.text(24, 20, 3, "Placement", INK);
    c.text(
        24,
        60,
        2,
        &format!("{} anchor", settings.anchor.label()),
        MUTED,
    );
    let offset = settings.offset();
    for (y, name, value) in [
        (104, "X offset", format!("{:+} cm", offset.x)),
        (157, "Y offset", format!("{:+} cm", offset.y)),
        (210, "Chat height", format!("{} lines", settings.rows)),
    ] {
        c.text(24, y, 2, name, ACCENT);
        c.text(356, y, 2, &value, INK);
    }
    c.text(
        24,
        258,
        1,
        "Offsets are saved per anchor. Height applies to all anchors.",
        MUTED,
    );
    for (action, rect, label) in PLACEMENT {
        c.button(rect, label, action == Action::Back);
    }
    c
}

const UPDATE_BUTTON: Rect = r(324, 209, 292, 44);
const CHECK_BUTTON: Rect = r(24, 209, 284, 44);
const UPDATE_BACK: Rect = r(24, 280, 192, 40);

pub fn updates_hit(manager: &update::Manager, x: f32, y: f32) -> Option<Action> {
    if UPDATE_BACK.contains(x, y) {
        Some(Action::Back)
    } else if CHECK_BUTTON.contains(x, y) && manager.can_check() {
        Some(Action::CheckUpdate)
    } else if UPDATE_BUTTON.contains(x, y) {
        if manager.can_install() {
            Some(Action::InstallUpdate)
        } else if matches!(manager.status, update::Status::Installed(_)) {
            Some(Action::RestartUpdated)
        } else {
            None
        }
    } else {
        None
    }
}

pub fn updates(manager: &update::Manager) -> Canvas {
    use update::Status;
    let mut c = Canvas::new(DASH_W, DASH_H, [24, 19, 35, 255]);
    c.rect(0, 0, DASH_W, 4, BORDER);
    c.text(24, 22, 3, "Updates", INK);
    c.text(24, 73, 2, &format!("Running v{}", update::CURRENT), MUTED);
    let (status, help) = match &manager.status {
        Status::Idle => ("Check GitHub for updates".into(), ""),
        Status::Disabled => ("Offline demo".into(), "Updates are disabled in demo mode."),
        Status::Checking => ("Checking GitHub...".into(), ""),
        Status::Current => ("No newer ARM64 release".into(), ""),
        Status::Available(version) => (
            format!("v{version} available"),
            if manager.can_install() {
                "Your chat settings will be kept."
            } else {
                "Run the release installer once to enable in-app updates."
            },
        ),
        Status::Installing(version) => (
            format!("Installing v{version}..."),
            "Checking the download and replacing the app.",
        ),
        Status::Installed(version) => (
            format!("Installed v{version}"),
            "Restart the overlay to use the new version.",
        ),
        Status::FailedCheck => (
            "Could not check GitHub".into(),
            "Check your connection and try again.",
        ),
        Status::FailedInstall(version) => (
            format!("Could not install v{version}"),
            "Try again or check the overlay log.",
        ),
    };
    c.text(24, 116, 2, &status, ACCENT);
    c.text(24, 157, 1, help, MUTED);
    if manager.can_check() {
        c.button(CHECK_BUTTON, "Check for updates", false);
    }
    if manager.can_install() {
        c.button(UPDATE_BUTTON, "Install update", true);
    }
    if matches!(manager.status, Status::Installed(_)) {
        c.button(UPDATE_BUTTON, "Restart overlay", true);
    }
    c.button(UPDATE_BACK, "Back", false);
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

const TEXT_WIDTH: usize = 16;
const LINE_HEIGHT: usize = 21;
const CHAT_WIDTH: usize = 480;

pub struct ChatImage {
    pub canvas: Canvas,
    pub visible_assets: Vec<Key>,
    pub animated: bool,
}

pub fn chat_panel(
    settings: &Settings,
    status: &str,
    messages: &VecDeque<Message>,
    catalog: &Catalog,
    cache: &Assets,
    clock: Option<u64>,
) -> ChatImage {
    let rows = usize::from(settings.rows);
    let height = 84 + rows * LINE_HEIGHT;
    let mut c = Canvas::new(
        512,
        height,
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
    c.text(16, height - 22, 1, status, INK);
    let mut lines = VecDeque::new();
    for msg in messages {
        let mut line = Layout::default();
        line.text(&format!("{}:", msg.name), name_color(&msg.name));
        line.space();
        let mut start = 0;
        for native in &msg.emotes {
            line.plain(&msg.text[start..native.start], catalog, cache);
            line.emote(
                Key {
                    provider: Provider::Twitch,
                    id: native.id.clone(),
                },
                &msg.text[native.start..native.end],
                false,
                cache,
            );
            start = native.end;
        }
        line.plain(&msg.text[start..], catalog, cache);
        line.finish();
        // Retain only the latest wrapped rows across messages.
        for row in line.lines {
            if lines.len() == rows {
                lines.pop_front();
            }
            lines.push_back(row);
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
    let mut visible_assets = Vec::new();
    let mut animated = false;
    for (row, draws) in lines.into_iter().enumerate() {
        let y = 55 + row * LINE_HEIGHT;
        for (x, run) in draws {
            match run {
                Draw::Text(text, color) => c.text(16 + x, y + 2, 2, &text, color),
                Draw::Emote {
                    key,
                    fallback,
                    stacked,
                } => {
                    if let Some(sprite) = cache.peek(&key) {
                        let frame = sprite.at(clock);
                        animated |= sprite.animated();
                        c.sprite(
                            16 + x,
                            y + (LINE_HEIGHT - frame.height() as usize) / 2,
                            frame,
                        );
                    } else if !stacked {
                        c.text(16 + x, y + 2, 2, &fallback, INK);
                    }
                    visible_assets.push(key);
                }
            }
        }
    }
    ChatImage {
        canvas: c,
        visible_assets,
        animated,
    }
}

#[derive(Debug)]
enum Draw {
    Text(String, Color),
    Emote {
        key: Key,
        fallback: String,
        stacked: bool,
    },
}

#[derive(Default)]
struct Layout {
    lines: Vec<Vec<(usize, Draw)>>,
    draws: Vec<(usize, Draw)>,
    x: usize,
    gap: bool,
    // Most recent inline emote on this row, for 7TV zero-width modifiers.
    base: Option<(usize, usize)>,
}

impl Layout {
    fn finish(&mut self) {
        if !self.draws.is_empty() {
            self.lines.push(std::mem::take(&mut self.draws));
        }
        self.x = 0;
        self.gap = false;
        self.base = None;
    }

    fn space(&mut self) {
        self.gap = self.x > 0;
    }

    fn place(&mut self, width: usize) -> usize {
        let gap = if self.gap { TEXT_WIDTH } else { 0 };
        if self.x + gap + width > CHAT_WIDTH {
            self.finish();
        } else {
            self.x += gap;
        }
        self.gap = false;
        let start = self.x;
        self.x += width;
        start
    }

    fn text(&mut self, mut text: &str, color: Color) {
        while !text.is_empty() {
            let end = text
                .char_indices()
                .nth(CHAT_WIDTH / TEXT_WIDTH)
                .map_or(text.len(), |(i, _)| i);
            let part = &text[..end];
            let x = self.place(part.chars().count() * TEXT_WIDTH);
            self.draws.push((x, Draw::Text(part.to_owned(), color)));
            self.base = None;
            text = &text[end..];
        }
    }

    fn plain(&mut self, mut text: &str, catalog: &Catalog, cache: &Assets) {
        while !text.is_empty() {
            let whitespace = text.starts_with(char::is_whitespace);
            let end = text
                .find(|c: char| c.is_whitespace() != whitespace)
                .unwrap_or(text.len());
            let word = &text[..end];
            if whitespace {
                self.space();
            } else if let Some(def) = catalog.lookup(word) {
                self.emote(def.key.clone(), word, def.zero_width, cache);
            } else {
                self.text(word, INK);
            }
            text = &text[end..];
        }
    }

    fn emote(&mut self, key: Key, fallback: &str, zero_width: bool, cache: &Assets) {
        let fallback: String = fallback.chars().take(CHAT_WIDTH / TEXT_WIDTH).collect();
        let width = cache.peek(&key).map_or_else(
            || fallback.chars().count().max(1) * TEXT_WIDTH,
            |asset| asset.size().0,
        );
        let stacked = zero_width && self.base.is_some();
        let x = if let Some((base_x, base_width)) = self.base.filter(|_| stacked) {
            (base_x + base_width / 2)
                .saturating_sub(width / 2)
                .min(CHAT_WIDTH - width)
        } else {
            let x = self.place(width);
            self.base = Some((x, width));
            x
        };
        self.draws.push((
            x,
            Draw::Emote {
                key,
                fallback,
                stacked,
            },
        ));
    }
}

// Stable pseudo-random color per IRC login (case insensitive). A light palette
// keeps the name readable over the default dark, translucent background.
fn name_color(name: &str) -> Color {
    const COLORS: [Color; 16] = [
        [255, 167, 193, 255],
        [255, 193, 133, 255],
        [255, 225, 123, 255],
        [225, 242, 142, 255],
        [187, 244, 136, 255],
        [155, 237, 180, 255],
        [137, 233, 206, 255],
        [133, 228, 240, 255],
        [149, 211, 253, 255],
        [165, 181, 255, 255],
        [199, 170, 255, 255],
        [224, 167, 246, 255],
        [251, 156, 231, 255],
        [254, 158, 158, 255],
        [252, 227, 171, 255],
        [174, 220, 220, 255],
    ];
    let hash = name.bytes().fold(0x811c9dc5u32, |hash, byte| {
        (hash ^ u32::from(byte.to_ascii_lowercase())).wrapping_mul(0x01000193)
    });
    COLORS[((hash ^ (hash >> 16)) as usize) % COLORS.len()]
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
        let panel = chat_panel(
            &settings,
            "Ready",
            &VecDeque::new(),
            &Catalog::default(),
            &Assets::new(None),
            None,
        )
        .canvas;
        assert_eq!(panel.pixels[3], 102);
        assert!(panel.pixels.as_chunks::<4>().0.contains(&INK));
    }
    #[test]
    fn hit_testing_and_wrapping() {
        assert_eq!(hit(28.0, DASH_H as f32 - 100.0), Some(Action::Channel));
        assert_eq!(hit(f32::NAN, 0.0), None);
        let mut layout = Layout::default();
        layout.text(&"é".repeat(31), INK);
        layout.finish();
        assert_eq!(layout.lines.len(), 2);
        assert!(matches!(&layout.lines[1][0], (0, Draw::Text(s, _)) if s == "é"));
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

    #[test]
    fn layout_controls_and_panel_height() {
        let y = |px: f32| DASH_H as f32 - px;
        assert_eq!(hit(490., y(160.)), Some(Action::Anchor(Anchor::Head)));
        assert_eq!(placement_hit(556., y(100.)), Some(Action::OffsetX(2)));
        assert_eq!(placement_hit(270., y(153.)), Some(Action::OffsetY(-2)));
        assert_eq!(placement_hit(552., y(206.)), Some(Action::Rows(1)));
        let mut settings = Settings {
            rows: 2,
            ..Settings::default()
        };
        let messages = VecDeque::from([
            Message::new("alice", "one", ""),
            Message::new("bob", "two", ""),
            Message::new("carol", "three", ""),
        ]);
        let catalog = Catalog::default();
        let assets = Assets::new(None);
        let shorter = chat_panel(&settings, "Ready", &messages, &catalog, &assets, None).canvas;
        assert!(
            !shorter
                .pixels
                .as_chunks::<4>()
                .0
                .contains(&name_color("alice"))
        );
        settings.rows = 8;
        let taller = chat_panel(&settings, "Ready", &messages, &catalog, &assets, None).canvas;
        assert!(
            taller
                .pixels
                .as_chunks::<4>()
                .0
                .contains(&name_color("alice"))
        );
        assert_eq!(taller.width, shorter.width);
        assert_eq!(taller.height - shorter.height, 6 * 21);
    }

    #[test]
    fn username_colors_vary_but_are_stable_and_opaque() {
        assert_eq!(name_color("Alice"), name_color("alice"));
        assert_ne!(name_color("alice"), name_color("bob"));
        assert_ne!(name_color("alice"), name_color("carol"));
        assert_eq!(name_color("alice")[3], 255);
    }

    #[test]
    fn inline_emote_alpha_wrapping_and_stacking() {
        let mut p = [0, 0, 0, 0];
        over(&mut p, [200, 100, 50, 128]);
        assert_eq!(p, [200, 100, 50, 128]);
        let mut assets = Assets::new(None);
        let mut catalog = Catalog::default();
        assets.demo(&mut catalog);
        let key = |name| catalog.lookup(name).unwrap().key.clone();
        let mut layout = Layout::default();
        layout.text(&"a".repeat(29), INK);
        layout.space();
        layout.emote(key("DemoStatic"), "DemoStatic", false, &assets);
        assert_eq!(layout.x, 20); // wrapped as a whole
        layout.space();
        layout.emote(key("DemoAnimated"), "DemoAnimated", true, &assets);
        assert_eq!(layout.x, 20); // zero-width modifier didn't advance
        assert!(matches!(
            layout.draws[1],
            (0, Draw::Emote { stacked: true, .. })
        ));
        let msg = Message::new("alice", "DemoStatic DemoAnimated", "");
        let image = chat_panel(
            &Settings::default(),
            "ok",
            &VecDeque::from([msg]),
            &catalog,
            &assets,
            Some(200),
        );
        assert_eq!(image.visible_assets.len(), 2);
        assert!(image.animated);
    }
}
