//! Cheap, deterministic caustic texture generation for the Liquid Glass
//! lyric preset. The webview only animates the finished texture with CSS;
//! the procedural interference pattern is built once in Rust and cached.
//!
//! Normal Liquid Glass samples the window directly behind the overlay. X11
//! compositors expose that window's off-screen pixmap, so the blurred colour
//! is the real background rather than a synthetic album-art tint. The image is
//! downscaled and blurred here; CSS only stretches the finished texture.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{ImageBuffer, ImageFormat, Rgba};
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Mutex, OnceLock};

const TAU: f32 = std::f32::consts::TAU;
const MAX_TEXTURE: u32 = 768;

fn wave(u: f32, v: f32, phase: f32) -> f32 {
    let warp = (TAU * (u * 3.0 + v * 2.0) + phase * 0.7).sin() * 0.55
        + (TAU * (u * 5.0 - v * 3.0) + phase * 1.3).sin() * 0.30
        + (TAU * (u * 2.0 + v * 7.0) + phase * 0.4).sin() * 0.15;
    (TAU * (u * 2.0 + v * 1.0) + warp * 1.45 + phase).sin() * 0.55
        + (TAU * (u * 3.0 - v * 2.0) + warp * 0.85 + phase * 1.7).sin() * 0.30
        + (TAU * (u * 5.0 + v * 4.0) + warp * 1.10 + phase * 0.6).sin() * 0.15
}

fn caustic_color(u: f32, v: f32, seed: u32) -> Rgba<u8> {
    let phase = (seed as f32) * 0.173;
    let field = wave(u, v, phase).abs();
    let edge = (1.0 - field).clamp(0.0, 1.0);
    // A razor-thin bright web over a wide, faint glow. The web reads as
    // light concentrated by a curved glass edge without any blur pass.
    let thin = edge.powf(9.0);
    let glow = edge.powf(2.2) * 0.10;
    let alpha = (thin * 0.72 + glow).clamp(0.0, 0.82);
    let cool = (u * 0.6 + v * 0.4).clamp(0.0, 1.0);
    let red = (196.0 + 45.0 * cool) as u8;
    let green = (226.0 + 24.0 * (1.0 - cool)) as u8;
    let blue = 255;
    Rgba([red, green, blue, (alpha * 255.0).round() as u8])
}

pub fn generate_texture(width: u32, height: u32, seed: u32) -> Vec<u8> {
    let width = width.clamp(1, MAX_TEXTURE);
    let height = height.clamp(1, MAX_TEXTURE);
    let mut image: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::new(width, height);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let u = (x as f32 + 0.5) / width as f32;
        let v = (y as f32 + 0.5) / height as f32;
        *pixel = caustic_color(u, v, seed);
    }
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, ImageFormat::Png)
        .expect("in-memory PNG encoding cannot fail");
    png.into_inner()
}

pub fn texture_data_url(width: u32, height: u32, seed: u32) -> String {
    format!(
        "data:image/png;base64,{}",
        STANDARD.encode(generate_texture(width, height, seed))
    )
}

fn cache() -> &'static Mutex<HashMap<(u32, u32, u32), String>> {
    static CACHE: OnceLock<Mutex<HashMap<(u32, u32, u32), String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[tauri::command]
pub fn liquid_glass_texture(width: u32, height: u32, seed: u32) -> Result<String, String> {
    let width = width.clamp(64, MAX_TEXTURE);
    let height = height.clamp(64, MAX_TEXTURE);
    let key = (width, height, seed);
    if let Ok(cache) = cache().lock() {
        if let Some(texture) = cache.get(&key) {
            return Ok(texture.clone());
        }
    }
    let texture = texture_data_url(width, height, seed);
    if let Ok(mut cache) = cache().lock() {
        cache.insert(key, texture.clone());
    }
    Ok(texture)
}

/// Capture the window immediately below the overlay and turn it into a small,
/// blurred PNG. KWin keeps the window's redirected pixmap, so this works even
/// while the overlay is painted above it. Non-X11 sessions return an error and
/// the webview falls back to the album-art pane.
#[tauri::command]
pub fn liquid_glass_backdrop(window: tauri::Window) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        capture_backdrop(&window)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        Err("background capture is only available on X11".into())
    }
}

