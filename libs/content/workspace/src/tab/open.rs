//! A tab's content, built from a bundle of resources rather than the
//! workspace, so a tab can exist without one.

use std::path::Path;
use std::sync::{Arc, RwLock};

use egui::{Context, Id};
use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::account::Account;
use lb_rs::model::file_metadata::DocumentHmac;

use crate::file_cache::{FileCache, FilesExt as _};
use crate::link_preview::LinkPreviews;
#[cfg(not(target_family = "wasm"))]
use crate::mind_map::show::MindMap;
use crate::open_guard::{NoticeKind, OpenGuard, UnsupportedFile};
use crate::resolvers::FileCacheLinkResolver;
use crate::resolvers::image_embed::ImageEmbedResolver;
use crate::resolvers::local_link::{
    LocalFileLinkResolver, is_local_image_path, is_local_markdown_path, is_local_pdf_path,
};
use crate::search::Search;
use crate::show::DocType;
use crate::space_inspector::show::SpaceInspector;
use crate::tab::image_viewer::ImageViewer;
use crate::tab::markdown_editor::{Editor as Markdown, MdConfig, MdResources};
use crate::tab::pdf_viewer::PdfViewer;
use crate::tab::svg_editor::SVGEditor;
#[cfg(not(target_family = "wasm"))]
use crate::tab::thread::Thread;
use crate::tab::{Destination, Fragment, TabContent, TabFailure};
use crate::widgets::image_cache::ImageCache;
use crate::workspace::WsPersistentStore;

/// What a tab's content is built from, for one egui context: textures are
/// allocated through the context, and the image cache and link previews
/// count their changes on it, so a bundle never feeds another context.
#[derive(Clone)]
pub struct TabResources {
    pub ctx: Context,
    pub core: Lb,
    pub files: Arc<RwLock<FileCache>>,
    pub images: ImageCache,
    pub previews: LinkPreviews,
    pub persistence: WsPersistentStore,
    pub account: Account,
    pub guard: Arc<OpenGuard>,
    /// Opens mark the guard's marker: off on a preview's own thread, where a
    /// hang can't freeze the app and a kill mustn't refuse the document.
    pub watched: bool,
}

/// Hard size cap for local text/code files loaded into a tab (32 MiB).
pub const MAX_LOCAL_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// Hard size cap for local PDF files loaded into a tab (64 MiB).
pub const MAX_LOCAL_PDF_BYTES: u64 = 64 * 1024 * 1024;

/// A document as loaded: what it's called, its version, and its bytes.
pub struct Doc {
    pub name: String,
    pub hmac: Option<DocumentHmac>,
    pub bytes: Vec<u8>,
}

/// What a region's remembered height is filed under, if it's remembered:
/// a place is, a moment isn't.
pub fn region_key(dest: &Destination, fragment: Option<&Fragment>, width: f32) -> Option<String> {
    if fragment.is_some_and(|f| !f.persists()) {
        return None;
    }
    let fragment = fragment.map(|f| serde_json::to_string(f).unwrap_or_default());
    let dest = serde_json::to_string(dest).unwrap_or_default();
    Some(format!("{dest}|{}|{}", fragment.unwrap_or_default(), width.round() as i32))
}

/// Whether `bytes` are text the editor can show and save back.
pub fn is_text(bytes: &[u8]) -> bool {
    content_inspector::inspect(bytes).is_text()
}

impl TabResources {
    /// The height `fragment`'s region had at `width` when last measured
    /// settled, so a slot lays out right before its tab loads.
    pub fn remembered_height(
        &self, dest: &Destination, fragment: Option<&Fragment>, width: f32,
    ) -> Option<f32> {
        self.persistence
            .region_height(&region_key(dest, fragment, width)?)
    }

    pub fn remember_height(
        &self, dest: &Destination, fragment: Option<&Fragment>, width: f32, height: f32,
    ) {
        if let Some(key) = region_key(dest, fragment, width) {
            self.persistence.set_region_height(key, height);
        }
    }

    /// The name the editor is picked by. The cache can trail a create or
    /// rename, so core has the last word.
    pub fn name(&self, id: Uuid) -> Option<String> {
        match self.core.get_file_by_id(id) {
            Ok(file) => Some(file.name),
            Err(_) => self
                .files
                .read()
                .unwrap()
                .get_by_id(id)
                .map(|f| f.name.clone()),
        }
    }

