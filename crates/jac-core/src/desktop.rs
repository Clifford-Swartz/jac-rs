//! Native Windows Computer-Use Engine for JAC (`jac__desktop_*` tools):
//!   - Pure Win32 `IUIAutomation` interactive accessibility tree extraction (<20ms, zero PowerShell)
//!   - Native GDI screen/window capture + WinRT OCR fallback + Set-of-Mark `[1][2][3]` badge overlay
//!   - Pure Win32 `SendInput` atomic mouse/keyboard/Unicode/hotkey/drag/scroll/focus actuators
//!   - Built-in before/after thumbnail hash stuck-state detector
//!   - 2x zoomed region cropper for dense toolbars & tiny icons

use anyhow::{anyhow, Result};
use image::{imageops::FilterType, ImageBuffer, Rgba};
use parking_lot::Mutex;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct UiElement {
    pub id: usize,
    pub role: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub cx: i32,
    pub cy: i32,
}

#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub is_foreground: bool,
}

static LAST_ELEMENTS: OnceLock<Mutex<Vec<UiElement>>> = OnceLock::new();

fn elem_store() -> &'static Mutex<Vec<UiElement>> {
    LAST_ELEMENTS.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn lookup_element(id: usize) -> Option<UiElement> {
    elem_store().lock().iter().find(|e| e.id == id).cloned()
}

// ---------------------------------------------------------------------------
// 5x7 Bitmap Digit Font for Crisp Zero-Dependency Set-of-Mark Badges
// ---------------------------------------------------------------------------
const DIGITS_5X7: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110], // 0
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110], // 1
    [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111], // 2
    [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110], // 3
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010], // 4
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110], // 5
    [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110], // 6
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000], // 7
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110], // 8
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100], // 9
];

