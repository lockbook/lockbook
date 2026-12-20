//! Offscreen comparison of CPU-projected and resident paths. Use WGPU_BACKEND
//! to select an installed backend. GPU timestamps cover the whole egui pass.
//! CPU timings end at submission, before the synchronous timestamp readback.
use super::super::super::gpu;
use super::*;
use egui_wgpu_renderer::{OFFSCREEN_FORMAT, egui_wgpu, render_offscreen, wgpu};
use futures::executor::block_on;

fn device() -> (wgpu::Device, wgpu::Queue) {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        block_on(wgpu::util::initialize_adapter_from_env_or_default(&instance, None)).unwrap();
    let info = adapter.get_info();
    println!("GPU {:?} {}", info.backend, info.name);
    block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
        ..Default::default()
    }))
    .unwrap()
}

fn renderer(
    device: &wgpu::Device, queue: &wgpu::Queue, canvas: &TestCanvas, samples: u32, resident: bool,
) -> egui_wgpu::Renderer {
    let mut renderer = egui_wgpu::Renderer::new(
        device,
        OFFSCREEN_FORMAT,
        egui_wgpu::RendererOptions {
            msaa_samples: samples,
            dithering: false,
            ..Default::default()
        },
    );
    crate::register_render_callback_resources(
        device,
        queue,
        OFFSCREEN_FORMAT,
        &mut renderer,
        crate::register_font_system(&canvas.ctx),
        samples,
    );
    // TestCanvas consumes the first texture delta during layout.
    let image = canvas.ctx.fonts(|fonts| fonts.image());
    renderer.update_texture(
        device,
        queue,
        egui::TextureId::default(),
        &egui::epaint::ImageDelta::full(image, Default::default()),
    );
    if resident {
        crate::configure_svg_renderer(&canvas.ctx, OFFSCREEN_FORMAT, samples);
    }
    renderer
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn svg_gpu_parity() {
    let (device, queue) = device();
    // A translucent path between two opaque runs, crossing the clip edge.
    let svg = r#"<svg xmlns='http://www.w3.org/2000/svg'>
        <path stroke='red' stroke-width='18' fill='none' d='M-50 220 L850 220'/>
        <path stroke='blue' stroke-opacity='0.5' stroke-width='24' fill='none' d='M240 150 L240 300'/>
        <path stroke='green' stroke-width='7' fill='none' d='M120 196 L480 265'/>
        </svg>"#;
    for samples in [1, 4] {
        let mut canvas = warm_canvas(svg, 3);
        canvas.set_viewport(Transform::from_scale(1.2, 1.2).post_translate(13., -16.));
        let mut renderer = renderer(&device, &queue, &canvas, samples, false);
        let mut paint = |canvas: &mut TestCanvas| {
            let frame = canvas.render_frame([]);
            let pixels = render_offscreen(&device, &queue, &mut renderer, frame, samples).unwrap();
            (pixels, gpu::stats(&renderer))
        };
        let (cpu, _) = paint(&mut canvas);
        crate::configure_svg_renderer(&canvas.ctx, OFFSCREEN_FORMAT, samples);
        let (gpu, first) = paint(&mut canvas);
        assert!(first.uploaded > 32);
        assert_eq!(first.draws, 2);
        let differences = cpu
            .chunks_exact(4)
            .zip(gpu.chunks_exact(4))
            .filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 2))
            .count();
        println!("{samples}x MSAA: {differences} differing pixels");
        assert!(differences < 100);
        canvas.set_viewport(Transform::from_translate(10., 10.));
        let (_, pan) = paint(&mut canvas);
        assert_eq!(pan.uploaded, 32);
        assert_eq!(pan.allocated, first.allocated);
        canvas.svg().buffer.elements.clear();
        canvas.frame(vec![]);
        let _ = paint(&mut canvas);
        assert_eq!(gpu::stats(&renderer).allocated, 32);
    }
}

struct Timestamps {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
}

impl Timestamps {
    fn new(device: &wgpu::Device) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Timestamp,
            count: 2,
        });
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        Some(Self {
            queries,
            resolve: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            readback: buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
        })
    }

    fn read(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> f64 {
        // On Apple tile GPUs a resolve in the same submission can read
        // the preceding frame's fragment timestamp. Wait for the pass first.
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.resolve_query_set(&self.queries, 0..2, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.readback, 0, 16);
        queue.submit([encoder.finish()]);
        let slice = self.readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let mapped = slice.get_mapped_range().unwrap();
        let stamps: &[u64] = bytemuck::cast_slice(&mapped);
        assert!(stamps[0] > 0 && stamps[1] >= stamps[0], "invalid GPU timestamps {stamps:?}");
        let ns = (stamps[1] - stamps[0]) as f64 * f64::from(queue.get_timestamp_period());
        drop(mapped);
        self.readback.unmap();
        ns / 1e6
    }
}

#[derive(Serialize)]
struct Frame {
    cpu_ms: f64,
    gpu_ms: Option<f64>,
    mesh_upload_bytes: u64,
    mesh_draws: usize,
    resident_bytes: u64,
}

