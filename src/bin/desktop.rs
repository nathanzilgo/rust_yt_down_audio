// No console window behind the GUI on Windows.
#![windows_subsystem = "windows"]

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};

use eframe::egui;
use yt_down::api::condense_stderr;
use yt_down::downloader::{build_ytdlp_args, AudioFormat};

const MP3_OPTIONS: [AudioFormat; 4] = [
    AudioFormat::Mp3 { kbps: Some(320) },
    AudioFormat::Mp3 { kbps: Some(256) },
    AudioFormat::Mp3 { kbps: Some(192) },
    AudioFormat::Mp3 { kbps: Some(128) },
];

const WAV_OPTIONS: [AudioFormat; 4] = [
    AudioFormat::Wav { bits: 16, sample_rate: 44100 },
    AudioFormat::Wav { bits: 16, sample_rate: 48000 },
    AudioFormat::Wav { bits: 24, sample_rate: 44100 },
    AudioFormat::Wav { bits: 24, sample_rate: 48000 },
];

fn label(format: AudioFormat) -> String {
    match format {
        AudioFormat::Mp3 { kbps: Some(kbps) } => format!("{kbps} kbps"),
        AudioFormat::Mp3 { kbps: None } => "Default".to_string(),
        AudioFormat::Wav { bits, sample_rate } => {
            format!("{bits}-bit {} kHz", f64::from(sample_rate) / 1000.0)
        }
    }
}

/// Run yt-dlp to completion, reporting progress along the way. Returns the saved file.
fn download(
    url: &str,
    folder: &Path,
    format: AudioFormat,
    on_progress: impl Fn(f32),
) -> Result<PathBuf, String> {
    // The quality is part of the name because yt-dlp skips files that already exist,
    // so a second download in another quality would otherwise do nothing.
    let template = format!("%(title)s ({}).%(ext)s", label(format));

    let mut command = Command::new("yt-dlp");
    command
        .args(["--no-playlist", "--newline", "--progress", "--encoding", "utf-8"])
        .args(["--progress-template", "download:PROGRESS %(progress._percent_str)s"])
        .args(["--print", "after_move:SAVED %(filepath)s"])
        .arg("-P")
        .arg(folder)
        .args(build_ytdlp_args(url, &template, format))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command
        .spawn()
        .map_err(|e| format!("Could not run yt-dlp. Is it installed? ({e})"))?;

    // Drain stderr on its own thread, or yt-dlp blocks once the pipe fills up.
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let stderr = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer);
        buffer
    });

    let mut saved = None;
    let stdout = child.stdout.take().expect("stdout is piped");
    for line in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line);
        if let Some(percent) = line.strip_prefix("PROGRESS ") {
            if let Ok(percent) = percent.trim().trim_end_matches('%').parse::<f32>() {
                on_progress(percent / 100.0);
            }
        } else if let Some(path) = line.strip_prefix("SAVED ") {
            saved = Some(PathBuf::from(path.trim_end()));
        }
    }

    let status = child.wait().map_err(|e| e.to_string())?;
    let stderr = stderr.join().unwrap_or_default();
    match saved {
        Some(path) if status.success() => Ok(path),
        _ => Err(condense_stderr(&stderr)),
    }
}

fn open_folder(folder: &Path) {
    let opener = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = Command::new(opener).arg(folder).spawn();
}

enum Event {
    Progress(f32),
    Finished(Result<PathBuf, String>),
}

enum State {
    Idle,
    Downloading { progress: f32, events: Receiver<Event> },
    Finished(Result<PathBuf, String>),
}

struct App {
    url: String,
    folder: PathBuf,
    format: AudioFormat,
    state: State,
}

