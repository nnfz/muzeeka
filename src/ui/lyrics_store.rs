use std::fs;
use std::path::PathBuf;

use crate::ui::catalog::{self, lyrics_cache_key};
pub(crate) use crate::ui::lyrics_sources::lrc_to_ttml;

const HIT_SUFFIX: &str = ".match-v3.ttml";

fn lyrics_dir() -> PathBuf {
    let dir = catalog::app_data_dir().join("lyrics");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn hit_path(key: &str) -> PathBuf {
    lyrics_dir().join(format!("{key}{HIT_SUFFIX}"))
}

fn cleared_path(key: &str) -> PathBuf {
    lyrics_dir().join(format!("{key}.cleared"))
}

fn cache_key(title: &str, artist: &str, album: Option<&str>, duration_secs: Option<u32>) -> String {
    let duration = duration_secs.filter(|value| *value > 0).unwrap_or(0) as f64;
    lyrics_cache_key(title, artist, album.unwrap_or(""), duration)
}

pub fn read_cached(
    title: &str,
    artist: &str,
    album: Option<&str>,
    duration_secs: Option<u32>,
) -> Option<String> {
    let key = cache_key(title, artist, album, duration_secs);
    if cleared_path(&key).is_file() {
        return None;
    }
    let text = fs::read_to_string(hit_path(&key)).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

pub fn save_text(
    title: &str,
    artist: &str,
    album: Option<&str>,
    duration_secs: Option<u32>,
    content: &str,
) -> Result<(), String> {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() && artist.is_empty() {
        return Err("Track has no title or artist for a lyrics cache key".into());
    }
    let ttml = normalize_lyrics_content(content)?;
    let key = cache_key(title, artist, album, duration_secs);
    fs::write(hit_path(&key), ttml).map_err(|error| format!("Failed to write lyrics: {error}"))?;
    let _ = fs::remove_file(cleared_path(&key));
    Ok(())
}

pub fn clear(
    title: &str,
    artist: &str,
    album: Option<&str>,
    duration_secs: Option<u32>,
) -> Result<(), String> {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() && artist.is_empty() {
        return Err("Track has no title or artist for a lyrics cache key".into());
    }
    let key = cache_key(title, artist, album, duration_secs);
    fs::write(cleared_path(&key), "1")
        .map_err(|error| format!("Failed to clear lyrics: {error}"))?;
    let _ = fs::remove_file(hit_path(&key));
    Ok(())
}

pub fn import_file(
    title: &str,
    artist: &str,
    album: Option<&str>,
    duration_secs: Option<u32>,
    path: &std::path::Path,
) -> Result<(), String> {
    let raw =
        fs::read_to_string(path).map_err(|error| format!("Could not read lyrics file: {error}"))?;
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "lrc" {
        let ttml = lrc_to_ttml(&raw, duration_secs.unwrap_or(0).saturating_mul(1000))
            .ok_or_else(|| "Could not read that LRC file".to_string())?;
        return save_text(title, artist, album, duration_secs, &ttml);
    }
    save_text(title, artist, album, duration_secs, &raw)
}

pub fn load_or_fetch(
    title: &str,
    artist: &str,
    album: Option<&str>,
    duration_secs: Option<u32>,
) -> Option<String> {
    if title.trim().is_empty() && artist.trim().is_empty() {
        eprintln!("[lyrics] skip, no title or artist");
        return None;
    }
    let key = cache_key(title, artist, album, duration_secs);
    if cleared_path(&key).is_file() {
        note(
            title,
            artist,
            format!("cleared {} · not searching", cleared_path(&key).display()),
        );
        return None;
    }
    let path = hit_path(&key);
    if let Ok(text) = fs::read_to_string(&path) {
        if !text.trim().is_empty() {
            note(
                title,
                artist,
                format!("cache hit {} · {} chars", path.display(), text.len()),
            );
            return Some(text);
        }
    }
    note(title, artist, format!("cache miss {}", path.display()));
    let album = album.map(str::trim).filter(|album| !album.is_empty());
    match fetch_uncached(
        title.trim(),
        artist.trim(),
        album,
        duration_secs.unwrap_or(0),
    ) {
        Ok(Some(fetched)) => {
            match fs::write(&path, &fetched) {
                Ok(()) => note(
                    title,
                    artist,
                    format!("saved cache {} · {} chars", path.display(), fetched.len()),
                ),
                Err(error) => note(title, artist, format!("cache write failed: {error}")),
            }
            Some(fetched)
        }
        Ok(None) => None,
        Err(error) => {
            note(title, artist, format!("fetch failed: {error}"));
            None
        }
    }
}

pub fn refetch(
    title: &str,
    artist: &str,
    album: Option<&str>,
    duration_secs: Option<u32>,
    search_title: Option<&str>,
    search_artist: Option<&str>,
    search_album: Option<&str>,
) -> Result<Option<String>, String> {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() && artist.is_empty() {
        return Err("Track has no title or artist for a lyrics cache key".into());
    }
    let key = cache_key(title, artist, album, duration_secs);
    let _ = fs::remove_file(hit_path(&key));
    let _ = fs::remove_file(cleared_path(&key));

    let pick = |override_value: Option<&str>, fallback: &str| -> String {
        override_value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(fallback)
            .to_string()
    };
    let query_title = pick(search_title, title);
    let query_artist = pick(search_artist, artist);
    let query_album = search_album
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| {
            album
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        });

    note(
        title,
        artist,
        format!(
            "refetch as \"{query_title}\" — {query_artist} album=\"{}\" duration={}s",
            query_album.as_deref().unwrap_or(""),
            duration_secs.unwrap_or(0)
        ),
    );
    let fetched = fetch_uncached(
        &query_title,
        &query_artist,
        query_album.as_deref(),
        duration_secs.unwrap_or(0),
    )?;
    if let Some(ttml) = fetched.as_deref() {
        let path = hit_path(&key);
        if let Err(error) = fs::write(&path, ttml) {
            note(title, artist, format!("cache write failed: {error}"));
            return Err(format!("Failed to write lyrics: {error}"));
        }
        note(
            title,
            artist,
            format!("saved cache {} · {} chars", path.display(), ttml.len()),
        );
    }
    Ok(fetched)
}

fn note(title: &str, artist: &str, message: impl std::fmt::Display) {
    eprintln!(
        "[lyrics] \"{}\" — {} · {message}",
        title.trim(),
        artist.trim()
    );
}

fn fetch_uncached(
    title: &str,
    artist: &str,
    album: Option<&str>,
    duration_secs: u32,
) -> Result<Option<String>, String> {
    crate::ui::lyrics_sources::fetch(crate::ui::lyrics_sources::Query {
        title: title.to_string(),
        artist: artist.to_string(),
        album: album.map(str::to_string),
        duration_secs,
    })
}

pub(crate) fn identity_matches(
    title: &str,
    artist: &str,
    result_title: &str,
    result_artist: &str,
) -> bool {
    alike(result_title, title) && artists_alike(result_artist, artist)
}

const VARIATION_SELECTORS: [char; 2] = ['\u{fe0e}', '\u{fe0f}'];

/// Two names that mean the same thing: equal once undecorated, or one inside the
/// other when it makes up at least half of it. A short title never matches a long one.
fn alike(left: &str, right: &str) -> bool {
    let (left, right) = (undecorated(left), undecorated(right));
    if left.is_empty() || right.is_empty() {
        return false;
    }
    if left == right {
        return true;
    }
    let (short, long) = if left.len() <= right.len() {
        (&left, &right)
    } else {
        (&right, &left)
    };
    long.contains(short.as_str()) && short.len() * 2 >= long.len()
}

/// Artist lists match when the whole names do, or when any one artist of each does.
fn artists_alike(left: &str, right: &str) -> bool {
    fn names(artists: &str) -> impl Iterator<Item = &str> {
        artists
            .split([',', '&', ';'])
            .map(str::trim)
            .filter(|name| !name.is_empty())
    }
    alike(left, right) || names(left).any(|l| names(right).any(|r| alike(l, r)))
}

/// A title or name folded for comparison: lowercase letters and digits outside
/// brackets and before any ` - ` suffix. A name wholly in brackets keeps its
/// outermost text, and one with no letter or digit keeps its visible symbols.
fn undecorated(text: &str) -> String {
    let text = text.split(" - ").next().unwrap_or(text);
    let mut depth = 0usize;
    let nested: Vec<(usize, char)> = text
        .chars()
        .filter_map(|letter| match letter {
            '(' | '[' => {
                depth += 1;
                None
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                None
            }
            _ => Some((depth, letter)),
        })
        .collect();
    let shallowest = nested
        .iter()
        .filter(|(_, letter)| !letter.is_whitespace() && !VARIATION_SELECTORS.contains(letter))
        .map(|&(depth, _)| depth)
        .min()
        .unwrap_or(0);
    let bare: Vec<char> = nested
        .into_iter()
        .filter(|&(depth, _)| depth == shallowest)
        .map(|(_, letter)| letter)
        .collect();
    let letters: String = bare
        .iter()
        .filter(|letter| letter.is_alphanumeric())
        .flat_map(|letter| letter.to_lowercase())
        .collect();
    if !letters.is_empty() {
        return letters;
    }
    bare.into_iter()
        .filter(|symbol| !symbol.is_whitespace() && !VARIATION_SELECTORS.contains(symbol))
        .collect()
}

#[cfg(test)]
mod match_tests {
    use super::*;

    #[test]
    fn decorations_and_punctuation_do_not_break_a_match() {
        assert!(identity_matches(
            "Don't Stop (Remastered)",
            "Queen",
            "Don’t Stop - 2011 Mix",
            "Queen"
        ));
        assert!(identity_matches("Song", "A & B", "Song", "B"));
        assert!(identity_matches("Song [feat. X]", "A", "Song", "A, C"));
    }

    #[test]
    fn a_short_title_does_not_match_a_long_one() {
        assert!(!identity_matches("Love", "A", "Love Me Do Tonight", "A"));
        assert!(!identity_matches("Song", "A", "Song", "Z"));
    }
}

pub(crate) fn fold(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn normalize_lyrics_content(content: &str) -> Result<String, String> {
    let content = content.trim();
    if content.is_empty() {
        return Err("Lyrics text is empty".into());
    }
    let lower = content.to_ascii_lowercase();
    if lower.contains("<tt") || lower.contains("<transcript") {
        return Ok(content.to_string());
    }
    Ok(plain_text_to_ttml(content))
}

pub(crate) fn plain_text_to_ttml(text: &str) -> String {
    let mut body = String::new();
    for line in text
        .split(['\n', '\r'])
        .filter(|line| !line.trim().is_empty())
    {
        let escaped = xml_escape(line.trim());
        body.push_str(&format!(
            r#"      <p begin="0.0s" end="36000.0s">{escaped}</p>
"#
        ));
    }
    if body.trim().is_empty() {
        body.push_str("      <p begin=\"0.0s\" end=\"36000.0s\"></p>\n");
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml">
          <body>
            <div>
        {body}    </div>
          </body>
        </tt>
        "#
    )
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
