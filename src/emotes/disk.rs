use super::{Key, MAX_IMAGE_BYTES, Provider};
use crate::chat::valid_emote_id;
use std::{
    collections::HashMap,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

pub(super) struct Cache {
    root: PathBuf,
    entries: HashMap<String, Entry>,
    bytes: u64,
    max_bytes: u64,
    max_entries: usize,
    // Serialize pruning and timestamp changes across processes sharing this
    // cache, even if they use different settings directories.
    _lock: File,
}

struct Entry {
    bytes: u64,
    used: SystemTime,
}

fn cache_name(key: &Key) -> Option<String> {
    let provider = match key.provider {
        Provider::Twitch => "twitch",
        Provider::BetterTtv => "bttv",
        Provider::SevenTv => "7tv",
        Provider::Demo => return None,
    };
    valid_emote_id(&key.id).then(|| format!("{provider}-{}", key.id))
}

fn known_name(name: &str) -> bool {
    name.split_once('-').is_some_and(|(provider, id)| {
        matches!(provider, "twitch" | "bttv" | "7tv") && valid_emote_id(id)
    })
}

impl Cache {
    pub(super) fn open(root: &Path) -> io::Result<Self> {
        Self::with_limits(root, MAX_BYTES, MAX_ENTRIES)
    }

    fn with_limits(root: &Path, max_bytes: u64, max_entries: usize) -> io::Result<Self> {
        DirBuilder::new().recursive(true).mode(0o700).create(root)?;
        if !fs::symlink_metadata(root)?.is_dir() {
            return Err(io::Error::other("emote cache is not a directory"));
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join(".lock"))?;
        if !lock.metadata()?.is_file() {
            return Err(io::Error::other("invalid emote cache lock"));
        }
        lock.try_lock().map_err(io::Error::other)?;
        let mut cache = Self {
            root: root.to_owned(),
            entries: HashMap::new(),
            bytes: 0,
            max_bytes,
            max_entries,
            _lock: lock,
        };
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !entry.file_type()?.is_file() {
                continue;
            }
            if name.starts_with(".emote-part-") {
                // An earlier process may have been killed during a write.
                let _ = fs::remove_file(entry.path());
                continue;
            }
            if !known_name(name) {
                continue;
            }
            let meta = entry.metadata()?;
            let bytes = meta.len();
            if bytes == 0 || bytes > MAX_IMAGE_BYTES as u64 {
                fs::remove_file(entry.path())?;
                continue;
            }
            cache.bytes += bytes;
            cache.entries.insert(
                name.to_owned(),
                Entry {
                    bytes,
                    used: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                },
            );
        }
        cache.make_space(0, 0)?;
        Ok(cache)
    }

    fn open_entry(&self, name: &str) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.root.join(name))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_IMAGE_BYTES as u64 {
            return Err(io::Error::other("invalid cached emote file"));
        }
        Ok(file)
    }

    pub(super) fn read(&mut self, key: &Key) -> Option<Vec<u8>> {
        let name = cache_name(key)?;
        self.entries.get(&name)?;
        let result = (|| {
            let mut file = self.open_entry(&name)?;
            let mut bytes = Vec::new();
            (&mut file)
                .take(MAX_IMAGE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
                return Err(io::Error::other("invalid cached emote size"));
            }
            self.mark_used(&name, &file);
            Ok(bytes)
        })();
        match result {
            Ok(bytes) => Some(bytes),
            Err(_) => {
                let _ = self.remove(&name);
                None
            }
        }
    }

    pub(super) fn touch(&mut self, key: &Key) {
        if let Some(name) = cache_name(key)
            && self.entries.contains_key(&name)
            && let Ok(file) = self.open_entry(&name)
        {
            self.mark_used(&name, &file);
        }
    }

    fn mark_used(&mut self, name: &str, file: &File) {
        let now = SystemTime::now();
        if let Some(entry) = self.entries.get_mut(name) {
            entry.used = now;
            let _ = file.set_modified(now);
        }
    }

    pub(super) fn discard(&mut self, key: &Key) {
        if let Some(name) = cache_name(key) {
            let _ = self.remove(&name);
        }
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        if !self.entries.contains_key(name) {
            return Ok(());
        }
        match fs::remove_file(self.root.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        self.bytes -= self.entries.remove(name).unwrap().bytes;
        Ok(())
    }

    fn make_space(&mut self, bytes: u64, entries: usize) -> io::Result<()> {
        if self.bytes + bytes <= self.max_bytes && self.entries.len() + entries <= self.max_entries
        {
            return Ok(());
        }
        let mut oldest: Vec<_> = self
            .entries
            .iter()
            .map(|(name, entry)| (entry.used, name.clone()))
            .collect();
        oldest.sort_unstable();
        for (_, name) in oldest {
            self.remove(&name)?;
            if self.bytes + bytes <= self.max_bytes
                && self.entries.len() + entries <= self.max_entries
            {
                break;
            }
        }
        Ok(())
    }

    // Store original compressed image bytes only after successful decoding.
    // Rename a complete temporary file into place; no corrupt half-write can
    // be mistaken for a hit after an interrupted shutdown.
    pub(super) fn store(&mut self, key: &Key, data: &[u8]) -> io::Result<()> {
        let Some(name) = cache_name(key) else {
            return Ok(());
        };
        let bytes = data.len() as u64;
        if bytes == 0
            || bytes > MAX_IMAGE_BYTES as u64
            || bytes > self.max_bytes
            || self.max_entries == 0
        {
            return Ok(());
        }
        self.remove(&name)?;
        self.make_space(bytes, 1)?;
        let mut file = tempfile::Builder::new()
            .prefix(".emote-part-")
            .tempfile_in(&self.root)?;
        file.write_all(data)?;
        file.persist(self.root.join(&name))?;
        self.entries.insert(
            name,
            Entry {
                bytes,
                used: SystemTime::now(),
            },
        );
        self.bytes += bytes;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::symlink, time::Duration};

    fn emote(id: &str) -> Key {
        Key {
            provider: Provider::SevenTv,
            id: id.to_owned(),
        }
    }

    #[test]
    fn enforces_entry_and_byte_limits_across_sessions() {
        let root = tempfile::tempdir().unwrap();
        let (a, b, c, d) = (emote("a"), emote("b"), emote("c"), emote("d"));
        {
            let mut cache = Cache::with_limits(root.path(), 7, 2).unwrap();
            cache.store(&a, b"aa").unwrap();
            cache.store(&b, b"bb").unwrap();
            File::open(root.path().join(cache_name(&a).unwrap()))
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(20))
                .unwrap();
        }
        let mut cache = Cache::with_limits(root.path(), 7, 2).unwrap();
        cache.store(&c, b"cc").unwrap(); // entry cap removes a
        assert!(cache.read(&a).is_none());
        assert!(cache.read(&b).is_some());
        assert!(cache.read(&c).is_some());
        cache.store(&d, b"dddddd").unwrap(); // byte cap removes b and c
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.bytes, 6);
        assert_eq!(cache.read(&d).unwrap(), b"dddddd");
    }

    #[test]
    fn ignores_links_and_cleans_up_interrupted_temporary_writes() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("cache");
        fs::create_dir(&root).unwrap();
        let outside = base.path().join("outside");
        fs::write(&outside, b"not cache data").unwrap();
        symlink(&outside, root.join("7tv-fake")).unwrap();
        fs::write(root.join(".emote-part-interrupted"), b"temp").unwrap();
        let mut cache = Cache::open(&root).unwrap();
        assert!(!root.join(".emote-part-interrupted").exists());
        assert!(cache.read(&emote("fake")).is_none());
        assert!(Cache::open(&root).is_err());
        cache.store(&emote("fake"), b"cached").unwrap();
        assert_eq!(cache.read(&emote("fake")).unwrap(), b"cached");
        assert_eq!(fs::read(outside).unwrap(), b"not cache data");
    }
}