fn stamp_som_badges(img: &mut ImageBuffer<Rgba<u8>, Vec<u8>>, elems: &[UiElement], ox: i32, oy: i32) {
    let iw = img.width() as i32;
    let ih = img.height() as i32;
    if iw <= 0 || ih <= 0 {
        return;
    }
    let border_col = Rgba([255, 200, 0, 255]);
    let bg_col = Rgba([250, 204, 21, 255]); // vivid amber-yellow badge
    let fg_col = Rgba([15, 18, 24, 255]);   // crisp dark text

    for el in elems {
        // Skip elements completely outside the captured monitor rectangle
        if el.x + el.w <= ox || el.y + el.h <= oy || el.x >= ox + iw || el.y >= oy + ih {
            continue;
        }
        let rx0 = (el.x - ox).clamp(0, iw - 1);
        let ry0 = (el.y - oy).clamp(0, ih - 1);
        let rx1 = (el.x + el.w - ox).clamp(0, iw - 1);
        let ry1 = (el.y + el.h - oy).clamp(0, ih - 1);

        // 1px highlight rectangle around element
        for x in rx0..=rx1 {
            if ry0 >= 0 && ry0 < ih { img.put_pixel(x as u32, ry0 as u32, border_col); }
            if ry1 >= 0 && ry1 < ih { img.put_pixel(x as u32, ry1 as u32, border_col); }
        }
        for y in ry0..=ry1 {
            if rx0 >= 0 && rx0 < iw { img.put_pixel(rx0 as u32, y as u32, border_col); }
            if rx1 >= 0 && rx1 < iw { img.put_pixel(rx1 as u32, y as u32, border_col); }
        }

        // 2x-scaled numbered pill at top-left corner of element
        let label = el.id.to_string();
        let scale = 2i32;
        let char_w = 6 * scale;
        let badge_w = label.len() as i32 * char_w + 6;
        let badge_h = 7 * scale + 6;
        let bx = rx0.clamp(0, (iw - badge_w).max(0));
        let by = ry0.clamp(0, (ih - badge_h).max(0));

        for dy in 0..badge_h {
            let py = by + dy;
            if py < 0 || py >= ih { continue; }
            for dx in 0..badge_w {
                let px = bx + dx;
                if px < 0 || px >= iw { continue; }
                let edge = dx == 0 || dy == 0 || dx == badge_w - 1 || dy == badge_h - 1;
                img.put_pixel(px as u32, py as u32, if edge { fg_col } else { bg_col });
            }
        }
        for (ci, ch) in label.chars().enumerate() {
            let Some(d) = ch.to_digit(10) else { continue };
            let glyph = &DIGITS_5X7[d as usize];
            let gx0 = bx + 4 + (ci as i32) * char_w;
            let gy0 = by + 3;
            for (row, &bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits >> (4 - col)) & 1 == 1 {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                let px = gx0 + col * scale + sx;
                                let py = gy0 + (row as i32) * scale + sy;
                                if px >= 0 && px < iw && py >= 0 && py < ih {
                                    img.put_pixel(px as u32, py as u32, fg_col);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
fn list_windows_internal(include_iconic: bool) -> Vec<WindowInfo> {
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
        IsIconic, IsWindowVisible,
    };
    use windows::core::BOOL;

    struct Ctx {
        fg: isize,
        include_iconic: bool,
        out: Vec<WindowInfo>,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let iconic = IsIconic(hwnd).as_bool();
        if iconic && !ctx.include_iconic {
            return BOOL(1);
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return BOOL(1);
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, &mut buf);
        if got <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..got as usize]).trim().to_string();
        if title.is_empty() || title == "Program Manager" {
            return BOOL(1);
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_ok() {
            let w = rc.right - rc.left;
            let h = rc.bottom - rc.top;
            if iconic || (w >= 80 && h >= 50) {
                let raw_h = hwnd.0 as isize;
                ctx.out.push(WindowInfo {
                    hwnd: raw_h,
                    title,
                    x: rc.left,
                    y: rc.top,
                    w,
                    h,
                    is_foreground: raw_h == ctx.fg,
                });
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        fg: unsafe { GetForegroundWindow().0 as isize },
        include_iconic,
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.out
}

#[cfg(windows)]
pub fn list_visible_windows() -> Vec<WindowInfo> {
    list_windows_internal(false)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn list_visible_windows() -> Vec<WindowInfo> {
    Vec::new()
}

#[cfg(windows)]
fn capture_region_rgba(x: i32, y: i32, w: u32, h: u32) -> Result<ImageBuffer<Rgba<u8>, Vec<u8>>> {
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };

    let buf = unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(anyhow!("GetDC(NULL) failed"));
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmp = CreateCompatibleBitmap(screen_dc, w as i32, h as i32);
        let old = SelectObject(mem_dc, bmp.into());
        let _ = BitBlt(mem_dc, 0, 0, w as i32, h as i32, Some(screen_dc), x, y, SRCCOPY);
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let lines = GetDIBits(mem_dc, bmp, 0, h, Some(buf.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        if lines == 0 {
            return Err(anyhow!("GetDIBits returned 0"));
        }
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        buf
    };
    ImageBuffer::from_raw(w, h, buf).ok_or_else(|| anyhow!("ImageBuffer size mismatch"))
}

#[cfg(windows)]
fn monitor_rect_for_hwnd(target_hwnd: Option<isize>) -> (i32, i32, i32, i32) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
    };
    unsafe {
        let hwnd = match target_hwnd {
            Some(h) if h != 0 => HWND(h as *mut core::ffi::c_void),
            _ => GetForegroundWindow(),
        };
        if !hwnd.0.is_null() {
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_invalid() {
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                    let mw = mi.rcMonitor.right - mi.rcMonitor.left;
                    let mh = mi.rcMonitor.bottom - mi.rcMonitor.top;
                    if mw > 0 && mh > 0 {
                        return (mi.rcMonitor.left, mi.rcMonitor.top, mw, mh);
                    }
                }
            }
        }
        let sw = GetSystemMetrics(SM_CXSCREEN).max(1);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(1);
        (0, 0, sw, sh)
    }
}

#[cfg(windows)]
fn quick_screen_hash() -> u64 {
    let (mx, my, mw, mh) = monitor_rect_for_hwnd(None);
    let Ok(img) = capture_region_rgba(mx, my, mw as u32, mh as u32) else { return 0 };
    let small = image::imageops::resize(&img, 48, 27, FilterType::Nearest);
    let mut hash: u64 = 0xcbf29ce484222325;
    for px in small.pixels() {
        // Quantize lightly to ignore 1-bit dithering / cursor blink
        let q = ((px[0] >> 4) as u64) | (((px[1] >> 4) as u64) << 4) | (((px[2] >> 4) as u64) << 8);
        hash ^= q;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(windows)]
struct ComInitGuard(bool);

#[cfg(windows)]
impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
fn extract_uia_elements(target_hwnd: isize, max_elems: usize) -> Vec<UiElement> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_ButtonControlTypeId,
        UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId, UIA_EditControlTypeId,
        UIA_HyperlinkControlTypeId, UIA_ListItemControlTypeId, UIA_MenuItemControlTypeId,
        UIA_RadioButtonControlTypeId, UIA_TabItemControlTypeId, UIA_TreeItemControlTypeId,
    };

    let mut out = Vec::new();
    unsafe {
        let com_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _com_guard = ComInitGuard(com_hr.is_ok());
        let Ok(uia): Result<IUIAutomation, _> = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else {
            return out;
        };
        let Ok(root) = uia.ElementFromHandle(HWND(target_hwnd as *mut core::ffi::c_void)) else {
            return out;
        };
        let Ok(cond) = uia.CreateTrueCondition() else { return out };
        let Ok(arr) = root.FindAll(TreeScope_Descendants, &cond) else { return out };
        let len = arr.Length().unwrap_or(0).min(1200);
        for i in 0..len {
            if out.len() >= max_elems {
                break;
            }
            let Ok(el) = arr.GetElement(i) else { continue };
            if el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(true) {
                continue;
            }
            if !el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true) {
                continue;
            }
            let Ok(ct) = el.CurrentControlType() else { continue };
            let role = if ct == UIA_ButtonControlTypeId {
                "Button"
            } else if ct == UIA_EditControlTypeId {
                "Edit"
            } else if ct == UIA_HyperlinkControlTypeId {
                "Link"
            } else if ct == UIA_MenuItemControlTypeId {
                "MenuItem"
            } else if ct == UIA_TabItemControlTypeId {
                "Tab"
            } else if ct == UIA_CheckBoxControlTypeId {
                "CheckBox"
            } else if ct == UIA_RadioButtonControlTypeId {
                "Radio"
            } else if ct == UIA_ComboBoxControlTypeId {
                "ComboBox"
            } else if ct == UIA_ListItemControlTypeId {
                "ListItem"
            } else if ct == UIA_TreeItemControlTypeId {
                "TreeItem"
            } else {
                continue;
            };
            let Ok(rc) = el.CurrentBoundingRectangle() else { continue };
            let w = rc.right - rc.left;
            let h = rc.bottom - rc.top;
            if w < 6 || h < 6 || w > 2400 || h > 1000 {
                continue;
            }
            let name = el
                .CurrentName()
                .map(|b| b.to_string())
                .unwrap_or_default()
                .trim()
                .replace('\n', " ")
                .chars()
                .take(64)
                .collect::<String>();
            if name.is_empty() && role != "Edit" && role != "ComboBox" {
                continue;
            }
            // Deduplicate overlapping identical centers
            let cx = rc.left + w / 2;
            let cy = rc.top + h / 2;
            if out.iter().any(|e: &UiElement| (e.cx - cx).abs() < 6 && (e.cy - cy).abs() < 6) {
                continue;
            }
            out.push(UiElement {
                id: out.len() + 1,
                role: role.to_string(),
                name,
                x: rc.left,
                y: rc.top,
                w,
                h,
                cx,
                cy,
            });
        }
    }
    out
}

#[cfg(windows)]
pub fn desktop_observe(out_png: &Path, window_query: Option<&str>, include_som: bool) -> Result<(String, String)> {
    let t0 = Instant::now();
    let wins = list_visible_windows();

    let chosen = if let Some(q) = window_query.filter(|s| !s.trim().is_empty()) {
        let ql = q.to_lowercase();
        wins.iter().find(|w| w.title.to_lowercase().contains(&ql)).cloned()
    } else {
        wins.iter().find(|w| w.is_foreground).cloned().or_else(|| wins.first().cloned())
    };

    let (mon_x, mon_y, mon_w, mon_h) = monitor_rect_for_hwnd(chosen.as_ref().map(|w| w.hwnd));

    let mut elems = if let Some(ref w) = chosen {
        extract_uia_elements(w.hwnd, 72)
    } else {
        Vec::new()
    };

    // Capture the monitor hosting the target window (multi-monitor aware)
    let mut img = capture_region_rgba(mon_x, mon_y, mon_w as u32, mon_h as u32)?;

    if let Some(p) = out_png.parent() {
        let _ = std::fs::create_dir_all(p);
    }

    // If UIA returned very few elements (e.g., custom canvas/WebGL/Electron without a11y), augment with WinRT OCR lines
    if elems.len() < 5 {
        if img.save(out_png).is_ok() {
            if let Ok(ocr_lines) = crate::win_native::winrt_ocr_file(out_png) {
                for line in ocr_lines.into_iter().take(60) {
                    let abs_x = mon_x + line.x;
                    let abs_y = mon_y + line.y;
                    let cx = abs_x + line.w / 2;
                    let cy = abs_y + line.h / 2;
                    if elems.iter().any(|e| (e.cx - cx).abs() < 10 && (e.cy - cy).abs() < 10) {
                        continue;
                    }
                    elems.push(UiElement {
                        id: elems.len() + 1,
                        role: "Text".into(),
                        name: line.text.chars().take(64).collect(),
                        x: abs_x,
                        y: abs_y,
                        w: line.w,
                        h: line.h,
                        cx,
                        cy,
                    });
                }
            }
        }
    }

    if include_som && !elems.is_empty() {
        stamp_som_badges(&mut img, &elems, mon_x, mon_y);
    }
    let cap_w = img.width();
    let cap_h = img.height();
    // Downscale wide screenshots slightly (max 1920px wide) so vision token budget stays sharp & fast
    let save_img = if cap_w > 1920 {
        let nh = ((cap_h as f64) * (1920.0 / cap_w as f64)).round() as u32;
        image::imageops::resize(&img, 1920, nh.max(1), FilterType::Triangle)
    } else {
        img
    };
    let sent_w = save_img.width();
    let sent_h = save_img.height();
    save_img.save(out_png)?;

    *elem_store().lock() = elems.clone();

    let scale_note = if sent_w != cap_w || sent_h != cap_h {
        format!(
            " [image downscaled {}x{} -> {}x{}; element coords remain real screen pixels]",
            cap_w, cap_h, sent_w, sent_h
        )
    } else {
        String::new()
    };
    let mon_note = if mon_x != 0 || mon_y != 0 {
        format!(" at monitor origin ({mon_x},{mon_y})")
    } else {
        String::new()
    };
    let mut text = format!(
        "Desktop observed ({}x{}{}, {}ms){}. Set-of-Mark badges [1..{}] stamped on image.\n",
        mon_w,
        mon_h,
        mon_note,
        t0.elapsed().as_millis(),
        scale_note,
        elems.len()
    );
    if let Some(ref w) = chosen {
        text.push_str(&format!("Target window: \"{}\" ({}x{} at {},{})\n", w.title, w.w, w.h, w.x, w.y));
    }
    let win_list: Vec<String> = wins.iter().take(12).map(|w| {
        if w.is_foreground { format!("[FG] {}", w.title) } else { w.title.clone() }
    }).collect();
    text.push_str(&format!("Visible windows: {}\n", win_list.join(" | ")));
    text.push_str("Interactive elements (prefer `elem_id` in jac__desktop_act):\n");
    for el in &elems {
        text.push_str(&format!(
            "  [{}] {} {:?} center=({},{}) box=({},{},{}x{})\n",
            el.id, el.role, el.name, el.cx, el.cy, el.x, el.y, el.w, el.h
        ));
    }
    Ok((text, out_png.to_string_lossy().to_string()))
}

#[cfg(windows)]
pub fn desktop_crop(out_png: &Path, x: i32, y: i32, w: u32, h: u32) -> Result<(String, String)> {
    let cw = w.clamp(16, 2000);
    let ch = h.clamp(16, 1400);
    let img = capture_region_rgba(x, y, cw, ch)?;
    let scale = (2.0f64)
        .min(1920.0 / cw as f64)
        .min(1440.0 / ch as f64);
    let zw = ((cw as f64) * scale).round().max(1.0) as u32;
    let zh = ((ch as f64) * scale).round().max(1.0) as u32;
    let zoomed = image::imageops::resize(&img, zw, zh, FilterType::Lanczos3);
    if let Some(p) = out_png.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    zoomed.save(out_png)?;
    Ok((
        format!(
            "Cropped region ({x},{y} {cw}x{ch}) scaled {:.2}x -> {zw}x{zh} ({})",
            scale,
            out_png.display()
        ),
        out_png.to_string_lossy().to_string(),
    ))
}

#[cfg(windows)]
fn vk_from_name(key: &str) -> Option<u16> {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let k = key.trim().to_lowercase();
    let vk: VIRTUAL_KEY = match k.as_str() {
        "ctrl" | "control" => VK_CONTROL,
        "alt" | "menu" => VK_MENU,
        "shift" => VK_SHIFT,
        "win" | "super" | "meta" | "cmd" => VK_LWIN,
        "enter" | "return" => VK_RETURN,
        "tab" => VK_TAB,
        "esc" | "escape" => VK_ESCAPE,
        "space" => VK_SPACE,
        "backspace" | "bs" => VK_BACK,
        "delete" | "del" => VK_DELETE,
        "insert" | "ins" => VK_INSERT,
        "printscreen" | "prtsc" | "prtscr" | "snapshot" => VK_SNAPSHOT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" | "pgup" => VK_PRIOR,
        "pagedown" | "pgdn" => VK_NEXT,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "-" | "minus" => VK_OEM_MINUS,
        "=" | "plus" | "equal" | "equals" => VK_OEM_PLUS,
        "[" | "lbracket" => VK_OEM_4,
        "]" | "rbracket" => VK_OEM_6,
        ";" | "semicolon" => VK_OEM_1,
        "'" | "quote" | "apostrophe" => VK_OEM_7,
        "," | "comma" => VK_OEM_COMMA,
        "." | "period" | "dot" => VK_OEM_PERIOD,
        "/" | "slash" => VK_OEM_2,
        "\\" | "backslash" => VK_OEM_5,
        "`" | "grave" | "backtick" | "tilde" => VK_OEM_3,
        "f1" => VK_F1, "f2" => VK_F2, "f3" => VK_F3, "f4" => VK_F4,
        "f5" => VK_F5, "f6" => VK_F6, "f7" => VK_F7, "f8" => VK_F8,
        "f9" => VK_F9, "f10" => VK_F10, "f11" => VK_F11, "f12" => VK_F12,
        _ if k.len() == 1 => {
            let b = k.as_bytes()[0];
            if b.is_ascii_alphanumeric() {
                return Some(b.to_ascii_uppercase() as u16);
            }
            return None;
        }
        _ => return None,
    };
    Some(vk.0)
}

#[cfg(windows)]
fn is_extended_vk(vk: u16) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let v = VIRTUAL_KEY(vk);
    matches!(
        v,
        VK_UP
            | VK_DOWN
            | VK_LEFT
            | VK_RIGHT
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
            | VK_INSERT
            | VK_DELETE
            | VK_LWIN
            | VK_RWIN
            | VK_SNAPSHOT
            | VK_RCONTROL
            | VK_RMENU
    )
}

#[cfg(windows)]
fn send_inputs_checked(inputs: &[windows::Win32::UI::Input::KeyboardAndMouse::INPUT]) -> Result<()> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT};
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if (sent as usize) < inputs.len() {
        return Err(anyhow!(
            "SendInput only delivered {sent}/{} events (blocked by UIPI/elevated target window or locked desktop)",
            inputs.len()
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn send_mouse_btn(down_flag: u32, up_flag: u32) -> Result<()> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEINPUT,
    };
    let inputs = [
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT { dwFlags: MOUSE_EVENT_FLAGS(down_flag), ..Default::default() },
            },
        },
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT { dwFlags: MOUSE_EVENT_FLAGS(up_flag), ..Default::default() },
            },
        },
    ];
    send_inputs_checked(&inputs)
}

