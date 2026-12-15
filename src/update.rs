use crate::net::{USER_AGENT, http_agent};
use semver::Version;
use serde::Deserialize;
use std::{
    env,
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Cursor, Read},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Component, Path, PathBuf},
    sync::mpsc,
    thread,
};

const REPO: &str = "kasama-jay/steamframe-twitchchat";
const METADATA_LIMIT: usize = 2 * 1024 * 1024;
const PACKAGE_LIMIT: usize = 32 * 1024 * 1024;
const EXPANDED_LIMIT: u64 = 96 * 1024 * 1024;
const EXECUTABLE: &str = "steamframe-twitchchat";
const REQUIRED: &[&str] = &[
    EXECUTABLE,
    "launch.sh",
    "twitchchat.vrmanifest",
    "libopenvr_api.so",
];
const CDN: &str = "https://release-assets.githubusercontent.com/";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug)]
pub struct Release {
    version: Version,
    name: String,
    size: usize,
    digest: [u8; 32],
}

impl Release {
    fn url(&self) -> String {
        format!(
            "https://github.com/{REPO}/releases/download/v{}/{}",
            self.version, self.name
        )
    }
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    draft: bool,
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    size: usize,
    digest: Option<String>,
}

fn select(releases: Vec<ApiRelease>, current: &Version) -> Option<Release> {
    releases
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let version = Version::parse(r.tag_name.strip_prefix('v')?).ok()?;
            // Only interpolate canonical SemVer into URLs, never arbitrary API strings.
            if format!("v{version}") != r.tag_name || version.cmp_precedence(current).is_le() {
                return None;
            }
            let name = format!("steamframe-twitchchat-v{version}-linux-arm64.tar.gz");
            let asset = r
                .assets
                .into_iter()
                .find(|a| a.name == name && (1..=PACKAGE_LIMIT).contains(&a.size))?;
            let digest = parse_digest(asset.digest.as_deref()?)?;
            Some(Release {
                version,
                name,
                size: asset.size,
                digest,
            })
        })
        .max_by(|a, b| a.version.cmp_precedence(&b.version))
}

fn parse_digest(input: &str) -> Option<[u8; 32]> {
    let hex = input.strip_prefix("sha256:")?;
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut digest = [0; 32];
    for (i, b) in digest.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(digest)
}

fn limited_read(reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other("GitHub response was larger than expected"));
    }
    Ok(bytes)
}

