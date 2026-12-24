//! Example-based regression and exact-behavior tests for the markdown
//! editor. Unlike the property audit tables in [`super::render_props`] /
//! [`super::edit_props`], each test here pins one specific input to one
//! specific outcome (often a shipped bug fix). Render-side tests reuse the
//! property `_check` helpers exposed by [`super::render_props`].

use crate::tab::markdown_editor::Arena;
use crate::tab::markdown_editor::{Syntax, View};
use lb_rs::model::text::offset_types::{Grapheme, RangeExt};

use super::super::input::{Advance, Bound, Event, Increment, Location, Region};
use super::super::widget::utils::wrap_layout::FragmentContent;
use super::harness::TestEditor;
use super::render_props::{
    fragment_rect_disjoint_check_md, galley_rect_in_render_area, glyph_in_render_area_check_md,
    render_frame, test_renderer,
};

// ── renderer ──

/// A tall image on a task item's first row leaves its checkbox
/// the size of a plain item's.
#[test]
fn task_checkboxes_are_one_size() {
    use super::super::TouchTarget;

    let lb = super::harness::in_memory_core();
    let url = "https://x.test/i.png";
    let (mut ws, embeds) =
        TestEditor::with_test_embeds(lb, &format!("- [ ] plain\n- [ ] ![]({url}) image\n\nend\n"));
    embeds.complete(url, egui::Vec2::splat(64.0));
    ws.push(Event::Select { region: Region::Location(Location::Grapheme(Grapheme(55))) });
    ws.enter_frame();
    ws.enter_frame();

    let sizes: Vec<_> = ws
        .editor
        .edit
        .renderer
        .touch_targets
        .iter()
        .filter(|(_, t)| matches!(t, TouchTarget::Tap(Event::ToggleTask { .. })))
        .map(|(rect, _)| rect.size())
        .collect();
    assert_eq!(sizes.len(), 2);
    assert!((sizes[1] - sizes[0]).length() < 0.01, "checkbox targets: {sizes:?}");
}

/// An image past the note's scope, or from the web while sites may not be
/// contacted, waits, and never starts a load, until the reader asks to see
/// it: the cache is shared by every note and the image viewer, which must
/// still open it. One naming nothing is broken.
#[test]
fn withheld_embeds_leave_image_cache_alone() {
    use crate::file_cache::tests::alice;
    use crate::resolvers::EmbedResolver as _;
    use crate::resolvers::image_embed::ImageEmbedResolver;
    use crate::widgets::image_cache::{ImageCache, ImageKey};
    use crate::workspace::WsPersistentStore;
    use lb_rs::Uuid;
    use std::sync::{Arc, RwLock};

    let (cache, [note, _, private, ..]) = alice();
    let files = Arc::new(RwLock::new(cache));
    let persistence = WsPersistentStore::new(false, std::path::PathBuf::new(), false);
    let images = ImageCache::new(
        crate::tab::markdown_editor::test_egui_ctx(),
        super::super::HttpClient::default(),
        super::harness::in_memory_core(),
        files,
        persistence,
    );
    let embed = ImageEmbedResolver::new(images.clone(), note);

    let url = format!("lb://{private}");
    let key = ImageKey::File(private);
    embed.prefetch(&url);
    assert!(embed.withheld(&url));
    assert!(!embed.is_loaded(&url));
    assert!(!images.has_state(&key));

    embed.load_anyway(&url);
    assert!(!embed.withheld(&url));
    embed.prefetch(&url);
    assert!(images.has_state(&key));

    let unknown = Uuid::from_u128(99);
    embed.prefetch(&format!("lb://{unknown}"));
    assert!(!embed.withheld(&format!("lb://{unknown}")));
    assert!(!images.has_state(&ImageKey::File(unknown)));

    // a web image waits until asked for, or until sites may be contacted
    let web = "https://example.com/pixel.png";
    embed.prefetch(web);
    assert!(embed.withheld(web) && !images.has_state(&ImageKey::Web(web.into())));
    embed.load_anyway(web);
    assert!(!embed.withheld(web));
}

/// Two notes in different folders that write the same relative image show
/// each their own file, though the cache is shared.
#[test]
fn same_image_path_in_two_folders_shows_two_files() {
    use crate::file_cache::FileCache;
    use crate::resolvers::EmbedResolver as _;
    use crate::resolvers::image_embed::ImageEmbedResolver;
    use crate::widgets::image_cache::{ImageCache, ImageKey};
    use crate::workspace::WsPersistentStore;
    use lb_rs::Uuid;
    use lb_rs::model::file::File;
    use lb_rs::model::file_metadata::FileType;
    use std::sync::{Arc, RwLock};

    let [root, a, b, note_a, note_b, photo_a, photo_b] = [1, 2, 3, 4, 5, 6, 7].map(Uuid::from_u128);
    let file = |id, parent, name: &str, file_type| File {
        id,
        parent,
        name: name.into(),
        file_type,
        last_modified: 0,
        last_modified_by: Default::default(),
        owner: Default::default(),
        shares: vec![],
        size_bytes: 0,
    };
    let files = [
        file(root, root, "root", FileType::Folder),
        file(a, root, "a", FileType::Folder),
        file(b, root, "b", FileType::Folder),
        file(note_a, a, "note.md", FileType::Document),
        file(note_b, b, "note.md", FileType::Document),
        file(photo_a, a, "photo.png", FileType::Document),
        file(photo_b, b, "photo.png", FileType::Document),
    ];
    let files = FileCache::from_owned_and_shared(files[0].clone(), files, []);
    let images = ImageCache::new(
        crate::tab::markdown_editor::test_egui_ctx(),
        super::super::HttpClient::default(),
        super::harness::in_memory_core(),
        Arc::new(RwLock::new(files)),
        WsPersistentStore::new(false, std::path::PathBuf::new(), false),
    );

    ImageEmbedResolver::new(images.clone(), note_a).prefetch("photo.png");
    ImageEmbedResolver::new(images.clone(), note_b).prefetch("photo.png");
    assert!(images.has_state(&ImageKey::File(photo_a)));
    assert!(images.has_state(&ImageKey::File(photo_b)));
}

/// Image fragments allocate exactly the image's logical size — no
/// doubled advance or padding.
#[test]
fn inline_image_advance_matches_rendered_width() {
    use crate::file_cache::FileCache;
    use crate::resolvers::image_embed::ImageEmbedResolver;
    use crate::widgets::image_cache::{ImageCache, ImageKey};
    use crate::workspace::WsPersistentStore;
    use egui::{Color32, ColorImage, ImageData, TextureOptions};
    use lb_rs::Uuid;
    use std::sync::Arc;
    use std::sync::RwLock;

    let lb = super::harness::in_memory_core();
    let ctx = crate::tab::markdown_editor::test_egui_ctx();
    ctx.set_pixels_per_point(2.0);
    let client = super::super::HttpClient::default();
    let files = Arc::new(RwLock::new(FileCache::empty()));
    let mut persistence = WsPersistentStore::new(false, std::path::PathBuf::new(), false);
    persistence.set_contact_linked_sites(true);
    let image_cache =
        ImageCache::new(ctx.clone(), client, lb.clone(), files.clone(), persistence.clone());
    let image_cache_handle = image_cache.clone();
    let file_id = Uuid::new_v4();
    let embed = Box::new(ImageEmbedResolver::new(image_cache, file_id));
    let url = "https://placehold.co/180x120";
    let editor = super::super::Editor::new(
        &format!("![]({url}) ![]({url})\n\nfollow\n"),
        file_id,
        None,
        super::super::MdResources {
            previews: crate::link_preview::LinkPreviews::new(
                ctx.clone(),
                Default::default(),
                persistence.clone(),
            ),
            ctx: ctx.clone(),
            core: lb,
            persistence,
            link_resolver: Box::new(()),
            embeds: embed,
            files,
        },
        super::super::MdConfig { readonly: false, ext: "md".to_string() },
    );
    let mut ws = super::harness::TestEditor::from_editor(editor);

    // 180×120 SVG rasterized at ppi=2 → 360×240 px texture.
    let texture_id = {
        let pixels = vec![Color32::WHITE; 360 * 240];
        let image = ImageData::Color(Arc::new(ColorImage::new([360, 240], pixels)));
        ctx.tex_manager()
            .write()
            .alloc("placehold_test".into(), image, TextureOptions::default())
    };
    image_cache_handle.complete_load(&ImageKey::Web(url.into()), Ok(texture_id));

    // Cursor off both images so they collapse rather than revealing.
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(80)),
            end: Location::Grapheme(Grapheme(80)),
        },
    });
    ws.enter_frame();
    ws.enter_frame();

    let images: Vec<_> = ws
        .editor
        .edit
        .renderer
        .fragments
        .iter()
        .filter(|f| matches!(f.content, FragmentContent::Embed { .. }))
        .collect();
    assert_eq!(images.len(), 2);
    for f in &images {
        assert!((f.rect.width() - 180.0).abs() < 1.0, "width: {}", f.rect.width());
        assert!((f.rect.height() - 120.0).abs() < 1.0, "height: {}", f.rect.height());
    }
}

#[test]
fn image_link_no_break_opportunities_wraps() {
    // Real-world content from a user file (cb650r.md): a line
    // that begins with `^^` and then immediately contains an
    // image link, with no whitespace between, and with identifier-
    // shaped (underscore/hyphen-heavy) alt text and URL. None of
    // `_`, `-`, alphanumerics are UAX#14 break opportunities, so
    // cosmic-text can produce a `ShapeWord` covering most of the
    // line — walker must produce break points so the row wraps
    // within the column instead of running off the right edge.
    let md =
        "^^![pasted_image_2025-07-28_00-51-47.png](imports/pasted_image_2025-07-28_00-51-47.png)\n";
    for w in [200.0, 300.0, 400.0, 500.0, 600.0] {
        // Reproduce without cursor on the line (reveal=false): the
        // image renders just its alt text, which is itself a long
        // identifier-heavy token. The user reports this case also
        // fails in real usage.
        glyph_in_render_area_check_md(md, w).unwrap_or_else(|e| panic!("width={}: {}", w, e));
    }
}

/// Mobile edit-menu "Edit": with the selection exactly covering a collapsed
/// image atom, `Event::EnterAtom` selects the image's URL — endpoints inside
/// the syntax reveal the raw markdown, and the likeliest edit becomes
/// type-to-replace. The only touch path in, since mobile has no arrow keys.
/// A selection that isn't an image is a no-op.
#[test]
fn enter_atom_selects_image_url() {
    let url = "https://example.com/i.png";
    let mut ws = TestEditor::new(&format!("![alt]({url})\n"));
    ws.enter_frame();
    let img = ws.editor.edit.renderer.bounds.images[0];

    // non-image selection: no-op
    ws.push(Event::EnterAtom);
    ws.enter_frame();
    assert!(!ws.editor.edit.renderer.range_revealed_interior(img));

    // tap-select the atom, then enter it
    ws.push(Event::Select { region: img.into() });
    ws.enter_frame();
    assert!(!ws.editor.edit.renderer.range_revealed_interior(img), "selected, not revealed");
    ws.push(Event::EnterAtom);
    ws.enter_frame();

    let sel = ws.editor.edit.renderer.buffer.current.selection;
    assert_eq!(&ws.editor.edit.renderer.buffer[sel], url, "url selected: {sel:?}");
    assert!(ws.editor.edit.renderer.range_revealed_interior(img), "source revealed");
}

/// Backspace with a diagram ending the note, no newline after it.
#[test]
fn backspace_beside_diagram_at_note_end() {
    use super::super::input::Increment;
    let mut ws = TestEditor::new("a\n\n```mermaid\ngraph TD\nA-->B\n```");
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.bounds.diagrams.len(), 1);
    ws.push(Event::Select { region: (Grapheme(1), Grapheme(1)).into() });
    ws.enter_frame();
    ws.push(Event::Delete {
        region: Region::SelectionOrAdvance {
            advance: Advance::By(Increment::Char),
            backwards: true,
        },
    });
    ws.enter_frame();
    assert_eq!(ws.get_text(), "\n\n```mermaid\ngraph TD\nA-->B\n```");
}

/// Mobile edit-menu "Edit" on a labeled link: with the selection exactly
/// covering `[title](url)`, `Event::EnterAtom` selects the destination —
/// the hidden part, mirroring [`enter_atom_selects_image_url`].
#[test]
fn enter_atom_selects_link_destination() {
    let url = "https://example.com";
    let mut ws = TestEditor::new(&format!("some [title]({url}) text\n"));
    ws.enter_frame();

    let link = ((5).into(), (14 + url.len()).into());
    assert_eq!(&ws.editor.edit.renderer.buffer[link], format!("[title]({url})"));
    ws.push(Event::Select { region: link.into() });
    ws.enter_frame();
    ws.push(Event::EnterAtom);
    ws.enter_frame();

    let sel = ws.editor.edit.renderer.buffer.current.selection;
    assert_eq!(&ws.editor.edit.renderer.buffer[sel], url, "destination selected: {sel:?}");
}

/// Mobile edit-menu "Edit" on a wikilink: with the selection exactly covering
/// `[[target]]`, `Event::EnterAtom` selects the interior.
#[test]
fn enter_atom_selects_wikilink_interior() {
    let mut ws = TestEditor::new("some [[target]] text\n");
    ws.enter_frame();

    let link = ((5).into(), (15).into());
    assert_eq!(&ws.editor.edit.renderer.buffer[link], "[[target]]");
    ws.push(Event::Select { region: link.into() });
    ws.enter_frame();
    ws.push(Event::EnterAtom);
    ws.enter_frame();

    let sel = ws.editor.edit.renderer.buffer.current.selection;
    assert_eq!(&ws.editor.edit.renderer.buffer[sel], "target", "interior selected: {sel:?}");
}

/// A wiki embed whose title names an image is an image: one atom, sized by
/// its label. Any other embed is a link. Edit selects either's interior.
#[test]
fn wiki_embeds_of_images_are_images() {
    let mut ws = TestEditor::new("![[Chart.png|120]] ![[Plan]]\n");
    ws.enter_frame();

    let images = ws.editor.edit.renderer.bounds.images.clone();
    let chart = ((0).into(), (18).into());
    assert_eq!(images, [chart]);
    let arena = Arena::new();
    let root = ws.editor.edit.renderer.reparse(&arena);
    let embed = root
        .descendants()
        .find(|n| ws.editor.edit.renderer.node_range(n) == chart);
    let size = ws.editor.edit.renderer.image_logical_size(embed.unwrap());
    assert_eq!(size.map(|s| s.x), Some(120.0));

    let plan = ((19).into(), (28).into());
    for (atom, interior) in [(chart, "Chart.png|120"), (plan, "Plan")] {
        ws.push(Event::Select { region: atom.into() });
        ws.enter_frame();
        ws.push(Event::EnterAtom);
        ws.enter_frame();
        let sel = ws.editor.edit.renderer.buffer.current.selection;
        assert_eq!(&ws.editor.edit.renderer.buffer[sel], interior);
    }
}

#[test]
fn long_link_stays_inside_render_area() {
    // Long links should wrap at UAX#14 break opportunities (`/`,
    // `.`) inserted via the walker's zero-Glue between adjacent
    // non-blank words; if there are no break opportunities the
    // per-cluster glyph wrap should kick in.
    let cases = [
        // Auto-link with `/` break opportunities
        "Click <https://example.com/very/long/path/to/resource> please.\n",
        // Inline link with long display text and href
        "[link text that is quite long](https://example.com/x)\n",
        // Long display text mirrors URL (common auto-link form)
        "[https://example.com/very/long/path](https://example.com/very/long/path)\n",
        // Display text is one long un-broken token (needs per-cluster wrap)
        "[verylongtokenwithnobreakers](https://example.com)\n",
    ];
    for md in cases {
        for w in [200.0, 250.0, 300.0, 400.0] {
            galley_rect_in_render_area(md, w)
                .unwrap_or_else(|e| panic!("'{}' at width={}: {}", md.trim(), w, e));
        }
    }
}

