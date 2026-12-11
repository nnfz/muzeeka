use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::SystemTime;

use parking_lot::Mutex;

use super::bass::{self, BassLibrary};
use super::player::Player;

// ── Диапазон ─────────────────────────────────────────────────────────────────
const MIN_BPM: f32 = 70.0;
const MAX_BPM: f32 = 180.0;

// ── Окна анализа ─────────────────────────────────────────────────────────────
const WINDOW_SECS: f64 = 30.0;
const WINDOW_FRACS: [f64; 3] = [0.12, 0.42, 0.70];
const MIN_START_SKIP_SECS: f64 = 4.0;
/// Сколько от начала трека берём для поиска фазы бита.
const PHASE_SECS: f64 = 60.0;

// ── Onset (спектральный поток) ───────────────────────────────────────────────
const FRAMES_PER_SEC: f64 = 172.0;
const FFT_SECS: f64 = 0.04;
const BANDS_PER_OCTAVE: f64 = 6.0;
const BAND_LO_HZ: f64 = 30.0;
const BAND_HI_HZ: f64 = 16000.0;
const LOW_BAND_HZ: f64 = 150.0;
const LOG_GAIN: f32 = 100.0;
/// Поправка времени кадра: атака «видна», когда попадает внутрь окна FFT.
const FRAME_CENTER: f64 = 0.70;

// ── Темп ─────────────────────────────────────────────────────────────────────
const MAX_LAG_SECS: f64 = 9.0;
const COARSE_STEP: f32 = 0.25;
const PRIOR_CENTER: f32 = 130.0;
const PRIOR_OCTAVES: f32 = 0.9;
/// Ниже этой периодичности считаем, что ритма нет.
const MIN_PERIODICITY: f32 = 0.08;
const SNAP_INT_TOL: f32 = 0.2;

// ── Cache ────────────────────────────────────────────────────────────────────
#[allow(dead_code)]
struct CacheKey {
    path: String,
    modified: SystemTime,
    size: u64,
}

struct CacheEntry {
    key: CacheKey,
    bpm: f32,
}

fn bpm_cache() -> &'static Mutex<HashMap<String, CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_cache_key(path: &str) -> Option<CacheKey> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some(CacheKey {
        path: path.to_string(),
        modified,
        size: meta.len(),
    })
}

fn cache_get(path: &str) -> Option<f32> {
    let key = file_cache_key(path)?;
    let guard = bpm_cache().lock();
    let entry = guard.get(path)?;
    if entry.key.modified == key.modified && entry.key.size == key.size {
        Some(entry.bpm)
    } else {
        None
    }
}

fn cache_put(path: &str, bpm: f32) {
    let Some(key) = file_cache_key(path) else {
        return;
    };
    bpm_cache()
        .lock()
        .insert(path.to_string(), CacheEntry { key, bpm });
}

// ── Public API ───────────────────────────────────────────────────────────────
pub fn detect_bpm_for_path(player: &Player, path: &str) -> Result<f32, String> {
    let path = path.trim().to_string();
    if path.is_empty() {
        return Err("Empty audio path".into());
    }
    if !Path::new(&path).is_file() {
        return Err(format!("File not found: {path}"));
    }

    if let Some(cached) = cache_get(&path) {
        eprintln!("[bpm] cache hit for {path}: {cached}");
        return Ok(cached);
    }

    player.init()?;
    let path_for_bass = path.clone();
    let bpm = player.with_bass(move |bass| detect_bpm_with_bass(bass, &path_for_bass))?;
    cache_put(&path, bpm);
    Ok(bpm)
}

pub fn detect_beat_offset_for_path(player: &Player, path: &str, bpm: f32) -> Result<f64, String> {
    let path = path.trim().to_string();
    if path.is_empty() {
        return Err("Empty audio path".into());
    }
    if !Path::new(&path).is_file() {
        return Err(format!("File not found: {path}"));
    }
    if !bpm.is_finite() || !(MIN_BPM..=MAX_BPM * 1.5).contains(&bpm) {
        return Err(format!("BPM out of range: {bpm}"));
    }

    player.init()?;
    let path_for_bass = path.clone();
    player.with_bass(move |bass| detect_beat_offset_with_bass(bass, &path_for_bass, bpm))
}