fn check(current: &Version) -> io::Result<Option<Release>> {
    let url = format!("https://api.github.com/repos/{REPO}/releases?per_page=30");
    let response = http_agent(12)
        .get(&url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(io::Error::other)?;
    if !response.status().is_success() {
        return Err(io::Error::other("unexpected GitHub release response"));
    }
    let bytes = limited_read(response.into_body().into_reader(), METADATA_LIMIT)?;
    Ok(select(serde_json::from_slice(&bytes)?, current))
}

fn verified(release: &Release, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() != release.size
        || ring::digest::digest(&ring::digest::SHA256, bytes).as_ref() != release.digest
    {
        return Err(io::Error::other(
            "release archive size or SHA-256 did not match GitHub metadata",
        ));
    }
    Ok(())
}

fn download(release: &Release) -> io::Result<Vec<u8>> {
    // Follow only GitHub's expected release-assets CDN redirect, never a
    // host advertised by the release or an arbitrary redirect chain.
    let agent = http_agent(60);
    let response = agent
        .get(release.url())
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(io::Error::other)?;
    let response = if response.status().is_redirection() {
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .filter(|url| url.starts_with(CDN))
            .ok_or_else(|| io::Error::other("release download redirected outside GitHub"))?;
        // Avoid logging the signed CDN redirect URL on a failed HTTP request.
        agent
            .get(location)
            .header("User-Agent", USER_AGENT)
            .call()
            .map_err(|_| io::Error::other("GitHub's release CDN request failed"))?
    } else {
        response
    };
    if !response.status().is_success() {
        return Err(io::Error::other("unexpected GitHub asset response"));
    }
    limited_read(response.into_body().into_reader(), release.size)
}

fn extract(release: &Release, bytes: &[u8], stage: &Path) -> io::Result<()> {
    let prefix = release.name.strip_suffix(".tar.gz").unwrap();
    let inflater = flate2::read::GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(inflater.take(EXPANDED_LIMIT + 1));
    for (index, entry) in archive.entries()?.enumerate() {
        let mut entry = entry?;
        if index >= 512 {
            return Err(io::Error::other("release archive has too many entries"));
        }
        let path = entry.path()?.into_owned();
        let mut parts = path.components();
        if parts.next() != Some(Component::Normal(prefix.as_ref())) {
            return Err(io::Error::other("unexpected release archive prefix"));
        }
        let relative = parts.as_path();
        if relative.as_os_str().len() > 240
            || !relative
                .components()
                .all(|p| matches!(p, Component::Normal(_)))
        {
            return Err(io::Error::other("unsafe release archive path"));
        }
        let kind = entry.header().entry_type();
        let name = relative
            .to_str()
            .ok_or_else(|| io::Error::other("invalid archive path encoding"))?;
        let license = relative.starts_with("licenses");
        let dest = stage.join(relative);
        if kind.is_dir() && (name.is_empty() || license) {
            fs::create_dir_all(dest)?;
        } else if kind.is_file()
            && (REQUIRED.contains(&name)
                || matches!(name, "install.sh" | "README.md")
                || license && name != "licenses")
        {
            fs::create_dir_all(dest.parent().unwrap())?;
            let mode = if matches!(name, EXECUTABLE | "launch.sh" | "install.sh") {
                0o755
            } else {
                0o644
            };
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(dest)?;
            if io::copy(&mut entry, &mut out)? != entry.size() {
                return Err(io::Error::other("truncated release archive entry"));
            }
            out.sync_all()?;
        } else {
            return Err(io::Error::other(
                "unsupported release archive entry (links are not allowed)",
            ));
        }
    }
    for required in REQUIRED {
        if !stage.join(required).is_file() {
            return Err(io::Error::other(format!("release lacks {required}")));
        }
    }
    for name in [EXECUTABLE, "libopenvr_api.so"] {
        let mut header = [0; 20];
        File::open(stage.join(name))?.read_exact(&mut header)?;
        if &header[..6] != b"\x7fELF\x02\x01" || header[18..20] != [183, 0] {
            return Err(io::Error::other(format!(
                "{name} is not an ARM64 Linux ELF"
            )));
        }
    }
    File::open(stage)?.sync_all()
}

fn install_archive(install: &Path, release: &Release, bytes: &[u8]) -> io::Result<PathBuf> {
    verified(release, bytes)?;
    let parent = install
        .parent()
        .ok_or_else(|| io::Error::other("application directory has no parent"))?;
    let stage = tempfile::Builder::new()
        .prefix(".steamframe-twitchchat-previous-")
        .tempdir_in(parent)?;
    let next = stage.path().join("bundle");
    fs::create_dir(&next)?;
    extract(release, bytes, &next)?;
    File::open(stage.path())?.sync_all()?;
    let a = CString::new(install.as_os_str().as_bytes())?;
    let b = CString::new(next.as_os_str().as_bytes())?;
    // Atomically swap the whole bundle. The running process keeps its old
    // executable/lib mappings until it shuts down. No downloaded script runs.
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    let backup = stage.keep().join("bundle");
    for dir in [parent, backup.parent().unwrap()] {
        if let Err(e) = File::open(dir).and_then(|f| f.sync_all()) {
            eprintln!(
                "Update installed; could not sync directory {}: {e}",
                dir.display()
            );
        }
    }
    Ok(backup)
}

fn managed_install(bundle: &Path, config: &Path) -> Option<PathBuf> {
    if !cfg!(target_arch = "aarch64") {
        return None;
    }
    let expected = PathBuf::from(env::var_os("HOME")?).join(".local/opt/steamframe-twitchchat");
    if !fs::symlink_metadata(&expected).ok()?.file_type().is_dir() {
        return None;
    }
    let install = expected.canonicalize().ok()?;
    let settings = config.parent()?.canonicalize().ok()?;
    (bundle == install && !settings.starts_with(&install)).then_some(install)
}

pub enum Status {
    Idle,
    Disabled,
    Checking,
    Current,
    Available(Version),
    Installing(Version),
    Installed(Version),
    FailedCheck,
    FailedInstall(Version),
}

enum Event {
    Check(io::Result<Option<Release>>),
    Install(Version, io::Result<PathBuf>),
}

pub struct Manager {
    pub status: Status,
    install: Option<PathBuf>,
    release: Option<Release>,
    events: Option<mpsc::Receiver<Event>>,
}

impl Manager {
    pub fn new(bundle: &Path, config: &Path, demo: bool) -> Self {
        Self {
            status: if demo { Status::Disabled } else { Status::Idle },
            install: managed_install(bundle, config),
            release: None,
            events: None,
        }
    }

    pub fn can_check(&self) -> bool {
        !matches!(
            self.status,
            Status::Disabled | Status::Checking | Status::Installing(_) | Status::Installed(_)
        )
    }

    pub fn can_install(&self) -> bool {
        self.install.is_some()
            && self.release.is_some()
            && matches!(self.status, Status::Available(_) | Status::FailedInstall(_))
    }

    pub fn update_available(&self) -> bool {
        matches!(
            self.status,
            Status::Available(_) | Status::FailedInstall(_) | Status::Installed(_)
        )
    }

    pub fn restart_path(&self) -> Option<PathBuf> {
        if matches!(self.status, Status::Installed(_)) {
            self.install.as_ref().map(|base| base.join(EXECUTABLE))
        } else {
            None
        }
    }

    pub fn check(&mut self) {
        if !self.can_check() {
            return;
        }
        self.status = Status::Checking;
        self.release = None;
        let (tx, rx) = mpsc::channel();
        self.events = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(Event::Check(check(&Version::parse(CURRENT).unwrap())));
        });
    }

    pub fn install(&mut self) {
        if !self.can_install() {
            return;
        }
        let release = self.release.clone().unwrap();
        let install = self.install.clone().unwrap();
        self.status = Status::Installing(release.version.clone());
        let (tx, rx) = mpsc::channel();
        self.events = Some(rx);
        thread::spawn(move || {
            let result =
                download(&release).and_then(|bytes| install_archive(&install, &release, &bytes));
            let _ = tx.send(Event::Install(release.version, result));
        });
    }

    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.events else {
            return false;
        };
        let event = match rx.try_recv() {
            Ok(event) => event,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.events = None;
                self.status = match &self.status {
                    Status::Installing(version) => Status::FailedInstall(version.clone()),
                    _ => Status::FailedCheck,
                };
                return true;
            }
        };
        self.events = None;
        self.status = match event {
            Event::Check(Ok(Some(release))) => {
                let version = release.version.clone();
                self.release = Some(release);
                Status::Available(version)
            }
            Event::Check(Ok(None)) => Status::Current,
            Event::Check(Err(e)) => {
                eprintln!("GitHub update check: {e}");
                Status::FailedCheck
            }
            Event::Install(version, Ok(backup)) => {
                eprintln!(
                    "Installed v{version}; previous bundle at {}",
                    backup.display()
                );
                Status::Installed(version)
            }
            Event::Install(version, Err(e)) => {
                eprintln!("GitHub update install: {e}");
                Status::FailedInstall(version)
            }
        };
        true
    }
}

