use egui::{Align2, Color32, CornerRadius, Rect, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use lb_ui::color::{Colors, Hue, Mode, Oklch, apca};
use workspace_rs::style::{Button, Radius, Space, TypeRole};
use workspace_rs::theme::palette_v2::{Palette, Theme, ThemeExt as _};

use super::{code, halves, label, section};

const MODES: [(&str, Mode); 2] = [("Light", Mode::Light), ("Dark", Mode::Dark)];

/// `colors` are the ones chosen in the catalog's controls; the page shows them
/// in both modes.
pub fn show(ui: &mut Ui, t: &Theme, colors: &Colors) {
    for (rect, (_, mode)) in halves(ui, 400.0).into_iter().zip(MODES) {
        let shown = Theme::from_colors(colors.with_mode(mode));
        ui.ctx().set_lb_theme(shown);
        preview(ui, &shown, rect, mode);
    }
    ui.ctx().set_lb_theme(*t);

    let both = MODES.map(|(_, mode)| colors.with_mode(mode));
    section(
        ui,
        t,
        "Neutral roles",
        "Backgrounds show how far they are from the page in lightness; text, how well it reads on it.",
    );
    for (rect, c) in halves(ui, 8.0 * 34.0 + 30.0).into_iter().zip(&both) {
        neutral_roles(ui, c, rect);
    }

    section(
        ui,
        t,
        "Hue roles",
        "Each background with the text made for it. The accent is one of the hues.",
    );
    for (rect, c) in halves(ui, 6.0 * 42.0 + 30.0).into_iter().zip(&both) {
        hue_roles(ui, c, rect);
    }

    section(ui, t, "Usage", "Ask for the job, not the color.");
    code(
        ui,
        t,
        "// c: lb_ui::color::Colors\n\
         c.neutral.panel           // a sidebar\n\
         c.neutral.muted           // a caption on it\n\
         c.accent().fill           // a filled button\n\
         c.accent().on_fill        // its label\n\
         c.accent().tint           // a pill\n\
         c.accent().on_raised      // its text\n\
         c.hue(Hue::Red).on_page   // an error message",
    );
}

/// A slice of the app: the same widgets and theme calls it draws with.
fn preview(ui: &mut Ui, t: &Theme, rect: Rect, mode: Mode) {
    let radius = 12;
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius), t.neutral_bg());
    let (side, page) = rect.split_left_right_at_x(rect.left() + 130.0);
    let left = CornerRadius { nw: radius, sw: radius, ne: 0, se: 0 };
    ui.painter()
        .rect_filled(side, left, t.neutral_bg_secondary());

    let colors = t.colors.expect("the catalog's themes are derived");
    let (ink, quiet) = (t.neutral_fg(), t.neutral_fg_secondary());
    let x = side.left() + Space::Md.pts();
    let name = if mode == Mode::Dark { "Dark" } else { "Light" };
    label(ui, pos2(x, side.top() + 24.0), name, TypeRole::Heading, ink);
    for (i, row) in ["Journal", "Recipes", "Trip plan", "Reading"]
        .into_iter()
        .enumerate()
    {
        let y = side.top() + 62.0 + i as f32 * 28.0;
        if i == 1 {
            let row = Rect::from_center_size(pos2(side.center().x, y), vec2(118.0, 26.0));
            ui.painter()
                .rect_filled(row, Radius::Control.corner(), t.neutral_bg_tertiary());
        }
        label(ui, pos2(x, y), row, TypeRole::Body, if i == 1 { ink } else { quiet });
    }
    let status = pos2(x + 3.0, side.bottom() - 20.0);
    ui.painter()
        .circle_filled(status, 3.0, t.fill(Palette::Green));
    label(ui, status + vec2(10.0, 0.0), "Synced", TypeRole::Caption, quiet);

    let x = page.left() + Space::Lg.pts();
    let right = page.right() - Space::Lg.pts();
    let mut y = page.top() + 30.0;
    label(ui, pos2(x, y), "Sourdough", TypeRole::Title, ink);
    y += 32.0;
    label(ui, pos2(x, y), "Feed the starter the night before.", TypeRole::Body, ink);
    y += 24.0;
    let link = label(ui, pos2(x, y), "Starter notes", TypeRole::Body, t.accent());
    ui.painter()
        .hline(link.x_range(), link.bottom(), Stroke::new(1.0, t.accent()));
    label(ui, pos2(link.right() + 10.0, y), "edited yesterday", TypeRole::Body, quiet);
    y += 27.0;
    let picked = ui
        .painter()
        .layout_no_wrap("Selected text".into(), TypeRole::Body.font_id(), ink);
    let under = Rect::from_min_size(pos2(x, y - 10.0), picked.size() + vec2(6.0, 2.0));
    let selection = ui.ctx().global_style().visuals.selection.bg_fill;
    ui.painter().rect_filled(under, 2.0, selection);
    ui.painter().galley(under.min + vec2(3.0, 1.0), picked, ink);
    let mark = Rect::from_min_size(pos2(under.right() + 12.0, y - 10.0), vec2(80.0, 20.0));
    let highlight = colors.hue(Hue::Yellow).tint;
    ui.painter().rect_filled(mark, 2.0, highlight);
    label(ui, pos2(mark.left() + 4.0, y), "Highlight", TypeRole::Body, ink);
    let pill = Rect::from_min_size(pos2(mark.right() + 12.0, y - 10.0), vec2(74.0, 20.0));
    ui.painter()
        .rect_filled(pill, 4.0, t.neutral_bg_secondary());
    label(ui, pos2(pill.left() + 6.0, y), "code_pill", TypeRole::Mono, colors.accent().on_raised);
    y += 26.0;
    ui.painter()
        .hline(x..=right, y, Stroke::new(1.0, t.hairline()));
    y += 22.0;

    let chips = [
        ("Error", Palette::Red),
        ("Saved", Palette::Green),
        ("Dirty", Palette::Yellow),
        ("Info", Palette::Blue),
        ("Draft", Palette::Magenta),
        ("New", Palette::Cyan),
    ];
    let mut chip_x = x;
    for (name, p) in chips {
        let w = 46.0;
        let chip = Rect::from_min_size(pos2(chip_x, y - 11.0), vec2(w, 22.0));
        let (plate, on_plate) = t.tint(p);
        ui.painter().rect_filled(chip, 6.0, plate);
        ui.painter().text(
            chip.center(),
            Align2::CENTER_CENTER,
            name,
            TypeRole::Caption.font_id(),
            on_plate,
        );
        chip_x += w + 6.0;
    }
    y += 32.0;
    for (title, body, p) in [
        ("Tip", "Weigh the flour.", Palette::Green),
        ("Warning", "The dough will stick.", Palette::Yellow),
    ] {
        let bar = Rect::from_min_size(pos2(x, y - 10.0), vec2(3.0, 20.0));
        ui.painter().rect_filled(bar, 1.5, t.fg().get_color(p));
        let end = label(ui, pos2(x + 12.0, y), title, TypeRole::Body, t.fg().get_color(p));
        label(ui, pos2(end.right() + 8.0, y), body, TypeRole::Body, ink);
        y += 28.0;
    }
    let field = Rect::from_min_size(pos2(x, y - 4.0), vec2(right - x, 30.0));
    ui.painter().rect_stroke(
        field,
        Radius::Control.corner(),
        Stroke::new(1.0, t.neutral()),
        StrokeKind::Inside,
    );
    label(ui, field.left_center() + vec2(10.0, 0.0), "Search", TypeRole::Body, quiet);
    y = field.bottom() + Space::Md.pts();

    let row = Rect::from_min_size(pos2(x, y), vec2(right - x, 32.0));
    // a child, because a scope would move the page's cursor up to this row
    ui.new_child(UiBuilder::new().max_rect(row).id_salt(name))
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = Space::Sm.pts();
            Button::primary(t, "Share").show(ui);
            Button::primary(t, "Upgrade").accent().show(ui);
            Button::secondary(t, "Copy").show(ui);
            Button::primary(t, "Delete").danger().show(ui);
        });
    let edge = Stroke::new(1.0, t.hairline());
    ui.painter()
        .rect_stroke(rect, CornerRadius::same(radius), edge, StrokeKind::Inside);
}

