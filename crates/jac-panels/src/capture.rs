use crate::context::PanelContext;
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, Vec2,
};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use jac_core::config::jac_home_dir;
use jac_ui::theme::JacPalette;
use parking_lot::Mutex;
use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink};
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PEAK_BINS: usize = 180;
const STDERR_CAP: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SilenceThreshold {
    Tight,
    Normal,
    Loose,
}

impl SilenceThreshold {
    const ALL: &'static [SilenceThreshold] = &[
        SilenceThreshold::Tight,
        SilenceThreshold::Normal,
        SilenceThreshold::Loose,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Tight => "Tight (-30 dB)",
            Self::Normal => "Normal (-40 dB)",
            Self::Loose => "Loose (-50 dB)",
        }
    }

    fn rms_linear(self) -> f32 {
        match self {
            Self::Tight => 0.0316,
            Self::Normal => 0.0100,
            Self::Loose => 0.00316,
        }
    }
}

#[derive(Debug, Clone)]
struct CaptureItem {
    path: PathBuf,
    name: String,
    duration_sec: f32,
    sample_rate: u32,
    channels: u16,
    file_size_bytes: u64,
    peaks: Vec<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragHandle {
    None,
    In,
    Out,
}

struct CaptureAudio {
    _stream: OutputStream,
    handle: OutputStreamHandle,
    sink: Sink,
}

struct ActiveRecording {
    child: Child,
    output_path: PathBuf,
    started_at: Instant,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
}

enum CaptureBgEvent {
    FfmpegChecked(bool),
    ScanDone {
        items: Vec<CaptureItem>,
        select_path: Option<PathBuf>,
        status: Option<String>,
    },
    StopDone {
        output_path: PathBuf,
        valid: bool,
    },
    TrimDone {
        res: Result<String, String>,
    },
}

pub struct CapturePanel {
    captures: Vec<CaptureItem>,
    scanned: bool,
    scanning: bool,
    selected_path: Option<PathBuf>,

    // Recording state
    recording: Option<ActiveRecording>,
    stopping_recording: bool,
    ffmpeg_available: Option<bool>,
    ffmpeg_check_started: bool,
    ffmpeg_device: String,
    live_wave: Vec<f32>,

    // Trim & processing options
    silence_threshold: SilenceThreshold,
    normalize: bool,
    trim_in: f32,
    trim_out: f32,
    dragging_handle: DragHandle,
    processing_trim: bool,

    // Playback state (lazy rodio)
    audio: Option<CaptureAudio>,
    playing_path: Option<PathBuf>,
    is_playing: bool,
    play_started_at: Option<Instant>,
    play_paused_elapsed: Duration,

    // Inline rename & two-click delete confirmation
    renaming_path: Option<PathBuf>,
    rename_buf: String,
    confirm_delete_path: Option<(PathBuf, Instant)>,

    status_msg: String,
    bg_tx: Sender<CaptureBgEvent>,
    bg_rx: Receiver<CaptureBgEvent>,
}

impl Default for CapturePanel {
    fn default() -> Self {
        let (bg_tx, bg_rx) = unbounded();
        Self {
            captures: Vec::new(),
            scanned: false,
            scanning: false,
            selected_path: None,
            recording: None,
            stopping_recording: false,
            ffmpeg_available: None,
            ffmpeg_check_started: false,
            ffmpeg_device: "default".into(),
            live_wave: vec![0.08; 96],
            silence_threshold: SilenceThreshold::Normal,
            normalize: true,
            trim_in: 0.0,
            trim_out: 1.0,
            dragging_handle: DragHandle::None,
            processing_trim: false,
            audio: None,
            playing_path: None,
            is_playing: false,
            play_started_at: None,
            play_paused_elapsed: Duration::ZERO,
            renaming_path: None,
            rename_buf: String::new(),
            confirm_delete_path: None,
            status_msg: "Banana Slug ready. Record or select a WAV in ~/.jac/captures/.".into(),
            bg_tx,
            bg_rx,
        }
    }
}

impl Drop for CapturePanel {
    fn drop(&mut self) {
        if let Some(mut rec) = self.recording.take() {
            if let Some(mut stdin) = rec.child.stdin.take() {
                let _ = stdin.write_all(b"q\n");
                let _ = stdin.flush();
            }
            let _ = rec.child.kill();
            let _ = rec.child.wait();
        }
    }
}

impl CapturePanel {
    fn captures_dir() -> PathBuf {
        jac_home_dir().join("captures")
    }

    fn ensure_scanned(&mut self, egui_ctx: &egui::Context) {
        if !self.ffmpeg_check_started {
            self.ffmpeg_check_started = true;
            let tx = self.bg_tx.clone();
            let wake = egui_ctx.clone();
            std::thread::spawn(move || {
                let mut cmd = Command::new("ffmpeg");
                cmd.arg("-version")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    cmd.creation_flags(CREATE_NO_WINDOW);
                }
                let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
                let _ = tx.send(CaptureBgEvent::FfmpegChecked(ok));
                wake.request_repaint();
            });
        }
        if !self.scanned {
            self.rescan_async(egui_ctx, None, None);
        }
    }

