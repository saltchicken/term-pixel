use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, RgbaImage};
use std::env;
use std::fmt::Write as FmtWrite;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use terminal_size::{terminal_size, Height, Width};

fn fit_to_terminal(img: DynamicImage, max_w: u32, max_h: u32) -> RgbaImage {
    if img.width() > max_w || img.height() > max_h {
        img.resize(max_w, max_h, FilterType::Nearest).to_rgba8()
    } else {
        img.to_rgba8()
    }
}

fn render_frame(rgba: &RgbaImage) -> String {
    let (width, height) = rgba.dimensions();
    let mut buf = String::with_capacity((width * height * 16) as usize);

    for y in (0..height).step_by(2) {
        for x in 0..width {
            let top = rgba.get_pixel(x, y).0;
            let bot = if y + 1 < height {
                rgba.get_pixel(x, y + 1).0
            } else {
                [0, 0, 0, 0]
            };

            let top_vis = top[3] >= 128;
            let bot_vis = bot[3] >= 128;

            match (top_vis, bot_vis) {
                (true, true) => {
                    let _ = write!(
                        buf,
                        "\x1b[38;2;{};{};{};48;2;{};{};{}m▀",
                        top[0], top[1], top[2], bot[0], bot[1], bot[2]
                    );
                }
                (true, false) => {
                    let _ = write!(buf, "\x1b[0m\x1b[38;2;{};{};{}m▀", top[0], top[1], top[2]);
                }
                (false, true) => {
                    let _ = write!(buf, "\x1b[0m\x1b[38;2;{};{};{}m▄", bot[0], bot[1], bot[2]);
                }
                (false, false) => buf.push_str("\x1b[0m "),
            }
        }
        buf.push_str("\x1b[0m\n");
    }

    buf
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = env::args().nth(1).expect("Usage: term-pixel <image_path>");

    let (max_w, max_h) = match terminal_size() {
        Some((Width(w), Height(h))) => (w as u32, (h.saturating_sub(1) as u32) * 2),
        None => (80, 46),
    };

    // Static images render once and exit
    if !path.to_lowercase().ends_with(".gif") {
        let rgba = fit_to_terminal(image::open(&path)?, max_w, max_h);
        let mut out = BufWriter::new(io::stdout().lock());
        out.write_all(render_frame(&rgba).as_bytes())?;
        out.flush()?;
        return Ok(());
    }

    // Decode and pre-render all GIF frames up front for smooth playback
    let file = BufReader::new(File::open(&path)?);
    let frames = GifDecoder::new(file)?.into_frames().collect_frames()?;
    if frames.is_empty() {
        return Ok(());
    }

    let mut rendered_frames = Vec::with_capacity(frames.len());
    let mut rows = 0;

    for frame in frames {
        let mut delay = Duration::from(frame.delay());
        if delay.is_zero() {
            delay = Duration::from_millis(100);
        }
        let rgba = fit_to_terminal(DynamicImage::ImageRgba8(frame.into_buffer()), max_w, max_h);
        rows = rgba.height().div_ceil(2);
        rendered_frames.push((render_frame(&rgba), delay));
    }

    let mut out = BufWriter::new(io::stdout().lock());

    // Single-frame GIFs don't need an animation loop
    if rendered_frames.len() == 1 {
        out.write_all(rendered_frames[0].0.as_bytes())?;
        out.flush()?;
        return Ok(());
    }

    // Trap Ctrl+C so the cursor is restored before exiting
    let running = Arc::new(AtomicBool::new(true));
    let r = running.clone();
    ctrlc::set_handler(move || {
        r.store(false, Ordering::SeqCst);
    })?;

    write!(out, "\x1b[?25l")?; // Hide cursor
    out.flush()?;

    let mut first_frame = true;
    'playback: while running.load(Ordering::SeqCst) {
        for (ansi, delay) in &rendered_frames {
            if !running.load(Ordering::SeqCst) {
                break 'playback;
            }
            if !first_frame {
                // Move cursor back to the top-left of the sprite
                write!(out, "\x1b[{}A\r", rows)?;
            }
            first_frame = false;

            out.write_all(ansi.as_bytes())?;
            out.flush()?;
            thread::sleep(*delay);
        }
    }

    write!(out, "\x1b[0m\x1b[?25h")?; // Reset colors and restore cursor
    out.flush()?;
    Ok(())
}
