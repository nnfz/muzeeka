// iTunes Search and Deezer cover lookup for Discord Rich Presence.
// Neither API needs a token. iTunes is tried first.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use ureq::Agent;

use super::cover_url_cache::{self, CacheLookup};

const USER_AGENT: &str = "Muzeeka/0.1.0 (https://github.com/muzeeka/muzeeka)";
const ITUNES_SEARCH: &str = "https://itunes.apple.com/search";
const DEEZER_SEARCH: &str = "https://api.deezer.com/search";
const HTTP_TIMEOUT: Duration = Duration::from_secs(12);
const ITUNES_GAP: Duration = Duration::from_secs(3);
const DEEZER_GAP: Duration = Duration::from_millis(250);
const MEMORY_CACHE_CAP: usize = 128;
/// Deezer's empty-file md5. That URL is a blank placeholder, not artwork.
const DEEZER_EMPTY_MD5: &str = "d41d8cd98f00b204e9800998ecf8427e";

static MEMORY: Mutex<Vec<(String, Option<String>)>> = Mutex::new(Vec::new());
static ITUNES_GATE: Mutex<Option<Instant>> = Mutex::new(None);
static DEEZER_GATE: Mutex<Option<Instant>> = Mutex::new(None);
static HTTP_AGENT: std::sync::OnceLock<Agent> = std::sync::OnceLock::new();

#[derive(Debug, Deserialize)]
struct ItunesSearch {
    results: Option<Vec<ItunesHit>>,
}

