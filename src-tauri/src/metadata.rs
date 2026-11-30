use crate::{
    douyin,
    models::{FormatOption, MediaKind, VideoMetadata},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    net::{Ipv4Addr, Ipv6Addr},
    path::PathBuf,
    process::Command,
};
use tauri::{AppHandle, Manager};
use url::{Host, Url};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformTarget {
    Official(&'static str),
    Experimental(String),
}

impl PlatformTarget {
    pub fn is_experimental(&self) -> bool {
        matches!(self, Self::Experimental(_))
    }
}

#[derive(Debug, Deserialize)]
struct RawMetadata {
    id: Option<String>,
    webpage_url: Option<String>,
    url: Option<String>,
    extractor_key: Option<String>,
    title: Option<String>,
    uploader: Option<String>,
    channel: Option<String>,
    duration: Option<f64>,
    thumbnail: Option<String>,
    formats: Option<Vec<RawFormat>>,
}

#[derive(Debug, Deserialize)]
struct RawFormat {
    format_id: Option<String>,
    ext: Option<String>,
    height: Option<u32>,
    resolution: Option<String>,
    format_note: Option<String>,
    vcodec: Option<String>,
    acodec: Option<String>,
    filesize: Option<u64>,
    filesize_approx: Option<u64>,
}

pub fn validate_url(value: &str) -> Result<PlatformTarget, String> {
    let parsed = Url::parse(value).map_err(|_| "链接格式不正确".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("仅支持 http/https 视频链接".to_owned());
    }
    if is_blocked_host(&parsed) {
        return Err("不支持本地或内网地址".to_owned());
    }
    let host = parsed
        .host_str()
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if let Some(platform) = platform_for_host(&host) {
        return Ok(PlatformTarget::Official(platform));
    }
    let display_host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    Ok(PlatformTarget::Experimental(display_host))
}

fn is_blocked_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => {
            let host = domain.trim_end_matches('.').to_ascii_lowercase();
            host.is_empty()
                || !host.contains('.')
                || host == "localhost"
                || host.ends_with(".localhost")
                || host.ends_with(".local")
                || host.ends_with(".internal")
        }
        Some(Host::Ipv4(ip)) => is_non_public_ipv4(ip),
        Some(Host::Ipv6(ip)) => is_non_public_ipv6(ip),
        None => true,
    }
}

fn is_non_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (a == 100 && (64..=127).contains(&b))
}

fn is_non_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_non_public_ipv4(mapped);
    }
    let segments = ip.segments();
    let is_unique_local = (segments[0] & 0xfe00) == 0xfc00;
    let is_unicast_link_local = (segments[0] & 0xffc0) == 0xfe80;
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_unique_local
        || is_unicast_link_local
}

fn platform_for_host(host: &str) -> Option<&'static str> {
    if host == "youtu.be" || host == "youtube.com" || host.ends_with(".youtube.com") {
        Some("YouTube")
    } else if host == "bilibili.com" || host.ends_with(".bilibili.com") || host == "b23.tv" {
        Some("Bilibili")
    } else if host == "douyin.com"
        || host.ends_with(".douyin.com")
        || host == "iesdouyin.com"
        || host.ends_with(".iesdouyin.com")
    {
        // Includes common share URLs such as v.douyin.com and iesdouyin.com.
        Some("Douyin")
    } else if host == "tiktok.com" || host.ends_with(".tiktok.com") {
        // Includes common short/mobile URLs such as vm.tiktok.com and m.tiktok.com.
        Some("TikTok")
    } else {
        None
    }
}