pub fn check_cli() -> io::Result<()> {
    if let Some(update) = check(&Version::parse(CURRENT).unwrap())? {
        println!("Update available: v{} (current v{CURRENT})", update.version);
    } else {
        println!("No newer verified ARM64 release found (current v{CURRENT})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    const DIGEST: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn meta(tag: &str, draft: bool, digest: Option<&str>, size: usize) -> serde_json::Value {
        json!({"tag_name":tag,"draft":draft,"prerelease":true,"assets":[{
            "name":format!("steamframe-twitchchat-{tag}-linux-arm64.tar.gz"),"digest":digest,"size":size
        }]})
    }

    #[test]
    fn selects_newest_compatible_release_not_drafts_or_older_builds() {
        let metadata = json!([
            meta("v0.9.0", false, None, 100),
            meta("v0.4.2", false, Some(DIGEST), 300),
            meta("v1.0.0", true, Some(DIGEST), 100),
            meta("v0.10.1", false, Some(DIGEST), 700),
            meta("v0.10.1-rc.1", false, Some(DIGEST), 100),
            meta("v2.0.0", false, Some(DIGEST), PACKAGE_LIMIT + 1),
            meta("v0.3.0", false, Some(DIGEST), 100)
        ]);
        let current = Version::parse("0.4.0").unwrap();
        let release = select(serde_json::from_value(metadata.clone()).unwrap(), &current).unwrap();
        assert_eq!(release.version, Version::new(0, 10, 1));
        assert_eq!(release.size, 700);
        assert_eq!(
            release.url(),
            "https://github.com/kasama-jay/steamframe-twitchchat/releases/download/v0.10.1/steamframe-twitchchat-v0.10.1-linux-arm64.tar.gz"
        );
        assert!(select(serde_json::from_value(metadata).unwrap(), &release.version).is_none());
        assert!(parse_digest("sha256:🦀").is_none());
    }

    fn fixture(extra: Option<(&str, tar::EntryType)>) -> (Release, Vec<u8>) {
        let prefix = "steamframe-twitchchat-v0.4.1-linux-arm64";
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gzip);
        let mut elf = [0u8; 20];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[18] = 183;
        for name in REQUIRED {
            let body: &[u8] = if matches!(*name, EXECUTABLE | "libopenvr_api.so") {
                &elf
            } else {
                b"fixture\n"
            };
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o7777);
            tar.append_data(&mut header, format!("{prefix}/{name}"), body)
                .unwrap();
        }
        if let Some((name, kind)) = extra {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(kind);
            header.set_size(0);
            let path = format!("{prefix}/{name}");
            // Deliberately bypass the tar writer's path sanitizer for the fixture.
            header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
            header.set_cksum();
            tar.append(&header, &[][..]).unwrap();
        }
        let bytes = tar.into_inner().unwrap().finish().unwrap();
        let release = Release {
            version: Version::new(0, 4, 1),
            name: format!("{prefix}.tar.gz"),
            size: bytes.len(),
            digest: ring::digest::digest(&ring::digest::SHA256, &bytes)
                .as_ref()
                .try_into()
                .unwrap(),
        };
        (release, bytes)
    }

    #[test]
    fn refuses_tampering_traversal_links_and_duplicate_files_without_touching_install() {
        let base = tempfile::tempdir().unwrap();
        let installed = base.path().join(EXECUTABLE);
        fs::create_dir(&installed).unwrap();
        fs::write(installed.join(EXECUTABLE), b"old").unwrap();
        let (release, mut bytes) = fixture(None);
        bytes[0] ^= 1;
        assert!(install_archive(&installed, &release, &bytes).is_err());
        for (name, kind) in [
            ("licenses/../../../outside", tar::EntryType::Regular),
            ("licenses/link", tar::EntryType::Symlink),
            (EXECUTABLE, tar::EntryType::Regular),
        ] {
            let (release, bytes) = fixture(Some((name, kind)));
            assert!(
                install_archive(&installed, &release, &bytes).is_err(),
                "accepted {name}"
            );
            assert_eq!(fs::read(installed.join(EXECUTABLE)).unwrap(), b"old");
            assert_eq!(fs::read_dir(base.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn installs_by_atomic_swap_and_keeps_old_binary_and_external_settings() {
        let base = tempfile::tempdir().unwrap();
        let installed = base.path().join(EXECUTABLE);
        fs::create_dir(&installed).unwrap();
        let binary = installed.join(EXECUTABLE);
        let config = base.path().join("settings.conf");
        fs::write(&config, "channel=test\n").unwrap();
        fs::write(&binary, b"old").unwrap();
        let mut running_file = File::open(&binary).unwrap();
        let (release, bytes) = fixture(None);
        let backup = install_archive(&installed, &release, &bytes).unwrap();
        let mut mapped = Vec::new();
        running_file.read_to_end(&mut mapped).unwrap();
        assert_eq!(mapped, b"old");
        assert_eq!(fs::read(backup.join(EXECUTABLE)).unwrap(), b"old");
        assert_eq!(
            fs::metadata(binary).unwrap().permissions().mode() & 0o7777,
            0o755
        );
        assert_eq!(fs::read_to_string(config).unwrap(), "channel=test\n");
    }

    #[test]
    #[ignore = "downloads a real release from public GitHub"]
    fn public_github_release_upgrades_a_disposable_bundle() {
        let base = tempfile::tempdir().unwrap();
        let install = base.path().join(EXECUTABLE);
        fs::create_dir(&install).unwrap();
        fs::write(install.join(EXECUTABLE), b"old release").unwrap();
        let newer = check(&Version::new(0, 2, 0)).unwrap().unwrap();
        let bytes = download(&newer).unwrap();
        let backup = install_archive(&install, &newer, &bytes).unwrap();
        assert_eq!(fs::read(backup.join(EXECUTABLE)).unwrap(), b"old release");
        assert!(install.join("libopenvr_api.so").is_file());
        println!("Verified download and atomic install of v{}", newer.version);
    }
}