#[derive(Debug, Deserialize)]
struct ItunesHit {
    #[serde(rename = "artistName")]
    artist_name: Option<String>,
    #[serde(rename = "trackName")]
    track_name: Option<String>,
    #[serde(rename = "collectionName")]
    collection_name: Option<String>,
    #[serde(rename = "artworkUrl100")]
    artwork_url100: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeezerSearch {
    data: Option<Vec<DeezerHit>>,
    error: Option<DeezerError>,
}

#[derive(Debug, Deserialize)]
struct DeezerError {
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeezerHit {
    title: Option<String>,
    artist: Option<DeezerArtist>,
    album: Option<DeezerAlbum>,
}

#[derive(Debug, Deserialize)]
struct DeezerArtist {
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeezerAlbum {
    title: Option<String>,
    cover_xl: Option<String>,
    cover_big: Option<String>,
    cover_medium: Option<String>,
}

struct Hit {
    artist: String,
    title: String,
    album: String,
    art: String,
}

enum LookupOutcome {
    Found(String),
    Miss,
    Transient,
}

pub fn lookup_itunes(artist: &str, title: &str, album: Option<&str>) -> Option<String> {
    cached_lookup("itunes", artist, title, album, || {
        // One request at a time. Apple asks for about 20 searches a minute.
        paced(&ITUNES_GATE, ITUNES_GAP, || {
            itunes_fetch(artist, title, album)
        })
    })
}

pub fn lookup_deezer(artist: &str, title: &str, album: Option<&str>) -> Option<String> {
    cached_lookup("deezer", artist, title, album, || {
        paced(&DEEZER_GATE, DEEZER_GAP, || {
            deezer_fetch(artist, title, album)
        })
    })
}

fn cached_lookup(
    source: &str,
    artist: &str,
    title: &str,
    album: Option<&str>,
    resolve: impl FnOnce() -> LookupOutcome,
) -> Option<String> {
    let artist = artist.trim();
    let title = title.trim();
    if artist.is_empty() || title.is_empty() {
        return None;
    }

    let memory_key = format!("{source}|{}", cache_key(artist, title, album));
    if let Some(cached) = memory_get(&memory_key) {
        return cached;
    }

    let disk_key = format!("{source}:{}", cache_key(artist, title, album));
    match cover_url_cache::lookup(&disk_key) {
        CacheLookup::Url(url) => {
            memory_put(memory_key, Some(url.clone()));
            return Some(url);
        }
        CacheLookup::Failed => {
            memory_put(memory_key, None);
            return None;
        }
        CacheLookup::Miss => {}
    }

    match resolve() {
        LookupOutcome::Found(url) => {
            cover_url_cache::set(&disk_key, &url);
            memory_put(memory_key, Some(url.clone()));
            Some(url)
        }
        LookupOutcome::Miss => {
            memory_put(memory_key, None);
            None
        }
        LookupOutcome::Transient => None,
    }
}

fn itunes_fetch(artist: &str, title: &str, album: Option<&str>) -> LookupOutcome {
    let term = itunes_term(artist, title, album);
    let url = format!(
        "{ITUNES_SEARCH}?term={}&media=music&entity=song&limit=8",
        urlencoding::encode(&term)
    );
    let search: ItunesSearch = match http_get_json("itunes", &url) {
        Ok(Some(body)) => body,
        Ok(None) => return LookupOutcome::Miss,
        Err(outcome) => return outcome,
    };
    let hits = search
        .results
        .unwrap_or_default()
        .into_iter()
        .filter_map(|hit| {
            let art = enlarge_itunes_art(hit.artwork_url100.as_deref()?)?;
            Some(Hit {
                artist: hit.artist_name.unwrap_or_default(),
                title: hit.track_name.unwrap_or_default(),
                album: hit.collection_name.unwrap_or_default(),
                art,
            })
        })
        .collect::<Vec<_>>();
    match choose(artist, title, album, &hits) {
        Some(url) => LookupOutcome::Found(url.to_string()),
        None => LookupOutcome::Miss,
    }
}

fn deezer_fetch(artist: &str, title: &str, album: Option<&str>) -> LookupOutcome {
    let query = deezer_query(artist, title, album);
    let url = format!("{DEEZER_SEARCH}?q={}&limit=8", urlencoding::encode(&query));
    let search: DeezerSearch = match http_get_json("deezer", &url) {
        Ok(Some(body)) => body,
        Ok(None) => return LookupOutcome::Miss,
        Err(outcome) => return outcome,
    };
    if search
        .data
        .as_ref()
        .map(|rows| rows.is_empty())
        .unwrap_or(true)
    {
        if search.error.is_some() {
            let kind = search
                .error
                .as_ref()
                .and_then(|error| error.kind.clone())
                .unwrap_or_else(|| "error".to_string());
            eprintln!("[deezer] search failed ({kind})");
            return LookupOutcome::Transient;
        }
        return LookupOutcome::Miss;
    }
    let hits = search
        .data
        .unwrap_or_default()
        .into_iter()
        .filter_map(|hit| {
            let art = deezer_art(hit.album.as_ref()?)?;
            Some(Hit {
                artist: hit
                    .artist
                    .and_then(|artist| artist.name)
                    .unwrap_or_default(),
                title: hit.title.unwrap_or_default(),
                album: hit
                    .album
                    .as_ref()
                    .and_then(|album| album.title.clone())
                    .unwrap_or_default(),
                art,
            })
        })
        .collect::<Vec<_>>();
    match choose(artist, title, album, &hits) {
        Some(url) => LookupOutcome::Found(url.to_string()),
        None => LookupOutcome::Miss,
    }
}

fn http_agent() -> &'static Agent {
    HTTP_AGENT.get_or_init(|| {
        let config = Agent::config_builder()
            .timeout_global(Some(HTTP_TIMEOUT))
            .build();
        config.into()
    })
}

fn http_get_json<T: serde::de::DeserializeOwned>(
    source: &str,
    url: &str,
) -> Result<Option<T>, LookupOutcome> {
    match http_agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/json")
        .call()
    {
        Ok(mut response) => {
            let status = response.status();
            let code = status.as_u16();
            if matches!(code, 429 | 503) {
                eprintln!("[{source}] rate limited or unavailable (HTTP {code})");
                return Err(LookupOutcome::Transient);
            }
            if code == 404 {
                return Ok(None);
            }
            if !status.is_success() {
                eprintln!("[{source}] HTTP {code}");
                return Err(LookupOutcome::Transient);
            }
            match response.body_mut().read_json::<T>() {
                Ok(body) => Ok(Some(body)),
                Err(error) => {
                    eprintln!("[{source}] JSON parse failed: {error}");
                    Err(LookupOutcome::Transient)
                }
            }
        }
        Err(ureq::Error::StatusCode(code)) if matches!(code, 429 | 503) => {
            eprintln!("[{source}] rate limited or unavailable (HTTP {code})");
            Err(LookupOutcome::Transient)
        }
        Err(ureq::Error::StatusCode(404)) => Ok(None),
        Err(error) => {
            eprintln!("[{source}] request failed: {error}");
            Err(LookupOutcome::Transient)
        }
    }
}

fn paced<T>(gate: &Mutex<Option<Instant>>, min_gap: Duration, body: impl FnOnce() -> T) -> T {
    let mut last = gate.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(at) = *last {
        let elapsed = at.elapsed();
        if elapsed < min_gap {
            std::thread::sleep(min_gap - elapsed);
        }
    }
    *last = Some(Instant::now());
    body()
}

fn cache_key(artist: &str, title: &str, album: Option<&str>) -> String {
    format!(
        "{}|{}|{}",
        artist.to_lowercase(),
        title.to_lowercase(),
        album.unwrap_or("").trim().to_lowercase()
    )
}

fn memory_get(key: &str) -> Option<Option<String>> {
    let mut cache = MEMORY.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(pos) = cache.iter().position(|(cached, _)| cached == key) {
        let entry = cache.remove(pos);
        let value = entry.1.clone();
        cache.push(entry);
        return Some(value);
    }
    None
}

fn memory_put(key: String, value: Option<String>) {
    let mut cache = MEMORY.lock().unwrap_or_else(|error| error.into_inner());
    cache.retain(|(cached, _)| cached != &key);
    if cache.len() >= MEMORY_CACHE_CAP {
        cache.remove(0);
    }
    cache.push((key, value));
}

fn itunes_term(artist: &str, title: &str, album: Option<&str>) -> String {
    let mut parts = vec![artist.trim().to_string(), title.trim().to_string()];
    if let Some(album) = album.map(str::trim).filter(|album| !album.is_empty()) {
        parts.push(album.to_string());
    }
    parts.join(" ")
}

fn deezer_query(artist: &str, title: &str, album: Option<&str>) -> String {
    let mut query = format!(
        r#"artist:"{}" track:"{}""#,
        quote_term(artist.trim()),
        quote_term(title.trim())
    );
    if let Some(album) = album.map(str::trim).filter(|album| !album.is_empty()) {
        query.push_str(&format!(r#" album:"{}""#, quote_term(album)));
    }
    query
}

fn quote_term(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn choose<'a>(artist: &str, title: &str, album: Option<&str>, hits: &'a [Hit]) -> Option<&'a str> {
    let mut best: Option<(i32, &'a str)> = None;
    for hit in hits {
        if hit.art.is_empty()
            || !artists_match(artist, &hit.artist)
            || !titles_match(title, &hit.title)
        {
            continue;
        }
        let mut score = 1;
        if let Some(album) = album.map(str::trim).filter(|album| !album.is_empty()) {
            if titles_match(album, &hit.album) {
                score += 2;
            }
        }
        if best
            .map(|(best_score, _)| score > best_score)
            .unwrap_or(true)
        {
            best = Some((score, hit.art.as_str()));
        }
    }
    best.map(|(_, url)| url)
}

fn artists_match(query: &str, candidate: &str) -> bool {
    let query = significant_tokens(query);
    let candidate = significant_tokens(candidate);
    is_prefix(&query, &candidate) || is_prefix(&candidate, &query)
}

fn titles_match(query: &str, candidate: &str) -> bool {
    let query = significant_tokens(query);
    let candidate = significant_tokens(candidate);
    !query.is_empty() && query == candidate
}

fn is_prefix(prefix: &[String], full: &[String]) -> bool {
    !prefix.is_empty() && full.len() >= prefix.len() && full[..prefix.len()] == prefix[..]
}

fn significant_tokens(value: &str) -> Vec<String> {
    let all = fold_tokens(value);
    let stripped: Vec<String> = all
        .iter()
        .filter(|token| !is_noise(token))
        .cloned()
        .collect();
    if stripped.is_empty() {
        all
    } else {
        stripped
    }
}

fn fold_tokens(value: &str) -> Vec<String> {
    let mut token = String::new();
    let mut tokens = Vec::new();
    for ch in value.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                token.push(lower);
            }
        } else if !token.is_empty() {
            tokens.push(std::mem::take(&mut token));
        }
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    tokens
}

fn is_noise(token: &str) -> bool {
    matches!(
        token,
        "the"
            | "feat"
            | "ft"
            | "featuring"
            | "versus"
            | "vs"
            | "remaster"
            | "remastered"
            | "remix"
            | "radio"
            | "edit"
            | "version"
            | "live"
            | "mono"
            | "stereo"
            | "deluxe"
            | "bonus"
            | "acoustic"
            | "explicit"
            | "clean"
            | "extended"
            | "original"
            | "mix"
            | "single"
            | "edition"
            | "anniversary"
            | "expanded"
            | "soundtrack"
            | "ost"
    )
}

/// Apple serves a 100px thumb. The same path accepts a larger size, which Discord can show.
fn enlarge_itunes_art(url: &str) -> Option<String> {
    let mut url = https_url(url)?;
    let slash = url.rfind('/')?;
    let file = url[slash + 1..].to_string();
    if file.contains("100x100") {
        let enlarged = file.replacen("100x100", "600x600", 1);
        url.truncate(slash + 1);
        url.push_str(&enlarged);
    }
    Some(url)
}

fn deezer_art(album: &DeezerAlbum) -> Option<String> {
    [
        album.cover_xl.as_deref(),
        album.cover_big.as_deref(),
        album.cover_medium.as_deref(),
    ]
    .into_iter()
    .flatten()
    .find_map(usable_deezer_art)
}

fn usable_deezer_art(url: &str) -> Option<String> {
    let url = https_url(url)?;
    if url.contains("/images/cover//") || url.contains(DEEZER_EMPTY_MD5) {
        return None;
    }
    Some(url)
}

fn https_url(url: &str) -> Option<String> {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("http://") {
        Some(format!("https://{rest}"))
    } else if url.starts_with("https://") {
        Some(url.to_string())
    } else {
        None
    }
}

/// One selectable cover for the properties window.
#[derive(Debug, Clone)]
pub struct CoverCandidate {
    pub label: String,
    pub thumb_url: String,
    pub full_url: String,
}

/// Looks up several cover candidates on iTunes and Deezer without strict matching.
pub fn search_candidates(artist: &str, title: &str, album: Option<&str>) -> Vec<CoverCandidate> {
    let artist = artist.trim();
    let title = title.trim();
    let mut found: Vec<CoverCandidate> = Vec::new();
    let mut push = |candidate: CoverCandidate| {
        if !found
            .iter()
            .any(|known| known.full_url == candidate.full_url)
        {
            found.push(candidate);
        }
    };
    let mut terms = vec![format!("{artist} {title}").trim().to_string()];
    if let Some(album) = album.map(str::trim).filter(|album| !album.is_empty()) {
        terms.push(format!("{artist} {album}").trim().to_string());
    }
    for term in terms.iter().filter(|term| !term.is_empty()) {
        let url = format!(
            "{ITUNES_SEARCH}?term={}&media=music&entity=song&limit=10",
            urlencoding::encode(term)
        );
        let itunes = paced(&ITUNES_GATE, ITUNES_GAP, || {
            match http_get_json::<ItunesSearch>("itunes", &url) {
                Ok(body) => LookupOutcome::Found(join_lines(body.map(|search| {
                    search
                        .results
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|hit| {
                            let full = enlarge_itunes_art(hit.artwork_url100.as_deref()?)?;
                            let thumb = full.replacen("600x600", "200x200", 1);
                            Some(format!(
                                "{}\t{}\t{}\t{}",
                                hit.artist_name.unwrap_or_default(),
                                hit.collection_name.unwrap_or_default(),
                                thumb,
                                full
                            ))
                        })
                        .collect()
                }))),
                Err(outcome) => outcome,
            }
        });
        for line in found_lines(itunes) {
            if let Some(candidate) = parse_candidate(&line, "iTunes") {
                push(candidate);
            }
        }

        let url = format!("{DEEZER_SEARCH}?q={}&limit=10", urlencoding::encode(term));
        let deezer = paced(&DEEZER_GATE, DEEZER_GAP, || {
            match http_get_json::<DeezerSearch>("deezer", &url) {
                Ok(body) => LookupOutcome::Found(join_lines(body.map(|search| {
                    search
                        .data
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|hit| {
                            let album = hit.album?;
                            let full = deezer_art(&album)?;
                            let thumb = album
                                .cover_medium
                                .as_deref()
                                .and_then(usable_deezer_art)
                                .unwrap_or_else(|| full.clone());
                            Some(format!(
                                "{}\t{}\t{}\t{}",
                                hit.artist
                                    .and_then(|artist| artist.name)
                                    .unwrap_or_default(),
                                album.title.unwrap_or_default(),
                                thumb,
                                full
                            ))
                        })
                        .collect()
                }))),
                Err(outcome) => outcome,
            }
        });
        for line in found_lines(deezer) {
            if let Some(candidate) = parse_candidate(&line, "Deezer") {
                push(candidate);
            }
        }
    }
    found
}

