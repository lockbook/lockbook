//! Lockbook Component Library (`component-library`).
//!
//! Modes:
//! - Default: launches the native interactive winit + wgpu window.
//! - `--snapshot <dir>`: renders 2× Retina PNG snapshots headlessly.
//! - `--record <dir>`: renders a deterministic 60fps scripted sequence of PNG frames headlessly.
//! - `--graph-json`: emits the programmatic component dependency graph as JSON.

mod app;
mod dossier;
mod tech_tree;

use std::path::Path;

use egui::{pos2, vec2};
use workspace_rs::theme::palette_v2::Mode;

use lb_ui::core::FrameInput;
use lb_ui::host::headless::HeadlessHost;
use lb_ui::host::window::{self, WindowConfig};
use lb_ui::registry::{ComponentId, export_graph};
use lb_ui::tokens::Contrast;

use crate::app::ComponentLibraryApp;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--graph-json") {
        let json = serde_json::to_string_pretty(&export_graph()).expect("serialize graph");
        println!("{json}");
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--snapshot") {
        let dir = args
            .get(pos + 1)
            .map(String::as_str)
            .unwrap_or("component_library_shots");
        run_snapshots(Path::new(dir));
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--record") {
        let dir = args
            .get(pos + 1)
            .map(String::as_str)
            .unwrap_or("component_library_rec");
        run_recording(Path::new(dir));
        return;
    }

    window::run(
        ComponentLibraryApp::default(),
        WindowConfig { title: "Lockbook Component Library", width: 1380.0, height: 860.0 },
    );
}