    fn rescan_async(
        &mut self,
        egui_ctx: &egui::Context,
        select_path: Option<PathBuf>,
        status: Option<String>,
    ) {
        self.scanned = true;
        self.scanning = true;
        let dir = Self::captures_dir();
        let tx = self.bg_tx.clone();
        let wake = egui_ctx.clone();
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&dir);
            let mut items = Vec::new();
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    let is_wav = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.eq_ignore_ascii_case("wav"))
                        .unwrap_or(false);
                    if is_wav && p.is_file() {
                        if let Some(item) = inspect_wav(&p) {
                            items.push(item);
                        }
                    }
                }
            }
            items.sort_by(|a, b| b.name.cmp(&a.name));
            let _ = tx.send(CaptureBgEvent::ScanDone {
                items,
                select_path,
                status,
            });
            wake.request_repaint();
        });
    }

    fn poll_bg_events(&mut self, egui_ctx: &egui::Context) {
        while let Ok(ev) = self.bg_rx.try_recv() {
            match ev {
                CaptureBgEvent::FfmpegChecked(ok) => {
                    self.ffmpeg_available = Some(ok);
                }
                CaptureBgEvent::ScanDone {
                    items,
                    select_path,
                    status,
                } => {
                    self.scanning = false;
                    self.captures = items;
                    if let Some(sp) = select_path {
                        self.selected_path = Some(sp);
                        self.trim_in = 0.0;
                        self.trim_out = 1.0;
                    }
                    if let Some(st) = status {
                        self.status_msg = st;
                    }
                    // Keep selection valid
                    if let Some(sel) = &self.selected_path {
                        if !self.captures.iter().any(|c| &c.path == sel) {
                            self.selected_path = self.captures.first().map(|c| c.path.clone());
                            self.trim_in = 0.0;
                            self.trim_out = 1.0;
                        }
                    } else if let Some(first) = self.captures.first() {
                        self.selected_path = Some(first.path.clone());
                    }
                }
                CaptureBgEvent::StopDone { output_path, valid } => {
                    self.stopping_recording = false;
                    if valid {
                        let fname = output_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("capture.wav")
                            .to_string();
                        self.rescan_async(
                            egui_ctx,
                            Some(output_path),
                            Some(format!("Saved recording: {fname}")),
                        );
                    } else {
                        self.status_msg =
                            "Recording stopped with no audio frames (check ffmpeg WASAPI/dshow device name)."
                                .into();
                    }
                }
                CaptureBgEvent::TrimDone { res } => {
                    self.processing_trim = false;
                    match res {
                        Ok(msg) => {
                            self.trim_in = 0.0;
                            self.trim_out = 1.0;
                            self.rescan_async(egui_ctx, None, Some(msg));
                        }
                        Err(e) => {
                            self.status_msg = e;
                        }
                    }
                }
            }
        }
    }

    fn ensure_audio(&mut self) -> Result<&mut CaptureAudio, String> {
        if self.audio.is_none() {
            let (stream, handle) = OutputStream::try_default()
                .map_err(|e| format!("Audio output unavailable: {e}"))?;
            let sink = Sink::try_new(&handle)
                .map_err(|e| format!("Audio sink unavailable: {e}"))?;
            self.audio = Some(CaptureAudio {
                _stream: stream,
                handle,
                sink,
            });
        }
        Ok(self.audio.as_mut().expect("audio initialized"))
    }

    fn stop_playback(&mut self) {
        if let Some(eng) = &self.audio {
            eng.sink.stop();
        }
        self.is_playing = false;
        self.playing_path = None;
        self.play_started_at = None;
        self.play_paused_elapsed = Duration::ZERO;
    }

    fn toggle_play_item(&mut self, path: &Path) {
        // Same track -> pause/resume
        if self.playing_path.as_deref() == Some(path) {
            if let Some(eng) = &self.audio {
                if !eng.sink.empty() {
                    if self.is_playing {
                        eng.sink.pause();
                        if let Some(t0) = self.play_started_at.take() {
                            self.play_paused_elapsed += t0.elapsed();
                        }
                        self.is_playing = false;
                    } else {
                        eng.sink.play();
                        self.play_started_at = Some(Instant::now());
                        self.is_playing = true;
                    }
                    return;
                }
            }
        }

        // Start fresh playback of path
        let file = match File::open(path) {
            Ok(f) => f,
            Err(e) => {
                self.status_msg = format!("Cannot open WAV: {e}");
                return;
            }
        };
        let decoder = match Decoder::new(BufReader::new(file)) {
            Ok(d) => d,
            Err(e) => {
                self.status_msg = format!("WAV decode error: {e}");
                return;
            }
        };

        let eng = match self.ensure_audio() {
            Ok(e) => e,
            Err(e) => {
                self.status_msg = e;
                return;
            }
        };
        eng.sink.stop();
        match Sink::try_new(&eng.handle) {
            Ok(sink) => {
                sink.append(decoder);
                sink.play();
                eng.sink = sink;
                self.playing_path = Some(path.to_path_buf());
                self.selected_path = Some(path.to_path_buf());
                self.is_playing = true;
                self.play_paused_elapsed = Duration::ZERO;
                self.play_started_at = Some(Instant::now());
            }
            Err(e) => {
                self.status_msg = format!("Playback error: {e}");
            }
        }
    }

    fn playback_elapsed_sec(&self) -> f32 {
        let mut d = self.play_paused_elapsed;
        if self.is_playing {
            if let Some(t0) = self.play_started_at {
                d += t0.elapsed();
            }
        }
        d.as_secs_f32()
    }

    fn start_recording(&mut self) {
        if self.recording.is_some() || self.stopping_recording {
            return;
        }
        if self.ffmpeg_available == Some(false) {
            self.status_msg =
                "ffmpeg not found in PATH. Install ffmpeg for live WASAPI loopback capture (or Import WAV)."
                    .into();
            return;
        }
        let dir = Self::captures_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.status_msg = format!("Failed to create captures dir: {e}");
            return;
        }

        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let out_path = dir.join(format!("capture_{stamp}.wav"));

        let dev = self.ffmpeg_device.trim();
        let mut cmd = Command::new("ffmpeg");
        cmd.arg("-y");
        if dev.starts_with("audio=") {
            cmd.args(["-f", "dshow", "-i", dev]);
        } else {
            let target = if dev.is_empty() { "default" } else { dev };
            cmd.args(["-f", "wasapi", "-i", target]);
        }
        cmd.args(["-ac", "2", "-ar", "48000", "-c:a", "pcm_s16le"])
            .arg(&out_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        match cmd.spawn() {
            Ok(mut child) => {
                self.ffmpeg_available = Some(true);
                let stderr_tail = Arc::new(Mutex::new(Vec::<u8>::new()));
                if let Some(mut stderr) = child.stderr.take() {
                    let buf_ref = stderr_tail.clone();
                    std::thread::spawn(move || {
                        let mut chunk = [0u8; 1024];
                        loop {
                            match stderr.read(&mut chunk) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    let mut guard = buf_ref.lock();
                                    guard.extend_from_slice(&chunk[..n]);
                                    if guard.len() > STDERR_CAP {
                                        let excess = guard.len() - STDERR_CAP;
                                        guard.drain(0..excess);
                                    }
                                }
                            }
                        }
                    });
                }
                self.recording = Some(ActiveRecording {
                    child,
                    output_path: out_path.clone(),
                    started_at: Instant::now(),
                    stderr_tail,
                });
                self.status_msg = format!(
                    "Recording via ffmpeg -> {}",
                    out_path.file_name().and_then(|s| s.to_str()).unwrap_or("capture.wav")
                );
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    self.ffmpeg_available = Some(false);
                    self.status_msg =
                        "ffmpeg not found in PATH. Install ffmpeg for live WASAPI loopback capture (or Import WAV)."
                            .into();
                } else {
                    self.status_msg = format!("Failed to start ffmpeg capture: {e}");
                }
            }
        }
    }

    fn stop_recording(&mut self, egui_ctx: &egui::Context) {
        let Some(mut rec) = self.recording.take() else {
            return;
        };
        self.stopping_recording = true;
        self.status_msg = "Finalizing recording…".into();

        let tx = self.bg_tx.clone();
        let wake = egui_ctx.clone();
        std::thread::spawn(move || {
            // Politely tell ffmpeg to finalize the WAV header
            if let Some(mut stdin) = rec.child.stdin.take() {
                let _ = stdin.write_all(b"q\n");
                let _ = stdin.flush();
            }

            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = rec.child.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            let _ = rec.child.kill();
            let _ = rec.child.wait();

            let valid = rec
                .output_path
                .metadata()
                .map(|m| m.len() > 64)
                .unwrap_or(false);
            if !valid {
                let _ = std::fs::remove_file(&rec.output_path);
            }
            let _ = tx.send(CaptureBgEvent::StopDone {
                output_path: rec.output_path,
                valid,
            });
            wake.request_repaint();
        });
    }

    fn poll_recording_and_playback(&mut self) {
        // Check if ffmpeg exited unexpectedly (e.g. unsupported wasapi demuxer or bad device)
        let mut exited_early: Option<(PathBuf, String)> = None;
        if let Some(rec) = &mut self.recording {
            if let Ok(Some(status)) = rec.child.try_wait() {
                let err_snip = {
                    let guard = rec.stderr_tail.lock();
                    String::from_utf8_lossy(&guard).into_owned()
                };
                let last_line = err_snip
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("ffmpeg exited unexpectedly")
                    .to_string();
                exited_early = Some((
                    rec.output_path.clone(),
                    format!("Capture failed ({status}): {last_line}"),
                ));
            }
        }
        if let Some((path, msg)) = exited_early {
            self.recording = None;
            let _ = std::fs::remove_file(&path);
            self.status_msg = msg;
        }

        // Check playback completion
        if self.is_playing {
            let done = self.audio.as_ref().map(|a| a.sink.empty()).unwrap_or(true);
            if done {
                self.is_playing = false;
                self.play_started_at = None;
                self.play_paused_elapsed = Duration::ZERO;
            }
        }
    }

    fn auto_silence_trim(&mut self, path: &Path, egui_ctx: &egui::Context) {
        if self.processing_trim {
            return;
        }
        if self.playing_path.as_deref() == Some(path) {
            self.stop_playback();
        }
        self.processing_trim = true;
        self.status_msg = "Auto-trimming silence…".into();
        let path_owned = path.to_path_buf();
        let thresh = self.silence_threshold.rms_linear();
        let normalize = self.normalize;
        let tx = self.bg_tx.clone();
        let wake = egui_ctx.clone();
        std::thread::spawn(move || {
            let res = match trim_wav_silence(&path_owned, thresh, normalize) {
                Ok((orig_sec, new_sec)) => Ok(format!(
                    "Auto-trimmed {} ({:.2}s -> {:.2}s){}",
                    path_owned
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("WAV"),
                    orig_sec,
                    new_sec,
                    if normalize { " + normalized" } else { "" }
                )),
                Err(e) => Err(format!("Auto-trim failed: {e}")),
            };
            let _ = tx.send(CaptureBgEvent::TrimDone { res });
            wake.request_repaint();
        });
    }

    fn apply_manual_trim(&mut self, path: &Path, egui_ctx: &egui::Context) {
        if self.processing_trim {
            return;
        }
        if self.playing_path.as_deref() == Some(path) {
            self.stop_playback();
        }
        self.processing_trim = true;
        self.status_msg = "Applying manual trim…".into();
        let path_owned = path.to_path_buf();
        let start_frac = self.trim_in.clamp(0.0, 0.99);
        let end_frac = self.trim_out.clamp(start_frac + 0.01, 1.0);
        let normalize = self.normalize;
        let tx = self.bg_tx.clone();
        let wake = egui_ctx.clone();
        std::thread::spawn(move || {
            let res = match trim_wav_range(&path_owned, start_frac, end_frac, normalize) {
                Ok((orig_sec, new_sec)) => Ok(format!(
                    "Applied manual trim ({:.2}s -> {:.2}s){}",
                    orig_sec,
                    new_sec,
                    if normalize { " + normalized" } else { "" }
                )),
                Err(e) => Err(format!("Trim failed: {e}")),
            };
            let _ = tx.send(CaptureBgEvent::TrimDone { res });
            wake.request_repaint();
        });
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut PanelContext<'_>) {
        let egui_ctx = ui.ctx().clone();
        self.ensure_scanned(&egui_ctx);
        self.poll_bg_events(&egui_ctx);
        self.poll_recording_and_playback();
        if let Some((_, armed_at)) = &self.confirm_delete_path {
            if armed_at.elapsed() > Duration::from_secs(4) {
                self.confirm_delete_path = None;
            }
        }
        if self.recording.is_some() || self.is_playing {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }

        let pal = ctx.pal;

        // Top Banana Slug Header & Controls
        egui::TopBottomPanel::top("capture_top_bar")
            .frame(
                Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(Margin::symmetric(12, 8)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("BANANA SLUG").strong().size(13.0).color(pal.amber));
                    ui.label(RichText::new("Audio Capture").small().color(pal.dim));
                    ui.separator();

                    let is_rec = self.recording.is_some();
                    let rec_lbl = if self.stopping_recording {
                        "Finalizing…"
                    } else if is_rec {
                        "■ Stop Recording"
                    } else {
                        "● Record"
                    };
                    let rec_btn = egui::Button::new(
                        RichText::new(rec_lbl).strong().color(Color32::WHITE),
                    )
                    .fill(if is_rec { pal.error } else { Color32::from_rgb(205, 52, 68) })
                    .corner_radius(CornerRadius::same(7));
                    if ui.add_enabled(!self.stopping_recording, rec_btn).clicked() {
                        if is_rec {
                            self.stop_recording(&egui_ctx);
                        } else {
                            self.start_recording();
                        }
                    }

                    if let Some(rec) = &self.recording {
                        let secs = rec.started_at.elapsed().as_secs_f32();
                        ui.label(
                            RichText::new(format!("REC {:02}:{:04.1}", (secs as u32) / 60, secs % 60.0))
                                .monospace()
                                .strong()
                                .color(pal.error),
                        );
                    }

                    ui.separator();
                    ui.label(RichText::new("Device:").small().color(pal.dim));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.ffmpeg_device)
                            .desired_width(120.0)
                            .hint_text("default or audio=..."),
                    );

                    ui.separator();
                    ui.label(RichText::new("Silence:").small().color(pal.dim));
                    egui::ComboBox::from_id_salt("capture_silence_thresh")
                        .selected_text(self.silence_threshold.label())
                        .show_ui(ui, |ui| {
                            for &t in SilenceThreshold::ALL {
                                ui.selectable_value(&mut self.silence_threshold, t, t.label());
                            }
                        });

                    ui.checkbox(&mut self.normalize, "Normalize");

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(!self.scanning, egui::Button::new("Rescan")).clicked() {
                            self.rescan_async(&egui_ctx, None, None);
                        }
                        if ui.button("Import WAV").clicked() {
                            if let Some(src) = rfd::FileDialog::new()
                                .add_filter("WAV Audio", &["wav"])
                                .pick_file()
                            {
                                let dir = Self::captures_dir();
                                let _ = std::fs::create_dir_all(&dir);
                                if let Some(fname) = src.file_name() {
                                    let dst = dir.join(fname);
                                    match std::fs::copy(&src, &dst) {
                                        Ok(_) => {
                                            self.rescan_async(
                                                &egui_ctx,
                                                Some(dst),
                                                Some("Imported WAV into ~/.jac/captures/.".into()),
                                            );
                                        }
                                        Err(e) => self.status_msg = format!("Import failed: {e}"),
                                    }
                                }
                            }
                        }
                    });
                });
            });

        // Main content area
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.bg).inner_margin(Margin::symmetric(12, 10)))
            .show_inside(ui, |ui| {
                // Waveform & Interactive In/Out Trim Editor
                self.ui_waveform_editor(ui, pal);

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Recordings ({})", self.captures.len()))
                            .strong()
                            .color(pal.fg),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(&self.status_msg).small().color(pal.dim));
                    });
                });
                ui.add_space(4.0);

                // Recordings Card List
                self.ui_recordings_list(ui, pal);
            });
    }

    fn ui_waveform_editor(&mut self, ui: &mut egui::Ui, pal: &JacPalette) {
        let selected_item = self
            .selected_path
            .as_ref()
            .and_then(|p| self.captures.iter().find(|c| &c.path == p))
            .cloned();

        Frame::NONE
            .fill(pal.surface)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                let wave_h = 136.0;
                let (rect, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), wave_h), Sense::click_and_drag());
                let p = ui.painter_at(rect);
                let cr = CornerRadius::same(8);
                p.rect_filled(rect, cr, pal.chrome);
                p.rect_stroke(rect, cr, Stroke::new(1.0, pal.border), StrokeKind::Inside);

                let time = ui.ctx().input(|i| i.time) as f32;
                let inner = rect.shrink2(Vec2::new(8.0, 10.0));
                let mid_y = inner.center().y;
                p.line_segment(
                    [Pos2::new(inner.left(), mid_y), Pos2::new(inner.right(), mid_y)],
                    Stroke::new(1.0, pal.border),
                );

                if let Some(rec) = &self.recording {
                    // Live animated recording waveform
                    let n = self.live_wave.len();
                    let next_amp = (0.25
                        + 0.25 * (time * 5.7).sin().abs()
                        + 0.22 * (time * 13.1).cos().abs()
                        + 0.14 * (time * 2.3).sin().abs())
                    .clamp(0.06, 0.92);
                    self.live_wave.rotate_left(1);
                    if let Some(last) = self.live_wave.last_mut() {
                        *last = next_amp;
                    }
                    let bar_w = (inner.width() / n as f32).max(2.0);
                    for (i, &amp) in self.live_wave.iter().enumerate() {
                        let x = inner.left() + i as f32 * bar_w;
                        let h = amp * inner.height() * 0.46;
                        let br = Rect::from_min_max(
                            Pos2::new(x, mid_y - h),
                            Pos2::new((x + bar_w - 1.2).max(x + 1.0), mid_y + h),
                        );
                        p.rect_filled(br, CornerRadius::same(1), pal.error.gamma_multiply(0.85));
                    }
                    let secs = rec.started_at.elapsed().as_secs_f32();
                    p.text(
                        Pos2::new(rect.left() + 12.0, rect.top() + 10.0),
                        Align2::LEFT_TOP,
                        format!("● LIVE CAPTURE  {:02}:{:04.1}", (secs as u32) / 60, secs % 60.0),
                        FontId::monospace(12.0),
                        pal.error,
                    );
                    return;
                }

                let Some(item) = selected_item else {
                    p.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "No recording selected. Hit Record or Import WAV.",
                        FontId::proportional(12.5),
                        pal.dim,
                    );
                    return;
                };

                // Interactive In / Out draggable trim handles
                let in_x = inner.left() + self.trim_in * inner.width();
                let out_x = inner.left() + self.trim_out * inner.width();

                if resp.drag_started() {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let d_in = (pos.x - in_x).abs();
                        let d_out = (pos.x - out_x).abs();
                        if d_in <= 14.0 && d_in <= d_out {
                            self.dragging_handle = DragHandle::In;
                        } else if d_out <= 14.0 {
                            self.dragging_handle = DragHandle::Out;
                        } else {
                            self.dragging_handle = DragHandle::None;
                        }
                    }
                }
                if resp.dragged() && self.dragging_handle != DragHandle::None {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let frac = ((pos.x - inner.left()) / inner.width()).clamp(0.0, 1.0);
                        match self.dragging_handle {
                            DragHandle::In => self.trim_in = frac.min((self.trim_out - 0.02).max(0.0)),
                            DragHandle::Out => self.trim_out = frac.max((self.trim_in + 0.02).min(1.0)),
                            DragHandle::None => {}
                        }
                    }
                }
                if resp.drag_stopped() {
                    self.dragging_handle = DragHandle::None;
                }

                let in_x = inner.left() + self.trim_in * inner.width();
                let out_x = inner.left() + self.trim_out * inner.width();

                // Paint waveform peaks
                let peaks = &item.peaks;
                if !peaks.is_empty() {
                    let step = inner.width() / peaks.len() as f32;
                    for (i, &pk) in peaks.iter().enumerate() {
                        let frac = i as f32 / peaks.len() as f32;
                        let in_range = frac >= self.trim_in && frac <= self.trim_out;
                        let col = if in_range {
                            pal.amber
                        } else {
                            pal.dim.gamma_multiply(0.35)
                        };
                        let x = inner.left() + i as f32 * step;
                        let h = (pk * inner.height() * 0.46).max(1.5);
                        let br = Rect::from_min_max(
                            Pos2::new(x, mid_y - h),
                            Pos2::new((x + step - 1.0).max(x + 1.0), mid_y + h),
                        );
                        p.rect_filled(br, CornerRadius::same(1), col);
                    }
                }

                // Shaded excluded regions
                if self.trim_in > 0.001 {
                    let left_shade = Rect::from_min_max(rect.min, Pos2::new(in_x, rect.bottom()));
                    p.rect_filled(left_shade, CornerRadius::ZERO, Color32::from_black_alpha(100));
                }
                if self.trim_out < 0.999 {
                    let right_shade = Rect::from_min_max(Pos2::new(out_x, rect.top()), rect.max);
                    p.rect_filled(right_shade, CornerRadius::ZERO, Color32::from_black_alpha(100));
                }

                // Playhead line if currently playing this item
                if self.playing_path.as_deref() == Some(item.path.as_path()) && item.duration_sec > 0.0 {
                    let prog = (self.playback_elapsed_sec() / item.duration_sec).clamp(0.0, 1.0);
                    let px = inner.left() + prog * inner.width();
                    p.line_segment(
                        [Pos2::new(px, rect.top()), Pos2::new(px, rect.bottom())],
                        Stroke::new(2.0, pal.success),
                    );
                }

                // Draw draggable In / Out handles
                for (hx, label, col) in [
                    (in_x, "IN", pal.accent),
                    (out_x, "OUT", pal.violet),
                ] {
                    p.line_segment(
                        [Pos2::new(hx, rect.top()), Pos2::new(hx, rect.bottom())],
                        Stroke::new(2.2, col),
                    );
                    let tab = Rect::from_center_size(Pos2::new(hx, rect.top() + 10.0), Vec2::new(28.0, 16.0));
                    p.rect_filled(tab, CornerRadius::same(4), col);
                    p.text(
                        tab.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::monospace(9.5),
                        Color32::WHITE,
                    );
                }

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let in_sec = self.trim_in * item.duration_sec;
                    let out_sec = self.trim_out * item.duration_sec;
                    ui.label(RichText::new(&item.name).strong().color(pal.fg));
                    ui.label(
                        RichText::new(format!(
                            "In: {:.2}s  |  Out: {:.2}s  |  Selection: {:.2}s / {:.2}s",
                            in_sec,
                            out_sec,
                            (out_sec - in_sec).max(0.0),
                            item.duration_sec
                        ))
                        .monospace()
                        .small()
                        .color(pal.dim),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let egui_ctx = ui.ctx().clone();
                        let apply_btn = egui::Button::new(
                            RichText::new("Apply Trim").strong().color(Color32::WHITE),
                        )
                        .fill(pal.accent)
                        .corner_radius(CornerRadius::same(6));
                        let modified = self.trim_in > 0.002 || self.trim_out < 0.998;
                        if ui
                            .add_enabled(modified && !self.processing_trim, apply_btn)
                            .clicked()
                        {
                            self.apply_manual_trim(&item.path, &egui_ctx);
                        }
                        if ui.button("Reset Handles").clicked() {
                            self.trim_in = 0.0;
                            self.trim_out = 1.0;
                        }
                        if ui
                            .add_enabled(!self.processing_trim, egui::Button::new("Auto-Silence-Trim"))
                            .clicked()
                        {
                            self.auto_silence_trim(&item.path, &egui_ctx);
                        }
                    });
                });
            });
    }

    fn ui_recordings_list(&mut self, ui: &mut egui::Ui, pal: &JacPalette) {
        if self.captures.is_empty() {
            Frame::NONE
                .fill(pal.surface)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(14, 14))
                .show(ui, |ui| {
                    ui.label(RichText::new("No captures in ~/.jac/captures/ yet.").color(pal.dim));
                });
            return;
        }

        let mut action_play: Option<PathBuf> = None;
        let mut action_select: Option<PathBuf> = None;
        let mut action_auto_trim: Option<PathBuf> = None;
        let mut action_reveal: Option<PathBuf> = None;
        let mut action_arm_delete: Option<PathBuf> = None;
        let mut action_cancel_delete = false;
        let mut action_delete: Option<PathBuf> = None;
        let mut action_commit_rename: Option<(PathBuf, String)> = None;
        let mut action_cancel_rename = false;
        let mut action_start_rename: Option<(PathBuf, String)> = None;

        ScrollArea::vertical()
            .id_salt("capture_cards_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for item in &self.captures {
                    let is_sel = self.selected_path.as_ref() == Some(&item.path);
                    let is_this_playing =
                        self.is_playing && self.playing_path.as_ref() == Some(&item.path);
                    let is_renaming = self.renaming_path.as_ref() == Some(&item.path);

                    Frame::NONE
                        .fill(if is_sel {
                            pal.accent.gamma_multiply(0.12)
                        } else {
                            pal.surface
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if is_sel { pal.accent } else { pal.border },
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let pp_txt = if is_this_playing { "Pause" } else { "Play" };
                                let pp_btn = egui::Button::new(
                                    RichText::new(pp_txt).strong().color(if is_this_playing {
                                        pal.success
                                    } else {
                                        pal.fg
                                    }),
                                )
                                .corner_radius(CornerRadius::same(6));
                                if ui.add(pp_btn).clicked() {
                                    action_play = Some(item.path.clone());
                                }

                                if is_renaming {
                                    let te = ui.add(
                                        egui::TextEdit::singleline(&mut self.rename_buf)
                                            .desired_width(180.0),
                                    );
                                    if ui.small_button("Save").clicked()
                                        || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                    {
                                        action_commit_rename =
                                            Some((item.path.clone(), self.rename_buf.clone()));
                                    }
                                    if ui.small_button("Cancel").clicked() {
                                        action_cancel_rename = true;
                                    }
                                } else {
                                    let title_resp = ui.add(
                                        egui::Label::new(
                                            RichText::new(&item.name).strong().color(pal.fg),
                                        )
                                        .sense(Sense::click()),
                                    );
                                    if title_resp.clicked() {
                                        action_select = Some(item.path.clone());
                                    }
                                }

                                ui.label(
                                    RichText::new(format!(
                                        "{:.2}s · {} Hz · {}ch · {:.1} KB",
                                        item.duration_sec,
                                        item.sample_rate,
                                        item.channels,
                                        item.file_size_bytes as f32 / 1024.0
                                    ))
                                    .monospace()
                                    .small()
                                    .color(pal.dim),
                                );

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let is_confirming_del = self
                                            .confirm_delete_path
                                            .as_ref()
                                            .is_some_and(|(p, _)| p == &item.path);
                                        if is_confirming_del {
                                            if ui.small_button("×").on_hover_text("Cancel delete").clicked() {
                                                action_cancel_delete = true;
                                            }
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        RichText::new("Confirm?")
                                                            .small()
                                                            .strong()
                                                            .color(Color32::WHITE),
                                                    )
                                                    .fill(pal.error)
                                                    .corner_radius(CornerRadius::same(5)),
                                                )
                                                .clicked()
                                            {
                                                action_delete = Some(item.path.clone());
                                            }
                                        } else if ui
                                            .add(egui::Button::new(
                                                RichText::new("Delete").small().color(pal.error),
                                            ))
                                            .clicked()
                                        {
                                            action_arm_delete = Some(item.path.clone());
                                        }
                                        if ui.small_button("Reveal").on_hover_text("Reveal in Explorer").clicked() {
                                            action_reveal = Some(item.path.clone());
                                        }
                                        if !is_renaming && ui.small_button("Rename").clicked() {
                                            let stem = item
                                                .path
                                                .file_stem()
                                                .and_then(|s| s.to_str())
                                                .unwrap_or(&item.name)
                                                .to_string();
                                            action_start_rename = Some((item.path.clone(), stem));
                                        }
                                        if ui
                                            .add_enabled(!self.processing_trim, egui::Button::new(RichText::new("Auto-Trim").small()))
                                            .clicked()
                                        {
                                            action_auto_trim = Some(item.path.clone());
                                        }
                                        if ui.small_button("Edit").clicked() {
                                            action_select = Some(item.path.clone());
                                        }
                                    },
                                );
                            });

                            // Mini sparkline waveform
                            if !item.peaks.is_empty() {
                                ui.add_space(4.0);
                                let (spark_r, spark_resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 24.0),
                                    Sense::click(),
                                );
                                if spark_resp.clicked() {
                                    action_select = Some(item.path.clone());
                                }
                                let sp = ui.painter_at(spark_r);
                                sp.rect_filled(spark_r, CornerRadius::same(4), pal.tool_bg);
                                let step = spark_r.width() / item.peaks.len() as f32;
                                let my = spark_r.center().y;
                                for (i, &pk) in item.peaks.iter().enumerate() {
                                    let x = spark_r.left() + i as f32 * step;
                                    let h = (pk * spark_r.height() * 0.44).max(1.0);
                                    sp.line_segment(
                                        [Pos2::new(x, my - h), Pos2::new(x, my + h)],
                                        Stroke::new(
                                            step.max(1.0),
                                            if is_sel { pal.amber } else { pal.accent.gamma_multiply(0.7) },
                                        ),
                                    );
                                }
                            }
                        });
                    ui.add_space(6.0);
                }
            });

        let egui_ctx = ui.ctx().clone();
        if let Some(p) = action_select {
            if self.selected_path.as_ref() != Some(&p) {
                self.selected_path = Some(p);
                self.trim_in = 0.0;
                self.trim_out = 1.0;
            }
        }
        if let Some(p) = action_play {
            self.toggle_play_item(&p);
        }
        if let Some(p) = action_auto_trim {
            self.auto_silence_trim(&p, &egui_ctx);
        }
        if let Some((p, stem)) = action_start_rename {
            self.renaming_path = Some(p);
            self.rename_buf = stem;
        }
        if action_cancel_rename {
            self.renaming_path = None;
        }
        if let Some((old_path, new_stem)) = action_commit_rename {
            let clean: String = new_stem
                .trim()
                .chars()
                .filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
                .collect();
            if !clean.is_empty() {
                let mut new_path = old_path.clone();
                new_path.set_file_name(format!("{clean}.wav"));
                if new_path != old_path {
                    if self.playing_path.as_ref() == Some(&old_path) {
                        self.stop_playback();
                    }
                    match std::fs::rename(&old_path, &new_path) {
                        Ok(_) => {
                            let select_new = if self.selected_path.as_ref() == Some(&old_path) {
                                Some(new_path)
                            } else {
                                None
                            };
                            self.rescan_async(
                                &egui_ctx,
                                select_new,
                                Some(format!("Renamed to {clean}.wav")),
                            );
                        }
                        Err(e) => self.status_msg = format!("Rename failed: {e}"),
                    }
                }
            }
            self.renaming_path = None;
        }
        if let Some(p) = action_reveal {
            #[cfg(windows)]
            {
                let _ = Command::new("explorer")
                    .arg(format!("/select,{}", p.display()))
                    .spawn();
            }
            #[cfg(not(windows))]
            {
                if let Some(parent) = p.parent() {
                    let _ = open::that(parent);
                }
            }
        }
        if action_cancel_delete {
            self.confirm_delete_path = None;
        }
        if let Some(p) = action_arm_delete {
            self.confirm_delete_path = Some((p, Instant::now()));
        }
        if let Some(p) = action_delete {
            self.confirm_delete_path = None;
            if self.playing_path.as_ref() == Some(&p) {
                self.stop_playback();
            }
            match std::fs::remove_file(&p) {
                Ok(_) => {
                    self.rescan_async(&egui_ctx, None, Some("Deleted recording.".into()));
                }
                Err(e) => self.status_msg = format!("Delete failed: {e}"),
            }
        }
    }
}