    /// Reads document `id` from core.
    pub fn load(&self, id: Uuid) -> Result<Doc, TabFailure> {
        let name = self.name(id).ok_or_else(|| {
            TabFailure::SimpleMisc(format!("failed to load file: {id} not found"))
        })?;
        let (hmac, bytes) = self.core.read_document_with_hmac(id)?;
        Ok(Doc { name, hmac, bytes })
    }

    /// Reads an external local file from disk off the vault.
    pub fn load_local(&self, path: &Path) -> Result<Doc, TabFailure> {
        Self::load_local_file(path)
    }

    /// Reads an external local file from the host filesystem into a [`Doc`],
    /// returning a calm [`TabFailure`] when missing, unreadable, non-regular
    /// (directory/FIFO/device), or larger than the hard size cap.
    pub fn load_local_file(path: &Path) -> Result<Doc, TabFailure> {
        #[cfg(target_family = "wasm")]
        {
            let _ = path;
            Err(TabFailure::SimpleMisc("Local files are unavailable on this platform".into()))
        }
        #[cfg(not(target_family = "wasm"))]
        {
            use std::io::Read as _;

            let max_bytes =
                if is_local_pdf_path(path) { MAX_LOCAL_PDF_BYTES } else { MAX_LOCAL_FILE_BYTES };
            let meta = std::fs::metadata(path).map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound => {
                    TabFailure::SimpleMisc(format!("File not found: {}", path.display()))
                }
                std::io::ErrorKind::PermissionDenied => {
                    TabFailure::SimpleMisc(format!("Permission denied: {}", path.display()))
                }
                _ => TabFailure::SimpleMisc(format!("Could not read {}: {err}", path.display())),
            })?;
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            if meta.is_dir() {
                return Err(TabFailure::Unsupported(UnsupportedFile {
                    title: "Can't preview this folder",
                    detail: format!("{file_name} is a folder and can't be opened as a tab."),
                    local_path: Some(path.to_path_buf()),
                    kind: NoticeKind::Folder,
                }));
            }
            if !meta.is_file() {
                return Err(TabFailure::SimpleMisc(format!(
                    "Cannot open non-regular file: {}",
                    path.display()
                )));
            }
            if meta.len() > max_bytes {
                return Err(TabFailure::Unsupported(UnsupportedFile {
                    title: "Too large to open",
                    detail: format!(
                        "This file is {}. Opening local files over {} is not supported.",
                        lb_rs::model::usage::bytes_to_human(meta.len()),
                        lb_rs::model::usage::bytes_to_human(max_bytes),
                    ),
                    local_path: Some(path.to_path_buf()),
                    kind: NoticeKind::Warning,
                }));
            }
            let file = std::fs::File::open(path).map_err(|err| {
                TabFailure::SimpleMisc(format!("Could not read {}: {err}", path.display()))
            })?;
            let fmeta = file.metadata().map_err(|err| {
                TabFailure::SimpleMisc(format!("Could not read {}: {err}", path.display()))
            })?;
            if !fmeta.is_file() {
                return Err(TabFailure::SimpleMisc(format!(
                    "Cannot open non-regular file: {}",
                    path.display()
                )));
            }
            let mut bytes = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
            file.take(max_bytes + 1)
                .read_to_end(&mut bytes)
                .map_err(|err| {
                    TabFailure::SimpleMisc(format!("Could not read {}: {err}", path.display()))
                })?;
            if bytes.len() as u64 > max_bytes {
                return Err(TabFailure::Unsupported(UnsupportedFile {
                    title: "Too large to open",
                    detail: format!(
                        "This file exceeds the {} limit for local files.",
                        lb_rs::model::usage::bytes_to_human(max_bytes),
                    ),
                    local_path: Some(path.to_path_buf()),
                    kind: NoticeKind::Warning,
                }));
            }
            Ok(Doc { name: file_name, hmac: None, bytes })
        }
    }

    /// Whether `id` opens without its bytes.
    pub fn is_image(&self, id: Uuid) -> bool {
        let files = self.files.read().unwrap();
        files
            .get_by_id(id)
            .is_some_and(|f| DocType::from_name(&f.name) == DocType::Image)
    }
}

