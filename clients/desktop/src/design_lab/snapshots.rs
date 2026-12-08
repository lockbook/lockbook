//! Headless offscreen 2× Retina PNG snapshot harness for visual inspection of
//! every Design Lab page and polarity configuration.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use egui::{Context, FontDefinitions, Id, RawInput, Rect, ViewportId, pos2, vec2};
use egui_wgpu_renderer::egui_wgpu::{self, RendererOptions};
use egui_wgpu_renderer::{OFFSCREEN_FORMAT, OffscreenFrame, render_offscreen};
use workspace_rs::theme::palette_v2::Mode;
use workspace_rs::widgets::glyphon_cache::GlyphonCache;

use super::kit::button::{
    CornerStyle, DangerRest, GhostRest, KbdStyle, PrimaryFill, SecondaryStyle,
};
use super::kit::color::{Accent, ColorSystem, ThemeSeed};
use super::kit::controls::{
    ControlStyle, EditorFormatSurface, MenuCheck, MenuDensity, MenuHighlight, MenuIconStyle,
    PickerTrigger, SegmentedStyle, SettingsGroup, SwatchCue, SwatchLayout, SwatchShape, SwitchCue,
    ValueInk, ValueShape,
};
use super::kit::elements::{
    FileIconPalette, FolderIconStyle, IconActiveStyle, IconStyle, SelectionBorder, SurfaceBorder,
    SurfaceShadow, SurfaceStyle,
};
use super::kit::feedback::{
    BadgeStyle, CalloutStyle, FeedbackStyle, HealthyCue, LoadingCue, ProgressFill, ProgressShape,
};
use super::kit::overlays::{
    ModalFooter, OverlayStyle, ScrimStyle, ToastPosition, ToastSurface, TooltipSurface,
};
use super::kit::scroll::{
    GrabInk, OpenEdgeCue, RevealMotion, RevealPlacement, ScrollChain, ScrollStyle, Scrollbar,
    TailRoom, ThumbShape,
};
use super::kit::sidebar::{CollapsedAccess, SidebarAnim, SidebarGround};
use super::state::{LabPage, LabStyles, ModeLook, PersistedLabState, SharedElements};

use super::DesignLabApp;
use super::kit::elements;

/// Window heights, in points, that show each page whole.
const TYPE_H: f32 = 2460.0;
const COLOR_H: f32 = 1660.0;
const FILES_H: f32 = 2340.0;
const SCROLL_H: f32 = 2740.0;
const CONTROLS_TOP_H: f32 = 2560.0;
const CONTROLS_REST_H: f32 = 1640.0;
const FEEDBACK_H: f32 = 3080.0;
const OVERLAYS_H: f32 = 3240.0;
const FILE_TREE_H: f32 = 2700.0;
const SIDEBAR_H: f32 = 2540.0;
const DND_H: f32 = 1480.0;
const SETTINGS_H: f32 = 1240.0;

/// One image: a page under one theme, mode, and set of choices.
struct Shot {
    name: &'static str,
    page: LabPage,
    seed: ThemeSeed,
    mode: Mode,
    styles: LabStyles,
    /// Window height in points; the width is fixed.
    height: f32,
    /// Where the page column starts scrolled.
    scroll_y: f32,
    sidebar_open: bool,
}

impl Shot {
    fn new(
        name: &'static str, page: LabPage, seed: ThemeSeed, (mode, styles): (Mode, LabStyles),
        height: f32,
    ) -> Self {
        Self { name, page, seed, mode, styles, height, scroll_y: 0.0, sidebar_open: true }
    }

    fn scrolled(self, scroll_y: f32) -> Self {
        Self { scroll_y, ..self }
    }

    fn sidebar_closed(self) -> Self {
        Self { sidebar_open: false, ..self }
    }
}

struct ThreadWaker(Thread);
impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = TaskContext::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => thread::park(),
        }
    }
}

