//! Release tags include the beta suffix. Installer filenames use the numeric version.
//! The updater only saves a file. No subprocess, execution or elevation.
use crate::version;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
const API: &str = "https://api.github.com/repos/skarpsill/Shoal/releases";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub auto: bool,
    pub beta: bool,
    notified: Option<String>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            auto: false,
            beta: version::CHANNEL == "Beta",
            notified: None,
        }
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    digest: Option<String>,
    state: String,
}
impl Asset {
    fn hash(&self) -> Option<&str> {
        self.digest
            .as_deref()?
            .strip_prefix("sha256:")
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    }
    fn valid(&self) -> bool {
        self.state == "uploaded" && (1..=MAX_PACKAGE).contains(&self.size) && self.hash().is_some()
    }
}

fn numeric(v: &str) -> Option<Version> {
    Version::parse(v)
        .ok()
        .filter(|v| v.pre.is_empty() && v.build.is_empty())
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Tag {
    version: Version,
    beta: bool,
}
impl Tag {
    fn parse(raw: &str, prerelease: bool) -> Option<Self> {
        let value = raw.strip_prefix('v')?;
        let beta = value.ends_with('b');
        let version = numeric(value.strip_suffix('b').unwrap_or(value))?;
        if beta && (version.major != 0 || !prerelease) || version.major > 0 && prerelease {
            return None;
        }
        Some(Self { version, beta })
    }
    fn legacy(&self) -> bool {
        self.version.major == 0 && !self.beta
    }
    fn newer(&self, current: &Version) -> bool {
        !self.legacy() && self.version > *current
    }
}
impl std::fmt::Display for Tag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.version, if self.beta { "b" } else { "" })
    }
}

fn package_names(v: &Version) -> Vec<String> {
    if cfg!(target_os = "macos") {
        return vec![
            format!("Shoal-{v}-universal-adhoc.dmg"),
            format!("Shoal-{v}-universal-release.dmg"),
        ];
    }
    if !cfg!(target_arch = "x86_64") {
        return vec![];
    }
    if cfg!(windows) {
        let driver = if cfg!(feature = "asio") {
            "asio"
        } else {
            "wasapi"
        };
        return vec![
            format!("Shoal-{v}-windows-x64-{driver}-unsigned.exe"),
            format!("Shoal-{v}-windows-x64-{driver}-signed.exe"),
        ];
    }
    if !cfg!(target_os = "linux") {
        return vec![];
    }
    vec![
        format!("Shoal-{v}-x86_64.AppImage"),
        format!("shoal-{v}-1-x86_64.pkg.tar.zst"),
        format!("shoal_{v}_amd64.deb"),
        format!("shoal-{v}-1.x86_64.rpm"),
        format!("Shoal-{v}-x86_64.flatpak"),
    ]
}

fn preferred() -> &'static str {
    if std::env::var_os("FLATPAK_ID").is_some() {
        ".flatpak"
    } else if std::env::var_os("APPIMAGE").is_some() {
        ".AppImage"
    } else if Path::new("/etc/arch-release").exists() {
        ".pkg.tar.zst"
    } else if Path::new("/etc/debian_version").exists() {
        ".deb"
    } else if Path::new("/etc/redhat-release").exists() {
        ".rpm"
    } else {
        ".AppImage"
    }
}

#[derive(Debug)]
pub struct Offer {
    tag: Tag,
    pub label: String,
    pub assets: Vec<Asset>,
}

#[derive(Default)]
struct Catalog {
    best: Option<Offer>,
    legacy: Option<Offer>,
}
impl Catalog {
    fn add(&mut self, release: Release, beta: bool) {
        if release.draft || (!beta && release.prerelease) {
            return;
        }
        let Some(tag) = Tag::parse(&release.tag_name, release.prerelease) else {
            return;
        };
        let allowed = package_names(&tag.version);
        let mut assets: Vec<_> = release
            .assets
            .into_iter()
            .filter(|a| a.valid() && allowed.contains(&a.name))
            .collect();
        if assets.is_empty() {
            return;
        }
        let suffix = preferred();
        assets.sort_by_key(|a| !a.name.ends_with(suffix));
        let label = tag.to_string();
        let offer = Offer { tag, label, assets };
        if !offer.tag.legacy() {
            if self.best.as_ref().is_none_or(|b| offer.tag > b.tag) {
                self.best = Some(offer);
            }
        } else if self.legacy.as_ref().is_none_or(|b| offer.tag > b.tag) {
            self.legacy = Some(offer);
        }
    }
}

type Result<T> = std::result::Result<T, &'static str>;
fn agent(seconds: u64, redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(seconds)))
        .https_only(true)
        .max_redirects(redirects)
        .build()
        .new_agent()
}

