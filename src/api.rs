use std::sync::OnceLock;

use axum::{
    body::Body,
    extract::{
        rejection::{JsonRejection, QueryRejection},
        Json, Query, Request,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use crate::downloader::{self, AudioFormat, MP3_OPTIONS, WAV_OPTIONS};

/// Files sit in memory on Cloud Run, and a longer WAV would exhaust the instance.
const WAV_MAX_SECONDS: u32 = 15 * 60;

/// Cloud Run rejects larger responses unless they are chunked, i.e. sent without a
/// `Content-Length`.
const MAX_SIZED_RESPONSE: u64 = 32 * 1024 * 1024;

/// yt-dlp's exit code when `--break-match-filters` rejects the video.
const YTDLP_REJECTED: i32 = 101;

/// Shared secret required on `/api/v1` requests. When unset the API is open,
/// which is only intended for local development.
fn api_key() -> Option<&'static String> {
    static API_KEY: OnceLock<Option<String>> = OnceLock::new();
    API_KEY
        .get_or_init(|| {
            std::env::var("API_KEY")
                .ok()
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty())
        })
        .as_ref()
}

pub fn api_key_is_configured() -> bool {
    api_key().is_some()
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    fn internal(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, code, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // Without this, failures only reach the client and the server log shows nothing.
        println!("❌ {} {}: {}", self.status.as_u16(), self.code, self.message);
        (
            self.status,
            Json(json!({ "error": self.code, "message": self.message })),
        )
            .into_response()
    }
}

#[derive(Deserialize)]
pub struct UrlRequest {
    pub url: String,
    /// "mp3" (default) or "wav".
    format: Option<String>,
    /// MP3 only, in kbps. Left out, yt-dlp picks a variable bitrate.
    bitrate: Option<u32>,
    /// WAV only, 16 by default.
    bit_depth: Option<u32>,
    /// WAV only, in Hz, 44100 by default.
    sample_rate: Option<u32>,
}

impl UrlRequest {
    fn audio_format(&self) -> Result<AudioFormat, ApiError> {
        let format = match self.format.as_deref().unwrap_or("mp3") {
            "mp3" => AudioFormat::Mp3 { kbps: self.bitrate },
            "wav" => AudioFormat::Wav {
                bits: self.bit_depth.unwrap_or(16),
                sample_rate: self.sample_rate.unwrap_or(44100),
            },
            _ => return Err(ApiError::bad_request("invalid_format", "Format must be mp3 or wav")),
        };

        if format == (AudioFormat::Mp3 { kbps: None })
            || MP3_OPTIONS.contains(&format)
            || WAV_OPTIONS.contains(&format)
        {
            Ok(format)
        } else {
            Err(ApiError::bad_request(
                "invalid_format",
                "MP3 bitrate must be 128, 192, 256 or 320; WAV must be 16 or 24-bit at 44100 or 48000 Hz",
            ))
        }
    }
}

#[derive(Deserialize)]
pub struct UrlQuery {
    pub url: String,
}

#[derive(Serialize)]
struct VideoInfo {
    id: String,
    title: String,
    duration_seconds: Option<u64>,
    thumbnail: Option<String>,
    uploader: Option<String>,
    webpage_url: Option<String>,
}

fn validate_youtube_url(url: &str) -> Result<String, ApiError> {
    let url = url.trim();

    if url.is_empty() {
        return Err(ApiError::bad_request(
            "missing_url",
            "A YouTube URL is required",
        ));
    }

    let normalized = match url.split_once("://") {
        Some(("http", _)) | Some(("https", _)) => url.to_string(),
        Some(_) => {
            return Err(ApiError::bad_request(
                "invalid_url",
                "URL must use http or https",
            ))
        }
        None => format!("https://{}", url),
    };

    let host = normalized
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""))
        .unwrap_or("")
        .trim_start_matches("www.")
        .trim_start_matches("m.");

    if !matches!(host, "youtube.com" | "youtu.be" | "music.youtube.com") {
        return Err(ApiError::bad_request(
            "invalid_url",
            "URL must be a youtube.com or youtu.be link",
        ));
    }

    Ok(normalized)
}

/// yt-dlp prints a wall of warnings before the real failure; keep the last
/// `ERROR:` line so clients get one actionable sentence.
pub fn condense_stderr(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .rev()
        .find(|line| line.contains("ERROR:"))
        .or_else(|| text.lines().rev().find(|line| !line.trim().is_empty()))
        .unwrap_or("yt-dlp failed without an error message")
        .trim();

    line.chars().take(500).collect()
}

