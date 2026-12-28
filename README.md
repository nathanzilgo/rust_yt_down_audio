# yt_down

A simple CLI tool to download YouTube audio as MP3, written in Rust. Uses [yt-dlp](https://github.com/yt-dlp/yt-dlp) under the hood.

Rust here is solely for learning purposes!

## Features

- Downloads YouTube videos as MP3 audio
- Desktop app and web page with MP3 or WAV output and a choice of audio quality
- Supports browser cookies for bot detection bypass
- Docker support for easy reproducibility
- Cross-platform (Windows, Linux, macOS)

## Prerequisites

- [yt-dlp](https://github.com/yt-dlp/yt-dlp)
- [ffmpeg](https://ffmpeg.org/)
- [deno](https://deno.land/) (for YouTube challenge solving)

### Windows

```powershell
winget install yt-dlp
```

### Linux/macOS

```bash
pip install yt-dlp
# or
brew install yt-dlp ffmpeg
```

## Installation

### Desktop app

| System | Download |
| --- | --- |
| Windows | [yt_down-windows-setup.exe](https://github.com/nathanzilgo/rust_yt_down_audio/releases/latest/download/yt_down-windows-setup.exe) |
| macOS | [yt_down-macos.dmg](https://github.com/nathanzilgo/rust_yt_down_audio/releases/latest/download/yt_down-macos.dmg) |

Neither is code signed, so the first launch shows a warning. The
[release notes](installer/release-notes.md) say how to get past it and how to install yt-dlp,
ffmpeg and deno. To publish a new version, push a `desktop-v<version>` tag.

### From Source

```bash
cd yt_down
cargo build --release
```

The binary will be at `target/release/yt_down`.

The desktop app is behind a feature flag so server builds don't compile the GUI:

```bash
cargo build --release --features desktop --bin yt_down_desktop
```

The binary will be at `target/release/yt_down_desktop`.

### Docker

```bash
cd yt_down
docker build -t yt_down .
```

## Usage

### Native

```bash
./yt_down
# Then paste a YouTube URL when prompted
```

### Desktop

Run `yt_down_desktop`, paste a link, then pick the format, quality and folder.

| Format | Quality |
| --- | --- |
| MP3 | 128, 192, 256 or 320 kbps |
| WAV | 16 or 24-bit, 44.1 or 48 kHz |

yt-dlp, ffmpeg and deno must be on PATH. On Windows it reads cookies from Firefox unless
there is a `cookies.txt` in the folder it is started from. YouTube audio is already
compressed, so WAV and high bitrates avoid further loss but don't add detail.

### Docker

The image defaults to the web server. For the CLI, override the entrypoint:

```bash
docker run -it --entrypoint yt_down --rm -v "$(pwd)/downloads:/downloads" yt_down
```

For the web server:

```bash
docker run -p 8080:8080 --rm yt_down
```

Then open http://localhost:8080.

### With Cookies (for bot detection)

If YouTube blocks downloads, you can provide cookies:

1. Export cookies from your browser using the "Get cookies.txt LOCALLY" extension
2. Run with cookies mounted:

```bash
docker run -it --entrypoint yt_down --rm -v "$(pwd)/downloads:/downloads" -v "$(pwd)/cookies.txt:/cookies.txt" yt_down
```

## Cloud Deployment (CI/CD)

### Secure Cookie Setup

Cookies contain authentication credentials and should **never be committed to git**. Instead, use Google Cloud Secret Manager:

1. **Store cookies as a secret:**
   ```bash
   gcloud secrets create youtube-cookies --data-file=cookies.txt
   ```

2. **Grant Cloud Build access to the secret:**
   ```bash
   gcloud projects add-iam-policy-binding $PROJECT_ID \
     --member=serviceAccount:$PROJECT_NUMBER@cloudbuild.gserviceaccount.com \
     --role=roles/secretmanager.secretAccessor
   ```

### API Key Setup

The deploy configs mount the `yt-down-api-key` secret as `API_KEY`, so it must exist before
the first deploy. Create it and let the service account read it:

```bash
printf '%s' "$(openssl rand -hex 32)" | gcloud secrets create yt-down-api-key --data-file=-
gcloud secrets add-iam-policy-binding yt-down-api-key \
  --member=serviceAccount:yt-down-sa@$PROJECT_ID.iam.gserviceaccount.com \
  --role=roles/secretmanager.secretAccessor
```

To read the key later:

```bash
gcloud secrets versions access latest --secret=yt-down-api-key
```

The Kubernetes manifests don't set it. Add an `API_KEY` env entry to `k8s/deployment.yaml`
that reads the `api-key` field of a `yt-down-api-key` secret.

### Deploy via Cloud Build

```bash
gcloud builds submit --config cloudbuild.yaml
```

### Setup GitHub Integration (Optional)

Create a Cloud Build trigger for automatic deployment on push:

```bash
gcloud builds triggers create github \
  --repo-name=yt_down \
  --repo-owner=YOUR_GITHUB_USERNAME \
  --branch-pattern=main \
  --build-config=cloudbuild.yaml
```

## HTTP API

The web server exposes a versioned JSON API under `/api/v1`, intended for external
clients such as a native iOS app.

### Authentication

When the `API_KEY` environment variable is set on the server, as it is on Cloud Run, every
`/api/v1` request must present it as either header:

```
X-API-Key: <key>
Authorization: Bearer <key>
```

Requests without a valid key get `401`. If `API_KEY` is unset the API is open and the
server logs a warning at startup.

### Endpoints

#### `GET /api/v1/health`

```json
{ "status": "ok", "version": "0.2.5" }
```

#### `GET /api/v1/info?url=<youtube-url>`

Fetches metadata without downloading, so a client can preview before committing.

```json
{
  "id": "dQw4w9WgXcQ",
  "title": "Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)",
  "duration_seconds": 213,
  "thumbnail": "https://i.ytimg.com/vi/dQw4w9WgXcQ/maxresdefault.jpg",
  "uploader": "Rick Astley",
  "webpage_url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
}
```

#### `POST /api/v1/download`

Request body:

```json
{ "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ" }
```

Optional fields pick the format and quality. Without them the result is an MP3 with a
variable bitrate.

| Field | Applies to | Values |
| --- | --- | --- |
| `format` | | `mp3` (default) or `wav` |
| `bitrate` | MP3 | `128`, `192`, `256` or `320` (kbps) |
| `bit_depth` | WAV | `16` (default) or `24` |
| `sample_rate` | WAV | `44100` (default) or `48000` (Hz) |

```json
{ "url": "https://youtu.be/dQw4w9WgXcQ", "format": "wav", "bit_depth": 24, "sample_rate": 48000 }
```

WAV is limited to videos of 15 minutes, because the server keeps the file in memory.

Responds with the audio bytes (`Content-Type: audio/mpeg` or `audio/wav`), the title in
`Content-Disposition` (ASCII fallback plus RFC 5987 `filename*`), and `Content-Length`
for files up to 32 MiB. The request blocks until the conversion finishes, so give the client a
generous timeout — Cloud Run is configured with a 600s request timeout.

### Errors

All failures return JSON with a stable machine-readable `error` code:

```json
{ "error": "download_failed", "message": "ERROR: Video unavailable" }
```

| Code | Status | Meaning |
| --- | --- | --- |
| `missing_url` | 400 | No URL supplied |
| `invalid_url` | 400 | Not a YouTube host |
| `invalid_body` | 400 | Request body is not valid JSON, or `url` is missing |
| `invalid_query` | 400 | Query string is missing `url` |
| `invalid_format` | 400 | Format or quality is not one of the offered values |
| `video_too_long` | 400 | WAV requested for a video over 15 minutes |
| `unauthorized` | 401 | Missing or wrong API key |
| `metadata_failed` | 502 | yt-dlp could not read the video |
| `download_failed` | 502 | yt-dlp could not download the video |
| `file_missing` | 500 | Download succeeded but produced no audio file |
| `ytdlp_unavailable` | 500 | yt-dlp is not installed or not runnable |

### Rate limiting (public `/download`)

The unauthenticated `/download` route used by the web UI spends the server's YouTube
cookies, so it is limited per client IP (default **5 per hour**, set `RATE_LIMIT_PER_HOUR`;
`0` disables). Over the limit it returns `429` with `error: "rate_limited"` and a
`Retry-After` header. `/api/v1` is not rate limited; it is gated by `API_KEY`.

The limiter is in-memory and per instance, so with Cloud Run autoscaling the effective
limit is the setting times the number of running instances. The client IP is the last
`X-Forwarded-For` entry (the one Cloud Run appends); when running without a proxy that
header can be spoofed.

### Scheduled rebuilds

`.github/workflows/deploy.yml` rebuilds and redeploys every Monday 05:00 UTC (and on manual
`workflow_dispatch`). The build passes the date as `YTDLP_REFRESH` so Docker's layer cache
doesn't keep an old yt-dlp. GitHub disables scheduled workflows after 60 days without repo
activity, so re-enable it in the Actions tab if it ever stops.

### Troubleshooting `download_failed` / HTTP 403

YouTube requires a JS challenge solver for most formats. yt-dlp ships the hook but
fetches the solver script on demand, so the server passes `--remote-components
ejs:github` and needs **deno on PATH**. Set `YTDLP_NO_REMOTE_COMPONENTS=1` to opt out
(downloads will likely 403).

A 403 that persists with the solver working almost always means **expired cookies** —
re-export `cookies.txt` and update the secret.

### Example

```bash
curl -H "X-API-Key: $API_KEY" \
  --get --data-urlencode "url=https://www.youtube.com/watch?v=dQw4w9WgXcQ" \
  https://<your-host>/api/v1/info

curl -H "X-API-Key: $API_KEY" -H "Content-Type: application/json" \
  -d '{"url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ"}' \
  -o song.mp3 https://<your-host>/api/v1/download
```

### iOS notes

- `URLSession.downloadTask` is the right fit for `/api/v1/download`; set
  `timeoutIntervalForRequest` high enough to cover the conversion.
- Read the filename from the `Content-Disposition` header, preferring `filename*`.
- Keep the API key out of the app bundle where you can — proxying through your own
  backend is safer than shipping a shared secret in a binary.

## How It Works

1. Prompts for a YouTube URL
2. Extracts audio using yt-dlp
3. Converts to MP3 using ffmpeg
4. Saves with the video title as filename
