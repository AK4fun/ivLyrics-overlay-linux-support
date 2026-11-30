//! Cheap, deterministic caustic texture generation for the Liquid Glass
//! lyric preset. The webview only animates the finished texture with CSS;
//! the procedural interference pattern is built once in Rust and cached.
//!
//! Normal Liquid Glass samples the window directly behind the overlay. X11
//! compositors expose that window's off-screen pixmap, so the blurred colour
//! is the real background rather than a synthetic album-art tint. When there is
//! no window behind the overlay, KWin can provide a snapshot of the composited
//! desktop instead. The image is downscaled and blurred here; CSS only stretches
//! the finished texture.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{ImageBuffer, ImageFormat, Rgba};
use std::collections::HashMap;
use std::io::Cursor;
#[cfg(target_os = "linux")]
use std::io::Read;
#[cfg(target_os = "linux")]
use std::os::fd::{FromRawFd, OwnedFd};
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

/// Capture the composited desktop under the overlay through KWin's ScreenShot2
/// interface. This is a fallback for areas where no redirected window exists
/// (for example the desktop wallpaper). The webview only calls it while the
/// overlay is hidden, so the snapshot cannot contain the glass itself.
#[tauri::command]
pub fn liquid_glass_desktop(window: tauri::Window) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        capture_desktop(&window)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        Err("desktop capture is only available on Linux".into())
    }
}

fn encode_backdrop(rgba: &ImageBuffer<Rgba<u8>, Vec<u8>>) -> Result<String, String> {
    use image::imageops::FilterType;

    let (width, height) = rgba.dimensions();
    if width < 8 || height < 8 {
        return Err("captured background is too small".into());
    }

    // 160 px wide is enough for a blurred backdrop; the CSS pane stretches it.
    let target_width = width.min(160);
    let target_height = ((height * target_width) / width).max(1);
    let small = image::imageops::resize(rgba, target_width, target_height, FilterType::Triangle);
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

#[cfg(target_os = "linux")]
fn capture_desktop(window: &tauri::Window) -> Result<String, String> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, Window};

    // A visible overlay would become part of its own backdrop. The frontend
    // waits for the fade-out, and this check keeps that invariant native-side.
    if window.is_visible().unwrap_or(false) {
        return Err("overlay must be hidden before desktop capture".into());
    }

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
    let origin = conn
        .translate_coordinates(overlay, root, 0, 0)
        .map_err(|error| error.to_string())?
        .reply()
        .map_err(|error| error.to_string())?;
    let geometry = conn
        .get_geometry(overlay)
        .map_err(|error| error.to_string())?
        .reply()
        .map_err(|error| error.to_string())?;
    let (x, y) = (origin.dst_x as i32, origin.dst_y as i32);
    drop(conn);

    let (rgba, _, _) =
        kwin_capture_area(x, y, u32::from(geometry.width), u32::from(geometry.height))?;
    encode_backdrop(&rgba)
}

/// Capture one rectangle from KWin's ScreenShot2 D-Bus service. KWin sends a
/// raw QImage through a pipe; format 16 is RGBX8888, while formats 4/5/18 use
/// the little-endian BGRA order.
#[cfg(target_os = "linux")]
fn kwin_capture_area(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> Result<(ImageBuffer<Rgba<u8>, Vec<u8>>, u32, u32), String> {
    use std::fs::File;
    use std::sync::mpsc;
    use std::time::Duration;
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{Fd, OwnedValue};

    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(format!(
            "could not create capture pipe: {}",
            std::io::Error::last_os_error()
        ));
    }
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };

    let connection = Connection::session().map_err(|error| error.to_string())?;
    let proxy = Proxy::new(
        &connection,
        "org.kde.KWin",
        "/org/kde/KWin/ScreenShot2",
        "org.kde.KWin.ScreenShot2",
    )
    .map_err(|error| error.to_string())?;

    // Drain the pipe while KWin is still inside CaptureArea. A full-screen
    // snapshot can exceed the pipe buffer, and waiting for the D-Bus reply
    // before reading would deadlock both sides.
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut file = File::from(read_fd);
        let mut data = Vec::new();
        let result = file.read_to_end(&mut data).map(|_| data);
        let _ = sender.send(result);
    });

    let options: HashMap<String, OwnedValue> = HashMap::new();
    let reply: HashMap<String, OwnedValue> = proxy
        .call(
            "CaptureArea",
            &(x, y, width, height, options, Fd::from(write_fd)),
        )
        .map_err(|error| format!("KWin ScreenShot2 unavailable: {error}"))?;

    let field = |name: &str| -> Result<u32, String> {
        reply
            .get(name)
            .ok_or_else(|| format!("KWin capture reply is missing {name}"))?
            .downcast_ref::<u32>()
            .map_err(|error| error.to_string())
    };
    let format = field("format")?;
    let captured_width = field("width")?;
    let captured_height = field("height")?;
    let stride = field("stride")?;
    if captured_width == 0 || captured_height == 0 || stride < captured_width.saturating_mul(4) {
        return Err("KWin capture returned invalid dimensions".into());
    }
    if let Some(kind) = reply.get("type") {
        let kind = kind
            .downcast_ref::<String>()
            .map_err(|error| error.to_string())?;
        if kind != "raw" {
            return Err(format!("unsupported KWin capture type: {kind}"));
        }
    }

    let data = receiver
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "timed out waiting for KWin capture data".to_string())?
        .map_err(|error| format!("could not read KWin capture data: {error}"))?;
    let expected = (stride as usize)
        .checked_mul(captured_height as usize)
        .ok_or("KWin capture dimensions overflow")?;
    if data.len() < expected {
        return Err("KWin capture returned truncated pixel data".into());
    }

    let mut rgba = ImageBuffer::<Rgba<u8>, Vec<u8>>::new(captured_width, captured_height);
    let bgra = matches!(format, 4 | 5 | 18);
    for row in 0..captured_height {
        let row_start = row as usize * stride as usize;
        for column in 0..captured_width {
            let offset = row_start + column as usize * 4;
            let pixel = &data[offset..offset + 4];
            let (red, green, blue) = if bgra {
                (pixel[2], pixel[1], pixel[0])
            } else {
                (pixel[0], pixel[1], pixel[2])
            };
            rgba.put_pixel(column, row, Rgba([red, green, blue, 255]));
        }
    }
    Ok((rgba, captured_width, captured_height))
}

#[cfg(target_os = "linux")]
fn capture_backdrop(window: &tauri::Window) -> Result<String, String> {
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

    encode_backdrop(&rgba)
}