/// Scripted input for a snapshot run: click `click` once (in points), rest the
/// pointer at `hover`, then play `keys` one per frame. Lets popovers, submenus,
/// hover states, and keyboard paths be inspected headlessly
/// (`--click x,y --hover x,y --keys ArrowDown,text:ser,Enter`, usually with
/// `--only`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ScriptedInput {
    pub(crate) click: Option<egui::Pos2>,
    pub(crate) hover: Option<egui::Pos2>,
    /// Scroll by this many points with the pointer here
    /// (`--wheel x,y,dy`; positive `dy` scrolls forward).
    pub(crate) wheel: Option<(egui::Pos2, f32)>,
    pub(crate) keys: Vec<ScriptedKey>,
    /// Shoot a window this tall instead of the shot's own height (`--height`).
    pub(crate) height: Option<f32>,
    /// Start the page scrolled here, then leave it free to be scrolled by the
    /// scripted input (`--page-scroll`).
    pub(crate) page_scroll: Option<f32>,
}

#[derive(Clone, Debug)]
pub(crate) enum ScriptedKey {
    Press(egui::Key),
    Text(String),
}

impl ScriptedKey {
    /// `text:abc` types text; anything else is an egui key name.
    pub(crate) fn parse(token: &str) -> Option<Self> {
        match token.strip_prefix("text:") {
            Some(text) => Some(Self::Text(text.to_owned())),
            None => egui::Key::from_name(token).map(Self::Press),
        }
    }
}

/// First frame that plays a scripted key.
const KEYS_START: usize = 8;

