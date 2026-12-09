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
    Message { name: String, text: String },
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
        "PASS SCHMOOPIIE\r\nNICK justinfan{nick}\r\nJOIN #{room}\r\n"
    )?;
    conn.flush()?;
    conn.sock
        .set_read_timeout(Some(Duration::from_millis(350)))?;
    let mut input = [0; 4096];
    let mut line = Vec::with_capacity(1024);
    let mut joined = false;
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
                Reply::Chat { name, text } => {
                    let _ = tx.try_send(Event::Message {
                        name: name
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                            .take(MAX_CHANNEL_LEN)
                            .collect(),
                        text: text.chars().filter(|c| !c.is_control()).take(500).collect(),
                    });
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
    Chat { name: &'a str, text: &'a str },
    Reconnect,
    Rejected,
    Ignore,
}

fn parse<'a>(line: &'a str, room: &str) -> Reply<'a> {
    let line = if line.starts_with('@') {
        line.split_once(' ').map_or("", |(_, rest)| rest)
    } else {
        line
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
        "PRIVMSG" => {
            if let Some((target, text)) = args.split_once(" :")
                && target_matches(target)
                && let Some((name, _)) = prefix.split_once('!')
            {
                return Reply::Chat { name, text };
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
                text: "hi : chat"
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
}