#[cfg(windows)]
fn shell_execute_open(target: &str) -> Result<()> {
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut core::ffi::c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let file: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let rc = unsafe {
        ShellExecuteW(
            core::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            core::ptr::null(),
            core::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    if rc <= 32 {
        return Err(anyhow!("ShellExecuteW failed to open {:?} (code {rc})", target));
    }
    Ok(())
}

#[cfg(windows)]
pub fn desktop_act(args: &serde_json::Value) -> Result<String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SetCursorPos,
        SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
    if action.is_empty() {
        return Err(anyhow!("Missing required `action`"));
    }

    let resolve_xy = |a: &serde_json::Value| -> Result<(i32, i32, String)> {
        if let Some(eid) = a.get("elem_id").and_then(|v| v.as_u64()) {
            let el = lookup_element(eid as usize)
                .ok_or_else(|| anyhow!("elem_id [{eid}] not found — call jac__desktop_observe first"))?;
            return Ok((el.cx, el.cy, format!("[{eid}] {} {:?}", el.role, el.name)));
        }
        let x = a.get("x").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("Provide `elem_id` or `x`,`y`"))? as i32;
        let y = a.get("y").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("Provide `elem_id` or `x`,`y`"))? as i32;
        Ok((x, y, format!("({x},{y})")))
    };

    let fast = args.get("fast").and_then(|v| v.as_bool()).unwrap_or(false);
    let check_visual = !fast
        && matches!(
            action.as_str(),
            "click" | "double_click" | "right_click" | "drag" | "scroll" | "type_text" | "hotkey" | "focus_window"
        );
    let before_hash = if check_visual { quick_screen_hash() } else { 0 };

    let mut summary = match action.as_str() {
        "click" => {
            let (x, y, lbl) = resolve_xy(args)?;
            unsafe { let _ = SetCursorPos(x, y); }
            std::thread::sleep(Duration::from_millis(25));
            send_mouse_btn(MOUSEEVENTF_LEFTDOWN.0, MOUSEEVENTF_LEFTUP.0)?;
            format!("Clicked {lbl} at ({x},{y})")
        }
        "double_click" => {
            let (x, y, lbl) = resolve_xy(args)?;
            unsafe { let _ = SetCursorPos(x, y); }
            std::thread::sleep(Duration::from_millis(25));
            send_mouse_btn(MOUSEEVENTF_LEFTDOWN.0, MOUSEEVENTF_LEFTUP.0)?;
            std::thread::sleep(Duration::from_millis(45));
            send_mouse_btn(MOUSEEVENTF_LEFTDOWN.0, MOUSEEVENTF_LEFTUP.0)?;
            format!("Double-clicked {lbl} at ({x},{y})")
        }
        "right_click" => {
            let (x, y, lbl) = resolve_xy(args)?;
            unsafe { let _ = SetCursorPos(x, y); }
            std::thread::sleep(Duration::from_millis(25));
            send_mouse_btn(MOUSEEVENTF_RIGHTDOWN.0, MOUSEEVENTF_RIGHTUP.0)?;
            format!("Right-clicked {lbl} at ({x},{y})")
        }
        "move" => {
            let (x, y, lbl) = resolve_xy(args)?;
            unsafe { let _ = SetCursorPos(x, y); }
            format!("Moved cursor to {lbl} ({x},{y})")
        }
        "drag" => {
            let (x1, y1, lbl) = resolve_xy(args)?;
            let x2 = args.get("x2").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("Missing x2"))? as i32;
            let y2 = args.get("y2").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("Missing y2"))? as i32;
            unsafe {
                let _ = SetCursorPos(x1, y1);
            }
            std::thread::sleep(Duration::from_millis(30));
            let down = [INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: MOUSEEVENTF_LEFTDOWN, ..Default::default() } },
            }];
            send_inputs_checked(&down)?;
            for step in 1..=10i64 {
                let ix = (x1 as i64 + ((x2 as i64 - x1 as i64) * step) / 10) as i32;
                let iy = (y1 as i64 + ((y2 as i64 - y1 as i64) * step) / 10) as i32;
                unsafe { let _ = SetCursorPos(ix, iy); }
                std::thread::sleep(Duration::from_millis(12));
            }
            let up = [INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: MOUSEEVENTF_LEFTUP, ..Default::default() } },
            }];
            send_inputs_checked(&up)?;
            format!("Dragged from {lbl} ({x1},{y1}) to ({x2},{y2})")
        }
        "scroll" => {
            if args.get("elem_id").is_some() || args.get("x").is_some() {
                let (x, y, _) = resolve_xy(args)?;
                unsafe { let _ = SetCursorPos(x, y); }
            }
            let amount = args.get("amount").and_then(|v| v.as_i64()).unwrap_or(-3).clamp(-50, 50) as i32;
            let wheel_delta = (amount * 120) as u32;
            let inp = [INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        mouseData: wheel_delta,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        ..Default::default()
                    },
                },
            }];
            send_inputs_checked(&inp)?;
            format!("Scrolled {amount} notches")
        }
        "type_text" => {
            let txt = args.get("text").and_then(|v| v.as_str()).ok_or_else(|| anyhow!("Missing `text`"))?;
            let mut batch: Vec<INPUT> = Vec::with_capacity(64);
            let mut chars_in_batch = 0usize;
            let mut chars_iter = txt.chars().peekable();
            while let Some(ch) = chars_iter.next() {
                if ch == '\r' {
                    if chars_iter.peek() == Some(&'\n') {
                        chars_iter.next();
                    }
                    batch.push(INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_RETURN, ..Default::default() } },
                    });
                    batch.push(INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_RETURN, dwFlags: KEYEVENTF_KEYUP, ..Default::default() } },
                    });
                } else if ch == '\n' {
                    batch.push(INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_RETURN, ..Default::default() } },
                    });
                    batch.push(INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_RETURN, dwFlags: KEYEVENTF_KEYUP, ..Default::default() } },
                    });
                } else if ch == '\t' {
                    batch.push(INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_TAB, ..Default::default() } },
                    });
                    batch.push(INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_TAB, dwFlags: KEYEVENTF_KEYUP, ..Default::default() } },
                    });
                } else {
                    let mut u16_buf = [0u16; 2];
                    for &unit in ch.encode_utf16(&mut u16_buf).iter() {
                        batch.push(INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wScan: unit,
                                    dwFlags: KEYEVENTF_UNICODE,
                                    ..Default::default()
                                },
                            },
                        });
                        batch.push(INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wScan: unit,
                                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                                    ..Default::default()
                                },
                            },
                        });
                    }
                }
                chars_in_batch += 1;
                if chars_in_batch >= 32 {
                    send_inputs_checked(&batch)?;
                    batch.clear();
                    chars_in_batch = 0;
                    std::thread::sleep(Duration::from_millis(8));
                }
            }
            if !batch.is_empty() {
                send_inputs_checked(&batch)?;
            }
            format!("Typed {} characters", txt.chars().count())
        }
        "hotkey" => {
            let keys: Vec<String> = args
                .get("keys")
                .and_then(|v| v.as_array())
                .ok_or_else(|| anyhow!("Missing `keys` array, e.g. [\"ctrl\", \"s\"]"))?
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect();
            if keys.is_empty() {
                return Err(anyhow!("`keys` array must not be empty"));
            }
            let vks: Vec<u16> = keys
                .iter()
                .map(|k| vk_from_name(k).ok_or_else(|| anyhow!("Unknown key: {k}")))
                .collect::<Result<Vec<_>>>()?;
            let mut inputs = Vec::with_capacity(vks.len() * 2);
            for &vk in &vks {
                let flags = if is_extended_vk(vk) { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), dwFlags: flags, ..Default::default() } },
                });
            }
            for &vk in vks.iter().rev() {
                let flags = if is_extended_vk(vk) {
                    KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP
                } else {
                    KEYEVENTF_KEYUP
                };
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), dwFlags: flags, ..Default::default() },
                    },
                });
            }
            send_inputs_checked(&inputs)?;
            format!("Pressed hotkey {}", keys.join("+"))
        }
        "focus_window" => {
            let q = args.get("window").and_then(|v| v.as_str()).ok_or_else(|| anyhow!("Missing `window` title substring"))?;
            let ql = q.to_lowercase();
            let wins = list_windows_internal(true);
            let w = wins
                .iter()
                .find(|w| w.title.to_lowercase().contains(&ql))
                .ok_or_else(|| anyhow!("No visible or minimized window matching {:?}", q))?;
            let h = HWND(w.hwnd as *mut core::ffi::c_void);
            let focused = unsafe {
                if IsIconic(h).as_bool() {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
                let cur_tid = GetCurrentThreadId();
                let fg_hwnd = GetForegroundWindow();
                let fg_tid = if !fg_hwnd.0.is_null() {
                    GetWindowThreadProcessId(fg_hwnd, None)
                } else {
                    0
                };
                let target_tid = GetWindowThreadProcessId(h, None);
                let attached_fg = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
                let attached_tgt = target_tid != 0
                    && target_tid != cur_tid
                    && target_tid != fg_tid
                    && AttachThreadInput(cur_tid, target_tid, true).as_bool();
                let _ = BringWindowToTop(h);
                let _ = SetForegroundWindow(h);
                if attached_tgt {
                    let _ = AttachThreadInput(cur_tid, target_tid, false);
                }
                if attached_fg {
                    let _ = AttachThreadInput(cur_tid, fg_tid, false);
                }
                std::thread::sleep(Duration::from_millis(40));
                GetForegroundWindow() == h
            };
            if !focused {
                return Err(anyhow!(
                    "Failed to bring window {:?} to foreground (GetForegroundWindow mismatch — target may be elevated/UIPI or focus-locked)",
                    w.title
                ));
            }
            format!("Focused window {:?}", w.title)
        }
        "launch_app" => {
            let app = args.get("text").or_else(|| args.get("window")).and_then(|v| v.as_str()).ok_or_else(|| anyhow!("Missing app path/name in `text`"))?;
            shell_execute_open(app)?;
            format!("Launched {app}")
        }
        "wait" => {
            let ms = args.get("ms").and_then(|v| v.as_u64()).unwrap_or(500).min(10_000);
            std::thread::sleep(Duration::from_millis(ms));
            format!("Waited {ms}ms")
        }
        other => return Err(anyhow!("Unknown desktop action: {other}")),
    };

    if check_visual {
        std::thread::sleep(Duration::from_millis(240));
        let after_hash = quick_screen_hash();
        if before_hash != 0 && after_hash == before_hash {
            summary.push_str(" [NOTE: Screen pixels unchanged after action — verify window focus, try scroll/hotkey/CLI, or re-observe]");
        } else {
            summary.push_str(" [OK: Screen updated]");
        }
    }
    Ok(summary)
}

