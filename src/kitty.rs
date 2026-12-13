use crate::state::{AppState, WatchedSignal};
use ratatui::layout::Rect;
use std::env;
use std::io::{self, Write};

/// Detects whether the current terminal natively supports the Kitty Graphics Protocol
/// (Ghostty, Kitty, WezTerm).
pub fn detect_kitty_graphics() -> bool {
    if env::var_os("GHOSTTY_RESOURCES_DIR").is_some() || env::var_os("KITTY_WINDOW_ID").is_some() {
        return true;
    }
    if let Ok(tp) = env::var("TERM_PROGRAM") {
        let lower = tp.to_ascii_lowercase();
        if lower.contains("ghostty") || lower.contains("kitty") || lower.contains("wezterm") {
            return true;
        }
    }
    if let Ok(term) = env::var("TERM") {
        let lower = term.to_ascii_lowercase();
        if lower.contains("ghostty") || lower.contains("kitty") {
            return true;
        }
    }
    false
}

/// Queries terminal pixel size per character cell via `crossterm::terminal::window_size()`.
/// Falls back to `(9, 18)` if the terminal/pty does not report pixel dimensions.
pub fn query_cell_pixels() -> (u32, u32) {
    if let Ok(ws) = crossterm::terminal::window_size()
        && ws.columns > 0
        && ws.rows > 0
        && ws.width >= ws.columns * 4
        && ws.height >= ws.rows * 8
    {
        let cw = (ws.width as u32 / ws.columns as u32).clamp(6, 32);
        let ch = (ws.height as u32 / ws.rows as u32).clamp(12, 64);
        return (cw, ch);
    }
    (9, 18)
}

#[derive(Clone, Copy)]
pub struct Rgb(pub u8, pub u8, pub u8);

pub struct PixelCanvas {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl PixelCanvas {
    pub fn new(width: u32, height: u32, bg: Rgb) -> Self {
        let n = (width as usize) * (height as usize);
        let mut data = Vec::with_capacity(n * 3);
        for _ in 0..n {
            data.push(bg.0);
            data.push(bg.1);
            data.push(bg.2);
        }
        Self {
            width,
            height,
            data,
        }
    }

    #[inline]
    pub fn set_px(&mut self, x: i32, y: i32, col: Rgb) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 3;
        self.data[idx] = col.0;
        self.data[idx + 1] = col.1;
        self.data[idx + 2] = col.2;
    }

    #[inline]
    pub fn blend_px(&mut self, x: i32, y: i32, col: Rgb, alpha: u8) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 3;
        let a = alpha as u16;
        let inv = 255 - a;
        self.data[idx] = ((self.data[idx] as u16 * inv + col.0 as u16 * a) / 255) as u8;
        self.data[idx + 1] = ((self.data[idx + 1] as u16 * inv + col.1 as u16 * a) / 255) as u8;
        self.data[idx + 2] = ((self.data[idx + 2] as u16 * inv + col.2 as u16 * a) / 255) as u8;
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, col: Rgb) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                self.set_px(px, py, col);
            }
        }
    }

    pub fn blend_rect(&mut self, x: i32, y: i32, w: i32, h: i32, col: Rgb, alpha: u8) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_px(px, py, col, alpha);
            }
        }
    }

    pub fn fill_hatch_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        bg: Rgb,
        bg_alpha: u8,
        stripe: Rgb,
    ) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                if (px + py) % 7 == 0 {
                    self.set_px(px, py, stripe);
                } else {
                    self.blend_px(px, py, bg, bg_alpha);
                }
            }
        }
    }

    pub fn draw_hline(&mut self, x0: i32, x1: i32, y: i32, col: Rgb, thickness: i32) {
        let (a, b) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
        for dy in 0..thickness {
            for px in a..=b {
                self.set_px(px, y + dy, col);
            }
        }
    }

    pub fn draw_dashed_hline(&mut self, x0: i32, x1: i32, y: i32, col: Rgb) {
        let (a, b) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
        for px in a..=b {
            if (px / 4) % 2 == 0 {
                self.set_px(px, y, col);
                self.set_px(px, y + 1, col);
            }
        }
    }

    pub fn draw_vline(&mut self, x: i32, y0: i32, y1: i32, col: Rgb, thickness: i32) {
        let (a, b) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
        for dx in 0..thickness {
            for py in a..=b {
                self.set_px(x + dx, py, col);
            }
        }
    }

    pub fn draw_line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, col: Rgb) {
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            self.set_px(x0, y0, col);
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    pub fn draw_text_clipped(
        &mut self,
        x: i32,
        y: i32,
        max_x: i32,
        text: &str,
        col: Rgb,
        scale: i32,
    ) {
        let scale = scale.max(1);
        let step_x = 6 * scale;
        let mut cx = x;
        for ch in text.chars() {
            if cx + 5 * scale > max_x {
                break;
            }
            let glyph = glyph_5x7(ch);
            for (row_idx, &bits) in glyph.iter().enumerate() {
                for col_idx in 0..5 {
                    if (bits >> (4 - col_idx)) & 1 != 0 {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                self.set_px(
                                    cx + col_idx * scale + sx,
                                    y + (row_idx as i32) * scale + sy,
                                    col,
                                );
                            }
                        }
                    }
                }
            }
            cx += step_x;
        }
    }
}