/// Each captured block marker is selectable: its `line_own_prefix` is
/// covered by exactly one `Spacer` fragment that hit-testing lands on, so
/// a drag/double-click selects the whole marker (Part A).
#[test]
fn block_markers_are_selectable() {
    use comrak::nodes::NodeValue;

    type Pred = fn(&NodeValue) -> bool;
    let cases: &[(&str, Pred)] = &[
        ("- a\n", |v| matches!(v, NodeValue::Item(_))),
        ("1. a\n", |v| matches!(v, NodeValue::Item(_))),
        ("> a\n", |v| matches!(v, NodeValue::BlockQuote)),
        ("- [ ] a\n", |v| matches!(v, NodeValue::TaskItem(_))),
    ];
    for (md, pred) in cases {
        let mut r = test_renderer(md);
        render_frame(&mut r, 800.0, None, |_| {});

        let arena = Arena::new();
        let root = r.reparse(&arena);
        let node = root
            .descendants()
            .find(|n| pred(&n.data.borrow().value))
            .unwrap_or_else(|| panic!("no matching container in {md:?}"));
        let line = r.node_first_line(node);
        let own = r.line_own_prefix(node, line);
        assert!(!own.is_empty(), "{md:?}: marker own_prefix is empty");

        let frag = r
            .fragments
            .iter()
            .find(|f| f.source_range == own)
            .unwrap_or_else(|| panic!("{md:?}: no fragment maps the marker {own:?}"));
        assert!(
            matches!(frag.content, FragmentContent::Spacer),
            "{md:?}: marker fragment is not a Spacer"
        );

        // Hit-testing the marker's gutter lands on its fragment, so a
        // drag / double-click selects the whole marker.
        let idx = r.closest_fragment_at_pos(frag.rect.center()).unwrap();
        assert_eq!(
            r.fragments[idx].source_range, own,
            "{md:?}: hit-test on marker did not resolve to the marker fragment"
        );
    }
}

/// Nested-list indentation is selectable per level: the gutter columns of a
/// deeply-nested item tile contiguously from the block's left edge up to
/// the marker, with no empty column behind the bullet. Each level owns its
/// own column (its `line_own_prefix`), so the columns tile without gaps.
#[test]
fn nested_indent_columns_are_selectable() {
    use comrak::nodes::NodeValue;

    let md = "a\n* a\n  * a\n    * a\n";
    let mut r = test_renderer(md);
    render_frame(&mut r, 800.0, None, |_| {});

    let arena = Arena::new();
    let root = r.reparse(&arena);
    let deepest = root
        .descendants()
        .filter(|n| matches!(n.data.borrow().value, NodeValue::Item(_)))
        .max_by_key(|n| n.ancestors().count())
        .expect("an item");
    let marker = r.line_own_prefix(deepest, r.node_first_line(deepest));
    let marker_rect = r
        .fragments
        .iter()
        .find(|f| f.source_range == marker)
        .expect("deepest marker fragment")
        .rect;

    // Gutter (Spacer) columns on the marker's row, left of the marker.
    // Filter on `Spacer` content, not `atomic` — indentation columns are
    // non-atomic (a click there places the cursor rather than selecting
    // the column); only marker columns are atomic.
    let mut row: Vec<_> = r
        .fragments
        .iter()
        .filter(|f| {
            matches!(f.content, FragmentContent::Spacer)
                && !f.source_range.is_empty()
                && (f.rect.min.y - marker_rect.min.y).abs() < 0.5
                && f.rect.max.x <= marker_rect.max.x + 0.5
        })
        .map(|f| f.rect)
        .collect();
    row.sort_by(|a, b| a.min.x.partial_cmp(&b.min.x).unwrap());

    assert!(row.len() >= 3, "expected 3 nested gutter columns, got {}", row.len());
    // They must tile contiguously up to the marker — no gap (the reported
    // empty column right behind the bullet).
    for pair in row.windows(2) {
        assert!(
            (pair[0].max.x - pair[1].min.x).abs() < 0.5,
            "gap between gutter columns: {:?} then {:?}",
            pair[0],
            pair[1]
        );
    }
    assert!(
        (row.last().unwrap().max.x - marker_rect.max.x).abs() < 0.5,
        "gutter columns don't reach the marker"
    );
}

/// A sub-list indented past its marker (relative indent 1-3, the common
/// 4-space style) captures its full marker — content doesn't begin with a
/// leaked `* `. The exact document from the report; `own_prefix_len_item`.
#[test]
fn deep_indent_does_not_leak_marker() {
    use comrak::nodes::NodeValue;

    let md = "  * Lockbook\n      * Active Queue\n          * marketing\n";
    let mut r = test_renderer(md);
    render_frame(&mut r, 800.0, None, |_| {});

    let arena = Arena::new();
    let root = r.reparse(&arena);
    let deepest = root
        .descendants()
        .filter(|n| matches!(n.data.borrow().value, NodeValue::Item(_)))
        .max_by_key(|n| n.ancestors().count())
        .expect("an item");

    // Hidden prefix ends exactly where the item's content block begins.
    let first_line = r.node_first_line(deepest);
    let content_start = r.line_content(deepest, first_line).start();
    let block_start = r.node_range(deepest.first_child().unwrap()).start();
    assert_eq!(content_start, block_start, "leaked: {:?}", &r.buffer[(content_start, block_start)]);
    assert_eq!(&r.buffer[r.line_content(deepest, first_line)], "marketing");
}

#[test]
fn reveal_toggle_preserves_content_coverage() {
    // Move the cursor through every grapheme position of a doc with
    // multiple inlines (each revealing in turn) and check that
    // *every* non-whitespace text-bearing node manifests at every
    // cursor position. Catches reveal-toggle render bugs where some
    // inline disappears when the cursor enters/leaves it.
    let md = ":smile: foo `code` bar *emph* baz\n";
    let mut r = test_renderer(md);
    let last = r.buffer.current.segs.last_cursor_position().0;
    for cursor in 0..=last {
        r.buffer.current.selection = (Grapheme(cursor), Grapheme(cursor));
        r.reveal_selection = Some(r.buffer.current.selection);
        r.reveal_seq = cursor as u64;
        // Pick a few text nodes by hand and assert they manifest. The
        // literal source positions (grapheme indices — every char is 1
        // grapheme in this ASCII doc):
        //   :smile: → (0,7)  foo → (8, 11)  code → (13, 17)
        //   bar → (19, 22)   emph → (24, 28)  baz → (30, 33)
        let covered = render_frame(&mut r, 400.0, None, |r| {
            [(0, 7), (8, 11), (13, 17), (19, 22), (24, 28), (30, 33)]
                .iter()
                .all(|&(lo, hi)| {
                    r.fragments
                        .iter()
                        .any(|f| f.source_range.0.0 < hi && f.source_range.1.0 > lo)
                })
        });
        assert!(covered, "content uncovered at cursor offset {cursor}");
    }
}

#[test]
fn heading_autolink_with_fold_stays_in_render_area() {
    let md = "# **foo foo <https://x.test>** <!-- {\"fold\":true} -->\n";
    for i in 0..40u32 {
        let w = 250.0 + (i as f32) * 25.0;
        glyph_in_render_area_check_md(md, w).unwrap_or_else(|e| panic!("width={w}: {e}"));
    }
}

#[test]
fn adjacent_inline_code_backgrounds_dont_overlap() {
    // Two inline-code spans separated by a single space — both have
    // a background. With `Fragment::rect` as the visual extent (bg
    // padding included), the property collapses to "no two fragment
    // rects overlap." The walker reserves the bg breathing room via
    // `Pad` items emitted inside each backgrounded scope.
    let cases = [
        "`foo` `bar`\n",
        "text `foo` text `bar` text\n",
        // Same with `Highlight` (`==…==`) which is also backgrounded.
        "==foo== ==bar==\n",
        // Inline code immediately followed by `Highlight`.
        "`foo`==bar==\n",
        // Nested distinct colors: highlight wrapping inline code.
        "==before `foo` after==\n",
        // List item with inline code — regression for the user-
        // observed "inline code in list item has no decoration".
        "- contains `Code` between text\n",
    ];
    for md in &cases {
        for w in [200.0, 400.0, 800.0] {
            fragment_rect_disjoint_check_md(md, w)
                .unwrap_or_else(|e| panic!("md={md:?} width={w}: {e}"));
        }
    }
}

#[test]
fn icon_glyphs_skip_emoji_font() {
    use crate::tab::markdown_editor::widget::utils::wrap_layout::{FontFamily, shape_as_emoji};
    use crate::theme::icons::Icon;

    // The touch-mode open-link affordance is a Nerd Font icon in the
    // supplementary PUA, which overlaps the emoji codepoint range. It must not
    // route to the colorless emoji font, or it renders in the default fg
    // instead of blue (#4653).
    assert!(!shape_as_emoji(&FontFamily::Icons, Icon::OPEN_IN_NEW.icon));

    // Emoji in regular text still route to the emoji font — the Icons guard
    // must not regress this. `:warning:` carries VS-16, which the editor needs
    // so it renders in color rather than as a monochrome SF-Pro outline.
    assert!(shape_as_emoji(&FontFamily::Sans, "😀"));
    assert!(shape_as_emoji(&FontFamily::Sans, "\u{26A0}\u{FE0F}")); // ⚠️
    assert!(shape_as_emoji(&FontFamily::Mono, "🚀"));
    assert!(!shape_as_emoji(&FontFamily::Sans, "a"));
}

/// A tab in a quote's indent spans to the next 4-column stop from where it
/// sits, not from where the item's indent ends. Measured from the wrong
/// column, the `>` of this alert was missed and its title line panicked.
#[test]
fn alert_after_mid_stop_tab_opens() {
    TestEditor::new("1. x\n   \t > [!NOTE]\n");
}

#[test]
fn an_empty_note_paints_its_placeholder_at_the_caret() {
    use crate::theme::palette_v2::ThemeExt as _;

    let mut r = test_renderer("");
    r.placeholder = Some("hint");
    let muted = r.ctx.get_lb_theme().neutral();
    let ppi = r.ctx.pixels_per_point();
    render_frame(&mut r, 800.0, None, |r| {
        let [area] = &r.text_areas[..] else { panic!("{} text areas", r.text_areas.len()) };
        let buffer = area.buffer.read().unwrap();
        let text: String = buffer.lines.iter().map(|line| line.text()).collect();
        assert_eq!(text, "hint");
        let glyph = &buffer.layout_runs().next().unwrap().glyphs[0];
        assert_eq!(glyph.color_opt.map(|color| color.as_rgba()), Some(muted.to_array()));

        let [caret] = &r.fragments[..] else { panic!("{} fragments", r.fragments.len()) };
        assert_eq!(caret.source_range, (Grapheme(0), Grapheme(0)));
        assert!((area.rect.left() / ppi - caret.rect.left()).abs() < 1.0);
        assert_eq!(r.bounds.wrap_lines.len(), 1);
    });
}

#[test]
fn a_placeholder_is_painted_only_when_set_and_the_note_is_empty() {
    let painted = |md: &str, placeholder| {
        let mut r = test_renderer(md);
        r.placeholder = placeholder;
        render_frame(&mut r, 800.0, None, |r| {
            let text = |area: &crate::TextBufferArea| -> String {
                let buffer = area.buffer.read().unwrap();
                buffer.lines.iter().map(|line| line.text()).collect()
            };
            r.text_areas.iter().map(text).collect::<Vec<_>>()
        })
    };
    assert_eq!(painted("", Some("hint")), ["hint"]);
    assert!(painted("", None).is_empty());
    assert_eq!(painted("a", Some("hint")), ["a"]);
}

// ── editor ──

/// Regression for #4662: arrowing up off a folded heading must walk the
/// cursor to the lines above it, not freeze.
///
/// Originally the fold tag revealed to its ~22-char source when the cursor
/// landed on the heading line; on a narrow viewport that expansion wrapped
/// the heading across rows and up-arrowing stuck inside the wrapped tag.
/// The tag renders as a compact chip now, but the narrow width keeps the
/// heading wrapping across rows, preserving the walk this test guards.
/// (The property suite runs at the fixed 800px `SCREEN_SIZE`, where the
/// heading never wraps and the original bug stayed hidden.)
#[test]
fn up_arrow_through_fold_tag() {
    use super::super::input::Increment;
    use egui::Vec2;
    let up = || Event::Select {
        region: Region::ToAdvance {
            advance: Advance::By(Increment::Lines(1)),
            backwards: true,
            extend_selection: false,
        },
    };
    let place = |g: usize| Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(g)),
            end: Location::Grapheme(Grapheme(g)),
        },
    };

    // Narrow width so the revealed tag wraps the heading line.
    let width = Vec2::new(320., 600.);
    let doc = "above one\nabove two\n# H1 heading text here <!-- {\"fold\":true} -->\nbody";
    // Start at the end of the fold tag (deepest into the wrapped rows).
    let start = doc.find("-->").unwrap() + 3;

    let mut ws = TestEditor::new(doc);
    ws.enter_frame_at(width);
    ws.push(place(start));
    ws.enter_frame_at(width);

    // The revealed heading wraps into many rows here, so press enough to
    // walk all of them; each press must make progress (no fixpoint).
    let mut trajectory = vec![ws.editor.edit.renderer.buffer.current.selection.1.0];
    for _ in 0..30 {
        ws.push(up());
        ws.enter_frame_at(width);
        trajectory.push(ws.editor.edit.renderer.buffer.current.selection.1.0);
    }

    // "above one" occupies offsets 0..=9; reaching it proves the cursor
    // walked past the wrapped fold tag and the lines above it.
    let landed = *trajectory.last().unwrap();
    assert!(landed <= 9, "up-arrow got stuck before the first line; trajectory: {trajectory:?}",);
}

/// Regression for #4665: arrowing up through a list of links must walk
/// the cursor to the lines above, not freeze.
///
/// Same shape as [`up_arrow_through_fold_tag`]: a link renders as just
/// its display text until the cursor lands on its line, then reveals to
/// its full `[text](url)` source. On a narrow viewport that expansion
/// wraps the link across visual rows, and up-arrowing then sticks on a
/// soft-wrap boundary inside the link instead of reaching the row above.
#[test]
fn up_arrow_through_link_list() {
    use super::super::input::Increment;
    use egui::Vec2;
    let up = || Event::Select {
        region: Region::ToAdvance {
            advance: Advance::By(Increment::Lines(1)),
            backwards: true,
            extend_selection: false,
        },
    };
    let place = |g: usize| Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(g)),
            end: Location::Grapheme(Grapheme(g)),
        },
    };

    // Width where a revealed link source wraps across rows.
    let width = Vec2::new(480., 600.);
    let doc = "above one\nabove two\n[link one](https://example.com/some/fairly/long/path/one)\n[link two](https://example.com/some/fairly/long/path/two)\n[link three](https://example.com/some/fairly/long/path/three)";
    let start = doc.len();

    let mut ws = TestEditor::new(doc);
    ws.enter_frame_at(width);
    ws.push(place(start));
    ws.enter_frame_at(width);

    let mut trajectory = vec![ws.editor.edit.renderer.buffer.current.selection.1.0];
    for _ in 0..12 {
        ws.push(up());
        ws.enter_frame_at(width);
        trajectory.push(ws.editor.edit.renderer.buffer.current.selection.1.0);
    }

    // The two "above" lines occupy offsets 0..=18; reaching them proves
    // the cursor walked up past all three wrapped link lines.
    let landed = *trajectory.last().unwrap();
    assert!(landed <= 18, "up-arrow got stuck in the link list; trajectory: {trajectory:?}",);
}

/// Selection-driven scroll-to-cursor must arm before `post_render` so
/// reveal-driven height changes are followed by the scroll fix-up on
/// the same frame. The buggy version armed it after the draw phase, so
/// frame N+1 painted with shifted heights against the old offset and
/// frame N+2's scroll catch-up flashed the user's view.
///
/// Sequence: scroll a tall doc to the bottom (anchor is well above the
/// fenced code block), then move the cursor into the code block. Reveal
/// expands the block by many rows, and the catch-up scroll lands the
/// new offset on the same frame as the height change.
#[test]
fn scroll_stable_after_reveal_arrow() {
    use super::super::scroll_content::DocScrollContent;
    use crate::widgets::affine_scroll::Action;
    let mut doc = String::new();
    for _ in 0..40 {
        doc.push_str("paragraph paragraph paragraph paragraph paragraph\n\n");
    }
    doc.push_str("```\n");
    for _ in 0..30 {
        doc.push_str("code line code line code line\n");
    }
    doc.push_str("```\n\n");
    for _ in 0..30 {
        doc.push_str("trailing paragraph trailing paragraph\n\n");
    }
    let mut ws = TestEditor::new(&doc);
    ws.enter_frame();

    {
        let arena = Arena::new();
        let root = ws.editor.edit.renderer.reparse(&arena);
        let content = DocScrollContent::for_frame(
            &ws.editor.edit.renderer,
            root,
            ws.editor.edit.scroll_area.state.viewport_height,
        );
        ws.editor
            .edit
            .scroll_area
            .state
            .handle(&content, Action::ScrollToBottom);
    }
    ws.enter_frame();

    let cb_inside = doc.find("code line").unwrap() + 5;
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(cb_inside)),
            end: Location::Grapheme(Grapheme(cb_inside)),
        },
    });
    ws.enter_frame();
    let after_event = ws.editor.edit.scroll_area.stored_offset();
    ws.enter_frame();
    let after_idle = ws.editor.edit.scroll_area.stored_offset();

    assert_eq!(
        after_event, after_idle,
        "scroll offset shifted on the idle frame after reveal-driven height change",
    );
}