fn read_wav_f32(path: &Path) -> Result<(WavSpec, Vec<f32>), String> {
    let mut reader = WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        SampleFormat::Float => reader
            .samples::<f32>()
            .filter_map(Result::ok)
            .collect(),
        SampleFormat::Int => {
            let max_val = ((1i64 << (spec.bits_per_sample.saturating_sub(1).min(31))) as f32).max(1.0);
            reader
                .samples::<i32>()
                .filter_map(Result::ok)
                .map(|s| (s as f32 / max_val).clamp(-1.0, 1.0))
                .collect()
        }
    };
    Ok((spec, samples))
}

fn write_wav_f32_atomic(path: &Path, spec: WavSpec, samples: &[f32]) -> Result<(), String> {
    let tmp = path.with_extension("wav.tmp");
    let out_spec = WavSpec {
        channels: spec.channels.max(1),
        sample_rate: spec.sample_rate.max(8000),
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    {
        let mut writer = WavWriter::create(&tmp, out_spec).map_err(|e| e.to_string())?;
        for &s in samples {
            let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
            writer.write_sample(v).map_err(|e| e.to_string())?;
        }
        writer.finalize().map_err(|e| e.to_string())?;
    }
    let bak = path.with_extension("wav.bak");
    let had_orig = path.exists();
    if had_orig {
        if bak.exists() {
            let _ = std::fs::remove_file(&bak);
        }
        std::fs::rename(path, &bak).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Failed backing up original WAV: {e}")
        })?;
    }
    match std::fs::rename(&tmp, path) {
        Ok(()) => {
            if had_orig {
                let _ = std::fs::remove_file(&bak);
            }
            Ok(())
        }
        Err(e) => {
            if had_orig {
                let _ = std::fs::rename(&bak, path);
            }
            let _ = std::fs::remove_file(&tmp);
            Err(format!("Failed replacing WAV: {e}"))
        }
    }
}