struct Bench<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    target: wgpu::TextureView,
    timestamps: Option<Timestamps>,
}

impl Bench<'_> {
    fn frame(
        &self, canvas: &mut TestCanvas, renderer: &mut egui_wgpu::Renderer,
        action: Option<CanvasAction>,
    ) -> Frame {
        let start = Instant::now();
        let mut frame = canvas.render_frame(action);
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: frame.size_in_pixels,
            pixels_per_point: frame.pixels_per_point,
        };
        for (id, deltas) in frame.textures.set.drain() {
            for delta in &deltas {
                renderer.update_texture(self.device, self.queue, id, delta);
            }
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let prepared = renderer.update_buffers(
            self.device,
            self.queue,
            &mut encoder,
            &frame.paint_jobs,
            &screen,
        );
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("SVG benchmark"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(frame.clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            timestamp_writes: self
                .timestamps
                .as_ref()
                .map(|t| wgpu::RenderPassTimestampWrites {
                    query_set: &t.queries,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: Some(1),
                }),
            ..Default::default()
        });
        renderer.render(&mut pass.forget_lifetime(), &frame.paint_jobs, &screen);
        self.queue
            .submit(prepared.into_iter().chain([encoder.finish()]));
        let cpu_ms = start.elapsed().as_secs_f64() * 1000.;
        let gpu_ms = self
            .timestamps
            .as_ref()
            .map(|t| t.read(self.device, self.queue));
        for id in frame.textures.free.drain() {
            renderer.free_texture(&id);
        }
        // Include egui mesh payloads in both modes. Exclude text atlas and
        // driver allocations; resident_bytes counts SVG buffers exclusively.
        let stats = gpu::stats(renderer);
        let mut mesh_upload_bytes = stats.uploaded;
        let mut mesh_draws = stats.draws;
        for job in frame.paint_jobs {
            if let egui::epaint::Primitive::Mesh(m) = job.primitive {
                mesh_upload_bytes +=
                    (std::mem::size_of_val(m.vertices.as_slice()) + 4 * m.indices.len()) as u64;
                mesh_draws += 1;
            }
        }
        Frame { cpu_ms, gpu_ms, mesh_upload_bytes, mesh_draws, resident_bytes: stats.allocated }
    }
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn svg_gpu_perf() {
    let (device, queue) = device();
    let target = device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: 800, height: 600, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: OFFSCREEN_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let bench =
        Bench { device: &device, queue: &queue, target, timestamps: Timestamps::new(&device) };
    let frames = env_count("SVG_BENCH_FRAMES", 60);
    let filter = std::env::var("SVG_BENCH_FILTER").unwrap_or_default();
    let paths = std::env::var("SVG_BENCH_PATHS").unwrap_or_else(|_| "1000".into());
    let mut results = std::collections::BTreeMap::new();
    for count in paths.split(',').map(positive) {
        for scene in [Scene::Sparse, Scene::Dense] {
            let svg = scene.document(count);
            for movement in
                [Movement::Idle, Movement::Pan, Movement::Zoom, Movement::ZoomOscillation]
            {
                for mode in ["projected", "resident"] {
                    let name = format!("{}/{}/{count}/{mode}", scene.name(), movement.name());
                    if !name.contains(&filter) {
                        continue;
                    }
                    let mut canvas = warm_canvas(&svg, count);
                    let mut renderer = renderer(&device, &queue, &canvas, 1, mode == "resident");
                    for _ in 0..5 {
                        bench.frame(&mut canvas, &mut renderer, None);
                    }
                    let samples: Vec<_> = (0..frames)
                        .map(|i| bench.frame(&mut canvas, &mut renderer, movement.action(i)))
                        .collect();
                    let cpu = Report::new(name.clone(), samples.iter().map(|s| s.cpu_ms).collect());
                    let gpu = if bench.timestamps.is_some() {
                        let report = Report::new(
                            name.clone(),
                            samples.iter().map(|s| s.gpu_ms.unwrap()).collect(),
                        );
                        format!("{:.3}/{:.3} ms", report.p50_ms, report.p95_ms)
                    } else {
                        "unavailable".to_owned()
                    };
                    let bytes =
                        samples.iter().map(|s| s.mesh_upload_bytes).sum::<u64>() / frames as u64;
                    let draws =
                        samples.iter().map(|s| s.mesh_draws).sum::<usize>() as f64 / frames as f64;
                    let peak = samples.iter().map(|s| s.resident_bytes).max().unwrap();
                    if mode == "resident" {
                        assert!(peak > 32);
                    }
                    println!(
                        "{name} cpu p50/p95 {:.3}/{:.3} ms, gpu p50/p95 {gpu}, mean upload {bytes} B, draws {draws:.1}, peak SVG buffers {peak} B",
                        cpu.p50_ms, cpu.p95_ms
                    );
                    results.insert(name, samples);
                }
            }
        }
    }
    assert!(!results.is_empty());
    if let Ok(path) = std::env::var("SVG_BENCH_JSON") {
        serde_json::to_writer_pretty(std::fs::File::create(path).unwrap(), &results).unwrap();
    }
}