/// Renders the waveform trace area (aligned row-for-row with Ratatui's left gutter!)
/// into a crisp 24-bit RGB `PixelCanvas` matching our Web Canvas visual style.
pub fn render_waveform_canvas(
    state: &mut AppState,
    trace_rect: Rect,
    cell_w: u32,
    cell_h: u32,
    start_sig: usize,
    rows_per_sig: u16,
) -> PixelCanvas {
    let w = (trace_rect.width as u32 * cell_w).max(16);
    let h = (trace_rect.height as u32 * cell_h).max(16);
    let ruler_h = (2 * cell_h) as i32;
    let row_h = (rows_per_sig as u32 * cell_h) as i32;
    let font_scale = if cell_h >= 24 { 2 } else { 1 };

    let bg = Rgb(11, 15, 23); // #0b0f17
    let ruler_bg = Rgb(15, 22, 35); // #0f1623
    let border = Rgb(30, 41, 59); // #1e293b
    let grid = Rgb(36, 46, 62);
    let green = Rgb(52, 211, 153); // #34d399
    let cyan = Rgb(56, 189, 248); // #38bdf8
    let red = Rgb(239, 68, 68); // #ef4444
    let red_txt = Rgb(254, 202, 202);
    let magenta = Rgb(232, 121, 249); // #e879f9
    let yellow = Rgb(250, 204, 21); // #facc15
    let white = Rgb(241, 245, 249);
    let muted = Rgb(148, 163, 184);

    let mut canvas = PixelCanvas::new(w, h, bg);
    let view_start = state.view_start;
    let view_end = state.view_end.max(view_start + 1);
    let span_t = view_end.saturating_sub(view_start).max(1);

    let time_to_x = |t: u64| -> i32 {
        let rel = t.saturating_sub(view_start) as f64 / span_t as f64;
        (rel * (w.saturating_sub(1) as f64)).round() as i32
    };

    // 1. Time Ruler + Adaptive Grid
    canvas.fill_rect(0, 0, w as i32, ruler_h, ruler_bg);
    canvas.draw_hline(0, w as i32 - 1, ruler_h - 1, border, 1);

    let target_ticks = (w / 120).clamp(3, 10);
    let step = nice_step(span_t, target_ticks as u64);
    let first_tick = view_start.div_ceil(step) * step;
    let mut t = first_tick;
    while t <= view_end {
        let x = time_to_x(t);
        canvas.draw_vline(x, ruler_h, h as i32 - 1, grid, 1);
        canvas.draw_vline(x, ruler_h - 8, ruler_h - 1, Rgb(71, 85, 105), 1);
        let lbl = state.wave.format_time(t);
        canvas.draw_text_clipped(x + 4, 4, w as i32 - 2, &lbl, muted, font_scale);
        if let Some(next_t) = t.checked_add(step) {
            t = next_t;
        } else {
            break;
        }
    }

    // 2. Watched signal rows
    let watched: Vec<WatchedSignal> = state.watched.clone();
    let annotations = state.annotations.clone();
    let max_sigs = ((h as i32 - ruler_h) / row_h.max(1)).max(0) as usize;
    let max_segs = (w as usize).clamp(128, 2000);

    for (vis_idx, (orig_idx, ws)) in watched
        .iter()
        .enumerate()
        .skip(start_sig)
        .take(max_sigs)
        .enumerate()
    {
        let y_top = ruler_h + (vis_idx as i32) * row_h;
        let is_sel = orig_idx == state.selected_signal_idx;

        if is_sel {
            canvas.blend_rect(0, y_top, w as i32, row_h, cyan, 20);
        } else if vis_idx % 2 == 1 {
            canvas.blend_rect(0, y_top, w as i32, row_h, Rgb(20, 30, 48), 90);
        }
        canvas.draw_hline(0, w as i32 - 1, y_top + row_h - 1, border, 1);

        let segs = state
            .wave
            .canvas_segments(&ws.full_path, view_start, view_end, ws.radix, max_segs)
            .unwrap_or_default();

        if ws.width <= 1 {
            let pad = (row_h / 5).clamp(4, 10);
            let y_hi = y_top + pad;
            let y_lo = y_top + row_h - pad - 1;
            let y_mid = (y_hi + y_lo) / 2;
            let mut prev_y: Option<i32> = None;

            for seg in &segs {
                let x0 = time_to_x(seg.start_time);
                let x1 = time_to_x(seg.end_time).max(x0 + 1);
                let seg_w = x1 - x0;

                if seg.dense {
                    canvas.fill_hatch_rect(x0, y_hi, seg_w, y_lo - y_hi, yellow, 30, yellow);
                    canvas.draw_hline(x0, x1, y_hi, yellow, 1);
                    canvas.draw_hline(x0, x1, y_lo, yellow, 1);
                    prev_y = None;
                    continue;
                }
                if seg.has_x {
                    canvas.fill_hatch_rect(x0, y_hi, seg_w, y_lo - y_hi, red, 45, red);
                    canvas.draw_hline(x0, x1, y_hi, red, 1);
                    canvas.draw_hline(x0, x1, y_lo, red, 1);
                    prev_y = None;
                    continue;
                }
                if seg.has_z {
                    canvas.draw_dashed_hline(x0, x1, y_mid, magenta);
                    prev_y = Some(y_mid);
                    continue;
                }

                let is_hi = seg.raw_bits == "1";
                let y = if is_hi { y_hi } else { y_lo };
                if is_hi {
                    canvas.blend_rect(x0, y_hi, seg_w, y_lo - y_hi, green, 24);
                }
                if let Some(py) = prev_y
                    && py != y
                {
                    canvas.draw_vline(x0, py, y, green, 2);
                }
                canvas.draw_hline(x0, x1, y, green, 2);
                prev_y = Some(y);
            }
        } else {
            let pad = (row_h / 6).clamp(4, 9);
            let y_hi = y_top + pad;
            let y_lo = y_top + row_h - pad - 1;
            let y_mid = (y_hi + y_lo) / 2;

            for seg in &segs {
                let x0 = time_to_x(seg.start_time);
                let x1 = time_to_x(seg.end_time).max(x0 + 1);
                let seg_w = x1 - x0;
                if seg_w < 1 {
                    continue;
                }
                if seg.dense {
                    canvas.fill_hatch_rect(x0, y_hi, seg_w, y_lo - y_hi, yellow, 30, yellow);
                    canvas.draw_hline(x0, x1, y_hi, yellow, 1);
                    canvas.draw_hline(x0, x1, y_lo, yellow, 1);
                    continue;
                }
                let slope = 5.min(seg_w / 3);
                let stroke = if seg.has_x {
                    red
                } else if seg.has_z {
                    magenta
                } else {
                    cyan
                };

                if seg.has_x {
                    canvas.fill_hatch_rect(
                        x0 + slope,
                        y_hi,
                        (seg_w - 2 * slope).max(1),
                        y_lo - y_hi,
                        red,
                        40,
                        red,
                    );
                } else {
                    canvas.blend_rect(
                        x0 + slope,
                        y_hi,
                        (seg_w - 2 * slope).max(1),
                        y_lo - y_hi,
                        stroke,
                        22,
                    );
                }

                // True sloped hexagonal bus envelope
                canvas.draw_line(x0, y_mid, x0 + slope, y_hi, stroke);
                canvas.draw_line(x0, y_mid, x0 + slope, y_lo, stroke);
                canvas.draw_hline(x0 + slope, x1 - slope, y_hi, stroke, 1);
                canvas.draw_hline(x0 + slope, x1 - slope, y_lo, stroke, 1);
                canvas.draw_line(x1 - slope, y_hi, x1, y_mid, stroke);
                canvas.draw_line(x1 - slope, y_lo, x1, y_mid, stroke);

                // Centered value / enum label inside bus envelope
                let label = state
                    .enum_label_for(&ws.full_path, &seg.raw_bits)
                    .unwrap_or(&seg.formatted);
                let inner_w = seg_w - 2 * slope - 6;
                let char_w = 6 * font_scale;
                if inner_w >= char_w * 2 {
                    let lbl_px = (label.chars().count() as i32) * char_w;
                    let tx = if lbl_px <= inner_w {
                        x0 + (seg_w - lbl_px) / 2
                    } else {
                        x0 + slope + 4
                    };
                    let ty = y_mid - (7 * font_scale) / 2;
                    let tcol = if seg.has_x {
                        red_txt
                    } else if seg.has_z {
                        magenta
                    } else {
                        white
                    };
                    canvas.draw_text_clipped(tx, ty, x1 - slope - 3, label, tcol, font_scale);
                }
            }
        }

        // Inline [agy] annotation pills on pixel canvas
        for ann in annotations.iter().filter(|a| {
            a.signal.as_deref() == Some(ws.full_path.as_str())
                && a.time >= view_start
                && a.time <= view_end
        }) {
            let txt = format!("[agy] @{}: {}", state.wave.format_time(ann.time), ann.note);
            let pill_w = ((txt.chars().count() as i32) * 6 + 8).min(w as i32 - 8);
            let ax = time_to_x(ann.time).clamp(4, (w as i32 - pill_w - 4).max(4));
            let ay = y_top + row_h - 13;
            canvas.fill_rect(ax, ay, pill_w, 11, Rgb(88, 28, 135));
            canvas.draw_hline(ax, ax + pill_w, ay, magenta, 1);
            canvas.draw_text_clipped(ax + 4, ay + 2, ax + pill_w - 2, &txt, Rgb(245, 208, 254), 1);
        }
    }

    // 3. Markers & Golden Cursor Line
    for m in &state.markers {
        if m.time >= view_start && m.time <= view_end {
            let mx = time_to_x(m.time);
            let col = if m.by_ai { magenta } else { cyan };
            canvas.draw_vline(mx, ruler_h, h as i32 - 1, col, 1);
            canvas.fill_rect(mx - 3, ruler_h - 7, 7, 6, col);
        }
    }

    if state.cursor_time >= view_start && state.cursor_time <= view_end {
        let cx = time_to_x(state.cursor_time);
        canvas.blend_rect(cx - 2, ruler_h, 5, h as i32 - ruler_h, yellow, 28);
        canvas.draw_vline(cx, ruler_h, h as i32 - 1, yellow, 2);

        let pill_txt = state.wave.format_time(state.cursor_time);
        let pill_w = (pill_txt.chars().count() as i32) * 6 * font_scale + 10;
        let pill_h = 7 * font_scale + 6;
        let px = (cx - pill_w / 2).clamp(2, (w as i32 - pill_w - 2).max(2));
        let py = (ruler_h - pill_h - 2).max(2);
        canvas.fill_rect(px, py, pill_w, pill_h, yellow);
        canvas.draw_text_clipped(px + 5, py + 3, px + pill_w - 2, &pill_txt, Rgb(15, 23, 42), font_scale);
    }

    canvas
}