fn detect_beat_offset_with_bass(bass: &BassLibrary, path: &str, bpm: f32) -> Result<f64, String> {
    let (handle, _mode) = open_decode(bass, path)?;
    let result = (|| {
        let info = decode_info(bass, handle)?;
        // Читаем с самого начала без перемотки: перемотка в VBR MP3 неточна,
        // а ошибка BPM не успевает накопиться в фазе.
        let max_mono = (PHASE_SECS * info.sample_rate as f64) as usize;
        let mono = pull_mono(bass, handle, &info, max_mono)?;
        let off = estimate_beat_offset(&mono, info.sample_rate, bpm)
            .ok_or_else(|| "Could not estimate beat phase".to_string())?;
        eprintln!("[bpm] beat offset for {path} @ {bpm} BPM → {off:.4}s");
        Ok(off)
    })();
    let _ = bass.channel_free(handle);
    result
}

/// Время первой доли (0..beat) относительно начала буфера.
fn estimate_beat_offset(mono: &[f32], sample_rate: u32, bpm: f32) -> Option<f64> {
    let onsets = compute_onsets(mono, sample_rate)?;
    // Бочка весит больше, иначе фаза может «прилипнуть» к хэтам между долями.
    let env: Vec<f32> = onsets
        .full
        .iter()
        .zip(&onsets.low)
        .map(|(f, l)| f + 2.0 * l)
        .collect();

    let beat = 60.0 / bpm as f64;
    let nominal = beat * onsets.fps;
    if nominal < 2.0 || (env.len() as f64) < nominal * 4.0 {
        return None;
    }

    const N_PHASES: usize = 200;
    let mut best = (f64::NEG_INFINITY, 0.0f64, nominal);
    // BPM приходит округлённым, поэтому уточняем период в пределах ±0.5%.
    for step in -20i32..=20 {
        let period = nominal * (1.0 + step as f64 * 0.00025);
        for p in 0..N_PHASES {
            let phase = p as f64 / N_PHASES as f64 * period;
            let mut sum = 0.0f64;
            let mut n = 0usize;
            let mut t = phase;
            while t < (env.len() - 1) as f64 {
                sum += lerp(&env, t) as f64;
                n += 1;
                t += period;
            }
            let score = sum / n.max(1) as f64;
            if score > best.0 {
                best = (score, phase, period);
            }
        }
    }

    if best.0 <= 0.0 {
        return None;
    }
    Some((best.1 / onsets.fps + onsets.lead_secs).rem_euclid(beat))
}

// ── Decode / multi-window pull ───────────────────────────────────────────────

fn open_decode(bass: &BassLibrary, path: &str) -> Result<(u32, &'static str), String> {
    let attempts: [(u32, &str); 3] = [
        (
            bass::BASS_STREAM_DECODE | bass::BASS_SAMPLE_FLOAT | bass::BASS_SAMPLE_MONO,
            "float+mono",
        ),
        (bass::BASS_STREAM_DECODE | bass::BASS_SAMPLE_FLOAT, "float"),
        (bass::BASS_STREAM_DECODE, "default-16bit"),
    ];
    let mut last_err = String::from("Failed to open decode stream");
    for (flags, label) in attempts {
        match bass.stream_create_file(path, flags) {
            Ok(h) if h != 0 => {
                eprintln!("[bpm] open_decode ok ({label}) for {path}");
                return Ok((h, label));
            }
            Ok(_) => last_err = format!("{label}: {}", bass.last_error_string()),
            Err(e) => last_err = format!("{label}: {e}"),
        }
    }
    Err(last_err)
}

struct DecodeInfo {
    sample_rate: u32,
    chans: usize,
    is_float: bool,
    total_secs: f64,
}

fn decode_info(bass: &BassLibrary, handle: u32) -> Result<DecodeInfo, String> {
    let info = bass.channel_get_info(handle)?;
    let sample_rate = if info.freq > 0 { info.freq } else { 44100 };
    let chans = info.chans.max(1) as usize;
    let is_float = (info.flags & bass::BASS_SAMPLE_FLOAT) != 0;
    let total_secs = {
        let len = bass.channel_get_length(handle, bass::BASS_POS_BYTE);
        if len == 0 || len == u64::MAX {
            0.0
        } else {
            bass.channel_bytes2seconds(handle, len).max(0.0)
        }
    };
    Ok(DecodeInfo {
        sample_rate,
        chans,
        is_float,
        total_secs,
    })
}

