use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use ureq::tls::{RootCerts, TlsConfig};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const YT_DLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const DENO_URL: &str =
    "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip";
const FFMPEG_URL: &str = "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";

/// (имя DLL без расширения, путь архива на un4seen.com/files/)
const BASS_LIBS: &[(&str, &str)] = &[
    ("bass", "bass24.zip"),
    ("bassalac", "bassalac24.zip"),
    ("bassape", "bassape24.zip"),
    ("bassflac", "bassflac24.zip"),
    ("basshls", "basshls24.zip"),
    ("bassmidi", "bassmidi24.zip"),
    ("bassmix", "bassmix24.zip"),
    ("bassopus", "bassopus24.zip"),
    ("basswasapi", "basswasapi24.zip"),
    ("basswma", "basswma24.zip"),
    ("basswv", "basswv24.zip"),
    ("bass_aac", "z/2/bass_aac24.zip"),
    ("bass_fx", "z/0/bass_fx24.zip"),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target = env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    if target.starts_with("x86_64") {
        if let Err(e) = fetch_binaries(&manifest_dir.join("src").join("bin"), &out_dir) {
            panic!("не удалось скачать бинарники: {e}");
        }
    } else {
        println!("cargo:warning=автозагрузка бинарников есть только для x86_64, цель: {target}");
    }

    embed_icon(&manifest_dir, &out_dir);
}

fn fetch_binaries(bin: &Path, tmp: &Path) -> Result<()> {
    let bass = bin.join("bass");
    fs::create_dir_all(&bass)?;

    let yt_dlp = bin.join("yt-dlp.exe");
    watch(&yt_dlp);
    if !yt_dlp.exists() {
        download(YT_DLP_URL, &yt_dlp)?;
    }

    fetch_zip(DENO_URL, tmp, &[("deno.exe", bin.join("deno.exe"))])?;

    let ffmpeg: Vec<_> = ["ffmpeg.exe", "ffplay.exe", "ffprobe.exe"]
        .iter()
        .map(|name| (format!("bin/{name}"), bin.join(name)))
        .collect();
    let ffmpeg: Vec<_> = ffmpeg
        .iter()
        .map(|(a, b)| (a.as_str(), b.clone()))
        .collect();
    fetch_zip(FFMPEG_URL, tmp, &ffmpeg)?;

    for (name, archive) in BASS_LIBS {
        let url = format!("https://www.un4seen.com/files/{archive}");
        let dll = format!("{name}.dll");
        // В архивах BASS 64-битные DLL лежат в папке x64.
        fetch_zip(&url, tmp, &[(&format!("x64/{dll}"), bass.join(&dll))])?;
    }

    Ok(())
}

/// Удалённый файл заставит Cargo снова запустить build.rs.
fn watch(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
}

/// Достаёт из архива нужные файлы. Ничего не качает, если все они уже на месте.
fn fetch_zip(url: &str, tmp: &Path, files: &[(&str, PathBuf)]) -> Result<()> {
    files.iter().for_each(|(_, dest)| watch(dest));
    if files.iter().all(|(_, dest)| dest.exists()) {
        return Ok(());
    }

    let zip_path = tmp.join("download.zip");
    download(url, &zip_path)?;
    let mut archive = zip::ZipArchive::new(File::open(&zip_path)?)?;

    for (wanted, dest) in files {
        let wanted = wanted.to_ascii_lowercase();
        let suffix = format!("/{wanted}");
        let entry = archive
            .file_names()
            .find(|name| {
                let name = name.replace('\\', "/").to_ascii_lowercase();
                // x64/... ищем только от корня, остальное может лежать глубже.
                name == wanted || (!wanted.starts_with("x64/") && name.ends_with(&suffix))
            })
            .map(str::to_owned)
            .ok_or_else(|| format!("в {url} нет файла {wanted}"))?;
        save(archive.by_name(&entry)?, dest)?;
    }

    fs::remove_file(zip_path)?;
    Ok(())
}

fn download(url: &str, dest: &Path) -> Result<()> {
    println!("cargo:warning=скачиваю {url}");
    // Сертификаты берём из системы: иначе антивирус или прокси, проверяющие HTTPS, ломают загрузку.
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder().tls_config(tls).build().into();
    let response = agent.get(url).call().map_err(|e| format!("{url}: {e}"))?;
    save(response.into_body().into_reader(), dest)
}

/// Пишет во временный файл и переименовывает, чтобы обрыв не оставил битый бинарник.
fn save(mut source: impl Read, dest: &Path) -> Result<()> {
    let part = dest.with_extension("part");
    io::copy(&mut source, &mut File::create(&part)?)?;
    fs::rename(part, dest)?;
    Ok(())
}

fn embed_icon(manifest_dir: &Path, out_dir: &Path) {
    let icon = manifest_dir.join("src").join("icons").join("icon.ico");
    watch(&icon);

    let rc_path = out_dir.join("muzeeka-icon.rc");
    let icon_rc = icon.to_string_lossy().replace('\\', "/");
    // Resource id 1 is what GPUI loads for the window class and the taskbar.
    fs::write(&rc_path, format!("1 ICON \"{icon_rc}\"\n")).unwrap();
    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