// ---------------------------------------------------------------------------
// Native macOS (Apple Silicon) Computer-Use Backend
// Uses built-in `screencapture`, JXA System Events (AXUIElement), and CoreGraphics CGEvent.
// Zero extra Homebrew/Cargo dependencies; Retina-aware logical coordinates.
// ---------------------------------------------------------------------------
#[cfg(target_os = "macos")]
fn mac_jxa_observe(window_query: Option<&str>) -> serde_json::Value {
    let q_json = serde_json::to_string(window_query.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
    let script = format!(
        r#"
ObjC.import('AppKit');
const query = {q_json}.toLowerCase();
const se = Application('System Events');
const screen = $.NSScreen.mainScreen.frame;
const sw = Math.round(screen.size.width);
const sh = Math.round(screen.size.height);

const wins = [];
let targetProc = null;
let targetWin = null;
const procs = se.applicationProcesses.whose({{ backgroundOnly: false }})();
for (let i = 0; i < procs.length; i++) {{
  try {{
    const p = procs[i];
    const pname = p.name();
    const fg = !!p.frontmost();
    const pws = p.windows();
    for (let j = 0; j < pws.length; j++) {{
      try {{
        const w = pws[j];
        const title = (w.name() || pname || '').toString();
        const pos = w.position();
        const sz = w.size();
        if (!pos || !sz || sz[0] < 80 || sz[1] < 50) continue;
        const label = title && title !== pname ? (pname + ' — ' + title) : pname;
        wins.push({{ title: label, app: pname, x: pos[0], y: pos[1], w: sz[0], h: sz[1], fg: fg && j === 0 }});
        if (!targetWin && query && label.toLowerCase().includes(query)) {{ targetProc = p; targetWin = w; }}
        if (!targetWin && !query && fg && j === 0) {{ targetProc = p; targetWin = w; }}
      }} catch (_) {{}}
    }}
  }} catch (_) {{}}
}}

const elems = [];
const wantRoles = new Set([
  'AXButton','AXTextField','AXTextArea','AXLink','AXMenuItem','AXTab','AXCheckBox',
  'AXRadioButton','AXPopUpButton','AXComboBox','AXMenuButton','AXStaticText'
]);
if (targetWin) {{
  try {{
    const all = targetWin.entireContents();
    const limit = Math.min(all.length, 450);
    for (let i = 0; i < limit && elems.length < 72; i++) {{
      try {{
        const el = all[i];
        const role = (el.role() || '').toString();
        if (!wantRoles.has(role)) continue;
        const pos = el.position();
        const sz = el.size();
        if (!pos || !sz || sz[0] < 6 || sz[1] < 6 || sz[0] > sw || sz[1] > sh) continue;
        let name = '';
        try {{ name = (el.title() || '').toString(); }} catch (_) {{}}
        if (!name) {{ try {{ name = (el.description() || '').toString(); }} catch (_) {{}} }}
        if (!name) {{ try {{ name = (el.value() || '').toString(); }} catch (_) {{}} }}
        name = name.replace(/\s+/g, ' ').trim().slice(0, 64);
        if (!name && role !== 'AXTextField' && role !== 'AXTextArea') continue;
        if (role === 'AXStaticText' && name.length < 2) continue;
        const cx = Math.round(pos[0] + sz[0] / 2);
        const cy = Math.round(pos[1] + sz[1] / 2);
        if (elems.some(e => Math.abs(e.cx - cx) < 8 && Math.abs(e.cy - cy) < 8)) continue;
        elems.push({{
          id: elems.length + 1,
          role: role.replace(/^AX/, ''),
          name: name,
          x: Math.round(pos[0]), y: Math.round(pos[1]),
          w: Math.round(sz[0]), h: Math.round(sz[1]),
          cx: cx, cy: cy
        }});
      }} catch (_) {{}}
    }}
  }} catch (_) {{}}
}}
JSON.stringify({{ sw, sh, wins: wins.slice(0, 14), elems }});
"#
    );
    let out = std::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            serde_json::from_slice(&o.stdout).unwrap_or_else(|_| serde_json::json!({}))
        }
        _ => serde_json::json!({}),
    }
}

