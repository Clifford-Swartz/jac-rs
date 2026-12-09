use anyhow::{anyhow, Result};
use image::{ImageBuffer, Rgba};
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct OcrLine {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct CaptureResult {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub ocr_lines: Vec<OcrLine>,
    pub ocr_ms: u128,
}

/// Pure native Win32 GDI screen capture + in-process WinRT OCR (0 PowerShell spawns, 0 GPU VRAM).
#[cfg(windows)]
pub fn capture_screen_and_ocr(out_path: &Path, run_ocr: bool) -> Result<CaptureResult> {
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let (w, h, rgba) = unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(1) as u32;
        let h = GetSystemMetrics(SM_CYSCREEN).max(1) as u32;
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(anyhow!("GetDC(NULL) failed"));
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err(anyhow!("CreateCompatibleDC failed"));
        }
        let bmp = CreateCompatibleBitmap(screen_dc, w as i32, h as i32);
        if bmp.is_invalid() {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err(anyhow!("CreateCompatibleBitmap failed"));
        }
        let old = SelectObject(mem_dc, bmp.into());
        let _ = BitBlt(mem_dc, 0, 0, w as i32, h as i32, Some(screen_dc), 0, 0, SRCCOPY);

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let lines = GetDIBits(
            mem_dc,
            bmp,
            0,
            h,
            Some(buf.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        if lines == 0 {
            return Err(anyhow!("GetDIBits returned 0"));
        }
        // BGRA -> RGBA
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        (w, h, buf)
    };

    let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(w, h, rgba).ok_or_else(|| anyhow!("ImageBuffer size mismatch"))?;
    img.save(out_path)?;

    let mut ocr_lines = Vec::new();
    let mut ocr_ms = 0;
    if run_ocr {
        let t0 = Instant::now();
        if let Ok(lines) = winrt_ocr_file(out_path) {
            ocr_lines = lines;
        }
        ocr_ms = t0.elapsed().as_millis();
    }

    Ok(CaptureResult {
        path: out_path.display().to_string(),
        width: w,
        height: h,
        ocr_lines,
        ocr_ms,
    })
}

#[cfg(windows)]
pub fn winrt_ocr_file(path: &Path) -> Result<Vec<OcrLine>> {
    use windows::core::HSTRING;
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::{FileAccessMode, StorageFile};

    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = abs.to_string_lossy().replace(r"\\?\", "");
    let sf = StorageFile::GetFileFromPathAsync(&HSTRING::from(s))?.get()?;
    let stream = sf.OpenAsync(FileAccessMode::Read)?.get()?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?.get()?;
    let sbmp = decoder.GetSoftwareBitmapAsync()?.get()?;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    let result = engine.RecognizeAsync(&sbmp)?.get()?;

    let mut items = Vec::new();
    let lines = result.Lines()?;
    for i in 0..lines.Size()? {
        let line = lines.GetAt(i)?;
        let words = line.Words()?;
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = 0.0f32;
        let mut max_y = 0.0f32;
        for j in 0..words.Size()? {
            let rect = words.GetAt(j)?.BoundingRect()?;
            min_x = min_x.min(rect.X);
            min_y = min_y.min(rect.Y);
            max_x = max_x.max(rect.X + rect.Width);
            max_y = max_y.max(rect.Y + rect.Height);
        }
        if min_x < f32::MAX {
            items.push(OcrLine {
                x: min_x.round() as i32,
                y: min_y.round() as i32,
                w: (max_x - min_x).round() as i32,
                h: (max_y - min_y).round() as i32,
                text: line.Text()?.to_string(),
            });
        }
    }
    items.sort_by_key(|it| (it.y / 16, it.x));
    Ok(items)
}

#[cfg(target_os = "macos")]
pub fn capture_screen_and_ocr(out_path: &Path, _run_ocr: bool) -> Result<CaptureResult> {
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let t0 = Instant::now();
    let st = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png"])
        .arg(out_path)
        .status()
        .map_err(|e| anyhow!("screencapture failed: {e}"))?;
    if !st.success() {
        return Err(anyhow!(
            "screencapture failed (grant Screen Recording permission to JAC in System Settings -> Privacy & Security)"
        ));
    }
    let img = image::open(out_path)?;
    Ok(CaptureResult {
        path: out_path.to_string_lossy().to_string(),
        width: img.width(),
        height: img.height(),
        ocr_lines: Vec::new(),
        ocr_ms: t0.elapsed().as_millis(),
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn capture_screen_and_ocr(_out_path: &Path, _run_ocr: bool) -> Result<CaptureResult> {
    Err(anyhow!("Native screen capture only implemented on Windows and macOS"))
}

pub fn format_ocr_report(res: &CaptureResult, max_lines: usize) -> String {
    let mut out = format!(
        "captured full screen ({}x{})\nOCR ({} lines, {}ms, pixel coords [x,y wxh] on {}x{}):\n",
        res.width,
        res.height,
        res.ocr_lines.len(),
        res.ocr_ms,
        res.width,
        res.height
    );
    for (i, ln) in res.ocr_lines.iter().enumerate() {
        if i >= max_lines {
            out.push_str(&format!("... [{} more OCR lines truncated]\n", res.ocr_lines.len() - max_lines));
            break;
        }
        out.push_str(&format!("[{:4},{:4} {}x{}] {}\n", ln.x, ln.y, ln.w, ln.h, ln.text));
    }
    out
}

/// Apply RX 7900 XTX ADLX GPU tune silently if configured.
pub fn run_gpu_auto_tune(exe: &str, args: &[String]) -> String {
    if exe.trim().is_empty() || !Path::new(exe).is_file() {
        return "GPU auto-tune executable not configured.".into();
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    match cmd.output() {
        Ok(o) => {
            let txt = String::from_utf8_lossy(&o.stdout).trim().to_string();
            format!("ADLX rc={} | {}", o.status.code().unwrap_or(-1), txt)
        }
        Err(e) => format!("ADLX tune failed: {e}"),
    }
}

/// Number of pre-rendered orbital frames for the animated taskbar icon (~13 FPS -> 1.8s/orbit).
pub const ORBIT_ICON_FRAMES: usize = 24;

/// Render a 64x64 RGBA frame of JAC's orbital ring logo with the electron orbiting clockwise
/// at `frame_idx / total_frames` (0 = 12 o'clock), plus a subtle luminous wake and breathing nucleus.
pub fn render_orbital_icon_frame(size: u32, frame_idx: usize, total_frames: usize) -> Vec<u8> {
    let total = total_frames.max(1) as f32;
    let phase = (frame_idx % total_frames.max(1)) as f32 / total;
    let theta = -std::f32::consts::FRAC_PI_2 + phase * std::f32::consts::TAU;

    let ring_r = 380.0_f32;
    let ring_half_w = 54.0_f32;
    let nuc_r = 92.0_f32 + 14.0_f32 * (phase * std::f32::consts::TAU).sin();
    let dot_r = 114.0_f32;
    let dot_x = 512.0_f32 + ring_r * theta.cos();
    let dot_y = 512.0_f32 + ring_r * theta.sin();

    let scale = 1024.0_f32 / size.max(1) as f32;
    let aa = 15.0_f32; // ~0.94px smooth edge at 64x64
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    for py in 0..size {
        let y = (py as f32 + 0.5) * scale;
        let t_grad = (y / 1024.0).clamp(0.0, 1.0);
        // Exact icon.svg gradient: #800020 (top) -> #1a5ce0 (bottom)
        let base_r = 128.0 + (26.0 - 128.0) * t_grad;
        let base_g = 0.0 + (92.0 - 0.0) * t_grad;
        let base_b = 32.0 + (224.0 - 32.0) * t_grad;

        for px in 0..size {
            let x = (px as f32 + 0.5) * scale;
            let dx = x - 512.0;
            let dy = y - 512.0;
            let dist_c = (dx * dx + dy * dy).sqrt();

            let d_ring = (dist_c - ring_r).abs() - ring_half_w;
            let d_nuc = dist_c - nuc_r;
            let edx = x - dot_x;
            let edy = y - dot_y;
            let dist_dot = (edx * edx + edy * edy).sqrt();
            let d_dot = dist_dot - dot_r;

            let d_shape = d_ring.min(d_nuc).min(d_dot);

            // Smooth solid coverage + soft outer glow halo (matches SVG feGaussianBlur)
            let solid = ((aa - d_shape) / (2.0 * aa)).clamp(0.0, 1.0);
            let glow = if d_shape > 0.0 {
                (-d_shape / 34.0).exp() * 0.45
            } else {
                0.0
            };
            let alpha = (solid + glow * (1.0 - solid)).clamp(0.0, 1.0);

            if alpha < 0.004 {
                continue;
            }

            // Luminous comet wake trailing ~95 deg behind the electron along the ring
            let mut wake = 0.0_f32;
            if d_ring < 60.0 {
                let ang = dy.atan2(dx);
                let mut trail = (theta - ang).rem_euclid(std::f32::consts::TAU);
                if trail > std::f32::consts::TAU {
                    trail -= std::f32::consts::TAU;
                }
                let wake_span = 1.65_f32;
                if trail < wake_span {
                    let ring_prox = (1.0 - (d_ring.max(0.0) / 60.0)).clamp(0.0, 1.0);
                    let ang_fade = (1.0 - trail / wake_span).powf(2.0);
                    wake = ring_prox * ang_fade * 0.65;
                }
            }

            let dot_hot = (1.0 - (dist_dot / (dot_r * 1.15))).clamp(0.0, 1.0).powf(1.5) * 0.62;
            let nuc_hot = (1.0 - (dist_c / (nuc_r * 1.1))).clamp(0.0, 1.0) * 0.25;

            let boost = (wake + dot_hot + nuc_hot).clamp(0.0, 0.85);
            let r = (base_r + (248.0 - base_r) * boost).clamp(0.0, 255.0);
            let g = (base_g + (195.0 - base_g) * boost).clamp(0.0, 255.0);
            let b = (base_b + (255.0 - base_b) * boost).clamp(0.0, 255.0);

            let idx = ((py * size + px) * 4) as usize;
            rgba[idx] = r as u8;
            rgba[idx + 1] = g as u8;
            rgba[idx + 2] = b as u8;
            rgba[idx + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    rgba
}

/// Render a crisp 16x16 RGBA overlay badge (mini glowing orbital dot) for Windows `ITaskbarList3::SetOverlayIcon`
/// so animation is clearly visible even when the app is pinned to the Windows 11 taskbar.
pub fn render_orbital_overlay_frame(size: u32, frame_idx: usize, total_frames: usize) -> Vec<u8> {
    let total = total_frames.max(1) as f32;
    let phase = (frame_idx % total_frames.max(1)) as f32 / total;
    let theta = -std::f32::consts::FRAC_PI_2 + phase * std::f32::consts::TAU;

    let half = size as f32 * 0.5;
    let orbit_r = size as f32 * 0.30;
    let dot_x = half + orbit_r * theta.cos();
    let dot_y = half + orbit_r * theta.sin();
    let bg_r = size as f32 * 0.48;
    let dot_r = size as f32 * 0.22;
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    for py in 0..size {
        let y = py as f32 + 0.5;
        for px in 0..size {
            let x = px as f32 + 0.5;
            let dc = ((x - half).powi(2) + (y - half).powi(2)).sqrt();
            let dd = ((x - dot_x).powi(2) + (y - dot_y).powi(2)).sqrt();

            let bg_a = ((bg_r - dc) / 1.2 + 0.5).clamp(0.0, 1.0);
            if bg_a < 0.01 {
                continue;
            }
            let rim = (1.0 - ((dc - (bg_r - 1.1)).abs() / 1.3)).clamp(0.0, 1.0);
            let dot_a = ((dot_r - dd) / 1.1 + 0.5).clamp(0.0, 1.0);
            let dot_glow = (-dd / (dot_r * 1.4)).exp() * 0.75;

            let mut r = 18.0 + rim * 120.0;
            let mut g = 14.0 + rim * 55.0;
            let mut b = 32.0 + rim * 200.0;

            let spark = (dot_a + dot_glow * (1.0 - dot_a)).clamp(0.0, 1.0);
            r = r + (255.0 - r) * spark;
            g = g + (140.0 + 115.0 * dot_a - g) * spark;
            b = b + (255.0 - b) * spark;

            let idx = ((py * size + px) * 4) as usize;
            rgba[idx] = r.clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (bg_a * 245.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    rgba
}

/// Native Windows taskbar & Alt-Tab icon animator:
/// - Updates `WM_SETICON` (`ICON_BIG` + `ICON_SMALL`) with 24 pre-allocated 64x64 orbital `HICON`s
///   (animates unpinned taskbar icon + Alt-Tab preview).
/// - Drives COM `ITaskbarList3` (`SetOverlayIcon` + `TBPF_INDETERMINATE` progress sweep) so the taskbar
///   visibly animates **even when JAC is pinned to the Windows 11 taskbar**.
#[cfg(windows)]
pub struct TaskbarIconAnimator {
    hwnd: Option<isize>,
    idle_icon: Option<isize>,
    frames: Vec<isize>,
    overlay_frames: Vec<isize>,
    taskbar: Option<windows::Win32::UI::Shell::ITaskbarList3>,
    taskbar_init_tried: bool,
    current_frame: Option<usize>,
    last_step: Instant,
    was_active: bool,
}

#[cfg(windows)]
impl TaskbarIconAnimator {
    pub fn new(idle_png_bytes: &[u8], initial_hwnd: Option<isize>) -> Self {
        let size = 64u32;
        let idle_icon = image::load_from_memory(idle_png_bytes)
            .ok()
            .map(|im| {
                im.resize_exact(size, size, image::imageops::FilterType::Lanczos3)
                    .to_rgba8()
                    .into_raw()
            })
            .and_then(|rgba| create_hicon_from_rgba(&rgba, size, size));

        let mut frames = Vec::with_capacity(ORBIT_ICON_FRAMES);
        let mut overlay_frames = Vec::with_capacity(ORBIT_ICON_FRAMES);
        for i in 0..ORBIT_ICON_FRAMES {
            let rgba = render_orbital_icon_frame(size, i, ORBIT_ICON_FRAMES);
            if let Some(h) = create_hicon_from_rgba(&rgba, size, size) {
                frames.push(h);
            }
            let ov = render_orbital_overlay_frame(16, i, ORBIT_ICON_FRAMES);
            if let Some(h) = create_hicon_from_rgba(&ov, 16, 16) {
                overlay_frames.push(h);
            }
        }

        Self {
            hwnd: initial_hwnd,
            idle_icon,
            frames,
            overlay_frames,
            taskbar: None,
            taskbar_init_tried: false,
            current_frame: None,
            last_step: Instant::now(),
            was_active: false,
        }
    }

    pub fn tick(&mut self, active: bool) -> bool {
        if self.frames.is_empty() {
            return false;
        }
        let Some(hwnd) = self.resolve_hwnd() else {
            return active;
        };

        if !active && self.current_frame.is_none() {
            if self.was_active {
                self.was_active = false;
                self.set_idle_chrome(hwnd);
            }
            return false;
        }

        let interval = std::time::Duration::from_millis(75);
        if active && self.current_frame.is_none() {
            self.was_active = true;
            self.current_frame = Some(0);
            self.last_step = Instant::now();
            self.set_active_frame(hwnd, 0, true);
            return true;
        }

        if self.last_step.elapsed() >= interval {
            self.last_step = Instant::now();
            if let Some(cur) = self.current_frame {
                let next = (cur + 1) % self.frames.len();
                if !active && next == 0 {
                    self.current_frame = None;
                    self.was_active = false;
                    self.set_idle_chrome(hwnd);
                    return false;
                }
                self.current_frame = Some(next);
                self.set_active_frame(hwnd, next, false);
            }
        }
        true
    }

    fn ensure_taskbar(&mut self) {
        if self.taskbar_init_tried {
            return;
        }
        self.taskbar_init_tried = true;
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if let Ok(tb) = CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER) {
                if tb.HrInit().is_ok() {
                    self.taskbar = Some(tb);
                }
            }
        }
    }

    fn set_active_frame(&mut self, hwnd_raw: isize, idx: usize, start_progress: bool) {
        apply_hicon(hwnd_raw, self.frames[idx]);
        self.ensure_taskbar();
        if let Some(ref tb) = self.taskbar {
            use windows::core::w;
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::Shell::TBPF_INDETERMINATE;
            use windows::Win32::UI::WindowsAndMessaging::HICON;
            let hwnd = HWND(hwnd_raw as *mut _);
            unsafe {
                if start_progress {
                    let _ = tb.SetProgressState(hwnd, TBPF_INDETERMINATE);
                }
                if let Some(&ov) = self.overlay_frames.get(idx) {
                    let _ = tb.SetOverlayIcon(hwnd, HICON(ov as *mut _), w!("JAC generating"));
                }
            }
        }
    }

    fn set_idle_chrome(&mut self, hwnd_raw: isize) {
        if let Some(h) = self.idle_icon {
            apply_hicon(hwnd_raw, h);
        }
        if let Some(ref tb) = self.taskbar {
            use windows::core::PCWSTR;
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::Shell::TBPF_NOPROGRESS;
            use windows::Win32::UI::WindowsAndMessaging::HICON;
            let hwnd = HWND(hwnd_raw as *mut _);
            unsafe {
                let _ = tb.SetProgressState(hwnd, TBPF_NOPROGRESS);
                let _ = tb.SetOverlayIcon(hwnd, HICON(std::ptr::null_mut()), PCWSTR::null());
            }
        }
    }

    fn resolve_hwnd(&mut self) -> Option<isize> {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::IsWindow;
        if let Some(h) = self.hwnd {
            if unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() } {
                return Some(h);
            }
            self.hwnd = None;
        }
        let found = find_own_main_hwnd();
        self.hwnd = found;
        found
    }
}

#[cfg(windows)]
impl Drop for TaskbarIconAnimator {
    fn drop(&mut self) {
        if let Some(hwnd) = self.hwnd {
            self.set_idle_chrome(hwnd);
        }
        use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};
        if let Some(h) = self.idle_icon.take() {
            unsafe {
                let _ = DestroyIcon(HICON(h as *mut _));
            }
        }
        for h in self.frames.drain(..) {
            unsafe {
                let _ = DestroyIcon(HICON(h as *mut _));
            }
        }
        for h in self.overlay_frames.drain(..) {
            unsafe {
                let _ = DestroyIcon(HICON(h as *mut _));
            }
        }
    }
}

#[cfg(windows)]
fn apply_hicon(hwnd_raw: isize, hicon_raw: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, ICON_BIG, ICON_SMALL, WM_SETICON};
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut _);
        let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(hicon_raw)));
        let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(hicon_raw)));
    }
}

#[cfg(windows)]
fn find_own_main_hwnd() -> Option<isize> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
    };
    use windows::core::BOOL;

    struct SearchState {
        pid: u32,
        found: Option<isize>,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let st = &mut *(lparam.0 as *mut SearchState);
        let mut wpid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut wpid));
        if wpid == st.pid && IsWindowVisible(hwnd).as_bool() {
            let owner = GetWindow(hwnd, GW_OWNER).unwrap_or(HWND(std::ptr::null_mut()));
            if owner.0.is_null() {
                st.found = Some(hwnd.0 as isize);
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let mut st = SearchState {
        pid: unsafe { GetCurrentProcessId() },
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut st as *mut SearchState as isize));
    }
    st.found
}