fn pull_mono(
    bass: &BassLibrary,
    handle: u32,
    info: &DecodeInfo,
    max_mono: usize,
) -> Result<Vec<f32>, String> {
    let mut mono = Vec::with_capacity(max_mono);
    let mut float_chunk = vec![0f32; 8192 * info.chans];
    let mut i16_chunk = vec![0i16; 8192 * info.chans];

    let chunk_frames = 8192usize;
    let max_pulls = (max_mono / chunk_frames).saturating_add(8).max(8);

    for _ in 0..max_pulls {
        if mono.len() >= max_mono {
            break;
        }
        let frames = if info.is_float {
            let n = bass.channel_get_data_f32(handle, &mut float_chunk)?;
            if n == 0 {
                break;
            }
            let frames = n / info.chans;
            let need = (max_mono - mono.len()).min(frames);
            for i in 0..need {
                if info.chans == 1 {
                    mono.push(float_chunk[i]);
                } else {
                    let mut acc = 0.0f32;
                    for c in 0..info.chans {
                        acc += float_chunk[i * info.chans + c];
                    }
                    mono.push(acc / info.chans as f32);
                }
            }
            frames
        } else {
            let n = bass.channel_get_data_i16(handle, &mut i16_chunk)?;
            if n == 0 {
                break;
            }
            let frames = n / info.chans;
            let need = (max_mono - mono.len()).min(frames);
            for i in 0..need {
                if info.chans == 1 {
                    mono.push(i16_chunk[i] as f32 / 32768.0);
                } else {
                    let mut acc = 0.0f32;
                    for c in 0..info.chans {
                        acc += i16_chunk[i * info.chans + c] as f32;
                    }
                    mono.push((acc / info.chans as f32) / 32768.0);
                }
            }
            frames
        };
        if frames == 0 {
            break;
        }
    }
    Ok(mono)
}

fn window_starts_secs(total_secs: f64) -> Vec<f64> {
    if total_secs <= WINDOW_SECS + MIN_START_SKIP_SECS {
        let start = if total_secs > WINDOW_SECS + 1.0 {
            MIN_START_SKIP_SECS.min(total_secs * 0.05)
        } else {
            0.0
        };
        return vec![start];
    }
    WINDOW_FRACS
        .iter()
        .map(|f| {
            let raw = total_secs * f;
            let max_start = (total_secs - WINDOW_SECS).max(0.0);
            raw.clamp(MIN_START_SKIP_SECS, max_start)
        })
        .collect()
}

fn detect_bpm_with_bass(bass: &BassLibrary, path: &str) -> Result<f32, String> {
    let (handle, _mode) = open_decode(bass, path)?;

    let result = (|| {
        let info = decode_info(bass, handle)?;
        let max_mono =
            ((WINDOW_SECS * info.sample_rate as f64) as usize).max(info.sample_rate as usize / 2);
        let starts = window_starts_secs(info.total_secs);

        let mut windows: Vec<Vec<f32>> = Vec::with_capacity(starts.len());
        for (i, start) in starts.iter().enumerate() {
            let pos = bass.channel_seconds2bytes(handle, *start);
            if let Err(e) = bass.channel_set_position(handle, pos, bass::BASS_POS_BYTE) {
                eprintln!("[bpm] seek window {i} @{start:.1}s failed: {e}");
                continue;
            }
            let mono = pull_mono(bass, handle, &info, max_mono)?;
            if mono.len() < info.sample_rate as usize / 2 {
                eprintln!(
                    "[bpm] window {i} too short ({} samples @ {} Hz)",
                    mono.len(),
                    info.sample_rate
                );
                continue;
            }
            match autocorrelation(&mono, info.sample_rate) {
                Some(ac) => windows.push(ac),
                None => eprintln!("[bpm] window {i} @{start:.1}s → no onsets"),
            }
        }

        // Темп выбирается один раз по всем окнам сразу, а не голосованием.
        tempo_from_windows(&windows, info.sample_rate)
            .ok_or_else(|| "Could not detect a stable BPM — try tapping instead".to_string())
    })();

    if let Err(e) = bass.channel_free(handle) {
        eprintln!("[bpm] channel_free failed for {path}: {e}");
    }
    match &result {
        Ok(bpm) => eprintln!("[bpm] detect ok for {path}: {bpm}"),
        Err(e) => eprintln!("[bpm] detect failed for {path}: {e}"),
    }
    result
}