type SnapshotSpec = (&'static str, Option<ComponentId>, Mode, Contrast, Option<ComponentId>);

fn run_snapshots(out_dir: &Path) {
    let mut host = HeadlessHost::new(4);
    let size = vec2(1380.0, 860.0);
    let ppp = 2.0;

    let shots: Vec<SnapshotSpec> = vec![
        ("01_map_full_dark.png", None, Mode::Dark, Contrast::Standard, None),
        ("02_map_full_light.png", None, Mode::Light, Contrast::Standard, None),
        ("03_split_button_dark.png", Some(ComponentId::Button), Mode::Dark, Contrast::Standard, None),
        ("04_split_button_light.png", Some(ComponentId::Button), Mode::Light, Contrast::Standard, None),
        ("05_split_button_hc_dark.png", Some(ComponentId::Button), Mode::Dark, Contrast::High, None),
        ("05b_split_status_dark.png", Some(ComponentId::Status), Mode::Dark, Contrast::Standard, None),
        ("05c_split_status_hc_dark.png", Some(ComponentId::Status), Mode::Dark, Contrast::High, None),
        ("05d_split_checkbox_dark.png", Some(ComponentId::Checkbox), Mode::Dark, Contrast::Standard, None),
        ("05e_split_checkbox_light.png", Some(ComponentId::Checkbox), Mode::Light, Contrast::Standard, None),
        ("05f_split_checkbox_hc_dark.png", Some(ComponentId::Checkbox), Mode::Dark, Contrast::High, None),
        ("05g_split_checkbox_hc_light.png", Some(ComponentId::Checkbox), Mode::Light, Contrast::High, None),
        ("06_split_typography_dark.png", Some(ComponentId::Typography), Mode::Dark, Contrast::Standard, None),
        ("07_split_typography_light.png", Some(ComponentId::Typography), Mode::Light, Contrast::Standard, None),
        ("08_split_color_dark.png", Some(ComponentId::Color), Mode::Dark, Contrast::Standard, None),
        ("09_split_color_light.png", Some(ComponentId::Color), Mode::Light, Contrast::Standard, None),
        ("10_split_motion_dark.png", Some(ComponentId::Motion), Mode::Dark, Contrast::Standard, None),
        ("11_split_icon_dark.png", Some(ComponentId::Icon), Mode::Dark, Contrast::Standard, None),
        ("12_split_icon_light.png", Some(ComponentId::Icon), Mode::Light, Contrast::Standard, None),
        ("13_split_surface_dark.png", Some(ComponentId::Surface), Mode::Dark, Contrast::Standard, None),
        ("14_split_surface_light.png", Some(ComponentId::Surface), Mode::Light, Contrast::Standard, None),
        ("15_split_surface_hc_dark.png", Some(ComponentId::Surface), Mode::Dark, Contrast::High, None),
        ("16_split_color_hc_dark.png", Some(ComponentId::Color), Mode::Dark, Contrast::High, None),
        ("17_split_focus_dark.png", Some(ComponentId::FocusActions), Mode::Dark, Contrast::Standard, None),
        ("18_split_focus_light.png", Some(ComponentId::FocusActions), Mode::Light, Contrast::Standard, None),
    ];

    for (name, selected, mode, contrast, hover_node) in shots {
        let mut app = ComponentLibraryApp::default();
        app.selected = selected;
        app.mode = mode;
        app.contrast = contrast;
        app.rebuild_colors();
        let mut last_layout: Option<app::Layout> = None;

        // Pass 1 initializes fit; pass 2 paints the fitted layout so rects exist.
        let _ = host.render_frame(&mut app, &mut last_layout, &FrameInput::idle(0.05, 0.016, size), size, ppp);
        let _ = host.render_frame(&mut app, &mut last_layout, &FrameInput::idle(0.10, 0.016, size), size, ppp);

        let mut input = FrameInput::idle(0.20, 0.016, size);
        if let (Some(target), Some(lay)) = (hover_node, last_layout.as_ref()) {
            if let Some(&r) = lay.map.node_rects.get(&target) {
                input = input.with_pointer(r.center());
            }
        }
        let frame = host.render_frame(&mut app, &mut last_layout, &input, size, ppp);
        let path = out_dir.join(name);
        frame.save_png(&path).expect("save snapshot png");
        println!(
            "wrote {} ({}x{}, in={}µs lay={}µs pnt={}µs)",
            path.display(),
            frame.size_px[0],
            frame.size_px[1],
            frame.telemetry.input_us,
            frame.telemetry.layout_us,
            frame.telemetry.paint_us
        );
    }
}

fn run_recording(out_dir: &Path) {
    let mut host = HeadlessHost::new(4);
    let size = vec2(1280.0, 800.0);
    let ppp = 1.0;
    let mut app = ComponentLibraryApp::default();
    app.selected = None;
    let mut last_layout: Option<app::Layout> = None;

    let _ = host.render_frame(&mut app, &mut last_layout, &FrameInput::idle(0.0, 1.0 / 60.0, size), size, ppp);
    let f0 = host.render_frame(&mut app, &mut last_layout, &FrameInput::idle(0.016, 1.0 / 60.0, size), size, ppp);
    f0.save_png(&out_dir.join("frame_0000.png")).expect("write frame 0");

    let target_pos = last_layout
        .as_ref()
        .and_then(|l| l.map.node_rects.get(&ComponentId::Button))
        .map_or(pos2(500.0, 400.0), |r| r.center());

    let dt = 1.0 / 60.0;
    let total_frames = 36usize;
    let started = std::time::Instant::now();
    for i in 1..total_frames {
        let t = (i + 1) as f64 * dt as f64;
        let input = if i < 12 {
            let mut inp = FrameInput::idle(t, dt, size).with_pointer(target_pos);
            inp.pointer.zoom_delta = 1.02;
            inp
        } else if i == 12 {
            FrameInput::idle(t, dt, size).with_primary_down(target_pos, true)
        } else if i == 13 {
            FrameInput::idle(t, dt, size).with_primary_release(target_pos)
        } else if i == 24 {
            FrameInput::idle(t, dt, size).with_key(egui::Key::X, egui::Modifiers::NONE)
        } else {
            FrameInput::idle(t, dt, size)
        };
        let frame = host.render_frame(&mut app, &mut last_layout, &input, size, ppp);
        frame
            .save_png(&out_dir.join(format!("frame_{i:04}.png")))
            .expect("write recording frame");
    }
    let elapsed = started.elapsed();
    println!(
        "recorded {} frames ({}x{}) in {:.2}s ({:.1} fps)",
        total_frames,
        (size.x * ppp) as u32,
        (size.y * ppp) as u32,
        elapsed.as_secs_f32(),
        total_frames as f32 / elapsed.as_secs_f32().max(0.001)
    );
}
