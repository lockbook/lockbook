//! The librarian: search, read, list, edit, create, move, and delete over
//! the vault, every one of them behind the territory and none of them asking.
//! A walled path reads as nonexistent; creating or moving onto one ends the
//! run instead of answering, so a name collision cannot leak a name. The
//! thread's own file reads as nonexistent too, and its path is refused.

use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat};
use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::tools::{BlockingTools, Scope, shown};
use resvg::{tiny_skia, usvg};
use serde_json::{Value, json};

use crate::tools::{ToolOutcome, Tools};
use crate::web;
use crate::wire::{Call, Media, PDF, ToolSchema};

/// The largest PDF that is sent to a model.
const PDF_MAX: usize = 8 * 1024 * 1024;
/// The size a picture is brought down to for a model: about a megapixel.
const PICTURE_PIXELS: f32 = 1024.0 * 1024.0;

type Answer = Result<String, ToolOutcome>;

pub struct VaultTools {
    lb: Lb,
    /// The document holding the thread these tools serve.
    thread: Uuid,
    tools: BlockingTools,
    /// What people said and tools returned in this thread: where an address
    /// has to have come from to be downloaded.
    given: Vec<String>,
}

impl VaultTools {
    pub fn new(lb: Lb, thread: Uuid) -> Self {
        let tools = lb.tools(Scope::default());
        Self { lb, thread, tools, given: Vec::new() }
    }

    fn rescope(&mut self, working_dir: &str) {
        let scope = Scope::new(working_dir);
        self.tools
            .set_scope(match self.lb.get_path_by_id(self.thread) {
                Ok(own) => scope.hiding(&own),
                Err(_) => scope,
            });
    }

    fn look(&self, path: &str) -> Answer {
        if path.to_lowercase().ends_with(".pdf") {
            let kb = self.pdf(path)?.len().div_ceil(1024);
            return Ok(format!("{path} is a PDF, {kb} KB."));
        }
        let picture = self.pixels(path)?;
        let (w, h) = (picture.width(), picture.height());
        Ok(format!("{path} is a picture, {w} by {h}."))
    }

    /// The PDF at `path`, if it is small enough to send whole.
    fn pdf(&self, path: &str) -> Result<Vec<u8>, String> {
        let bytes = self.tools.bytes(path)?;
        if bytes.len() > PDF_MAX {
            let mb = bytes.len() / (1024 * 1024);
            return Err(format!("{path} is {mb} MB, too large to show"));
        }
        Ok(bytes)
    }

    /// The picture at `path`, decoded; a drawing is drawn on white.
    fn pixels(&self, path: &str) -> Result<DynamicImage, String> {
        let bytes = self.tools.bytes(path)?;
        let unreadable = || format!("{path} could not be read as a picture");
        if !path.to_lowercase().ends_with(".svg") {
            return image::load_from_memory(&bytes).map_err(|_| unreadable());
        }
        let tree = usvg::Tree::from_data(&bytes, &Default::default()).map_err(|_| unreadable())?;
        let size = tree.size();
        let scale = (PICTURE_PIXELS / (size.width() * size.height()))
            .sqrt()
            .min(4.0);
        let (w, h) = ((size.width() * scale).ceil() as u32, (size.height() * scale).ceil() as u32);
        let mut pixmap = tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or_else(unreadable)?;
        pixmap.fill(tiny_skia::Color::WHITE);
        resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        let png = pixmap.encode_png().map_err(|_| unreadable())?;
        image::load_from_memory(&png).map_err(|_| unreadable())
    }

    /// An address the model composed could carry what it has read out with
    /// it, so only one that was given to it is reached.
    fn given_url(&self, args: &Value) -> Result<String, ToolOutcome> {
        let url = str_arg(args, "url");
        let bare = url.trim_end_matches('/');
        if bare.is_empty() || !self.given.iter().any(|text| text.contains(bare)) {
            return Err(ToolOutcome::err(format!(
                "{url} is not an address the user gave or a search, a page, or a note contained"
            )));
        }
        Ok(url)
    }

    /// Keeps the file at a web address: at `to` when asked, else in the
    /// thread's imports folder under the name it came with.
    fn download(&mut self, args: &Value) -> Answer {
        let url = self.given_url(args)?;
        let (name, bytes) = web::download(&url)?;
        let to = str_arg(args, "to");
        let path = match to.is_empty() {
            true => self.keep(&name, &bytes)?,
            false => self.tools.write_new(&to, &bytes)?,
        };
        Ok(format!("saved {path} ({} KB)", bytes.len().div_ceil(1024)))
    }

