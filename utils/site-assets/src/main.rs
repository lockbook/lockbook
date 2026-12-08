//! Generate site images from source captures. No Python, system fonts, or external image commands.
use std::{fs, io::BufWriter, path::Path};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ExtendedColorType, RgbaImage, codecs::jpeg::JpegEncoder, imageops::FilterType};
use resvg::{tiny_skia, usvg};

const SITE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../public-site");
const FONT: &[u8] = include_bytes!("../../../clients/android/app/src/main/res/font/nunito.ttf");

fn variants(source: &Path, output: &Path, name: &str, widths: &[u32]) -> Result<()> {
    let original = image::open(source).with_context(|| format!("reading {}", source.display()))?;
    let required = *widths
        .iter()
        .max()
        .context("no responsive widths configured")?;
    ensure!(
        original.width() >= required,
        "{}: expected at least {required}px wide, got {}px; use a larger capture to match srcset",
        source.display(),
        original.width()
    );
    fs::create_dir_all(output)?;
    for &width in widths {
        let height = (f64::from(original.height()) * f64::from(width) / f64::from(original.width()))
            .round() as u32;
        let resized = original
            .resize_exact(width, height, FilterType::Lanczos3)
            .to_rgb8();
        let target = output.join(format!("{name}-{width}.webp"));
        let mut config =
            webp::WebPConfig::new().map_err(|_| anyhow::anyhow!("initializing WebP encoder"))?;
        config.quality = 86.0;
        config.method = 6;
        let encoded = webp::Encoder::from_rgb(resized.as_raw(), width, height)
            .encode_advanced(&config)
            .map_err(|error| anyhow::anyhow!("encoding {}: {error:?}", target.display()))?;
        fs::write(&target, &*encoded)?;
        println!(
            "{}: {} bytes",
            target.file_name().unwrap().to_string_lossy(),
            fs::metadata(&target)?.len()
        );
    }
    Ok(())
}

fn social_card(hero: &Path, target: &Path) -> Result<()> {
    let svg =
        include_str!("social-card.svg").replace("{{HERO_DATA}}", &STANDARD.encode(fs::read(hero)?));
    // Explicit font data makes rendering independent of fonts installed on the CI host.
    let mut options = usvg::Options::default();
    options.fontdb_mut().load_font_data(FONT.to_vec());
    let tree = usvg::Tree::from_str(&svg, &options).context("parsing social card SVG")?;
    let mut pixels = tiny_skia::Pixmap::new(1200, 630).context("allocating social card")?;
    resvg::render(&tree, tiny_skia::Transform::identity(), &mut pixels.as_mut());
    let rgb = image::DynamicImage::ImageRgba8(
        RgbaImage::from_raw(1200, 630, pixels.take()).context("reading rendered social card")?,
    )
    .to_rgb8();
    fs::create_dir_all(
        target
            .parent()
            .context("social card has no output directory")?,
    )?;
    JpegEncoder::new_with_quality(BufWriter::new(fs::File::create(target)?), 90).encode(
        rgb.as_raw(),
        1200,
        630,
        ExtendedColorType::Rgb8,
    )?;
    Ok(())
}

fn generate(site: &Path, output: &Path) -> Result<()> {
    let captures = site.join("static/android/after-hours");
    let responsive = output.join("android/responsive");
    for theme in ["light", "dark"] {
        for (name, widths) in [("hero", &[320, 640, 960][..]), ("canvas", &[400, 800, 1200][..])] {
            variants(
                &captures.join(format!("{name}-{theme}.png")),
                &responsive,
                &format!("{name}-{theme}"),
                widths,
            )?;
        }
        variants(
            &captures.join(format!("highlights-{theme}.png")),
            &responsive,
            &format!("formatting-{theme}"),
            &[320, 640],
        )?;
    }
    variants(
        &site.join("static/shots/mac-editor.png"),
        &responsive,
        "desktop",
        &[640, 1280, 1600],
    )?;
    social_card(&captures.join("hero-light.png"), &output.join("android/social-android.jpg"))?;
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let output = match args.next().as_deref() {
        None => Path::new(SITE).join("public"),
        Some(flag) if flag == "--output-root" => args
            .next()
            .map(std::path::PathBuf::from)
            .context("--output-root requires a directory")?,
        Some(_) => bail!("Usage: lb-site-assets [--output-root DIRECTORY]"),
    };
    ensure!(args.next().is_none(), "unexpected arguments");
    generate(Path::new(SITE), &output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn changed_source_replaces_all_variants_with_correct_dimensions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("canvas.png");
        let output = temp.path().join("responsive");
        for color in [Rgb([255, 0, 0]), Rgb([0, 0, 255])] {
            RgbImage::from_pixel(128, 256, color).save(&source)?;
            variants(&source, &output, "canvas-light", &[32, 64])?;
            for width in [32, 64] {
                let actual =
                    image::open(output.join(format!("canvas-light-{width}.webp")))?.to_rgb8();
                assert_eq!(actual.dimensions(), (width, width * 2));
                let actual = actual.get_pixel(0, 0);
                for channel in 0..3 {
                    assert!(actual[channel].abs_diff(color[channel]) < 10);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn small_source_fails_without_misnamed_or_upscaled_outputs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("canvas.png");
        RgbImage::new(32, 64).save(&source)?;
        let error = variants(&source, temp.path(), "canvas-light", &[32, 64]).unwrap_err();
        assert!(error.to_string().contains("expected at least 64px"));
        assert!(!temp.path().join("canvas-light-32.webp").exists());
        Ok(())
    }

    #[test]
    fn social_card_renders_text_and_capture_without_system_fonts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("hero.png");
        RgbImage::from_pixel(320, 640, Rgb([0, 0, 255])).save(&source)?;
        let target = temp.path().join("android/social-android.jpg");
        social_card(&source, &target)?;
        let card = image::open(target)?.to_rgb8();
        assert_eq!(card.dimensions(), (1200, 630));
        // The screenshot must render, rather than leaving an empty phone screen.
        assert!(card.get_pixel(950, 300)[2] > 240);
        assert!(card.get_pixel(950, 300)[0] < 10);
        // Text must have rendered using the supplied font database.
        let dark_pixels = card
            .enumerate_pixels()
            .filter(|(x, y, p)| (64..600).contains(x) && (150..310).contains(y) && p[0] < 100)
            .count();
        assert!(dark_pixels > 1000, "headline missing from social card");
        Ok(())
    }
}