#[test]
fn harness_smoke() {
    let mut ws = TestEditor::new("hello world");
    ws.enter_frame();
    assert_eq!(ws.get_text(), "hello world");
}

/// Regression: a link-title fetch completing must invalidate cached
/// heights. Empty-text links display the resolved title (or the raw URL
/// if the title's still loading); a long URL → short title flips wrap
/// rows, so the cached height becomes wrong if the previews' seq isn't stamped.
#[test]
fn layout_cache_consistent_under_link_title() {
    const EPS: f32 = 0.5;
    // Long URL ensures URL display wraps to multiple rows; short title
    // collapses to one row, making the height delta visible.
    let url = "https://x.test/very/long/path/that/should/wrap/across/multiple/rows/in/the/editor/viewport";
    let doc = format!("[]({url})\n");
    let mut ws = TestEditor::new(&doc);
    ws.enter_frame();

    ws.editor
        .edit
        .renderer
        .previews
        .insert(url, crate::link_preview::LinkMeta { title: "ok".into(), ..Default::default() });
    ws.enter_frame();

    let arena = Arena::new();
    let root = ws.editor.edit.renderer.reparse(&arena);
    let nodes: Vec<_> = root.descendants().collect();
    let snapshot: Vec<_> = nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            ws.editor
                .edit
                .renderer
                .get_cached_node_height(n)
                .map(|h| (i, h))
        })
        .collect();
    ws.editor
        .edit
        .renderer
        .layout_cache
        .height
        .borrow_mut()
        .clear();
    for (i, cached) in snapshot {
        let fresh = ws.editor.edit.renderer.height(nodes[i]);
        assert!(
            (cached - fresh).abs() <= EPS,
            "cached {} != fresh {} for node[{}]",
            cached,
            fresh,
            i,
        );
    }
}

/// Regression: completing an embed load must invalidate cached image
/// heights. With `embeds_seq` correctly stamped, the height cache picks
/// up the new image dims on the next read; without it, layout reuses
/// the placeholder height.
#[test]
fn layout_cache_consistent_under_embed() {
    const EPS: f32 = 0.5;
    let lb = super::harness::in_memory_core();
    let (mut ws, embeds) =
        TestEditor::with_test_embeds(lb, "![alt](https://x.test/i.png)\n\nafter\n");
    ws.enter_frame();

    embeds.complete("https://x.test/i.png", egui::Vec2::new(300.0, 500.0));
    ws.enter_frame();

    let arena = Arena::new();
    let root = ws.editor.edit.renderer.reparse(&arena);
    let nodes: Vec<_> = root.descendants().collect();
    let snapshot: Vec<_> = nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            ws.editor
                .edit
                .renderer
                .get_cached_node_height(n)
                .map(|h| (i, h))
        })
        .collect();
    ws.editor
        .edit
        .renderer
        .layout_cache
        .height
        .borrow_mut()
        .clear();
    for (i, cached) in snapshot {
        let fresh = ws.editor.edit.renderer.height(nodes[i]);
        assert!(
            (cached - fresh).abs() <= EPS,
            "cached {} != fresh {} for node[{}]",
            cached,
            fresh,
            i,
        );
    }
}

/// Regression: cursor entering a fenced code block flips its reveal
/// state, growing its height. Cached height must reflect the new state
/// rather than returning the pre-reveal value via a stale stamp.
#[test]
fn layout_cache_consistent_under_reveal() {
    const EPS: f32 = 0.5;
    let doc = "para\n\n```\nline\nline\nline\n```\n\npara\n";
    let mut ws = TestEditor::new(doc);

    // Cursor outside the code block.
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(0)),
            end: Location::Grapheme(Grapheme(0)),
        },
    });
    ws.enter_frame();

    // Cursor inside the code block — flips its reveal.
    let cb_inside = doc.find("line").unwrap() + 2;
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(cb_inside)),
            end: Location::Grapheme(Grapheme(cb_inside)),
        },
    });
    ws.enter_frame();

    let arena = Arena::new();
    let root = ws.editor.edit.renderer.reparse(&arena);
    let nodes: Vec<_> = root.descendants().collect();
    let snapshot: Vec<_> = nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            ws.editor
                .edit
                .renderer
                .get_cached_node_height(n)
                .map(|h| (i, h))
        })
        .collect();
    ws.editor
        .edit
        .renderer
        .layout_cache
        .height
        .borrow_mut()
        .clear();
    for (i, cached) in snapshot {
        let fresh = ws.editor.edit.renderer.height(nodes[i]);
        assert!(
            (cached - fresh).abs() <= EPS,
            "cached height {} != fresh {} for node[{}]",
            cached,
            fresh,
            i,
        );
    }
}

/// Regression: tapping the unfold button on a deeply nested list with
/// the cursor offscreen below the fold used to "scroll to the bottom"
/// of the doc. Mechanism: removing the fold tag (a Replace) OT-shifts
/// the cursor's numeric offset; the editor mistook that for a user
/// cursor move and triggered scroll-to-cursor, pulling the viewport
/// toward the (offscreen) cursor near the doc end. Reproducer is the
/// real-world doc shape that surfaced the bug.
#[test]
fn fold_toggle_does_not_jump_scroll_regression() {
    use super::super::scroll_content::DocScrollContent;
    use crate::widgets::affine_scroll::Action;
    let doc = "* asdf\n  * asdf\n  * asdf\n  * asdf\n    * asdf\n      * asdf\n        * asdf\n      * asdf\n        * asdf\n          * asdf\n          * asdf\n        * asdf\n          * asdf\n            * asdf\n          * asdf\n* asdf\n    * asdf\n      * asdf\n          * asdf\n        * asdf\n      * asdf\n        * asdf\n        * asdf\n    * asdf<!-- {\"fold\":true} -->\n      * asdf\n        * asdf\n      * asdf\n    * asdf<!-- {\"fold\":true} -->\n      * asdf\n          * asdf\n            * asdf\n            * asdf\n        * asdf\n      * asdf\n      * asdf\n  * asdf<!-- {\"fold\":true} -->\n    * asdf\n      * asdf\n        * asdf\n      * asdf\n        * asdf\n          * asdf\n          * asdf\n        * asdf\n          * asdf\n            * asdf\n          * asdf\n    * asdf\n    * asdf\n      * asdf\n          * asdf\n        * asdf\n      * asdf\n        * asdf\n        * asdf\n    * asdf\n      * asdf\n        * asdf\n      * asdf\n    * asdf\n      * asdf\n          * asdf\n            * asdf\n            * asdf\n        * asdf\n      * asdf\n      * asdf\n      * asdf\n";
    let fold_tag = "<!-- {\"fold\":true} -->";
    let first_tag = doc.find(fold_tag).unwrap();
    let target =
        first_tag + fold_tag.len() + doc[first_tag + fold_tag.len()..].find(fold_tag).unwrap();

    let mut ws = TestEditor::new(doc);
    ws.editor.edit.renderer.touch_mode = true;
    ws.enter_frame();

    let cursor_pos = doc.len() - 5;
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(cursor_pos)),
            end: Location::Grapheme(Grapheme(cursor_pos)),
        },
    });
    ws.enter_frame();
    ws.enter_frame();

    // Scroll back toward the middle so the cursor is offscreen below.
    {
        let arena = Arena::new();
        let root = ws.editor.edit.renderer.reparse(&arena);
        let content = DocScrollContent::for_frame(
            &ws.editor.edit.renderer,
            root,
            ws.editor.edit.scroll_area.state.viewport_height,
        );
        ws.editor
            .edit
            .scroll_area
            .state
            .handle(&content, Action::ScrollByPixels(-800.0));
    }
    ws.enter_frame();
    let before = ws.editor.edit.scroll_area.stored_offset();

    // Unfold by removing the fold tag — same shape as `apply_fold`'s
    // unfold path (no cursor adjustment).
    ws.push(Event::Replace {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(target)),
            end: Location::Grapheme(Grapheme(target + fold_tag.len())),
        },
        text: "".to_string(),
        advance_cursor: false,
    });
    ws.enter_frame();
    ws.enter_frame();
    let after = ws.editor.edit.scroll_area.stored_offset();

    assert_eq!(before, after, "unfold tap moved scroll: before={:?}, after={:?}", before, after,);
}

/// Every cursor offset renders, even in a deeply-nested list whose
/// continuation line's indentation is redistributed across gutter columns.
/// A column interior is reachable only by keyboard and reveals the node
/// that *owns* that source (the outermost item, whose raw render covers the
/// offset) — not the inner level whose visual column it is.
#[test]
fn cursor_renders_deep_nested_continuation() {
    let md = "a\n* a\n  * a\n    * a\n      b\n";
    let mut ws = TestEditor::new(md);
    ws.enter_frame();
    let last = ws
        .editor
        .edit
        .renderer
        .buffer
        .current
        .segs
        .last_cursor_position();
    let mut invisible = Vec::new();
    for o in 0..=last.0 {
        let g = Grapheme(o);
        ws.push(Event::Select {
            region: Region::BetweenLocations {
                start: Location::Grapheme(g),
                end: Location::Grapheme(g),
            },
        });
        ws.enter_frame();
        if ws.editor.edit.cursor_line(g).is_none() {
            invisible.push(o);
        }
    }
    assert!(invisible.is_empty(), "invisible cursor offsets: {invisible:?}");
}

/// A trailing whitespace-only line is reachable. Such a line gets absorbed
/// into the outer list item's sourcepos (past all its child blocks) and
/// renders via post-spacing, which strips it as the item's indentation
/// prefix. Without a gutter fragment for that prefix the cursor there has
/// no on-screen representation.
#[test]
fn cursor_renders_trailing_whitespace_line() {
    for md in ["a\n ", "a\n* a\n  * a\n    * a\n      b\n "] {
        let mut ws = TestEditor::new(md);
        ws.enter_frame();
        let last = ws
            .editor
            .edit
            .renderer
            .buffer
            .current
            .segs
            .last_cursor_position();
        let mut invisible = Vec::new();
        for o in 0..=last.0 {
            let g = Grapheme(o);
            ws.push(Event::Select {
                region: Region::BetweenLocations {
                    start: Location::Grapheme(g),
                    end: Location::Grapheme(g),
                },
            });
            ws.enter_frame();
            if ws.editor.edit.cursor_line(g).is_none() {
                invisible.push(o);
            }
        }
        assert!(invisible.is_empty(), "md={md:?}: invisible cursor offsets: {invisible:?}");
    }
}

/// cmd+left/right treat the syntax|text boundary (text start) as an interior
/// stop on a prefixed line. cmd+left walks content start → text start → source
/// line start; cmd+right walks source line start → text start → row end. The
/// outer endpoints are idempotent.
#[test]
fn cmd_line_jump_gutter() {
    // `  * abc` → source line start 4, text start 8, row end 11;
    //            indent col (4,6), marker col (6,8), content (8,11).
    let mut ws = TestEditor::new("* a\n  * abc\n");
    ws.enter_frame();

    let jump = |ws: &mut TestEditor, from: usize, backwards: bool| -> usize {
        ws.push(Event::Select {
            region: Region::BetweenLocations {
                start: Location::Grapheme(Grapheme(from)),
                end: Location::Grapheme(Grapheme(from)),
            },
        });
        ws.enter_frame();
        ws.push(Event::Select {
            region: Region::ToAdvance {
                advance: Advance::To(Bound::Line),
                backwards,
                extend_selection: false,
            },
        });
        ws.enter_frame();
        ws.editor.edit.renderer.buffer.current.selection.1.0
    };

    // cmd+left: content → text start → source line start
    assert_eq!(jump(&mut ws, 9, true), 8, "content cmd+left → text start");
    assert_eq!(jump(&mut ws, 8, true), 4, "text start cmd+left → source line start");
    assert_eq!(jump(&mut ws, 4, true), 4, "cmd+left idempotent at source line start");

    // cmd+right: source line start → text start → row end
    assert_eq!(jump(&mut ws, 4, false), 8, "source line start cmd+right → text start");
    assert_eq!(jump(&mut ws, 8, false), 11, "text start cmd+right → wrap row end");
    assert_eq!(jump(&mut ws, 11, false), 11, "cmd+right idempotent at wrap row end");

    // a cursor mid-gutter resolves to the same two stops
    assert_eq!(jump(&mut ws, 6, true), 4, "gutter cmd+left → source line start");
    assert_eq!(jump(&mut ws, 6, false), 8, "gutter cmd+right → text start");
}

/// Gutter prefix units (markers, per-level indentation) are words, so word
/// navigation and double-click treat each as a unit rather than splitting a
/// marker into `*` + ` ` or dropping the indentation.
#[test]
fn gutter_columns_are_words() {
    let mut ws = TestEditor::new("* a\n");
    ws.enter_frame();
    assert!(
        ws.editor
            .edit
            .renderer
            .bounds
            .words
            .contains(&(Grapheme(0), Grapheme(2))),
        "marker should be a word: {:?}",
        ws.editor.edit.renderer.bounds.words
    );

    // Nested: `  * a` → indentation column (6,8) and marker column (8,10).
    let mut ws = TestEditor::new("a\n* a\n  * a\n");
    ws.enter_frame();
    let words = &ws.editor.edit.renderer.bounds.words;
    assert!(words.contains(&(Grapheme(6), Grapheme(8))), "indent column not a word: {words:?}");
    assert!(words.contains(&(Grapheme(8), Grapheme(10))), "marker column not a word: {words:?}");
}

/// Dragging across a bullet marker selects the whole marker and the
/// selection is visibly highlighted. Two regressions guarded here:
/// (1) the moving end resolved the gutter fragment to its range start,
/// collapsing a marker-only drag to an empty selection; (2) `fragment_x`
/// mis-snapped a marker whose range doesn't start at offset 0, so its
/// highlight rect had zero width. The marker sits on the second line so
/// its range starts past 0 (the case (2) missed).
#[test]
fn drag_across_marker_selects_it() {
    let mut ws = TestEditor::new("a\n* a\n");
    ws.enter_frame();
    let edit = &mut ws.editor.edit;

    // `* ` on line 2 spans graphemes 2..4 (after `a\n`).
    let marker_range = (Grapheme(2), Grapheme(4));
    let marker = edit
        .renderer
        .fragments
        .iter()
        .find(|f| f.source_range == marker_range)
        .expect("marker gutter fragment")
        .rect;

    // Drag from the gutter's left edge to its right edge.
    let y = marker.center().y;
    let sel = edit.region_to_range(Region::BetweenLocations {
        start: Location::Pos(egui::Pos2::new(marker.min.x + 1.0, y)),
        end: Location::Pos(egui::Pos2::new(marker.max.x - 1.0, y)),
    });
    assert_eq!(sel, marker_range, "drag should select the whole marker");

    let rects = edit.range_rects(sel);
    assert!(!rects.is_empty(), "marker selection must be visible");
    let widest = rects.iter().map(|r| r.width()).fold(0.0_f32, f32::max);
    assert!(widest > marker.width() * 0.5, "marker highlight too narrow: {widest}");
}

/// Revealing a container's prefix swaps its gutter decoration for the raw
/// marker in the same column; the content stays formatted. So the block's
/// height — and the y of everything below it — must be identical revealed
/// or not. A heading inside the quote makes any height regression large
/// and obvious, and would also expose a stale cached height across the
/// reveal flip.
#[test]
fn reveal_change_layout_consistent() {
    let doc = "> # heading inside block quote\n\nfollowing paragraph.\n";
    let mut ws = TestEditor::new(doc);

    let following = doc.find("following").unwrap();

    // (heading content top y, trailing paragraph top y) with the cursor at
    // `cursor`. Source offset 4 starts the heading text (after `> # `) and 32
    // starts "following paragraph"; both render the same whether or not the
    // `>` prefix is revealed, so both y's must be reveal-invariant.
    let layout = |ws: &mut TestEditor, cursor: usize| -> (f32, f32) {
        ws.push(Event::Select {
            region: Region::BetweenLocations {
                start: Location::Grapheme(Grapheme(cursor)),
                end: Location::Grapheme(Grapheme(cursor)),
            },
        });
        ws.enter_frame();
        let fragments = &ws.editor.edit.renderer.fragments;
        let top_of = |offset: usize| {
            fragments
                .iter()
                .find(|f| f.source_range.0.0 == offset)
                .unwrap_or_else(|| panic!("no fragment starting at offset {offset}"))
                .rect
                .min
                .y
        };
        (top_of(4), top_of(32))
    };

    // Cursor outside the quote reveals nothing. Offset 1 sits strictly
    // inside the `> ` marker (between `>` and the space) — the interior
    // position that reveals the blockquote syntax.
    let (heading_plain, following_plain) = layout(&mut ws, following);
    let (heading_revealed, following_revealed) = layout(&mut ws, 1);

    assert!(
        (heading_revealed - heading_plain).abs() < 0.5,
        "revealing the prefix moved the heading: {heading_plain:.1} -> {heading_revealed:.1}"
    );
    assert!(
        (following_revealed - following_plain).abs() < 0.5,
        "revealing the prefix moved the trailing paragraph: \
         {following_plain:.1} -> {following_revealed:.1}"
    );
}

