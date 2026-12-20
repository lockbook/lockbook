//! Document-space path buffers. Only CPU mesh references cross threads;
//! all wgpu objects live in the renderer's device-local callback resources.
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use egui::{Mesh, Rect, Shape};
use egui_wgpu_renderer::{egui_wgpu, wgpu};
use wgpu::util::DeviceExt as _;

use super::coordinates::CanvasCoordinates;

type Retired = Arc<Mutex<Vec<u64>>>;

/// The renderer owns one revision per element. Paint callbacks keep it alive
/// until they are consumed, including when a document closes mid-frame.
pub(super) struct Revision {
    mesh: Mesh,
    id: u64,
    retired: OnceLock<Retired>,
}

impl From<Mesh> for Revision {
    fn from(mesh: Mesh) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self { mesh, id: NEXT.fetch_add(1, Ordering::Relaxed), retired: OnceLock::new() }
    }
}

impl std::ops::Deref for Revision {
    type Target = Mesh;
    fn deref(&self) -> &Mesh {
        &self.mesh
    }
}

impl Drop for Revision {
    fn drop(&mut self) {
        if let Some(retired) = self.retired.get() {
            retired.lock().unwrap().push(self.id);
        }
    }
}

#[derive(Clone)]
struct Target {
    retired: Retired,
    format: wgpu::TextureFormat,
    samples: u32,
}

/// Opt in only on contexts backed by egui-wgpu. Print, CPU previews and
/// test contexts can still consume the original egui meshes.
pub fn configure_svg_renderer(ctx: &egui::Context, format: wgpu::TextureFormat, samples: u32) {
    let retired = Retired::default();
    let target = Target { format, samples, retired: retired.clone() };
    ctx.data_mut(|d| d.insert_temp(egui::Id::NULL, target));
    // Even when the last document closes there may be GPU pages to free.
    // Drain in prepare, so a discarded egui pass never loses the notifications.
    ctx.on_end_pass(
        "SVG mesh retirement",
        Arc::new(move |ui| {
            if !retired.lock().unwrap().is_empty() {
                ui.painter().add(egui_wgpu::Callback::new_paint_callback(
                    ui.clip_rect(),
                    Collect(retired.clone()),
                ));
            }
        }),
    );
}

pub(super) struct Canvas {
    view: Arc<View>,
    meshes: Vec<Arc<Revision>>,
}

struct View {
    target: Target,
    clip: Rect,
    coordinates: CanvasCoordinates,
    slot: AtomicUsize,
}

impl Canvas {
    pub fn new(painter: &egui::Painter, coordinates: CanvasCoordinates) -> Option<Self> {
        let ctx = painter.ctx();
        let target = ctx.data(|d| d.get_temp::<Target>(egui::Id::NULL))?;
        if painter.opacity() != 1.0
            || crate::printing(ctx)
            || ctx.layer_transform_to_global(painter.layer_id()).is_some()
        {
            return None;
        }
        let view =
            View { target, clip: painter.clip_rect(), coordinates, slot: AtomicUsize::new(0) };
        Some(Self { view: Arc::new(view), meshes: Vec::new() })
    }

    pub fn push(&mut self, mesh: &Arc<Revision>) {
        self.meshes.push(mesh.clone());
    }

    pub fn flush(&mut self, shapes: &mut Vec<Shape>) {
        if self.meshes.is_empty() {
            return;
        }
        let run = Run { view: self.view.clone(), meshes: std::mem::take(&mut self.meshes) };
        shapes.push(egui_wgpu::Callback::new_paint_callback(self.view.clip, run).into());
    }
}

struct Run {
    view: Arc<View>,
    meshes: Vec<Arc<Revision>>,
}

struct Uniform {
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
}

struct Page {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
}

struct Slot {
    page: Arc<Page>,
    indices: Range<u32>,
}

struct Cache {
    pipeline: wgpu::RenderPipeline,
    slots: HashMap<u64, Slot>,
    uniforms: Vec<Uniform>,
    views: Vec<Weak<View>>,
    #[cfg(test)]
    uploaded: u64,
    #[cfg(test)]
    draws: AtomicUsize,
}