// ── Анализ ───────────────────────────────────────────────────────────────────

pub fn estimate_bpm(mono: &[f32], sample_rate: u32) -> Option<f32> {
    let ac = autocorrelation(mono, sample_rate)?;
    tempo_from_windows(&[ac], sample_rate)
}

struct Onsets {
    full: Vec<f32>,
    low: Vec<f32>,
    fps: f64,
    lead_secs: f64,
}

fn hop_size(sample_rate: u32) -> usize {
    (sample_rate as f64 / FRAMES_PER_SEC).round() as usize
}

/// Спектральный поток по лог-полосам: ловит атаки в каждой полосе отдельно,
/// поэтому громкий бас или пэд не маскируют удары.
fn compute_onsets(mono: &[f32], sample_rate: u32) -> Option<Onsets> {
    if sample_rate < 8000 || mono.len() < sample_rate as usize / 2 {
        return None;
    }
    let hop = hop_size(sample_rate);
    let size = ((sample_rate as f64 * FFT_SECS) as usize).next_power_of_two();
    if mono.len() < size + hop * 64 {
        return None;
    }

    let hz_per_bin = sample_rate as f64 / size as f64;
    let hi = BAND_HI_HZ.min(sample_rate as f64 * 0.45);
    let mut edges: Vec<usize> = Vec::new();
    let mut f = BAND_LO_HZ;
    while f < hi {
        let bin = ((f / hz_per_bin).round() as usize).max(1);
        if edges.last() != Some(&bin) {
            edges.push(bin);
        }
        f *= 2f64.powf(1.0 / BANDS_PER_OCTAVE);
    }
    let n_bands = edges.len() - 1;

    let window: Vec<f32> = (0..size)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos())
        .collect();
    let twiddles: Vec<(f32, f32)> = (0..size / 2)
        .map(|i| {
            let a = -std::f32::consts::TAU * i as f32 / size as f32;
            (a.cos(), a.sin())
        })
        .collect();

    let frames = (mono.len() - size) / hop + 1;
    let mut full = vec![0.0f32; frames];
    let mut low = vec![0.0f32; frames];
    let mut history: Vec<Vec<f32>> = Vec::with_capacity(frames);
    let mut buf = vec![(0.0f32, 0.0f32); size];

    for frame in 0..frames {
        let start = frame * hop;
        for (i, v) in buf.iter_mut().enumerate() {
            *v = (mono[start + i] * window[i], 0.0);
        }
        fft(&mut buf, &twiddles);

        let bands: Vec<f32> = (0..n_bands)
            .map(|b| {
                let range = &buf[edges[b]..edges[b + 1]];
                let mag: f32 = range.iter().map(|c| (c.0 * c.0 + c.1 * c.1).sqrt()).sum();
                (1.0 + LOG_GAIN * mag / (range.len() as f32 * size as f32 * 0.25)).ln()
            })
            .collect();

        if frame >= 2 {
            let prev = &history[frame - 2];
            for b in 0..n_bands {
                // максимум по соседним полосам гасит вибрато
                let reference = prev[b.saturating_sub(1)..(b + 2).min(n_bands)]
                    .iter()
                    .fold(0.0f32, |m, &v| m.max(v));
                let d = (bands[b] - reference).max(0.0);
                full[frame] += d;
                if (edges[b] as f64) * hz_per_bin < LOW_BAND_HZ {
                    low[frame] += d;
                }
            }
        }
        history.push(bands);
    }

    let fps = sample_rate as f64 / hop as f64;
    let radius = (fps * 0.25) as usize;
    let full = subtract_local_mean(&full, radius);
    let low = subtract_local_mean(&low, radius);
    if full.iter().all(|&v| v < 1e-6) {
        return None;
    }
    Some(Onsets {
        full,
        low,
        fps,
        lead_secs: FRAME_CENTER * size as f64 / sample_rate as f64,
    })
}