impl App {
    fn new() -> Self {
        Self {
            url: String::new(),
            folder: dirs::download_dir().unwrap_or_else(|| PathBuf::from(".")),
            format: MP3_OPTIONS[0],
            state: State::Idle,
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let (sender, events) = channel();
        let (url, folder, format) = (self.url.trim().to_string(), self.folder.clone(), self.format);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let send = |event| {
                let _ = sender.send(event);
                ctx.request_repaint();
            };
            let result = download(&url, &folder, format, |p| send(Event::Progress(p)));
            send(Event::Finished(result));
        });
        self.state = State::Downloading { progress: 0.0, events };
    }

    fn receive_events(&mut self) {
        let State::Downloading { progress, events } = &mut self.state else {
            return;
        };
        let mut finished = None;
        for event in events.try_iter() {
            match event {
                Event::Progress(p) => *progress = p,
                Event::Finished(result) => finished = Some(result),
            }
        }
        if let Some(result) = finished {
            self.state = State::Finished(result);
        }
    }

    fn options_ui(&mut self, ui: &mut egui::Ui) {
        let is_mp3 = matches!(self.format, AudioFormat::Mp3 { .. });
        ui.horizontal(|ui| {
            ui.label("Format");
            if ui.selectable_label(is_mp3, "MP3").clicked() && !is_mp3 {
                self.format = MP3_OPTIONS[0];
            }
            if ui.selectable_label(!is_mp3, "WAV").clicked() && is_mp3 {
                self.format = WAV_OPTIONS[0];
            }

            ui.add_space(16.0);
            ui.label("Quality");
            let options = if matches!(self.format, AudioFormat::Mp3 { .. }) {
                MP3_OPTIONS
            } else {
                WAV_OPTIONS
            };
            egui::ComboBox::from_id_salt("quality")
                .selected_text(label(self.format))
                .show_ui(ui, |ui| {
                    for option in options {
                        ui.selectable_value(&mut self.format, option, label(option));
                    }
                });
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Save to...").clicked() {
                if let Some(folder) = rfd::FileDialog::new().set_directory(&self.folder).pick_folder() {
                    self.folder = folder;
                }
            }
            ui.add(egui::Label::new(self.folder.display().to_string()).truncate());
        });
    }

    fn status_ui(&self, ui: &mut egui::Ui) {
        match &self.state {
            State::Idle => {}
            State::Downloading { progress, .. } => {
                let text = match progress {
                    p if *p >= 1.0 => "Converting...".to_string(),
                    p if *p > 0.0 => format!("Downloading {:.0}%", p * 100.0),
                    _ => "Starting...".to_string(),
                };
                ui.add(egui::ProgressBar::new(*progress).text(text).animate(true));
            }
            State::Finished(Ok(path)) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                ui.colored_label(egui::Color32::from_rgb(34, 197, 94), format!("Saved: {name}"));
                if ui.button("Open folder").clicked() {
                    open_folder(path.parent().unwrap_or(&self.folder));
                }
            }
            State::Finished(Err(message)) => {
                ui.colored_label(egui::Color32::from_rgb(239, 68, 68), message);
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.receive_events();
        let idle = !matches!(self.state, State::Downloading { .. });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.spacing_mut().button_padding = egui::vec2(12.0, 6.0);
            ui.spacing_mut().interact_size.y = 28.0;
            ui.heading("yt_down");
            ui.add_space(12.0);

            let mut submitted = false;
            ui.add_enabled_ui(idle, |ui| {
                let input = ui.add(
                    egui::TextEdit::singleline(&mut self.url)
                        .hint_text("https://www.youtube.com/watch?v=...")
                        .margin(egui::vec2(8.0, 8.0))
                        .desired_width(f32::INFINITY),
                );
                submitted = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                ui.add_space(8.0);
                self.options_ui(ui);
            });

            ui.add_space(12.0);
            let ready = idle && !self.url.trim().is_empty();
            let button = egui::Button::new(egui::RichText::new("Download").color(egui::Color32::WHITE))
                .fill(egui::Color32::from_rgb(139, 92, 246));
            let size = egui::vec2(ui.available_width(), 36.0);
            let clicked = ui.add_enabled_ui(ready, |ui| ui.add_sized(size, button).clicked()).inner;
            if clicked || (ready && submitted) {
                self.start(ui.ctx());
            }

            ui.add_space(12.0);
            self.status_ui(ui);
        });
    }
}

fn main() -> eframe::Result {
    // Apps opened from Finder don't get the shell's PATH, so Homebrew tools aren't found.
    #[cfg(target_os = "macos")]
    {
        let path = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("/opt/homebrew/bin:/usr/local/bin:{path}"));
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([520.0, 300.0])
            .with_min_inner_size([420.0, 280.0]),
        ..Default::default()
    };
    eframe::run_native(
        "yt_down",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_theme(egui::Theme::Dark);
            Ok(Box::new(App::new()))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs network, yt-dlp and ffmpeg: `cargo test --features desktop -- --ignored`
    #[test]
    #[ignore]
    fn downloads_every_format() {
        let folder = std::env::temp_dir().join(format!("yt_down_test_{}", std::process::id()));
        std::thread::scope(|scope| {
            for format in [MP3_OPTIONS[0], MP3_OPTIONS[3], WAV_OPTIONS[0], WAV_OPTIONS[3]] {
                let folder = folder.join(label(format));
                scope.spawn(move || {
                    let url = "https://www.youtube.com/watch?v=jNQXAC9IVRw";
                    let path = download(url, &folder, format, |_| {}).unwrap();
                    assert!(path.exists(), "missing {}", path.display());
                });
            }
        });
        std::fs::remove_dir_all(folder).unwrap();
    }
}
