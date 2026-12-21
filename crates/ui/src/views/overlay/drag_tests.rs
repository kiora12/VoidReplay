//! Exercise rendered layers and the host's settings round-trip, not just the layout solver.
use super::*;
use egui::{Event, Modifiers, PointerButton, RawInput};

struct Overlay {
    ctx: Context,
    app: VoidUi,
    state: UiState,
    masks: (Vec<[i32; 5]>, Vec<[i32; 5]>),
}

impl Overlay {
    fn open(settings: Settings) -> Self {
        let mut overlay = Self {
            ctx: Context::default(),
            app: VoidUi::new(),
            masks: Default::default(),
            state: UiState { settings, overlay: true, ..Default::default() },
        };
        for _ in 0..4 {
            overlay.frame(vec![]);
        }
        overlay
    }

    fn frame(&mut self, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.))),
            events,
            ..Default::default()
        };
        self.ctx
            .run_ui(input, |ui| {
                for cmd in self.app.render(ui, &self.state) {
                    if let UiCommand::UpdateSettings(config) = cmd {
                        self.state.settings = *config;
                    }
                }
                self.masks = self.app.overlay_surfaces(ui.ctx());
            })
            .drop_without_applying_deltas();
    }

    fn card(&self, index: usize) -> Rect {
        let id = Id::unique(("void-widget", index));
        self.ctx.memory(|m| {
            let layer = LayerId::new(Order::Middle, id);
            m.to_global.get(&layer).copied().unwrap_or_default() * m.area_rect(id).unwrap()
        })
    }

    fn drag_capture(&mut self, to: Pos2) {
        let from = self.card(1).min + vec2(100., 24.);
        let press = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![press(from, true)]);
        for part in [0.2, 0.6, 0.98, 1.] {
            self.frame(vec![Event::PointerMoved(from.lerp(to, part))]);
        }
        // Let the pointer settle inside the intended zone before releasing.
        for _ in 0..12 {
            self.frame(vec![]);
        }
        self.frame(vec![press(to, false)]);
        for _ in 0..16 {
            self.frame(vec![]);
        }
    }
}

fn pair(locked: bool) -> Overlay {
    let mut settings = Settings::default();
    settings.other.insert(
        "overlayLayout".into(),
        serde_json::json!({
            "animate": false, "audio": {"hidden": true}, "quality": {"hidden": true},
            "clips": {"locked": locked}
        }),
    );
    Overlay::open(settings)
}

#[test]
fn drop_on_center_swaps_both_cards_and_persists_both_positions() {
    let mut overlay = pair(false);
    let (a, b) = (overlay.card(1), overlay.card(3));
    overlay.drag_capture(b.center());
    let restored = Overlay::open(overlay.state.settings.clone());
    for ui in [&overlay, &restored] {
        assert!(ui.card(1).min.distance(b.min) < 1.);
        assert!(ui.card(3).min.distance(a.min) < 1.);
    }
}

#[test]
fn edge_drop_pushes_a_neighbour_but_never_moves_a_pin() {
    for locked in [false, true] {
        let mut overlay = pair(locked);
        let (a, b) = (overlay.card(1), overlay.card(3));
        overlay.drag_capture(b.left_center() + vec2(6., 0.));
        let (moved, neighbour) = (overlay.card(1), overlay.card(3));
        assert!(!moved.expand(9.9).intersects(neighbour), "{moved:?} {neighbour:?}");
        assert_eq!(neighbour.min.distance(b.min) < 1., locked);
        assert!(neighbour.min.distance(a.min) > 10., "edge drop swapped cards");
    }
}

#[test]
fn scaled_legacy_overlap_is_repaired_and_free_drop_snaps_after_reopening() {
    let mut settings = Settings::default();
    settings.other.insert(
        "overlayLayout".into(),
        serde_json::json!({
            "animate": false, "toolbar": {"scale": 129}, "audio": {"hidden": true},
            "capture": {"scale": 129, "x": 0, "y": 0},
            "clips": {"scale": 129, "x": 1, "y": 0},
            "quality": {"scale": 129, "x": 1, "y": 0.39249}
        }),
    );
    let mut overlay = Overlay::open(settings);
    assert!(!overlay.card(3).expand(9.9).intersects(overlay.card(4)));
    let origin = overlay.card(1).min;
    overlay.drag_capture(origin + vec2(100., 24.) + vec2(301., 107.));
    let restored = Overlay::open(overlay.state.settings);
    assert!(!restored.card(3).expand(9.9).intersects(restored.card(4)));
    assert!(restored.card(1).min.distance(origin + vec2(300., 108.)) < 0.1);
}

#[test]
fn drop_preview_is_transient_and_never_blurs_the_destination() {
    let mut overlay = pair(false);
    let from = overlay.card(1).min + vec2(100., 24.);
    let to = overlay.card(3).center();
    let press = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    let saved = overlay.state.settings.other.clone();
    overlay.frame(vec![Event::PointerMoved(from)]);
    overlay.frame(vec![press(from, true)]);
    overlay.frame(vec![Event::PointerMoved(to)]);
    overlay.frame(vec![]);
    let preview = overlay.app.overlay_drag.as_ref().unwrap();
    assert_eq!(preview.zones().count(), 2);
    assert_eq!(overlay.masks.0.iter().filter(|r| r[4] == 14).count(), 2);
    assert!(overlay.masks.1.iter().all(|r| r[4] != 14));
    assert_eq!(overlay.state.settings.other, saved);
    assert!(preview.zones().all(|(_, r)| r.area() < 140_000.));
    overlay.frame(vec![press(to, false)]);
    assert!(overlay.app.overlay_drag.is_none());
    assert_eq!(overlay.masks.0, overlay.masks.1);
    assert_ne!(overlay.state.settings.other, saved);
}