/// Render every shot whose file name contains `only` (all shots when `None`).
/// `saved` additionally renders the pages still being paired on with the
/// styles, theme, and accent persisted by the interactive lab, in both modes.
pub(crate) fn run_snapshots(
    out_dir: &Path, only: Option<&str>, saved: Option<&PersistedLabState>, scripted: &ScriptedInput,
) {
    std::fs::create_dir_all(out_dir).expect("create snapshot output dir");

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("no headless wgpu adapter");
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        .expect("request headless wgpu device");

    let ctx = Context::default();
    let mut fonts = FontDefinitions::default();
    workspace_rs::register_fonts(&mut fonts);
    elements::register_phosphor_weights(&mut fonts);
    ctx.set_fonts(fonts);
    ctx.data_mut(|d| d.insert_temp(Id::unique("design_fonts_installed"), ()));
    egui_extras::install_image_loaders(&ctx);
    let font_system = workspace_rs::register_font_system(&ctx);

    let samples = 4u32;
    let mut egui_renderer = egui_wgpu::Renderer::new(
        &device,
        OFFSCREEN_FORMAT,
        RendererOptions { msaa_samples: samples, ..Default::default() },
    );
    workspace_rs::register_render_callback_resources(
        &device,
        &queue,
        OFFSCREEN_FORMAT,
        &mut egui_renderer,
        Arc::clone(&font_system),
        samples,
    );

    let mut app = DesignLabApp::default();
    let started = Instant::now();
    let ppp = 2.0_f32;
    let glyphon = ctx.data(|d| d.get_temp::<Arc<Mutex<GlyphonCache>>>(Id::NULL));

    let mut mono_seed = ThemeSeed::mnemonic();
    mono_seed.accent = Accent::Ink;
    let mut vscode_yellow_seed = ThemeSeed::from_lb_theme(
        "VS Code",
        &workspace_rs::theme::palette_v2::Theme::vscode(Mode::Dark),
    );
    vscode_yellow_seed.accent = Accent::Yellow;

    let mut default_styles = LabStyles::default();
    default_styles.shared.folder_icon = FolderIconStyle::TwoTone;
    default_styles.dark.file_icon_palette = FileIconPalette::PerType;
    let alt_styles = LabStyles {
        shared: SharedElements {
            icon_style: IconStyle::Regular,
            icon_active: IconActiveStyle::Duotone,
            folder_icon: FolderIconStyle::TwoTone,
            corner: CornerStyle::Soft,
            kbd: KbdStyle::Inline,
            ..SharedElements::default()
        },
        dark: ModeLook {
            surface: SurfaceStyle { border: SurfaceBorder::None, shadow: SurfaceShadow::Ambient },
            ..ModeLook::default_dark()
        },
        light: ModeLook {
            primary: PrimaryFill::Restrained,
            secondary: SecondaryStyle::Plate,
            ghost_rest: GhostRest::Primary,
            danger_rest: DangerRest::RedInk,
            file_icon_palette: FileIconPalette::Accent,
            selection_border: SelectionBorder::None,
            surface: SurfaceStyle { border: SurfaceBorder::None, shadow: SurfaceShadow::Contact },
            ..ModeLook::default_light()
        },
    };

    // Exercises every non-default control option on the least forgiving
    // tokens: outlined secondaries, sharp corners, hairline surfaces.
    let mut controls_alt_styles = default_styles;
    controls_alt_styles.shared.corner = CornerStyle::Sharp;
    controls_alt_styles.shared.kbd = KbdStyle::PerKey;
    controls_alt_styles.shared.controls = ControlStyle {
        value_ink: ValueInk::Selection,
        value_shape: ValueShape::Cornered,
        switch_cue: SwitchCue::Marks,
        segmented: SegmentedStyle::Underline,
        picker: PickerTrigger::Field,
        settings_group: SettingsGroup::Tiles,
        swatch_layout: SwatchLayout::Named,
        swatch_shape: SwatchShape::Sample,
        swatch_cue: SwatchCue::Check,
        menu_highlight: MenuHighlight::Solid,
        menu_icons: MenuIconStyle::Full,
        menu_check: MenuCheck::Trailing,
        menu_density: MenuDensity::Airy,
        editor_format: EditorFormatSurface::ContextSubmenu,
        ..ControlStyle::default()
    };
    for look in [&mut controls_alt_styles.dark, &mut controls_alt_styles.light] {
        look.secondary = SecondaryStyle::Outline;
        look.danger_rest = DangerRest::HoverRed;
    }

    let mut floating_light_styles = alt_styles;
    floating_light_styles.light.sidebar_ground = SidebarGround::FloatingCard;

    let mut rail_dark_styles = default_styles;
    rail_dark_styles.shared.collapsed_access = CollapsedAccess::IconRail;

    let mnemonic = ThemeSeed::mnemonic();
    let dark = |styles| (Mode::Dark, styles);
    let light = |styles| (Mode::Light, styles);

    // Shots follow the lab's reading order; the number is the page's place.
    let mut shots = vec![
        Shot::new(
            "01_type_dark.png",
            LabPage::TypeAndSpace,
            mnemonic,
            dark(default_styles),
            TYPE_H,
        ),
        Shot::new(
            "01_type_light.png",
            LabPage::TypeAndSpace,
            mnemonic,
            light(default_styles),
            TYPE_H,
        ),
        Shot::new("02_color_dark.png", LabPage::Color, mnemonic, dark(default_styles), COLOR_H),
        Shot::new("02_color_light.png", LabPage::Color, mnemonic, light(default_styles), COLOR_H),
        Shot::new(
            "03_elements_dark.png",
            LabPage::Elements,
            mono_seed,
            dark(default_styles),
            3380.0,
        ),
        Shot::new("03_elements_light.png", LabPage::Elements, mono_seed, light(alt_styles), 3380.0),
        Shot::new("04_buttons_dark.png", LabPage::Buttons, mono_seed, dark(default_styles), 2380.0),
        Shot::new(
            "04_buttons_light.png",
            LabPage::Buttons,
            vscode_yellow_seed,
            light(alt_styles),
            2380.0,
        ),
        Shot::new("05_inputs_dark.png", LabPage::Inputs, mnemonic, dark(default_styles), 2120.0),
        Shot::new("05_inputs_light.png", LabPage::Inputs, mnemonic, light(alt_styles), 2120.0),
        Shot::new("06_files_dark.png", LabPage::Files, mnemonic, dark(default_styles), FILES_H),
        Shot::new("06_files_light.png", LabPage::Files, mnemonic, light(alt_styles), FILES_H),
    ];

    // The Scroll page in its defaults, and with every non-default choice.
    let mut scroll_alt_styles = alt_styles;
    scroll_alt_styles.shared.scroll = ScrollStyle {
        open_cue: OpenEdgeCue::Shade,
        bar: Scrollbar::Always,
        thumb: ThumbShape::Expanding,
        grab_ink: GrabInk::Accent,
        tail: TailRoom::HalfView,
        reveal_place: RevealPlacement::Center,
        reveal_motion: RevealMotion::Jump,
        chain: ScrollChain::Contain,
    };
    shots.extend([
        Shot::new("07_scroll_dark.png", LabPage::Scroll, mnemonic, dark(default_styles), SCROLL_H),
        Shot::new(
            "07_scroll_light.png",
            LabPage::Scroll,
            mnemonic,
            light(scroll_alt_styles),
            SCROLL_H,
        ),
    ]);

    // Controls is taller than one sensible image: a top half and the rest.
    let controls = |top: &'static str, rest: &'static str, seed, look: (Mode, LabStyles)| {
        [
            Shot::new(top, LabPage::Controls, seed, look, CONTROLS_TOP_H),
            Shot::new(rest, LabPage::Controls, seed, look, CONTROLS_REST_H)
                .scrolled(CONTROLS_TOP_H - 190.0),
        ]
    };
    shots.extend(controls(
        "08_controls_dark.png",
        "08b_controls_menus_dark.png",
        mnemonic,
        dark(default_styles),
    ));
    shots.extend(controls(
        "08_controls_light.png",
        "08b_controls_menus_light.png",
        mnemonic,
        light(alt_styles),
    ));
    shots.extend(controls(
        "08c_controls_alt_dark.png",
        "08d_controls_alt_menus_dark.png",
        mnemonic,
        dark(controls_alt_styles),
    ));

    let mut feedback_alt_styles = alt_styles;
    feedback_alt_styles.shared.feedback = FeedbackStyle {
        healthy_cue: HealthyCue::AlwaysGreen,
        badge: BadgeStyle::Outlined,
        progress_shape: ProgressShape::Segmented,
        progress_fill: ProgressFill::Neutral,
        callout: CalloutStyle::AccentRail,
        loading: LoadingCue::Skeleton,
        ..FeedbackStyle::default()
    };
    let mut overlays_alt_styles = alt_styles;
    overlays_alt_styles.shared.overlays = OverlayStyle {
        toast_surface: ToastSurface::Inverted,
        toast_position: ToastPosition::BottomRight,
        tooltip_surface: TooltipSurface::Matched,
        scrim: ScrimStyle::Deep,
        modal_footer: ModalFooter::Split,
        ..OverlayStyle::default()
    };
    shots.extend([
        Shot::new(
            "09_feedback_dark.png",
            LabPage::Feedback,
            mnemonic,
            dark(default_styles),
            FEEDBACK_H,
        ),
        Shot::new(
            "09_feedback_light.png",
            LabPage::Feedback,
            mnemonic,
            light(default_styles),
            FEEDBACK_H,
        ),
        Shot::new(
            "09b_feedback_alt_dark.png",
            LabPage::Feedback,
            mnemonic,
            dark(feedback_alt_styles),
            FEEDBACK_H,
        ),
        Shot::new(
            "10_overlays_dark.png",
            LabPage::Overlays,
            mnemonic,
            dark(default_styles),
            OVERLAYS_H,
        ),
        Shot::new(
            "10_overlays_light.png",
            LabPage::Overlays,
            mnemonic,
            light(default_styles),
            OVERLAYS_H,
        ),
        Shot::new(
            "10b_overlays_alt_dark.png",
            LabPage::Overlays,
            mnemonic,
            dark(overlays_alt_styles),
            OVERLAYS_H,
        ),
    ]);

    shots.extend([
        Shot::new(
            "10_file_tree_dark.png",
            LabPage::FileTree,
            mnemonic,
            dark(default_styles),
            FILE_TREE_H,
        ),
        Shot::new(
            "10_file_tree_light.png",
            LabPage::FileTree,
            mnemonic,
            light(alt_styles),
            FILE_TREE_H,
        ),
        Shot::new(
            "11_sidebar_dark.png",
            LabPage::Sidebar,
            mnemonic,
            dark(default_styles),
            SIDEBAR_H,
        ),
        Shot::new("11_sidebar_light.png", LabPage::Sidebar, mnemonic, light(alt_styles), SIDEBAR_H),
        Shot::new(
            "11b_sidebar_floating_light.png",
            LabPage::Sidebar,
            mnemonic,
            light(floating_light_styles),
            1040.0,
        ),
        Shot::new(
            "11c_sidebar_rail_dark.png",
            LabPage::Sidebar,
            mnemonic,
            dark(rail_dark_styles),
            1040.0,
        )
        .sidebar_closed(),
        Shot::new(
            "12_dnd_dark.png",
            LabPage::DragDrop,
            mnemonic,
            dark(default_styles),
            DND_H,
        ),
        Shot::new(
            "12_dnd_light.png",
            LabPage::DragDrop,
            mnemonic,
            light(default_styles),
            DND_H,
        ),
        Shot::new(
            "12_settings_dark.png",
            LabPage::Settings,
            mnemonic,
            dark(default_styles),
            SETTINGS_H,
        ),
        Shot::new(
            "12_settings_light.png",
            LabPage::Settings,
            mnemonic,
            light(alt_styles),
            SETTINGS_H,
        ),
        Shot::new(
            "12b_settings_alt_dark.png",
            LabPage::Settings,
            mnemonic,
            dark(controls_alt_styles),
            SETTINGS_H,
        ),
    ]);

    // The pages still being paired on, as the interactive lab last saved them.
    if let Some(p) = saved {
        let mut seed = ThemeSeed::presets()
            .into_iter()
            .find(|s| s.name == p.theme_name)
            .unwrap_or_else(ThemeSeed::mnemonic);
        seed.accent = p.accent;
        shots.extend(controls(
            "saved_08_controls_dark.png",
            "saved_08b_controls_menus_dark.png",
            seed,
            dark(p.styles),
        ));
        shots.extend(controls(
            "saved_08_controls_light.png",
            "saved_08b_controls_menus_light.png",
            seed,
            light(p.styles),
        ));
        for (name, page, mode, height) in [
            ("saved_07_scroll_dark.png", LabPage::Scroll, Mode::Dark, SCROLL_H),
            ("saved_07_scroll_light.png", LabPage::Scroll, Mode::Light, SCROLL_H),
            ("saved_09_feedback_dark.png", LabPage::Feedback, Mode::Dark, FEEDBACK_H),
            ("saved_09_feedback_light.png", LabPage::Feedback, Mode::Light, FEEDBACK_H),
            ("saved_10_overlays_dark.png", LabPage::Overlays, Mode::Dark, OVERLAYS_H),
            ("saved_10_overlays_light.png", LabPage::Overlays, Mode::Light, OVERLAYS_H),
            ("saved_10_file_tree_dark.png", LabPage::FileTree, Mode::Dark, FILE_TREE_H),
            ("saved_10_file_tree_light.png", LabPage::FileTree, Mode::Light, FILE_TREE_H),
            ("saved_11_sidebar_dark.png", LabPage::Sidebar, Mode::Dark, SIDEBAR_H),
            ("saved_11_sidebar_light.png", LabPage::Sidebar, Mode::Light, SIDEBAR_H),
            ("saved_12_settings_dark.png", LabPage::Settings, Mode::Dark, SETTINGS_H),
            ("saved_12_settings_light.png", LabPage::Settings, Mode::Light, SETTINGS_H),
        ] {
            shots.push(Shot::new(name, page, seed, (mode, p.styles), height));
        }
    }

    for shot in shots {
        let Shot {
            name,
            page,
            seed,
            mode,
            styles: lab_styles,
            height,
            scroll_y,
            sidebar_open: sb_open,
        } = shot;
        if only.is_some_and(|needle| !name.contains(needle)) {
            continue;
        }
        workspace_rs::font::choose(None, None);
        app.page = page;
        app.seed = seed;
        app.mode_override = Some(mode);
        app.styles = lab_styles;
        // A page shot from its top stays free for scripted input to scroll.
        app.snapshot_scroll_y = scripted
            .page_scroll
            .or((scroll_y > 0.0).then_some(scroll_y));
        let height = scripted.height.unwrap_or(height);
        app.sidebar_open = sb_open;
        app.sidebar_peeking = false;
        app.sidebar_open_anim = SidebarAnim::settled(if sb_open { 1.0 } else { 0.0 });
        app.sidebar_peek_anim = SidebarAnim::settled(0.0);
        let points = vec2(1120.0, height);

        let settle_start = Instant::now();
        let mut frame_idx = 0usize;
        let final_out = loop {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), points)),
                time: Some(started.elapsed().as_secs_f64()),
                ..Default::default()
            };
            // Frames 2–4 play the scripted click; frame 5 parks the pointer.
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            match (frame_idx, scripted.click, scripted.hover) {
                (2, Some(p), _) => input.events.push(egui::Event::PointerMoved(p)),
                (3, Some(p), _) => input.events.push(button(p, true)),
                (4, Some(p), _) => input.events.push(button(p, false)),
                (5, _, Some(p)) => input.events.push(egui::Event::PointerMoved(p)),
                _ => {}
            }
            // Frame 5 parks the pointer for the wheel; frame 6 turns it.
            match (frame_idx, scripted.wheel) {
                (5, Some((p, _))) => input.events.push(egui::Event::PointerMoved(p)),
                (6, Some((_, dy))) => input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -dy),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: egui::Modifiers::NONE,
                }),
                _ => {}
            }
            // Keys follow from frame 8, once a click-opened popover has
            // settled and handed focus to its field.
            match frame_idx
                .checked_sub(KEYS_START)
                .and_then(|i| scripted.keys.get(i))
            {
                Some(ScriptedKey::Press(key)) => input.events.push(egui::Event::Key {
                    key: *key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }),
                Some(ScriptedKey::Text(text)) => input.events.push(egui::Event::Text(text.clone())),
                None => {}
            }
            input
                .viewports
                .entry(ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(ppp);

            if scripted.page_scroll.is_some() && frame_idx == 3 {
                app.snapshot_scroll_y = None;
            }
            if let Some(cache) = &glyphon {
                cache.lock().unwrap().begin_frame();
            }
            let mut out = ctx.run_pass(input, |ctx| app.ui(ctx));
            if let Some(cache) = &glyphon {
                cache.lock().unwrap().end_frame();
            }

            frame_idx += 1;
            // An immediate repaint request means an animation is still in flight.
            let animating = out
                .viewport_output
                .get(&ViewportId::ROOT)
                .is_some_and(|v| v.repaint_delay.is_zero());
            let settled = frame_idx >= KEYS_START + scripted.keys.len() + 2
                && !animating
                && !workspace_rs::font::loader::busy();
            if settled || settle_start.elapsed() > Duration::from_secs(3) {
                break out;
            }
            for (id, deltas) in out.textures_delta.set.drain() {
                for delta in &deltas {
                    egui_renderer.update_texture(&device, &queue, id, delta);
                }
            }
            for id in out.textures_delta.free.drain() {
                egui_renderer.free_texture(&id);
            }
            thread::sleep(Duration::from_millis(12));
        };

        let size_px = [(points.x * ppp).round() as u32, (points.y * ppp).round() as u32];
        let cs = ColorSystem::derive(seed, mode);
        let clear = cs.neutral.app_bg().to_normalized_gamma_f32();
        let frame = OffscreenFrame {
            paint_jobs: ctx.tessellate(final_out.shapes, final_out.pixels_per_point),
            textures: final_out.textures_delta,
            size_in_pixels: size_px,
            pixels_per_point: final_out.pixels_per_point,
            clear: wgpu::Color {
                r: clear[0] as f64,
                g: clear[1] as f64,
                b: clear[2] as f64,
                a: 1.0,
            },
        };

        let mut pixels = render_offscreen(&device, &queue, &mut egui_renderer, frame, samples)
            .expect("offscreen render failed");
        for px in pixels.chunks_mut(4) {
            px[3] = 255;
        }
        let png = workspace_rs::preview::encode_png(pixels, size_px).expect("encode png");
        let path = out_dir.join(name);
        std::fs::write(&path, png).expect("write png");
        println!("wrote {}", path.display());
    }
}