fn subtract_local_mean(x: &[f32], radius: usize) -> Vec<f32> {
    (0..x.len())
        .map(|i| {
            let lo = i.saturating_sub(radius);
            let hi = (i + radius + 1).min(x.len());
            let mean = x[lo..hi].iter().sum::<f32>() / (hi - lo) as f32;
            (x[i] - mean).max(0.0)
        })
        .collect()
}

/// Итеративный radix-2 FFT; длина буфера должна быть степенью двойки.
fn fft(buf: &mut [(f32, f32)], twiddles: &[(f32, f32)]) {
    let n = buf.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            buf.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let stride = n / len;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (wr, wi) = twiddles[k * stride];
                let (ar, ai) = buf[start + k];
                let (br, bi) = buf[start + k + len / 2];
                let (tr, ti) = (br * wr - bi * wi, br * wi + bi * wr);
                buf[start + k] = (ar + tr, ai + ti);
                buf[start + k + len / 2] = (ar - tr, ai - ti);
            }
        }
        len <<= 1;
    }
}

/// Нормированная автокорреляция onset-огибающей (ac[0] == 1).
fn autocorrelation(mono: &[f32], sample_rate: u32) -> Option<Vec<f32>> {
    let onsets = compute_onsets(mono, sample_rate)?;
    let mean = onsets.full.iter().sum::<f32>() / onsets.full.len() as f32;
    let x: Vec<f32> = onsets.full.iter().map(|v| v - mean).collect();
    let max_lag = ((MAX_LAG_SECS * onsets.fps) as usize).min(x.len() * 3 / 4);
    let mut ac: Vec<f32> = (0..=max_lag)
        .map(|lag| {
            let n = x.len() - lag;
            x[..n]
                .iter()
                .zip(&x[lag..])
                .map(|(a, b)| a * b)
                .sum::<f32>()
                / n as f32
        })
        .collect();
    let zero = ac[0];
    if zero <= 1e-12 {
        return None;
    }
    for v in &mut ac {
        *v /= zero;
    }
    Some(ac)
}

fn lerp(x: &[f32], pos: f64) -> f32 {
    let i = pos as usize;
    if i + 1 >= x.len() {
        return x.last().copied().unwrap_or(0.0);
    }
    let t = (pos - i as f64) as f32;
    x[i] * (1.0 - t) + x[i + 1] * t
}

/// «Гребёнка»: насколько сигнал повторяется через 1, 2, … `beats` долей.
fn comb(ac: &[f32], period: f64, beats: usize) -> f32 {
    let mut sum = 0.0f32;
    let mut n = 0usize;
    for k in 1..=beats {
        let lag = period * k as f64;
        if lag + 1.0 >= ac.len() as f64 {
            break;
        }
        sum += lerp(ac, lag);
        n += 1;
    }
    sum / n.max(1) as f32
}

fn tempo_from_windows(windows: &[Vec<f32>], sample_rate: u32) -> Option<f32> {
    if windows.is_empty() {
        return None;
    }
    let fps = sample_rate as f64 / hop_size(sample_rate) as f64;
    let score = |bpm: f32, beats: usize| -> f32 {
        let period = 60.0 * fps / bpm as f64;
        windows
            .iter()
            .map(|ac| comb(ac, period, beats))
            .sum::<f32>()
            / windows.len() as f32
    };

    // 1. Грубый поиск по всему диапазону с мягким предпочтением к ~130 BPM.
    let mut best = (f32::NEG_INFINITY, 0.0f32, 0.0f32);
    let steps = ((MAX_BPM - MIN_BPM) / COARSE_STEP) as usize;
    for i in 0..=steps {
        let bpm = MIN_BPM + i as f32 * COARSE_STEP;
        let raw = score(bpm, 4);
        let weighted = raw * tempo_prior(bpm);
        if weighted > best.0 {
            best = (weighted, bpm, raw);
        }
    }
    let (_, coarse, periodicity) = best;
    if periodicity < MIN_PERIODICITY {
        return None;
    }

    // 2. Уточнение по длинным лагам: до 16 долей дают точность в сотые BPM.
    let mut fine = (f32::NEG_INFINITY, coarse);
    for i in -75i32..=75 {
        let bpm = coarse + i as f32 * 0.02;
        let s = score(bpm, 16);
        if s > fine.0 {
            fine = (s, bpm);
        }
    }
    Some(snap_bpm(fine.1))
}

