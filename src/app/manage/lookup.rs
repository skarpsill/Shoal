use super::*;
use serde_json::Value;
use std::io::Read;
use std::time::{Duration, Instant};
fn request(url: &str) -> Result<Vec<u8>> {
    let client = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(18)))
        .https_only(true)
        .max_redirects(5)
        .build()
        .new_agent();
    let mut response = client
        .get(url)
        .header(
            "User-Agent",
            "Shoal/0.7 (https://github.com/skarpsill/Shoal)",
        )
        .call()
        .map_err(|_| "HTTP request failed")?;
    Ok(response
        .body_mut()
        .with_config()
        .limit(10 * 1024 * 1024)
        .read_to_vec()?)
}
fn enc(s: &str) -> String {
    s.bytes().map(|b| format!("%{b:02X}")).collect()
}
pub(super) struct Candidate {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub release: String,
    pub year: String,
}
fn val(x: &Value, k: &str) -> String {
    x[k].as_str().unwrap_or_default().to_owned()
}
fn rows(x: &Value) -> impl Iterator<Item = &Value> {
    x.as_array().into_iter().flatten()
}
fn mb(q: &str) -> Result<Value> {
    static NEXT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    let mut next = NEXT.lock().map_err(|_| "Busy")?;
    if let Some(at) = *next {
        std::thread::sleep(at.saturating_duration_since(Instant::now()));
    }
    *next = Some(Instant::now() + Duration::from_millis(1100));
    Ok(serde_json::from_slice(&request(&format!(
        "https://musicbrainz.org/ws/2/{q}"
    ))?)?)
}
pub(super) fn search(x: &Track, cover: bool, fp: bool, key: String) -> Result<Response> {
    let mut found = vec![];
    if fp {
        if key.trim().is_empty() {
            return Err("AcoustID API key".into());
        }
        let mut out = tempfile::tempfile()?;
        let mut child = std::process::Command::new("fpcalc")
            .arg("-json")
            .arg(x.path.as_ref().ok_or("No file")?.canonicalize()?)
            .stdout(out.try_clone()?)
            .spawn()
            .map_err(|_| "fpcalc")?;
        let start = Instant::now();
        while child.try_wait()?.is_none() {
            if start.elapsed() > Duration::from_secs(35) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("fpcalc timeout".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        std::io::Seek::rewind(&mut out)?;
        let v: Value = serde_json::from_reader(out.take(512000))?;
        let bytes=request(&format!("https://api.acoustid.org/v2/lookup?client={}&meta=recordings+releasegroups&duration={}&fingerprint={}",enc(key.trim()),v["duration"].as_f64().ok_or("fpcalc")?.round(),enc(&val(&v,"fingerprint"))))?;
        let data: Value = serde_json::from_slice(&bytes)?;
        if data["status"] != "ok" {
            return Err("AcoustID lookup failed".into());
        }
        for hit in rows(&data["results"]) {
            for rec in rows(&hit["recordings"]) {
                found.push(Candidate {
                    title: val(rec, "title"),
                    artist: val(&rec["artists"][0], "name"),
                    album: val(&rec["releasegroups"][0], "title"),
                    release: String::new(),
                    year: String::new(),
                });
            }
        }
    } else {
        let (kind, key, name, artist) = if cover {
            ("release", "releases", &x.album, x.effective_album_artist())
        } else {
            ("recording", "recordings", &x.title, x.artist.as_str())
        };
        let query = format!(
            "{kind}:\"{}\" AND artist:\"{}\"",
            name.replace('"', " "),
            artist.replace('"', " ")
        );
        let data = mb(&format!("{kind}/?fmt=json&limit=12&query={}", enc(&query)))?;
        for rec in rows(&data[key]) {
            let release = if cover { rec } else { &rec["releases"][0] };
            found.push(Candidate {
                artist: rows(&rec["artist-credit"])
                    .map(|v| val(v, "name") + &val(v, "joinphrase"))
                    .collect(),
                title: if cover {
                    String::new()
                } else {
                    val(rec, "title")
                },
                album: val(release, "title"),
                release: val(release, "id"),
                year: val(release, "date").chars().take(4).collect(),
            });
        }
    }
    Ok(Response::Matches(found))
}
pub(super) fn picture(bytes: Vec<u8>) -> Result<Response> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    let image = reader.decode()?.thumbnail(1024, 1024).to_rgba8();
    Ok(Response::Art(CoverArt {
        size: [image.width() as usize, image.height() as usize],
        rgba: std::sync::Arc::new(image.into_raw()),
    }))
}
pub(super) fn download(id: String) -> Result<Response> {
    if id.len() != 36 || !id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return Err("MusicBrainz release ID".into());
    }
    picture(request(&format!(
        "https://coverartarchive.org/release/{id}/front-500"
    ))?)
}
