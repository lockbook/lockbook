//! Fast, zero-layout-shift grayscale emoji rendering for resting inactive tabs.
//!
//! Non-emoji titles short-circuit immediately on `str::is_ascii()` (~0 ns) and
//! use the standard `paint_file_name` / `GlyphonLabel` pipeline untouched.
//!
//! Resting inactive tabs that contain emoji shape once through the existing
//! `GlyphonCache`-backed `GlyphonLabel` (preserving exact `EndEllipsis`
//! truncation and glyph coordinates), rasterize each unseen color emoji glyph
//! once via the shared `SwashCache` in `GlyphonRenderCallbackResources`,
//! desaturate and harmonize it with inactive tab ink, and cache the resulting
//! `egui::TextureHandle` in a bounded per-context cache (max 128 entries).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use egui::{Color32, ColorImage, Context, Id, Rect, TextureHandle, TextureOptions, Ui, pos2, vec2};
use egui_wgpu_renderer::egui_wgpu::{self, ScreenDescriptor};
use workspace_rs::TextBufferArea;
use workspace_rs::style::file_name::{body_font_size, body_line_height, paint_body};
use workspace_rs::widgets::{GlyphonLabel, TextOverflow};

/// Maximum number of cached grayscale emoji textures kept in `ctx.data`.
pub const MAX_GRAY_EMOJI_CACHE_ENTRIES: usize = 128;

/// Cache key for a rasterized grayscale emoji glyph.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GrayEmojiKey {
    pub grapheme: String,
    pub px_size: u32,
    pub is_dark: bool,
}

/// Bounded FIFO/LRU cache capping GPU texture memory for grayscale tab emojis.
pub struct BoundedEmojiCache<V> {
    entries: HashMap<GrayEmojiKey, V>,
    order: VecDeque<GrayEmojiKey>,
    max_entries: usize,
}

impl<V> BoundedEmojiCache<V> {
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            max_entries: max_entries.max(1),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: &GrayEmojiKey) -> Option<&V> {
        self.entries.get(key)
    }

    pub fn insert(&mut self, key: GrayEmojiKey, value: V) {
        if let Some(existing) = self.entries.get_mut(&key) {
            *existing = value;
            return;
        }
        while self.entries.len() >= self.max_entries {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }
}

impl<V> Default for BoundedEmojiCache<V> {
    fn default() -> Self {
        Self::new(MAX_GRAY_EMOJI_CACHE_ENTRIES)
    }
}

/// Fast-path check: returns `false` immediately for all ASCII strings (~0 ns)
/// and scans only non-ASCII codepoints for emoji presentation / SMP emoji blocks.
#[inline]
pub fn contains_emoji(text: &str) -> bool {
    if text.is_ascii() {
        return false;
    }
    text.chars().any(is_emoji_codepoint)
}

/// Matches `workspace_rs::widgets::glyphon_label::is_emoji_grapheme` (`0xFE0F`
/// VS-16 and `0x1F000..` SMP emoji blocks) plus BMP `Emoji_Presentation=Yes`
/// codepoints that `Twemoji Mozilla` may render in color.
#[inline]
pub fn is_emoji_codepoint(c: char) -> bool {
    matches!(
        c as u32,
        0xFE0F          // variation selector-16: emoji presentation
        | 0x1F000..     // supplementary multilingual plane: core emoji blocks
        | 0x231A..=0x231B
        | 0x23E9..=0x23EC
        | 0x23F0
        | 0x23F3
        | 0x25FD..=0x25FE
        | 0x2614..=0x2615
        | 0x2648..=0x2653
        | 0x267F
        | 0x2693
        | 0x26A1
        | 0x26AA..=0x26AB
        | 0x26BD..=0x26BE
        | 0x26C4..=0x26C5
        | 0x26CE
        | 0x26D4
        | 0x26EA
        | 0x26F2..=0x26F3
        | 0x26F5
        | 0x26FA
        | 0x26FD
        | 0x2705
        | 0x270A..=0x270B
        | 0x2728
        | 0x274C
        | 0x274E
        | 0x2753..=0x2755
        | 0x2757
        | 0x2795..=0x2797
        | 0x27B0
        | 0x27BF
        | 0x2B1B..=0x2B1C
        | 0x2B50
        | 0x2B55
    )
}