/// A revealed marker is right-aligned to its column's content edge by the
/// laid-out marker width. Using the layout's available width (≫ the marker)
/// instead pushes it far off the left edge, so the marker vanishes even
/// though its fragments still exist. Asserts the marker renders on-screen,
/// just left of the content.
#[test]
fn revealed_marker_on_screen() {
    let mut ws = TestEditor::new("12. item\n");
    ws.enter_frame();

    // Offset 2 sits strictly inside the `12. ` marker, revealing it.
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(2)),
            end: Location::Grapheme(Grapheme(2)),
        },
    });
    ws.enter_frame();

    let fragments = &ws.editor.edit.renderer.fragments;
    let marker = fragments
        .iter()
        .find(|f| f.source_range.0.0 == 0)
        .expect("revealed marker fragment");
    let content = fragments
        .iter()
        .find(|f| f.source_range.0.0 == 4)
        .expect("content fragment");

    assert!(marker.rect.left() >= 0.0, "marker off the left edge: left={}", marker.rect.left());
    assert!(
        marker.rect.right() <= content.rect.left() + 0.5,
        "marker overlaps content: marker right={} content left={}",
        marker.rect.right(),
        content.rect.left(),
    );
}

/// A cursor in a container's leading indentation must not reveal its
/// marker — only a cursor in the marker itself reveals. Here the inner
/// item's line begins with the outer item's continuation indentation; a
/// cursor there must not reveal the outer marker (on the line above).
#[test]
fn indentation_cursor_does_not_reveal_marker() {
    let mut ws = TestEditor::new("- a\n  - b\n");
    ws.enter_frame();

    // Offset 5 is interior to the two-space indentation on line 2 (the
    // outer item's continuation prefix), not any marker.
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(5)),
            end: Location::Grapheme(Grapheme(5)),
        },
    });
    ws.enter_frame();

    // The outer marker (offset 0) stays a decoration spacer, not raw glyphs.
    let marker = ws
        .editor
        .edit
        .renderer
        .fragments
        .iter()
        .find(|f| f.source_range.0.0 == 0)
        .expect("outer marker fragment");
    assert!(
        matches!(marker.content, FragmentContent::Spacer),
        "cursor in indentation revealed the marker"
    );
}

/// Async image loads must update `size()` atomically with their `seq`
/// bump. The bug pattern: `seq` bumps when the worker completes, but
/// `size()` reads from a `dims` map that's only populated by `show()`
/// running with the loaded state. So the frame after the bump sees
/// the cache cleared but `size()` still returns the placeholder,
/// populates the height cache from placeholder dims, and the next
/// frames are stuck with that stale value while `show()` paints with
/// the real dims.
///
/// Asserts cached `height(image_paragraph)` matches a freshly-recomputed
/// height after the editor has had two frames to settle past load
/// completion.
#[test]
fn image_load_layout_consistent() {
    use std::sync::{Arc, RwLock};

    use egui::{Color32, ColorImage, ImageData, TextureOptions};
    use lb_rs::Uuid;

    use crate::file_cache::FileCache;
    use crate::resolvers::image_embed::ImageEmbedResolver;
    use crate::widgets::image_cache::{ImageCache, ImageKey};
    use crate::workspace::WsPersistentStore;

    let lb = super::harness::in_memory_core();
    let ctx = crate::tab::markdown_editor::test_egui_ctx();
    let client = super::super::HttpClient::default();
    let files = Arc::new(RwLock::new(FileCache::empty()));
    let persistence = WsPersistentStore::new(false, std::path::PathBuf::new(), false);

    let image_cache =
        ImageCache::new(ctx.clone(), client, lb.clone(), files.clone(), persistence.clone());
    let image_cache_handle = image_cache.clone();

    let file_id = Uuid::new_v4();
    let embed = Box::new(ImageEmbedResolver::new(image_cache, file_id));

    // Wide image: 1600×100 → very short rendered height when fitted to
    // the editor's content width. Placeholder is 200×200 → much taller.
    // The delta makes a stale cache obviously wrong.
    let url = "test://wide.png";
    let editor = super::super::Editor::new(
        &format!("![image]({url})\n\nfollowing\n"),
        file_id,
        None,
        super::super::MdResources {
            previews: crate::link_preview::LinkPreviews::new(
                ctx.clone(),
                Default::default(),
                persistence.clone(),
            ),
            ctx: ctx.clone(),
            core: lb,
            persistence,
            link_resolver: Box::new(()),
            embeds: embed,
            files,
        },
        super::super::MdConfig { readonly: false, ext: "md".to_string() },
    );
    let mut ws = TestEditor::from_editor(editor);

    // Allocate a fake texture and seed the cache with a `Loaded`
    // pointing at it — equivalent to a worker thread completing.
    let texture_id = {
        let pixels = vec![Color32::WHITE; 1600 * 100];
        let image = ImageData::Color(Arc::new(ColorImage::new([1600, 100], pixels)));
        let tex_mgr = ctx.tex_manager();
        let id = tex_mgr
            .write()
            .alloc("test_image".into(), image, TextureOptions::default());
        id
    };
    image_cache_handle.complete_load(&ImageKey::Web(url.into()), Ok(texture_id));

    // Two frames: first triggers `embeds_updated` and clears the cache;
    // the second renders against the (potentially stale) populated cache.
    ws.enter_frame();
    ws.enter_frame();

    let arena = Arena::new();
    let root = ws.editor.edit.renderer.reparse(&arena);
    let image_paragraph = root.children().next().expect("image paragraph");
    let cached_height = ws.editor.edit.renderer.height(image_paragraph);
    ws.editor
        .edit
        .renderer
        .layout_cache
        .height
        .borrow_mut()
        .clear();
    let fresh_height = ws.editor.edit.renderer.height(image_paragraph);

    assert!(
        (cached_height - fresh_height).abs() < 1.0,
        "image paragraph height stale after load: cached={cached_height} fresh={fresh_height}"
    );
}

#[test]
fn shift_tab_innermost_nested_list_one_level() {
    let doc = "- a\n  - b\n    - c\n";
    let mut ws = TestEditor::new(doc);
    ws.enter_frame();

    // Cursor on the innermost item's content ("c" is at offset 16).
    let cursor = Grapheme(16);
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(cursor),
            end: Location::Grapheme(cursor),
        },
    });
    ws.enter_frame();

    ws.push(Event::Indent { deindent: true });
    ws.enter_frame();

    let after = ws.get_text().to_string();
    assert_eq!(after, "- a\n  - b\n  - c\n", "expected one level out (`  - c`); got:\n{after:?}",);
}

/// Regression tests for the user-reported "tab on item N causes item
/// N+1 to look de-indented" scenarios. Both fail under the old
/// grapheme-based `has_prefix_on_first_selected_line` check; both
/// must be no-ops with the structural ancestor check.
#[test]
fn indent_no_op_when_already_inside_prior_container() {
    let cases: &[(&str, &str, usize)] = &[
        // 4-deep nested list, cursor on the 3rd row. Indenting it
        // would make the 4th row appear to deindent (was nested in
        // 3rd, now sibling).
        ("4-deep, cursor on 3rd row", "* a\n  * b\n    * c\n      * d\n", 12),
        // Two siblings at over-indented level (col 6) inside a level-1
        // item. The first sibling has no previous sibling at its
        // level, so tab should be a no-op.
        ("two siblings at col 6, cursor on first", "* a\n  * b\n      * c\n      * d\n", 12),
    ];
    for (desc, input, cursor_offset) in cases {
        let mut ws = TestEditor::new(input);
        ws.enter_frame();
        let cursor = Grapheme(*cursor_offset);
        ws.push(Event::Select {
            region: Region::BetweenLocations {
                start: Location::Grapheme(cursor),
                end: Location::Grapheme(cursor),
            },
        });
        ws.enter_frame();
        ws.push(Event::Indent { deindent: false });
        ws.enter_frame();
        let after = ws.get_text().to_string();
        assert_eq!(
            &after, input,
            "case {desc:?}: expected no-op but got mutation:\n  before: {input:?}\n  after:  {after:?}",
        );
    }
}

/// Regression: toggling list style on an empty list-item line (e.g.
/// `* ` then Cmd+Shift+9) used to insert a second marker on top of
/// the existing one, producing `* * [ ] `. The fallback in
/// `toggle_style` now strips an existing item marker first when the
/// target style is a list.
#[test]
fn toggle_list_style_on_empty_item_switches() {
    use crate::tab::markdown_editor::input::Bound;
    use comrak::nodes::{ListType, NodeList, NodeValue};

    let to_task = || Event::ToggleStyle {
        region: Region::Bound { bound: Bound::Paragraph, backwards: false },
        style: NodeValue::List(NodeList {
            list_type: ListType::Bullet,
            is_task_list: true,
            ..Default::default()
        }),
    };
    let to_ordered = || Event::ToggleStyle {
        region: Region::Bound { bound: Bound::Paragraph, backwards: false },
        style: NodeValue::List(NodeList { list_type: ListType::Ordered, ..Default::default() }),
    };

    // (description, input, cursor, event, expected_text, expected_cursor)
    let cases: &[(&str, &str, usize, Event, &str, usize)] = &[
        ("empty bullet → task", "* ", 2, to_task(), "* [ ] ", 6),
        ("empty bullet → ordered", "* ", 2, to_ordered(), "1. ", 3),
        ("non-empty bullet → task", "* a", 3, to_task(), "* [ ] a", 7),
        ("empty ordered → task", "1. ", 3, to_task(), "* [ ] ", 6),
    ];
    for (desc, input, cursor, ev, expected_text, expected_cursor) in cases {
        let mut ws = TestEditor::new(input);
        ws.enter_frame();
        ws.push(Event::Select {
            region: Region::BetweenLocations {
                start: Location::Grapheme(Grapheme(*cursor)),
                end: Location::Grapheme(Grapheme(*cursor)),
            },
        });
        ws.enter_frame();
        ws.push(ev.clone());
        ws.enter_frame();
        let got_text = ws.get_text().to_string();
        let got_sel = ws.editor.edit.renderer.buffer.current.selection;
        assert_eq!(
            got_text, *expected_text,
            "case {desc:?}: text input={input:?} got={got_text:?} expected={expected_text:?}",
        );
        assert_eq!(
            got_sel,
            (Grapheme(*expected_cursor), Grapheme(*expected_cursor)),
            "case {desc:?}: cursor expected={expected_cursor} got={got_sel:?}",
        );
    }
}

/// Regression: toggling a block style inside a container of another kind
/// used to strip that container's marker and put the new one in its place
/// (`> quoted` + bullet → `* quoted`). Only a container of the toggled
/// style's kind gives up its prefix; otherwise the new marker nests.
#[test]
fn toggle_block_style_nests_inside_other_containers() {
    use comrak::nodes::{ListType, NodeList, NodeValue};

    let bullet = || Event::ToggleStyle {
        region: Region::Selection,
        style: NodeValue::List(NodeList { list_type: ListType::Bullet, ..Default::default() }),
    };
    let task = || Event::ToggleStyle {
        region: Region::Selection,
        style: NodeValue::List(NodeList {
            list_type: ListType::Bullet,
            is_task_list: true,
            ..Default::default()
        }),
    };
    let quote = || Event::ToggleStyle { region: Region::Selection, style: NodeValue::BlockQuote };

    // (description, input, cursor, event, expected_text)
    let cases: &[(&str, &str, usize, Event, &str)] = &[
        ("bullet inside quote", "> quoted\n", 4, bullet(), "> * quoted\n"),
        ("bullet inside two-line quote", "> one\n> two\n", 3, bullet(), "> * one\n> two\n"),
        ("quote inside bullet", "- item\n", 3, quote(), "- > item\n"),
        ("quote inside empty bullet", "- \n", 2, quote(), "- > \n"),
        ("bullet inside empty quote", "> \n", 2, bullet(), "> * \n"),
        ("unapply quote around a bullet", "> - item\n", 5, quote(), "- item\n"),
        ("unapply bullet inside quote", "> - item\n", 5, bullet(), "> item\n"),
        ("type change across a quote", "- > quoted\n", 5, task(), "* [ ] > quoted\n"),
        ("quote on a blank line between items", "- a\n\n- b\n", 4, quote(), "- a\n> \n- b\n"),
        ("unapply bullet at its marker", "- a\n", 0, bullet(), "a\n"),
        ("unapply quote at a later marker", "> a\n>\n> b\n", 6, quote(), "a\n\nb\n"),
    ];
    for (desc, input, cursor, ev, expected) in cases {
        let mut ws = TestEditor::new(input);
        ws.enter_frame();
        ws.push(Event::Select {
            region: Region::BetweenLocations {
                start: Location::Grapheme(Grapheme(*cursor)),
                end: Location::Grapheme(Grapheme(*cursor)),
            },
        });
        ws.enter_frame();
        ws.push(ev.clone());
        ws.enter_frame();
        assert_eq!(ws.get_text(), *expected, "case {desc:?}");
    }
}

/// Regression: changing the list type of a *nested* item used to read
/// the wrong list. `unapply_block` walked the whole ancestor chain, so a
/// nested task item under a bullet list matched the outer bullet list and
/// the toggle removed the inner item's marker instead of converting it.
/// It must stop at the nearest enclosing list (the inner task list) and,
/// since that's a different type, perform a type change.
#[test]
fn toggle_bullet_on_nested_task_item_changes_type() {
    use comrak::nodes::{ListType, NodeList, NodeValue};

    let to_bullet = Event::ToggleStyle {
        region: Region::Selection,
        style: NodeValue::List(NodeList {
            list_type: ListType::Bullet,
            is_task_list: false,
            ..Default::default()
        }),
    };

    let doc = "* x\n  * [x] y";
    let mut ws = TestEditor::new(doc);
    ws.enter_frame();
    // cursor inside "y"
    let cursor = Grapheme(13);
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(cursor),
            end: Location::Grapheme(cursor),
        },
    });
    ws.enter_frame();
    ws.push(to_bullet);
    ws.enter_frame();
    assert_eq!(ws.get_text(), "* x\n  * y");
}

/// Regression for the user-reported "shift-tab then tab needs many
/// undos with cursor-only steps". With per-frame undo units, the two
/// commands are independent: one undo restores the post-shift-tab
/// state; another restores the original.
#[test]
fn shift_tab_then_tab_undoes_in_two_steps() {
    let doc = "* a\n  * b\n    * c\n    * d\n      * e\n";
    let mut ws = TestEditor::new(doc);
    ws.enter_frame();
    let cursor = Grapheme(8);
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(cursor),
            end: Location::Grapheme(cursor),
        },
    });
    ws.enter_frame();
    ws.push(Event::Indent { deindent: true });
    ws.enter_frame();
    let post_shift_tab = ws.get_text().to_string();
    ws.push(Event::Indent { deindent: false });
    ws.enter_frame();
    // Tab no longer reverses shift-tab (deindent drags children,
    // indent doesn't); the point here is undo *granularity*.
    ws.push(Event::Undo);
    ws.enter_frame();
    assert_eq!(ws.get_text(), post_shift_tab);
    ws.push(Event::Undo);
    ws.enter_frame();
    assert_eq!(ws.get_text(), doc);
}

/// Repeated shift-tab on a parent item must not orphan its
/// descendants — the user-reported "deindent the parent twice and
/// the deepest line stops being a list item" bug. After each
/// deindent, every line that was a list item should still be one.
/// Repeated shift-tab on a parent item drags its descendants along —
/// the reported "deindent twice and the deepest line becomes orphaned
/// at over-indent" bug. Without the cascade, line 3 would stay at
/// col 6 after line 2 reaches col 0.
#[test]
fn shift_tab_repeated_preserves_descendants() {
    let mut ws = TestEditor::new("* a\n  * b\n    * c\n      * d\n");
    ws.enter_frame();
    let cursor = Grapheme(10); // line 2 ("    * c")
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(cursor),
            end: Location::Grapheme(cursor),
        },
    });
    ws.enter_frame();
    for _ in 0..2 {
        ws.push(Event::Indent { deindent: true });
        ws.enter_frame();
    }
    assert_eq!(ws.get_text(), "* a\n  * b\n* c\n  * d\n");
}