    /// Beside the thread, where a pasted picture goes; a taken name gets a
    /// number.
    fn keep(&mut self, name: &str, bytes: &[u8]) -> Result<String, ToolOutcome> {
        let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "bin"));
        let dir = self.tools.scope().working_dir().unwrap_or("/");
        let folder = format!("{dir}imports/");
        let taken = |path: &str| self.lb.get_by_path(path).is_ok();
        let numbered = (2..).map(|n| format!("{folder}{stem}-{n}.{ext}"));
        let mut paths = std::iter::once(format!("{folder}{name}")).chain(numbered);
        let path = paths.find(|path| !taken(path)).unwrap_or_default();
        self.tools.write_new(&path, bytes)
    }
}

impl Tools for VaultTools {
    fn schemas(&self) -> Vec<ToolSchema> {
        schemas()
    }

    fn prepare(&mut self, working_dir: &str, given: Vec<String>) {
        self.rescope(working_dir);
        self.given = given;
    }

    fn call(&mut self, call: &Call) -> ToolOutcome {
        let args = &call.args;
        let path = str_arg(args, "path");
        let answer = match call.name.as_str() {
            "download" => self.download(args),
            "read" if shown(&path) => self.look(&path),
            name => return self.tools.call(name, args),
        };
        answer.map_or_else(|refused| refused, ToolOutcome::ok)
    }

    /// Read whatever the territory is: these are the user's words to the
    /// model, not notes it found.
    fn instructions(&mut self, working_dir: &str) -> Vec<(String, String)> {
        self.rescope(working_dir);
        self.tools.instructions()
    }

    /// At most about a megapixel: as JPEG, or PNG where it has an alpha.
    fn media(&mut self, path: &str) -> Option<Media> {
        if path.to_lowercase().ends_with(".pdf") {
            let data = base64::encode(self.pdf(path).ok()?);
            return Some(Media { mime: PDF.into(), data });
        }
        let mut picture = self.pixels(path).ok()?;
        let pixels = (picture.width() * picture.height()) as f32;
        if pixels > PICTURE_PIXELS {
            let scale = (PICTURE_PIXELS / pixels).sqrt();
            let (w, h) = (picture.width() as f32 * scale, picture.height() as f32 * scale);
            picture = picture.resize(w as u32, h as u32, FilterType::Triangle);
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mime = if picture.color().has_alpha() {
            picture.write_to(&mut bytes, ImageFormat::Png).ok()?;
            "image/png"
        } else {
            let opaque = DynamicImage::ImageRgb8(picture.to_rgb8());
            opaque.write_to(&mut bytes, ImageFormat::Jpeg).ok()?;
            "image/jpeg"
        };
        Some(Media { mime: mime.into(), data: base64::encode(bytes.into_inner()) })
    }
}

fn str_arg(args: &Value, key: &str) -> String {
    args.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn schemas() -> Vec<ToolSchema> {
    let schema = |name: &str, description: &str, props: Value, required: &[&str]| ToolSchema {
        name: name.into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": props,
            "required": required,
            "additionalProperties": false,
        }),
    };
    let mut schemas = lb_rs::tools::schemas();
    schemas.push(
        schema(
            "download",
            "Save a file from the web, such as a PDF, into the vault and answer with its path. Only an address the user gave, or one a search, a page, or a note contained.",
            json!({
                "url": { "type": "string", "description": "the file's address, starting with http" },
                "to": { "type": "string", "description": "optional full path to save at, name included; the thread's imports folder otherwise" },
            }),
            &["url"],
        ),
    );
    schemas
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing asks the user for anything: the folder is the only limit.
    #[test]
    fn the_tools_on_offer() {
        let names: Vec<String> = schemas().into_iter().map(|s| s.name).collect();
        let offered = ["search", "read", "list", "edit", "create", "move", "delete", "download"];
        assert_eq!(names, offered);
    }

    #[test]
    fn schemas_are_flat_and_closed() {
        for s in schemas() {
            assert_eq!(s.parameters["additionalProperties"], false, "{}", s.name);
            assert_eq!(s.parameters["type"], "object");
        }
    }
}