#[cfg(test)]
#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Stats {
    pub uploaded: u64,
    pub draws: usize,
    pub allocated: u64,
}

#[cfg(test)]
pub(super) fn stats(renderer: &egui_wgpu::Renderer) -> Stats {
    let Some(cache) = renderer.callback_resources.get::<Cache>() else { return Stats::default() };
    let mut pages = std::collections::HashSet::new();
    let allocated = cache
        .slots
        .values()
        .filter(|s| pages.insert(Arc::as_ptr(&s.page)))
        .map(|s| s.page.vertices.size() + s.page.indices.size())
        .sum::<u64>()
        + cache.uniforms.len() as u64 * 32;
    Stats { allocated, uploaded: cache.uploaded, draws: cache.draws.load(Ordering::Relaxed) }
}

fn pipeline(device: &wgpu::Device, target: &Target) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("SVG paths"),
        source: wgpu::ShaderSource::Wgsl(include_str!("paths.wgsl").into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("SVG opaque paths"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("project"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 12,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Unorm8x4],
            })],
            compilation_options: Default::default(),
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState { count: target.samples.max(1), ..Default::default() },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(if target.format.is_srgb() { "linear" } else { "gamma" }),
            targets: &[Some(target.format.into())],
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Cache {
    fn prepare_view(
        &mut self, device: &wgpu::Device, queue: &wgpu::Queue,
        screen: &egui_wgpu::ScreenDescriptor, view: &Arc<View>,
    ) {
        // Runs separated by egui elements share one transform. Independent
        // canvases (including the minimap) must never overwrite one another.
        let key = Arc::downgrade(view);
        if self.views.iter().any(|v| v.ptr_eq(&key)) {
            return;
        }
        let slot = self.views.len();
        self.views.push(key);
        view.slot.store(slot, Ordering::Relaxed);
        if slot == self.uniforms.len() {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("SVG viewport"),
                size: 32,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("SVG viewport"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            self.uniforms.push(Uniform { buffer, group });
        }
        let t = view.coordinates.to_screen();
        let [x, y] = screen
            .size_in_pixels
            .map(|n| 2.0 * screen.pixels_per_point / n.max(1) as f32);
        let rows = [t.sx, t.kx, t.tx, x, t.ky, t.sy, t.ty, y];
        queue.write_buffer(&self.uniforms[slot].buffer, 0, bytemuck::cast_slice(&rows));
        #[cfg(test)]
        {
            self.uploaded += 32;
        }
    }

    // Pack only missing revisions, never their unchanged neighbours. Bound
    // page size so one surviving element can't pin a whole document.
    fn upload(&mut self, device: &wgpu::Device, meshes: &[Arc<Revision>], retired: &Retired) {
        let mut vertices = Vec::<[u32; 3]>::new();
        let mut indices = Vec::new();
        let mut ranges = Vec::new();
        let mut pending = meshes
            .iter()
            .enumerate()
            .filter(|(_, mesh)| !self.slots.contains_key(&mesh.id))
            .collect::<Vec<_>>()
            .into_iter()
            .peekable();
        while pending.peek().is_some() {
            // Keep large contiguous spans together. Crossing a gap binds
            // unrelated regions to the same allocation until both retire.
            let mut next = 0;
            while let Some(&(index, mesh)) = pending.peek() {
                let bytes = (vertices.len() + mesh.vertices.len()) * 12
                    + (indices.len() + mesh.indices.len()) * 4;
                if (!ranges.is_empty() && bytes > 512 * 1024)
                    || ranges.len() >= 128
                    || (ranges.len() >= 16 && index != next)
                {
                    break;
                }
                let base = vertices.len() as u32;
                let start = indices.len() as u32;
                vertices.extend(mesh.vertices.iter().map(|v| {
                    [v.pos.x.to_bits(), v.pos.y.to_bits(), u32::from_ne_bytes(v.color.to_array())]
                }));
                indices.extend(mesh.indices.iter().map(|i| base + i));
                ranges.push((mesh, start..indices.len() as u32));
                next = index + 1;
                pending.next();
            }
            let buffer = |contents: &[u8], usage| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("SVG path page"),
                    contents,
                    usage,
                })
            };
            let page = Arc::new(Page {
                vertices: buffer(bytemuck::cast_slice(&vertices), wgpu::BufferUsages::VERTEX),
                indices: buffer(bytemuck::cast_slice(&indices), wgpu::BufferUsages::INDEX),
            });
            #[cfg(test)]
            {
                self.uploaded += page.vertices.size() + page.indices.size();
            }
            for (mesh, indices) in ranges.drain(..) {
                mesh.retired.get_or_init(|| retired.clone());
                self.slots
                    .insert(mesh.id, Slot { page: page.clone(), indices });
            }
            vertices.clear();
            indices.clear();
        }
    }
}