/// Shift-tab on a top-level container (no outer container of the
/// same kind to escape into) is a no-op — for bq/alert just as for
/// items. The bq case used to demote `> quote` to a paragraph.
#[test]
fn shift_tab_top_level_container_is_noop() {
    let cases: &[(&str, &str, usize)] = &[
        // (description, input, cursor_offset)
        ("top-level item", "* a\n", 2),
        ("top-level bq", "> quote\n", 4),
        ("top-level bq, no space marker", ">quote\n", 3),
        // Multi-line top-level bq, cursor on continuation — also
        // a no-op since the bq has no outer bq to escape to.
        ("multi-line top-level bq", "> foo\n> bar\n", 9),
    ];
    for (desc, input, cursor_offset) in cases {
        let mut ws = TestEditor::new(input);
        ws.enter_frame();
        let cursor = Grapheme(*cursor_offset);
        ws.push(Event::Select {
            region: Region::BetweenLocations {
                start: Location::Grapheme(cursor),
                end: Location::Grapheme(cursor),
            },
        });
        ws.enter_frame();
        ws.push(Event::Indent { deindent: true });
        ws.enter_frame();
        let after = ws.get_text().to_string();
        assert_eq!(
            &after, input,
            "case {desc:?}: expected no-op but got mutation:\n  before: {input:?}\n  after:  {after:?}",
        );
    }
}

/// Tab on a parent indents only that line. Its tight child is not
/// dragged along — it keeps its absolute indentation and re-parents
/// to a sibling (`target parent` becomes a child of `anchor`;
/// `slack child` becomes its sibling under `anchor`). This is the
/// promote-don't-cascade behavior; the deindent direction still
/// cascades (see `shift_tab_repeated_preserves_descendants`).
#[test]
fn tab_promotes_target_child_becomes_sibling() {
    let mut ws = TestEditor::new("- anchor\n- target parent\n  - slack child\n");
    ws.enter_frame();
    let cursor = Grapheme(11); // line 1 ("- target parent")
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(cursor),
            end: Location::Grapheme(cursor),
        },
    });
    ws.enter_frame();
    ws.push(Event::Indent { deindent: false });
    ws.enter_frame();
    assert_eq!(ws.get_text(), "- anchor\n  - target parent\n  - slack child\n");
}

/// `      * c` is 4+ cols past `* b`'s content column, so comrak
/// parses it as an indented code block, not a child list item. With
/// no list child to align to, indent falls back to one unit and the
/// code-block line is untouched.
#[test]
fn tab_indent_no_list_child_uses_one_unit() {
    let mut ws = TestEditor::new("* a\n* b\n      * c\n");
    ws.enter_frame();
    let cursor = Grapheme(5); // line 1 ("* b")
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(cursor),
            end: Location::Grapheme(cursor),
        },
    });
    ws.enter_frame();
    ws.push(Event::Indent { deindent: false });
    ws.enter_frame();
    assert_eq!(ws.get_text(), "* a\n  * b\n      * c\n");
}

/// User-reported: indenting `child four` (which has an over-indented
/// child `asdf` at col 4) must align it to col 4, not +2 — otherwise
/// `asdf` stays its child and is promoted to level 3. After the fix
/// `child four` and `asdf` are both level-2 siblings under `bullet
/// parent`; `asdf`'s level is unchanged.
#[test]
fn tab_indents_parent_to_child_keeps_child_level() {
    let mut ws = TestEditor::new("- bullet parent\n- child four\n    - asdf\n");
    ws.enter_frame();
    let cursor = Grapheme(18); // line 1 ("- child four")
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(cursor),
            end: Location::Grapheme(cursor),
        },
    });
    ws.enter_frame();
    ws.push(Event::Indent { deindent: false });
    ws.enter_frame();
    assert_eq!(ws.get_text(), "- bullet parent\n    - child four\n    - asdf\n");
}

/// Regression: Enter on an empty `> ` line of a quote inside a list item
/// used to insert a bare newline, leaving a stray `>` (comrak ends the
/// item before the content-less quote line, so the line looked like it
/// was outside every container). It closes the quote like it does at the
/// top level, keeping the item's indentation.
#[test]
fn newline_closes_empty_quote_inside_item() {
    let cases: &[(&str, &str)] = &[
        ("- item\n  > quoted\n  > \n", "- item\n  > quoted\n  \n"),
        ("- [x] b\n\n  para\n\n  > quoted\n  > \n", "- [x] b\n\n  para\n\n  > quoted\n  \n"),
        ("- a\n  - b\n    > q\n    > \n", "- a\n  - b\n    > q\n    \n"),
    ];
    for (input, expected) in cases {
        let mut ws = TestEditor::new(input);
        ws.enter_frame();
        let cursor = Grapheme(input.chars().count() - 1); // end of the empty quote line
        ws.push(Event::Select {
            region: Region::BetweenLocations {
                start: Location::Grapheme(cursor),
                end: Location::Grapheme(cursor),
            },
        });
        ws.enter_frame();
        ws.push(Event::Newline { shift: false });
        ws.enter_frame();
        assert_eq!(ws.get_text(), *expected, "input {input:?}");
    }
}

/// Newline at the end of a nested list item must start the sibling at
/// the prior item's actual source indentation, not a shallower depth
/// reconstructed from ancestor marker widths.
#[test]
fn newline_preserves_nested_item_indentation() {
    let mut ws = TestEditor::new("- a\n    - b\n");
    ws.enter_frame();
    let cursor = Grapheme(11); // end of "    - b"
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(cursor),
            end: Location::Grapheme(cursor),
        },
    });
    ws.enter_frame();
    ws.push(Event::Newline { shift: false });
    ws.enter_frame();
    assert_eq!(ws.get_text(), "- a\n    - b\n    - \n");
}

/// Shift-tab on an over-indented nested item pops it fully out one
/// level (to its parent's column), not just by the marker width. The
/// user-reported bug: `child indented four` (col 4 under a col-0
/// parent whose content starts at col 2) only dropped to col 2,
/// staying nested and re-parsing the following sibling as its child.
/// It must reach col 0. (`asdf` then nests under the outdented item —
/// standard markdown for a following line indented past it — but is
/// no longer pushed a level deeper.)
#[test]
fn shift_tab_pops_overindented_item_full_level() {
    let mut ws = TestEditor::new("- bullet parent\n    - child indented four\n    - asdf\n");
    ws.enter_frame();
    let cursor = Grapheme(22); // line 1 ("    - child indented four")
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(cursor),
            end: Location::Grapheme(cursor),
        },
    });
    ws.enter_frame();
    ws.push(Event::Indent { deindent: true });
    ws.enter_frame();
    assert_eq!(ws.get_text(), "- bullet parent\n- child indented four\n    - asdf\n");
}

/// Multi-line shift-tab: selecting a range that spans a parent and
/// some of its descendants should still produce a coherent result.
/// The cascade dedup makes already-shifted descendants no-op so they
/// don't double-deindent.
#[test]
fn multi_line_shift_tab_preserves_structure() {
    // Select lines 1-2 ("  * b" through "    * c") and shift-tab.
    // Each gets one level off; descendant cascade applies once per
    // unique line.
    let mut ws = TestEditor::new("* a\n  * b\n    * c\n");
    ws.enter_frame();
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(4)),
            end: Location::Grapheme(Grapheme(15)),
        },
    });
    ws.enter_frame();
    ws.push(Event::Indent { deindent: true });
    ws.enter_frame();
    assert_eq!(ws.get_text(), "* a\n* b\n  * c\n");
}

/// Hand-crafted shift-tab cases for container types whose nesting
/// semantics don't fit the generator's "uniform 2-col-per-level"
/// shape: task items (whose `[ ]` is content not marker per comrak,
/// and whose `extension_own_prefix` subtracts 4), blockquotes (whose
/// marker is non-whitespace), and alerts (blockquote-shaped).
#[test]
fn shift_tab_mixed_container_cases() {
    let cases: &[(&str, &str, usize, &str)] = &[
        // (description, input, cursor_offset, expected_output)
        //
        // Each shift-tab removes ONE level of nesting: items/task
        // items drop to the escaped parent's own column (one padding
        // level when minimally indented; the full over-indent when
        // not), blockquotes/alerts drop one marker. Tab indent gets
        // expanded to spaces as a side effect of the col-precise
        // rewrite.
        //
        // ─── plain items + task items ──────────────────────────────
        ("item containing task item", "- a\n  - [ ] b\n", 13, "- a\n- [ ] b\n"),
        ("task item containing item", "- [ ] a\n  - b\n", 13, "- [ ] a\n- b\n"),
        // Tab-indented task item nested in plain item — the tab is
        // one level of nesting under `a`; shift-tab pops it fully out
        // to `a`'s column (col 0), same as the 2-space case above.
        ("tab-indented task item under item", "- a\n\t- [ ] b\n", 11, "- a\n- [ ] b\n"),
        //
        // ─── ordered lists (3-col padding for `1. `) ───────────────
        ("ordered nested in plain", "- a\n  1. b\n", 9, "- a\n1. b\n"),
        ("plain nested in ordered", "1. a\n   - b\n", 10, "1. a\n- b\n"),
        ("two-deep ordered", "1. a\n   1. b\n", 11, "1. a\n1. b\n"),
        //
        // ─── numbered task items (`1. [ ]`) ────────────────────────
        ("plain nested in numbered task", "1. [ ] a\n   - b\n", 14, "1. [ ] a\n- b\n"),
        //
        // ─── blockquotes / alerts ──────────────────────────────────
        // Nested bq/alert deindent strips one marker level (the
        // innermost `>`/`> `). Top-level bq is no-op — covered in
        // `shift_tab_top_level_container_is_noop`.
        ("nested blockquote", "> > foo\n", 5, "> foo\n"),
        ("triple blockquote", "> > > foo\n", 7, "> > foo\n"),
        // Bq inside an item: the bq has no outer bq, the item is
        // top-level, so shift-tab is a no-op.
        ("item containing blockquote", "- > foo\n", 5, "- > foo\n"),
        // Mixed-spacing nested bq — outer bq's marker is `>` (no
        // following space), inner bq's marker is `> ` (with space).
        // Removing the inner marker leaves outer intact.
        ("nested bq mixed spacing", ">> foo\n", 4, ">foo\n"),
        // Both bq markers use `>` (no space).
        ("nested bq both no space", ">>foo\n", 3, ">foo\n"),
        // Top-level alert: body line shift-tab is a no-op (alert
        // has no outer bq/alert to escape into).
        ("alert body", "> [!NOTE]\n> body\n", 14, "> [!NOTE]\n> body\n"),
        //
        // ─── no-ops ────────────────────────────────────────────────
        ("top-level item", "- a\n", 2, "- a\n"),
    ];
    for (desc, input, cursor_offset, expected) in cases {
        let mut ws = TestEditor::new(input);
        ws.enter_frame();
        let cursor = Grapheme(*cursor_offset);
        ws.push(Event::Select {
            region: Region::BetweenLocations {
                start: Location::Grapheme(cursor),
                end: Location::Grapheme(cursor),
            },
        });
        ws.enter_frame();
        ws.push(Event::Indent { deindent: true });
        ws.enter_frame();
        let after = ws.get_text().to_string();
        assert_eq!(
            &after, expected,
            "case {desc:?}: input={input:?} cursor={cursor_offset} got={after:?} expected={expected:?}",
        );
    }
}

#[test]
fn find_esc_closes_widget() {
    use super::harness::key_press;

    let mut ws = TestEditor::new("alpha beta alpha gamma");
    let find_id = ws.editor.find.id;

    // open find like the toolbar does, then settle a couple frames so the
    // search field actually holds focus with its steady-state lock filter.
    ws.editor.find.open_requested = true;
    ws.enter_frame();
    ws.editor.find.term = Some("alpha".to_string());
    ws.enter_frame_with_input(vec![]);
    ws.enter_frame_with_input(vec![]);

    assert!(ws.editor.find.term.is_some(), "find open before esc");
    let focused = ws.has_focus(find_id);

    // Reproduce the real-app state: the search field's GlyphonTextEdit leaves
    // its focus-lock filter at `escape: false`, so egui's begin_pass surrenders
    // focus on the Esc press before `Find::show` runs (#4646).
    ws.editor.edit.renderer.ctx.memory_mut(|m| {
        m.set_focus_lock_filter(
            find_id,
            egui::EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: false,
                escape: false,
            },
        );
    });

    ws.enter_frame_with_input(key_press(egui::Key::Escape, egui::Modifiers::NONE));

    assert!(
        ws.editor.find.term.is_none(),
        "esc should close find (search field focused before esc = {focused})",
    );
}

/// The chat connect step's masked key field: a standalone `MdEdit` with
/// Masked plain source on a single line must produce glyph fragments (the `*`s)
/// on one unwrapped row, scrolled so a cursor at the end of an overlong key
/// stays inside the rect.
#[test]
fn masked_plaintext_mdedit_renders_glyphs() {
    use crate::tab::markdown_editor::MdEdit;
    use crate::theme::palette_v2::{Mode, Theme, ThemeExt as _};

    let ctx = crate::tab::markdown_editor::test_egui_ctx();
    let mut edit = MdEdit::empty(ctx.clone());
    edit.renderer.kind = Syntax::Plain;
    edit.renderer.view = View::Source;
    edit.renderer.mask = true;
    edit.renderer.single_line = true;
    assert_ne!(edit.renderer.kind, Syntax::Markdown, "a key never takes markdown edits");
    // Long enough that a 300px field must overflow (~8px/char mono).
    let key = "sk-test-".repeat(16);
    edit.set_text(&key);

    let rect = egui::Rect::from_min_size(egui::pos2(100., 100.), egui::vec2(300., 30.));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(800., 600.));
    let frame = |edit: &mut MdEdit| {
        ctx.run_pass(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            ctx.set_lb_theme(Theme::default(Mode::Dark));
            crate::register_font_system(ctx);
            ctx.root_ui(|ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    edit.show(ui, rect, egui::Id::unique("key_field"));
                })
            });
        })
        .textures_delta
        .clear();
    };
    frame(&mut edit);

    let glyph_frags: Vec<_> = edit
        .renderer
        .fragments
        .iter()
        .filter(|f| matches!(f.content, FragmentContent::Glyphs { .. }))
        .collect();
    assert!(!glyph_frags.is_empty(), "masked field produced no glyph fragments (invisible key)");
    // The caret must resolve against the masked layout — this is what iOS's
    // caretRect(for:) reads; None here is an invisible native cursor.
    assert!(
        edit.cursor_line(5.into()).is_some(),
        "masked field has no caret line (invisible cursor)"
    );
    // Single line: every glyph fragment on one row, none wrapped below.
    let tops: Vec<i32> = glyph_frags.iter().map(|f| f.rect.top() as i32).collect();
    assert!(tops.windows(2).all(|w| w[0] == w[1]), "single-line field wrapped: {tops:?}");

    // Cursor at the end of the overlong key → the layout scrolls left to
    // keep it in view (converges over a couple frames), and the caret lands
    // inside the rect.
    let end = edit.renderer.buffer.current.segs.last_cursor_position();
    edit.renderer.buffer.current.selection = (end, end);
    for _ in 0..3 {
        frame(&mut edit);
    }
    assert!(edit.single_line_scroll > 0.0, "overlong key did not scroll");
    let [top, _] = edit.cursor_line(end).unwrap();
    assert!(
        top.x >= rect.left() && top.x <= rect.right(),
        "caret ({}) outside field {rect:?} at scroll {}",
        top.x,
        edit.single_line_scroll
    );
}