fn fetch(beta: bool) -> Result<Option<Offer>> {
    let client = agent(15, 0);
    let mut catalog = Catalog::default();
    let started = Instant::now();
    for page in 1..=10 {
        if started.elapsed() > Duration::from_secs(30) {
            break;
        }
        let mut response = client
            .get(format!("{API}?per_page=100&page={page}"))
            .header("User-Agent", "Shoal-update-check")
            .header("Accept", "application/vnd.github+json")
            .call()
            .map_err(|_| "updates.failed")?;
        let next = response
            .headers()
            .get("link")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.contains("rel=\"next\""));
        let bytes = response
            .body_mut()
            .with_config()
            .limit(4 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| "updates.failed")?;
        let releases: Vec<Release> =
            serde_json::from_slice(&bytes).map_err(|_| "updates.failed")?;
        for r in releases {
            catalog.add(r, beta);
        }
        if !next {
            return Ok(catalog.best.or(catalog.legacy));
        }
    }
    Err("updates.failed")
}

fn save_verified(
    mut reader: impl Read,
    dir: &Path,
    asset: &Asset,
    progress: &AtomicU64,
) -> Result<PathBuf> {
    let expected = asset.hash().ok_or("updates.integrity")?;
    let path = dir.join(&asset.name);
    if path.exists() {
        return Err("updates.exists");
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|_| "updates.write")?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0;
    loop {
        let n = reader.read(&mut buf).map_err(|_| "updates.failed")?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > asset.size {
            return Err("updates.integrity");
        }
        hash.update(&buf[..n]);
        temp.write_all(&buf[..n]).map_err(|_| "updates.write")?;
        progress.store(total, Ordering::Relaxed);
    }
    if total != asset.size || !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected) {
        return Err("updates.integrity");
    }
    temp.as_file().sync_all().map_err(|_| "updates.write")?;
    temp.persist_noclobber(&path).map_err(|_| "updates.write")?;
    Ok(path)
}

fn download(tag: Tag, asset: Asset, dir: PathBuf, progress: &AtomicU64) -> Result<PathBuf> {
    // Neither API-provided URLs nor arbitrary filenames are accepted.
    if !asset.valid() || !package_names(&tag.version).contains(&asset.name) {
        return Err("updates.integrity");
    }
    if dir.join(&asset.name).exists() {
        return Err("updates.exists");
    }
    let url = format!(
        "https://github.com/skarpsill/Shoal/releases/download/v{tag}/{}",
        asset.name
    );
    let response = agent(300, 5)
        .get(url)
        .header("User-Agent", "Shoal-download")
        .call()
        .map_err(|_| "updates.failed")?;
    save_verified(response.into_body().into_reader(), &dir, &asset, progress)
}