fn inspect_wav(path: &Path) -> Option<CaptureItem> {
    let meta = std::fs::metadata(path).ok()?;
    let (spec, samples) = read_wav_f32(path).ok()?;
    let ch = spec.channels.max(1) as usize;
    let total_frames = samples.len() / ch;
    let duration_sec = if spec.sample_rate > 0 {
        total_frames as f32 / spec.sample_rate as f32
    } else {
        0.0
    };

    // Compute PEAK_BINS peak buckets
    let mut peaks = vec![0.0f32; PEAK_BINS];
    if total_frames > 0 {
        let frames_per_bin = (total_frames as f32 / PEAK_BINS as f32).max(1.0);
        for (bin_idx, slot) in peaks.iter_mut().enumerate() {
            let f_start = (bin_idx as f32 * frames_per_bin) as usize;
            let f_end = (((bin_idx + 1) as f32 * frames_per_bin) as usize)
                .max(f_start + 1)
                .min(total_frames);
            let mut max_amp = 0.0f32;
            for f in f_start..f_end {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    sum += samples[f * ch + c].abs();
                }
                let amp = sum / ch as f32;
                if amp > max_amp {
                    max_amp = amp;
                }
            }
            *slot = max_amp.clamp(0.0, 1.0);
        }
    }

    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("capture.wav")
        .to_string();

    Some(CaptureItem {
        path: path.to_path_buf(),
        name,
        duration_sec,
        sample_rate: spec.sample_rate,
        channels: spec.channels,
        file_size_bytes: meta.len(),
        peaks,
    })
}