/// The chat composer: a multi-line `MdEdit` in a height-capped rect must
/// scroll vertically to keep the cursor in view instead of clipping it
/// under the bottom edge.
#[test]
fn bounded_composer_scrolls_cursor_into_view() {
    use crate::tab::markdown_editor::MdEdit;
    use crate::theme::palette_v2::{Mode, Theme, ThemeExt as _};

    let ctx = crate::tab::markdown_editor::test_egui_ctx();
    let mut edit = MdEdit::empty(ctx.clone());
    // Enough lines that a 140px-tall composer must overflow several times over.
    let draft: String = (0..30).map(|i| format!("- line {i}\n")).collect();
    edit.set_text(&draft);

    let rect = egui::Rect::from_min_size(egui::pos2(100., 100.), egui::vec2(600., 140.));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(800., 600.));
    let frame = |edit: &mut MdEdit| {
        ctx.run_pass(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            ctx.set_lb_theme(Theme::default(Mode::Dark));
            crate::register_font_system(ctx);
            ctx.root_ui(|ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    edit.show(ui, rect, egui::Id::unique("composer"));
                })
            });
        })
        .textures_delta
        .clear();
    };

    let end = {
        frame(&mut edit);
        edit.renderer.buffer.current.segs.last_cursor_position()
    };
    edit.renderer.buffer.current.selection = (end, end);
    for _ in 0..3 {
        frame(&mut edit);
    }
    assert!(edit.overflow_scroll > 0.0, "overflowing composer did not scroll");
    // `cursor_line` pads the fragment box by row_spacing/2 per side; the
    // glyphs themselves must land inside the rect.
    let slack = edit.renderer.layout.row_spacing / 2.0 + 0.5;
    let [top, bot] = edit.cursor_line(end).unwrap();
    assert!(
        top.y >= rect.top() - slack && bot.y <= rect.bottom() + slack,
        "caret line ({}..{}) outside composer {rect:?} at scroll {}",
        top.y,
        bot.y,
        edit.overflow_scroll
    );

    // Cursor back at the top: the view follows back up.
    edit.renderer.buffer.current.selection = (0.into(), 0.into());
    for _ in 0..3 {
        frame(&mut edit);
    }
    assert_eq!(edit.overflow_scroll, 0.0, "cursor at start should scroll back to the top");
}

#[test]
fn a_box_rounded_a_hair_short_of_its_text_leaves_the_wheel_to_the_page() {
    use crate::tab::markdown_editor::MdEdit;
    use crate::theme::palette_v2::{Mode, Theme, ThemeExt as _};

    let ctx = crate::tab::markdown_editor::test_egui_ctx();
    let mut edit = MdEdit::empty(ctx.clone());
    edit.renderer.readonly = true;
    edit.set_text("one\n\ntwo\n\nthree\n");

    let width = 600.;
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(800., 600.));
    let frame = |edit: &mut MdEdit, rect: egui::Rect, events: Vec<egui::Event>| {
        let mut left = 0.;
        let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        ctx.run_pass(input, |ctx| {
            ctx.set_lb_theme(Theme::default(Mode::Dark));
            crate::register_font_system(ctx);
            ctx.root_ui(|ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    edit.show(ui, rect, egui::Id::unique("reader"));
                    left = ui.input(|i| i.smooth_scroll_delta.y);
                })
            });
        })
        .textures_delta
        .clear();
        left
    };

    let whole = egui::Rect::from_min_size(egui::pos2(100., 100.), egui::vec2(width, 400.));
    frame(&mut edit, whole, vec![]);
    let height = edit.measure_height(width);
    let rect = (0..10_000)
        .map(|n| egui::pos2(100., 100. + n as f32 * 0.013))
        .map(|min| egui::Rect::from_min_size(min, egui::vec2(width, height)))
        .find(|rect| rect.height() < height)
        .unwrap();

    let pointer = egui::Event::PointerMoved(rect.center());
    frame(&mut edit, rect, vec![pointer.clone()]);
    let wheel = |phase, delta| egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta,
        phase,
        source: egui::MouseWheelSource::Trackpad,
        modifiers: Default::default(),
    };
    let start = wheel(egui::TouchPhase::Start, egui::Vec2::ZERO);
    let up = wheel(egui::TouchPhase::Move, egui::vec2(0., 40.));
    assert_eq!(frame(&mut edit, rect, vec![pointer, start, up]), 40.);
    assert_eq!(edit.overflow_scroll, 0.);
}

/// Touch tap on a plain rendered link: selects the whole link and pops the
/// `Atom` context menu ("Open Link" / "Edit" on the platform side) instead
/// of opening the link or placing the cursor.
#[test]
fn touch_link_tap_selects_and_pops_menu() {
    use crate::tab::{ContextMenuTarget, ExtendedOutput as _};

    let mut ws = TestEditor::new("some [title](https://example.com) text\n");
    ws.editor.edit.renderer.touch_mode = true;
    // One frame to lay out with touch-mode scopes, one more because
    // interaction runs against the previous frame's fragments.
    ws.enter_frame();
    ws.enter_frame();

    let link = ((5).into(), (33).into());
    assert_eq!(&ws.editor.edit.renderer.buffer[link], "[title](https://example.com)");
    let frag = ws
        .editor
        .edit
        .renderer
        .fragments
        .iter()
        .find(|f| f.interaction.is_some() && f.source_range.start() >= link.0)
        .expect("link interaction fragment");
    let pos = frag.rect.center();

    let modifiers = egui::Modifiers::default();
    ws.enter_frame_with_input(vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers,
        },
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        },
    ]);

    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, link, "link selected");
    let menu = ws.editor.edit.renderer.ctx.pop_context_menu();
    assert!(
        matches!(menu, Some((_, ContextMenuTarget::Atom))),
        "atom context menu popped: {menu:?}"
    );
}

/// Touch tap on a collapsed inline image: selects the atom and pops the
/// `Atom` context menu — never opens the URL directly (opening moved into
/// the menu's "Open Link").
#[test]
fn touch_image_tap_selects_and_pops_menu() {
    use crate::tab::{ContextMenuTarget, ExtendedOutput as _};

    let (mut ws, _embeds) = TestEditor::with_test_embeds(
        super::harness::in_memory_core(),
        "![alt](https://example.com/i.png)\n",
    );
    ws.editor.edit.renderer.touch_mode = true;
    ws.enter_frame();
    ws.enter_frame();

    let img = ws.editor.edit.renderer.bounds.images[0];
    let frag = ws
        .editor
        .edit
        .renderer
        .fragments
        .iter()
        .find(|f| matches!(f.content, FragmentContent::Embed { .. }))
        .expect("image embed fragment");
    let pos = frag.rect.center();

    let modifiers = egui::Modifiers::default();
    ws.enter_frame_with_input(vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers,
        },
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        },
    ]);

    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, img, "image selected");
    let menu = ws.editor.edit.renderer.ctx.pop_context_menu();
    assert!(
        matches!(menu, Some((_, ContextMenuTarget::Atom))),
        "atom context menu popped: {menu:?}"
    );
}

/// Touch tap far from a formula's left edge: selects the formula and pops
/// the `Atom` menu, whose Edit puts the caret in its source.
#[test]
fn touch_math_tap_selects_and_edit_reveals() {
    use crate::tab::{ContextMenuTarget, ExtendedOutput as _};

    let mut ws = TestEditor::new("$$\\frac{a}{b} + \\frac{c}{d}$$\n");
    ws.editor.edit.renderer.touch_mode = true;
    ws.enter_frame();
    ws.enter_frame();

    let math = ws.editor.edit.renderer.bounds.math[0];
    let frag = ws
        .editor
        .edit
        .renderer
        .fragments
        .iter()
        .find(|f| matches!(f.content, FragmentContent::Embed { .. }))
        .expect("formula embed fragment");
    let pos = frag.rect.right_center() - egui::vec2(4.0, 0.0);

    let modifiers = egui::Modifiers::default();
    ws.enter_frame_with_input(vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers,
        },
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        },
    ]);

    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, math, "formula selected");
    let menu = ws.editor.edit.renderer.ctx.pop_context_menu();
    assert!(
        matches!(menu, Some((_, ContextMenuTarget::Atom))),
        "atom context menu popped: {menu:?}"
    );

    ws.push(Event::EnterAtom);
    ws.enter_frame();
    let end = math.end() - 2;
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, (end, end), "caret in source");
    assert!(ws.editor.edit.renderer.range_revealed_interior(math), "source revealed");
}

/// Display math that doesn't typeset shows its source underlined, with its
/// error below the paragraph as a diagram's shows below its source.
#[test]
fn failed_display_math_shows_its_error() {
    let height = |md: &str| {
        let mut ws = TestEditor::new(md);
        ws.enter_frame();
        ws.enter_frame();
        let r = &mut ws.editor.edit.renderer;
        assert_eq!(r.error_marks.len(), 1, "the source is underlined");
        let arena = Arena::new();
        let root = r.reparse(&arena);
        r.height(root.first_child().unwrap())
    };
    let display = height("$$\\fracc{1}{2}$$\n");
    let inline = height("x $\\fracc{1}{2}$\n");
    assert!(display > inline, "the error shows below: {display} vs {inline}");
}

/// Inline math that doesn't typeset shows its source underlined as a
/// misspelling is.
#[test]
fn failed_inline_math_is_underlined() {
    let mut ws = TestEditor::new("a $\\fracc{1}{2}$ b\n");
    ws.enter_frame();
    ws.enter_frame();
    let r = &ws.editor.edit.renderer;
    assert!(
        !r.fragments
            .iter()
            .any(|f| matches!(f.content, FragmentContent::Embed { .. })),
        "the source shows"
    );
    let marked: Vec<_> = r
        .error_marks
        .iter()
        .map(|&e| r.buffer[e].to_string())
        .collect();
    assert_eq!(marked, ["$\\fracc{1}{2}$"], "the source is underlined");
}

/// `selection_open_target` gates the platform edit menu's "Open Link" /
/// "Copy Link" — it must see wikilinks, not just links and images.
#[test]
fn selection_open_target_includes_wikilinks() {
    let mut ws = TestEditor::new("a [[todo]] wikilink\n");
    let link = ((2).into(), (10).into());
    assert_eq!(&ws.editor.edit.renderer.buffer[link], "[[todo]]");
    ws.push(Event::Select { region: link.into() });
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.selection_open_target().as_deref(), Some("todo"));
}

/// A caret bordering a collapsed embed — inline image or link preview card —
/// spans the embed's full height: it reads as one big glyph. Pins the
/// intermittent short-caret bug's fixed behavior.
#[test]
fn caret_bordering_embeds_spans_their_height() {
    use crate::link_preview::LinkMeta;

    // image: caret at the image's start spans its (test-embed 200pt) height
    let (mut ws, _embeds) = TestEditor::with_test_embeds(
        super::harness::in_memory_core(),
        "![alt](https://example.com/i.png)\n",
    );
    ws.enter_frame();
    let [top, bot] = ws.editor.edit.cursor_line((0).into()).expect("image caret");
    let row_h = ws.editor.edit.renderer.layout.row_height;
    assert!(
        bot.y - top.y > 3.0 * row_h,
        "caret bordering an image spans it: {} vs row {row_h}",
        bot.y - top.y
    );

    // card: caret at the card's start spans the card
    let mut ws = TestEditor::new("https://example.com\n");
    ws.editor.persistence.set_contact_linked_sites(true);
    ws.editor.edit.renderer.previews.insert(
        "https://example.com",
        LinkMeta {
            title: "Example Title".into(),
            description: Some(
                "A description long enough to wrap onto multiple lines of the \
                     card body, giving the card several rows of height beyond its \
                     title so the guard below holds."
                    .into(),
            ),
            ..Default::default()
        },
    );
    ws.enter_frame();
    ws.enter_frame();
    let card = ws
        .editor
        .edit
        .renderer
        .fragments
        .iter()
        .find(|f| matches!(f.content, FragmentContent::Embed { .. }))
        .expect("card embed fragment")
        .rect;
    let row_h = ws.editor.edit.renderer.layout.row_height;
    assert!(card.height() > 3.0 * row_h, "card is tall: {}", card.height());
    let [top, bot] = ws.editor.edit.cursor_line((0).into()).expect("card caret");
    assert!(
        bot.y - top.y >= card.height(),
        "caret bordering a card spans it: {} vs card {}",
        bot.y - top.y,
        card.height()
    );
}

/// Phone-mode layout (#4892): with link preview cards in the doc and the
/// keyboard up, the editor content must not outgrow its allocation — the
/// bottom toolbar is the next allocation, so any overflow pushes it off
/// screen. Swept across scroll positions.
#[test]
fn phone_toolbar_never_pushed_off_screen() {
    use std::sync::{Arc, RwLock};

    use lb_rs::Uuid;

    use crate::file_cache::FileCache;
    use crate::link_preview::LinkMeta;
    use crate::theme::palette_v2::{Mode, Theme, ThemeExt as _};

    let lb = super::harness::in_memory_core();
    let ctx = crate::tab::markdown_editor::test_egui_ctx();
    ctx.set_os(egui::os::OperatingSystem::IOS);
    ctx.set_pixels_per_point(3.0); // fractional row geometry, like a real phone

    let mut md = String::new();
    for i in 0..10 {
        md.push_str(&format!("## section {i}\n\n"));
        md.push_str(&format!("paragraph {i} with a line of text\n\nhttps://example{i}.com\n\n"));
        // mid-sentence capsule; the long seeded title wraps it across rows
        md.push_str(&format!(
            "some leading words then https://inline{i}.example.com and trailing text to wrap\n\n"
        ));
        md.push_str(&format!("![an image](https://img{i}.example.com/i.png)\n\n"));
    }

    let files = Arc::new(RwLock::new(FileCache::empty()));
    // The canary resolver allocates in `show` — the worst-case embed painter.
    let embeds = Arc::new(super::harness::TestEmbeds::default());
    let (persistence, previews) = super::harness::store_and_previews(&ctx);
    let mut editor = super::super::Editor::new(
        &md,
        Uuid::new_v4(),
        None,
        super::super::MdResources {
            ctx: ctx.clone(),
            previews,
            core: lb,
            persistence,
            link_resolver: Box::new(super::harness::TestLinks),
            embeds: Box::new(embeds.clone()),
            files,
        },
        super::super::MdConfig { readonly: false, ext: "md".into() },
    );
    assert!(editor.edit.renderer.touch_mode, "touch mode");
    assert!(editor.edit.phone_mode, "phone mode");
    for i in 0..10 {
        editor.edit.renderer.previews.insert(
            &format!("https://example{i}.com"),
            LinkMeta {
                title: format!("Example {i}"),
                description: Some(
                    "a description that adds a couple of wrapped lines to the \
                         card body so every card is several rows tall"
                        .into(),
                ),
                thumbnail_url: Some(format!("https://example{i}.com/hero.png")),
                ..Default::default()
            },
        );
        editor.edit.renderer.previews.insert(
            &format!("https://inline{i}.example.com"),
            LinkMeta {
                title: format!("a sufficiently long inline preview title number {i} that wraps"),
                favicon_url: Some(format!("https://inline{i}.example.com/favicon.ico")),
                ..Default::default()
            },
        );
        // mark every texture loaded so the canary's `show` actually runs
        for url in [
            format!("https://example{i}.com/hero.png"),
            format!("https://inline{i}.example.com/favicon.ico"),
            format!("https://img{i}.example.com/i.png"),
        ] {
            embeds.complete(&url, egui::Vec2::new(200.0, 150.0));
        }
    }
    // favicons/capsules only render with link fetching on; all metadata is
    // seeded above, so no request actually leaves the test
    editor.persistence.set_contact_linked_sites(true);
    editor.editing = true;

    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(390., 700.));
    let frames_run = std::cell::Cell::new(0u32);
    let frame = |editor: &mut super::super::Editor, events: Vec<egui::Event>| -> (f32, f32) {
        let mut content = (f32::NAN, f32::NAN);
        ctx.run_pass(
            egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
            |ctx| {
                ctx.set_lb_theme(Theme::default(Mode::Dark));
                crate::register_font_system(ctx);
                editor.focus(ctx);
                ctx.root_ui(|ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        editor.show(ui);
                        content = (ui.min_rect().max.y, ui.max_rect().max.y);
                    })
                });
            },
        )
        .textures_delta
        .clear();
        // The layout-level signal: embed painting (which runs for off-screen
        // neighbor rows) must never drag the toolbar allocation off screen.
        // The first frames lay out before fonts/virtualization settle.
        frames_run.set(frames_run.get() + 1);
        if frames_run.get() > 4 {
            let toolbar = editor.mobile_toolbar_rect.expect("toolbar allocated");
            assert!(
                toolbar.max.y <= screen.max.y + 0.5,
                "toolbar allocated off screen: {toolbar:?} (#4892)"
            );
        }
        content
    };

    for _ in 0..4 {
        frame(&mut editor, vec![]);
    }

    // Sweep scroll; every few steps park the cursor at a card boundary —
    // the reported repro is cursor-near-preview — which also runs the
    // scroll-to-cursor reveal against the caret rect.
    let card_offsets: Vec<usize> = (0..10)
        .map(|i| {
            editor
                .edit
                .renderer
                .buffer
                .current
                .text
                .find(&format!("https://example{i}.com"))
                .unwrap()
        })
        .collect();
    let pointer = screen.center();
    for step in 0..60 {
        if step % 6 == 0 {
            use crate::tab::ExtendedInput as _;
            let offset: Grapheme = card_offsets[step / 6].into();
            ctx.push_markdown_event(Event::Select {
                region: Region::BetweenLocations {
                    start: Location::Grapheme(offset),
                    end: Location::Grapheme(offset),
                },
            });
        }
        let (bottom, allowed) = frame(
            &mut editor,
            vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -40.0),
                    modifiers: Default::default(),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                },
            ],
        );
        assert!(
            bottom <= allowed + 0.5,
            "content bottom {bottom} exceeds allocation {allowed} at scroll step {step} (#4892)"
        );
    }
    // ...and back up — the reported repro is upward scroll near wrapped
    // inline previews.
    for step in 0..80 {
        if step % 8 == 0 {
            use crate::tab::ExtendedInput as _;
            let offset: Grapheme = card_offsets[step / 8].into();
            ctx.push_markdown_event(Event::Select {
                region: Region::BetweenLocations {
                    start: Location::Grapheme(offset),
                    end: Location::Grapheme(offset),
                },
            });
        }
        let (bottom, allowed) = frame(
            &mut editor,
            vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, 35.0),
                    modifiers: Default::default(),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                },
            ],
        );
        assert!(
            bottom <= allowed + 0.5,
            "content bottom {bottom} exceeds allocation {allowed} at up-scroll step {step} (#4892)"
        );
    }

    // Touch-drag scrolling exercises AffineScrollArea's touch + momentum
    // path (not the wheel path); drag in both directions with pauses so
    // momentum runs between gestures.
    for dir in [-1.0f32, 1.0] {
        for gesture in 0..6 {
            let y0 = 400.0;
            let steps = 8;
            let dy = 30.0 * dir;
            let mk = |phase: egui::TouchPhase, pos: egui::Pos2| egui::Event::Touch {
                device_id: egui::TouchDeviceId(0),
                id: egui::TouchId(gesture as u64),
                phase,
                pos,
                force: None,
            };
            let p0 = egui::Pos2::new(200.0, y0);
            frame(
                &mut editor,
                vec![
                    mk(egui::TouchPhase::Start, p0),
                    egui::Event::PointerMoved(p0),
                    egui::Event::PointerButton {
                        pos: p0,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
            );
            for i in 1..=steps {
                let p = egui::Pos2::new(200.0, y0 + dy * i as f32);
                let (bottom, allowed) = frame(
                    &mut editor,
                    vec![mk(egui::TouchPhase::Move, p), egui::Event::PointerMoved(p)],
                );
                assert!(
                    bottom <= allowed + 0.5,
                    "content bottom {bottom} exceeds allocation {allowed} mid-drag (#4892)"
                );
            }
            let p_end = egui::Pos2::new(200.0, y0 + dy * steps as f32);
            frame(
                &mut editor,
                vec![
                    mk(egui::TouchPhase::End, p_end),
                    egui::Event::PointerButton {
                        pos: p_end,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    },
                ],
            );
            // let momentum play out
            for _ in 0..10 {
                let (bottom, allowed) = frame(&mut editor, vec![]);
                assert!(
                    bottom <= allowed + 0.5,
                    "content bottom {bottom} exceeds allocation {allowed} in momentum (#4892)"
                );
            }
        }
    }
}

/// Regression for #5191: down on the last line lands at the end of the
/// document, and up on the first line lands at its start.
#[test]
fn vertical_arrow_at_doc_edge_snaps_to_edge() {
    use super::super::input::Increment;
    let arrow = |backwards: bool| Event::Select {
        region: Region::ToAdvance {
            advance: Advance::By(Increment::Lines(1)),
            backwards,
            extend_selection: false,
        },
    };
    let place = |g: usize| Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(g)),
            end: Location::Grapheme(Grapheme(g)),
        },
    };

    let doc = "first line\nsecond line\nlast line";
    let mut ws = TestEditor::new(doc);
    ws.enter_frame();

    ws.push(place(doc.len() - 4));
    ws.enter_frame();
    ws.push(arrow(false));
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection.1.0, doc.len());

    ws.push(place(4));
    ws.enter_frame();
    ws.push(arrow(true));
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection.1.0, 0);
}