#[cfg(target_os = "macos")]
pub fn list_visible_windows() -> Vec<WindowInfo> {
    let v = mac_jxa_observe(None);
    v.get("wins")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(i, w)| WindowInfo {
                    hwnd: i as isize,
                    title: w.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    x: w.get("x").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
                    y: w.get("y").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
                    w: w.get("w").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
                    h: w.get("h").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
                    is_foreground: w.get("fg").and_then(|x| x.as_bool()).unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn mac_quick_screen_hash() -> u64 {
    let tmp = std::env::temp_dir().join("jac_mac_hash.png");
    let ok = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png"])
        .arg(&tmp)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        return 0;
    }
    let Ok(dyn_img) = image::open(&tmp) else { return 0 };
    let _ = std::fs::remove_file(&tmp);
    let small = image::imageops::resize(&dyn_img.to_rgba8(), 48, 27, FilterType::Nearest);
    let mut hash: u64 = 0xcbf29ce484222325;
    for px in small.pixels() {
        let q = ((px[0] >> 4) as u64) | (((px[1] >> 4) as u64) << 4) | (((px[2] >> 4) as u64) << 8);
        hash ^= q;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(target_os = "macos")]
pub fn desktop_observe(out_png: &Path, window_query: Option<&str>, include_som: bool) -> Result<(String, String)> {
    let t0 = Instant::now();
    if let Some(p) = out_png.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let st = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png"])
        .arg(out_png)
        .status()
        .map_err(|e| anyhow!("screencapture failed: {e}"))?;
    if !st.success() {
        return Err(anyhow!(
            "macOS screencapture failed — grant Screen Recording permission in System Settings -> Privacy & Security"
        ));
    }

    let jxa = mac_jxa_observe(window_query);
    let raw_img = image::open(out_png)?.to_rgba8();
    let sw = jxa.get("sw").and_then(|x| x.as_u64()).unwrap_or(raw_img.width() as u64).max(1) as u32;
    let sh = jxa.get("sh").and_then(|x| x.as_u64()).unwrap_or(raw_img.height() as u64).max(1) as u32;

    // Normalize Retina (2x) capture directly to logical screen points so Set-of-Mark badges
    // and CGEvent click coordinates match 1:1 with zero Retina scaling drift!
    let mut img = if raw_img.width() != sw || raw_img.height() != sh {
        image::imageops::resize(&raw_img, sw, sh, FilterType::Triangle)
    } else {
        raw_img
    };

    let mut elems = Vec::new();
    if let Some(arr) = jxa.get("elems").and_then(|x| x.as_array()) {
        for e in arr {
            elems.push(UiElement {
                id: e.get("id").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                role: e.get("role").and_then(|x| x.as_str()).unwrap_or("UI").to_string(),
                name: e.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                x: e.get("x").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
                y: e.get("y").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
                w: e.get("w").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
                h: e.get("h").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
                cx: e.get("cx").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
                cy: e.get("cy").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
            });
        }
    }

    if include_som && !elems.is_empty() {
        stamp_som_badges(&mut img, &elems, 0, 0);
    }
    let save_img = if img.width() > 1920 {
        let nh = ((img.height() as f64) * (1920.0 / img.width() as f64)).round() as u32;
        image::imageops::resize(&img, 1920, nh.max(1), FilterType::Triangle)
    } else {
        img
    };
    save_img.save(out_png)?;
    *elem_store().lock() = elems.clone();

    let mut text = format!(
        "macOS desktop observed ({}x{} logical pts, {}ms). Set-of-Mark badges [1..{}] stamped on image.\n",
        sw,
        sh,
        t0.elapsed().as_millis(),
        elems.len()
    );
    let win_list: Vec<String> = jxa
        .get("wins")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .map(|w| {
                    let t = w.get("title").and_then(|x| x.as_str()).unwrap_or("");
                    if w.get("fg").and_then(|x| x.as_bool()).unwrap_or(false) {
                        format!("[FG] {t}")
                    } else {
                        t.to_string()
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    if !win_list.is_empty() {
        text.push_str(&format!("Visible windows: {}\n", win_list.join(" | ")));
    }
    if elems.is_empty() {
        text.push_str("(No Accessibility elements returned — grant Accessibility permission to JAC in System Settings -> Privacy & Security, or click via visual coordinates.)\n");
    } else {
        text.push_str("Interactive elements (prefer `elem_id` in jac__desktop_act):\n");
        for el in &elems {
            text.push_str(&format!(
                "  [{}] {} {:?} center=({},{}) box=({},{},{}x{})\n",
                el.id, el.role, el.name, el.cx, el.cy, el.x, el.y, el.w, el.h
            ));
        }
    }
    Ok((text, out_png.to_string_lossy().to_string()))
}

#[cfg(target_os = "macos")]
pub fn desktop_crop(out_png: &Path, x: i32, y: i32, w: u32, h: u32) -> Result<(String, String)> {
    let w = w.clamp(16, 1920);
    let h = h.clamp(16, 1200);
    if let Some(p) = out_png.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let rect_arg = format!("{x},{y},{w},{h}");
    let st = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png", "-R", &rect_arg])
        .arg(out_png)
        .status()
        .map_err(|e| anyhow!("screencapture crop failed: {e}"))?;
    if !st.success() {
        return Err(anyhow!("macOS screencapture region crop failed"));
    }
    let img = image::open(out_png)?.to_rgba8();
    let scale = (2.0f64).min(1920.0 / w as f64).min(1200.0 / h as f64);
    let zw = ((w as f64) * scale).round().max(1.0) as u32;
    let zh = ((h as f64) * scale).round().max(1.0) as u32;
    let zoom = image::imageops::resize(&img, zw, zh, FilterType::Lanczos3);
    zoom.save(out_png)?;
    Ok((
        format!("Captured 2x-zoomed macOS region ({x},{y},{w}x{h}) -> {}", out_png.display()),
        out_png.to_string_lossy().to_string(),
    ))
}

#[cfg(target_os = "macos")]
fn mac_run_cgevent(swift_body: &str) -> Result<()> {
    let src = format!("import CoreGraphics\nimport Foundation\n{swift_body}\n");
    let st = std::process::Command::new("/usr/bin/swift")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(src.as_bytes());
            }
            child.wait_with_output()
        })
        .map_err(|e| anyhow!("macOS CGEvent dispatch failed: {e}"))?;
    if !st.status.success() {
        let err = String::from_utf8_lossy(&st.stderr);
        return Err(anyhow!("macOS CGEvent error: {}", err.chars().take(240).collect::<String>()));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn desktop_act(args: &serde_json::Value) -> Result<String> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
    if action.is_empty() {
        return Err(anyhow!("Missing required `action`"));
    }
    let resolve_xy = |a: &serde_json::Value| -> Result<(i32, i32, String)> {
        if let Some(eid) = a.get("elem_id").and_then(|v| v.as_u64()) {
            let el = lookup_element(eid as usize)
                .ok_or_else(|| anyhow!("elem_id [{eid}] not found — call jac__desktop_observe first"))?;
            return Ok((el.cx, el.cy, format!("[{eid}] {} {:?}", el.role, el.name)));
        }
        let x = a.get("x").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("Provide `elem_id` or `x`,`y`"))? as i32;
        let y = a.get("y").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("Provide `elem_id` or `x`,`y`"))? as i32;
        Ok((x, y, format!("({x},{y})")))
    };

    let fast = args.get("fast").and_then(|v| v.as_bool()).unwrap_or(false);
    let check_visual = !fast
        && matches!(
            action.as_str(),
            "click" | "double_click" | "right_click" | "drag" | "scroll" | "type_text" | "hotkey" | "focus_window"
        );
    let before_hash = if check_visual { mac_quick_screen_hash() } else { 0 };

    let mut summary = match action.as_str() {
        "click" => {
            let (x, y, lbl) = resolve_xy(args)?;
            mac_run_cgevent(&format!(
                "let p = CGPoint(x: {x}, y: {y}); \
                 CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap); \
                 usleep(20000); \
                 CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap); \
                 usleep(25000); \
                 CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap);"
            ))?;
            format!("Clicked {lbl} at ({x},{y})")
        }
        "double_click" => {
            let (x, y, lbl) = resolve_xy(args)?;
            mac_run_cgevent(&format!(
                "let p = CGPoint(x: {x}, y: {y}); \
                 for c in 1...2 {{ \
                   let d = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: p, mouseButton: .left); \
                   d?.setIntegerValueField(.mouseEventClickState, value: Int64(c)); d?.post(tap: .cghidEventTap); usleep(20000); \
                   let u = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: p, mouseButton: .left); \
                   u?.setIntegerValueField(.mouseEventClickState, value: Int64(c)); u?.post(tap: .cghidEventTap); usleep(35000); \
                 }}"
            ))?;
            format!("Double-clicked {lbl} at ({x},{y})")
        }
        "right_click" => {
            let (x, y, lbl) = resolve_xy(args)?;
            mac_run_cgevent(&format!(
                "let p = CGPoint(x: {x}, y: {y}); \
                 CGEvent(mouseEventSource: nil, mouseType: .rightMouseDown, mouseCursorPosition: p, mouseButton: .right)?.post(tap: .cghidEventTap); \
                 usleep(25000); \
                 CGEvent(mouseEventSource: nil, mouseType: .rightMouseUp, mouseCursorPosition: p, mouseButton: .right)?.post(tap: .cghidEventTap);"
            ))?;
            format!("Right-clicked {lbl} at ({x},{y})")
        }
        "move" => {
            let (x, y, lbl) = resolve_xy(args)?;
            mac_run_cgevent(&format!(
                "let p = CGPoint(x: {x}, y: {y}); \
                 CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap);"
            ))?;
            format!("Moved cursor to {lbl} ({x},{y})")
        }
        "drag" => {
            let (x1, y1, lbl) = resolve_xy(args)?;
            let x2 = args.get("x2").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("Missing x2"))? as i32;
            let y2 = args.get("y2").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("Missing y2"))? as i32;
            mac_run_cgevent(&format!(
                "let p1 = CGPoint(x: {x1}, y: {y1}); let p2 = CGPoint(x: {x2}, y: {y2}); \
                 CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: p1, mouseButton: .left)?.post(tap: .cghidEventTap); \
                 for s in 1...10 {{ let t = Double(s)/10.0; let p = CGPoint(x: p1.x + (p2.x-p1.x)*t, y: p1.y + (p2.y-p1.y)*t); \
                 CGEvent(mouseEventSource: nil, mouseType: .leftMouseDragged, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap); usleep(12000); }} \
                 CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: p2, mouseButton: .left)?.post(tap: .cghidEventTap);"
            ))?;
            format!("Dragged from {lbl} ({x1},{y1}) to ({x2},{y2})")
        }
        "scroll" => {
            let amount = args.get("amount").and_then(|v| v.as_i64()).unwrap_or(-3).clamp(-50, 50) as i32;
            let move_prefix = if args.get("elem_id").is_some() || args.get("x").is_some() {
                let (x, y, _) = resolve_xy(args)?;
                format!("CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: CGPoint(x: {x}, y: {y}), mouseButton: .left)?.post(tap: .cghidEventTap); usleep(15000); ")
            } else {
                String::new()
            };
            mac_run_cgevent(&format!(
                "{move_prefix}CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1, wheel1: {amount}, wheel2: 0, wheel3: 0)?.post(tap: .cghidEventTap);"
            ))?;
            format!("Scrolled {amount} lines")
        }
        "type_text" => {
            let txt = args.get("text").and_then(|v| v.as_str()).ok_or_else(|| anyhow!("Missing `text`"))?;
            let esc = serde_json::to_string(txt)?;
            let script = format!("const se = Application('System Events'); se.keystroke({esc});");
            let st = std::process::Command::new("/usr/bin/osascript")
                .args(["-l", "JavaScript", "-e", &script])
                .status()?;
            if !st.success() {
                return Err(anyhow!("macOS keystroke failed — check Accessibility permission"));
            }
            format!("Typed {} characters", txt.chars().count())
        }
        "hotkey" => {
            let keys: Vec<String> = args
                .get("keys")
                .and_then(|v| v.as_array())
                .ok_or_else(|| anyhow!("Missing `keys` array, e.g. [\"cmd\", \"s\"]"))?
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.to_lowercase()))
                .collect();
            let mut mods = Vec::new();
            let mut main_key = String::new();
            for k in &keys {
                match k.as_str() {
                    "cmd" | "command" | "super" | "meta" | "win" => mods.push("\"command down\""),
                    "ctrl" | "control" => mods.push("\"control down\""),
                    "alt" | "opt" | "option" => mods.push("\"option down\""),
                    "shift" => mods.push("\"shift down\""),
                    other => main_key = other.to_string(),
                }
            }
            let using_arg = if mods.is_empty() {
                String::new()
            } else {
                format!(", {{ using: [{}] }}", mods.join(", "))
            };
            let code_opt: Option<i32> = match main_key.as_str() {
                "enter" | "return" => Some(36),
                "tab" => Some(48),
                "space" => Some(49),
                "backspace" | "delete" => Some(51),
                "esc" | "escape" => Some(53),
                "left" => Some(123),
                "right" => Some(124),
                "down" => Some(125),
                "up" => Some(126),
                _ => None,
            };
            let script = if let Some(kc) = code_opt {
                format!("Application('System Events').keyCode({kc}{using_arg});")
            } else {
                let esc = serde_json::to_string(&main_key)?;
                format!("Application('System Events').keystroke({esc}{using_arg});")
            };
            let st = std::process::Command::new("/usr/bin/osascript")
                .args(["-l", "JavaScript", "-e", &script])
                .status()?;
            if !st.success() {
                return Err(anyhow!("macOS hotkey failed — check Accessibility permission"));
            }
            format!("Pressed hotkey {}", keys.join("+"))
        }
        "focus_window" => {
            let q = args.get("window").and_then(|v| v.as_str()).ok_or_else(|| anyhow!("Missing `window`"))?;
            let esc = serde_json::to_string(q)?;
            let script = format!(
                "const q = {esc}.toLowerCase(); const se = Application('System Events'); \
                 const procs = se.applicationProcesses.whose({{ backgroundOnly: false }})(); \
                 let hit = ''; \
                 for (let i = 0; i < procs.length; i++) {{ \
                   const n = procs[i].name(); \
                   if (n.toLowerCase().includes(q)) {{ procs[i].frontmost = true; hit = n; break; }} \
                 }} hit;"
            );
            let out = std::process::Command::new("/usr/bin/osascript")
                .args(["-l", "JavaScript", "-e", &script])
                .output()?;
            let hit = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if hit.is_empty() {
                return Err(anyhow!("No visible macOS app matching {:?}", q));
            }
            format!("Focused macOS app {:?}", hit)
        }
        "launch_app" => {
            let app = args.get("text").or_else(|| args.get("window")).and_then(|v| v.as_str()).ok_or_else(|| anyhow!("Missing app name in `text`"))?;
            let _ = std::process::Command::new("/usr/bin/open").args(["-a", app]).spawn()?;
            format!("Launched {app}")
        }
        "wait" => {
            let ms = args.get("ms").and_then(|v| v.as_u64()).unwrap_or(500).min(10_000);
            std::thread::sleep(Duration::from_millis(ms));
            format!("Waited {ms}ms")
        }
        other => return Err(anyhow!("Unknown desktop action: {other}")),
    };

    if check_visual {
        std::thread::sleep(Duration::from_millis(240));
        let after_hash = mac_quick_screen_hash();
        if before_hash != 0 && after_hash == before_hash {
            summary.push_str(" [NOTE: Screen pixels unchanged after action — verify app focus, Accessibility permission, or try hotkey/CLI]");
        } else {
            summary.push_str(" [OK: Screen updated]");
        }
    }
    Ok(summary)
}

