#[cfg(not(target_os = "linux"))]
use anyhow::anyhow;
use anyhow::Result;
#[cfg(windows)]
use image::{ImageBuffer, Rgba};
use std::path::Path;
#[cfg(any(windows, target_os = "macos"))]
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

#[cfg(target_os = "linux")]
pub fn capture_screen_and_ocr(out_path: &Path, run_ocr: bool) -> Result<CaptureResult> {
    crate::desktop::linux_capture_screen_for_ocr(out_path, run_ocr)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn capture_screen_and_ocr(_out_path: &Path, _run_ocr: bool) -> Result<CaptureResult> {
    Err(anyhow!("Native screen capture not implemented on this OS"))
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