/// Convert RGBA bytes to perceptual Rec. 709 luminance grayscale, producing
/// neutral `R == G == B` pixels while preserving the exact alpha channel.
pub fn rgba_to_grayscale(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        let a = px[3];
        let y = if a == 0 {
            0
        } else {
            (0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        out.extend_from_slice(&[y, y, y, a]);
    }
    out
}

/// Convert `swash` premultiplied RGBA color-glyph bytes into a harmonized,
/// calm grayscale `ColorImage` suited for resting inactive tabs.
fn swash_rgba_to_inactive_image(
    rgba: &[u8], width: usize, height: usize, is_dark: bool, muted_ink: Color32,
) -> ColorImage {
    let [mr, mg, mb, _] = muted_ink.to_srgba_unmultiplied();
    let muted_luma = 0.2126 * mr as f32 + 0.7152 * mg as f32 + 0.0722 * mb as f32;
    let inactive_alpha_scale = 0.78_f32;

    let mut pixels = Vec::with_capacity(width * height);
    for px in rgba.as_chunks::<4>().0 {
        let a = px[3];
        if a == 0 {
            pixels.push(Color32::TRANSPARENT);
            continue;
        }
        // `swash` color outlines (`bitmap::blit`) output premultiplied RGBA.
        // Unpremultiply before luminance compression so anti-aliased edges stay crisp.
        let inv_a = 255.0 / a as f32;
        let r = (px[0] as f32 * inv_a).min(255.0);
        let g = (px[1] as f32 * inv_a).min(255.0);
        let b = (px[2] as f32 * inv_a).min(255.0);
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;

        let harmonized = if is_dark {
            // Pull luminance gently toward inactive tab ink and cap peak highlights
            // so white/yellow emojis never glow louder than inactive tab text.
            (y * 0.72 + muted_luma * 0.28).min(muted_luma * 1.18 + 38.0)
        } else {
            y * 0.78 + muted_luma * 0.22
        };
        let y_u8 = harmonized.round().clamp(0.0, 255.0) as u8;
        let a_u8 = (a as f32 * inactive_alpha_scale).round().clamp(0.0, 255.0) as u8;
        pixels.push(Color32::from_rgba_unmultiplied(y_u8, y_u8, y_u8, a_u8));
    }
    ColorImage::new([width, height], pixels)
}

#[derive(Clone)]
struct CachedEmojiTexture {
    handle: TextureHandle,
    left: i32,
    top: i32,
    width: u32,
    height: u32,
}

#[derive(Clone)]
enum CachedEmoji {
    Color(CachedEmojiTexture),
    /// Glyph rasterized as monochrome mask or empty (let `GlyphonLabel` paint it in `ink`).
    NotColor,
}

enum RasterizedEmoji {
    Color {
        image: ColorImage,
        left: i32,
        top: i32,
        width: u32,
        height: u32,
    },
    NotColor,
}

type TextureCacheHandle = Arc<Mutex<BoundedEmojiCache<CachedEmoji>>>;
type PendingRasterHandle = Arc<Mutex<HashMap<GrayEmojiKey, RasterizedEmoji>>>;

fn cache_id() -> Id {
    Id::unique("design_lab_gray_emoji_texture_cache")
}

fn pending_id() -> Id {
    Id::unique("design_lab_gray_emoji_pending_rasters")
}

fn get_handles(ctx: &Context) -> (TextureCacheHandle, PendingRasterHandle) {
    ctx.data_mut(|d| {
        let cache = d
            .get_temp::<TextureCacheHandle>(cache_id())
            .unwrap_or_else(|| {
                let h: TextureCacheHandle = Arc::new(Mutex::new(BoundedEmojiCache::default()));
                d.insert_temp(cache_id(), Arc::clone(&h));
                h
            });
        let pending = d
            .get_temp::<PendingRasterHandle>(pending_id())
            .unwrap_or_else(|| {
                let h: PendingRasterHandle = Arc::new(Mutex::new(HashMap::new()));
                d.insert_temp(pending_id(), Arc::clone(&h));
                h
            });
        (cache, pending)
    })
}

fn drain_pending_into_cache(
    ctx: &Context, cache: &TextureCacheHandle, pending: &PendingRasterHandle,
) {
    let drained: Vec<(GrayEmojiKey, RasterizedEmoji)> = {
        let mut p = pending.lock().unwrap_or_else(|e| e.into_inner());
        if p.is_empty() {
            return;
        }
        p.drain().collect()
    };
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    for (key, item) in drained {
        let entry = match item {
            RasterizedEmoji::Color { image, left, top, width, height } => {
                let name = format!(
                    "gray_emoji_{}_{}_{}",
                    key.grapheme,
                    key.px_size,
                    if key.is_dark { "d" } else { "l" }
                );
                let handle = ctx.load_texture(name, image, TextureOptions::LINEAR);
                CachedEmoji::Color(CachedEmojiTexture { handle, left, top, width, height })
            }
            RasterizedEmoji::NotColor => CachedEmoji::NotColor,
        };
        c.insert(key, entry);
    }
}

struct RasterRequest {
    key: GrayEmojiKey,
    glyph_index: usize,
    is_dark: bool,
    muted_ink: Color32,
}

/// One-shot `egui_wgpu` prepare callback that rasterizes unseen emoji glyphs
/// through the shared `SwashCache` in `GlyphonRenderCallbackResources`,
/// converts them to harmonized grayscale, and wakes egui to upload the cached
/// `TextureHandle` on the next pass.
struct GrayEmojiRasterCallback {
    area: TextBufferArea,
    requests: Vec<RasterRequest>,
    pending: PendingRasterHandle,
    ctx: Context,
}

impl egui_wgpu::CallbackTrait for GrayEmojiRasterCallback {
    fn prepare(
        &self, _device: &wgpu::Device, _queue: &wgpu::Queue, _screen_descriptor: &ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder, resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(r) = resources.get_mut::<workspace_rs::GlyphonRenderCallbackResources>() else {
            return Vec::new();
        };
        let buf = self.area.buffer.read().unwrap();
        let Some(run) = buf.layout_runs().next() else {
            return Vec::new();
        };
        let mut fs = r.font_system.lock().unwrap();
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let mut produced = false;

        for req in &self.requests {
            if pending.contains_key(&req.key) {
                continue;
            }
            let Some(glyph) = run.glyphs.get(req.glyph_index) else {
                continue;
            };
            // Rasterize at exact integer origin `(0, 0)` so the cached bitmap is
            // subpixel-independent and reusable at any tab x-offset or scroll position.
            let x_off = glyph.font_size * glyph.x_offset;
            let y_off = glyph.font_size * glyph.y_offset;
            let phys = glyph.physical((-(glyph.x + x_off), -(glyph.y - y_off)), 1.0);
            if let Some(img) = r.swash_cache.get_image(&mut fs, phys.cache_key) {
                let w = img.placement.width as usize;
                let h = img.placement.height as usize;
                if w > 0 && h > 0 && img.data.len() == w * h * 4 {
                    let image = swash_rgba_to_inactive_image(
                        &img.data,
                        w,
                        h,
                        req.is_dark,
                        req.muted_ink,
                    );
                    pending.insert(
                        req.key.clone(),
                        RasterizedEmoji::Color {
                            image,
                            left: img.placement.left,
                            top: img.placement.top,
                            width: img.placement.width,
                            height: img.placement.height,
                        },
                    );
                } else {
                    pending.insert(req.key.clone(), RasterizedEmoji::NotColor);
                }
                produced = true;
            }
        }
        drop(pending);
        if produced {
            self.ctx.request_repaint();
        }
        Vec::new()
    }

    fn paint(
        &self, _info: egui::PaintCallbackInfo, _render_pass: &mut wgpu::RenderPass<'static>,
        _resources: &egui_wgpu::CallbackResources,
    ) {
        // Rasterization happens strictly once in `prepare`; drawing uses cached
        // `egui::TextureHandle` quads directly in egui's regular texture pass.
    }
}

struct PlacedEmoji {
    rect: Rect,
    handle: TextureHandle,
}

struct TextRunSpan {
    slice: String,
    start_x_px: f32,
}

/// Paint a resting inactive tab file name with grayscale emoji and zero
/// horizontal or vertical layout shift relative to [`paint_body`].
///
/// Non-emoji names short-circuit immediately on `contains_emoji` and take the
/// exact unmodified `paint_body` path.
pub fn paint_inactive_file_name(
    ui: &mut Ui, name: &str, ink: Color32, muted_ink: Color32, is_dark: bool, slot: Rect,
) -> f32 {
    if name.is_empty() {
        return 0.0;
    }
    if !contains_emoji(name) {
        return paint_body(ui, name, ink, slot);
    }

    let font_size = body_font_size();
    let line_height = body_line_height();
    let max_w = slot.width().max(0.0);
    if max_w < 0.5 {
        return 0.0;
    }

    let ctx = ui.ctx().clone();
    let shaped = GlyphonLabel::new(name, ink)
        .font_size(font_size)
        .line_height(line_height)
        .max_width(max_w)
        .text_overflow(TextOverflow::EndEllipsis)
        .build(&ctx);
    let drawn_w = shaped.size.x.min(max_w);
    let y = slot.center().y - line_height / 2.0;
    let text_rect = Rect::from_min_size(pos2(slot.left(), y), vec2(drawn_w, line_height));
    let clip = text_rect.intersect(ui.clip_rect()).intersect(slot);
    if clip.width() <= 0.5 || clip.height() <= 0.5 || !ui.is_rect_visible(clip) {
        return drawn_w;
    }

    let area = shaped.text_area(text_rect, &ctx, clip);
    let ppi = ctx.pixels_per_point();
    let px_size = (font_size * ppi).round().max(1.0) as u32;

    let (cache_handle, pending_handle) = get_handles(&ctx);
    drain_pending_into_cache(&ctx, &cache_handle, &pending_handle);

    let mut placed_emojis: Vec<PlacedEmoji> = Vec::new();
    let mut text_runs: Vec<TextRunSpan> = Vec::new();
    let mut missing: Vec<RasterRequest> = Vec::new();
    let mut has_any_emoji_glyph = false;
    let mut non_monotonic = false;

    {
        let buf = area.buffer.read().unwrap();
        let Some(run) = buf.layout_runs().next() else {
            drop(buf);
            workspace_rs::paint_text(ui.painter(), clip, vec![area]);
            return drawn_w;
        };

        let cache = cache_handle.lock().unwrap_or_else(|e| e.into_inner());
        let mut last_start = 0usize;
        let mut cur_text_span: Option<(usize, usize, f32)> = None;
        let mut seen_cluster_count: HashMap<(usize, usize), usize> = HashMap::new();

        for (glyph_index, glyph) in run.glyphs.iter().enumerate() {
            if glyph.start < last_start || glyph.end > run.text.len() || glyph.start > glyph.end {
                non_monotonic = true;
                break;
            }
            last_start = glyph.start;

            let cluster = &run.text[glyph.start..glyph.end];
            let is_emoji = contains_emoji(cluster);

            let mut treat_as_text = !is_emoji;
            if is_emoji {
                has_any_emoji_glyph = true;
                let occ = seen_cluster_count.entry((glyph.start, glyph.end)).or_insert(0);
                let grapheme = if *occ == 0 {
                    cluster.to_owned()
                } else {
                    format!("{cluster}#{}", glyph.glyph_id)
                };
                *occ += 1;

                let key = GrayEmojiKey { grapheme, px_size, is_dark };
                match cache.get(&key) {
                    Some(CachedEmoji::Color(tex)) => {
                        if let Some((s, e, sx)) = cur_text_span.take() {
                            if e > s {
                                text_runs.push(TextRunSpan {
                                    slice: run.text[s..e].to_owned(),
                                    start_x_px: sx,
                                });
                            }
                        }
                        let phys =
                            glyph.physical((text_rect.left() * ppi, text_rect.top() * ppi), 1.0);
                        let gx = (phys.x + tex.left) as f32 / ppi;
                        let gy = (run.line_y.round() as i32 + phys.y - tex.top) as f32 / ppi;
                        let emoji_rect = Rect::from_min_size(
                            pos2(gx, gy),
                            vec2(tex.width as f32 / ppi, tex.height as f32 / ppi),
                        );
                        placed_emojis
                            .push(PlacedEmoji { rect: emoji_rect, handle: tex.handle.clone() });
                    }
                    Some(CachedEmoji::NotColor) => {
                        treat_as_text = true;
                    }
                    None => {
                        if let Some((s, e, sx)) = cur_text_span.take() {
                            if e > s {
                                text_runs.push(TextRunSpan {
                                    slice: run.text[s..e].to_owned(),
                                    start_x_px: sx,
                                });
                            }
                        }
                        missing.push(RasterRequest { key, glyph_index, is_dark, muted_ink });
                    }
                }
            }

            if treat_as_text {
                match &mut cur_text_span {
                    Some((_, end, _)) if glyph.start <= *end => {
                        *end = (*end).max(glyph.end);
                    }
                    Some((s, e, sx)) => {
                        if *e > *s {
                            text_runs.push(TextRunSpan {
                                slice: run.text[*s..*e].to_owned(),
                                start_x_px: *sx,
                            });
                        }
                        cur_text_span = Some((glyph.start, glyph.end, glyph.x));
                    }
                    None => {
                        cur_text_span = Some((glyph.start, glyph.end, glyph.x));
                    }
                }
            }
        }

        if let Some((s, e, sx)) = cur_text_span {
            if e > s {
                text_runs.push(TextRunSpan { slice: run.text[s..e].to_owned(), start_x_px: sx });
            }
        }
    }

    // If truncated away, non-monotonic (RTL/bidi), or all glyphs turned out
    // monochrome, paint the original shaped buffer directly with zero extra cost.
    if non_monotonic || !has_any_emoji_glyph || (placed_emojis.is_empty() && missing.is_empty()) {
        workspace_rs::paint_text(ui.painter(), clip, vec![area]);
        return drawn_w;
    }

    // First frame an unseen emoji appears: enqueue a one-shot swash rasterize
    // callback and hold back only the unseen emoji glyph(s) for this single frame
    // instead of painting the raw full-color buffer (`N9` — zero 1-frame color flash).
    // Non-emoji text runs and any already-cached grayscale emojis still paint at
    // their exact shaped coordinates with zero layout shift.
    if !missing.is_empty() {
        let cb = GrayEmojiRasterCallback {
            area: area.clone(),
            requests: missing,
            pending: pending_handle,
            ctx: ctx.clone(),
        };
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(clip, cb));
    }

    // Batch all non-emoji text runs into one `paint_text` call and stamp each
    // cached grayscale emoji quad at its exact physical pixel coordinates.
    if !text_runs.is_empty() {
        let mut areas = Vec::with_capacity(text_runs.len());
        for run in &text_runs {
            let sub = GlyphonLabel::new(&run.slice, ink)
                .font_size(font_size)
                .line_height(line_height)
                .max_width(f32::MAX)
                .build(&ctx);
            let sub_rect = Rect::from_min_size(
                pos2(text_rect.left() + run.start_x_px / ppi, text_rect.top()),
                vec2(sub.size.x, line_height),
            );
            areas.push(sub.text_area(sub_rect, &ctx, clip));
        }
        workspace_rs::paint_text(ui.painter(), clip, areas);
    }

    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    let clipped_painter = ui.painter().with_clip_rect(clip);
    for emoji in placed_emojis {
        clipped_painter.image(emoji.handle.id(), emoji.rect, uv, Color32::WHITE);
    }

    drawn_w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_emoji_fast_path() {
        // Pure ASCII titles return false immediately.
        assert!(!contains_emoji(""));
        assert!(!contains_emoji("Roadmap"));
        assert!(!contains_emoji("notes_v2.md"));
        assert!(!contains_emoji("Q4 Planning - Draft (Final)"));

        // Non-ASCII non-emoji titles return false.
        assert!(!contains_emoji("Café résumé"));
        assert!(!contains_emoji("日本語ノート"));

        // Emoji titles return true (SMP, inline, ZWJ, flags, VS-16, BMP presentation).
        assert!(contains_emoji("🔥 Roadmap"));
        assert!(contains_emoji("notes 🚀 v2"));
        assert!(contains_emoji("👨‍👩‍👧‍👦 Family"));
        assert!(contains_emoji("🇺🇸 Travel"));
        assert!(contains_emoji("❤️ Favorites"));
        assert!(contains_emoji("✅ Checklist"));
    }

    #[test]
    fn rgba_to_grayscale_preserves_alpha_and_desaturates() {
        let input: Vec<u8> = vec![
            0, 255, 0, 255, // pure green (highest luminance)
            255, 0, 0, 255, // pure red (middle luminance)
            0, 0, 255, 255, // pure blue (lowest luminance)
            255, 180, 40, 0, // transparent (alpha must remain 0)
            200, 100, 50, 128, // semi-transparent (alpha must remain 128)
        ];
        let out = rgba_to_grayscale(&input);
        assert_eq!(out.len(), input.len());

        let px = out.as_chunks::<4>().0;
        for p in px {
            assert_eq!(p[0], p[1], "pixel must be neutral R == G");
            assert_eq!(p[1], p[2], "pixel must be neutral G == B");
        }

        // Perceptual luminance ordering: green > red > blue.
        let green_y = px[0][0];
        let red_y = px[1][0];
        let blue_y = px[2][0];
        assert!(
            green_y > red_y && red_y > blue_y,
            "expected green ({green_y}) > red ({red_y}) > blue ({blue_y})"
        );

        // Exact alpha preservation.
        assert_eq!(px[0][3], 255);
        assert_eq!(px[1][3], 255);
        assert_eq!(px[2][3], 255);
        assert_eq!(px[3][3], 0);
        assert_eq!(px[4][3], 128);
    }

    #[test]
    fn grayscale_emoji_cache_is_bounded() {
        let mut cache: BoundedEmojiCache<u32> =
            BoundedEmojiCache::new(MAX_GRAY_EMOJI_CACHE_ENTRIES);
        assert!(cache.is_empty());

        for i in 0..(MAX_GRAY_EMOJI_CACHE_ENTRIES + 40) {
            let key = GrayEmojiKey {
                grapheme: format!("emoji_{i}"),
                px_size: 28,
                is_dark: i.is_multiple_of(2),
            };
            cache.insert(key, i as u32);
            assert!(
                cache.len() <= MAX_GRAY_EMOJI_CACHE_ENTRIES,
                "cache grew past bound: {}",
                cache.len()
            );
        }
        assert_eq!(cache.len(), MAX_GRAY_EMOJI_CACHE_ENTRIES);

        // Oldest keys were evicted; newest keys remain present.
        let evicted = GrayEmojiKey { grapheme: "emoji_0".into(), px_size: 28, is_dark: true };
        assert!(cache.get(&evicted).is_none());
        let latest_idx = MAX_GRAY_EMOJI_CACHE_ENTRIES + 39;
        let latest = GrayEmojiKey {
            grapheme: format!("emoji_{latest_idx}"),
            px_size: 28,
            is_dark: latest_idx.is_multiple_of(2),
        };
        assert_eq!(cache.get(&latest), Some(&(latest_idx as u32)));
    }

    #[test]
    fn inactive_harmonized_image_stays_neutral_and_preserves_transparency() {
        let rgba: Vec<u8> = vec![
            255, 255, 255, 255, // bright white
            0, 0, 0, 0, // transparent
            255, 220, 0, 255, // bright yellow
            0, 60, 120, 128, // premultiplied semi-transparent blue
        ];
        for is_dark in [true, false] {
            let muted = if is_dark {
                Color32::from_rgb(140, 140, 148)
            } else {
                Color32::from_rgb(110, 110, 118)
            };
            let img = swash_rgba_to_inactive_image(&rgba, 2, 2, is_dark, muted);
            assert_eq!(img.size, [2, 2]);
            assert_eq!(img.pixels[1], Color32::TRANSPARENT);
            for &p in &[img.pixels[0], img.pixels[2], img.pixels[3]] {
                assert_eq!(p.r(), p.g(), "harmonized pixel must be neutral");
                assert_eq!(p.g(), p.b(), "harmonized pixel must be neutral");
                assert!(p.a() > 0 && p.a() < 255, "inactive alpha should soften below 255");
            }
        }
    }

    #[test]
    fn headless_paint_inactive_file_name_falls_back_gracefully() {
        let ctx = Context::default();
        let _ = workspace_rs::register_font_system(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 100.0))),
            ..Default::default()
        };
        let mut drawn_w = 0.0_f32;
        ctx.run_pass(input, |ctx| {
            ctx.root_ui(|ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let slot = Rect::from_min_size(pos2(10.0, 10.0), vec2(160.0, 20.0));
                    drawn_w = paint_inactive_file_name(
                        ui,
                        "🔥 Roadmap 🚀",
                        Color32::from_rgb(160, 160, 168),
                        Color32::from_rgb(120, 120, 128),
                        true,
                        slot,
                    );
                });
            });
        })
        .textures_delta
        .clear();
        assert!(drawn_w > 0.0, "expected positive drawn width, got {drawn_w}");
    }

    #[test]
    fn unseen_emoji_frame_0_never_paints_color_emoji_text_run() {
        let ctx = Context::default();
        let _ = workspace_rs::register_font_system(&ctx);
        ctx.data_mut(|d| d.insert_temp(egui::Id::NULL, workspace_rs::Printing));
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 100.0))),
            ..Default::default()
        };
        let mut out = ctx.run_pass(input, |ctx| {
            ctx.root_ui(|ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let slot = Rect::from_min_size(pos2(10.0, 10.0), vec2(200.0, 20.0));
                    let w = paint_inactive_file_name(
                        ui,
                        "🔥 Roadmap 🚀",
                        Color32::from_rgb(160, 160, 168),
                        Color32::from_rgb(120, 120, 128),
                        true,
                        slot,
                    );
                    assert!(w > 0.0);
                });
            });
        });
        out.textures_delta.clear();

        let mut painted_texts = Vec::new();
        let mut stack: Vec<&egui::Shape> = out.shapes.iter().map(|s| &s.shape).collect();
        while let Some(shape) = stack.pop() {
            match shape {
                egui::Shape::Vec(v) => stack.extend(v.iter()),
                egui::Shape::Callback(cb) => {
                    if let Some(pt) =
                        cb.callback.downcast_ref::<workspace_rs::widgets::glyphon_render::PrintText>()
                    {
                        for area in &pt.0 {
                            let buf = area.buffer.read().unwrap();
                            for run in buf.layout_runs() {
                                painted_texts.push(run.text.to_owned());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(
            painted_texts.iter().any(|t| t.contains("Roadmap")),
            "expected non-emoji text run to still paint on frame 0: {painted_texts:?}"
        );
        assert!(
            painted_texts.iter().all(|t| !contains_emoji(t)),
            "frame 0 must not paint unseen color emoji glyphs: {painted_texts:?}"
        );
    }
}
