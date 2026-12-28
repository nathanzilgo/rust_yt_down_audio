use std::path::Path;
use std::process::Command;

/// Resolve the `--cookies` / `--cookies-from-browser` arguments for the current
/// environment. Returns an empty vec when no cookie source is available.
pub fn cookie_args() -> Vec<String> {
    // 1. Check for YOUTUBE_COOKIES env var (useful for Cloud Run environment variables)
    if let Ok(cookies_content) = std::env::var("YOUTUBE_COOKIES") {
        let temp_cookies_path = "/tmp/env_cookies.txt";
        let _ = std::fs::write(temp_cookies_path, cookies_content);
        println!("Using cookies from YOUTUBE_COOKIES env var");
        return vec!["--cookies".to_string(), temp_cookies_path.to_string()];
    }

    // 1.5 Check for COOKIES_PATH env var (very useful for Kubernetes mounted secrets)
    // Copy to /tmp because yt-dlp tries to write back to the cookies file on exit,
    // and secret mounts (Cloud Run, K8s) are read-only, causing OSError [Errno 22].
    if let Ok(cookies_path) = std::env::var("COOKIES_PATH") {
        if Path::new(&cookies_path).exists() {
            let writable_path = "/tmp/cookies_rw.txt";
            return match std::fs::copy(&cookies_path, writable_path) {
                Ok(_) => {
                    println!("Copied cookies from {} to {} (writable)", cookies_path, writable_path);
                    vec!["--cookies".to_string(), writable_path.to_string()]
                }
                Err(e) => {
                    println!("Failed to copy cookies to writable path: {}, using original", e);
                    vec!["--cookies".to_string(), cookies_path]
                }
            };
        }
    }

    // 2. Check for cookie files in common locations (e.g. baked into Docker image)
    for candidate in ["/app/cookies.txt", "cookies.txt", "/cookies.txt"] {
        if Path::new(candidate).exists() {
            println!("Using cookies file: {}", candidate);
            return vec!["--cookies".to_string(), candidate.to_string()];
        }
    }

    // 3. Fallback to browser cookies (only works locally, not in Cloud Run)
    if cfg!(target_os = "windows") || std::env::var("BROWSER_COOKIES").is_ok() {
        println!("Using browser cookies");
        return vec!["--cookies-from-browser".to_string(), "firefox".to_string()];
    }

    Vec::new()
}

/// YouTube now requires a JS challenge solver for most formats. yt-dlp ships the
/// runtime hook but fetches the solver script on demand, so it has to be opted in
/// explicitly; without it downloads fail with `HTTP Error 403: Forbidden`.
/// Needs a JS runtime (deno) on PATH. Set `YTDLP_NO_REMOTE_COMPONENTS` to disable.
pub fn challenge_solver_args() -> Vec<String> {
    if std::env::var("YTDLP_NO_REMOTE_COMPONENTS").is_ok() {
        return Vec::new();
    }
    vec!["--remote-components".to_string(), "ejs:github".to_string()]
}

/// Build the yt-dlp argument list for downloading audio as MP3.
/// `output_template` controls where the file is saved (e.g. "%(title)s.%(ext)s").
pub fn build_ytdlp_args(url: &str, output_template: &str) -> Vec<String> {
    let mut args = vec![
        "-x".to_string(),
        "--audio-format".to_string(), "mp3".to_string(),
        "--extractor-args".to_string(), "youtube:player_client=default".to_string(),
        "-o".to_string(), output_template.to_string(),
    ];


    args.extend(challenge_solver_args());

    args.extend(cookie_args());
    args.push(url.to_string());
    args
}

/// Build the yt-dlp argument list for fetching video metadata as JSON,
/// without downloading any media.
pub fn build_ytdlp_info_args(url: &str) -> Vec<String> {
    let mut args = vec![
        "-J".to_string(),
        "--no-playlist".to_string(),
        "--skip-download".to_string(),
        "--extractor-args".to_string(), "youtube:player_client=default".to_string(),
    ];

    args.extend(challenge_solver_args());

    args.extend(cookie_args());
    args.push(url.to_string());
    args
}

/// Run yt-dlp with the given arguments. Returns Ok(()) on success.
pub fn run_ytdlp(args: &[String]) -> Result<(), String> {
    let status = Command::new("yt-dlp")
        .args(args)
        .status()
        .map_err(|e| format!("Failed to run yt-dlp: {}", e))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("Download failed with exit code: {:?}", status.code()))
    }
}