impl TabContent {
    /// Builds the content for `dest`, its widget ids derived from `salt`.
    /// A document other than an image needs `doc`; the open guard refuses
    /// what would hang and marks the open on disk.
    pub fn open(
        dest: &Destination, doc: Option<Doc>, res: &TabResources, salt: Id, read_only: bool,
    ) -> Result<TabContent, TabFailure> {
        let id = match dest {
            Destination::File(id) => *id,
            #[cfg(not(target_family = "wasm"))]
            Destination::MindMap(_) => {
                let contact = res.persistence.get_contact_linked_sites();
                return Ok(TabContent::MindMap(MindMap::new(&res.core, contact)));
            }
            #[cfg(target_family = "wasm")]
            Destination::MindMap(_) => {
                return Err(TabFailure::SimpleMisc("Mind map is not supported here".into()));
            }
            Destination::SpaceInspector(root) => {
                let file = res.files.read().unwrap().get_by_id(*root).cloned();
                let inspector = SpaceInspector::new(&res.core, file, res.ctx.clone());
                return Ok(TabContent::SpaceInspector(inspector));
            }
            Destination::Search(state) => {
                return Ok(TabContent::Search(Search::new(&res.core, &res.ctx, state)));
            }
            Destination::Diagram(source) => {
                return Ok(TabContent::Image(ImageViewer::diagram(
                    source.clone(),
                    res.images.clone(),
                )));
            }
            Destination::Formula(formula) => {
                return Ok(TabContent::Image(ImageViewer::formula(
                    formula.clone(),
                    res.images.clone(),
                )));
            }
            Destination::LocalFile(path) => {
                return Self::open_local_file(path, doc, res, salt);
            }
        };
        if doc.is_none() && res.is_image(id) {
            return Ok(TabContent::Image(ImageViewer::new(id, res.images.clone())));
        }
        let doc = match doc {
            Some(doc) => doc,
            None => res.load(id)?,
        };
        let doc_type = DocType::from_name(&doc.name);
        let ext = doc
            .name
            .split('.')
            .next_back()
            .unwrap_or_default()
            .to_owned();
        let is_text = matches!(
            doc_type,
            DocType::PlainText | DocType::Markdown | DocType::Code | DocType::Unknown
        ) && is_text(&doc.bytes);
        let text = is_text.then_some(doc_type == DocType::Markdown);
        if let Some(refusal) = res.guard.refusal(id, &doc.bytes, text) {
            tracing::warn!(%id, ?refusal, "refusing to open");
            return Err(TabFailure::Refused(refusal));
        }

        if res.watched {
            res.guard.enter(id);
        }
        let Doc { name, hmac, bytes } = doc;
        let content = match doc_type {
            DocType::Image => Ok(TabContent::Image(ImageViewer::new(id, res.images.clone()))),
            DocType::PDF => {
                let mut pdf = PdfViewer::new(id, bytes, &res.ctx);
                pdf.salt = salt;
                pdf.link_url = res.core.get_file_link_url(id).ok();
                Ok(TabContent::Pdf(pdf))
            }
            DocType::SVG => Ok(TabContent::Svg(SVGEditor::new(
                &bytes,
                &res.ctx,
                Box::new(res.core.clone()),
                id,
                hmac,
                &res.persistence,
                read_only,
            ))),
            #[cfg(not(target_family = "wasm"))]
            DocType::Thread => {
                let mut thread = Thread::new(&bytes, id, res, read_only);
                thread.salt = salt;
                Ok(TabContent::Thread(thread))
            }
            _ if is_text => {
                let resolver = FileCacheLinkResolver::new(Arc::clone(&res.files), id)
                    .creating_notes(!read_only);
                let mut md = Markdown::new(
                    &String::from_utf8_lossy(&bytes),
                    id,
                    hmac,
                    MdResources {
                        ctx: res.ctx.clone(),
                        previews: res.previews.clone(),
                        core: res.core.clone(),
                        persistence: res.persistence.clone(),
                        link_resolver: Box::new(resolver),
                        files: Arc::clone(&res.files),
                        embeds: Box::new(ImageEmbedResolver::new(res.images.clone(), id)),
                    },
                    MdConfig { readonly: read_only, ext },
                );
                md.set_salt(salt);
                md.edit.renderer.tab_embeds.res = Some(res.clone());
                md.edit.renderer.tab_embeds.path = vec![id];
                Ok(TabContent::Markdown(md))
            }
            _ => Err(TabFailure::Unsupported(UnsupportedFile {
                title: "Can't preview this file",
                detail: format!(
                    "{name} ({}) isn't supported in Lockbook.",
                    lb_rs::model::usage::bytes_to_human(bytes.len() as u64),
                ),
                local_path: None,
                kind: NoticeKind::File,
            })),
        };
        if res.watched {
            res.guard.exit(id);
        }
        content
    }