/// Encodes a `PixelCanvas` into Kitty Graphics Protocol escape sequence chunks
/// placed at terminal cell `(rect.x, rect.y)` spanning `(rect.width, rect.height)`.
pub fn encode_kitty_sequence(canvas: &PixelCanvas, rect: Rect, image_id: u32) -> String {
    let b64 = base64_encode(&canvas.data);
    let mut out = String::with_capacity(b64.len() + 256);
    // Save cursor, move to 1-based (row, col), transmit+display image with fixed id, restore cursor
    out.push_str(&format!(
        "\x1b[s\x1b[{};{}H",
        rect.y + 1,
        rect.x + 1
    ));

    const CHUNK: usize = 4096;
    let bytes = b64.as_bytes();
    let total = bytes.len();
    let mut pos = 0;
    let mut first = true;

    while pos < total {
        let end = (pos + CHUNK).min(total);
        let more = if end < total { 1 } else { 0 };
        let chunk_str = std::str::from_utf8(&bytes[pos..end]).unwrap_or("");
        if first {
            out.push_str(&format!(
                "\x1b_Ga=T,f=24,s={},v={},c={},r={},i={},q=2,C=1,m={};{}\x1b\\",
                canvas.width,
                canvas.height,
                rect.width,
                rect.height,
                image_id,
                more,
                chunk_str
            ));
            first = false;
        } else {
            out.push_str(&format!("\x1b_Gm={};{}\x1b\\", more, chunk_str));
        }
        pos = end;
    }

    out.push_str("\x1b[u");
    out
}