/// Down with the rest of the document folded away lands at the visible
/// end (the fold's near edge), not inside the hidden contents.
#[test]
fn down_arrow_into_folded_tail_stops_at_visible_end() {
    use super::super::input::Increment;
    let down = Event::Select {
        region: Region::ToAdvance {
            advance: Advance::By(Increment::Lines(1)),
            backwards: false,
            extend_selection: false,
        },
    };
    let doc = "above\n# H1 <!-- {\"fold\":true} -->\nhidden one\nhidden two";
    let mut ws = TestEditor::new(doc);
    ws.enter_frame();
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(2)),
            end: Location::Grapheme(Grapheme(2)),
        },
    });
    ws.enter_frame();
    ws.push(down.clone());
    ws.enter_frame();
    ws.push(down);
    ws.enter_frame();
    let landed = ws.editor.edit.renderer.buffer.current.selection.1;
    let fold = &ws.editor.edit.renderer.bounds.folds[0];
    assert!(!fold.conceals(landed), "landed inside folded contents at {}", landed.0);
    assert_eq!(landed, fold.contents.start(), "doc: {doc:?}");
}

/// Clicking away mid-composition ends it with its text as typed and the
/// caret where clicked, through what fcitx5 on Wayland sends after the
/// click interrupts it: the composition again, then an empty preedit.
#[test]
fn click_away_mid_composition_keeps_its_text_and_the_click() {
    use egui::{Event as Egui, ImeEvent};
    let preedit =
        |text: &str| Egui::Ime(ImeEvent::Preedit { text: text.into(), active_range_chars: None });
    let at = |offset: usize| Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(offset)),
            end: Location::Grapheme(Grapheme(offset)),
        },
    };

    let mut ws = TestEditor::new("hello world\n");
    ws.push(at(11));
    ws.enter_frame();
    ws.enter_frame_with_input(vec![preedit("zh")]);
    ws.enter_frame_with_input(vec![preedit("zhong")]);
    assert_eq!(ws.get_text(), "hello worldzhong\n");

    ws.push(at(5));
    ws.enter_frame();
    ws.enter_frame_with_input(vec![preedit("zhong"), preedit("zhong")]);
    ws.enter_frame_with_input(vec![]);
    ws.enter_frame_with_input(vec![preedit("")]);
    ws.enter_frame_with_input(vec![]);

    let renderer = &ws.editor.edit.renderer;
    assert_eq!(ws.get_text(), "hello worldzhong\n");
    assert_eq!(renderer.buffer.current.selection, (Grapheme(5), Grapheme(5)));
    assert!(renderer.ime_marked.is_none());

    // the next composition starts at the caret
    ws.enter_frame_with_input(vec![preedit("n")]);
    assert_eq!(ws.get_text(), "hellon worldzhong\n");
}

/// What a click away abandons is ignored only until the editor gets input of
/// its own: a later composition with the same text still commits.
#[test]
fn abandoned_composition_text_commits_after_typing() {
    use egui::{Event as Egui, ImeEvent};
    let preedit =
        |text: &str| Egui::Ime(ImeEvent::Preedit { text: text.into(), active_range_chars: None });
    let at = |offset: usize| Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(offset)),
            end: Location::Grapheme(Grapheme(offset)),
        },
    };

    let mut ws = TestEditor::new("ab\n");
    ws.push(at(2));
    ws.enter_frame();
    ws.enter_frame_with_input(vec![preedit("n")]);
    ws.push(at(0));
    ws.enter_frame();
    ws.enter_frame_with_input(vec![Egui::Text("x".into())]);
    ws.enter_frame_with_input(vec![Egui::Ime(ImeEvent::Commit("n".into()))]);
    assert_eq!(ws.get_text(), "xnabn\n");
}

/// Typing under a task item keeps its checkbox's id, so a pointer resting on
/// the box keeps it hovered and its animation state through every keystroke.
#[test]
fn task_checkbox_id_survives_typing_in_its_children() {
    let doc = "- [x] done\n  - a\n";
    let at = Grapheme(doc.len() - 1);
    let mut ws = TestEditor::new(doc);
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(at),
            end: Location::Grapheme(at),
        },
    });
    ws.enter_frame();

    // the checkbox's click target on the first row
    let pointer = egui::pos2(66.0, 71.0);
    let clickable_under_pointer = |ws: &TestEditor| {
        ws.editor.edit.renderer.ctx.viewport(|v| {
            let widgets = &v.this_pass.widgets;
            let mut ids: Vec<_> = widgets
                .layers()
                .flat_map(|(_, rects)| rects)
                .filter(|w| w.sense.senses_click() && w.interact_rect.contains(pointer))
                .map(|w| w.id)
                .collect();
            ids.sort_by_key(|id| id.value());
            ids
        })
    };
    ws.enter_frame_with_input(vec![egui::Event::PointerMoved(pointer)]);
    let before = clickable_under_pointer(&ws);
    assert!(!before.is_empty());

    for typed in ["b", "c"] {
        ws.enter_frame_with_input(vec![egui::Event::Text(typed.into())]);
        assert_eq!(clickable_under_pointer(&ws), before, "after typing {typed:?}");
    }
    assert_eq!(ws.get_text(), "- [x] done\n  - abc\n");
}

/// Where a soft wrap ends one row at the offset that starts the next (a long
/// word, a hidden mark), a click past the row's end and cmd+right leave the
/// caret at the end of that row, as in Apple Notes; cmd+left from there goes
/// to the row's start, and down and up keep to the ends of rows.
#[test]
fn caret_at_soft_wrap_stays_on_its_row() {
    let select = |advance, backwards| Event::Select {
        region: Region::ToAdvance { advance, backwards, extend_selection: false },
    };
    let line = Advance::To(Bound::Line);
    let down = Advance::By(Increment::Lines(1));
    let seam_rows = |lines: &[(Grapheme, Grapheme)]| {
        lines
            .windows(2)
            .find(|w| w[0].end() == w[1].start())
            .map(|w| [w[0], w[1]])
    };
    // where the marks doc wraps depends on font metrics, so a leading word of
    // varying length shifts its wraps until one lands at a mark
    let marks =
        (0..40).map(|pad| "x".repeat(pad) + &" lorem *ipsum* dolor **sit** amet".repeat(40));
    for (doc, wraps_at_marks) in
        std::iter::once(("x".repeat(1000), false)).chain(marks.map(|doc| (doc, true)))
    {
        let mut ws = TestEditor::new(&doc);
        ws.enter_frame_unfocused();
        let lines = ws.editor.edit.renderer.bounds.wrap_lines.clone();
        let Some([row, next]) = seam_rows(&lines) else {
            assert!(wraps_at_marks, "a row sharing its end with the next row's start");
            continue;
        };
        let rect = |row: (Grapheme, Grapheme)| {
            ws.editor
                .edit
                .renderer
                .fragments
                .iter()
                .filter(|f| {
                    f.source_range.start() > row.start() && f.source_range.end() < row.end()
                })
                .fold(egui::Rect::NOTHING, |r, f| r.union(f.rect))
        };
        let (row_rect, next_rect) = (rect(row), rect(next));
        // the selection, and whether its caret is drawn at the right end of `rect`
        let caret = |ws: &TestEditor, rect: egui::Rect| {
            let selection = ws.editor.edit.renderer.buffer.current.selection;
            let [top, bottom] = ws.editor.edit.cursor_line(selection.1).unwrap();
            let at_end =
                rect.y_range().contains((top.y + bottom.y) / 2.) && top.x > rect.center().x;
            (selection, at_end)
        };

        let past_end = egui::Pos2::new(row_rect.max.x + 20., row_rect.center().y);
        ws.push(Event::Select { region: Region::Location(Location::Pos(past_end)) });
        ws.enter_frame_unfocused();
        let end = (row.end(), row.end());
        assert_eq!(caret(&ws, row_rect), (end, true), "click past the row's end in {doc:?}");

        ws.push(select(line, true));
        ws.enter_frame_unfocused();
        assert_eq!(caret(&ws, row_rect).0, (row.start(), row.start()), "cmd+left in {doc:?}");

        ws.push(select(line, false));
        ws.enter_frame_unfocused();
        assert_eq!(caret(&ws, row_rect), (end, true), "cmd+right in {doc:?}");

        ws.push(select(down, false));
        ws.enter_frame_unfocused();
        assert!(caret(&ws, next_rect).1, "down in {doc:?}");

        ws.push(select(down, true));
        ws.enter_frame_unfocused();
        assert!(caret(&ws, row_rect).1, "up in {doc:?}");
        if wraps_at_marks {
            return;
        }
    }
    panic!("no leading word makes the marks doc wrap at a mark");
}

/// From the end of a row that shares its end with the next row's start, a
/// two-line move keeps the right-hand column, and so does a line move for a
/// platform text system, whose positions carry no affinity.
#[test]
fn line_moves_from_a_soft_wrapped_row_end_keep_the_column() {
    let mut ws = TestEditor::new(&"x".repeat(400));
    ws.enter_frame_unfocused();
    let lines = ws.editor.edit.renderer.bounds.wrap_lines.clone();
    assert!(lines[..3].windows(2).all(|w| w[0].end() == w[1].start()));
    let row_rect = |ws: &TestEditor, row: (Grapheme, Grapheme)| {
        ws.editor
            .edit
            .renderer
            .fragments
            .iter()
            .filter(|f| f.source_range.start() > row.start() && f.source_range.end() < row.end())
            .fold(egui::Rect::NOTHING, |r, f| r.union(f.rect))
    };
    let drawn_at_end = |ws: &TestEditor, offset: Grapheme, row| {
        let rect = row_rect(ws, row);
        let [top, bottom] = ws.editor.edit.cursor_line(offset).unwrap();
        rect.y_range().contains((top.y + bottom.y) / 2.) && top.x > rect.center().x
    };
    let click_past_end = |ws: &mut TestEditor, row| {
        let rect = row_rect(ws, row);
        let pos = egui::Pos2::new(rect.max.x + 20., rect.center().y);
        ws.push(Event::Select { region: Region::Location(Location::Pos(pos)) });
        ws.enter_frame_unfocused();
    };

    click_past_end(&mut ws, lines[0]);
    ws.push(Event::Select {
        region: Region::ToAdvance {
            advance: Advance::By(Increment::Lines(2)),
            backwards: false,
            extend_selection: false,
        },
    });
    ws.enter_frame_unfocused();
    let caret = ws.editor.edit.renderer.buffer.current.selection.1;
    assert!(drawn_at_end(&ws, caret, lines[2]), "two lines down landed at {caret:?}");

    click_past_end(&mut ws, lines[1]);
    // the way the iOS host moves the caret: by offset alone
    let up = ws.editor.edit.lines_from(lines[1].end(), 1, true);
    let at = Location::Grapheme(up);
    ws.push(Event::Select { region: Region::BetweenLocations { start: at, end: at } });
    ws.enter_frame_unfocused();
    assert!(drawn_at_end(&ws, up, lines[0]), "a platform line up landed at {up:?}");
}

/// The first image's rect and the baseline of the first text beside it.
fn image_and_baseline(md: &str) -> (egui::Rect, f32) {
    let (mut ws, embeds) = TestEditor::with_test_embeds(super::harness::in_memory_core(), md);
    embeds.complete("https://x.test/a.png", egui::vec2(60.0, 60.0));
    ws.enter_frame();
    let fragments = &ws.editor.edit.renderer.fragments;
    let image = fragments
        .iter()
        .find(|f| matches!(f.content, FragmentContent::Embed { .. }))
        .expect("the image draws")
        .rect;
    let baseline = fragments
        .iter()
        .find_map(|f| match &f.content {
            FragmentContent::Glyphs { buffer, .. } => {
                let line_y = buffer.read().unwrap().layout_runs().next()?.line_y;
                Some(f.rect.top() + f.content_inset.top + line_y)
            }
            _ => None,
        })
        .expect("the text draws");
    (image, baseline)
}

#[test]
fn a_tall_image_stands_on_its_texts_baseline() {
    let (image, baseline) = image_and_baseline("before ![a](https://x.test/a.png) after\n");
    assert!((image.bottom() - baseline).abs() < 0.5, "{image:?} on {baseline}");
}

#[test]
fn an_image_in_a_heading_measures_against_the_headings_text() {
    // 60 tall: past two body rows, within two heading rows, so it centers
    let (image, baseline) = image_and_baseline("# before ![a](https://x.test/a.png) after\n");
    assert!(image.bottom() > baseline + 1.0, "{image:?} centers on the text about {baseline}");
}