#[cfg(windows)]
fn create_hicon_from_rgba(rgba: &[u8], width: u32, height: u32) -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::CreateIcon;

    let pixel_count = (width * height) as usize;
    if rgba.len() != pixel_count * 4 {
        return None;
    }

    let mut bgra = rgba.to_vec();
    let mut and_mask = Vec::with_capacity(pixel_count);
    for px in bgra.chunks_exact_mut(4) {
        and_mask.push(px[3].wrapping_sub(u8::MAX));
        px.swap(0, 2);
    }

    unsafe {
        CreateIcon(
            None,
            width as i32,
            height as i32,
            1,
            32,
            and_mask.as_ptr(),
            bgra.as_ptr(),
        )
        .ok()
        .filter(|h| !h.0.is_null())
        .map(|h| h.0 as isize)
    }
}

#[cfg(not(windows))]
pub struct TaskbarIconAnimator;

#[cfg(not(windows))]
impl TaskbarIconAnimator {
    pub fn new(_idle_png_bytes: &[u8], _initial_hwnd: Option<isize>) -> Self {
        Self
    }
    pub fn tick(&mut self, _active: bool) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orbital_icon_frames_render_distinct_non_empty_frames() {
        let f0 = render_orbital_icon_frame(64, 0, ORBIT_ICON_FRAMES);
        let f6 = render_orbital_icon_frame(64, 6, ORBIT_ICON_FRAMES);
        assert_eq!(f0.len(), 64 * 64 * 4);
        assert_eq!(f6.len(), 64 * 64 * 4);
        assert!(f0.chunks_exact(4).any(|px| px[3] > 200));
        assert_ne!(f0, f6);

        let ov0 = render_orbital_overlay_frame(16, 0, ORBIT_ICON_FRAMES);
        let ov6 = render_orbital_overlay_frame(16, 6, ORBIT_ICON_FRAMES);
        assert_eq!(ov0.len(), 16 * 16 * 4);
        assert_ne!(ov0, ov6);

        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};
            let h1 = create_hicon_from_rgba(&f0, 64, 64).expect("64x64 HICON creation");
            let h2 = create_hicon_from_rgba(&ov0, 16, 16).expect("16x16 overlay HICON creation");
            unsafe {
                let _ = DestroyIcon(HICON(h1 as *mut _));
                let _ = DestroyIcon(HICON(h2 as *mut _));
            }
        }
    }
}
