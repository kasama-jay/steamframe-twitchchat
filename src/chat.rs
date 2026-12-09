use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned, pki_types::ServerName};
use std::{
    fs::File,
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

const HOST: &str = "irc.chat.twitch.tv";
const PORT: u16 = 6697;
const MAX_LINE: usize = 8192;
pub const MAX_CHANNEL_LEN: usize = 25;

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Status(&'static str),
    RoomId(String),
    Message(Message),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    pub name: String,
    pub text: String,
    pub emotes: Vec<NativeEmote>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct NativeEmote {
    pub start: usize,
    pub end: usize,
    pub id: String,
}

impl Message {
    pub fn new(name: &str, text: &str, tag: &str) -> Self {
        // /me emote offsets exclude the CTCP ACTION wrapper. Replace controls
        // rather than deleting them to preserve Twitch's code-point positions.
        let text = text
            .strip_prefix("\x01ACTION ")
            .and_then(|s| s.strip_suffix('\x01'))
            .unwrap_or(text);
        let text: String = text
            .chars()
            .take(500)
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect();
        let mut emotes = Vec::new();
        if !tag.is_empty() {
            let offsets: Vec<_> = text
                .char_indices()
                .map(|(i, _)| i)
                .chain([text.len()])
                .collect();
            for (id, ranges) in tag.split('/').filter_map(|group| group.split_once(':')) {
                if !valid_emote_id(id) {
                    continue;
                }
                for (start, end) in ranges.split(',').filter_map(|range| range.split_once('-')) {
                    let (Ok(start), Ok(end)) = (start.parse::<usize>(), end.parse::<usize>())
                    else {
                        continue;
                    };
                    if start <= end && end < offsets.len().saturating_sub(1) {
                        emotes.push(NativeEmote {
                            start: offsets[start],
                            end: offsets[end + 1],
                            id: id.to_owned(),
                        });
                    }
                }
            }
            emotes.sort_unstable_by_key(|entry| (entry.start, entry.end));
            let mut previous_end = 0;
            emotes.retain(|entry| {
                if entry.start < previous_end {
                    return false;
                }
                previous_end = entry.end;
                true
            });
        }
        Self {
            name: name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .take(MAX_CHANNEL_LEN)
                .collect(),
            text,
            emotes,
        }
    }
}

pub fn valid_emote_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn room_id(id: &str) -> Option<&str> {
    (!id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

pub struct Chat {
    pub events: Receiver<Event>,
    stop: Arc<AtomicBool>,
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn channel(input: &str) -> Option<String> {
    let name = input.trim().trim_start_matches('#');
    (name.len() <= MAX_CHANNEL_LEN && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .then(|| name.to_ascii_lowercase())
}

impl Chat {
    pub fn connect(room: String) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let (tx, events) = mpsc::sync_channel(128);
        thread::spawn(move || run(&room, &flag, &tx));
        Self { events, stop }
    }
}

fn run(room: &str, stop: &AtomicBool, tx: &SyncSender<Event>) {
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );
    let mut backoff = 1;
    while !stop.load(Ordering::Relaxed) {
        let _ = tx.try_send(Event::Status("Connecting..."));
        let started = Instant::now();
        if let Err(error) = session(room, stop, tx, Arc::clone(&config)) {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            eprintln!("Twitch IRC #{room}: {error}");
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if started.elapsed() > Duration::from_secs(60) {
            backoff = 1;
        }
        let _ = tx.try_send(Event::Status("Disconnected - retrying"));
        for _ in 0..backoff * 5 {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            thread::sleep(Duration::from_millis(200));
        }
        backoff = (backoff * 2).min(30);
    }
}

fn session(
    room: &str,
    stop: &AtomicBool,
    tx: &SyncSender<Event>,
    config: Arc<ClientConfig>,
) -> io::Result<()> {
    let mut stream = None;
    for addr in (HOST, PORT).to_socket_addrs()?.take(6) {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if let Ok(tcp) = TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
            stream = Some(tcp);
            break;
        }
    }
    let tcp = stream.ok_or_else(|| io::Error::other("no Twitch IRC address reachable"))?;
    tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(5)))?;
    let tls = ClientConnection::new(config, ServerName::try_from(HOST).unwrap())
        .map_err(io::Error::other)?;
    let mut conn = StreamOwned::new(tls, tcp);
    let started = Instant::now();
    let mut nonce = [0; 4];
    File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    let nick = 10_000_000 + u32::from_ne_bytes(nonce) % 90_000_000;
    write!(
        conn,
        "CAP REQ :twitch.tv/tags twitch.tv/commands\r\nPASS SCHMOOPIIE\r\nNICK justinfan{nick}\r\nJOIN #{room}\r\n"
    )?;
    conn.flush()?;
    conn.sock
        .set_read_timeout(Some(Duration::from_millis(350)))?;
    let mut input = [0; 4096];
    let mut line = Vec::with_capacity(1024);
    let mut joined = false;
    let mut known_room = false;
    let mut last_read = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if !joined && started.elapsed() > Duration::from_secs(15) {
            return Err(io::Error::other("Twitch did not confirm the channel join"));
        }
        if last_read.elapsed() > Duration::from_secs(360) {
            return Err(io::Error::other("Twitch IRC connection went idle"));
        }
        let count = match conn.read(&mut input) {
            Ok(0) => return Err(io::Error::other("server closed the connection")),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        };
        last_read = Instant::now();
        for &byte in &input[..count] {
            if byte != b'\n' {
                if line.len() == MAX_LINE {
                    return Err(io::Error::other("oversized IRC line"));
                }
                line.push(byte);
                continue;
            }
            let text = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(&line));
            match parse(&text, room) {
                Reply::Ping(payload) => {
                    write!(conn, "PONG {payload}\r\n")?;
                    conn.flush()?;
                }
                Reply::Joined if !joined => {
                    joined = true;
                    let _ = tx.try_send(Event::Status("Connected"));
                }
                Reply::Reconnect => return Err(io::Error::other("server requested reconnect")),
                Reply::Rejected => {
                    return Err(io::Error::other(
                        "Twitch rejected the anonymous IRC login or join",
                    ));
                }
                Reply::RoomId(id) if !known_room => {
                    known_room = tx.try_send(Event::RoomId(id.to_owned())).is_ok();
                }
                Reply::Chat {
                    name,
                    text,
                    tag,
                    room,
                } => {
                    if !known_room && let Some(id) = room {
                        known_room = tx.try_send(Event::RoomId(id.to_owned())).is_ok();
                    }
                    let _ = tx.try_send(Event::Message(Message::new(name, text, tag)));
                }
                _ => {}
            }
            line.clear();
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Reply<'a> {
    Ping(&'a str),
    Joined,
    RoomId(&'a str),
    Chat {
        name: &'a str,
        text: &'a str,
        tag: &'a str,
        room: Option<&'a str>,
    },
    Reconnect,
    Rejected,
    Ignore,
}

fn parse<'a>(line: &'a str, room: &str) -> Reply<'a> {
    let (tags, line) = if let Some(tail) = line.strip_prefix('@') {
        tail.split_once(' ').unwrap_or(("", ""))
    } else {
        ("", line)
    };
    let tag = |key: &str| {
        tags.split(';')
            .filter_map(|pair| pair.split_once('='))
            .find_map(|(k, v)| (k == key).then_some(v))
    };
    let (prefix, rest) = if let Some(tail) = line.strip_prefix(':') {
        tail.split_once(' ').unwrap_or(("", ""))
    } else {
        ("", line)
    };
    let (command, args) = rest.split_once(' ').unwrap_or((rest, ""));
    let target_matches = |arg: &str| {
        arg.strip_prefix('#')
            .is_some_and(|name| name.eq_ignore_ascii_case(room))
    };
    match command {
        "PING" if !args.is_empty() && !args.contains(['\r', '\n']) => Reply::Ping(args),
        "366" if args.split(' ').nth(1).is_some_and(target_matches) => Reply::Joined,
        "RECONNECT" => Reply::Reconnect,
        "NOTICE"
            if args.starts_with("* :") || args.split(' ').next().is_some_and(target_matches) =>
        {
            Reply::Rejected
        }
        "ROOMSTATE" if args.split(' ').next().is_some_and(target_matches) => tag("room-id")
            .and_then(room_id)
            .map_or(Reply::Ignore, Reply::RoomId),
        "PRIVMSG" => {
            if let Some((target, text)) = args.split_once(" :")
                && target_matches(target)
                && let Some((name, _)) = prefix.split_once('!')
            {
                return Reply::Chat {
                    name,
                    text,
                    tag: tag("emotes").unwrap_or_default(),
                    room: tag("room-id").and_then(room_id),
                };
            }
            Reply::Ignore
        }
        _ => Reply::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_safe_channel_logins() {
        assert_eq!(channel(" #Example_123 ").as_deref(), Some("example_123"));
        assert_eq!(channel(""), Some(String::new()));
        for input in [
            "test\r\nJOIN evil",
            "a,b",
            "a b",
            "https://twitch.tv/a",
            "å",
        ] {
            assert_eq!(channel(input), None);
        }
    }

    #[test]
    fn parses_chat_and_irc_control() {
        assert_eq!(
            parse("PING :tmi.twitch.tv", "x"),
            Reply::Ping(":tmi.twitch.tv")
        );
        assert_eq!(
            parse(":tmi.twitch.tv 366 justinfan23 #x :End of /NAMES list", "x"),
            Reply::Joined
        );
        assert_eq!(
            parse("@foo=bar :name!name@host PRIVMSG #X :hi : chat", "x"),
            Reply::Chat {
                name: "name",
                text: "hi : chat",
                tag: "",
                room: None,
            }
        );
        assert_eq!(
            parse(":name!name@host PRIVMSG #other :hi", "x"),
            Reply::Ignore
        );
        assert_eq!(parse(":tmi.twitch.tv RECONNECT", "x"), Reply::Reconnect);
        assert_eq!(
            parse(":tmi.twitch.tv NOTICE * :Login authentication failed", "x"),
            Reply::Rejected
        );
    }

    #[test]
    fn parses_native_emotes_and_room_ids_with_unicode_and_actions() {
        assert_eq!(
            parse("@room-id=12826;slow=0 :tmi.twitch.tv ROOMSTATE #x", "x"),
            Reply::RoomId("12826")
        );
        assert_eq!(
            parse(
                "@room-id=123;emotes=25:2-6 :alice!a@h PRIVMSG #x :😀 Kappa",
                "x"
            ),
            Reply::Chat {
                name: "alice",
                text: "😀 Kappa",
                tag: "25:2-6",
                room: Some("123")
            }
        );
        let msg = Message::new(
            "alice",
            "\x01ACTION 😀 Kappa Hi Pog\x01",
            "25:2-6,999-1000/emotesv2_ab:11-13/..bad:0-0/55:5-8",
        );
        assert_eq!(msg.emotes.len(), 2);
        assert_eq!(
            (
                &msg.text[msg.emotes[0].start..msg.emotes[0].end],
                msg.emotes[0].id.as_str()
            ),
            ("Kappa", "25")
        );
        assert_eq!(
            (
                &msg.text[msg.emotes[1].start..msg.emotes[1].end],
                msg.emotes[1].id.as_str()
            ),
            ("Pog", "emotesv2_ab")
        );
    }
}