#[cfg(target_os = "linux")]
mod linux_wayland {
    use super::*;
    use std::os::fd::BorrowedFd;
    use wayland_client::{
        protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool},
        Connection, Dispatch, QueueHandle, WEnum,
    };
    use wayland_protocols::ext::{
        foreign_toplevel_list::v1::client::{
            ext_foreign_toplevel_handle_v1, ext_foreign_toplevel_list_v1,
        },
        image_capture_source::v1::client::{
            ext_image_capture_source_v1, ext_output_image_capture_source_manager_v1,
        },
        image_copy_capture::v1::client::{
            ext_image_copy_capture_frame_v1, ext_image_copy_capture_manager_v1,
            ext_image_copy_capture_session_v1,
        },
    };

    #[derive(Debug, Clone, Default)]
    pub struct ToplevelEntry {
        pub app_id: String,
        pub title: String,
    }

    #[derive(Default)]
    struct CapState {
        shm: Option<wl_shm::WlShm>,
        outputs: Vec<wl_output::WlOutput>,
        out_src_mgr: Option<
            ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        >,
        cap_mgr: Option<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1>,
        toplevel_list: Option<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1>,
        toplevels: Vec<ToplevelEntry>,
        buf_w: u32,
        buf_h: u32,
        shm_formats: Vec<wl_shm::Format>,
        constraints_done: bool,
        frame_ready: bool,
        frame_failed: bool,
        y_invert: bool,
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for CapState {
        fn event(
            st: &mut Self,
            reg: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                match interface.as_str() {
                    "wl_shm" if st.shm.is_none() => {
                        st.shm = Some(reg.bind(name, version.min(1), qh, ()));
                    }
                    "wl_output" => {
                        st.outputs.push(reg.bind(name, version.min(4), qh, ()));
                    }
                    "ext_output_image_capture_source_manager_v1" if st.out_src_mgr.is_none() => {
                        st.out_src_mgr = Some(reg.bind(name, 1, qh, ()));
                    }
                    "ext_image_copy_capture_manager_v1" if st.cap_mgr.is_none() => {
                        st.cap_mgr = Some(reg.bind(name, 1, qh, ()));
                    }
                    "ext_foreign_toplevel_list_v1" if st.toplevel_list.is_none() => {
                        st.toplevel_list = Some(reg.bind(name, 1, qh, ()));
                    }
                    _ => {}
                }
            }
        }
    }

    impl Dispatch<wl_shm::WlShm, ()> for CapState {
        fn event(
            _: &mut Self,
            _: &wl_shm::WlShm,
            _: wl_shm::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<wl_output::WlOutput, ()> for CapState {
        fn event(
            _: &mut Self,
            _: &wl_output::WlOutput,
            _: wl_output::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<wl_shm_pool::WlShmPool, ()> for CapState {
        fn event(
            _: &mut Self,
            _: &wl_shm_pool::WlShmPool,
            _: wl_shm_pool::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<wl_buffer::WlBuffer, ()> for CapState {
        fn event(
            _: &mut Self,
            _: &wl_buffer::WlBuffer,
            _: wl_buffer::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl
        Dispatch<
            ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
            (),
        > for CapState
    {
        fn event(
            _: &mut Self,
            _: &ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
            _: ext_output_image_capture_source_manager_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ext_image_capture_source_v1::ExtImageCaptureSourceV1, ()> for CapState {
        fn event(
            _: &mut Self,
            _: &ext_image_capture_source_v1::ExtImageCaptureSourceV1,
            _: ext_image_capture_source_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1, ()> for CapState {
        fn event(
            _: &mut Self,
            _: &ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
            _: ext_image_copy_capture_manager_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, ()> for CapState {
        fn event(
            st: &mut Self,
            _: &ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
            event: ext_foreign_toplevel_list_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let ext_foreign_toplevel_list_v1::Event::Toplevel { .. } = event {
                st.toplevels.push(ToplevelEntry::default());
            }
        }

        wayland_client::event_created_child!(CapState, ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, [
            ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, usize::MAX),
        ]);
    }

    impl Dispatch<ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, usize> for CapState {
        fn event(
            st: &mut Self,
            _: &ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
            event: ext_foreign_toplevel_handle_v1::Event,
            _: &usize,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                    if let Some(last) = st.toplevels.iter_mut().rev().find(|t| t.app_id.is_empty()) {
                        last.app_id = app_id;
                    }
                }
                ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                    if let Some(last) = st.toplevels.iter_mut().rev().find(|t| t.title.is_empty()) {
                        last.title = title;
                    }
                }
                _ => {}
            }
        }
    }

    impl Dispatch<ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1, ()> for CapState {
        fn event(
            st: &mut Self,
            _: &ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
            event: ext_image_copy_capture_session_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                    st.buf_w = width;
                    st.buf_h = height;
                }
                ext_image_copy_capture_session_v1::Event::ShmFormat {
                    format: WEnum::Value(fmt),
                } => {
                    st.shm_formats.push(fmt);
                }
                ext_image_copy_capture_session_v1::Event::Done => {
                    st.constraints_done = true;
                }
                ext_image_copy_capture_session_v1::Event::Stopped => {
                    st.frame_failed = true;
                }
                _ => {}
            }
        }
    }

    impl Dispatch<ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1, ()> for CapState {
        fn event(
            st: &mut Self,
            _: &ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
            event: ext_image_copy_capture_frame_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                ext_image_copy_capture_frame_v1::Event::Transform {
                    transform: WEnum::Value(tr),
                } => {
                    st.y_invert = matches!(
                        tr,
                        wl_output::Transform::Flipped180
                            | wl_output::Transform::_180
                    );
                }
                ext_image_copy_capture_frame_v1::Event::Ready => {
                    st.frame_ready = true;
                }
                ext_image_copy_capture_frame_v1::Event::Failed { .. } => {
                    st.frame_failed = true;
                }
                _ => {}
            }
        }
    }

    pub fn capture_wayland_output_and_toplevels(
    ) -> Result<(ImageBuffer<Rgba<u8>, Vec<u8>>, Vec<ToplevelEntry>)> {
        let conn = Connection::connect_to_env()
            .map_err(|e| anyhow!("Wayland connect_to_env failed: {e}"))?;
        let mut eq = conn.new_event_queue::<CapState>();
        let qh = eq.handle();
        let _reg = conn.display().get_registry(&qh, ());
        let mut st = CapState::default();
        eq.roundtrip(&mut st)?;
        // One extra roundtrip collects foreign toplevel titles/app_ids
        let _ = eq.roundtrip(&mut st);

        let shm = st
            .shm
            .clone()
            .ok_or_else(|| anyhow!("Compositor missing wl_shm"))?;
        let output = st
            .outputs
            .first()
            .cloned()
            .ok_or_else(|| anyhow!("No Wayland wl_output found"))?;
        let out_src_mgr = st
            .out_src_mgr
            .clone()
            .ok_or_else(|| anyhow!("Compositor missing ext_output_image_capture_source_manager_v1"))?;
        let cap_mgr = st
            .cap_mgr
            .clone()
            .ok_or_else(|| anyhow!("Compositor missing ext_image_copy_capture_manager_v1"))?;

        let src = out_src_mgr.create_source(&output, &qh, ());
        let session = cap_mgr.create_session(
            &src,
            ext_image_copy_capture_manager_v1::Options::PaintCursors,
            &qh,
            (),
        );
        let t0 = Instant::now();
        while !st.constraints_done && !st.frame_failed {
            if t0.elapsed() > Duration::from_secs(2) {
                return Err(anyhow!("Wayland capture constraints timed out"));
            }
            eq.blocking_dispatch(&mut st)?;
        }
        if st.buf_w == 0 || st.buf_h == 0 {
            return Err(anyhow!("Wayland capture reported 0x0 buffer"));
        }

        let preferred = [
            wl_shm::Format::Abgr8888,
            wl_shm::Format::Xbgr8888,
            wl_shm::Format::Argb8888,
            wl_shm::Format::Xrgb8888,
        ];
        let chosen_fmt = preferred
            .into_iter()
            .find(|f| st.shm_formats.contains(f))
            .or_else(|| st.shm_formats.first().copied())
            .unwrap_or(wl_shm::Format::Xrgb8888);
        let is_bgra = matches!(
            chosen_fmt,
            wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888
        );

        let w = st.buf_w;
        let h = st.buf_h;
        let stride = w * 4;
        let byte_len = (stride as usize) * (h as usize);

        let cname = std::ffi::CString::new("jac_wl_cap").unwrap();
        let fd = unsafe { libc::memfd_create(cname.as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(anyhow!("memfd_create failed"));
        }
        struct FdGuard(i32, *mut libc::c_void, usize);
        impl Drop for FdGuard {
            fn drop(&mut self) {
                unsafe {
                    if !self.1.is_null() && self.1 != libc::MAP_FAILED {
                        let _ = libc::munmap(self.1, self.2);
                    }
                    let _ = libc::close(self.0);
                }
            }
        }
        let mut guard = FdGuard(fd, std::ptr::null_mut(), byte_len);
        if unsafe { libc::ftruncate(fd, byte_len as libc::off_t) } != 0 {
            return Err(anyhow!("ftruncate on memfd failed"));
        }
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                byte_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if ptr == libc::MAP_FAILED || ptr.is_null() {
            return Err(anyhow!("mmap on memfd failed"));
        }
        guard.1 = ptr;

        let bfd = unsafe { BorrowedFd::borrow_raw(fd) };
        let pool = shm.create_pool(bfd, byte_len as i32, &qh, ());
        let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, chosen_fmt, &qh, ());
        let frame = session.create_frame(&qh, ());
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, w as i32, h as i32);
        frame.capture();
        let _ = eq.flush();

        let tf = Instant::now();
        while !st.frame_ready && !st.frame_failed {
            if tf.elapsed() > Duration::from_secs(2) {
                return Err(anyhow!("Wayland frame capture timed out"));
            }
            eq.blocking_dispatch(&mut st)?;
        }
        frame.destroy();
        session.destroy();
        src.destroy();
        buffer.destroy();
        pool.destroy();
        let _ = eq.flush();

        if st.frame_failed || !st.frame_ready {
            return Err(anyhow!("Wayland compositor failed frame capture"));
        }

        let raw_slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, byte_len) };
        let mut rgba = vec![0u8; byte_len];
        for y in 0..(h as usize) {
            let src_y = if st.y_invert { (h as usize) - 1 - y } else { y };
            let src_row = &raw_slice[src_y * (stride as usize)..(src_y + 1) * (stride as usize)];
            let dst_row = &mut rgba[y * (stride as usize)..(y + 1) * (stride as usize)];
            if is_bgra {
                for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            } else {
                for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    d[0] = s[0];
                    d[1] = s[1];
                    d[2] = s[2];
                    d[3] = 255;
                }
            }
        }
        drop(guard);

        let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(w, h, rgba)
            .ok_or_else(|| anyhow!("Failed to construct RgbaImage ({w}x{h})"))?;
        LINUX_LAST_BOUNDS.store(((w as u64) << 32) | (h as u64), std::sync::atomic::Ordering::Relaxed);
        Ok((img, st.toplevels))
    }
}

#[cfg(target_os = "linux")]
static LINUX_LAST_BOUNDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(target_os = "linux")]
pub fn linux_capture_screen_and_windows(
) -> Result<(ImageBuffer<Rgba<u8>, Vec<u8>>, Vec<(String, String)>)> {
    if let Ok((img, tops)) = linux_wayland::capture_wayland_output_and_toplevels() {
        let wins = tops
            .into_iter()
            .filter(|t| !t.title.is_empty() || !t.app_id.is_empty())
            .map(|t| (t.app_id, t.title))
            .collect();
        return Ok((img, wins));
    }
    // Fallback to X11 `scrot` if running under pure X11 without ext_image_copy_capture_v1
    let tmp = crate::config::jac_home_dir().join("screenshots/tmp_linux_cap.png");
    if let Some(p) = tmp.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let st = std::process::Command::new("scrot")
        .arg("-o")
        .arg(&tmp)
        .status()
        .map_err(|e| anyhow!("Wayland capture unavailable and scrot fallback failed: {e}"))?;
    if !st.success() {
        return Err(anyhow!("scrot returned non-zero status"));
    }
    let img = image::open(&tmp)?.to_rgba8();
    let _ = std::fs::remove_file(&tmp);
    LINUX_LAST_BOUNDS.store(
        ((img.width() as u64) << 32) | (img.height() as u64),
        std::sync::atomic::Ordering::Relaxed,
    );
    Ok((img, Vec::new()))
}

#[cfg(target_os = "linux")]
fn linux_query_atspi_elements(window_query: Option<&str>) -> Vec<(String, String, i32, i32, i32, i32)> {
    let py_script = r#"
import json, sys
try:
    import gi
    gi.require_version('Atspi', '2.0')
    from gi.repository import Atspi
except Exception:
    print("[]"); sys.exit(0)

wq = (sys.argv[1] if len(sys.argv) > 1 else "").strip().lower()
KEEP_ROLES = {
    "push button", "toggle button", "radio button", "check box", "menu item",
    "page tab", "combo box", "entry", "text", "password text", "link",
    "slider", "spin button", "tool bar", "frame", "dialog", "window"
}
out = []
desktop = Atspi.get_desktop(0)
for i in range(min(desktop.get_child_count(), 32)):
    app = desktop.get_child_at_index(i)
    if not app: continue
    aname = (app.get_name() or "").strip()
    for j in range(min(app.get_child_count(), 16)):
        win = app.get_child_at_index(j)
        if not win: continue
        wtitle = (win.get_name() or aname).strip()
        if wq and (wq not in wtitle.lower() and wq not in aname.lower()):
            continue
        stack = [(win, 0)]
        visited = 0
        while stack and len(out) < 90 and visited < 500:
            node, depth = stack.pop()
            visited += 1
            if not node: continue
            try:
                role = (node.get_role_name() or "").strip()
                name = (node.get_name() or "").strip()
                comp = node.get_component_iface()
                if comp and (role in KEEP_ROLES or (name and depth <= 2)):
                    ext = comp.get_extents(Atspi.CoordType.SCREEN)
                    if ext.width >= 8 and ext.height >= 8 and ext.x >= -50 and ext.y >= -50:
                        label = name if name else f"{aname}:{role}"
                        out.append([role, label[:80], int(ext.x), int(ext.y), int(ext.width), int(ext.height)])
                if depth < 7:
                    cc = min(node.get_child_count(), 32)
                    for k in range(cc - 1, -1, -1):
                        stack.append((node.get_child_at_index(k), depth + 1))
            except Exception:
                pass
print(json.dumps(out))
"#;
    let Ok(mut child) = std::process::Command::new("python3")
        .arg("-c")
        .arg(py_script)
        .arg(window_query.unwrap_or(""))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() > Duration::from_millis(1400) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Vec::new();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return Vec::new(),
        }
    }
    let mut raw = Vec::new();
    if let Some(mut s) = child.stdout.take() {
        use std::io::Read;
        let _ = s.read_to_end(&mut raw);
    }
    let Ok(rows) = serde_json::from_slice::<Vec<(String, String, i32, i32, i32, i32)>>(&raw) else {
        return Vec::new();
    };
    rows
}