fn plate(ui: &Ui, c: &Colors, rect: Rect) -> Rect {
    ui.painter().rect_filled(rect, 12.0, c.neutral.page);
    ui.painter()
        .rect_stroke(rect, 12.0, Stroke::new(1.0, c.neutral.outline), StrokeKind::Inside);
    rect.shrink(Space::Md.pts())
}

fn neutral_roles(ui: &Ui, c: &Colors, rect: Rect) {
    let n = c.neutral;
    let body = plate(ui, c, rect);
    let l = |color: Color32| Oklch::from(color).l * 100.0;
    let backgrounds = [
        ("page", n.page),
        ("panel", n.panel),
        ("control", n.control),
        ("hovered", n.hovered),
        ("pressed", n.pressed),
        ("outline", n.outline),
    ]
    .map(|(name, color)| (name, color, format!("{:.0} away", (l(color) - l(n.page)).abs())));
    let text = [("muted", n.muted), ("text", n.text)]
        .map(|(name, color)| (name, color, format!("reads {:.0}", apca(color, n.page))));
    for (i, (name, color, contrast)) in backgrounds.into_iter().chain(text).enumerate() {
        let y = body.top() + 17.0 + i as f32 * 34.0;
        let swatch = Rect::from_center_size(pos2(body.left() + 28.0, y), vec2(56.0, 26.0));
        ui.painter().rect_filled(swatch, 6.0, color);
        if i == 0 {
            let edge = Stroke::new(1.0, n.outline);
            ui.painter()
                .rect_stroke(swatch, 6.0, edge, StrokeKind::Inside);
        }
        label(ui, pos2(swatch.right() + 14.0, y), name, TypeRole::Mono, n.text);
        label(ui, pos2(body.left() + 250.0, y), &hex(color), TypeRole::Mono, n.muted);
        label(ui, pos2(body.left() + 350.0, y), &contrast, TypeRole::Mono, n.muted);
    }
}

fn hue_roles(ui: &Ui, c: &Colors, rect: Rect) {
    let body = plate(ui, c, rect);
    let w = body.width() / 6.0;
    for (i, hue) in Hue::ALL.into_iter().enumerate() {
        let p = c.hue(hue);
        let y = body.top() + 21.0 + i as f32 * 42.0;
        let cells = [
            ("fill", p.fill, p.on_fill),
            ("hover", p.fill_hovered, p.on_fill),
            ("press", p.fill_pressed, p.on_fill),
            ("tint", p.tint, p.on_raised),
            ("selection", p.selection, c.neutral.text),
            ("on page", c.neutral.page, p.on_page),
        ];
        for (col, (name, ground, text)) in cells.into_iter().enumerate() {
            let center = pos2(body.left() + (col as f32 + 0.5) * w, y);
            let cell = Rect::from_center_size(center, vec2(w - 6.0, 32.0));
            ui.painter().rect_filled(cell, 6.0, ground);
            ui.painter()
                .text(center, Align2::CENTER_CENTER, name, TypeRole::Body.font_id(), text);
        }
    }
}

fn hex(c: Color32) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b())
}
