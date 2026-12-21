use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Visuals};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct JacPalette {
    pub name: &'static str,
    pub is_light: bool,
    pub rail: Color32,
    pub chrome: Color32,
    pub bg: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub tool_bg: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub fg: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub violet: Color32,
    pub amber: Color32,
    pub success: Color32,
    pub error: Color32,
}

pub const THEME_NAMES: &[&str] = &[
    "JAC Obsidian",
    "GitHub Dark",
    "One Dark",
    "Tokyo Night",
    "Dracula",
    "Nord",
    "Bloodline",
    "GitHub Light",
];

/// Load native system proportional, monospace, and symbol fonts across Windows, macOS, and Linux
/// so typography is razor sharp with zero blurry bitmap fallbacks.
pub fn install_system_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let load_first = |candidates: &[&str]| -> Option<Vec<u8>> {
        for p in candidates {
            if let Ok(bytes) = std::fs::read(p) {
                return Some(bytes);
            }
        }
        None
    };

    if let Some(ui_bytes) = load_first(&[
        // Windows
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        // macOS
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/SFNSText.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/Library/Fonts/Arial.ttf",
        // Linux
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
    ]) {
        fonts.font_data.insert("sys_ui".into(), Arc::new(FontData::from_owned(ui_bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "sys_ui".into());
    }

    if let Some(mono_bytes) = load_first(&[
        // Windows
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\CascadiaCode.ttf",
        r"C:\Windows\Fonts\consola.ttf",
        // macOS
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Monaco.ttf",
        "/System/Library/Fonts/Supplemental/Courier New.ttf",
        "/Library/Fonts/SF-Mono-Regular.otf",
        // Linux
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
        "/usr/share/fonts/liberation-mono/LiberationMono-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/ubuntu/UbuntuMono-R.ttf",
    ]) {
        fonts.font_data.insert("sys_mono".into(), Arc::new(FontData::from_owned(mono_bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "sys_mono".into());
    }

    // Symbol fallback for any arrows/math glyphs in chat & scientific panels
    if let Some(sym_bytes) = load_first(&[
        // Windows
        r"C:\Windows\Fonts\seguisym.ttf",
        // macOS
        "/System/Library/Fonts/Apple Symbols.ttf",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        // Linux
        "/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/freefont/FreeSans.ttf",
    ]) {
        fonts.font_data.insert("sys_sym".into(), Arc::new(FontData::from_owned(sym_bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push("sys_sym".into());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("sys_sym".into());
    }

    // CJK / international Unicode fallback so X handles & multilingual snippets never render □□ tofu
    if let Some(cjk_bytes) = load_first(&[
        // Linux
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        // Windows
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\YuGothR.ttc",
        // macOS
        "/System/Library/Fonts/PingFang.ttc",
    ]) {
        fonts.font_data.insert("sys_cjk".into(), Arc::new(FontData::from_owned(cjk_bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push("sys_cjk".into());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("sys_cjk".into());
    }

    ctx.set_fonts(fonts);

    ctx.style_mut(|s| {
        s.text_styles.insert(TextStyle::Small, FontId::proportional(11.0));
        s.text_styles.insert(TextStyle::Body, FontId::proportional(13.5));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(12.5));
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(19.0));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.5));
    });
}

impl JacPalette {
    pub fn by_name(name: &str) -> Self {
        match name {
            "GitHub Dark" => Self {
                name: "GitHub Dark",
                is_light: false,
                rail: Color32::from_rgb(7, 9, 13),
                chrome: Color32::from_rgb(10, 13, 18),
                bg: Color32::from_rgb(13, 17, 23),
                surface: Color32::from_rgb(22, 27, 34),
                surface_hover: Color32::from_rgb(30, 37, 46),
                tool_bg: Color32::from_rgb(16, 20, 27),
                border: Color32::from_rgb(30, 36, 44),
                border_strong: Color32::from_rgb(48, 54, 61),
                fg: Color32::from_rgb(230, 237, 243),
                dim: Color32::from_rgb(125, 133, 144),
                accent: Color32::from_rgb(88, 166, 255),
                violet: Color32::from_rgb(167, 139, 250),
                amber: Color32::from_rgb(245, 185, 66),
                success: Color32::from_rgb(63, 185, 80),
                error: Color32::from_rgb(248, 81, 73),
            },
            "One Dark" => Self {
                name: "One Dark",
                is_light: false,
                rail: Color32::from_rgb(20, 22, 28),
                chrome: Color32::from_rgb(24, 27, 33),
                bg: Color32::from_rgb(30, 33, 40),
                surface: Color32::from_rgb(39, 43, 52),
                surface_hover: Color32::from_rgb(48, 53, 64),
                tool_bg: Color32::from_rgb(25, 28, 34),
                border: Color32::from_rgb(46, 51, 62),
                border_strong: Color32::from_rgb(66, 73, 88),
                fg: Color32::from_rgb(213, 219, 230),
                dim: Color32::from_rgb(116, 126, 145),
                accent: Color32::from_rgb(91, 156, 255),
                violet: Color32::from_rgb(198, 120, 221),
                amber: Color32::from_rgb(229, 192, 123),
                success: Color32::from_rgb(152, 195, 121),
                error: Color32::from_rgb(224, 108, 117),
            },
            "Tokyo Night" => Self {
                name: "Tokyo Night",
                is_light: false,
                rail: Color32::from_rgb(14, 16, 24),
                chrome: Color32::from_rgb(18, 20, 30),
                bg: Color32::from_rgb(26, 27, 38),
                surface: Color32::from_rgb(36, 40, 59),
                surface_hover: Color32::from_rgb(46, 51, 74),
                tool_bg: Color32::from_rgb(22, 22, 30),
                border: Color32::from_rgb(42, 47, 68),
                border_strong: Color32::from_rgb(65, 72, 104),
                fg: Color32::from_rgb(192, 202, 245),
                dim: Color32::from_rgb(115, 122, 162),
                accent: Color32::from_rgb(122, 162, 247),
                violet: Color32::from_rgb(187, 154, 247),
                amber: Color32::from_rgb(224, 175, 104),
                success: Color32::from_rgb(158, 206, 106),
                error: Color32::from_rgb(247, 118, 142),
            },
            "Dracula" => Self {
                name: "Dracula",
                is_light: false,
                rail: Color32::from_rgb(24, 26, 34),
                chrome: Color32::from_rgb(30, 32, 42),
                bg: Color32::from_rgb(40, 42, 54),
                surface: Color32::from_rgb(50, 53, 68),
                surface_hover: Color32::from_rgb(62, 66, 84),
                tool_bg: Color32::from_rgb(33, 34, 44),
                border: Color32::from_rgb(62, 66, 84),
                border_strong: Color32::from_rgb(90, 94, 118),
                fg: Color32::from_rgb(248, 248, 242),
                dim: Color32::from_rgb(138, 146, 180),
                accent: Color32::from_rgb(139, 233, 253),
                violet: Color32::from_rgb(189, 147, 249),
                amber: Color32::from_rgb(255, 184, 108),
                success: Color32::from_rgb(80, 250, 123),
                error: Color32::from_rgb(255, 85, 85),
            },
            "Nord" => Self {
                name: "Nord",
                is_light: false,
                rail: Color32::from_rgb(32, 37, 47),
                chrome: Color32::from_rgb(38, 43, 54),
                bg: Color32::from_rgb(46, 52, 64),
                surface: Color32::from_rgb(59, 66, 82),
                surface_hover: Color32::from_rgb(67, 76, 94),
                tool_bg: Color32::from_rgb(41, 46, 57),
                border: Color32::from_rgb(64, 72, 90),
                border_strong: Color32::from_rgb(76, 86, 106),
                fg: Color32::from_rgb(236, 239, 244),
                dim: Color32::from_rgb(148, 160, 180),
                accent: Color32::from_rgb(136, 192, 208),
                violet: Color32::from_rgb(180, 142, 173),
                amber: Color32::from_rgb(235, 203, 139),
                success: Color32::from_rgb(163, 190, 140),
                error: Color32::from_rgb(191, 97, 106),
            },
            "Bloodline" => Self {
                name: "Bloodline",
                is_light: false,
                rail: Color32::from_rgb(12, 6, 9),
                chrome: Color32::from_rgb(16, 8, 12),
                bg: Color32::from_rgb(22, 12, 16),
                surface: Color32::from_rgb(34, 19, 25),
                surface_hover: Color32::from_rgb(46, 26, 34),
                tool_bg: Color32::from_rgb(18, 9, 13),
                border: Color32::from_rgb(56, 26, 36),
                border_strong: Color32::from_rgb(106, 36, 56),
                fg: Color32::from_rgb(224, 204, 208),
                dim: Color32::from_rgb(136, 96, 108),
                accent: Color32::from_rgb(74, 136, 255),
                violet: Color32::from_rgb(184, 110, 210),
                amber: Color32::from_rgb(232, 168, 86),
                success: Color32::from_rgb(76, 196, 112),
                error: Color32::from_rgb(232, 74, 95),
            },
            "GitHub Light" => Self {
                name: "GitHub Light",
                is_light: true,
                rail: Color32::from_rgb(240, 243, 246),
                chrome: Color32::from_rgb(246, 248, 250),
                bg: Color32::from_rgb(255, 255, 255),
                surface: Color32::from_rgb(246, 248, 250),
                surface_hover: Color32::from_rgb(234, 238, 242),
                tool_bg: Color32::from_rgb(246, 248, 250),
                border: Color32::from_rgb(216, 222, 228),
                border_strong: Color32::from_rgb(175, 184, 193),
                fg: Color32::from_rgb(31, 35, 40),
                dim: Color32::from_rgb(101, 109, 118),
                accent: Color32::from_rgb(9, 105, 218),
                violet: Color32::from_rgb(130, 80, 223),
                amber: Color32::from_rgb(154, 103, 0),
                success: Color32::from_rgb(26, 127, 55),
                error: Color32::from_rgb(207, 34, 46),
            },
            // Exact layered Electron JAC Obsidian palette
            _ => Self {
                name: "JAC Obsidian",
                is_light: false,
                rail: Color32::from_rgb(8, 9, 13),       // #08090D deepest activity rail
                chrome: Color32::from_rgb(11, 13, 17),   // #0B0D11 topbar / explorer / tab bar
                bg: Color32::from_rgb(13, 17, 22),       // #0D1116 primary chat canvas
                surface: Color32::from_rgb(24, 28, 33),  // #181C21 composer / cards
                surface_hover: Color32::from_rgb(30, 35, 42), // #1E232A chips / hover
                tool_bg: Color32::from_rgb(17, 21, 27),  // #11151B recessed tool/code blocks
                border: Color32::from_rgb(28, 33, 41),   // #1C2129 whisper-thin 1px dividers
                border_strong: Color32::from_rgb(45, 53, 65), // #2D3541 composer & popover rings
                fg: Color32::from_rgb(230, 235, 242),    // #E6EBF2 crisp primary ink
                dim: Color32::from_rgb(122, 130, 144),   // #7A8290 muted labels
                accent: Color32::from_rgb(91, 155, 255), // #5B9BFF clean electric blue
                violet: Color32::from_rgb(155, 138, 251), // #9B8AFB Strata local glow
                amber: Color32::from_rgb(233, 185, 73),  // #E9B949 Bypass warm amber
                success: Color32::from_rgb(63, 185, 80), // #3FB950 tool success
                error: Color32::from_rgb(248, 81, 73),   // #F85149 error
            },
        }
    }

    pub fn apply_to_ctx(&self, ctx: &egui::Context) {
        let mut v = if self.is_light { Visuals::light() } else { Visuals::dark() };
        v.panel_fill = self.bg;
        v.window_fill = self.surface;
        v.extreme_bg_color = self.tool_bg;
        v.faint_bg_color = self.chrome;
        v.code_bg_color = self.tool_bg;
        v.override_text_color = Some(self.fg);
        v.window_stroke = Stroke::new(1.0_f32, self.border_strong);
        v.window_corner_radius = CornerRadius::same(10);
        v.selection.bg_fill = self.accent.gamma_multiply(0.28);
        v.selection.stroke = Stroke::new(1.0_f32, self.accent);
        v.popup_shadow = egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if self.is_light { 28 } else { 120 }),
        };

        v.widgets.noninteractive.bg_fill = self.chrome;
        v.widgets.noninteractive.weak_bg_fill = self.chrome;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.border);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, self.fg);
        v.widgets.noninteractive.corner_radius = CornerRadius::same(7);

        v.widgets.inactive.bg_fill = self.surface;
        v.widgets.inactive.weak_bg_fill = self.surface;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.border);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, self.fg);
        v.widgets.inactive.corner_radius = CornerRadius::same(7);

        v.widgets.hovered.bg_fill = self.surface_hover;
        v.widgets.hovered.weak_bg_fill = self.surface_hover;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.border_strong);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, self.fg);
        v.widgets.hovered.corner_radius = CornerRadius::same(7);

        v.widgets.active.bg_fill = self.accent.gamma_multiply(0.22);
        v.widgets.active.weak_bg_fill = self.accent.gamma_multiply(0.22);
        v.widgets.active.bg_stroke = Stroke::new(1.0_f32, self.accent);
        v.widgets.active.fg_stroke = Stroke::new(1.0_f32, self.fg);
        v.widgets.active.corner_radius = CornerRadius::same(7);
        v.text_cursor.stroke = Stroke::new(1.5_f32, self.fg);

        ctx.set_theme(if self.is_light {
            egui::ThemePreference::Light
        } else {
            egui::ThemePreference::Dark
        });
        ctx.set_visuals_of(egui::Theme::Dark, v.clone());
        ctx.set_visuals_of(egui::Theme::Light, v);
    }

    pub fn dock_style(&self, ctx: &egui::Context) -> egui_dock::Style {
        let mut s = egui_dock::Style::from_egui(ctx.style().as_ref());
        s.main_surface_border_stroke = Stroke::NONE;
        s.tab_bar.bg_fill = self.chrome;
        s.tab_bar.height = 30.0;
        s.tab_bar.hline_color = self.border;
        s.tab_bar.corner_radius = CornerRadius::ZERO;
        s.separator.color_idle = self.border;
        s.separator.color_hovered = self.accent;
        s.separator.color_dragged = self.accent;
        s.separator.width = 1.0;

        // Flat, borderless VS Code / Electron JAC tabs
        s.tab.active.bg_fill = self.bg;
        s.tab.active.text_color = self.fg;
        s.tab.active.outline_color = Color32::TRANSPARENT;
        s.tab.active.corner_radius = CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 };
        s.tab.inactive.bg_fill = Color32::TRANSPARENT;
        s.tab.inactive.text_color = self.dim;
        s.tab.inactive.outline_color = Color32::TRANSPARENT;
        s.tab.inactive.corner_radius = CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 };
        s.tab.hovered.bg_fill = self.surface.gamma_multiply(0.65);
        s.tab.hovered.text_color = self.fg;
        s.tab.hovered.outline_color = Color32::TRANSPARENT;
        s.tab.hovered.corner_radius = CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 };
        s.tab.focused.bg_fill = self.bg;
        s.tab.focused.text_color = self.fg;
        s.tab.focused.outline_color = Color32::TRANSPARENT;
        s.tab.focused.corner_radius = CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 };
        s.tab.tab_body.bg_fill = self.bg;
        s.tab.tab_body.stroke = Stroke::NONE;
        s
    }
}
