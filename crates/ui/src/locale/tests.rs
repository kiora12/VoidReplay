use super::*;
use crate::{Tab, UiCommand, UiState, VoidUi, theme};
use egui::{Modifiers, PointerButton, Pos2, RawInput, pos2, vec2};

struct View {
    ctx: Context,
    app: VoidUi,
    state: UiState,
    frame: u32,
    actions: Vec<UiCommand>,
    labels: Vec<(String, Pos2)>,
    regions: Vec<[i32; 5]>,
}

impl View {
    fn new(overlay: bool) -> Self {
        let ctx = Context::default();
        theme::windows_fonts(&ctx);
        let mut app = VoidUi::new();
        app.tab = Tab::Style;
        if overlay {
            app.open_overlay_page(Tab::Style);
        }
        Self {
            ctx,
            app,
            state: UiState { overlay, ..Default::default() },
            frame: 0,
            actions: vec![],
            labels: vec![],
            regions: vec![],
        }
    }

    fn draw(&mut self, events: Vec<Event>) {
        self.frame += 1;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 880.))),
            time: Some(f64::from(self.frame) / 10.),
            events,
            ..Default::default()
        };
        let output = self.ctx.run_ui(input, |ui| {
            self.actions.extend(self.app.render(ui, &self.state));
            if self.state.overlay {
                self.regions = self.app.overlay_regions(ui.ctx());
            }
        });
        self.labels.clear();
        for entry in &output.shapes {
            if let Shape::Text(t) = &entry.shape {
                let center = t.pos + t.galley.rect.center().to_vec2();
                if entry.clip_rect.contains(center) {
                    self.labels.push((t.galley.text().to_owned(), center));
                }
            }
        }
        output.drop_without_applying_deltas();
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.draw(vec![]);
        }
    }

    fn center(&self, label: &str) -> Pos2 {
        self.labels
            .iter()
            .find_map(|(name, center)| (name == label).then_some(*center))
            .unwrap_or_else(|| panic!("missing {label} in {:?}", self.labels))
    }

    fn click(&mut self, pos: Pos2) {
        self.draw(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.draw(vec![Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.settle();
    }
}

#[test]
fn language_picker_changes_live_in_both_viewports() {
    for overlay in [false, true] {
        let mut view = View::new(overlay);
        view.settle();
        let mut shown = "Русский";
        for (code, next) in
            [("en", "English"), ("zh-CN", "简体中文"), ("fa", "فارسی"), ("ru", "Русский")]
        {
            let picker = view.center(shown);
            view.click(picker);
            let option = view.center(next);
            view.actions.clear();
            view.click(option);
            let updates = view
                .actions
                .iter()
                .filter_map(|cmd| match cmd {
                    UiCommand::UpdateSettings(s) => Some(&**s),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(updates.len(), 1, "{code}, overlay={overlay}, {:?}", view.actions);
            let prefs = updates.first().unwrap();
            assert_eq!(prefs.language, code);
            assert_eq!(prefs.keys, view.state.settings.keys);
            assert_eq!(prefs.theme, view.state.settings.theme);
            view.state.settings = (*prefs).clone();
            view.settle();
            let field = view.center(next);
            assert_eq!(field.x < 640., code == "fa", "{code}, overlay={overlay}, {field:?}");
            shown = next;
        }
    }
}

#[test]
fn translated_pages_and_widgets_have_no_untranslated_russian_captions() {
    for (overlay, active) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut view = View::new(overlay);
        if active {
            view.state = crate::tests::sample_state(overlay);
            view.state.settings.source = "m:1".into();
            view.state.settings.mic = "mic-1".into();
            view.state.settings.separate = true;
            view.state.status.recording = true;
            view.state.status.drops = 3;
            view.state.live = Some(view.state.settings.clone());
        }
        for code in ["en", "zh-CN", "fa"] {
            view.state.settings.language = code.into();
            for tab in [
                Tab::Home,
                Tab::Gallery,
                Tab::Quality,
                Tab::Audio,
                Tab::Hotkeys,
                Tab::Style,
                Tab::Updates,
            ] {
                view.app.tab = tab;
                if overlay {
                    view.app.open_overlay_page(tab);
                }
                view.settle();
                let leftover = view
                    .labels
                    .iter()
                    .filter(|(label, _)| {
                        label.contains(|c: char| matches!(c, 'А'..='я' | 'ё' | 'Ё'))
                    })
                    .collect::<Vec<_>>();
                assert!(leftover.is_empty(), "{code} {tab:?} overlay={overlay}: {leftover:?}");
            }
            if overlay {
                view.app.reset_transient();
                view.settle();
                assert!(
                    view.labels
                        .iter()
                        .any(|(label, _)| label == &Language::from_code(code).text("Клипы"))
                );
                assert!(view.labels.iter().all(|(label, _)| {
                    !label.contains(|c: char| matches!(c, 'А'..='я' | 'ё' | 'Ё'))
                }));
            }
        }
    }
}

#[test]
fn mirrored_search_hits_the_visible_position_in_latin_game_names() {
    for overlay in [false, true] {
        let mut view = View::new(overlay);
        view.state.settings.language = "fa".into();
        view.app.tab = Tab::Gallery;
        if overlay {
            view.app.open_overlay_page(Tab::Gallery);
        }
        view.app.search = "Deadlock".into();
        view.settle();
        let place = view.center("Deadlock");
        view.click(place + vec2(37., 0.));
        view.draw(vec![Event::Text("2".into())]);
        assert_eq!(view.app.search, "Deadlock2", "overlay={overlay}");
    }
}

#[test]
fn mirrored_panel_keeps_the_order_of_shortcut_keys() {
    let mut view = View::new(false);
    view.state.settings.language = "fa".into();
    view.state.settings.keys[4] = "Ctrl+Alt+V".into();
    view.app.tab = Tab::Hotkeys;
    view.settle();
    assert!(view.center("Ctrl").x < view.center("Alt").x);
    assert!(view.center("Alt").x < view.center("V").x);
}

#[test]
fn mirrored_clicks_match_scaled_win32_regions() {
    for scale in [80, 100, 129] {
        let mut view = View::new(true);
        view.app.reset_transient();
        view.state.settings.language = "fa".into();
        view.state.settings.other.insert(
            "overlayLayout".into(),
            serde_json::json!({"animate":false,"capture":{"scale":scale}}),
        );
        view.state.status.replay = true;
        view.state.status.seconds = 15.;
        view.settle();
        let pos = view.center("ذخیرهٔ کلیپ");
        assert!(pos.x > 640.);
        assert!(view.regions.iter().any(|&[x, y, r, b, rad]| {
            rad > 0
                && (f64::from(x)..=f64::from(r)).contains(&f64::from(pos.x))
                && (f64::from(y)..=f64::from(b)).contains(&f64::from(pos.y))
        }));
        view.actions.clear();
        view.click(pos);
        assert_eq!(
            view.actions
                .iter()
                .filter(|a| matches!(a, UiCommand::Capture(void_core::CaptureCommand::Clip)))
                .count(),
            1,
            "{scale} {:?}",
            view.actions
        );
    }
}

#[test]
fn display_fonts_cover_the_catalog() {
    let ctx = Context::default();
    theme::windows_fonts(&ctx);
    ctx.run_ui(RawInput::default(), |ui| {
        let chars = include_str!("../../../core/src/strings.tsv")
            .chars()
            .chain("简体中文فارسیРусскийEnglish年月日".chars())
            .filter(|&c| !c.is_whitespace() && (cfg!(windows) || c >= '\u{3000}'))
            .collect::<std::collections::BTreeSet<_>>();
        ui.fonts_mut(|fonts| {
            for id in [egui::FontId::proportional(14.), egui::FontId::monospace(14.)] {
                let missing =
                    chars.iter().copied().filter(|&c| !fonts.has_glyph(&id, c)).collect::<String>();
                assert!(missing.is_empty(), "{id:?} missing {missing:?}");
            }
        });
    })
    .drop_without_applying_deltas();
}

#[test]
fn video_moves_without_mirroring_pixels() {
    for id in [egui::TextureId::Managed(1), egui::TextureId::User(3)] {
        let mut mesh = egui::Mesh::with_texture(id);
        mesh.add_rect_with_uv(
            Rect::from_min_max(pos2(20., 40.), pos2(120., 140.)),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            egui::Color32::WHITE,
        );
        let mut shape = Shape::mesh(mesh.clone());
        mirror(&mut shape, 800.);
        let Shape::Mesh(result) = shape else { panic!("expected texture mesh") };
        for (a, b) in mesh.vertices.iter().zip(&result.vertices) {
            assert_eq!(b.pos, a.pos + vec2(660., 0.));
            assert_eq!(b.uv, a.uv);
        }
    }
}

#[test]
fn persian_and_shortcuts_render_in_reading_order() {
    let ctx = Context::default();
    theme::windows_fonts(&ctx);
    let output = ctx.run_ui(RawInput::default(), |ui| {
        set(&ctx, "fa");
        ui.label("ضبط 00:30 با Alt+V");
    });
    let text = output
        .shapes
        .iter()
        .find_map(|s| if let Shape::Text(t) = &s.shape { Some(t) } else { None })
        .unwrap();
    let glyphs: String = text
        .galley
        .rows
        .iter()
        .flat_map(|row| row.glyphs.iter())
        .filter(|g| g.advance_width > 0.)
        .map(|g| g.chr)
        .collect();
    assert!(glyphs.starts_with("Alt+V") && glyphs.contains("00:30"), "{glyphs}");
    #[cfg(windows)]
    assert!(glyphs.ends_with("طبض"), "{glyphs}");
    output.drop_without_applying_deltas();
}

#[test]
fn narrow_persian_labels_keep_their_start_inside_the_field() {
    let ctx = Context::default();
    theme::windows_fonts(&ctx);
    let output = ctx.run_ui(RawInput::default(), |ui| {
        set(&ctx, "fa");
        let area = Rect::from_min_size(pos2(40., 20.), vec2(87., 26.));
        crate::design::clipped_raw(
            ui,
            area,
            "ضبطبازیباضبطبازیباضبطبازیباضبطبازی",
            14.,
            true,
            egui::Color32::WHITE,
        );
    });
    let caption = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) => Some(t),
            _ => None,
        })
        .unwrap();
    assert!(caption.galley.text().starts_with("ضبط") && caption.galley.text().ends_with('…'));
    assert!(caption.galley.size().x <= 88.);
    output.drop_without_applying_deltas();
}
