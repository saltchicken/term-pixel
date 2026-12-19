use base64::{engine::general_purpose::STANDARD, Engine as _};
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

enum RenderMode {
    Kitty,
    HalfBlocks,
}

fn fit_to_terminal(img: DynamicImage, max_w: u32, max_h: u32) -> RgbaImage {
    if img.width() > max_w || img.height() > max_h {
        img.resize(max_w, max_h, FilterType::Nearest).to_rgba8()
    } else {
        img.to_rgba8()
    }
}

fn render_half_blocks(rgba: &RgbaImage) -> String {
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

/// Encodes a Kitty graphics frame.
/// `frame_index == 0` transmits & displays the base image (`a=T`).
/// `frame_index > 0` appends an animation frame (`a=f`) with its delay (`z`).
fn encode_kitty_frame(rgba: &RgbaImage, id: u32, frame_index: usize, delay_ms: u32) -> String {
    let (width, height) = rgba.dimensions();
    let encoded = STANDARD.encode(rgba.as_raw());
    let chunks: Vec<&[u8]> = encoded.as_bytes().chunks(4096).collect();
    let mut buf = String::with_capacity(encoded.len() + chunks.len() * 48);

    for (i, chunk) in chunks.iter().enumerate() {
        let more = if i + 1 < chunks.len() { 1 } else { 0 };
        let payload = std::str::from_utf8(chunk).unwrap();

        if i == 0 {
            if frame_index == 0 {
                let _ = write!(
                    buf,
                    "\x1b_Ga=T,f=32,s={},v={},i={},q=2,m={};{}\x1b\\",
                    width, height, id, more, payload
                );
            } else {
                let _ = write!(
                    buf,
                    "\x1b_Ga=f,f=32,s={},v={},i={},z={},X=1,q=2,m={};{}\x1b\\",
                    width, height, id, delay_ms, more, payload
                );
            }
        } else {
            let _ = write!(buf, "\x1b_Gm={};{}\x1b\\", more, payload);
        }
    }

    buf
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut mode = RenderMode::Kitty;
    let mut path = None;

    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--half-blocks" => mode = RenderMode::HalfBlocks,
            _ => path = Some(arg),
        }
    }

    let path = path.expect("Usage: term-pixel [--half-blocks] <image_path>");

    let (max_w, max_h) = match terminal_size() {
        Some((Width(w), Height(h))) => (w as u32, (h.saturating_sub(1) as u32) * 2),
        None => (80, 46),
    };

    let mut out = BufWriter::new(io::stdout().lock());

    // Static images render once and exit
    if !path.to_lowercase().ends_with(".gif") {
        let img = image::open(&path)?;
        let output = match mode {
            RenderMode::Kitty => {
                let mut s = encode_kitty_frame(&img.to_rgba8(), 0, 0, 0);
                s.push('\n');
                s
            }
            RenderMode::HalfBlocks => render_half_blocks(&fit_to_terminal(img, max_w, max_h)),
        };
        out.write_all(output.as_bytes())?;
        out.flush()?;
        return Ok(());
    }

    let file = BufReader::new(File::open(&path)?);
    let frames = GifDecoder::new(file)?.into_frames().collect_frames()?;
    if frames.is_empty() {
        return Ok(());
    }

    // Single-frame GIFs don't need an animation loop
    if frames.len() == 1 {
        let img = DynamicImage::ImageRgba8(frames.into_iter().next().unwrap().into_buffer());
        let output = match mode {
            RenderMode::Kitty => {
                let mut s = encode_kitty_frame(&img.to_rgba8(), 0, 0, 0);
                s.push('\n');
                s
            }
            RenderMode::HalfBlocks => render_half_blocks(&fit_to_terminal(img, max_w, max_h)),
        };
        out.write_all(output.as_bytes())?;
        out.flush()?;
        return Ok(());
    }

    match mode {
        RenderMode::Kitty => {
            // Unique ID per invocation so multiple GIFs in scrollback don't overwrite each other
            let img_id = (std::process::id() % 0x00FF_FFFF).max(1);
            let mut first_delay_ms = 100u32;

            for (idx, frame) in frames.into_iter().enumerate() {
                let mut delay_ms = Duration::from(frame.delay()).as_millis() as u32;
                if delay_ms == 0 {
                    delay_ms = 100;
                }
                if idx == 0 {
                    first_delay_ms = delay_ms;
                }

                let payload = encode_kitty_frame(&frame.into_buffer(), img_id, idx, delay_ms);
                out.write_all(payload.as_bytes())?;
            }

            // Set frame 1's delay and start infinite looping (s=3: run, v=1: infinite)
            write!(
                out,
                "\x1b_Ga=a,i={},r=1,z={},q=2\x1b\\\x1b_Ga=a,i={},s=3,v=1,q=2\x1b\\\n",
                img_id, first_delay_ms, img_id
            )?;
            out.flush()?;
        }

        RenderMode::HalfBlocks => {
            let mut rendered_frames = Vec::with_capacity(frames.len());
            let mut rows = 0;

            for frame in frames {
                let mut delay = Duration::from(frame.delay());
                if delay.is_zero() {
                    delay = Duration::from_millis(100);
                }
                let rgba =
                    fit_to_terminal(DynamicImage::ImageRgba8(frame.into_buffer()), max_w, max_h);
                rows = rgba.height().div_ceil(2);
                rendered_frames.push((render_half_blocks(&rgba), delay));
            }

            let running = Arc::new(AtomicBool::new(true));
            let r = running.clone();
            ctrlc::set_handler(move || {
                r.store(false, Ordering::SeqCst);
            })?;

            write!(out, "\x1b[?25l")?;
            out.flush()?;

            let mut first_frame = true;
            'playback: while running.load(Ordering::SeqCst) {
                for (ansi, delay) in &rendered_frames {
                    if !running.load(Ordering::SeqCst) {
                        break 'playback;
                    }
                    if !first_frame {
                        write!(out, "\x1b[{}A\r", rows)?;
                    }
                    first_frame = false;

                    out.write_all(ansi.as_bytes())?;
                    out.flush()?;
                    thread::sleep(*delay);
                }
            }

            write!(out, "\x1b[0m\x1b[?25h")?;
            out.flush()?;
        }
    }

    Ok(())
}
