pub mod document_preview;
pub(crate) mod egress;
pub mod file_cache;
pub mod font;
pub mod front_matter;
pub mod history_swipe;
pub mod import;
pub mod landing;
pub mod link_plan;
pub mod link_preview;
pub mod links;
pub mod mcp;
#[cfg(not(target_family = "wasm"))]
pub mod mind_map;
pub mod note_index;
pub mod open_guard;
pub mod output;
#[cfg(not(target_family = "wasm"))]
pub mod preview;
pub mod resolvers;
pub mod safe_area;
pub mod search;
pub mod seq;
pub mod show;
pub mod space_inspector;
pub mod spelling;
pub mod style;
pub mod syntax;
pub mod tab;
pub mod task_manager;
pub mod theme;
pub mod widgets;
pub mod workspace;

#[cfg(test)]
mod file_cache_participant_tests;
#[cfg(test)]
mod file_cache_prop_tests;
#[cfg(test)]
mod test_utils;

pub use output::Response;
pub use tab::Event;
pub use tab::svg_editor::gpu::configure_svg_renderer;

pub fn register_fonts(fonts: &mut epaint::text::FontDefinitions) {
    tab::markdown_editor::register_fonts(fonts)
}

pub use widgets::glyphon_render::{
    GlyphonRenderCallbackResources, GlyphonRendererCallback, Printing, TextBufferArea, paint_text,
    printing, register_font_system, register_render_callback_resources,
};
