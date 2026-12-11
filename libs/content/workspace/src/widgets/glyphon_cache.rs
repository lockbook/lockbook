use std::collections::HashMap;
use std::sync::{Arc, RwLock};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GlyphonCacheKey {
    pub spans: Vec<GlyphonCacheSpan>,
    pub font_size_bits: u32,
    pub line_height_bits: u32,
    pub width_bits: u32,
    /// Each line centered in the width.
    pub centered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GlyphonCacheSpan {
    pub text: String,
    pub family: GlyphonFontFamily,
    pub bold: bool,
    /// Between regular and bold; bold wins where both are set.
    pub semibold: bool,
    pub italic: bool,
    pub color: Option<[u8; 4]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GlyphonFontFamily {
    SansSerif,
    Monospace,
    Named(&'static str),
}

impl GlyphonCacheKey {
    #[allow(clippy::too_many_arguments)]
    pub fn single(
        text: impl Into<String>, family: GlyphonFontFamily, bold: bool, italic: bool,
        color: Option<[u8; 4]>, font_size_bits: u32, line_height_bits: u32, width_bits: u32,
    ) -> Self {
        Self {
            spans: vec![GlyphonCacheSpan {
                text: text.into(),
                family,
                bold,
                semibold: false,
                italic,
                color,
            }],
            font_size_bits,
            line_height_bits,
            width_bits,
            centered: false,
        }
    }

    /// The same, its spans semibold or not.
    pub fn semibold(mut self, semibold: bool) -> Self {
        for span in &mut self.spans {
            span.semibold = semibold;
        }
        self
    }
}

pub struct GlyphonCache {
    current: HashMap<GlyphonCacheKey, Arc<RwLock<glyphon::Buffer>>>,
    previous: HashMap<GlyphonCacheKey, Arc<RwLock<glyphon::Buffer>>>,
    began_this_frame: bool,
}

impl Default for GlyphonCache {
    fn default() -> Self {
        Self::new()
    }
}

impl GlyphonCache {
    pub fn new() -> Self {
        Self { current: HashMap::new(), previous: HashMap::new(), began_this_frame: false }
    }

    pub fn begin_frame(&mut self) {
        if self.began_this_frame {
            return;
        }
        self.began_this_frame = true;
        self.previous = std::mem::take(&mut self.current);
    }

    pub fn end_frame(&mut self) {
        self.began_this_frame = false;
    }

    pub fn get_or_shape(
        &mut self, key: GlyphonCacheKey, shape_fn: impl FnOnce() -> glyphon::Buffer,
    ) -> Arc<RwLock<glyphon::Buffer>> {
        if let Some(buf) = self.current.get(&key) {
            return buf.clone();
        }
        if let Some(buf) = self.previous.remove(&key) {
            self.current.insert(key, buf.clone());
            return buf;
        }
        let shaped = shape_fn();
        // characters no loaded font draws, which the system may have a font for
        let missing = shaped.layout_runs().flat_map(|run| {
            run.glyphs
                .iter()
                .filter(|g| g.glyph_id == 0)
                .flat_map(|g| run.text[g.start..g.end].chars())
        });
        crate::font::missing(missing.filter(|c| !c.is_whitespace() && !c.is_control()));
        let buf = Arc::new(RwLock::new(shaped));
        self.current.insert(key, buf.clone());
        buf
    }
}
