mod chat;
mod emotes;
mod net;
mod ui;
mod update;
mod vr;
mod vulkan;

use std::{
    collections::VecDeque,
    env,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    thread,
    time::{Duration, Instant},
};
use vr::Target;

// The discriminants are also used by the native OpenVR bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
enum Anchor {
    Left = 0,
    Right = 1,
    Head = 2,
}

impl Anchor {
    const ALL: [Self; 3] = [Self::Left, Self::Right, Self::Head];

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|anchor| anchor.key() == value)
    }

    fn key(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Head => "head",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Head => "Head",
        }
    }
}

const MIN_ROWS: u8 = 2;
const MAX_ROWS: u8 = 18;
const MAX_OFFSET_CM: i16 = 60;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Offset {
    x: i16,
    y: i16,
}

#[derive(Debug, PartialEq, Eq)]
struct Settings {
    channel: String,
    anchor: Anchor,
    offsets: [Offset; 3],
    rows: u8,
    opacity: u8,
    visible: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            channel: String::new(),
            anchor: Anchor::Left,
            offsets: [Offset::default(); 3],
            rows: 8,
            opacity: 72,
            visible: true,
        }
    }
}

impl Settings {
    fn read(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(data) => Ok(Self::parse(&data)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    fn parse(data: &str) -> Self {
        let mut settings = Self::default();
        for line in data.lines() {
            match line.split_once('=') {
                Some(("channel", value)) => {
                    settings.channel = chat::channel(value).unwrap_or_default()
                }
                // Read the old hand=left/right setting when upgrading.
                Some(("anchor" | "hand", value)) => {
                    if let Some(anchor) = Anchor::parse(value) {
                        settings.anchor = anchor;
                    }
                }
                Some(("rows", value)) => {
                    if let Ok(n) = rows(value) {
                        settings.rows = n;
                    }
                }
                Some(("opacity", value)) => {
                    if let Ok(percent) = opacity(value) {
                        settings.opacity = percent;
                    }
                }
                Some(("visible", "false")) => settings.visible = false,
                Some(("visible", "true")) => settings.visible = true,
                Some((key, value)) => {
                    if let Some((anchor, axis)) = key.split_once('_')
                        && let Some(anchor) = Anchor::parse(anchor)
                        && let Ok(cm) = value.parse::<i16>()
                        && (-MAX_OFFSET_CM..=MAX_OFFSET_CM).contains(&cm)
                    {
                        let offset = &mut settings.offsets[anchor as usize];
                        match axis {
                            "x_cm" => offset.x = cm,
                            "y_cm" => offset.y = cm,
                            _ => {}
                        }
                    }
                }
                None => {}
            }
        }
        settings
    }

    fn offset(&self) -> Offset {
        self.offsets[self.anchor as usize]
    }

    fn offset_mut(&mut self) -> &mut Offset {
        &mut self.offsets[self.anchor as usize]
    }

    fn encode(&self) -> String {
        use std::fmt::Write as _;
        let mut text = format!(
            "channel={}\nanchor={}\nrows={}\nopacity={}\nvisible={}\n",
            self.channel,
            self.anchor.key(),
            self.rows,
            self.opacity,
            self.visible,
        );
        for anchor in Anchor::ALL {
            let key = anchor.key();
            let Offset { x, y } = self.offsets[anchor as usize];
            writeln!(text, "{key}_x_cm={x}\n{key}_y_cm={y}").unwrap();
        }
        text
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        // The application lock serializes writers. Create a new temporary file so
        // an existing symlink cannot redirect the write.
        let temp = path.with_extension(format!("tmp-{}", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let result = (|| {
            file.write_all(self.encode().as_bytes())?;
            file.sync_all()?;
            fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}

fn opacity(value: &str) -> io::Result<u8> {
    value
        .parse::<u8>()
        .ok()
        .filter(|&n| n <= 100)
        .ok_or_else(|| io::Error::other("opacity must be 0 through 100"))
}

fn rows(value: &str) -> io::Result<u8> {
    value
        .parse()
        .ok()
        .filter(|n| (MIN_ROWS..=MAX_ROWS).contains(n))
        .ok_or_else(|| io::Error::other(format!("rows must be {MIN_ROWS} through {MAX_ROWS}")))
}

fn channel_or_error(value: &str) -> io::Result<String> {
    chat::channel(value).ok_or_else(|| {
        io::Error::other("use a Twitch login (letters, digits or underscore; max 25 characters)")
    })
}

fn config_home() -> io::Result<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .ok_or_else(|| io::Error::other("no home directory"))
}

fn emote_cache_dir() -> Option<PathBuf> {
    env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .map(|base| base.join("steamframe-twitchchat/emotes-v1"))
}

const HELP: &str = "Usage: steamframe-twitchchat [--channel LOGIN] [--anchor left|right|head] [--rows 2..18] [--opacity 0..100] [--static-emotes] [--demo]\n       steamframe-twitchchat --probe LOGIN\n\nSet a channel, attachment, panel height, or opacity (saved on launch).\n--demo uses sample text and emotes without contacting Twitch. --static-emotes disables animation.\n--probe tests anonymous TLS IRC. --probe-emotes ROOM_ID tests CDN images and catalogs.\n--check-update checks GitHub without starting SteamVR.";

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("Twitch Chat: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run() -> io::Result<()> {
    let mut args = env::args().skip(1).peekable();
    let mut overrides = Vec::new();
    let mut demo = false;
    let mut static_emotes = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--version" => {
                println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--check-update" => {
                if args.peek().is_some() || demo || static_emotes || !overrides.is_empty() {
                    return Err(io::Error::other("usage: --check-update"));
                }
                return update::check_cli();
            }
            "--demo" => demo = true,
            "--static-emotes" => static_emotes = true,
            "--channel" | "--anchor" | "--hand" | "--rows" | "--opacity" | "--probe"
            | "--probe-emotes" => {
                let value = args
                    .next()
                    .filter(|v| !v.starts_with("--"))
                    .ok_or_else(|| io::Error::other(format!("missing value for {arg}")))?;
                match arg.as_str() {
                    "--channel" => overrides.push(("channel", channel_or_error(&value)?)),
                    "--anchor" | "--hand" => {
                        let Some(anchor) = Anchor::parse(&value) else {
                            return Err(io::Error::other("anchor must be left, right or head"));
                        };
                        overrides.push(("anchor", anchor.key().to_owned()));
                    }
                    "--rows" => overrides.push(("rows", rows(&value)?.to_string())),
                    "--opacity" => overrides.push(("opacity", opacity(&value)?.to_string())),
                    "--probe-emotes" => {
                        if args.peek().is_some() || demo || static_emotes || !overrides.is_empty() {
                            return Err(io::Error::other("usage: --probe-emotes ROOM_ID"));
                        }
                        return emotes::probe(&value);
                    }
                    "--probe" => {
                        let channel = channel_or_error(&value)?;
                        if channel.is_empty()
                            || args.peek().is_some()
                            || demo
                            || static_emotes
                            || !overrides.is_empty()
                        {
                            return Err(io::Error::other("usage: --probe LOGIN"));
                        }
                        return probe(channel);
                    }
                    _ => unreachable!(),
                }
            }
            _ => return Err(io::Error::other(format!("unknown argument {arg}\n{HELP}"))),
        }
    }
    let dir = config_home()?.join("steamframe-twitchchat");
    fs::create_dir_all(&dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("overlay.lock"))?;
    lock.try_lock()
        .map_err(|e| io::Error::other(format!("cannot lock overlay (already running?): {e}")))?;
    let config = dir.join("settings.conf");
    let mut settings = Settings::read(&config)?;
    if !overrides.is_empty() {
        let mut data = settings.encode();
        for (key, value) in overrides {
            data.push_str(&format!("{key}={value}\n"));
        }
        settings = Settings::parse(&data);
        settings.save(&config)?;
    }
    let exe = env::current_exe()?;
    let bundle = exe
        .parent()
        .ok_or_else(|| io::Error::other("executable has no parent directory"))?;
    if let Some(exe) = overlay(bundle, &config, settings, demo, static_emotes)? {
        // OpenVR is shut down by overlay() before exec. The config lock's
        // close-on-exec descriptor is released when the new image starts.
        let mut command = Command::new(exe);
        if static_emotes {
            command.arg("--static-emotes");
        }
        return Err(command.exec());
    }
    Ok(())
}

fn probe(channel: String) -> io::Result<()> {
    let client = chat::Chat::connect(channel.clone());
    let deadline = Instant::now() + Duration::from_secs(20);
    while let Ok(event) = client
        .events
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        if event == chat::Event::Status("Connected") {
            println!("Joined #{channel} over TLS using anonymous Twitch IRC");
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    Err(io::Error::other("timed out waiting for a Twitch IRC join"))
}

fn overlay(
    bundle: &Path,
    config: &Path,
    mut settings: Settings,
    demo: bool,
    static_emotes: bool,
) -> io::Result<Option<PathBuf>> {
    use ui::Action;
    enum Page {
        Main,
        Placement,
        Updates,
    }
    let mut vr = vr::Vr::open(bundle)?;
    vr.draw(Target::Icon, &mut ui::icon())?;
    let mut messages = VecDeque::with_capacity(24);
    let mut catalog = emotes::Catalog::default();
    let mut assets = emotes::Assets::new(if demo { None } else { emote_cache_dir() });
    let started = Instant::now();
    let mut animated_on_screen = false;
    let mut last_pixels = None;
    let mut client = start_chat(&settings, demo);
    let mut status = startup_status(&settings, demo);
    let mut notice = None;
    let mut chat_dirty = true;
    let mut dash_dirty = true;
    let mut chat_ready = false;
    let mut editor: Option<ui::ChannelEditor> = None;
    let mut page = Page::Main;
    let mut update = update::Manager::new(bundle, config, demo);
    update.check();
    let mut last_upload = None;
    let mut last_pin = None;
    let mut upload_errors = 0;
    if demo {
        assets.demo(&mut catalog);
        for (name, text) in [
            ("hello_frame", "Hey chat!"),
            ("moonbase", "Hello from the Moon. DemoStatic"),
            ("wrist_test", "Try the Placement menu."),
            ("pixelpilot", "Switch hands or try Head."),
            ("moonbase", "I like it a little lower."),
            ("hello_frame", "Make the panel taller to fit more chat."),
            ("jadefox", "Same username, same color!"),
            ("wrist_test", "DemoAnimated DemoStatic DemoAnimated"),
        ] {
            messages.push_back(chat::Message::new(name, text, ""));
        }
    }
    'app: loop {
        for _ in 0..64 {
            let Some(event) = vr.poll() else {
                break;
            };
            let mut change = false;
            match event {
                vr::Event::Quit => break 'app,
                vr::Event::Click(x, y) => {
                    if let Some(channel_editor) = &mut editor {
                        if let Some(key) = ui::editor_hit(x, y) {
                            dash_dirty = true;
                            match channel_editor.press(key) {
                                ui::EditResult::Continue => {}
                                ui::EditResult::Cancel => editor = None,
                                ui::EditResult::Save(name) => {
                                    editor = None;
                                    if name != settings.channel {
                                        settings.channel = name;
                                        if !demo {
                                            messages.clear();
                                            catalog = emotes::Catalog::default();
                                        }
                                        client = start_chat(&settings, demo);
                                        status = startup_status(&settings, demo);
                                        chat_dirty = true;
                                        change = true;
                                    }
                                }
                            }
                        }
                    } else if let Some(action) = match page {
                        Page::Main => ui::hit(x, y),
                        Page::Placement => ui::placement_hit(x, y),
                        Page::Updates => ui::updates_hit(&update, x, y),
                    } {
                        notice = None;
                        dash_dirty = true;
                        match action {
                            Action::Channel => {
                                editor = Some(ui::ChannelEditor::new(&settings.channel));
                            }
                            Action::Anchor(anchor) => {
                                settings.anchor = anchor;
                                change = true;
                            }
                            Action::Placement => page = Page::Placement,
                            Action::Updates => page = Page::Updates,
                            Action::CheckUpdate => update.check(),
                            Action::InstallUpdate => update.install(),
                            Action::RestartUpdated => {
                                if let Some(path) = update.restart_path() {
                                    return Ok(Some(path));
                                }
                            }
                            Action::Back => page = Page::Main,
                            Action::OffsetX(delta) => {
                                let offset = settings.offset_mut();
                                offset.x = (offset.x + delta).clamp(-MAX_OFFSET_CM, MAX_OFFSET_CM);
                                change = true;
                            }
                            Action::OffsetY(delta) => {
                                let offset = settings.offset_mut();
                                offset.y = (offset.y + delta).clamp(-MAX_OFFSET_CM, MAX_OFFSET_CM);
                                change = true;
                            }
                            Action::ResetOffset => {
                                *settings.offset_mut() = Offset::default();
                                change = true;
                            }
                            Action::Rows(delta) => {
                                settings.rows = settings
                                    .rows
                                    .saturating_add_signed(delta)
                                    .clamp(MIN_ROWS, MAX_ROWS);
                                chat_dirty = true;
                                change = true;
                            }
                            Action::Dimmer => {
                                settings.opacity = settings.opacity.saturating_sub(10);
                                chat_dirty = true;
                                change = true;
                            }
                            Action::Brighter => {
                                settings.opacity = (settings.opacity + 10).min(100);
                                chat_dirty = true;
                                change = true;
                            }
                            Action::Toggle => {
                                settings.visible = !settings.visible;
                                change = true;
                            }
                            Action::Quit => break 'app,
                        }
                    }
                }
            }
            if change {
                last_pin = None;
                if let Err(e) = settings.save(config) {
                    eprintln!("Save settings: {e}");
                    notice = Some("Settings changed but could not be saved");
                }
            }
        }
        if let Some(chat) = &client {
            for event in chat.events.try_iter().take(128) {
                match event {
                    chat::Event::Status(new) if status != new => {
                        status = new;
                        dash_dirty = true;
                        chat_dirty = true;
                    }
                    chat::Event::Status(_) => {}
                    chat::Event::RoomId(id) => catalog.room(id),
                    chat::Event::Message(message) => {
                        if messages.len() == 24 {
                            messages.pop_front();
                        }
                        messages.push_back(message);
                        chat_dirty = true;
                    }
                }
            }
        }
        dash_dirty |= update.poll();
        if dash_dirty {
            let mut canvas = match &editor {
                Some(editor) => ui::editor(editor),
                None => match page {
                    Page::Main => ui::dashboard(
                        &settings,
                        notice.unwrap_or(status),
                        update.update_available(),
                    ),
                    Page::Placement => ui::placement(&settings),
                    Page::Updates => ui::updates(&update),
                },
            };
            vr.draw(Target::Dashboard, &mut canvas)?;
            dash_dirty = false;
        }
        let catalog_changed = catalog.poll();
        let assets_changed = assets.poll();
        chat_dirty |= catalog_changed || assets_changed;
        let animate = animated_on_screen && vr.animation_active();
        let update_every = if vr.animation_active() {
            Duration::from_millis(83)
        } else {
            Duration::from_millis(750)
        };
        if settings.visible
            && (chat_dirty || animate)
            && last_upload.is_none_or(|t: Instant| t.elapsed() >= update_every)
        {
            last_upload = Some(Instant::now());
            let was_vulkan = vr.animation_active();
            let mut frame = ui::chat_panel(
                &settings,
                status,
                &messages,
                &catalog,
                &assets,
                was_vulkan.then(|| started.elapsed().as_millis() as u64),
            );
            for key in &frame.visible_assets {
                assets.touch(key);
            }
            animated_on_screen = frame.animated;
            if frame.animated && !static_emotes && !was_vulkan {
                vr.prepare_animation();
            }
            if last_pixels.as_ref() == Some(&frame.canvas.pixels)
                && was_vulkan == vr.animation_active()
            {
                chat_dirty = false;
            } else {
                match vr.draw_chat(&mut frame.canvas) {
                    Ok(()) => {
                        last_pixels = Some(frame.canvas.pixels);
                        upload_errors = 0;
                        chat_ready = true;
                        chat_dirty = false;
                    }
                    Err(error) => {
                        last_pixels = None;
                        chat_dirty = true;
                        upload_errors += 1;
                        if upload_errors == 3 {
                            return Err(error);
                        }
                    }
                }
            }
        }
        if last_pin.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(100)) {
            vr.pin(
                settings.anchor,
                settings.offset(),
                settings.visible && chat_ready,
            )?;
            last_pin = Some(Instant::now());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(None)
}

fn startup_status(settings: &Settings, demo: bool) -> &'static str {
    if demo {
        "Demo - no network"
    } else if settings.channel.is_empty() {
        "No channel selected"
    } else {
        "Connecting..."
    }
}

fn start_chat(settings: &Settings, demo: bool) -> Option<chat::Chat> {
    (!demo && !settings.channel.is_empty()).then(|| chat::Chat::connect(settings.channel.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_validate_and_roundtrip() {
        let cfg = Settings::parse("channel=#FOO_1\nopacity=0\nhand=right\nvisible=false\n");
        assert_eq!(cfg.channel, "foo_1");
        assert_eq!(cfg.opacity, 0);
        assert_eq!(cfg.anchor, Anchor::Right);
        assert!(!cfg.visible);
        assert_eq!(Settings::parse(&cfg.encode()), cfg);
        assert_eq!(
            Settings::parse("opacity=150\nchannel=bad user"),
            Settings::default()
        );
    }

    #[test]
    fn placement_settings_are_per_anchor_and_bounded() {
        let mut cfg = Settings::parse(
            "anchor=head\nleft_x_cm=-8\nright_y_cm=4\nhead_x_cm=6\nhead_y_cm=-60\nrows=18\n",
        );
        assert_eq!(cfg.anchor, Anchor::Head);
        assert_eq!(cfg.offset(), Offset { x: 6, y: -60 });
        assert_eq!(cfg.rows, MAX_ROWS);
        cfg.anchor = Anchor::Left;
        assert_eq!(cfg.offset(), Offset { x: -8, y: 0 });
        cfg.offset_mut().y = 2;
        cfg.anchor = Anchor::Right;
        assert_eq!(cfg.offset(), Offset { x: 0, y: 4 });
        assert_eq!(Settings::parse(&cfg.encode()), cfg);
        assert_eq!(
            Settings::parse("anchor=unknown\nrows=19\nleft_x_cm=61\n"),
            Settings::default()
        );
    }
}