enum Event {
    Checked(Option<Offer>),
    Saved(PathBuf),
}
#[derive(Default)]
pub struct Updates {
    pub prefs: Preferences,
    pub offer: Option<Offer>,
    pub selected: usize,
    pub status: &'static str,
    pub saved: Option<PathBuf>,
    pub notify: bool,
    pub downloading: bool,
    progress: Arc<AtomicU64>,
    pending: Option<mpsc::Receiver<Result<Event>>>,
}
impl Updates {
    pub fn new(prefs: Preferences, ctx: &egui::Context, start: bool) -> Self {
        let mut this = Self {
            prefs,
            ..Default::default()
        };
        if start && this.prefs.auto {
            this.check(ctx);
        }
        this
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn progress(&self) -> f32 {
        let size = self
            .offer
            .as_ref()
            .and_then(|o| o.assets.get(self.selected))
            .map_or(1, |a| a.size);
        self.progress.load(Ordering::Relaxed) as f32 / size as f32
    }
    fn run(&mut self, ctx: &egui::Context, job: impl FnOnce() -> Result<Event> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        if std::thread::Builder::new()
            .name("Shoal updates".into())
            .spawn(move || {
                let _ = tx.send(job());
                ctx.request_repaint();
            })
            .is_ok()
        {
            self.pending = Some(rx);
        } else {
            self.status = "updates.failed";
            self.downloading = false;
        }
    }
    pub fn clear(&mut self) {
        self.status = "";
        self.offer = None;
        self.notify = false;
        self.saved = None;
        self.selected = 0;
    }
    pub fn check(&mut self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        self.clear();
        self.status = "updates.checking";
        let beta = self.prefs.beta;
        self.run(ctx, move || fetch(beta).map(Event::Checked));
    }
    pub fn save(&mut self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        let Some(offer) = &self.offer else { return };
        let asset = offer.assets[self.selected].clone();
        let tag = offer.tag.clone();
        let Some(dir) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        self.downloading = true;
        self.saved = None;
        self.status = "";
        self.progress = Arc::default();
        let progress = self.progress.clone();
        self.run(ctx, move || {
            download(tag, asset, dir, &progress).map(Event::Saved)
        });
    }
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let Some(rx) = &self.pending else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(200));
                return false;
            }
            Err(_) => Err("updates.failed"),
        };
        self.pending = None;
        if self.downloading {
            self.notify = false;
        }
        self.downloading = false;
        match result {
            Err(key) => self.status = key,
            Ok(Event::Saved(path)) => {
                self.saved = Some(path);
                self.status = "updates.saved";
            }
            Ok(Event::Checked(None)) => self.status = "updates.empty",
            Ok(Event::Checked(Some(offer))) => {
                let newer = offer
                    .tag
                    .newer(&Version::parse(env!("CARGO_PKG_VERSION")).unwrap());
                self.status = if newer {
                    "updates.available"
                } else if offer.tag.legacy() {
                    "updates.latest"
                } else {
                    "updates.current"
                };
                self.notify = newer && self.prefs.notified.as_ref() != Some(&offer.label);
                if self.notify {
                    self.prefs.notified = Some(offer.label.clone());
                }
                self.offer = Some(offer);
                return self.notify;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn asset() -> Asset {
        Asset {
            name: package_names(&Version::new(0, 6, 31))[0].clone(),
            size: 3,
            state: "uploaded".into(),
            digest: Some(format!("sha256:{:x}", Sha256::digest(b"abc"))),
        }
    }
    fn release(raw: &str) -> Release {
        let mut a = asset();
        let tag = Tag::parse(raw, true).unwrap();
        a.name = package_names(&tag.version)[0].clone();
        Release {
            tag_name: raw.into(),
            draft: false,
            prerelease: true,
            assets: vec![a],
        }
    }
    #[test]
    fn legacy_package_tag_is_never_an_application_version() {
        let mut c = Catalog::default();
        c.add(release("v0.6.31"), true);
        assert!(c.best.is_none());
        assert!(c.legacy.unwrap().tag.legacy());
    }
    #[test]
    fn release_selection_uses_channel_and_numeric_build() {
        let mut c = Catalog::default();
        let raw = "v0.6.34b";
        c.add(release(raw), false);
        let mut draft = release(raw);
        draft.draft = true;
        c.add(draft, true);
        let mut bad = release(raw);
        bad.assets[0].name = "../other".into();
        c.add(bad, true);
        let mut no_hash = release(raw);
        no_hash.assets[0].digest = None;
        c.add(no_hash, true);
        assert!(c.best.is_none() && c.legacy.is_none());
        c.add(release(raw), true);
        c.add(release("v0.6.9b"), true);
        let offer = c.best.unwrap();
        assert_eq!(offer.label, "0.6.34b");
        assert_eq!(format!("v{}", offer.tag), raw);
        assert!(offer.tag.newer(&Version::new(0, 6, 33)));
        assert!(!offer.tag.newer(&Version::new(0, 6, 34)));
        assert!(!offer.tag.newer(&Version::new(0, 7, 0)));
        assert!(Tag::parse("v0.7.0b", true)
            .unwrap()
            .newer(&offer.tag.version));
        assert!(Tag::parse("v1.0.0", false)
            .unwrap()
            .newer(&offer.tag.version));
        for (tag, pre) in [
            ("v1.0.0b", true),
            ("v0.6.34b", false),
            ("v1.0.0", true),
            ("v0.6.34bb", true),
            ("v0.6.34b/..", true),
        ] {
            assert!(Tag::parse(tag, pre).is_none());
        }
    }
    #[test]
    fn partial_corrupt_and_duplicate_downloads_do_not_replace_files() {
        let d = tempfile::tempdir().unwrap();
        let progress = AtomicU64::default();
        let a = asset();
        for bad in [b"ab".as_slice(), b"bad", b"abcd"] {
            assert_eq!(
                save_verified(bad, d.path(), &a, &progress),
                Err("updates.integrity")
            );
            assert_eq!(d.path().read_dir().unwrap().count(), 0);
        }
        let p = save_verified(&b"abc"[..], d.path(), &a, &progress).unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), 3);
        assert_eq!(
            save_verified(&b"xyz"[..], d.path(), &a, &progress),
            Err("updates.exists")
        );
        assert_eq!(std::fs::read(p).unwrap(), b"abc");
    }
    #[test]
    fn notification_only_once_and_no_startup_network_by_default() {
        let ctx = egui::Context::default();
        let mut u = Updates::new(Preferences::default(), &ctx, true);
        assert!(!u.busy());
        for expected in [true, false] {
            let (tx, rx) = mpsc::channel();
            let mut c = Catalog::default();
            let future = Version::new(
                Version::parse(env!("CARGO_PKG_VERSION")).unwrap().major + 1,
                0,
                0,
            );
            let mut a = asset();
            a.name = package_names(&future)[0].clone();
            c.add(
                Release {
                    tag_name: format!("v{future}"),
                    draft: false,
                    prerelease: false,
                    assets: vec![a],
                },
                true,
            );
            tx.send(Ok(Event::Checked(c.best))).unwrap();
            u.pending = Some(rx);
            assert_eq!(u.poll(&ctx), expected);
            assert_eq!(u.notify, expected);
        }
    }
    #[test]
    #[ignore = "Uses public GitHub API and downloads one Shoal package into a temporary directory"]
    fn live_download() {
        let offer = fetch(true).expect("release list").expect("package");
        let asset = offer.assets.into_iter().min_by_key(|a| a.size).unwrap();
        println!("{} {}", offer.label, asset.name);
        let d = tempfile::tempdir().unwrap();
        let size = asset.size;
        let path = download(offer.tag, asset, d.path().into(), &AtomicU64::default()).unwrap();
        assert_eq!(path.metadata().unwrap().len(), size);
    }
}
