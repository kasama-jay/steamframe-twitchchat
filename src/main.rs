mod chat;
mod ui;
mod vr;

use std::{
    collections::VecDeque,
    env,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};
use vr::Target;

#[derive(Debug, PartialEq, Eq)]
struct Settings {
    channel: String,
    right: bool,
    opacity: u8,
    visible: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            channel: String::new(),
            right: false,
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
                Some(("hand", "right")) => settings.right = true,
                Some(("hand", "left")) => settings.right = false,
                Some(("opacity", value)) => {
                    if let Ok(percent) = opacity(value) {
                        settings.opacity = percent;
                    }
                }
                Some(("visible", "false")) => settings.visible = false,
                Some(("visible", "true")) => settings.visible = true,
                _ => {}
            }
        }
        settings
    }

    fn encode(&self) -> String {
        format!(
            "channel={}\nhand={}\nopacity={}\nvisible={}\n",
            self.channel,
            if self.right { "right" } else { "left" },
            self.opacity,
            self.visible
        )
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

const HELP: &str = "Usage: steamframe-twitchchat [--channel LOGIN] [--hand left|right] [--opacity 0..100] [--demo]\n       steamframe-twitchchat --probe LOGIN\n\nSet a channel, left/right hand, or background opacity (saved on launch).\n--demo uses sample text without contacting Twitch. --probe tests anonymous TLS IRC without SteamVR.";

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
            "--demo" => demo = true,
            "--channel" | "--hand" | "--opacity" | "--probe" => {
                let value = args
                    .next()
                    .filter(|v| !v.starts_with("--"))
                    .ok_or_else(|| io::Error::other(format!("missing value for {arg}")))?;
                match arg.as_str() {
                    "--channel" => overrides.push(("channel", channel_or_error(&value)?)),
                    "--hand" => {
                        if value != "left" && value != "right" {
                            return Err(io::Error::other("hand must be left or right"));
                        }
                        overrides.push(("hand", value));
                    }
                    "--opacity" => overrides.push(("opacity", opacity(&value)?.to_string())),
                    "--probe" => {
                        let channel = channel_or_error(&value)?;
                        if channel.is_empty()
                            || args.peek().is_some()
                            || demo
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
    overlay(bundle, &config, settings, demo)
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

fn overlay(bundle: &Path, config: &Path, mut settings: Settings, demo: bool) -> io::Result<()> {
    use ui::Action;
    let mut vr = vr::Vr::open(bundle)?;
    vr.draw(Target::Icon, &mut ui::icon())?;
    let mut messages = VecDeque::with_capacity(24);
    let mut client = start_chat(&settings, demo);
    let mut status = startup_status(&settings, demo);
    let mut notice = None;
    let mut wrist_dirty = true;
    let mut dash_dirty = true;
    let mut wrist_ready = false;
    let mut editor: Option<ui::ChannelEditor> = None;
    let mut last_upload = None;
    let mut last_pin = None;
    let mut upload_errors = 0;
    if demo {
        messages.push_back((
            "hello_frame".into(),
            "Hey chat! This is a local demo.".into(),
        ));
        messages.push_back((
            "wrist_test".into(),
            "Try swapping hands in the SteamVR dashboard.".into(),
        ));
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
                                        }
                                        client = start_chat(&settings, demo);
                                        status = startup_status(&settings, demo);
                                        wrist_dirty = true;
                                        change = true;
                                    }
                                }
                            }
                        }
                    } else if let Some(action) = ui::hit(x, y) {
                        notice = None;
                        dash_dirty = true;
                        match action {
                            Action::Channel => {
                                editor = Some(ui::ChannelEditor::new(&settings.channel));
                            }
                            Action::Left => {
                                settings.right = false;
                                change = true;
                            }
                            Action::Right => {
                                settings.right = true;
                                change = true;
                            }
                            Action::Dimmer => {
                                settings.opacity = settings.opacity.saturating_sub(10);
                                wrist_dirty = true;
                                change = true;
                            }
                            Action::Brighter => {
                                settings.opacity = (settings.opacity + 10).min(100);
                                wrist_dirty = true;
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
                        wrist_dirty = true;
                    }
                    chat::Event::Status(_) => {}
                    chat::Event::Message { name, text } => {
                        if messages.len() == 24 {
                            messages.pop_front();
                        }
                        messages.push_back((name, text));
                        wrist_dirty = true;
                    }
                }
            }
        }
        if dash_dirty {
            let mut canvas = match &editor {
                Some(editor) => ui::editor(editor),
                None => ui::dashboard(&settings, notice.unwrap_or(status)),
            };
            vr.draw(Target::Dashboard, &mut canvas)?;
            dash_dirty = false;
        }
        if settings.visible
            && wrist_dirty
            && last_upload.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(750))
        {
            last_upload = Some(Instant::now());
            match vr.draw(Target::Wrist, &mut ui::wrist(&settings, status, &messages)) {
                Ok(()) => {
                    upload_errors = 0;
                    wrist_ready = true;
                    wrist_dirty = false;
                }
                Err(error) => {
                    upload_errors += 1;
                    if upload_errors == 3 {
                        return Err(error);
                    }
                }
            }
        }
        if last_pin.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(100)) {
            vr.pin(settings.right, settings.visible && wrist_ready)?;
            last_pin = Some(Instant::now());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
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
        assert!(cfg.right && !cfg.visible);
        assert_eq!(Settings::parse(&cfg.encode()), cfg);
        assert_eq!(
            Settings::parse("opacity=150\nchannel=bad user"),
            Settings::default()
        );
    }
}
