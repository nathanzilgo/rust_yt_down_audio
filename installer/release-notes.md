Desktop app: paste a YouTube link, pick MP3 or WAV and the quality, download.

**Windows:** run `yt_down-windows-setup.exe`, then open yt_down from the Start menu. If yt-dlp is missing, leave the last checkbox ticked to install it with ffmpeg and deno. SmartScreen may warn because the installer is not signed: choose **More info**, then **Run anyway**.

**macOS 11 or later (Apple silicon and Intel):** open `yt_down-macos.dmg` and drag yt_down to Applications. Then install the tools it needs:

```bash
brew install yt-dlp ffmpeg deno
```

The app is not signed by Apple, so the first launch is blocked: go to **System Settings > Privacy & Security** and choose **Open Anyway**.