fn normalize_samples(samples: &mut [f32]) {
    let peak = samples
        .iter()
        .fold(0.0f32, |acc, &s| acc.max(s.abs()));
    if peak > 1e-5 {
        let target = 0.891; // -1 dBFS
        let gain = target / peak;
        for s in samples.iter_mut() {
            *s = (*s * gain).clamp(-1.0, 1.0);
        }
    }
}

/// Trim leading/trailing silence using 20ms RMS windows.
fn trim_wav_silence(path: &Path, rms_threshold: f32, normalize: bool) -> Result<(f32, f32), String> {
    let (spec, samples) = read_wav_f32(path)?;
    let ch = spec.channels.max(1) as usize;
    let sr = spec.sample_rate.max(1) as usize;
    let total_frames = samples.len() / ch;
    if total_frames == 0 {
        return Err("Empty WAV file".into());
    }
    let orig_sec = total_frames as f32 / sr as f32;
    let win_frames = ((sr as f32 * 0.020).round() as usize).max(1);
    let num_windows = (total_frames + win_frames - 1) / win_frames;

    let window_rms = |w_idx: usize| -> f32 {
        let f0 = w_idx * win_frames;
        let f1 = (f0 + win_frames).min(total_frames);
        let mut sum_sq = 0.0f32;
        let mut count = 0usize;
        for f in f0..f1 {
            for c in 0..ch {
                let v = samples[f * ch + c];
                sum_sq += v * v;
                count += 1;
            }
        }
        if count == 0 {
            0.0
        } else {
            (sum_sq / count as f32).sqrt()
        }
    };

    let mut first_active = None;
    for w in 0..num_windows {
        if window_rms(w) >= rms_threshold {
            first_active = Some(w);
            break;
        }
    }
    let mut last_active = None;
    for w in (0..num_windows).rev() {
        if window_rms(w) >= rms_threshold {
            last_active = Some(w);
            break;
        }
    }

    let (w_start, w_end) = match (first_active, last_active) {
        (Some(s), Some(e)) if s <= e => (s, e),
        _ => return Err("Audio is entirely below silence threshold.".into()),
    };

    let start_frame = w_start * win_frames;
    let end_frame = ((w_end + 1) * win_frames).min(total_frames);
    let mut sliced = samples[start_frame * ch..end_frame * ch].to_vec();
    if normalize {
        normalize_samples(&mut sliced);
    }
    write_wav_f32_atomic(path, spec, &sliced)?;
    let new_sec = (end_frame - start_frame) as f32 / sr as f32;
    Ok((orig_sec, new_sec))
}

fn trim_wav_range(path: &Path, start_frac: f32, end_frac: f32, normalize: bool) -> Result<(f32, f32), String> {
    let (spec, samples) = read_wav_f32(path)?;
    let ch = spec.channels.max(1) as usize;
    let sr = spec.sample_rate.max(1) as usize;
    let total_frames = samples.len() / ch;
    if total_frames == 0 {
        return Err("Empty WAV file".into());
    }
    let orig_sec = total_frames as f32 / sr as f32;
    let start_frame = ((start_frac * total_frames as f32).floor() as usize).min(total_frames - 1);
    let end_frame = ((end_frac * total_frames as f32).ceil() as usize)
        .max(start_frame + 1)
        .min(total_frames);

    let mut sliced = samples[start_frame * ch..end_frame * ch].to_vec();
    if normalize {
        normalize_samples(&mut sliced);
    }
    write_wav_f32_atomic(path, spec, &sliced)?;
    let new_sec = (end_frame - start_frame) as f32 / sr as f32;
    Ok((orig_sec, new_sec))
}
