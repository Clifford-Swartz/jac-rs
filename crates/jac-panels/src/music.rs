use crate::context::PanelContext;
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, ScrollArea, Sense,
    Shape, Stroke, StrokeKind, Vec2,
};
use jac_core::config::jac_home_dir;
use jac_ui::theme::JacPalette;
use parking_lot::Mutex;
use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink, Source};
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use walkdir::WalkDir;

const FFT_SIZE: usize = 1024;
const RING_CAP: usize = 2048;
const NUM_BANDS: usize = 48;
const AUDIO_EXTS: &[&str] = &["mp3", "wav", "flac", "ogg", "m4a"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VisualizerMode {
    Spectrum,
    Wave,
    Pulse,
    Radial,
    Sinewave,
    Glow,
    Fractal,
}

impl VisualizerMode {
    const ALL: &'static [VisualizerMode] = &[
        VisualizerMode::Spectrum,
        VisualizerMode::Wave,
        VisualizerMode::Pulse,
        VisualizerMode::Radial,
        VisualizerMode::Sinewave,
        VisualizerMode::Glow,
        VisualizerMode::Fractal,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Spectrum => "Spectrum",
            Self::Wave => "Wave",
            Self::Pulse => "Pulse",
            Self::Radial => "Radial",
            Self::Sinewave => "Sinewave",
            Self::Glow => "Glow",
            Self::Fractal => "Fractal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum RepeatMode {
    Off,
    All,
    One,
}

impl RepeatMode {
    fn next(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => "Rep: Off",
            Self::All => "Rep: All",
            Self::One => "Rep: One",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MusicTab {
    Library,
    Playlists,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrackEntry {
    path: String,
    title: String,
    folder: String,
    ext: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Playlist {
    name: String,
    tracks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MusicPersistState {
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    tracks: Vec<TrackEntry>,
    #[serde(default)]
    playlists: Vec<Playlist>,
    #[serde(default = "default_volume")]
    volume: f32,
    #[serde(default)]
    muted: bool,
    #[serde(default)]
    shuffle: bool,
    #[serde(default = "default_repeat")]
    repeat: RepeatMode,
    #[serde(default = "default_viz")]
    visualizer: VisualizerMode,
    #[serde(default)]
    last_track_path: Option<String>,
}

fn default_volume() -> f32 {
    0.8
}
fn default_repeat() -> RepeatMode {
    RepeatMode::All
}
fn default_viz() -> VisualizerMode {
    VisualizerMode::Spectrum
}

impl Default for MusicPersistState {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            tracks: Vec::new(),
            playlists: vec![Playlist {
                name: "Favorites".into(),
                tracks: Vec::new(),
            }],
            volume: 0.8,
            muted: false,
            shuffle: false,
            repeat: RepeatMode::All,
            visualizer: VisualizerMode::Spectrum,
            last_track_path: None,
        }
    }
}

struct SampleRing {
    buf: [f32; RING_CAP],
    write_pos: usize,
}

impl SampleRing {
    fn new() -> Self {
        Self {
            buf: [0.0; RING_CAP],
            write_pos: 0,
        }
    }

    fn push(&mut self, sample: f32) {
        self.buf[self.write_pos] = sample;
        self.write_pos = (self.write_pos + 1) % RING_CAP;
    }

    fn snapshot(&self, out: &mut [f32]) {
        let n = out.len().min(RING_CAP);
        let start = (self.write_pos + RING_CAP - n) % RING_CAP;
        for (i, slot) in out.iter_mut().take(n).enumerate() {
            *slot = self.buf[(start + i) % RING_CAP];
        }
    }
}

struct SampleTapSource<S> {
    inner: S,
    ring: Arc<Mutex<SampleRing>>,
    channels: usize,
    chan_idx: usize,
    mono_accum: f32,
    local_chunk: [f32; 64],
    local_len: usize,
}

impl<S: Source<Item = f32>> SampleTapSource<S> {
    fn new(inner: S, ring: Arc<Mutex<SampleRing>>) -> Self {
        let ch = inner.channels().max(1) as usize;
        Self {
            inner,
            ring,
            channels: ch,
            chan_idx: 0,
            mono_accum: 0.0,
            local_chunk: [0.0; 64],
            local_len: 0,
        }
    }

    fn flush_chunk(&mut self) {
        if self.local_len == 0 {
            return;
        }
        if let Some(mut guard) = self.ring.try_lock() {
            for &s in &self.local_chunk[..self.local_len] {
                guard.push(s);
            }
        }
        self.local_len = 0;
    }
}

impl<S: Source<Item = f32>> Iterator for SampleTapSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let s = self.inner.next()?;
        self.mono_accum += s;
        self.chan_idx += 1;
        if self.chan_idx >= self.channels {
            let mono = self.mono_accum / self.channels as f32;
            self.mono_accum = 0.0;
            self.chan_idx = 0;
            self.local_chunk[self.local_len] = mono;
            self.local_len += 1;
            if self.local_len >= self.local_chunk.len() {
                self.flush_chunk();
            }
        }
        Some(s)
    }
}

impl<S: Source<Item = f32>> Source for SampleTapSource<S> {
    fn current_frame_len(&self) -> Option<usize> {
        self.inner.current_frame_len()
    }

    fn channels(&self) -> u16 {
        self.inner.channels()
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.inner.try_seek(pos)
    }
}

struct AudioEngine {
    _stream: OutputStream,
    handle: OutputStreamHandle,
    sink: Sink,
}

pub struct MusicPanel {
    state: MusicPersistState,
    state_loaded: bool,
    tab: MusicTab,
    search_query: String,
    selected_playlist: usize,
    new_playlist_name: String,

    // Playback state (lazy rodio)
    audio: Option<AudioEngine>,
    audio_error: Option<String>,
    current_index: Option<usize>,
    active_playlist: Option<String>,
    playing: bool,
    track_started_at: Option<Instant>,
    paused_elapsed: Duration,
    rng_state: u64,

    // Background scan & state persistence
    scanning: bool,
    scan_rx: Option<Receiver<Vec<TrackEntry>>>,
    save_tx: Option<Sender<MusicPersistState>>,

    // Live FFT analyzer
    ring: Arc<Mutex<SampleRing>>,
    fft: Arc<dyn Fft<f32>>,
    fft_buf: Vec<Complex<f32>>,
    wave_samples: Vec<f32>,
    bands: [f32; NUM_BANDS],
    peaks: [f32; NUM_BANDS],
    bass_energy: f32,
    mid_energy: f32,
    treble_energy: f32,

    status_msg: String,
}

impl Default for MusicPanel {
    fn default() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        Self {
            state: MusicPersistState::default(),
            state_loaded: false,
            tab: MusicTab::Library,
            search_query: String::new(),
            selected_playlist: 0,
            new_playlist_name: String::new(),
            audio: None,
            audio_error: None,
            current_index: None,
            active_playlist: None,
            playing: false,
            track_started_at: None,
            paused_elapsed: Duration::ZERO,
            rng_state: 0x9E37_79B9_7F4A_7C15,
            scanning: false,
            scan_rx: None,
            save_tx: None,
            ring: Arc::new(Mutex::new(SampleRing::new())),
            fft,
            fft_buf: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            wave_samples: vec![0.0; FFT_SIZE],
            bands: [0.0; NUM_BANDS],
            peaks: [0.0; NUM_BANDS],
            bass_energy: 0.0,
            mid_energy: 0.0,
            treble_energy: 0.0,
            status_msg: String::new(),
        }
    }
}

impl MusicPanel {
    fn state_path() -> PathBuf {
        jac_home_dir().join("music-state.json")
    }

    fn ensure_loaded(&mut self) {
        if self.state_loaded {
            return;
        }
        self.state_loaded = true;
        let path = Self::state_path();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(st) = serde_json::from_str::<MusicPersistState>(&raw) {
                self.state = st;
                if let Some(last) = &self.state.last_track_path {
                    self.current_index = self.state.tracks.iter().position(|t| &t.path == last);
                }
            }
        }
    }

    fn save_state(&mut self) {
        let tx = self.save_tx.get_or_insert_with(|| {
            let (tx, rx) = unbounded::<MusicPersistState>();
            std::thread::spawn(move || {
                while let Ok(mut latest) = rx.recv() {
                    // Coalesce burst writes to the latest state snapshot
                    while let Ok(newer) = rx.try_recv() {
                        latest = newer;
                    }
                    let path = Self::state_path();
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if let Ok(json) = serde_json::to_string_pretty(&latest) {
                        let tmp = path.with_extension("json.tmp");
                        if std::fs::write(&tmp, &json).is_ok() {
                            if std::fs::rename(&tmp, &path).is_err() {
                                let _ = std::fs::write(&path, &json);
                                let _ = std::fs::remove_file(&tmp);
                            }
                        }
                    }
                }
            });
            tx
        });
        let _ = tx.send(self.state.clone());
    }

    /// Lazily initialize rodio OutputStream only when user actually requests playback.
    fn ensure_audio(&mut self) -> Result<&mut AudioEngine, String> {
        if self.audio.is_none() {
            match OutputStream::try_default() {
                Ok((stream, handle)) => match Sink::try_new(&handle) {
                    Ok(sink) => {
                        let vol = if self.state.muted { 0.0 } else { self.state.volume };
                        sink.set_volume(vol);
                        self.audio_error = None;
                        self.audio = Some(AudioEngine {
                            _stream: stream,
                            handle,
                            sink,
                        });
                    }
                    Err(e) => {
                        let msg = format!("Audio sink unavailable: {e}");
                        self.audio_error = Some(msg.clone());
                        return Err(msg);
                    }
                },
                Err(e) => {
                    let msg = format!("Audio output unavailable: {e}");
                    self.audio_error = Some(msg.clone());
                    return Err(msg);
                }
            }
        }
        Ok(self.audio.as_mut().expect("audio initialized"))
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn now_playing_title(&self) -> String {
        if let Some(idx) = self.current_index {
            if let Some(t) = self.state.tracks.get(idx) {
                return t.title.clone();
            }
        }
        "No track".to_string()
    }

    fn apply_volume(&mut self) {
        if let Some(eng) = &self.audio {
            let vol = if self.state.muted { 0.0 } else { self.state.volume };
            eng.sink.set_volume(vol);
        }
    }

    fn active_queue_indices(&self) -> Vec<usize> {
        if let Some(pl_name) = &self.active_playlist {
            if let Some(pl) = self.state.playlists.iter().find(|p| &p.name == pl_name) {
                let idxs: Vec<usize> = pl
                    .tracks
                    .iter()
                    .filter_map(|path| self.state.tracks.iter().position(|t| &t.path == path))
                    .collect();
                if !idxs.is_empty() {
                    return idxs;
                }
            }
        }
        (0..self.state.tracks.len()).collect()
    }

    fn play_track_at(&mut self, idx: usize) {
        self.active_playlist = None;
        self.play_track_internal(idx);
    }

    fn play_track_in_playlist(&mut self, idx: usize, playlist_name: String) {
        self.active_playlist = Some(playlist_name);
        self.play_track_internal(idx);
    }

    fn play_track_internal(&mut self, idx: usize) {
        self.ensure_loaded();
        let Some(track) = self.state.tracks.get(idx).cloned() else {
            return;
        };

        let file = match File::open(&track.path) {
            Ok(f) => f,
            Err(e) => {
                self.status_msg = format!("Cannot open '{}': {e}", track.title);
                self.playing = false;
                return;
            }
        };

        let decoder = match Decoder::new(BufReader::new(file)) {
            Ok(d) => d,
            Err(e) => {
                self.status_msg = format!("Decode error '{}': {e}", track.title);
                self.playing = false;
                return;
            }
        };

        let tapped = SampleTapSource::new(decoder.convert_samples::<f32>(), self.ring.clone());

        let vol = if self.state.muted { 0.0 } else { self.state.volume };
        let eng = match self.ensure_audio() {
            Ok(e) => e,
            Err(e) => {
                self.status_msg = e;
                self.playing = false;
                return;
            }
        };

        // Recreate Sink for clean instant track swap
        eng.sink.stop();
        match Sink::try_new(&eng.handle) {
            Ok(new_sink) => {
                new_sink.set_volume(vol);
                new_sink.append(tapped);
                new_sink.play();
                eng.sink = new_sink;
            }
            Err(e) => {
                self.status_msg = format!("Sink error: {e}");
                self.playing = false;
                return;
            }
        }

        self.current_index = Some(idx);
        self.state.last_track_path = Some(track.path);
        self.playing = true;
        self.paused_elapsed = Duration::ZERO;
        self.track_started_at = Some(Instant::now());
        self.status_msg = format!("Playing: {}", track.title);
        self.save_state();
    }

    fn toggle_play_pause(&mut self) {
        self.ensure_loaded();
        if self.state.tracks.is_empty() {
            self.status_msg = "Add a music folder first.".into();
            return;
        }
        if self.audio.is_none() || self.current_index.is_none() {
            let idx = self.current_index.unwrap_or(0);
            self.play_track_internal(idx);
            return;
        }
        let sink_empty = self.audio.as_ref().map(|e| e.sink.empty()).unwrap_or(true);
        if sink_empty {
            let idx = self.current_index.unwrap_or(0);
            self.play_track_internal(idx);
            return;
        }
        if let Some(eng) = &self.audio {
            if self.playing {
                eng.sink.pause();
                if let Some(t0) = self.track_started_at.take() {
                    self.paused_elapsed += t0.elapsed();
                }
                self.playing = false;
            } else {
                eng.sink.play();
                self.track_started_at = Some(Instant::now());
                self.playing = true;
            }
        }
    }

    fn next_rand(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        (x as usize) % bound
    }

    fn play_next(&mut self, auto_advance: bool) {
        self.ensure_loaded();
        let queue = self.active_queue_indices();
        let len = queue.len();
        if len == 0 {
            return;
        }
        if auto_advance && self.state.repeat == RepeatMode::One {
            if let Some(idx) = self.current_index {
                self.play_track_internal(idx);
                return;
            }
        }
        let cur_pos = self
            .current_index
            .and_then(|ci| queue.iter().position(|&idx| idx == ci));
        let next_pos = if self.state.shuffle && len > 1 {
            let cur = cur_pos.unwrap_or(0);
            let mut pick = self.next_rand(len);
            if pick == cur {
                pick = (pick + 1) % len;
            }
            Some(pick)
        } else {
            let cur = cur_pos.unwrap_or(0);
            if cur + 1 < len {
                Some(cur + 1)
            } else if self.state.repeat == RepeatMode::All || !auto_advance {
                Some(0)
            } else {
                None
            }
        };

        if let Some(pos) = next_pos {
            self.play_track_internal(queue[pos]);
        } else {
            self.playing = false;
            self.track_started_at = None;
        }
    }

    fn play_prev(&mut self) {
        self.ensure_loaded();
        let queue = self.active_queue_indices();
        let len = queue.len();
        if len == 0 {
            return;
        }
        let cur_pos = self
            .current_index
            .and_then(|ci| queue.iter().position(|&idx| idx == ci))
            .unwrap_or(0);
        let prev_pos = if cur_pos == 0 { len - 1 } else { cur_pos - 1 };
        self.play_track_internal(queue[prev_pos]);
    }

    fn poll_playback(&mut self) {
        self.ensure_loaded();
        self.poll_scan();
        if self.playing {
            let ended = self.audio.as_ref().map(|e| e.sink.empty()).unwrap_or(false);
            if ended {
                self.play_next(true);
            }
        }
    }

    fn poll_scan(&mut self) {
        if let Some(rx) = &self.scan_rx {
            if let Ok(found) = rx.try_recv() {
                self.scanning = false;
                self.scan_rx = None;
                let count = found.len();
                let prev_path = self
                    .current_index
                    .and_then(|i| self.state.tracks.get(i).map(|t| t.path.clone()));
                self.state.tracks = found;
                self.current_index = prev_path
                    .as_deref()
                    .and_then(|p| self.state.tracks.iter().position(|t| t.path == p));
                self.status_msg = format!(
                    "Scanned {} track(s) across {} folder(s).",
                    count,
                    self.state.folders.len()
                );
                self.save_state();
            }
        }
    }

    fn elapsed_duration(&self) -> Duration {
        let mut d = self.paused_elapsed;
        if self.playing {
            if let Some(t0) = self.track_started_at {
                d += t0.elapsed();
            }
        }
        d
    }

    fn start_scan_folders(&mut self, egui_ctx: egui::Context) {
        let folders = self.state.folders.clone();
        let (tx, rx) = bounded(1);
        self.scan_rx = Some(rx);
        self.scanning = true;
        self.status_msg = format!("Scanning {} folder(s)…", folders.len());

        std::thread::spawn(move || {
            let mut found = Vec::new();
            for folder in &folders {
                let root = Path::new(folder);
                if !root.exists() {
                    continue;
                }
                for ent in WalkDir::new(root).follow_links(false).into_iter().flatten() {
                    if !ent.file_type().is_file() {
                        continue;
                    }
                    let path = ent.path();
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_lowercase())
                        .unwrap_or_default();
                    if AUDIO_EXTS.contains(&ext.as_str()) {
                        let title = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Track")
                            .to_string();
                        let parent_name = path
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_string();
                        found.push(TrackEntry {
                            path: path.to_string_lossy().to_string(),
                            title,
                            folder: parent_name,
                            ext,
                        });
                    }
                }
            }
            found.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
            found.dedup_by(|a, b| a.path == b.path);
            let _ = tx.send(found);
            egui_ctx.request_repaint();
        });
    }

    fn update_fft(&mut self) {
        if !self.playing {
            for i in 0..NUM_BANDS {
                self.bands[i] *= 0.88;
                self.peaks[i] = (self.peaks[i] - 0.008).max(self.bands[i]);
            }
            for s in &mut self.wave_samples {
                *s *= 0.85;
            }
            self.bass_energy *= 0.88;
            self.mid_energy *= 0.88;
            self.treble_energy *= 0.88;
            return;
        }

        {
            let guard = self.ring.lock();
            guard.snapshot(&mut self.wave_samples);
        }

        // Hann window + copy to FFT buffer
        for i in 0..FFT_SIZE {
            let w = 0.5 * (1.0 - (TAU * i as f32 / (FFT_SIZE - 1) as f32).cos());
            self.fft_buf[i] = Complex::new(self.wave_samples[i] * w, 0.0);
        }
        self.fft.process(&mut self.fft_buf);

        let half = FFT_SIZE / 2;
        let min_bin = 1.0f32;
        let max_bin = (half - 1) as f32;

        let mut bass = 0.0f32;
        let mut mid = 0.0f32;
        let mut treble = 0.0f32;

        for b in 0..NUM_BANDS {
            let t0 = b as f32 / NUM_BANDS as f32;
            let t1 = (b + 1) as f32 / NUM_BANDS as f32;
            let f0 = (min_bin * (max_bin / min_bin).powf(t0)).floor() as usize;
            let f1 = ((min_bin * (max_bin / min_bin).powf(t1)).ceil() as usize)
                .max(f0 + 1)
                .min(half);

            let mut sum = 0.0f32;
            for k in f0..f1 {
                let mag = self.fft_buf[k].norm() / (FFT_SIZE as f32 * 0.25);
                sum += mag;
            }
            let avg = sum / (f1 - f0) as f32;
            // Log compression for visual punch
            let db = (avg * 18.0 + 1.0).ln() / 3.2;
            let target = db.clamp(0.0, 1.0);

            self.bands[b] = self.bands[b] * 0.62 + target * 0.38;
            if self.bands[b] > self.peaks[b] {
                self.peaks[b] = self.bands[b];
            } else {
                self.peaks[b] = (self.peaks[b] - 0.009).max(self.bands[b]);
            }

            if b < 10 {
                bass += self.bands[b];
            } else if b < 28 {
                mid += self.bands[b];
            } else {
                treble += self.bands[b];
            }
        }

        self.bass_energy = bass / 10.0;
        self.mid_energy = mid / 18.0;
        self.treble_energy = treble / (NUM_BANDS - 28) as f32;
    }

    /// Compact transport pill for the Chat composer corner driving the exact same MusicPanel.
    pub fn mini_transport_ui(&mut self, ui: &mut egui::Ui, pal: &JacPalette) {
        self.poll_playback();
        if self.playing {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }

        Frame::NONE
            .fill(pal.surface)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    let dot_c = if self.playing { pal.success } else { pal.dim };
                    let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(dot_r.center(), 3.2, dot_c);

                    let title = self.now_playing_title();
                    let short = if title.chars().count() > 18 {
                        let mut s: String = title.chars().take(17).collect();
                        s.push('…');
                        s
                    } else {
                        title
                    };
                    ui.label(RichText::new(short).small().color(pal.fg));

                    if ui.small_button("|<").on_hover_text("Previous").clicked() {
                        self.play_prev();
                    }
                    let pp = if self.playing { "||" } else { ">" };
                    let pp_btn = egui::Button::new(RichText::new(pp).small().strong().color(pal.accent))
                        .fill(pal.accent.gamma_multiply(0.16))
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(6));
                    if ui.add(pp_btn).on_hover_text("Play / Pause").clicked() {
                        self.toggle_play_pause();
                    }
                    if ui.small_button(">|").on_hover_text("Next").clicked() {
                        self.play_next(false);
                    }
                });
            });
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut PanelContext<'_>) {
        self.poll_playback();
        self.update_fft();
        let viz_active = self.playing
            || self.bands.iter().any(|&b| b > 0.005)
            || self.peaks.iter().any(|&p| p > 0.005);
        if viz_active {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }

        let pal = ctx.pal;

        // Top controls bar
        egui::TopBottomPanel::top("music_top_bar")
            .frame(
                Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(Margin::symmetric(12, 8)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("MUSIC").strong().size(13.0).color(pal.fg));
                    ui.add_space(6.0);

                    if ui.button("+ Add Folder").clicked() {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            let s = dir.to_string_lossy().to_string();
                            if !self.state.folders.contains(&s) {
                                self.state.folders.push(s);
                            }
                            self.start_scan_folders(ui.ctx().clone());
                        }
                    }
                    if ui
                        .add_enabled(!self.scanning, egui::Button::new(if self.scanning { "Scanning…" } else { "Rescan" }))
                        .clicked()
                    {
                        self.start_scan_folders(ui.ctx().clone());
                    }

                    ui.separator();

                    ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .desired_width(180.0)
                            .hint_text("Filter tracks..."),
                    );

                    ui.separator();

                    // Visualizer mode pills
                    for &mode in VisualizerMode::ALL {
                        let active = self.state.visualizer == mode;
                        let fill = if active {
                            pal.accent.gamma_multiply(0.24)
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if active {
                            Stroke::new(1.0, pal.accent)
                        } else {
                            Stroke::new(1.0, pal.border)
                        };
                        let btn = egui::Button::new(
                            RichText::new(mode.label())
                                .small()
                                .color(if active { pal.fg } else { pal.dim }),
                        )
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(6));
                        if ui.add(btn).clicked() {
                            self.state.visualizer = mode;
                            self.save_state();
                        }
                    }
                });
            });

        // Bottom transport bar
        egui::TopBottomPanel::bottom("music_transport")
            .frame(
                Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(Margin::symmetric(12, 8)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("|<").on_hover_text("Previous track").clicked() {
                        self.play_prev();
                    }
                    let play_label = if self.playing { "Pause" } else { "Play" };
                    let play_btn = egui::Button::new(
                        RichText::new(play_label).strong().color(Color32::WHITE),
                    )
                    .fill(pal.accent)
                    .corner_radius(CornerRadius::same(7));
                    if ui.add(play_btn).clicked() {
                        self.toggle_play_pause();
                    }
                    if ui.button(">|").on_hover_text("Next track").clicked() {
                        self.play_next(false);
                    }

                    ui.add_space(6.0);
                    let shuf_c = if self.state.shuffle { pal.violet } else { pal.dim };
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Shuffle").small().color(shuf_c))
                                .fill(if self.state.shuffle {
                                    pal.violet.gamma_multiply(0.18)
                                } else {
                                    pal.surface
                                }),
                        )
                        .clicked()
                    {
                        self.state.shuffle = !self.state.shuffle;
                        self.save_state();
                    }

                    let rep_c = if self.state.repeat != RepeatMode::Off {
                        pal.accent
                    } else {
                        pal.dim
                    };
                    if ui
                        .add(egui::Button::new(
                            RichText::new(self.state.repeat.label()).small().color(rep_c),
                        ))
                        .clicked()
                    {
                        self.state.repeat = self.state.repeat.next();
                        self.save_state();
                    }

                    ui.separator();

                    let elapsed = self.elapsed_duration();
                    let secs = elapsed.as_secs();
                    let time_str = format!("{:02}:{:02}", secs / 60, secs % 60);
                    ui.label(RichText::new(self.now_playing_title()).strong().color(pal.fg));
                    ui.label(RichText::new(time_str).monospace().small().color(pal.dim));
                    if let Some(pl_name) = &self.active_playlist {
                        ui.label(
                            RichText::new(format!("· {pl_name}"))
                                .small()
                                .color(pal.violet),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let vol_resp = ui.add_sized(
                            [95.0, 18.0],
                            egui::Slider::new(&mut self.state.volume, 0.0..=1.0).show_value(false),
                        );
                        if vol_resp.changed() {
                            if self.state.muted && self.state.volume > 0.0 {
                                self.state.muted = false;
                            }
                            self.apply_volume();
                        }
                        if vol_resp.drag_stopped() {
                            self.save_state();
                        }

                        let mute_txt = if self.state.muted { "Muted" } else { "Vol" };
                        let mute_c = if self.state.muted { pal.error } else { pal.dim };
                        if ui
                            .add(egui::Button::new(RichText::new(mute_txt).small().color(mute_c)))
                            .clicked()
                        {
                            self.state.muted = !self.state.muted;
                            self.apply_volume();
                            self.save_state();
                        }
                    });
                });
            });

        // Central visualizer + Library/Playlists
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.bg).inner_margin(Margin::symmetric(12, 10)))
            .show_inside(ui, |ui| {
                // Visualizer canvas
                let viz_h = 178.0;
                let (viz_rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), viz_h), Sense::hover());
                self.paint_visualizer(ui, viz_rect, pal);

                ui.add_space(10.0);

                // Tab bar (Library | Playlists) + status
                ui.horizontal(|ui| {
                    for (t, label) in [
                        (MusicTab::Library, format!("Library ({})", self.state.tracks.len())),
                        (MusicTab::Playlists, format!("Playlists ({})", self.state.playlists.len())),
                    ] {
                        let active = self.tab == t;
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .strong()
                                .color(if active { pal.fg } else { pal.dim }),
                        )
                        .fill(if active {
                            pal.accent.gamma_multiply(0.22)
                        } else {
                            pal.surface
                        })
                        .stroke(Stroke::new(1.0, if active { pal.accent } else { pal.border }))
                        .corner_radius(CornerRadius::same(6));
                        if ui.add(btn).clicked() {
                            self.tab = t;
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(err) = &self.audio_error {
                            ui.label(RichText::new(err).small().color(pal.error));
                        } else if !self.status_msg.is_empty() {
                            ui.label(RichText::new(&self.status_msg).small().color(pal.dim));
                        }
                    });
                });

                ui.add_space(6.0);

                match self.tab {
                    MusicTab::Library => self.ui_library(ui, pal),
                    MusicTab::Playlists => self.ui_playlists(ui, pal),
                }
            });
    }

    fn ui_library(&mut self, ui: &mut egui::Ui, pal: &JacPalette) {
        // Removable folder chips
        let mut remove_folder_idx: Option<usize> = None;
        if !self.state.folders.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                ui.label(RichText::new("Folders:").small().color(pal.dim));
                for (fi, folder) in self.state.folders.iter().enumerate() {
                    let short = Path::new(folder)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(folder.as_str());
                    Frame::NONE
                        .fill(pal.surface)
                        .stroke(Stroke::new(1.0, pal.border))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(8, 2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                ui.label(RichText::new(short).small().color(pal.fg))
                                    .on_hover_text(folder);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("×").small().color(pal.dim),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .frame(false),
                                    )
                                    .on_hover_text("Remove folder")
                                    .clicked()
                                {
                                    remove_folder_idx = Some(fi);
                                }
                            });
                        });
                }
            });
            ui.add_space(6.0);
        }
        if let Some(fi) = remove_folder_idx {
            if fi < self.state.folders.len() {
                self.state.folders.remove(fi);
                self.save_state();
                self.start_scan_folders(ui.ctx().clone());
            }
        }

        if self.state.tracks.is_empty() {
            Frame::NONE
                .fill(pal.surface)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(16, 16))
                .show(ui, |ui| {
                    ui.label(RichText::new("No audio files indexed yet.").strong().color(pal.fg));
                    ui.label(
                        RichText::new("Click '+ Add Folder' to scan .mp3, .wav, .flac, .ogg, and .m4a tracks.")
                            .small()
                            .color(pal.dim),
                    );
                });
            return;
        }

        let q = self.search_query.trim().to_lowercase();
        let mut play_idx: Option<usize> = None;
        let mut add_to_pl: Option<(usize, String)> = None;
        let pl_names: Vec<String> = self.state.playlists.iter().map(|p| p.name.clone()).collect();

        ScrollArea::vertical()
            .id_salt("music_library_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (idx, track) in self.state.tracks.iter().enumerate() {
                    if !q.is_empty()
                        && !track.title.to_lowercase().contains(&q)
                        && !track.folder.to_lowercase().contains(&q)
                    {
                        continue;
                    }
                    let is_cur = self.current_index == Some(idx);
                    let row_fill = if is_cur {
                        pal.accent.gamma_multiply(0.18)
                    } else if idx % 2 == 0 {
                        pal.surface.gamma_multiply(0.6)
                    } else {
                        Color32::TRANSPARENT
                    };
                    Frame::NONE
                        .fill(row_fill)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let marker = if is_cur && self.playing { "▶" } else { "♪" };
                                if ui
                                    .small_button(marker)
                                    .on_hover_text("Play track")
                                    .clicked()
                                {
                                    play_idx = Some(idx);
                                }
                                let title_resp = ui.add(
                                    egui::Label::new(
                                        RichText::new(&track.title)
                                            .strong()
                                            .color(if is_cur { pal.accent } else { pal.fg }),
                                    )
                                    .sense(Sense::click()),
                                );
                                if title_resp.clicked() {
                                    play_idx = Some(idx);
                                }

                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if !pl_names.is_empty() {
                                        ui.menu_button("+ PL", |ui| {
                                            for (p_idx, name) in pl_names.iter().enumerate() {
                                                if ui.button(name).clicked() {
                                                    add_to_pl = Some((p_idx, track.path.clone()));
                                                    ui.close_menu();
                                                }
                                            }
                                        });
                                    }
                                    ui.label(
                                        RichText::new(track.ext.to_uppercase())
                                            .small()
                                            .monospace()
                                            .color(pal.dim),
                                    );
                                    if !track.folder.is_empty() {
                                        ui.label(RichText::new(&track.folder).small().color(pal.dim));
                                    }
                                });
                            });
                        });
                }
            });

        if let Some(idx) = play_idx {
            self.play_track_at(idx);
        }
        if let Some((p_idx, path)) = add_to_pl {
            if let Some(pl) = self.state.playlists.get_mut(p_idx) {
                if !pl.tracks.contains(&path) {
                    pl.tracks.push(path);
                    self.status_msg = format!("Added track to playlist '{}'", pl.name);
                    self.save_state();
                }
            }
        }
    }

    fn ui_playlists(&mut self, ui: &mut egui::Ui, pal: &JacPalette) {
        let mut play_path: Option<String> = None;
        let mut remove_track_idx: Option<usize> = None;
        let mut delete_pl_idx: Option<usize> = None;

        ui.columns(2, |cols| {
            // Left: playlist list + create
            Frame::NONE
                .fill(pal.surface)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 8))
                .show(&mut cols[0], |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_playlist_name)
                                .desired_width(140.0)
                                .hint_text("New playlist..."),
                        );
                        if ui.button("+ Create").clicked() && !self.new_playlist_name.trim().is_empty() {
                            self.state.playlists.push(Playlist {
                                name: self.new_playlist_name.trim().to_string(),
                                tracks: Vec::new(),
                            });
                            self.selected_playlist = self.state.playlists.len() - 1;
                            self.new_playlist_name.clear();
                            self.save_state();
                        }
                    });
                    ui.add_space(6.0);
                    ScrollArea::vertical()
                        .id_salt("music_pl_list")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (i, pl) in self.state.playlists.iter().enumerate() {
                                let sel = self.selected_playlist == i;
                                ui.horizontal(|ui| {
                                    let btn = egui::Button::new(
                                        RichText::new(format!("{} ({})", pl.name, pl.tracks.len()))
                                            .color(if sel { pal.fg } else { pal.dim }),
                                    )
                                    .fill(if sel {
                                        pal.accent.gamma_multiply(0.22)
                                    } else {
                                        Color32::TRANSPARENT
                                    })
                                    .stroke(Stroke::NONE);
                                    if ui.add(btn).clicked() {
                                        self.selected_playlist = i;
                                    }
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui.small_button("X").clicked() {
                                            delete_pl_idx = Some(i);
                                        }
                                    });
                                });
                            }
                        });
                });

            // Right: tracks in selected playlist
            Frame::NONE
                .fill(pal.surface)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 8))
                .show(&mut cols[1], |ui| {
                    if let Some(pl) = self.state.playlists.get(self.selected_playlist) {
                        ui.label(RichText::new(&pl.name).strong().color(pal.fg));
                        ui.separator();
                        if pl.tracks.is_empty() {
                            ui.label(
                                RichText::new("No tracks in this playlist yet. Use '+ PL' in Library.")
                                    .small()
                                    .color(pal.dim),
                            );
                        } else {
                            ScrollArea::vertical()
                                .id_salt("music_pl_tracks")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    for (ti, path) in pl.tracks.iter().enumerate() {
                                        let name = Path::new(path)
                                            .file_stem()
                                            .and_then(|s| s.to_str())
                                            .unwrap_or(path);
                                        ui.horizontal(|ui| {
                                            if ui.small_button("▶").clicked() {
                                                play_path = Some(path.clone());
                                            }
                                            ui.label(RichText::new(name).color(pal.fg));
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui.small_button("X").clicked() {
                                                        remove_track_idx = Some(ti);
                                                    }
                                                },
                                            );
                                        });
                                    }
                                });
                        }
                    } else {
                        ui.label(RichText::new("Select or create a playlist.").small().color(pal.dim));
                    }
                });
        });

        if let Some(i) = delete_pl_idx {
            if i < self.state.playlists.len() {
                let removed = self.state.playlists.remove(i);
                if self.active_playlist.as_deref() == Some(removed.name.as_str()) {
                    self.active_playlist = None;
                }
                self.selected_playlist = self.selected_playlist.min(self.state.playlists.len().saturating_sub(1));
                self.save_state();
            }
        }
        if let Some(ti) = remove_track_idx {
            if let Some(pl) = self.state.playlists.get_mut(self.selected_playlist) {
                if ti < pl.tracks.len() {
                    pl.tracks.remove(ti);
                    self.save_state();
                }
            }
        }
        if let Some(path) = play_path {
            let pl_name = self
                .state
                .playlists
                .get(self.selected_playlist)
                .map(|p| p.name.clone());
            if let Some(idx) = self.state.tracks.iter().position(|t| t.path == path) {
                if let Some(name) = pl_name {
                    self.play_track_in_playlist(idx, name);
                } else {
                    self.play_track_at(idx);
                }
            }
        }
    }

    fn paint_visualizer(&self, ui: &egui::Ui, rect: Rect, pal: &JacPalette) {
        let p = ui.painter_at(rect);
        let cr = CornerRadius::same(10);
        p.rect_filled(rect, cr, pal.chrome);
        p.rect_stroke(rect, cr, Stroke::new(1.0, pal.border), StrokeKind::Inside);

        let time = ui.ctx().input(|i| i.time) as f32;
        let inner = rect.shrink(10.0);

        match self.state.visualizer {
            VisualizerMode::Spectrum => {
                let gap = 3.0;
                let bar_w = ((inner.width() - gap * (NUM_BANDS as f32 - 1.0)) / NUM_BANDS as f32).max(2.0);
                for i in 0..NUM_BANDS {
                    let frac = i as f32 / (NUM_BANDS - 1) as f32;
                    let col = pal.accent.lerp_to_gamma(pal.violet, frac);
                    let h = (self.bands[i] * inner.height()).max(2.0);
                    let x = inner.left() + i as f32 * (bar_w + gap);
                    let bar_r = Rect::from_min_max(
                        Pos2::new(x, inner.bottom() - h),
                        Pos2::new(x + bar_w, inner.bottom()),
                    );
                    p.rect_filled(bar_r, CornerRadius::same(2), col);

                    let peak_y = inner.bottom() - self.peaks[i] * inner.height();
                    p.line_segment(
                        [Pos2::new(x, peak_y), Pos2::new(x + bar_w, peak_y)],
                        Stroke::new(2.0, pal.amber.gamma_multiply(0.9)),
                    );
                }
            }
            VisualizerMode::Wave => {
                let mid_y = inner.center().y;
                let n = 160;
                let step = (self.wave_samples.len() / n).max(1);
                let mut pts = Vec::with_capacity(n);
                for i in 0..n {
                    let s = self.wave_samples.get(i * step).copied().unwrap_or(0.0);
                    let x = inner.left() + (i as f32 / (n - 1) as f32) * inner.width();
                    let y = mid_y - s * inner.height() * 0.45;
                    pts.push(Pos2::new(x, y));
                }
                p.line_segment(
                    [Pos2::new(inner.left(), mid_y), Pos2::new(inner.right(), mid_y)],
                    Stroke::new(1.0, pal.border),
                );
                p.add(Shape::line(pts.clone(), Stroke::new(4.5, pal.accent.gamma_multiply(0.22))));
                p.add(Shape::line(pts, Stroke::new(1.8, pal.accent)));
            }
            VisualizerMode::Pulse => {
                let c = inner.center();
                let max_r = inner.height().min(inner.width()) * 0.46;
                for ring in 0..6 {
                    let t_r = (ring as f32 + 1.0) / 6.0;
                    let energy = match ring % 3 {
                        0 => self.bass_energy,
                        1 => self.mid_energy,
                        _ => self.treble_energy,
                    };
                    let r = max_r * (0.2 + 0.72 * t_r) * (0.78 + 0.32 * energy);
                    let col = pal.accent.lerp_to_gamma(pal.violet, t_r);
                    p.circle_filled(c, r, col.gamma_multiply(0.06 + energy * 0.08));
                    p.circle_stroke(c, r, Stroke::new(1.5 + energy * 2.0, col.gamma_multiply(0.7)));
                }
                let orb_r = max_r * (0.45 + 0.35 * self.bass_energy);
                for k in 0..8 {
                    let ang = time * (0.8 + self.mid_energy) + k as f32 * TAU / 8.0;
                    let pos = c + Vec2::new(ang.cos() * orb_r, ang.sin() * orb_r);
                    p.circle_filled(pos, 3.0 + self.treble_energy * 4.0, pal.amber);
                }
            }
            VisualizerMode::Radial => {
                let c = inner.center();
                let base_r = inner.height().min(inner.width()) * 0.22;
                let max_ext = inner.height().min(inner.width()) * 0.26;
                for i in 0..NUM_BANDS {
                    let frac = i as f32 / NUM_BANDS as f32;
                    let ang = frac * TAU - PI * 0.5 + time * 0.25;
                    let mag = self.bands[i];
                    let p0 = c + Vec2::new(ang.cos() * base_r, ang.sin() * base_r);
                    let r1 = base_r + 4.0 + mag * max_ext;
                    let p1 = c + Vec2::new(ang.cos() * r1, ang.sin() * r1);
                    let col = pal.accent.lerp_to_gamma(pal.violet, frac);
                    p.line_segment([p0, p1], Stroke::new(2.8, col));
                }
                p.circle_stroke(c, base_r * (0.9 + 0.2 * self.bass_energy), Stroke::new(1.5, pal.accent));
            }
            VisualizerMode::Sinewave => {
                let mid_y = inner.center().y;
                let layers = [
                    (pal.accent, 1.0f32, self.bass_energy, 2.0f32),
                    (pal.violet, 1.7, self.mid_energy, 3.1),
                    (pal.amber, 2.5, self.treble_energy, 4.4),
                ];
                for &(col, freq, energy, speed) in &layers {
                    let amp = (8.0 + energy * inner.height() * 0.42).min(inner.height() * 0.46);
                    let pts: Vec<Pos2> = (0..=120)
                        .map(|k| {
                            let u = k as f32 / 120.0;
                            let env = (u * PI).sin();
                            let x = inner.left() + u * inner.width();
                            let y = mid_y + (u * TAU * freq + time * speed).sin() * amp * env;
                            Pos2::new(x, y)
                        })
                        .collect();
                    p.add(Shape::line(pts.clone(), Stroke::new(5.0, col.gamma_multiply(0.18))));
                    p.add(Shape::line(pts, Stroke::new(1.8, col)));
                }
            }
            VisualizerMode::Glow => {
                let orbs = [
                    (0.25f32, 0.5f32, pal.accent, self.bass_energy, 0.9f32),
                    (0.50, 0.48, pal.violet, self.mid_energy, 1.25),
                    (0.75, 0.52, pal.amber, self.treble_energy, 1.6),
                ];
                for &(fx, fy, col, energy, spd) in &orbs {
                    let cx = inner.left() + inner.width() * (fx + 0.06 * (time * spd).sin());
                    let cy = inner.top() + inner.height() * (fy + 0.14 * (time * spd * 0.8).cos());
                    let center = Pos2::new(cx, cy);
                    let base = 24.0 + energy * 62.0;
                    for layer in (1..=6).rev() {
                        let r = base * (layer as f32 / 3.2);
                        let a = (0.045 + energy * 0.05) / (layer as f32 * 0.7);
                        p.circle_filled(center, r, col.gamma_multiply(a));
                    }
                    p.circle_filled(center, 5.0 + energy * 7.0, col.gamma_multiply(0.85));
                }
            }
            VisualizerMode::Fractal => {
                let root = Pos2::new(inner.center().x, inner.bottom() - 6.0);
                let trunk = inner.height() * (0.28 + 0.12 * self.bass_energy);
                let spread = 0.42 + self.mid_energy * 0.48;
                let sway = (time * 1.1).sin() * (0.08 + self.treble_energy * 0.16);
                paint_fractal_branch(
                    &p,
                    root,
                    -PI * 0.5 + sway,
                    trunk,
                    spread,
                    6,
                    pal.accent,
                    pal.violet,
                );
            }
        }

        // Top-left overlay label
        p.text(
            Pos2::new(rect.left() + 12.0, rect.top() + 10.0),
            Align2::LEFT_TOP,
            format!("{}  ·  {}", self.state.visualizer.label(), self.now_playing_title()),
            FontId::proportional(11.5),
            pal.dim,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_fractal_branch(
    p: &egui::Painter,
    start: Pos2,
    angle: f32,
    len: f32,
    spread: f32,
    depth: u8,
    c0: Color32,
    c1: Color32,
) {
    if depth == 0 || len < 3.0 {
        return;
    }
    let end = start + Vec2::new(angle.cos() * len, angle.sin() * len);
    let t = 1.0 - (depth as f32 / 6.0);
    let col = c0.lerp_to_gamma(c1, t);
    p.line_segment([start, end], Stroke::new(depth as f32 * 0.55, col));
    paint_fractal_branch(p, end, angle - spread, len * 0.72, spread, depth - 1, c0, c1);
    paint_fractal_branch(p, end, angle + spread, len * 0.72, spread, depth - 1, c0, c1);
}
