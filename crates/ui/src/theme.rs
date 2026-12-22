//! Native theme and type ramp. Windows fonts are read locally and never redistributed.
use egui::{
    Color32 as C, Context, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals, vec2,
};
pub const THEMES: &[(&str, &str)] = &[
    ("void", "Void Dark"),
    ("glass", "Liquid Glass"),
    ("oled", "OLED"),
    ("minimal", "Minimal"),
    ("light", "Светлая"),
];
pub const ACCENTS: &[(&str, &str, C)] = &[
    ("violet", "Сиреневый", C::from_rgb(180, 160, 255)),
    ("blue", "Голубой", C::from_rgb(142, 203, 255)),
    ("mint", "Мятный", C::from_rgb(115, 223, 193)),
    ("orange", "Персиковый", C::from_rgb(255, 177, 124)),
    ("rose", "Розовый", C::from_rgb(255, 167, 195)),
    ("ice", "Серебристый", C::from_rgb(226, 237, 249)),
];
pub(crate) const INK: C = C::from_rgb(21, 17, 38);
pub(crate) const LIVE: C = C::from_rgb(110, 224, 182);
pub(crate) const RED: C = C::from_rgb(255, 138, 158);
#[must_use]
pub fn accent_color(name: &str) -> C {
    let name = match name {
        "cyan" => "blue",
        "emerald" => "mint",
        "amber" => "orange",
        n => n,
    };
    ACCENTS
        .iter()
        .find(|&&(id, _, _)| id == name)
        .map_or(C::from_rgb(180, 160, 255), |&(_, _, color)| color)
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Colors {
    pub bg: C,
    pub side: C,
    pub card: C,
    pub field: C,
    pub fg: C,
    pub sub: C,
    pub line: C,
    pub accent: C,
    pub radius: u8,
}
pub(crate) fn colors(name: &str, accent: &str) -> Colors {
    let a = accent_color(accent);
    let rgb = C::from_rgb;
    let mut c = Colors {
        bg: rgb(16, 16, 21),
        side: rgb(21, 21, 28),
        card: rgb(27, 27, 36),
        field: rgb(17, 17, 24),
        fg: rgb(246, 245, 251),
        sub: rgb(166, 167, 186),
        line: C::from_white_alpha(22),
        accent: a,
        radius: 20,
    };
    match name {
        "glass" => {
            c.bg = rgb(13, 14, 24);
            c.side = C::from_rgba_unmultiplied(24, 24, 43, 140);
            c.card = C::from_rgba_unmultiplied(211, 216, 255, 14);
            c.line = C::from_white_alpha(40);
        }
        "oled" | "obsidian" => {
            c.bg = C::BLACK;
            c.side = C::BLACK;
            c.card = rgb(8, 8, 10);
            c.field = C::BLACK;
            c.line = C::from_white_alpha(38);
        }
        "minimal" => {
            c.bg = rgb(23, 24, 27);
            c.side = c.bg;
            c.card = rgb(30, 31, 35);
            c.field = rgb(21, 22, 26);
            c.radius = 8;
        }
        "light" => {
            c.bg = rgb(242, 244, 248);
            c.side = rgb(250, 250, 252);
            c.card = C::WHITE;
            c.fg = INK;
            c.sub = rgb(88, 87, 111);
            c.line = C::from_black_alpha(30);
            c.field = c.bg;
            c.accent = mix(a, INK, 0.44);
        }
        _ => {}
    }
    c
}
pub(crate) fn mix(a: C, b: C, t: f32) -> C {
    C::from(egui::Rgba::from(a) * (1.0 - t) + egui::Rgba::from(b) * t)
}
#[must_use]
pub fn panel_clear_color(name: &str) -> [f32; 4] {
    egui::Rgba::from(colors(name, "violet").bg).to_array()
}

pub fn windows_fonts(ctx: &Context) {
    ctx.add_plugin(crate::locale::Localize::default());
    let mut fonts = egui::FontDefinitions::default();
    let dir = std::env::var_os("WINDIR").map(|d| std::path::PathBuf::from(d).join("Fonts"));
    // The Windows Chinese language pack is optional. Bundle only the
    // characters used by VOID and the common GB 2312 level-one characters.
    let chinese = "VoidSC";
    fonts.font_data.insert(
        chinese.into(),
        egui::FontData::from_static(include_bytes!("../fonts/VoidSC.ttf")).into(),
    );
    for (file, family) in
        [("segoeui.ttf", FontFamily::Proportional), ("seguisb.ttf", FontFamily::Monospace)]
    {
        let fallbacks = fonts.families.entry(family).or_default();
        fallbacks.push(chinese.into());
        if let Some(dir) = &dir
            && let Ok(data) = std::fs::read(dir.join(file))
        {
            fonts.font_data.insert(file.into(), egui::FontData::from_owned(data).into());
            fallbacks.insert(0, file.into());
        }
    }
    ctx.set_fonts(fonts);
}

pub fn apply_theme(ctx: &Context, name: &str, accent: &str) {
    let c = colors(name, accent);
    let mut v = if name == "light" { Visuals::light() } else { Visuals::dark() };
    v.override_text_color = Some(c.fg);
    v.panel_fill = c.bg;
    v.extreme_bg_color = c.field;
    v.window_fill = match name {
        "glass" => C::from_rgb(36, 36, 58),
        "light" => C::WHITE,
        _ => c.card,
    };
    v.window_stroke = Stroke::new(1.0, c.line);
    v.window_corner_radius = CornerRadius::same(c.radius);
    v.widgets.noninteractive.fg_stroke.color = c.sub;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, c.line);
    v.widgets.noninteractive.bg_fill = c.field;
    let base =
        if name == "light" { C::from_rgb(232, 233, 244) } else { mix(v.window_fill, c.fg, 0.016) };
    for (w, bg) in [
        (&mut v.widgets.inactive, base),
        (&mut v.widgets.hovered, mix(base, c.accent, 0.09)),
        (&mut v.widgets.active, mix(base, c.accent, 0.16)),
        (&mut v.widgets.open, mix(base, c.accent, 0.12)),
    ] {
        w.bg_fill = bg;
        w.weak_bg_fill = bg;
        w.fg_stroke = Stroke::new(1.4, c.fg);
        w.bg_stroke = Stroke::new(1.0, c.line);
        w.corner_radius = CornerRadius::same(10);
        w.expansion = 0.0;
    }
    v.selection.bg_fill = c.accent.gamma_multiply(0.21);
    v.selection.stroke = Stroke::new(1.0, c.accent);
    v.hyperlink_color = c.accent;
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = vec2(8., 8.);
        s.spacing.button_padding = vec2(12., 7.);
        s.spacing.interact_size = vec2(36., 33.);
        s.spacing.slider_width = 170.;
        s.spacing.combo_width = 165.;
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.));
        s.text_styles.insert(TextStyle::Button, FontId::monospace(14.));
        s.text_styles.insert(TextStyle::Heading, FontId::monospace(19.));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(13.));
    });
}