pub fn parse(app: &AppHandle, url: &str) -> Result<VideoMetadata, String> {
    let target = validate_url(url)?;
    // Douyin's web-detail API is currently much less stable than its public
    // share page. Keep yt-dlp for every other platform, but use the native
    // anonymous-session resolver for Douyin before a download task is queued.
    if target == PlatformTarget::Official("Douyin") {
        return douyin::parse(url);
    }
    let mut command = yt_dlp_command(app);
    command.args([
        "--dump-single-json",
        "--no-playlist",
        "--skip-download",
        "--no-warnings",
    ]);
    if target.is_experimental() {
        command.args(["--socket-timeout", "15"]);
    }
    if let Some(runtime) = deno_binary(app) {
        command
            .arg("--js-runtimes")
            .arg(format!("deno:{}", runtime.to_string_lossy()));
    }
    let output = command
        .args(["--", url])
        .output()
        .map_err(|error| format!("无法启动 yt-dlp：{error}"))?;
    if !output.status.success() {
        return Err(clean_error(
            &String::from_utf8_lossy(&output.stderr),
            target.is_experimental(),
        ));
    }
    let raw: RawMetadata = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("无法读取视频信息：{error}"))?;
    let formats = if target.is_experimental() {
        experimental_formats(&raw)?
    } else {
        official_formats(raw.formats.unwrap_or_default())?
    };
    let platform = match &target {
        PlatformTarget::Official(name) => (*name).to_owned(),
        PlatformTarget::Experimental(host) => {
            experimental_platform_name(raw.extractor_key.as_deref(), host)
        }
    };
    Ok(VideoMetadata {
        id: raw.id.unwrap_or_default(),
        url: raw.webpage_url.unwrap_or_else(|| url.to_owned()),
        platform,
        experimental: target.is_experimental(),
        title: raw.title.unwrap_or_else(|| "未命名视频".to_owned()),
        author: raw.uploader.or(raw.channel).unwrap_or_default(),
        duration: raw.duration,
        thumbnail: raw
            .thumbnail
            .map(|url| url.replacen("http://", "https://", 1)),
        formats,
    })
}

fn official_formats(raw_formats: Vec<RawFormat>) -> Result<Vec<FormatOption>, String> {
    let mut by_height: BTreeMap<u32, (String, String, Option<u64>)> = BTreeMap::new();
    for format in raw_formats {
        let Some(height) = format.height else {
            continue;
        };
        if format.vcodec.as_deref() == Some("none") {
            continue;
        }
        let id = format.format_id.unwrap_or_else(|| "bestvideo".to_owned());
        let ext = format.ext.unwrap_or_else(|| "mp4".to_owned());
        let size = format.filesize.or(format.filesize_approx);
        let replace = by_height
            .get(&height)
            .is_none_or(|existing| existing.2.unwrap_or(0) < size.unwrap_or(0));
        if replace {
            by_height.insert(height, (id, ext, size));
        }
    }
    let mut formats: Vec<FormatOption> = by_height
        .into_iter()
        .rev()
        .map(|(height, (id, ext, filesize))| FormatOption {
            id,
            label: format!("{height}p"),
            height: Some(height),
            extension: ext,
            filesize,
            kind: MediaKind::Video,
        })
        .collect();
    formats.truncate(6);
    formats.push(FormatOption {
        id: "bestaudio".to_owned(),
        label: "最佳音质".to_owned(),
        height: None,
        extension: "m4a".to_owned(),
        filesize: None,
        kind: MediaKind::Audio,
    });
    if formats.len() == 1 {
        return Err("没有找到可下载的视频格式".to_owned());
    }
    Ok(formats)
}