#[cfg(target_os = "linux")]
pub fn linux_capture_screen_for_ocr(
    out_path: &Path,
    run_ocr: bool,
) -> Result<crate::win_native::CaptureResult> {
    let t0 = Instant::now();
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let (img, wins) = linux_capture_screen_and_windows()?;
    let width = img.width();
    let height = img.height();
    img.save(out_path)?;

    let mut ocr_lines = Vec::new();
    if run_ocr {
        for (idx, (app_id, title)) in wins.iter().enumerate() {
            ocr_lines.push(crate::win_native::OcrLine {
                x: 0,
                y: (idx as i32) * 24,
                w: width as i32,
                h: 24,
                text: format!("[Window {app_id}] {title}"),
            });
        }
        for (role, name, x, y, w, h) in linux_query_atspi_elements(None) {
            if !name.is_empty() {
                ocr_lines.push(crate::win_native::OcrLine {
                    x,
                    y,
                    w,
                    h,
                    text: format!("[{role}] {name}"),
                });
            }
        }
    }

    Ok(crate::win_native::CaptureResult {
        path: out_path.to_string_lossy().to_string(),
        width,
        height,
        ocr_lines,
        ocr_ms: t0.elapsed().as_millis(),
    })
}

#[cfg(target_os = "linux")]
pub fn desktop_observe(
    out_png: &Path,
    window_query: Option<&str>,
    include_som: bool,
) -> Result<(String, String)> {
    let t0 = Instant::now();
    if let Some(parent) = out_png.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let (mut img, wins) = linux_capture_screen_and_windows()?;
    let sw = img.width();
    let sh = img.height();
    let raw_elems = linux_query_atspi_elements(window_query);
    let mut elems = Vec::with_capacity(raw_elems.len());
    for (idx, (role, name, x, y, w, h)) in raw_elems.into_iter().enumerate() {
        elems.push(UiElement {
            id: idx + 1,
            role,
            name,
            x,
            y,
            w,
            h,
            cx: x + w / 2,
            cy: y + h / 2,
        });
    }
    if include_som && !elems.is_empty() {
        stamp_som_badges(&mut img, &elems, 0, 0);
    }
    img.save(out_png)?;
    *elem_store().lock() = elems.clone();

    let mut report = format!(
        "Linux Wayland Desktop Observation ({}x{}, {}ms):\nOpen Windows ({}):\n",
        sw,
        sh,
        t0.elapsed().as_millis(),
        wins.len()
    );
    for (app_id, title) in &wins {
        report.push_str(&format!("  - [{app_id}] {title}\n"));
    }
    report.push_str(&format!("\nInteractive AT-SPI Elements ({}):\n", elems.len()));
    for el in &elems {
        report.push_str(&format!(
            "  [{:>2}] {:<14} {:?} @ ({}, {}) [{}x{}]\n",
            el.id, el.role, el.name, el.cx, el.cy, el.w, el.h
        ));
    }
    let path_str = out_png.to_string_lossy().to_string();
    Ok((report, path_str))
}

#[cfg(target_os = "linux")]
pub fn desktop_crop(out_png: &Path, x: i32, y: i32, w: u32, h: u32) -> Result<(String, String)> {
    if let Some(parent) = out_png.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let (img, _) = linux_capture_screen_and_windows()?;
    let sw = img.width();
    let sh = img.height();
    let cx = x.max(0).min(sw.saturating_sub(1) as i32) as u32;
    let cy = y.max(0).min(sh.saturating_sub(1) as i32) as u32;
    let cw = w.max(16).min(sw.saturating_sub(cx));
    let ch = h.max(16).min(sh.saturating_sub(cy));
    let sub = image::imageops::crop_imm(&img, cx, cy, cw, ch).to_image();
    let zoomed = image::imageops::resize(&sub, cw * 2, ch * 2, FilterType::CatmullRom);
    zoomed.save(out_png)?;
    let path_str = out_png.to_string_lossy().to_string();
    Ok((
        format!(
            "Cropped region ({cx},{cy} {cw}x{ch}) at 2x zoom ({}x{}) -> {path_str}",
            cw * 2,
            ch * 2
        ),
        path_str,
    ))
}

