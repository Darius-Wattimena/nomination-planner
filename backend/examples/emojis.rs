//! Draws the gamemode emojis of the Discord messages, `discord-emojis/mode_*.png`, from the website's icons
//! (`frontend/src/assets/{osu,taiko,catch,mania}.svg`): 128×128, a full grey disc (#5c5f6e) with the icon in white, scaled
//! to 0.78 of it, in the middle.
//!
//! `cargo run --example emojis` writes them; `cargo run --example emojis -- --check` only compares them with the committed
//! ones and fails when one looks different. `register-discord-commands` uploads them to a bot (src/discord/emojis.rs).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use resvg::tiny_skia::{Pixmap, PixmapPaint, PremultipliedColorU8, Transform};
use resvg::usvg;

const SIZE: u32 = 128;
const ICON_SCALE: f32 = 0.78;
const DISC: &str = "#5c5f6e";
/// How much a channel of a pixel may differ from the committed PNG, out of 255, as PNG encoders and resvg versions differ
const TOLERANCE: u8 = 8;

/// The website's icon and the emoji's name
const ICONS: [(&str, &str); 4] = [
    ("osu", "mode_osu"),
    ("taiko", "mode_taiko"),
    ("catch", "mode_catch"),
    ("mania", "mode_mania"),
];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The emoji of one icon
fn draw(svg: &[u8]) -> Result<Pixmap, String> {
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).map_err(|e| e.to_string())?;

    // The disc drawn as an SVG circle, the way resvg draws it
    let mut emoji = Pixmap::new(SIZE, SIZE).ok_or("no pixmap")?;
    let half = SIZE / 2;
    let disc = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{SIZE}" height="{SIZE}"><circle cx="{half}" cy="{half}" r="{half}" fill="{DISC}"/></svg>"##
    );
    let disc = usvg::Tree::from_str(&disc, &usvg::Options::default()).map_err(|e| e.to_string())?;
    resvg::render(&disc, Transform::identity(), &mut emoji.as_mut());

    // The icon is drawn in black, its shape is all that's needed: painted white where it covers
    let mut icon = Pixmap::new(SIZE, SIZE).ok_or("no pixmap")?;
    let size = tree.size();
    let scale = ICON_SCALE * SIZE as f32 / size.width().max(size.height());
    let offset_x = (SIZE as f32 - size.width() * scale) / 2.0;
    let offset_y = (SIZE as f32 - size.height() * scale) / 2.0;
    resvg::render(
        &tree,
        Transform::from_row(scale, 0.0, 0.0, scale, offset_x, offset_y),
        &mut icon.as_mut(),
    );
    for pixel in icon.pixels_mut() {
        let alpha = pixel.alpha();
        *pixel =
            PremultipliedColorU8::from_rgba(alpha, alpha, alpha, alpha).expect("white is valid");
    }
    emoji.draw_pixmap(
        0,
        0,
        icon.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    Ok(emoji)
}

/// The largest difference of a channel between two images of the same size, colours weighed by how much they cover
fn difference(a: &Pixmap, b: &Pixmap) -> Option<u8> {
    if a.width() != b.width() || a.height() != b.height() {
        return None;
    }
    a.data()
        .iter()
        .zip(b.data())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
}

fn main() -> ExitCode {
    let check = std::env::args().any(|arg| arg == "--check");
    let repository = repository();
    let mut ok = true;
    for (icon, name) in ICONS {
        let svg_path = repository.join(format!("frontend/src/assets/{icon}.svg"));
        let png_path = repository.join(format!("discord-emojis/{name}.png"));
        let emoji = match std::fs::read(&svg_path)
            .map_err(|e| e.to_string())
            .and_then(|svg| draw(&svg))
        {
            Ok(emoji) => emoji,
            Err(error) => {
                eprintln!("{}: {error}", svg_path.display());
                return ExitCode::FAILURE;
            }
        };
        if check {
            match Pixmap::load_png(&png_path)
                .ok()
                .and_then(|committed| difference(&committed, &emoji))
            {
                Some(found) if found <= TOLERANCE => {
                    println!("{name}.png looks the same (channels differ by at most {found})")
                }
                Some(found) => {
                    println!("{name}.png looks different (a channel differs by {found})");
                    ok = false;
                }
                None => {
                    println!("{name}.png can't be read or has another size");
                    ok = false;
                }
            }
        } else if let Err(error) = emoji.save_png(&png_path) {
            eprintln!("{}: {error}", png_path.display());
            return ExitCode::FAILURE;
        } else {
            println!("Wrote {}", png_path.display());
        }
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