/// Clients only get one line, but the cause is often in the warnings before it.
fn log_stderr(stderr: &[u8]) {
    eprintln!("yt-dlp failed:\n{}", String::from_utf8_lossy(stderr).trim());
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn require_api_key(request: Request, next: Next) -> Response {
    let Some(expected) = api_key() else {
        return next.run(request).await;
    };

    let headers = request.headers();
    let presented = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
        });

    match presented {
        Some(key) if constant_time_eq(key.as_bytes(), expected.as_bytes()) => {
            next.run(request).await
        }
        _ => ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Missing or invalid API key",
        )
        .into_response(),
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn info(params: Result<Query<UrlQuery>, QueryRejection>) -> Result<Json<VideoInfo>, ApiError> {
    let Query(params) = params.map_err(|e| {
        ApiError::bad_request("invalid_query", format!("Invalid query string: {}", e.body_text()))
    })?;
    let url = validate_youtube_url(&params.url)?;

    let output = tokio::task::spawn_blocking(move || {
        let args = downloader::build_ytdlp_info_args(&url);
        std::process::Command::new("yt-dlp").args(&args).output()
    })
    .await
    .map_err(|e| ApiError::internal("task_failed", e.to_string()))?
    .map_err(|e| ApiError::internal("ytdlp_unavailable", format!("Failed to run yt-dlp: {}", e)))?;

    if !output.status.success() {
        log_stderr(&output.stderr);
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "metadata_failed",
            condense_stderr(&output.stderr),
        ));
    }

    let raw: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| ApiError::internal("metadata_parse_failed", e.to_string()))?;

    Ok(Json(VideoInfo {
        id: raw["id"].as_str().unwrap_or_default().to_string(),
        title: raw["title"].as_str().unwrap_or_default().to_string(),
        duration_seconds: raw["duration"].as_f64().map(|d| d as u64),
        thumbnail: raw["thumbnail"].as_str().map(str::to_string),
        uploader: raw["uploader"].as_str().map(str::to_string),
        webpage_url: raw["webpage_url"].as_str().map(str::to_string),
    }))
}

/// Download the audio track and stream the resulting file back to the caller.
pub async fn download(
    payload: Result<Json<UrlRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(payload) = payload.map_err(|e| {
        ApiError::bad_request("invalid_body", format!("Invalid JSON body: {}", e.body_text()))
    })?;
    let url = validate_youtube_url(&payload.url)?;
    let format = payload.audio_format()?;

    let download_dir = format!("/tmp/yt_down_{}", Uuid::new_v4());
    std::fs::create_dir_all(&download_dir)
        .map_err(|e| ApiError::internal("workdir_failed", e.to_string()))?;

    let output_template = format!("{}/%(title)s.%(ext)s", download_dir);
    let work_dir = download_dir.clone();

    let found = tokio::task::spawn_blocking(move || -> Result<(String, String, u64), ApiError> {
        let mut command = std::process::Command::new("yt-dlp");
        command
            .arg("--no-playlist")
            .args(downloader::build_ytdlp_args(&url, &output_template, format));
        if matches!(format, AudioFormat::Wav { .. }) {
            command.args(["--break-match-filters", &format!("duration<=?{}", WAV_MAX_SECONDS)]);
            // Surround tracks would make the file three times larger.
            command.args(["-f", "ba[audio_channels<=?2]/ba/b"]);
        }
        let output = command
            .output()
            .map_err(|e| {
                ApiError::internal("ytdlp_unavailable", format!("Failed to run yt-dlp: {}", e))
            })?;

        if output.status.code() == Some(YTDLP_REJECTED) {
            return Err(ApiError::bad_request(
                "video_too_long",
                format!("WAV is limited to videos of {} minutes. Try MP3.", WAV_MAX_SECONDS / 60),
            ));
        }

        if !output.status.success() {
            log_stderr(&output.stderr);
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "download_failed",
                condense_stderr(&output.stderr),
            ));
        }

        let entries = std::fs::read_dir(&work_dir)
            .map_err(|e| ApiError::internal("workdir_failed", e.to_string()))?;

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == format.extension()) {
                let filename = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                return Ok((filename, path.to_string_lossy().into_owned(), size));
            }
        }

        Err(ApiError::internal(
            "file_missing",
            "Download completed but no audio file was produced",
        ))
    })
    .await
    .map_err(|e| ApiError::internal("task_failed", e.to_string()));

    let (filename, file_path, file_size) = match found {
        Ok(Ok(found)) => found,
        Ok(Err(e)) | Err(e) => {
            let _ = tokio::fs::remove_dir_all(&download_dir).await;
            return Err(e);
        }
    };

    let file = match tokio::fs::File::open(&file_path).await {
        Ok(file) => file,
        Err(e) => {
            let _ = tokio::fs::remove_dir_all(&download_dir).await;
            return Err(ApiError::internal("file_open_failed", e.to_string()));
        }
    };

    // On Linux, unlinking after open keeps the data readable until the fd closes
    let _ = tokio::fs::remove_dir_all(&download_dir).await;

    let content_type = match format {
        AudioFormat::Mp3 { .. } => "audio/mpeg",
        AudioFormat::Wav { .. } => "audio/wav",
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&content_disposition(&filename)).unwrap_or(
            HeaderValue::from_static("attachment"),
        ),
    );
    if file_size > 0 && file_size <= MAX_SIZED_RESPONSE {
        if let Ok(value) = HeaderValue::from_str(&file_size.to_string()) {
            headers.insert(header::CONTENT_LENGTH, value);
        }
    }

    let body = Body::from_stream(ReaderStream::new(file));
    Ok((StatusCode::OK, headers, body).into_response())
}