fn experimental_formats(raw: &RawMetadata) -> Result<Vec<FormatOption>, String> {
    let raw_formats = raw.formats.as_deref().unwrap_or_default();
    let mut by_height: BTreeMap<u32, (String, String, Option<u64>)> = BTreeMap::new();
    let mut extra_videos: Vec<FormatOption> = Vec::new();
    let mut seen_labels: HashSet<String> = HashSet::new();
    let mut has_video = false;
    let mut has_audio = false;

    for format in raw_formats {
        if format.ext.as_deref() == Some("mhtml") {
            continue;
        }
        let vcodec_none = format.vcodec.as_deref() == Some("none");
        let acodec_none = format.acodec.as_deref() == Some("none");
        if vcodec_none && acodec_none {
            continue;
        }
        if !acodec_none {
            has_audio = true;
        }
        if vcodec_none {
            continue;
        }
        has_video = true;

        let Some(id) = format
            .format_id
            .as_deref()
            .map(str::trim)
            .filter(|id| is_safe_yt_dlp_format_id(id))
        else {
            continue;
        };
        let ext = format.ext.clone().unwrap_or_else(|| "mp4".to_owned());
        let size = format.filesize.or(format.filesize_approx);

        if let Some(height) = format.height.filter(|height| *height > 0) {
            let replace = by_height
                .get(&height)
                .is_none_or(|existing| existing.2.unwrap_or(0) < size.unwrap_or(0));
            if replace {
                by_height.insert(height, (id.to_owned(), ext, size));
            }
        } else {
            let label = fallback_format_label(format, id, &ext);
            if seen_labels.insert(label.clone()) {
                extra_videos.push(FormatOption {
                    id: id.to_owned(),
                    label,
                    height: None,
                    extension: ext,
                    filesize: size,
                    kind: MediaKind::Video,
                });
            }
        }
    }

    if raw_formats.is_empty() && raw.url.as_deref().is_some_and(|value| !value.is_empty()) {
        has_video = true;
        has_audio = true;
    }

    let mut concrete_videos: Vec<FormatOption> = by_height
        .into_iter()
        .rev()
        .map(|(height, (id, ext, filesize))| FormatOption {
            id,
            label: format!("{height}p"),
            height: Some(height),
            extension: ext,
            filesize,
            kind: MediaKind::Video,
        })
        .collect();
    if concrete_videos.len() < 6 {
        let remaining = 6 - concrete_videos.len();
        concrete_videos.extend(extra_videos.into_iter().take(remaining));
    } else {
        concrete_videos.truncate(6);
    }

    let mut formats = Vec::new();
    if has_video {
        formats.push(FormatOption {
            id: "generic:best".to_owned(),
            label: "最佳画质（自动）".to_owned(),
            height: None,
            extension: "mp4".to_owned(),
            filesize: None,
            kind: MediaKind::Video,
        });
        formats.extend(concrete_videos);
    }
    if has_video || has_audio {
        formats.push(FormatOption {
            id: "bestaudio".to_owned(),
            label: "最佳音质".to_owned(),
            height: None,
            extension: "m4a".to_owned(),
            filesize: None,
            kind: MediaKind::Audio,
        });
    }
    if formats.is_empty() {
        return Err("未在该页面找到可下载的公开音视频，该网站可能暂不支持或需要登录".to_owned());
    }
    Ok(formats)
}

fn fallback_format_label(format: &RawFormat, id: &str, ext: &str) -> String {
    if let Some(note) = format
        .format_note
        .as_deref()
        .map(str::trim)
        .filter(|note| !note.is_empty() && note.chars().count() <= 20)
    {
        return note.to_owned();
    }
    if let Some(resolution) = format
        .resolution
        .as_deref()
        .map(str::trim)
        .filter(|value| {
            !value.is_empty()
                && !value.eq_ignore_ascii_case("audio only")
                && !value.eq_ignore_ascii_case("unknown")
        })
    {
        return resolution.to_owned();
    }
    format!("{} ({id})", ext.to_ascii_uppercase())
}

fn experimental_platform_name(extractor_key: Option<&str>, fallback_host: &str) -> String {
    match extractor_key.map(str::trim) {
        Some(key) if !key.is_empty() && !key.eq_ignore_ascii_case("generic") => key.to_owned(),
        _ => fallback_host.to_owned(),
    }
}

pub fn is_safe_yt_dlp_format_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+_-".contains(c))
}

pub fn is_douyin_url(value: &str) -> bool {
    matches!(validate_url(value), Ok(PlatformTarget::Official("Douyin")))
}

pub fn is_official_url(value: &str) -> bool {
    matches!(validate_url(value), Ok(PlatformTarget::Official(_)))
}