fn tempo_prior(bpm: f32) -> f32 {
    let z = (bpm / PRIOR_CENTER).log2() / PRIOR_OCTAVES;
    (-0.5 * z * z).exp()
}

fn snap_bpm(bpm: f32) -> f32 {
    let nearest = bpm.round();
    let snapped = if (bpm - nearest).abs() <= SNAP_INT_TOL {
        nearest
    } else {
        (bpm * 10.0).round() / 10.0
    };
    snapped.clamp(MIN_BPM, MAX_BPM)
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_clicks(sr: u32, bpm: f32, secs: f32) -> Vec<f32> {
        let n = (sr as f32 * secs) as usize;
        let period = (60.0 / bpm) * sr as f32;
        let mut mono = vec![0.0f32; n];
        let mut t = 0.0f32;
        while t < n as f32 {
            let i = t as usize;
            if i + 64 < n {
                for k in 0..64 {
                    let env = 1.0 - (k as f32 / 64.0);
                    mono[i + k] = env * env;
                }
            }
            t += period;
        }
        mono
    }

    #[test]
    fn detects_synthetic_120_bpm() {
        let sr = 44100u32;
        let mono = synth_clicks(sr, 120.0, 20.0);
        let est = estimate_bpm(&mono, sr).expect("bpm");
        assert!((est - 120.0).abs() < 1.0, "expected ~120, got {est}");
    }

    #[test]
    fn detects_synthetic_124_bpm() {
        let sr = 44100u32;
        let mono = synth_clicks(sr, 124.0, 25.0);
        let est = estimate_bpm(&mono, sr).expect("bpm");
        assert!((est - 124.0).abs() < 1.0, "expected ~124, got {est}");
    }

    #[test]
    fn prefers_160_over_80_for_fast_clicks() {
        let sr = 44100u32;
        let mono = synth_clicks(sr, 160.0, 25.0);
        let est = estimate_bpm(&mono, sr).expect("bpm");
        assert!(
            (est - 160.0).abs() < 3.0,
            "expected ~160 (not half), got {est}"
        );
    }

    #[test]
    fn silence_returns_none() {
        let sr = 44100u32;
        let mono = vec![0.0f32; sr as usize * 5];
        assert!(estimate_bpm(&mono, sr).is_none());
    }

    #[test]
    fn short_buffer_returns_none() {
        let sr = 44100u32;
        let mono = vec![0.1f32; 1000];
        assert!(estimate_bpm(&mono, sr).is_none());
    }

    #[test]
    fn low_sample_rate_returns_none() {
        let mono = synth_clicks(4000, 120.0, 10.0);
        assert!(estimate_bpm(&mono, 4000).is_none());
    }

    #[test]
    fn snap_prefers_integer() {
        assert_eq!(snap_bpm(123.8), 124.0);
        assert_eq!(snap_bpm(123.9), 124.0);
        assert_eq!(snap_bpm(122.2), 122.0);
        assert_eq!(snap_bpm(122.6), 122.6);
    }

    #[test]
    fn keeps_fractional_tempo() {
        let sr = 44100u32;
        let mono = synth_clicks(sr, 93.7, 30.0);
        let est = estimate_bpm(&mono, sr).expect("bpm");
        assert!((est - 93.7).abs() < 0.2, "expected ~93.7, got {est}");
    }

    #[test]
    fn finds_beat_offset() {
        let sr = 44100u32;
        let mut mono = vec![0.0f32; (sr as f32 * 0.2) as usize];
        mono.extend(synth_clicks(sr, 120.0, 30.0));
        let off = estimate_beat_offset(&mono, sr, 120.0).expect("offset");
        assert!((off - 0.2).abs() < 0.015, "expected ~0.2, got {off}");
    }

    #[test]
    fn window_starts_short_file() {
        let w = window_starts_secs(20.0);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn window_starts_long_file() {
        let w = window_starts_secs(200.0);
        assert_eq!(w.len(), 3);
        assert!(w[0] < w[1] && w[1] < w[2]);
    }
}
