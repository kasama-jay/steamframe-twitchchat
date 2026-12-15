mod disk;

use crate::{
    chat::valid_emote_id,
    net::{USER_AGENT, http_agent},
};
use image::{
    AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, Limits, RgbaImage,
    codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::{self, Cursor, Read},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

const MAX_CATALOG_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 1024 * 1024;
const MAX_RAM_BYTES: usize = 16 * 1024 * 1024;
const MAX_RAM_ENTRIES: usize = 256;
const MAX_ANIM_FRAMES: usize = 240;
const REFRESH: Duration = Duration::from_secs(600);
const TOUCH_INTERVAL: Duration = Duration::from_secs(300);
pub const ICON_HEIGHT: u32 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    Twitch,
    BetterTtv,
    SevenTv,
    Demo,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub provider: Provider,
    pub id: String,
}

impl Key {
    fn url(&self) -> Option<String> {
        if !valid_emote_id(&self.id) {
            return None;
        }
        let id = &self.id;
        Some(match self.provider {
            Provider::Twitch => {
                format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/1.0")
            }
            Provider::BetterTtv => format!("https://cdn.betterttv.net/emote/{id}/1x"),
            Provider::SevenTv => format!("https://cdn.7tv.app/emote/{id}/1x.webp"),
            Provider::Demo => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Definition {
    pub key: Key,
    pub zero_width: bool,
}

type Set = HashMap<String, Definition>;
type CatalogUpdates = mpsc::Receiver<(usize, Set)>;

#[derive(Default)]
pub struct Catalog {
    // Low to high precedence: global BTTV, global 7TV, channel BTTV, channel 7TV.
    sets: [Set; 4],
    room: Option<String>,
    updates: Option<CatalogUpdates>,
    refresh: Option<Instant>,
}

impl Catalog {
    pub fn room(&mut self, id: String) {
        if self.room.as_ref() == Some(&id) {
            return;
        }
        *self = Self::default();
        if !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) {
            self.room = Some(id);
            self.refresh = Some(Instant::now());
        }
    }

    pub fn lookup(&self, code: &str) -> Option<&Definition> {
        self.sets.iter().rev().find_map(|set| set.get(code))
    }

    pub fn poll(&mut self) -> bool {
        let now = Instant::now();
        if let Some(id) = &self.room
            && self.refresh.is_some_and(|at| at <= now)
        {
            self.refresh = Some(now + REFRESH);
            let (tx, rx) = mpsc::channel();
            self.updates = Some(rx);
            for (index, provider, url) in endpoints(id) {
                let tx = tx.clone();
                thread::spawn(move || {
                    let agent = http_agent(18);
                    match get_set(&agent, index, provider, &url) {
                        Ok(set) => {
                            let _ = tx.send((index, set));
                        }
                        Err(e) => eprintln!("Emote catalog {provider:?}: {e}"),
                    }
                });
            }
        }
        let mut changed = false;
        if let Some(rx) = &self.updates {
            for (index, set) in rx.try_iter() {
                self.sets[index] = set;
                changed = true;
            }
        }
        changed
    }
}

fn endpoints(id: &str) -> [(usize, Provider, String); 4] {
    [
        (
            2,
            Provider::BetterTtv,
            format!("https://api.betterttv.net/3/cached/users/twitch/{id}"),
        ),
        (
            3,
            Provider::SevenTv,
            format!("https://api.7tv.app/v3/users/twitch/{id}"),
        ),
        (
            0,
            Provider::BetterTtv,
            "https://api.betterttv.net/3/cached/emotes/global".into(),
        ),
        (
            1,
            Provider::SevenTv,
            "https://api.7tv.app/v3/emote-sets/global".into(),
        ),
    ]
}

fn fetch(agent: &ureq::Agent, url: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let response = match agent.get(url).header("User-Agent", USER_AGENT).call() {
        Ok(response) if response.status().is_success() => response,
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Ok(response) => return Err(io::Error::other(format!("HTTP {}", response.status()))),
        Err(e) => return Err(io::Error::other(e)),
    };
    let mut data = Vec::new();
    response
        .into_body()
        .into_reader()
        .take((limit + 1) as u64)
        .read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(io::Error::other("emote response too large"));
    }
    Ok(Some(data))
}

fn get_set(agent: &ureq::Agent, index: usize, provider: Provider, url: &str) -> io::Result<Set> {
    let data = match fetch(agent, url, MAX_CATALOG_BYTES) {
        Err(_) if provider == Provider::SevenTv => {
            // Retry a transient API failure on 7TV's alternate hostname.
            let alternate = url.replacen("https://api.7tv.app/", "https://7tv.io/", 1);
            fetch(agent, &alternate, MAX_CATALOG_BYTES)?
        }
        result => result?,
    };
    let Some(data) = data else {
        return Ok(Set::new());
    };
    parse_set(index, provider, &data)
}

#[derive(Deserialize)]
struct BttvEmote {
    id: String,
    code: String,
    #[serde(default)]
    modifier: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BttvChannel {
    #[serde(default)]
    shared_emotes: Vec<BttvEmote>,
    #[serde(default)]
    channel_emotes: Vec<BttvEmote>,
}

#[derive(Deserialize)]
struct SevenEmote {
    id: String,
    name: String,
    #[serde(default)]
    flags: u64,
}

#[derive(Deserialize, Default)]
struct SevenSet {
    #[serde(default)]
    emotes: Vec<SevenEmote>,
}

#[derive(Deserialize)]
struct SevenChannel {
    emote_set: Option<SevenSet>,
}

// Parse only fields needed for rendering; avoid materializing the large nested
// user profiles, file lists, and other metadata returned by 7TV's API.
fn parse_set(index: usize, provider: Provider, data: &[u8]) -> io::Result<Set> {
    let mut set = Set::new();
    let mut add = |id: String, code: String, zero_width| {
        if valid_emote_id(&id)
            && !code.is_empty()
            && code.len() <= 128
            && !code.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            set.insert(
                code,
                Definition {
                    key: Key { provider, id },
                    zero_width,
                },
            );
        }
    };
    match provider {
        Provider::BetterTtv => {
            let mut emotes: Vec<BttvEmote> = if index == 0 {
                serde_json::from_slice(data)?
            } else {
                let mut channel: BttvChannel = serde_json::from_slice(data)?;
                channel.shared_emotes.append(&mut channel.channel_emotes);
                channel.shared_emotes
            };
            for item in emotes.drain(..).take(5000) {
                // BTTV modifier tokens are transformations, not independent images.
                if !item.modifier {
                    add(item.id, item.code, false);
                }
            }
        }
        Provider::SevenTv => {
            let set: SevenSet = if index == 1 {
                serde_json::from_slice(data)?
            } else {
                let channel: SevenChannel = serde_json::from_slice(data)?;
                channel.emote_set.unwrap_or_default()
            };
            for item in set.emotes.into_iter().take(5000) {
                add(item.id, item.name, item.flags & 1 != 0);
            }
        }
        _ => {}
    }
    Ok(set)
}

struct Frame {
    image: RgbaImage,
    end_ms: u64,
}

pub struct Emote {
    frames: Vec<Frame>,
}

impl Emote {
    pub fn size(&self) -> (usize, usize) {
        let (w, h) = self.frames[0].image.dimensions();
        (w as usize, h as usize)
    }
    pub fn animated(&self) -> bool {
        self.frames.len() > 1
    }
    pub fn at(&self, clock: Option<u64>) -> &RgbaImage {
        if !self.animated() || clock.is_none() {
            return &self.frames[0].image;
        }
        let t = clock.unwrap() % self.frames.last().unwrap().end_ms;
        &self.frames[self.frames.partition_point(|frame| frame.end_ms <= t)].image
    }
    fn bytes(&self) -> usize {
        self.frames.iter().map(|f| f.image.as_raw().len()).sum()
    }
}

fn decode(data: &[u8]) -> io::Result<Emote> {
    let err = io::Error::other;
    let reader = Cursor::new(data);
    let mut limits = Limits::default();
    limits.max_alloc = Some(8 * 1024 * 1024);
    limits.max_image_width = Some(256);
    limits.max_image_height = Some(256);
    match image::guess_format(data).map_err(err)? {
        ImageFormat::Png => {
            let decoder = PngDecoder::with_limits(reader, limits).map_err(err)?;
            if decoder.is_apng().map_err(err)? {
                animated(decoder.apng().map_err(err)?.into_frames())
            } else {
                still(decoder)
            }
        }
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(reader).map_err(err)?;
            decoder.set_limits(limits).map_err(err)?;
            animated(decoder.into_frames())
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(reader).map_err(err)?;
            let (w, h) = decoder.dimensions();
            limits.check_dimensions(w, h).map_err(err)?;
            if decoder.has_animation() {
                // Web emotes are composited on a transparent canvas.
                decoder
                    .set_background_color(image::Rgba([0; 4]))
                    .map_err(err)?;
                animated(decoder.into_frames())
            } else {
                still(decoder)
            }
        }
        _ => Err(io::Error::other("unsupported emote image format")),
    }
}

fn still(decoder: impl ImageDecoder) -> io::Result<Emote> {
    let image = DynamicImage::from_decoder(decoder)
        .map_err(io::Error::other)?
        .into_rgba8();
    Ok(Emote {
        frames: vec![Frame {
            image: scale(image),
            end_ms: 100,
        }],
    })
}

fn animated(iter: image::Frames<'_>) -> io::Result<Emote> {
    let mut frames = Vec::new();
    let mut end_ms = 0;
    for frame in iter.take(MAX_ANIM_FRAMES) {
        let frame = match frame {
            Ok(frame) => frame,
            Err(e) if frames.is_empty() => return Err(io::Error::other(e)),
            Err(_) => break,
        };
        let (n, d) = frame.delay().numer_denom_ms();
        end_ms += u64::from(n).div_ceil(u64::from(d).max(1)).clamp(20, 10_000);
        frames.push(Frame {
            image: scale(frame.into_buffer()),
            end_ms,
        });
    }
    if frames.is_empty() {
        return Err(io::Error::other("image has no frames"));
    }
    Ok(Emote { frames })
}

fn scale(image: RgbaImage) -> RgbaImage {
    // Resize with premultiplied alpha so transparent padding doesn't leak
    // its RGB into the filtered edges, then restore straight alpha for UI.
    let mut image = image;
    for pixel in image.pixels_mut() {
        let alpha = u32::from(pixel.0[3]);
        for c in &mut pixel.0[..3] {
            *c = ((u32::from(*c) * alpha + 127) / 255) as u8;
        }
    }
    let w = image.width();
    let h = image.height();
    let mut resized = if w * ICON_HEIGHT <= 72 * h {
        let new_w = ((w * ICON_HEIGHT + h / 2) / h).max(1);
        image::imageops::resize(
            &image,
            new_w,
            ICON_HEIGHT,
            image::imageops::FilterType::Triangle,
        )
    } else {
        let new_h = ((h * 72 + w / 2) / w).max(1);
        image::imageops::resize(&image, 72, new_h, image::imageops::FilterType::Triangle)
    };
    for pixel in resized.pixels_mut() {
        let alpha = u32::from(pixel.0[3]);
        for c in &mut pixel.0[..3] {
            *c = (u32::from(*c) * 255 + alpha / 2)
                .checked_div(alpha)
                .unwrap_or(0)
                .min(255) as u8;
        }
    }
    resized
}

fn load_asset(
    key: &Key,
    cache: Option<&Mutex<disk::Cache>>,
    fetch_image: impl FnOnce() -> Option<Vec<u8>>,
) -> Option<Emote> {
    if let Some(cache) = cache {
        let cached = cache.lock().unwrap().read(key);
        if let Some(bytes) = cached {
            if let Ok(emote) = decode(&bytes) {
                return Some(emote);
            }
            cache.lock().unwrap().discard(key);
        }
    }
    let bytes = fetch_image()?;
    let emote = decode(&bytes).ok()?;
    if let Some(cache) = cache {
        let _ = cache.lock().unwrap().store(key, &bytes);
    }
    Some(emote)
}

enum Job {
    Load(Key),
    Touch(Key),
}

pub struct Assets {
    states: HashMap<Key, State>,
    requests: mpsc::SyncSender<Job>,
    results: mpsc::Receiver<(Key, Option<Emote>)>,
    cache_bytes: usize,
    disk_enabled: bool,
}

enum State {
    Pending,
    Failed(Instant),
    Ready {
        emote: Emote,
        used: Instant,
        last_touch: Instant,
    },
}

impl Assets {
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        let (requests, jobs) = mpsc::sync_channel::<Job>(24);
        let (done, results) = mpsc::sync_channel(4);
        let jobs = Arc::new(Mutex::new(jobs));
        let disk = Arc::new(OnceLock::new());
        for _ in 0..2 {
            let jobs = Arc::clone(&jobs);
            let done = done.clone();
            let disk = Arc::clone(&disk);
            let cache_dir = cache_dir.clone();
            thread::spawn(move || {
                let disk = disk
                    .get_or_init(|| {
                        cache_dir.and_then(|dir| match disk::Cache::open(&dir) {
                            Ok(cache) => Some(Mutex::new(cache)),
                            Err(e) => {
                                eprintln!("Disk emote cache unavailable; using memory only: {e}");
                                None
                            }
                        })
                    })
                    .as_ref();
                let agent = http_agent(8);
                loop {
                    let job = jobs.lock().unwrap().recv();
                    match job {
                        Ok(Job::Load(key)) => {
                            let emote = load_asset(&key, disk, || {
                                key.url().and_then(|url| {
                                    fetch(&agent, &url, MAX_IMAGE_BYTES).ok().flatten()
                                })
                            });
                            if done.send((key, emote)).is_err() {
                                break;
                            }
                        }
                        Ok(Job::Touch(key)) => {
                            if let Some(disk) = disk {
                                disk.lock().unwrap().touch(&key);
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        }
        Self {
            states: HashMap::new(),
            requests,
            results,
            cache_bytes: 0,
            disk_enabled: cache_dir.is_some(),
        }
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((key, result)) = self.results.try_recv() {
            let now = Instant::now();
            let state = match result {
                Some(emote) => {
                    self.cache_bytes += emote.bytes();
                    State::Ready {
                        emote,
                        used: now,
                        last_touch: now,
                    }
                }
                None => State::Failed(now),
            };
            self.states.insert(key, state);
            self.trim();
            changed = true;
        }
        changed
    }

    fn trim(&mut self) {
        while self.cache_bytes > MAX_RAM_BYTES || self.states.len() > MAX_RAM_ENTRIES {
            let key = self
                .states
                .iter()
                .filter_map(|(key, state)| match state {
                    State::Pending => None,
                    State::Failed(at) | State::Ready { used: at, .. } => Some((key, *at)),
                })
                .min_by_key(|(_, time)| *time)
                .map(|(key, _)| key.clone());
            let Some(key) = key else {
                break;
            };
            if let Some(State::Ready { emote, .. }) = self.states.remove(&key) {
                self.cache_bytes -= emote.bytes();
            }
        }
    }

    pub fn peek(&self, key: &Key) -> Option<&Emote> {
        match self.states.get(key) {
            Some(State::Ready { emote, .. }) => Some(emote),
            _ => None,
        }
    }

    pub fn touch(&mut self, key: &Key) {
        let now = Instant::now();
        match self.states.get_mut(key) {
            Some(State::Ready {
                used, last_touch, ..
            }) => {
                *used = now;
                if self.disk_enabled
                    && key.provider != Provider::Demo
                    && now.duration_since(*last_touch) >= TOUCH_INTERVAL
                    && self.requests.try_send(Job::Touch(key.clone())).is_ok()
                {
                    *last_touch = now;
                }
                return;
            }
            Some(State::Pending) => return,
            Some(State::Failed(at)) if now.duration_since(*at) < Duration::from_secs(180) => return,
            _ => {}
        }
        if key.provider != Provider::Demo && self.requests.try_send(Job::Load(key.clone())).is_ok()
        {
            self.states.insert(key.clone(), State::Pending);
        }
    }

    pub fn demo(&mut self, catalog: &mut Catalog) {
        for (code, animated) in [("DemoStatic", false), ("DemoAnimated", true)] {
            let key = Key {
                provider: Provider::Demo,
                id: code.into(),
            };
            let frames = (0..if animated { 4 } else { 1 })
                .map(|i| {
                    let image = RgbaImage::from_fn(20, 20, |x, y| {
                        let color = if (x as i32 - 10).pow(2) + (y as i32 - 10).pow(2) > 94 {
                            [0; 4]
                        } else if (x == 6 || x == 13) && (6..10).contains(&y)
                            || y == 13 && (6..14).contains(&x)
                        {
                            [24, 19, 35, 255]
                        } else {
                            [235, 187 - i as u8 * 26, 101 + i as u8 * 44, 255]
                        };
                        image::Rgba(color)
                    });
                    Frame {
                        image,
                        end_ms: (i + 1) * 160,
                    }
                })
                .collect();
            let emote = Emote { frames };
            self.cache_bytes += emote.bytes();
            self.states.insert(
                key.clone(),
                State::Ready {
                    emote,
                    used: Instant::now(),
                    last_touch: Instant::now(),
                },
            );
            catalog.sets[3].insert(
                code.into(),
                Definition {
                    key,
                    zero_width: false,
                },
            );
        }
    }
}

pub fn probe(room: &str) -> io::Result<()> {
    if room.is_empty() || room.len() > 20 || !room.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::other(
            "--probe-emotes expects a numeric Twitch room ID",
        ));
    }
    let agent = http_agent(18);
    let mut passed = true;
    for (index, provider, url) in endpoints(room) {
        match get_set(&agent, index, provider, &url) {
            Ok(set) => println!(
                "{provider:?} {}: {} images",
                if index < 2 { "global" } else { "channel" },
                set.len()
            ),
            Err(e) => {
                eprintln!("{provider:?} catalog: {e}");
                passed = false;
            }
        }
    }
    for (provider, id) in [
        (Provider::Twitch, "25"),
        (Provider::BetterTtv, "54fa8f1401e468494b85b537"),
        (Provider::SevenTv, "01FNEXWQJG000FZADBM40VPG4E"),
    ] {
        let key = Key {
            provider,
            id: id.into(),
        };
        let Some(data) = fetch(&agent, &key.url().unwrap(), MAX_IMAGE_BYTES)? else {
            return Err(io::Error::other("probe image is missing"));
        };
        let emote = decode(&data)?;
        println!(
            "{provider:?} image: {:?}, {} frame(s)",
            emote.size(),
            emote.frames.len()
        );
    }
    if passed {
        Ok(())
    } else {
        Err(io::Error::other(
            "one or more emote catalogs could not be contacted",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Rgba, codecs::gif::GifEncoder};
    use serde_json::json;

    #[test]
    fn catalogs_preserve_aliases_channel_priority_and_active_zero_width() {
        let mut catalog = Catalog::default();
        let parse = |index, provider, value: serde_json::Value| {
            parse_set(index, provider, &serde_json::to_vec(&value).unwrap()).unwrap()
        };
        catalog.sets[0] = parse(
            0,
            Provider::BetterTtv,
            json!([
                {"id":"global", "code":"Same"},
                {"id":"other", "code":"Global"},
                {"id":"mod", "code":"h!", "modifier":true}
            ]),
        );
        catalog.sets[2] = parse(
            2,
            Provider::BetterTtv,
            json!({
                "channelEmotes":[{"id":"channel", "code":"Same"}],
                "sharedEmotes":[{"id":"shared", "code":"Shared"}]
            }),
        );
        catalog.sets[3] = parse(
            3,
            Provider::SevenTv,
            json!({"emote_set":{"emotes":[
                {"id":"alias", "name":"Same", "flags": 0, "data":{"name":"Original", "flags": 256}},
                {"id":"stacking", "name":"Hat", "flags":1},
                {"id":"../bad", "name":"Invalid"}
            ]}}),
        );
        assert_eq!(catalog.lookup("Same").unwrap().key.id, "alias");
        assert!(!catalog.lookup("Same").unwrap().zero_width);
        assert!(catalog.lookup("Hat").unwrap().zero_width);
        assert_eq!(catalog.lookup("Shared").unwrap().key.id, "shared");
        assert!(catalog.lookup("Original").is_none());
        assert!(catalog.lookup("Invalid").is_none());
        assert!(catalog.lookup("h!").is_none());
        assert!(catalog.lookup("same").is_none());
    }

    #[test]
    fn gif_delay_size_frame_sampling_and_bounds() {
        let mut bytes = Vec::new();
        let mut gif = GifEncoder::new(&mut bytes);
        for color in [[240, 20, 5, 255], [40, 200, 0, 255]] {
            gif.encode_frame(image::Frame::from_parts(
                RgbaImage::from_pixel(32, 16, Rgba(color)),
                0,
                0,
                Delay::from_numer_denom_ms(120, 1),
            ))
            .unwrap();
        }
        drop(gif);
        let emote = decode(&bytes).unwrap();
        assert_eq!(emote.size(), (40, 20));
        assert_eq!(emote.frames.len(), 2);
        assert_eq!(
            emote.at(None).get_pixel(0, 0),
            emote.at(Some(239 + 1)).get_pixel(0, 0)
        );
        assert_ne!(
            emote.at(Some(0)).get_pixel(0, 0),
            emote.at(Some(120)).get_pixel(0, 0)
        );
        assert!(decode(b"not an emote").is_err());
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(RgbaImage::new(257, 8))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        assert!(decode(png.get_ref()).is_err());
    }

    #[test]
    fn cached_emote_survives_restart_and_corrupt_image_is_replaced() {
        let root = tempfile::tempdir().unwrap();
        let key = Key {
            provider: Provider::Twitch,
            id: "25".into(),
        };
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(28, 28, Rgba([80, 90, 100, 255])))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        {
            let disk = Mutex::new(disk::Cache::open(root.path()).unwrap());
            assert!(load_asset(&key, Some(&disk), || Some(png.clone())).is_some());
        }
        let disk = Mutex::new(disk::Cache::open(root.path()).unwrap());
        let loaded = load_asset(&key, Some(&disk), || {
            panic!("warm disk cache triggered a download")
        })
        .unwrap();
        assert_eq!(loaded.at(None).get_pixel(0, 0).0, [80, 90, 100, 255]);
        disk.lock().unwrap().store(&key, b"invalid image").unwrap();
        assert!(load_asset(&key, Some(&disk), || Some(png)).is_some());
        assert!(load_asset(&key, Some(&disk), || panic!("replacement wasn't cached")).is_some());
    }
}