fn join_lines(lines: Option<Vec<String>>) -> String {
    lines.unwrap_or_default().join("\n")
}

fn found_lines(outcome: LookupOutcome) -> Vec<String> {
    match outcome {
        LookupOutcome::Found(text) => text.lines().map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

fn parse_candidate(line: &str, source: &str) -> Option<CoverCandidate> {
    let mut parts = line.split('\t');
    let artist = parts.next()?.trim();
    let album = parts.next()?.trim();
    let thumb_url = parts.next()?.to_string();
    let full_url = parts.next()?.to_string();
    let label = match (artist.is_empty(), album.is_empty()) {
        (false, false) => format!("{artist} - {album} ({source})"),
        (false, true) => format!("{artist} ({source})"),
        (true, false) => format!("{album} ({source})"),
        (true, true) => source.to_string(),
    };
    Some(CoverCandidate {
        label,
        thumb_url,
        full_url,
    })
}

/// Downloads a cover image. Returns the bytes and the server's content type.
pub fn download_cover(url: &str) -> Result<(Vec<u8>, Option<String>), String> {
    let url = https_url(url).ok_or_else(|| "Unsupported cover URL".to_string())?;
    let mut response = http_agent()
        .get(&url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("Could not download the cover: {error}"))?;
    let mime = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(';').next().unwrap_or(value).trim().to_string())
        .filter(|value| value.starts_with("image/"));
    let bytes = response
        .body_mut()
        .with_config()
        .limit(20 * 1024 * 1024)
        .read_to_vec()
        .map_err(|error| format!("Could not download the cover: {error}"))?;
    if bytes.is_empty() {
        return Err("The downloaded cover is empty".into());
    }
    Ok((bytes, mime))
}

#[cfg(test)]
mod tests {
    use super::{
        choose, deezer_query, enlarge_itunes_art, itunes_term, titles_match, usable_deezer_art, Hit,
    };

    #[test]
    fn itunes_art_grows_and_becomes_https() {
        let modern = enlarge_itunes_art(
            "http://is1-ssl.mzstatic.com/image/thumb/Music115/v4/ab/source/100x100bb.jpg",
        );
        assert_eq!(
            modern.as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/Music115/v4/ab/source/600x600bb.jpg")
        );
        let legacy = enlarge_itunes_art(
            "https://a1.itunes.apple.com/r10/Music/3b/mzi.qzdqwsel.100x100-75.jpg",
        );
        assert_eq!(
            legacy.as_deref(),
            Some("https://a1.itunes.apple.com/r10/Music/3b/mzi.qzdqwsel.600x600-75.jpg")
        );
    }

    #[test]
    fn deezer_placeholder_is_rejected() {
        assert!(usable_deezer_art(
            "https://cdns-images.dzcdn.net/images/cover/1c7a7c081a1e7787321f81a889e9f7b8/1000x1000-000000-80-0-0.jpg"
        )
        .is_some());
        assert!(usable_deezer_art(
            "https://cdns-images.dzcdn.net/images/cover/d41d8cd98f00b204e9800998ecf8427e/1000x1000-000000-80-0-0.jpg"
        )
        .is_none());
        assert!(usable_deezer_art(
            "https://e-cdns-images.dzcdn.net/images/cover//250x250-000000-80-0-0.jpg"
        )
        .is_none());
    }

    #[test]
    fn remaster_and_featured_artist_still_match() {
        assert!(titles_match("Lose Yourself", "Lose Yourself (Remastered)"));
        assert!(!titles_match("Night", "Night Drive"));
        let hits = vec![
            Hit {
                artist: "Other".into(),
                title: "Lose Yourself".into(),
                album: "8 Mile".into(),
                art: "https://example.test/wrong.jpg".into(),
            },
            Hit {
                artist: "Eminem feat. Rihanna".into(),
                title: "Lose Yourself".into(),
                album: "Curtain Call".into(),
                art: "https://example.test/other.jpg".into(),
            },
            Hit {
                artist: "Eminem".into(),
                title: "Lose Yourself (Remastered)".into(),
                album: "8 Mile".into(),
                art: "https://example.test/right.jpg".into(),
            },
        ];
        assert_eq!(
            choose("Eminem", "Lose Yourself", Some("8 Mile"), &hits),
            Some("https://example.test/right.jpg")
        );
    }

    #[test]
    fn queries_include_album_and_escape_quotes() {
        assert_eq!(
            itunes_term("Eminem", "Lose Yourself", Some("8 Mile")),
            "Eminem Lose Yourself 8 Mile"
        );
        assert_eq!(
            deezer_query(r#"A "B"#, "Song", None),
            r#"artist:"A \"B" track:"Song""#
        );
    }
}