pub fn write_kitty_image<W: Write>(
    out: &mut W,
    canvas: &PixelCanvas,
    rect: Rect,
    image_id: u32,
) -> io::Result<()> {
    let seq = encode_kitty_sequence(canvas, rect, image_id);
    out.write_all(seq.as_bytes())?;
    out.flush()
}

pub fn clear_kitty_image<W: Write>(out: &mut W, image_id: u32) -> io::Result<()> {
    write!(out, "\x1b_Ga=d,d=i,i={image_id},q=2\x1b\\")?;
    out.flush()
}

fn nice_step(span: u64, target_ticks: u64) -> u64 {
    let rough = (span as f64) / (target_ticks.max(2) as f64);
    let pow10 = 10f64.powf(rough.max(1.0).log10().floor());
    let norm = rough / pow10;
    let mult = if norm <= 1.0 {
        1.0
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 5.0 {
        5.0
    } else {
        10.0
    };
    (mult * pow10).round().max(1.0) as u64
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() { input[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

/// Compact 5x7 crisp monospace bitmap font for ASCII digits, uppercase/lowercase, and punctuation.
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        ':' => [0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000],
        '/' => [0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b00000, 0b00000],
        '@' => [0b01110, 0b10001, 0b10111, 0b10101, 0b10110, 0b10000, 0b01110],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '\'' => [0b00100, 0b00100, 0b01000, 0b00000, 0b00000, 0b00000, 0b00000],
        _ => [0; 7],
    }
}