#[cfg(target_os = "linux")]
pub fn desktop_act(args: &serde_json::Value) -> Result<String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Missing `action`"))?;
    let resolve_xy = || -> Result<(i32, i32, Option<String>)> {
        if let Some(eid) = args.get("elem_id").and_then(|v| v.as_u64()) {
            let el = lookup_element(eid as usize)
                .ok_or_else(|| anyhow!("elem_id [{eid}] not found — call jac__desktop_observe first"))?;
            Ok((el.cx, el.cy, Some(el.name)))
        } else {
            let x = args.get("x").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("Missing `elem_id` or `x`"))? as i32;
            let y = args.get("y").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("Missing `elem_id` or `y`"))? as i32;
            Ok((x, y, None))
        }
    };

    match action {
        "launch_app" => {
            let app = args
                .get("text")
                .or_else(|| args.get("window"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("Missing executable/command in `text`"))?;
            let mut cmd = std::process::Command::new("/bin/bash");
            cmd.args(["-c", &format!("nohup {app} </dev/null >/tmp/jac_launch_app.log 2>&1 &")]);
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            cmd.env("PYGAME_HIDE_SUPPORT_PROMPT", "1");
            if std::env::var_os("WAYLAND_DISPLAY").is_some() && std::env::var_os("SDL_VIDEODRIVER").is_none() {
                cmd.env("SDL_VIDEODRIVER", "wayland");
            }
            let _ = cmd.status()?;
            Ok(format!("Launched `{app}` in background (log: /tmp/jac_launch_app.log)"))
        }
        "wait" => {
            let ms = args.get("ms").and_then(|v| v.as_u64()).unwrap_or(500).min(10_000);
            std::thread::sleep(Duration::from_millis(ms));
            Ok(format!("Waited {ms}ms"))
        }
        "click" | "double_click" | "right_click" | "move" => {
            let (x, y, lbl) = resolve_xy()?;
            let mut c = std::process::Command::new("xdotool");
            c.args(["mousemove", "--sync", &x.to_string(), &y.to_string()]);
            match action {
                "click" => { c.args(["click", "1"]); }
                "double_click" => { c.args(["click", "--repeat", "2", "--delay", "60", "1"]); }
                "right_click" => { c.args(["click", "3"]); }
                _ => {}
            }
            let st = c.status().map_err(|e| anyhow!("xdotool failed: {e}"))?;
            if !st.success() {
                return Err(anyhow!("xdotool {action} returned non-zero (note: native Wayland windows may require keyboard/CLI under COSMIC)"));
            }
            Ok(format!(
                "Executed {action} at ({x}, {y}){}",
                lbl.map(|s| format!(" [{s}]")).unwrap_or_default()
            ))
        }
        "type_text" => {
            let txt = args.get("text").and_then(|v| v.as_str()).ok_or_else(|| anyhow!("Missing `text`"))?;
            let st = std::process::Command::new("xdotool")
                .args(["type", "--clearmodifiers", "--delay", "12", txt])
                .status()
                .map_err(|e| anyhow!("xdotool type failed: {e}"))?;
            if !st.success() {
                return Err(anyhow!("xdotool type returned non-zero"));
            }
            Ok(format!("Typed {} chars", txt.chars().count()))
        }
        "hotkey" => {
            let keys: Vec<String> = args
                .get("keys")
                .and_then(|v| v.as_array())
                .ok_or_else(|| anyhow!("Missing `keys` array"))?
                .iter()
                .filter_map(|v| v.as_str().map(|s| match s.to_ascii_lowercase().as_str() {
                    "ctrl" | "control" => "ctrl".to_string(),
                    "cmd" | "super" | "win" | "meta" => "super".to_string(),
                    "enter" | "return" => "Return".to_string(),
                    "esc" | "escape" => "Escape".to_string(),
                    "space" => "space".to_string(),
                    "tab" => "Tab".to_string(),
                    "backspace" => "BackSpace".to_string(),
                    other => other.to_string(),
                }))
                .collect();
            let chord = keys.join("+");
            let st = std::process::Command::new("xdotool")
                .args(["key", "--clearmodifiers", &chord])
                .status()
                .map_err(|e| anyhow!("xdotool key failed: {e}"))?;
            if !st.success() {
                return Err(anyhow!("xdotool key {chord} returned non-zero"));
            }
            Ok(format!("Pressed hotkey {chord}"))
        }
        "focus_window" => {
            let q = args.get("window").and_then(|v| v.as_str()).ok_or_else(|| anyhow!("Missing `window`"))?;
            let _ = std::process::Command::new("xdotool")
                .args(["search", "--name", q, "windowactivate"])
                .status();
            Ok(format!("Requested window focus for {q:?}"))
        }
        other => Err(anyhow!("Unsupported Linux desktop action: {other}")),
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn desktop_observe(_out_png: &Path, _window_query: Option<&str>, _include_som: bool) -> Result<(String, String)> {
    Err(anyhow!("Native desktop_observe is not supported on this OS"))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn desktop_crop(_out_png: &Path, _x: i32, _y: i32, _w: u32, _h: u32) -> Result<(String, String)> {
    Err(anyhow!("Native desktop_crop is not supported on this OS"))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn desktop_act(_args: &serde_json::Value) -> Result<String> {
    Err(anyhow!("Native desktop_act is not supported on this OS"))
}

// ---------------------------------------------------------------------------
// Fast In-Memory JPEG Screen Streamer for Remote Web / iOS PWA (`jaccode.org`)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub struct ScreenFrameJpeg {
    pub jpeg_b64: String,
    pub origin_x: i32,
    pub origin_y: i32,
    pub screen_w: u32,
    pub screen_h: u32,
    pub frame_w: u32,
    pub frame_h: u32,
}

fn encode_rgba_to_jpeg_b64(img: &ImageBuffer<Rgba<u8>, Vec<u8>>, quality: u8) -> Result<String> {
    use base64::Engine as _;
    use image::codecs::jpeg::JpegEncoder;

    let w = img.width();
    let h = img.height();
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for px in img.as_raw().chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut out = Vec::with_capacity((w * h / 4) as usize);
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality.clamp(30, 92));
    enc.encode(&rgb, w, h, image::ExtendedColorType::Rgb8)?;
    Ok(base64::engine::general_purpose::STANDARD.encode(&out))
}

#[cfg(windows)]
pub fn primary_monitor_bounds() -> (i32, i32, u32, u32) {
    let (mx, my, mw, mh) = monitor_rect_for_hwnd(None);
    (mx, my, mw.max(1) as u32, mh.max(1) as u32)
}

#[cfg(windows)]
fn is_rgba_all_black(img: &ImageBuffer<Rgba<u8>, Vec<u8>>) -> bool {
    let raw = img.as_raw();
    let total_px = raw.len() / 4;
    if total_px == 0 {
        return true;
    }
    let step = (total_px / 512).max(1);
    let mut idx = 0usize;
    while idx < total_px {
        let off = idx * 4;
        if raw[off] > 2 || raw[off + 1] > 2 || raw[off + 2] > 2 {
            return false;
        }
        idx += step;
    }
    true
}

#[cfg(windows)]
fn capture_windows_composited(
    mx: i32,
    my: i32,
    sw: u32,
    sh: u32,
) -> Option<ImageBuffer<Rgba<u8>, Vec<u8>>> {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
        ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };

    #[link(name = "user32")]
    extern "system" {
        fn PrintWindow(
            hwnd: *mut core::ffi::c_void,
            hdc_blt: *mut core::ffi::c_void,
            n_flags: u32,
        ) -> i32;
    }

    let wins = list_visible_windows();
    if wins.is_empty() {
        return None;
    }
    let mut canvas = ImageBuffer::from_pixel(sw, sh, Rgba([11, 13, 18, 255]));
    let mut painted_any = false;

    for w in wins.iter().rev() {
        let ww = w.w.clamp(1, 3840) as u32;
        let wh = w.h.clamp(1, 2400) as u32;
        if w.x + (ww as i32) <= mx
            || w.y + (wh as i32) <= my
            || w.x >= mx + (sw as i32)
            || w.y >= my + (sh as i32)
        {
            continue;
        }
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                continue;
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmp = CreateCompatibleBitmap(screen_dc, ww as i32, wh as i32);
            let old = SelectObject(mem_dc, bmp.into());

            // PW_RENDERFULLCONTENT (0x00000002) renders DirectComposition / wgpu / DWM windows even when display is asleep
            let mut ok = PrintWindow(w.hwnd as *mut core::ffi::c_void, mem_dc.0, 2);
            if ok == 0 {
                ok = PrintWindow(w.hwnd as *mut core::ffi::c_void, mem_dc.0, 0);
            }

            if ok != 0 {
                let mut bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: ww as i32,
                        biHeight: -(wh as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut buf = vec![0u8; (ww * wh * 4) as usize];
                let lines = GetDIBits(
                    mem_dc,
                    bmp,
                    0,
                    wh,
                    Some(buf.as_mut_ptr() as *mut _),
                    &mut bmi,
                    DIB_RGB_COLORS,
                );
                if lines > 0 {
                    painted_any = true;
                    let dst_x0 = w.x - mx;
                    let dst_y0 = w.y - my;
                    for wy in 0..(wh as i32) {
                        let cy = dst_y0 + wy;
                        if cy < 0 || cy >= (sh as i32) {
                            continue;
                        }
                        for wx in 0..(ww as i32) {
                            let cx = dst_x0 + wx;
                            if cx < 0 || cx >= (sw as i32) {
                                continue;
                            }
                            let src = ((wy as u32 * ww + wx as u32) * 4) as usize;
                            canvas.put_pixel(
                                cx as u32,
                                cy as u32,
                                Rgba([buf[src + 2], buf[src + 1], buf[src], 255]),
                            );
                        }
                    }
                }
            }

            SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
        }
    }

    if painted_any {
        Some(canvas)
    } else {
        None
    }
}

#[cfg(windows)]
pub fn capture_screen_jpeg(max_width: u32, quality: u8) -> Result<ScreenFrameJpeg> {
    let (mx, my, mw, mh) = monitor_rect_for_hwnd(None);
    let sw = mw.max(1) as u32;
    let sh = mh.max(1) as u32;
    let mut raw = capture_region_rgba(mx, my, sw, sh)?;
    if is_rgba_all_black(&raw) {
        if let Some(composited) = capture_windows_composited(mx, my, sw, sh) {
            raw = composited;
        }
    }
    let cap_w = max_width.clamp(480, 2560);
    let scaled = if sw > cap_w {
        let nh = ((sh as f64) * (cap_w as f64 / sw as f64)).round().max(1.0) as u32;
        image::imageops::resize(&raw, cap_w, nh, FilterType::Triangle)
    } else {
        raw
    };
    let fw = scaled.width();
    let fh = scaled.height();
    let jpeg_b64 = encode_rgba_to_jpeg_b64(&scaled, quality)?;
    Ok(ScreenFrameJpeg {
        jpeg_b64,
        origin_x: mx,
        origin_y: my,
        screen_w: sw,
        screen_h: sh,
        frame_w: fw,
        frame_h: fh,
    })
}

#[cfg(target_os = "macos")]
static MAC_LOGICAL_BOUNDS: OnceLock<(u32, u32)> = OnceLock::new();

#[cfg(target_os = "macos")]
pub fn primary_monitor_bounds() -> (i32, i32, u32, u32) {
    let &(sw, sh) = MAC_LOGICAL_BOUNDS.get_or_init(|| {
        let out = std::process::Command::new("/usr/bin/osascript")
            .args([
                "-l",
                "JavaScript",
                "-e",
                "ObjC.import('AppKit'); const f = $.NSScreen.mainScreen.frame; JSON.stringify([Math.round(f.size.width), Math.round(f.size.height)]);",
            ])
            .output()
            .ok();
        if let Some(o) = out {
            if let Ok(v) = serde_json::from_slice::<Vec<u32>>(&o.stdout) {
                if v.len() == 2 && v[0] > 0 && v[1] > 0 {
                    return (v[0], v[1]);
                }
            }
        }
        (1440, 900)
    });
    (0, 0, sw, sh)
}

#[cfg(target_os = "macos")]
pub fn capture_screen_jpeg(max_width: u32, quality: u8) -> Result<ScreenFrameJpeg> {
    let (_, _, sw, sh) = primary_monitor_bounds();
    let tmp = crate::config::jac_home_dir().join("tmp_remote_screen.jpg");
    if let Some(p) = tmp.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let st = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "jpg"])
        .arg(&tmp)
        .status()
        .map_err(|e| anyhow!("screencapture failed: {e}"))?;
    if !st.success() {
        return Err(anyhow!("macOS screencapture failed — check Screen Recording permission"));
    }
    let raw = image::open(&tmp)?.to_rgba8();
    let cap_w = max_width.clamp(480, 2560);
    let scaled = if raw.width() > cap_w {
        let nh = ((raw.height() as f64) * (cap_w as f64 / raw.width() as f64)).round().max(1.0) as u32;
        image::imageops::resize(&raw, cap_w, nh, FilterType::Triangle)
    } else {
        raw
    };
    let fw = scaled.width();
    let fh = scaled.height();
    let jpeg_b64 = encode_rgba_to_jpeg_b64(&scaled, quality)?;
    Ok(ScreenFrameJpeg {
        jpeg_b64,
        origin_x: 0,
        origin_y: 0,
        screen_w: sw,
        screen_h: sh,
        frame_w: fw,
        frame_h: fh,
    })
}

#[cfg(target_os = "linux")]
pub fn primary_monitor_bounds() -> (i32, i32, u32, u32) {
    let packed = LINUX_LAST_BOUNDS.load(std::sync::atomic::Ordering::Relaxed);
    if packed != 0 {
        let w = (packed >> 32) as u32;
        let h = (packed & 0xFFFF_FFFF) as u32;
        if w > 0 && h > 0 {
            return (0, 0, w, h);
        }
    }
    (0, 0, 3440, 1440)
}

#[cfg(target_os = "linux")]
pub fn capture_screen_jpeg(max_width: u32, quality: u8) -> Result<ScreenFrameJpeg> {
    let (raw, _) = linux_capture_screen_and_windows()?;
    let sw = raw.width();
    let sh = raw.height();
    let cap_w = max_width.clamp(480, 2560);
    let scaled = if sw > cap_w {
        let nh = ((sh as f64) * (cap_w as f64 / sw as f64)).round().max(1.0) as u32;
        image::imageops::resize(&raw, cap_w, nh, FilterType::Triangle)
    } else {
        raw
    };
    let fw = scaled.width();
    let fh = scaled.height();
    let jpeg_b64 = encode_rgba_to_jpeg_b64(&scaled, quality)?;
    Ok(ScreenFrameJpeg {
        jpeg_b64,
        origin_x: 0,
        origin_y: 0,
        screen_w: sw,
        screen_h: sh,
        frame_w: fw,
        frame_h: fh,
    })
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn primary_monitor_bounds() -> (i32, i32, u32, u32) {
    (0, 0, 1920, 1080)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn capture_screen_jpeg(_max_width: u32, _quality: u8) -> Result<ScreenFrameJpeg> {
    Err(anyhow!("Screen capture is not supported on this OS"))
}