pub fn yt_dlp_binary(app: &AppHandle) -> OsString {
    if let Some(value) = std::env::var_os("YTHARBOR_YTDLP") {
        return value;
    }
    let exe = if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    let mut candidates = Vec::<PathBuf>::new();
    if let Ok(dir) = app.path().resource_dir() {
        candidates.push(dir.join(exe));
        candidates.push(dir.join("binaries").join(exe));
    }
    if let Ok(current) = std::env::current_exe() {
        if let Some(dir) = current.parent() {
            candidates.push(dir.join(exe));
        }
    }
    let source_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("binaries");
    candidates.push(source_dir.join(exe));
    if let Some(triple) = current_target_triple() {
        let source_name = if cfg!(windows) {
            format!("yt-dlp-{triple}.exe")
        } else {
            format!("yt-dlp-{triple}")
        };
        candidates.push(source_dir.join(source_name));
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .map(Into::into)
        .unwrap_or_else(|| OsString::from(exe))
}

/// Creates a yt-dlp process without a visible console window on Windows.
///
/// yt-dlp is a console executable. A GUI-subsystem Tauri app would otherwise
/// cause Windows to create a new terminal each time it parses or downloads.
pub fn yt_dlp_command(app: &AppHandle) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = Command::new(yt_dlp_binary(app));
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }

    #[cfg(not(windows))]
    {
        Command::new(yt_dlp_binary(app))
    }
}

fn current_target_triple() -> Option<String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => return None,
    };
    let suffix = match std::env::consts::OS {
        "windows" => "pc-windows-msvc",
        "linux" => "unknown-linux-gnu",
        "macos" => "apple-darwin",
        _ => return None,
    };
    Some(format!("{arch}-{suffix}"))
}

pub fn ffmpeg_directory(app: &AppHandle) -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("YTHARBOR_FFMPEG_DIR") {
        return Some(value.into());
    }
    let exe = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let mut candidates = Vec::new();
    if let Ok(dir) = app.path().resource_dir() {
        candidates.push(dir.join("ffmpeg"));
        candidates.push(dir.join("resources").join("ffmpeg"));
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("ffmpeg"),
    );
    candidates.into_iter().find(|path| path.join(exe).is_file())
}

pub fn deno_binary(app: &AppHandle) -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("YTHARBOR_DENO") {
        return Some(value.into());
    }
    let exe = if cfg!(windows) { "deno.exe" } else { "deno" };
    let mut candidates = Vec::new();
    if let Ok(dir) = app.path().resource_dir() {
        candidates.push(dir.join("deno").join(exe));
        candidates.push(dir.join("resources").join("deno").join(exe));
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("deno")
            .join(exe),
    );
    candidates.into_iter().find(|path| path.is_file())
}