    /// Opens an external local file read-only inside Lockbook's image, PDF, or
    /// markdown/code viewer without writing anything into vault sync.
    fn open_local_file(
        path: &Path, doc: Option<Doc>, res: &TabResources, salt: Id,
    ) -> Result<TabContent, TabFailure> {
        if is_local_image_path(path) {
            return Ok(TabContent::Image(ImageViewer::local_file(
                path.to_path_buf(),
                res.images.clone(),
            )));
        }

        let doc = match doc {
            Some(doc) => doc,
            None => res.load_local(path)?,
        };

        if is_local_pdf_path(path) {
            let mut pdf = PdfViewer::new(Uuid::nil(), doc.bytes, &res.ctx);
            pdf.salt = salt;
            return Ok(TabContent::Pdf(pdf));
        }

        if !is_text(&doc.bytes) {
            return Err(TabFailure::Unsupported(UnsupportedFile {
                title: "Can't preview this file",
                detail: format!(
                    "{} ({}) isn't supported in Lockbook.",
                    doc.name,
                    lb_rs::model::usage::bytes_to_human(doc.bytes.len() as u64),
                ),
                local_path: Some(path.to_path_buf()),
                kind: NoticeKind::File,
            }));
        }

        if let Some(refusal) =
            crate::open_guard::text_refusal(&doc.bytes, is_local_markdown_path(path))
        {
            tracing::warn!(path = %path.display(), ?refusal, "refusing to open local text file");
            return Err(TabFailure::Unsupported(UnsupportedFile {
                title: refusal.title,
                detail: refusal.detail,
                local_path: Some(path.to_path_buf()),
                kind: NoticeKind::Warning,
            }));
        }

        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let parent_dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let resolver = LocalFileLinkResolver::with_files(parent_dir, Arc::clone(&res.files));
        let mut md = Markdown::new(
            &String::from_utf8_lossy(&doc.bytes),
            Uuid::nil(),
            None,
            MdResources {
                ctx: res.ctx.clone(),
                previews: res.previews.clone(),
                core: res.core.clone(),
                persistence: res.persistence.clone(),
                link_resolver: Box::new(resolver),
                files: Arc::clone(&res.files),
                embeds: Box::new(()),
            },
            MdConfig { readonly: true, ext },
        );
        md.set_salt(salt);
        if is_local_markdown_path(path) {
            md.edit.renderer.tab_embeds.res = Some(res.clone());
        }
        Ok(TabContent::Markdown(md))
    }