/// Build a `Content-Disposition` value with an ASCII fallback plus the
/// RFC 5987 encoded original filename.
fn content_disposition(filename: &str) -> String {
    let ascii: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded: String = filename
        .as_bytes()
        .iter()
        .map(|&b| {
            if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
                String::from(b as char)
            } else {
                format!("%{:02X}", b)
            }
        })
        .collect();

    format!(
        "attachment; filename=\"{}\"; filename*=UTF-8''{}",
        ascii, encoded
    )
}

/// Versioned JSON API consumed by external clients (e.g. the iOS app).
pub fn router() -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/info", get(info))
        .route("/download", post(download))
        .layer(middleware::from_fn(require_api_key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_common_youtube_urls() {
        for url in [
            "https://www.youtube.com/watch?v=abc",
            "http://youtu.be/abc",
            "https://music.youtube.com/watch?v=abc",
            "https://m.youtube.com/watch?v=abc",
            "  https://youtube.com/watch?v=abc  ",
        ] {
            assert!(validate_youtube_url(url).is_ok(), "rejected {}", url);
        }
    }

    #[test]
    fn adds_missing_scheme() {
        assert_eq!(
            validate_youtube_url("youtube.com/watch?v=abc").unwrap(),
            "https://youtube.com/watch?v=abc"
        );
    }

    #[test]
    fn rejects_non_youtube_hosts() {
        for url in [
            "",
            "https://evil.com/watch?v=youtube.com",
            "https://youtube.com.evil.com/watch",
            "file:///etc/passwd",
            "https://evil.com/?next=https://youtube.com",
        ] {
            assert!(validate_youtube_url(url).is_err(), "accepted {}", url);
        }
    }

    fn requested_format(body: &str) -> Result<AudioFormat, &'static str> {
        let request: UrlRequest = serde_json::from_str(body).unwrap();
        request.audio_format().map_err(|e| e.code)
    }

    #[test]
    fn format_defaults_keep_old_clients_working() {
        assert_eq!(requested_format(r#"{"url":"x"}"#), Ok(AudioFormat::Mp3 { kbps: None }));
        assert_eq!(
            requested_format(r#"{"url":"x","format":"wav"}"#),
            Ok(AudioFormat::Wav { bits: 16, sample_rate: 44100 })
        );
    }

    #[test]
    fn accepts_only_offered_qualities() {
        assert_eq!(
            requested_format(r#"{"url":"x","format":"mp3","bitrate":320}"#),
            Ok(AudioFormat::Mp3 { kbps: Some(320) })
        );
        assert_eq!(
            requested_format(r#"{"url":"x","format":"wav","bit_depth":24,"sample_rate":48000}"#),
            Ok(AudioFormat::Wav { bits: 24, sample_rate: 48000 })
        );
        for body in [
            r#"{"url":"x","format":"flac"}"#,
            r#"{"url":"x","bitrate":999}"#,
            r#"{"url":"x","format":"wav","bit_depth":32}"#,
            r#"{"url":"x","format":"wav","sample_rate":192000}"#,
        ] {
            assert_eq!(requested_format(body), Err("invalid_format"), "{}", body);
        }
    }

    #[test]
    fn condenses_to_last_error_line() {
        let stderr = b"WARNING: noise\nWARNING: more noise\nERROR: Video unavailable\n";
        assert_eq!(condense_stderr(stderr), "ERROR: Video unavailable");
    }
}