fn clean_error(stderr: &str, experimental: bool) -> String {
    let useful = stderr
        .lines()
        .rev()
        .find(|line| line.contains("ERROR:"))
        .unwrap_or(stderr)
        .trim();
    if useful.is_empty() {
        if experimental {
            "暂不支持该网站或无法提取公开视频，请检查链接、网络或登录限制".to_owned()
        } else {
            "视频解析失败，请检查链接或网络连接".to_owned()
        }
    } else {
        useful.trim_start_matches("ERROR:").trim().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        experimental_formats, experimental_platform_name, validate_url, PlatformTarget, RawFormat,
        RawMetadata,
    };
    use crate::models::MediaKind;

    fn raw_metadata(formats: Option<Vec<RawFormat>>, url: Option<&str>) -> RawMetadata {
        RawMetadata {
            id: Some("abc123".to_owned()),
            webpage_url: Some("https://vimeo.com/123456".to_owned()),
            url: url.map(str::to_owned),
            extractor_key: Some("Vimeo".to_owned()),
            title: Some("Sample".to_owned()),
            uploader: None,
            channel: None,
            duration: Some(30.0),
            thumbnail: None,
            formats,
        }
    }

    #[test]
    fn accepts_official_platform_urls() {
        for (url, platform) in [
            ("https://www.youtube.com/watch?v=example", "YouTube"),
            ("https://b23.tv/example", "Bilibili"),
            ("https://v.douyin.com/example/", "Douyin"),
            ("https://www.iesdouyin.com/share/video/example/", "Douyin"),
            ("https://vm.tiktok.com/example/", "TikTok"),
            ("https://www.tiktok.com/@creator/video/example", "TikTok"),
        ] {
            assert_eq!(validate_url(url).unwrap(), PlatformTarget::Official(platform));
        }
    }

    #[test]
    fn routes_other_public_hosts_to_experimental_support() {
        assert_eq!(
            validate_url("https://notdouyin.com/video/example").unwrap(),
            PlatformTarget::Experimental("notdouyin.com".to_owned())
        );
        assert_eq!(
            validate_url("https://www.vimeo.com/123456").unwrap(),
            PlatformTarget::Experimental("vimeo.com".to_owned())
        );
    }

    #[test]
    fn rejects_local_private_or_invalid_urls() {
        for bad in [
            "ftp://example.com/video.mp4",
            "http://localhost:8080/video",
            "http://127.0.0.1/video",
            "http://192.168.1.10/video",
            "http://10.0.0.1/video",
            "http://[::1]/video",
            "http://intranet/video",
        ] {
            assert!(validate_url(bad).is_err(), "expected rejection for {bad}");
        }
    }

    #[test]
    fn builds_experimental_formats_with_auto_best_and_extracted_options() {
        let raw = raw_metadata(
            Some(vec![
                RawFormat {
                    format_id: Some("hls-720".to_owned()),
                    ext: Some("mp4".to_owned()),
                    height: Some(720),
                    resolution: None,
                    format_note: None,
                    vcodec: Some("avc1".to_owned()),
                    acodec: Some("mp4a".to_owned()),
                    filesize: Some(5_000_000),
                    filesize_approx: None,
                },
                RawFormat {
                    format_id: Some("hls-1080".to_owned()),
                    ext: Some("mp4".to_owned()),
                    height: Some(1080),
                    resolution: None,
                    format_note: None,
                    vcodec: Some("avc1".to_owned()),
                    acodec: Some("none".to_owned()),
                    filesize: Some(10_000_000),
                    filesize_approx: None,
                },
                RawFormat {
                    format_id: Some("direct-sd".to_owned()),
                    ext: Some("mp4".to_owned()),
                    height: None,
                    resolution: None,
                    format_note: Some("SD".to_owned()),
                    vcodec: Some("h264".to_owned()),
                    acodec: Some("aac".to_owned()),
                    filesize: None,
                    filesize_approx: None,
                },
            ]),
            None,
        );

        let formats = experimental_formats(&raw).expect("formats should be extracted");
        assert_eq!(formats[0].id, "generic:best");
        assert_eq!(formats[0].label, "最佳画质（自动）");
        assert_eq!(formats[1].id, "hls-1080");
        assert_eq!(formats[1].label, "1080p");
        assert_eq!(formats[2].id, "hls-720");
        assert_eq!(formats[2].label, "720p");
        assert_eq!(formats[3].id, "direct-sd");
        assert_eq!(formats[3].label, "SD");
        assert_eq!(formats.last().unwrap().kind, MediaKind::Audio);
    }

    #[test]
    fn supports_direct_url_and_audio_only_experimental_pages() {
        let direct = raw_metadata(None, Some("https://cdn.example.com/clip.mp4"));
        let direct_formats = experimental_formats(&direct).expect("direct URL should work");
        assert_eq!(direct_formats[0].id, "generic:best");
        assert_eq!(direct_formats[1].kind, MediaKind::Audio);

        let audio_only = raw_metadata(
            Some(vec![RawFormat {
                format_id: Some("mp3-128".to_owned()),
                ext: Some("mp3".to_owned()),
                height: None,
                resolution: Some("audio only".to_owned()),
                format_note: None,
                vcodec: Some("none".to_owned()),
                acodec: Some("mp3".to_owned()),
                filesize: Some(2_000_000),
                filesize_approx: None,
            }]),
            None,
        );
        let audio_formats = experimental_formats(&audio_only).expect("audio-only site should work");
        assert_eq!(audio_formats.len(), 1);
        assert_eq!(audio_formats[0].kind, MediaKind::Audio);
    }

    #[test]
    fn uses_domain_when_extractor_is_generic() {
        assert_eq!(experimental_platform_name(Some("Vimeo"), "vimeo.com"), "Vimeo");
        assert_eq!(
            experimental_platform_name(Some("Generic"), "news.example.com"),
            "news.example.com"
        );
    }
}