struct Collect(Retired);

impl egui_wgpu::CallbackTrait for Collect {
    fn prepare(
        &self, _: &wgpu::Device, _: &wgpu::Queue, _: &egui_wgpu::ScreenDescriptor,
        _: &mut wgpu::CommandEncoder, resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut retired = self.0.lock().unwrap();
        if let Some(cache) = resources.get_mut::<Cache>() {
            for id in retired.drain(..) {
                cache.slots.remove(&id);
            }
        } else {
            retired.clear();
        }
        vec![]
    }

    fn paint(
        &self, _: egui::PaintCallbackInfo, _: &mut wgpu::RenderPass<'static>,
        _: &egui_wgpu::CallbackResources,
    ) {
    }
}

impl egui_wgpu::CallbackTrait for Run {
    fn prepare(
        &self, device: &wgpu::Device, queue: &wgpu::Queue, screen: &egui_wgpu::ScreenDescriptor,
        _: &mut wgpu::CommandEncoder, resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if !resources.contains::<Cache>() {
            resources.insert(Cache {
                pipeline: pipeline(device, &self.view.target),
                slots: HashMap::new(),
                uniforms: vec![],
                views: vec![],
                #[cfg(test)]
                uploaded: 0,
                #[cfg(test)]
                draws: AtomicUsize::new(0),
            });
        }
        let cache = resources.get_mut::<Cache>().unwrap();
        #[cfg(test)]
        if cache.views.is_empty() {
            cache.uploaded = 0;
            cache.draws.store(0, Ordering::Relaxed);
        }
        cache.prepare_view(device, queue, screen, &self.view);
        cache.upload(device, &self.meshes, &self.view.target.retired);
        vec![]
    }

    fn finish_prepare(
        &self, _: &wgpu::Device, _: &wgpu::Queue, _: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        resources.get_mut::<Cache>().unwrap().views.clear();
        vec![]
    }

    fn paint(
        &self, info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let cache = resources.get::<Cache>().unwrap();
        // egui's scissor remains in force. Uniforms are in whole-screen points.
        let [w, h] = info.screen_size_px;
        pass.set_viewport(0., 0., w as f32, h as f32, 0., 1.);
        pass.set_pipeline(&cache.pipeline);
        pass.set_bind_group(0, &cache.uniforms[self.view.slot.load(Ordering::Relaxed)].group, &[]);
        for (page, range) in self.draws(cache) {
            pass.set_vertex_buffer(0, page.vertices.slice(..));
            pass.set_index_buffer(page.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(range, 0, 0..1);
            #[cfg(test)]
            cache.draws.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Run {
    // Preserve SVG order, merging only consecutive index spans. Culling,
    // reordering or a temporary opacity change can split a page into runs.
    fn draws<'a>(&'a self, cache: &'a Cache) -> impl Iterator<Item = (&'a Page, Range<u32>)> + 'a {
        let mut slots = self.meshes.iter().map(|m| &cache.slots[&m.id]).peekable();
        std::iter::from_fn(move || {
            let first = slots.next()?;
            let mut range = first.indices.clone();
            while let Some(next) =
                slots.next_if(|s| Arc::ptr_eq(&s.page, &first.page) && s.indices.start == range.end)
            {
                range.end = next.indices.end;
            }
            Some((first.page.as_ref(), range))
        })
    }
}