#[cfg(target_os = "linux")]
fn capture_backdrop(window: &tauri::Window) -> Result<String, String> {
    use image::imageops::FilterType;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::connection::Connection;
    use x11rb::protocol::composite::ConnectionExt as _;
    use x11rb::protocol::xproto::{
        ConnectionExt as _, ImageFormat as XImageFormat, MapState, Pixmap, Window,
    };

    let handle = window
        .window_handle()
        .map_err(|error| format!("no X11 window handle: {error}"))?;
    let overlay = match handle.as_raw() {
        RawWindowHandle::Xlib(handle) => handle.window as Window,
        RawWindowHandle::Xcb(handle) => handle.window.get() as Window,
        _ => return Err("overlay is not an X11 window".into()),
    };

    let (conn, screen_num) = x11rb::connect(None).map_err(|error| error.to_string())?;
    let root = conn
        .setup()
        .roots
        .get(screen_num)
        .ok_or("no X11 screen")?
        .root;

    let overlay_origin = conn
        .translate_coordinates(overlay, root, 0, 0)
        .map_err(|error| error.to_string())?
        .reply()
        .map_err(|error| error.to_string())?;
    let (ox, oy) = (overlay_origin.dst_x as i32, overlay_origin.dst_y as i32);
    let overlay_geometry = conn
        .get_geometry(overlay)
        .map_err(|error| error.to_string())?
        .reply()
        .map_err(|error| error.to_string())?;
    let (ow, oh) = (overlay_geometry.width, overlay_geometry.height);

    let children = conn
        .query_tree(root)
        .map_err(|error| error.to_string())?
        .reply()
        .map_err(|error| error.to_string())?
        .children;
    let overlay_index = children
        .iter()
        .position(|&child| child == overlay)
        .ok_or("overlay is not in the window tree")?;

    let mut chosen = None;
    for &candidate in children[..overlay_index].iter().rev() {
        let attributes = match conn.get_window_attributes(candidate) {
            Ok(cookie) => match cookie.reply() {
                Ok(reply) => reply,
                Err(_) => continue,
            },
            Err(_) => continue,
        };
        if attributes.map_state != MapState::VIEWABLE {
            continue;
        }
        let geometry = match conn.get_geometry(candidate) {
            Ok(cookie) => match cookie.reply() {
                Ok(reply) => reply,
                Err(_) => continue,
            },
            Err(_) => continue,
        };
        if geometry.width < 8 || geometry.height < 8 {
            continue;
        }
        let origin = match conn.translate_coordinates(candidate, root, 0, 0) {
            Ok(cookie) => match cookie.reply() {
                Ok(reply) => reply,
                Err(_) => continue,
            },
            Err(_) => continue,
        };
        let (bx, by) = (origin.dst_x as i32, origin.dst_y as i32);
        if ox >= bx
            && oy >= by
            && ox + i32::from(ow) <= bx + i32::from(geometry.width)
            && oy + i32::from(oh) <= by + i32::from(geometry.height)
        {
            // The candidate fully contains the overlay area; keep the topmost
            // one, which is the window the user actually sees behind the glass.
            chosen = Some((candidate, geometry.width, geometry.height, bx, by));
            break;
        }
    }

    let (background, bg_width, bg_height, bx, by) =
        chosen.ok_or("no visible window below the overlay")?;
    let sx = (ox - bx).clamp(0, i32::from(bg_width) - 1) as i16;
    let sy = (oy - by).clamp(0, i32::from(bg_height) - 1) as i16;
    let capture_width = ow.min(bg_width.saturating_sub(sx as u16)).min(1024);
    let capture_height = oh.min(bg_height.saturating_sub(sy as u16)).min(1024);
    if capture_width < 8 || capture_height < 8 {
        return Err("background window is too small".into());
    }

    // Prefer the compositor's off-screen pixmap. A plain GetImage still works
    // on setups without Composite, although it can see occluding windows.
    let pixmap: Pixmap = conn.generate_id().map_err(|error| error.to_string())?;
    let named = conn
        .composite_name_window_pixmap(background, pixmap)
        .is_ok_and(|cookie| cookie.check().is_ok());
    let image = if named {
        let result = conn
            .get_image(
                XImageFormat::Z_PIXMAP,
                pixmap,
                sx,
                sy,
                capture_width,
                capture_height,
                !0,
            )
            .map_err(|error| error.to_string())
            .and_then(|cookie| cookie.reply().map_err(|error| error.to_string()));
        let _ = conn.free_pixmap(pixmap);
        result
    } else {
        conn.get_image(
            XImageFormat::Z_PIXMAP,
            background,
            sx,
            sy,
            capture_width,
            capture_height,
            !0,
        )
        .map_err(|error| error.to_string())
        .and_then(|cookie| cookie.reply().map_err(|error| error.to_string()))
    }
    .map_err(|error| format!("X11 background capture failed: {error}"))?;

    let width = u32::from(capture_width);
    let height = u32::from(capture_height);
    let row = (width * 4) as usize;
    if image.depth < 24 || image.data.len() < row * height as usize {
        return Err("unexpected X11 image format".into());
    }
    let mut rgba = ImageBuffer::<Rgba<u8>, Vec<u8>>::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let offset = y as usize * row + x as usize * 4;
            let pixel = &image.data[offset..offset + 4];
            rgba.put_pixel(x, y, Rgba([pixel[2], pixel[1], pixel[0], 255]));
        }
    }

    // 160 px wide is enough for a blurred backdrop; the CSS pane stretches it.
    let target_width = width.min(160);
    let target_height = ((height * target_width) / width).max(1);
    let small = image::imageops::resize(&rgba, target_width, target_height, FilterType::Triangle);
    let blurred = image::imageops::blur(&small, 2.2);
    let mut png = Cursor::new(Vec::new());
    blurred
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    Ok(format!(
        "data:image/png;base64,{}",
        STANDARD.encode(png.into_inner())
    ))
}
