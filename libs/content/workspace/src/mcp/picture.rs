use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat};
use resvg::{tiny_skia, usvg};

const PICTURE_PIXELS: f32 = 1024.0 * 1024.0;

pub fn decode(path: &str, bytes: &[u8]) -> Result<DynamicImage, String> {
    let unreadable = || format!("{path} could not be read as a picture");
    if !path.to_lowercase().ends_with(".svg") {
        return image::load_from_memory(bytes).map_err(|_| unreadable());
    }
    let tree = usvg::Tree::from_data(bytes, &Default::default()).map_err(|_| unreadable())?;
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

pub fn describe(path: &str, picture: &DynamicImage) -> String {
    format!("{path} is a picture, {} by {}.", picture.width(), picture.height())
}

pub fn encode(mut picture: DynamicImage) -> Option<(&'static str, String)> {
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
    Some((mime, STANDARD.encode(bytes.into_inner())))
}