    /// Takes a newer version of the document in place, keeping what's open
    /// and its unsaved edits; false when the content has to be rebuilt.
    pub fn reload(&mut self, hmac: Option<DocumentHmac>, bytes: &[u8]) -> bool {
        match self {
            TabContent::Markdown(md) => {
                md.reload(String::from_utf8_lossy(bytes).into(), hmac);
                true
            }
            TabContent::Svg(svg) => {
                svg.reload_document(String::from_utf8_lossy(bytes).as_ref(), hmac);
                true
            }
            #[cfg(not(target_family = "wasm"))]
            TabContent::Thread(thread) => {
                thread.reload(bytes);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod local_file_tab_tests {
    use super::*;
    use crate::file_cache::ResolvedLink;
    use crate::resolvers::local_link::LineRange;
    use crate::tab::markdown_editor::{Syntax, View, line_range_to_bytes};
    use crate::tab::{ContentState, Reveal, Tab, TabBacking};
    use crate::task_manager::TaskManager;
    use lb_rs::model::account::Account;

    fn test_resources() -> TabResources {
        let ctx = egui::Context::default();
        let core = crate::test_utils::in_memory_core();
        let files = Arc::new(RwLock::new(FileCache::empty()));
        let persistence = WsPersistentStore::new(false, std::path::PathBuf::new(), false);
        let http = crate::egress::http_client();
        let previews = LinkPreviews::new(ctx.clone(), http.clone(), persistence.clone());
        let images =
            ImageCache::new(ctx.clone(), http, core.clone(), Arc::clone(&files), persistence.clone());
        let guard = Arc::new(OpenGuard::new(Path::new("/tmp"), false, None));
        let account = Account::new("tester".into(), "http://localhost".into());
        TabResources {
            ctx,
            core,
            files,
            images,
            previews,
            persistence,
            account,
            guard,
            watched: false,
        }
    }

    #[test]
    fn opens_local_rs_and_md_files_into_tabs() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lb_local_file_tabs_{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();

        let rs_path = dir.join("button.rs");
        let mut rs_src = String::new();
        for i in 1..=25 {
            rs_src.push_str(&format!("// line {i}: # not a heading, *ptr not italic\n"));
        }
        std::fs::write(&rs_path, &rs_src).unwrap();

        let md_path = dir.join("AGENTS.md");
        let spec_path = dir.join("spec.md");
        std::fs::write(&md_path, "# Foundry\n\nSee [spec](./spec.md#L3-L5).\n").unwrap();
        std::fs::write(&spec_path, "# Spec\n").unwrap();

        let bin_path = dir.join("video.mp4");
        std::fs::write(&bin_path, [0u8, 0, 0, 24, b'f', b't', b'y', b'p', 0, 0]).unwrap();

        let res = test_resources();
        let tasks = TaskManager::new(res.core.clone(), res.ctx.clone());

        // 1. Open `.rs` file -> read-only source/code view (never parsed as markdown).
        let rs_dest = Destination::LocalFile(rs_path.clone());
        let rs_content = TabContent::open(&rs_dest, None, &res, Id::unique("rs"), false).unwrap();
        let mut rs_tab = Tab::new(rs_dest, ContentState::Open(rs_content), Id::unique("rs"), false);
        assert_eq!(rs_tab.id(), None);
        assert!(rs_tab.read_only);
        assert!(!rs_tab.is_dirty(&tasks));
        assert_eq!(
            rs_tab.backing,
            TabBacking::LocalFile { path: rs_path.clone(), writable: false }
        );
        {
            let md = rs_tab.markdown_mut().expect("rs opens in text/code editor");
            assert!(md.edit.renderer.readonly);
            assert_eq!(md.edit.renderer.view, View::Source);
            assert!(matches!(md.edit.renderer.kind, Syntax::Code(_)));
            assert!(md.edit.renderer.buffer.current.text.contains("# not a heading, *ptr"));

            // Verify Fragment::Lines(10..21) byte conversion and reveal.
            let bytes = line_range_to_bytes(&rs_src, 10..21).unwrap();
            let slice = &rs_src[bytes];
            assert!(slice.starts_with("// line 10:"));
            assert!(slice.contains("// line 20:"));
            assert!(!slice.contains("// line 21:"));

            md.initialized = true;
        }
        let reveal = Reveal { fragment: Some(Fragment::Lines(10..21)), flash: true };
        match &mut rs_tab.content {
            ContentState::Open(c) => assert!(c.reveal(&reveal)),
            _ => panic!("expected open rs tab"),
        }

        // 2. Open `.md` file -> read-only markdown view with LocalFileLinkResolver.
        let md_dest = Destination::LocalFile(md_path.clone());
        let md_content = TabContent::open(&md_dest, None, &res, Id::unique("md"), false).unwrap();
        let md_tab = Tab::new(md_dest, ContentState::Open(md_content), Id::unique("md"), false);
        let md = md_tab.markdown().expect("md opens in markdown editor");
        assert!(md.edit.renderer.readonly);
        assert_eq!(md.edit.renderer.kind, Syntax::Markdown);
        assert_eq!(md.edit.renderer.view, View::Rendered);
        let Some(ResolvedLink::LocalFile(target)) = md.edit.renderer.resolve_link("./spec.md#L3-L5")
        else {
            panic!("expected relative link inside local md to resolve as LocalFile");
        };
        assert_eq!(
            Path::new(&target.host_path),
            dir.join("spec.md").as_path()
        );
        assert_eq!(target.line_range, Some(LineRange { start: 3, end: Some(5) }));

        // 3. Open image path -> ImageViewer (asynchronous via ImageCache).
        let img_dest = Destination::LocalFile(dir.join("diagram.png"));
        let img_content =
            TabContent::open(&img_dest, None, &res, Id::unique("img"), false).unwrap();
        assert!(matches!(img_content, TabContent::Image(_)));

        // 4. Missing file fails calmly; directory and unsupported binary return structured
        //    empty states with the local path for "Reveal in Finder" / "Show in Explorer".
        let missing = Destination::LocalFile(dir.join("does-not-exist.rs"));
        assert!(matches!(
            TabContent::open(&missing, None, &res, Id::unique("missing"), false),
            Err(TabFailure::SimpleMisc(_))
        ));
        let dir_dest = Destination::LocalFile(dir.clone());
        match TabContent::open(&dir_dest, None, &res, Id::unique("dir"), false) {
            Err(TabFailure::Unsupported(u)) => {
                assert_eq!(u.kind, NoticeKind::Folder);
                assert_eq!(u.local_path.as_deref(), Some(dir.as_path()));
            }
            other => panic!("expected Unsupported(Folder) for dir, got {other:?}"),
        }
        let bin_dest = Destination::LocalFile(bin_path.clone());
        match TabContent::open(&bin_dest, None, &res, Id::unique("bin"), false) {
            Err(TabFailure::Unsupported(u)) => {
                assert_eq!(u.kind, NoticeKind::File);
                assert_eq!(u.title, "Can't preview this file");
                assert_eq!(u.local_path.as_deref(), Some(bin_path.as_path()));
                assert!(u.detail.contains("video.mp4"), "{}", u.detail);
            }
            other => panic!("expected Unsupported(File) for binary, got {other:?}"),
        }

        // 5. Unsupported vault binary file also returns a structured empty state without local_path.
        let vault_zip = Doc {
            name: "archive.zip".into(),
            hmac: None,
            bytes: vec![0x50, 0x4b, 0x03, 0x04, 0x00, 0x00, 0xff],
        };
        match TabContent::open(
            &Destination::File(Uuid::new_v4()),
            Some(vault_zip),
            &res,
            Id::unique("zip"),
            false,
        ) {
            Err(TabFailure::Unsupported(u)) => {
                assert_eq!(u.kind, NoticeKind::File);
                assert_eq!(u.title, "Can't preview this file");
                assert_eq!(u.local_path, None);
                assert!(u.detail.contains("archive.zip"), "{}", u.detail);
            }
            other => panic!("expected Unsupported(File) for vault zip, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_local_file_rejects_oversized_non_regular_and_open_guard_refuses_huge_text() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lb_local_file_caps_{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Oversized text/code file (> 32 MiB sparse file) returns structured Unsupported(Warning).
        let huge_txt = dir.join("huge.txt");
        let f = std::fs::File::create(&huge_txt).unwrap();
        f.set_len(MAX_LOCAL_FILE_BYTES + 1).unwrap();
        drop(f);
        let err = TabResources::load_local_file(&huge_txt)
            .err()
            .expect("oversized text file should be rejected");
        match err {
            TabFailure::Unsupported(u) => {
                assert_eq!(u.kind, NoticeKind::Warning);
                assert_eq!(u.title, "Too large to open");
                assert_eq!(u.local_path.as_deref(), Some(huge_txt.as_path()));
            }
            other => panic!("expected Unsupported(Warning), got {other:?}"),
        }

        // 2. Oversized PDF (> 64 MiB sparse file) returns structured Unsupported(Warning).
        let huge_pdf = dir.join("huge.pdf");
        let f = std::fs::File::create(&huge_pdf).unwrap();
        f.set_len(MAX_LOCAL_PDF_BYTES + 1).unwrap();
        drop(f);
        let err = TabResources::load_local_file(&huge_pdf)
            .err()
            .expect("oversized pdf should be rejected");
        match err {
            TabFailure::Unsupported(u) => {
                assert_eq!(u.kind, NoticeKind::Warning);
                assert_eq!(u.title, "Too large to open");
                assert_eq!(u.local_path.as_deref(), Some(huge_pdf.as_path()));
            }
            other => panic!("expected Unsupported(Warning), got {other:?}"),
        }

        // 3. Non-regular file (/dev/zero on Unix) is rejected immediately without hanging.
        #[cfg(unix)]
        {
            let err = TabResources::load_local_file(Path::new("/dev/zero"))
                .err()
                .expect("/dev/zero must be rejected");
            assert!(
                matches!(err, TabFailure::SimpleMisc(ref msg) if msg.contains("non-regular")),
                "{err:?}"
            );
        }

        // 4. Text file over OpenGuard's 1 MB editor threshold returns structured Unsupported(Warning).
        let big_rs = dir.join("big.rs");
        std::fs::write(&big_rs, vec![b'a'; 1_200_000]).unwrap();
        let res = test_resources();
        let dest = Destination::LocalFile(big_rs.clone());
        let err = TabContent::open(&dest, None, &res, Id::unique("big"), true)
            .expect_err("OpenGuard must refuse >1MB text file");
        match err {
            TabFailure::Unsupported(u) => {
                assert_eq!(u.kind, NoticeKind::Warning);
                assert_eq!(u.title, "Too large to open");
                assert_eq!(u.local_path.as_deref(), Some(big_rs.as_path()));
            }
            other => panic!("expected Unsupported(Warning), got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