/// Types spaces at `at` in `md`, whose image is as wide as the note allows,
/// and returns that image's rect, the note's right edge, the caret's top and
/// bottom, and the caret's top before typing.
fn spaces_typed(md: &str, at: usize) -> (egui::Rect, f32, [egui::Pos2; 2], egui::Pos2) {
    let (mut ws, embeds) = TestEditor::with_test_embeds(super::harness::in_memory_core(), md);
    embeds.complete("https://x.test/a.png", egui::vec2(4000.0, 100.0));
    let at = Location::Grapheme(Grapheme(at));
    ws.push(Event::Select { region: Region::BetweenLocations { start: at, end: at } });
    ws.enter_frame();
    let caret = |ws: &TestEditor| {
        let offset = ws.editor.edit.renderer.buffer.current.selection.1;
        ws.editor.edit.cursor_line(offset).expect("the caret draws")
    };
    let [before, _] = caret(&ws);
    let text = " ".repeat(300);
    ws.push(Event::Replace { region: Region::Selection, text, advance_cursor: true });
    ws.enter_frame();
    let image = ws
        .editor
        .edit
        .renderer
        .fragments
        .iter()
        .find(|f| matches!(f.content, FragmentContent::Embed { .. }))
        .expect("the image draws")
        .rect;
    let edge = image.left() + ws.editor.edit.renderer.width;
    (image, edge, caret(&ws), before)
}

#[test]
fn spaces_typed_at_the_end_of_a_row_hang_off_it() {
    let md = "![a](https://x.test/a.png)\n\nword\n";
    let (_, edge, [top, _], before) = spaces_typed(md, md.len() - 1);
    assert_eq!(top.y, before.y, "the spaces stay on the row they end");
    assert!(top.x <= edge + 0.5, "the caret at {top:?} stays in the note, before {edge}");
}

#[test]
fn spaces_typed_after_a_wide_image_hang_off_its_row() {
    let md = "![a](https://x.test/a.png)\n";
    let (image, edge, [top, bottom], _) = spaces_typed(md, md.len() - 1);
    assert!(top.y < image.bottom() && bottom.y > image.top(), "the caret stays beside the image");
    assert!(top.x <= edge + 0.5, "the caret at {top:?} stays in the note, before {edge}");
}

/// A click past a row's hanging spaces lands at the row's end: after the
/// spaces, before the one a wrap takes.
#[test]
fn a_click_past_hanging_spaces_lands_at_the_rows_end() {
    let spaces = " ".repeat(300);
    for (md, end) in [(format!("word{spaces}\n"), 304), (format!("word{spaces}end\n"), 303)] {
        let mut ws = TestEditor::new(&md);
        ws.enter_frame();
        let [top, bottom] = ws.editor.edit.cursor_line(Grapheme(1)).unwrap();
        let pos = egui::pos2(790.0, (top.y + bottom.y) / 2.0);
        let (button, modifiers) = (egui::PointerButton::Primary, egui::Modifiers::default());
        ws.enter_frame_with_input(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton { pos, button, pressed: true, modifiers },
            egui::Event::PointerButton { pos, button, pressed: false, modifiers },
        ]);
        let selection = ws.editor.edit.renderer.buffer.current.selection;
        assert_eq!(selection, (Grapheme(end), Grapheme(end)), "{md:?}");
        let [caret, _] = ws.editor.edit.cursor_line(selection.1).unwrap();
        assert_eq!(caret.y, top.y, "the caret stays on the clicked row");
    }
}

/// A task item's marker runs through its `]` and the spaces after it,
/// whatever list marker leads it, so its paragraph lines show only their
/// text, and its check sits inside the brackets.
#[test]
fn task_item_markers_cover_the_brackets() {
    use comrak::nodes::NodeValue;

    let docs: &[(&str, &[&str])] = &[
        ("- [ ] x\n", &["x"]),
        ("1. [ ] x\n", &["x"]),
        ("1. [ ]\n", &[]),
        ("10. [x] x\n", &["x"]),
        ("1) [ ] x\n", &["x"]),
        ("9. [ ] x\n10. [x] y\n    z\n", &["x", "y", "z"]),
        ("- a\n  1. [ ] x\n", &["a", "x"]),
        ("1. a\n   1. [ ] x\n", &["a", "x"]),
        ("1.\t[ ] x\n    y\n", &["x", "y"]),
        ("1.\n   [ ] x\n", &["x"]),
        ("> 1.\t[ ] x\n>       y\n", &["x", "y"]),
        ("- a\n  1.\t[ ] x\n        y\n", &["a", "x", "y"]),
    ];
    for &(md, paragraph_lines) in docs {
        let mut r = test_renderer(md);
        render_frame(&mut r, 800.0, None, |_| {});

        let arena = Arena::new();
        let root = r.reparse(&arena);
        let mut shown = vec![];
        for node in root.descendants() {
            match node.data.borrow().value {
                NodeValue::Paragraph => {
                    let (first, last) = r.node_lines(node);
                    for idx in first..last {
                        let line = r.bounds.source_lines[idx];
                        let item = node.parent().unwrap();
                        shown.push(r.buffer[r.line_content(item, line)].to_string());
                    }
                }
                NodeValue::TaskItem(_) => {
                    let check = r.check_offset(node);
                    assert_eq!(&r.buffer[(check - 1, check)], "[", "{md:?}");
                    assert_eq!(&r.buffer[(check + 1, check + 2)], "]", "{md:?}");
                }
                _ => {}
            }
        }
        assert_eq!(shown, paragraph_lines, "{md:?}");
    }
}

#[test]
fn unchanged_text_is_not_parsed_again() {
    let mut ws = TestEditor::new("# title\n\nbody");
    ws.enter_frame();
    let arena = Arena::new();
    let first = ws.editor.edit.renderer.reparse(&arena);
    ws.enter_frame();
    assert!(first.same_node(ws.editor.edit.renderer.reparse(&arena)));

    ws.push(Event::Replace { region: Region::Selection, text: "!".into(), advance_cursor: true });
    ws.enter_frame();
    assert!(!first.same_node(ws.editor.edit.renderer.reparse(&arena)));
    assert_eq!(first.children().count(), 2);
}

/// The edit menu's Open on a selected formula opens it in its own tab.
#[test]
fn selected_math_opens_in_a_tab() {
    use crate::tab::{Destination, ExtendedOutput as _};
    use crate::widgets::math::Formula;

    let mut ws = TestEditor::new("$$\\frac{a}{b}$$\n");
    ws.enter_frame();
    let math = ws.editor.edit.renderer.bounds.math[0];
    ws.push(Event::Select { region: math.into() });
    ws.enter_frame();
    assert!(ws.editor.edit.renderer.selection_has_diagram(), "edit menu offers Open");

    ws.push(Event::OpenDiagram);
    ws.enter_frame();
    let formula = Formula { latex: "\\frac{a}{b}".into(), display: true };
    assert_eq!(ws.editor.edit.renderer.ctx.pop_open_picture(), Some(Destination::Formula(formula)));
}

#[test]
fn only_an_editable_markdown_note_offers_a_placeholder() {
    let offered = |ws: &TestEditor| ws.editor.edit.renderer.placeholder.is_some();

    let mut ws = TestEditor::new("");
    assert!(offered(&ws));
    assert_eq!(ws.editor.edit.renderer.fragments.len(), 1);
    ws.editor.persistence.set_source(true);
    ws.enter_frame();
    assert!(offered(&ws));
    assert_eq!(ws.editor.edit.renderer.fragments.len(), 1);

    assert!(!offered(&TestEditor::file("", "txt")));
    assert!(!offered(&TestEditor::file("", "rs")));

    let mut ws = TestEditor::new("");
    ws.editor.edit.renderer.readonly = true;
    ws.enter_frame();
    assert!(!offered(&ws));

    let mut ws = TestEditor::new("");
    ws.editor.embedded = true;
    ws.enter_frame();
    assert!(!offered(&ws));

    let mut ws = TestEditor::new("");
    ws.editor.in_preview = true;
    ws.enter_frame();
    assert!(!offered(&ws));
}

/// When the host disables the editor panel behind a modal (`!ui.is_enabled()`),
/// the background editor must neither steal focus nor install a focus-lock
/// filter that traps Tab away from modal controls.
#[test]
fn disabled_background_editor_does_not_steal_focus_or_trap_tab() {
    use super::harness::key_press;
    use crate::tab::markdown_editor::Editor;

    let mut ws = TestEditor::new("hello world");
    let ctx = ws.editor.edit.renderer.ctx.clone();
    let editor_id = ws.editor.id();
    let modal_btn_a = egui::Id::unique("modal_btn_a");
    let modal_btn_b = egui::Id::unique("modal_btn_b");
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));

    // Focus the editor normally first, then surrender focus as a modal opens.
    ws.enter_frame();
    assert!(ws.has_focus(editor_id));
    ctx.memory_mut(|m| m.surrender_focus(editor_id));

    // Render the editor disabled behind a modal with two focusable controls.
    let run_disabled_frame = |editor: &mut Editor, events: Vec<egui::Event>| {
        let mut full = ctx.run_pass(
            egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
            |ctx| {
                ctx.root_ui(|ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.add_enabled_ui(false, |ui| {
                            editor.show(ui);
                        });
                    });
                });
                egui::Area::new(egui::Id::unique("test_modal"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(egui::pos2(100.0, 100.0))
                    .fade_in(false)
                    .show(ctx, |ui| {
                        let _ = ui.interact(
                            egui::Rect::from_min_size(egui::pos2(120.0, 120.0), egui::vec2(80.0, 28.0)),
                            modal_btn_a,
                            egui::Sense::click(),
                        );
                        let _ = ui.interact(
                            egui::Rect::from_min_size(egui::pos2(220.0, 120.0), egui::vec2(80.0, 28.0)),
                            modal_btn_b,
                            egui::Sense::click(),
                        );
                    });
            },
        );
        full.textures_delta.clear();
    };

    run_disabled_frame(&mut ws.editor, vec![]);
    assert!(
        !ctx.memory(|m| m.has_focus(editor_id)),
        "disabled background editor must not steal focus"
    );

    // Even if editor still held focus when disabled, it must not install a
    // focus-lock filter that traps Tab away from modal controls.
    ctx.memory_mut(|m| m.request_focus(editor_id));
    run_disabled_frame(&mut ws.editor, vec![]);
    run_disabled_frame(&mut ws.editor, key_press(egui::Key::Tab, egui::Modifiers::NONE));
    assert!(
        !ctx.memory(|m| m.has_focus(editor_id)),
        "Tab must advance focus out of a disabled background editor instead of being trapped"
    );
}

/// Option+Left / Option+Right from an active non-empty selection jumps to the
/// previous/next word boundary from the selection edge (macOS NSTextView
/// behavior), while plain Left/Right still collapses to the selection edge.
#[test]
fn option_arrow_from_active_selection_jumps_word_boundary() {
    let mut ws = TestEditor::new("one two three four");
    ws.enter_frame();

    let select = |start: usize, end: usize| Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(start)),
            end: Location::Grapheme(Grapheme(end)),
        },
    };
    let word_arrow = |backwards: bool| Event::Select {
        region: Region::ToAdvance {
            advance: Advance::Next(Bound::Word),
            backwards,
            extend_selection: false,
        },
    };
    let char_arrow = |backwards: bool| Event::Select {
        region: Region::ToAdvance {
            advance: Advance::By(Increment::Char),
            backwards,
            extend_selection: false,
        },
    };

    // Forward selection of "two" (4..7): Option+Left jumps to start of "one" (0),
    // Option+Right jumps to end of "three" (13).
    ws.push(select(4, 7));
    ws.enter_frame();
    ws.push(word_arrow(true));
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, (Grapheme(0), Grapheme(0)));

    ws.push(select(4, 7));
    ws.enter_frame();
    ws.push(word_arrow(false));
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, (Grapheme(13), Grapheme(13)));

    // Reversed selection (7..4) behaves identically from selection.start() / selection.end().
    ws.push(select(7, 4));
    ws.enter_frame();
    ws.push(word_arrow(true));
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, (Grapheme(0), Grapheme(0)));

    ws.push(select(7, 4));
    ws.enter_frame();
    ws.push(word_arrow(false));
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, (Grapheme(13), Grapheme(13)));

    // Mid-word selection "o thr" (6..11): Option+Left jumps to start of "two" (4),
    // Option+Right jumps to end of "three" (13).
    ws.push(select(6, 11));
    ws.enter_frame();
    ws.push(word_arrow(true));
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, (Grapheme(4), Grapheme(4)));

    ws.push(select(6, 11));
    ws.enter_frame();
    ws.push(word_arrow(false));
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, (Grapheme(13), Grapheme(13)));

    // Plain Left/Right still collapses to the selection edges without jumping.
    ws.push(select(4, 7));
    ws.enter_frame();
    ws.push(char_arrow(true));
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, (Grapheme(4), Grapheme(4)));

    ws.push(select(4, 7));
    ws.enter_frame();
    ws.push(char_arrow(false));
    ws.enter_frame();
    assert_eq!(ws.editor.edit.renderer.buffer.current.selection, (Grapheme(7), Grapheme(7)));
}

/// A bounded `ScrollableField` settles `overflow_scroll` before painting so the
/// caret lands inside the field rect on the very first frame (zero 1-frame lag).
#[test]
fn bounded_composer_scrolls_cursor_into_view_same_frame() {
    use crate::tab::markdown_editor::MdEdit;
    use crate::theme::palette_v2::{Mode, Theme, ThemeExt as _};

    let ctx = crate::tab::markdown_editor::test_egui_ctx();
    let mut edit = MdEdit::scrollable_field(ctx.clone(), 20.0);
    let draft: String = (0..30).map(|i| format!("- line {i}\n")).collect();
    edit.set_text(&draft);

    let rect = egui::Rect::from_min_size(egui::pos2(100., 100.), egui::vec2(600., 140.));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(800., 600.));
    let frame = |edit: &mut MdEdit| {
        ctx.run_pass(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            ctx.set_lb_theme(Theme::default(Mode::Dark));
            crate::register_font_system(ctx);
            ctx.root_ui(|ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    edit.show(ui, rect, egui::Id::unique("composer_same_frame"));
                })
            });
        })
        .textures_delta
        .clear();
    };

    let end = {
        frame(&mut edit);
        edit.renderer.buffer.current.segs.last_cursor_position()
    };

    // Move caret to end: a single frame must settle `overflow_scroll` and paint
    // the caret inside `rect` with no extra settling frame.
    edit.renderer.buffer.current.selection = (end, end);
    frame(&mut edit);
    assert!(edit.overflow_scroll > 0.0, "overflowing composer did not scroll on frame 1");
    let slack = edit.renderer.layout.row_spacing / 2.0 + 0.5;
    let [top, bot] = edit.cursor_line(end).unwrap();
    assert!(
        top.y >= rect.top() - slack && bot.y <= rect.bottom() + slack,
        "caret line ({}..{}) outside composer {rect:?} on frame 1 at scroll {}",
        top.y,
        bot.y,
        edit.overflow_scroll
    );

    // Move caret back to start: a single frame must scroll all the way back to 0.
    edit.renderer.buffer.current.selection = (0.into(), 0.into());
    frame(&mut edit);
    assert_eq!(edit.overflow_scroll, 0.0, "cursor at start should scroll back to 0 on frame 1");
}

/// `MdEdit::measure` memoizes its result on `LayoutCache` across steady frames
/// (even when `show` sets a narrower layout width in between) and invalidates
/// when width, text, or `row_height` changes.
#[test]
fn measure_memoizes_across_steady_frames_and_invalidates() {
    use crate::tab::markdown_editor::MdEdit;
    use crate::theme::palette_v2::{Mode, Theme, ThemeExt as _};

    let ctx = crate::tab::markdown_editor::test_egui_ctx();
    ctx.set_lb_theme(Theme::default(Mode::Dark));
    let mut edit = MdEdit::measured_prose(ctx);
    edit.set_text("hello world");

    let s1 = edit.measure(500.0);
    assert!(s1.x > 0.0 && s1.x < 500.0 && s1.y > 0.0);
    assert!(edit.renderer.layout_cache.measured_size.get().is_some());

    // Simulate `show()` laying out at the narrower measured width; a steady-frame
    // `measure(500.0)` must hit the cache without bumping `width_seq`.
    edit.renderer.set_width(s1.x);
    let seq_after_show = edit.renderer.width_seq;
    let s2 = edit.measure(500.0);
    assert_eq!(s2, s1);
    assert_eq!(edit.renderer.width_seq, seq_after_show, "measure() cache hit must not bump width_seq");

    // Narrower max_width invalidates and wraps taller.
    let s3 = edit.measure(40.0);
    assert!(s3.y > s1.y, "narrower max_width should wrap taller: {s3:?} vs {s1:?}");

    // Text change invalidates.
    edit.set_text("hello world\n\nsecond paragraph");
    let s4 = edit.measure(500.0);
    assert!(s4.y > s1.y, "longer text should measure taller: {s4:?} vs {s1:?}");

    // `row_height` change invalidates.
    edit.renderer.layout.row_height *= 2.0;
    let s5 = edit.measure(500.0);
    assert!(s5.y > s4.y, "larger row_height should measure taller: {s5:?} vs {s4:?}");
}
