//! Minimal HP-GL/2 (`.plt`) reader.
//!
//! The reader covers the drawing commands used by CAD plot exports: pen
//! movement, lines, relative/absolute coordinates, encoded polylines (`PE`),
//! arcs, circles, rectangles, fills, Bezier curves and labels. PCL/PJL wrapper
//! bytes around an HP-GL/2 stream are skipped. Raster blocks, font definitions
//! and polygon-buffer fills are ignored rather than failing the whole file.

use std::collections::HashMap;

use crate::parse::{compute_bounds, ColorRef, LayerStyle, ParsedDrawing, Prim};

const DEFAULT_LABEL_TERM: u8 = 0x03;
const MAX_SEGMENTS: usize = 720;

#[derive(Clone, Copy)]
enum TextSize {
    Absolute(f64),
    Relative(f64),
}

struct PltParser<'a> {
    data: &'a [u8],
    pos: usize,
    x: f64,
    y: f64,
    abs_mode: bool,
    pen_down: bool,
    path: Vec<[f64; 2]>,
    pen: u8,
    pen_colors: HashMap<u8, ColorRef>,
    pen_widths: HashMap<u8, f32>,
    dash: bool,
    chord_angle: f64,
    label_term: u8,
    char_size: Option<TextSize>,
    label_angle: f64,
    ignored_fills: usize,
    encoded_errors: usize,
}

impl<'a> PltParser<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            pos,
            x: 0.0,
            y: 0.0,
            abs_mode: true,
            pen_down: false,
            path: Vec::new(),
            pen: 1,
            pen_colors: HashMap::new(),
            pen_widths: HashMap::new(),
            dash: false,
            chord_angle: 5.0,
            label_term: DEFAULT_LABEL_TERM,
            char_size: None,
            label_angle: 0.0,
            ignored_fills: 0,
            encoded_errors: 0,
        }
    }

    fn parse(&mut self, out: &mut Vec<Prim>, relative_texts: &mut Vec<(usize, f64)>) {
        let mut iterations = 0usize;
        while self.pos < self.data.len() {
            if !self.skip_to_command() {
                break;
            }
            let Some(op) = self.read_op() else {
                continue;
            };
            if op == *b"LB" {
                let raw = self.read_label();
                self.handle_label(raw, out, relative_texts);
                continue;
            }
            let params = self.read_params();
            if op == *b"DT" {
                self.label_term = params.first().copied().unwrap_or(DEFAULT_LABEL_TERM);
                continue;
            }
            self.handle(op, params, out);
            iterations += 1;
            if iterations > 5_000_000 {
                break;
            }
        }
        self.flush_path(out);
    }

    fn skip_to_command(&mut self) -> bool {
        while self.pos < self.data.len() {
            match self.data[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' | b';' | 0 => self.pos += 1,
                0x1b | 0x1a => return false,
                _ => return true,
            }
        }
        false
    }

    fn read_op(&mut self) -> Option<[u8; 2]> {
        let data = self.data;
        let mut op = [0u8; 2];
        let mut count = 0usize;
        while count < 2 && self.pos < data.len() {
            let byte = data[self.pos];
            if byte.is_ascii_alphabetic() {
                op[count] = byte.to_ascii_uppercase();
                count += 1;
                self.pos += 1;
            } else {
                break;
            }
        }
        if count == 2 {
            Some(op)
        } else {
            if self.pos < data.len() {
                self.pos += 1;
            }
            None
        }
    }

    fn read_params(&mut self) -> &'a [u8] {
        let data = self.data;
        let start = self.pos;
        while self.pos < data.len() {
            let byte = data[self.pos];
            if byte == b';' {
                let end = self.pos;
                self.pos += 1;
                return &data[start..end];
            }
            if byte == 0x1b || byte == 0x1a {
                return &data[start..self.pos];
            }
            self.pos += 1;
        }
        &data[start..]
    }

    fn read_label(&mut self) -> &'a [u8] {
        let data = self.data;
        let start = self.pos.min(data.len());
        let terminator = self.label_term;
        if let Some(offset) = data[start..].iter().position(|&byte| byte == terminator) {
            let end = start + offset;
            self.pos = end + 1;
            self.skip_label_tail();
            return &data[start..end];
        }
        if let Some(offset) = data[start..].iter().position(|&byte| byte == b';') {
            let end = start + offset;
            self.pos = end + 1;
            return &data[start..end];
        }
        self.pos = data.len();
        &data[start..]
    }

    fn skip_label_tail(&mut self) {
        while self.pos < self.data.len()
            && matches!(self.data[self.pos], b' ' | b'\t' | b'\r' | b'\n' | 0)
        {
            self.pos += 1;
        }
        if self.pos < self.data.len() && self.data[self.pos] == b';' {
            self.pos += 1;
        }
    }

    fn reset(&mut self, out: &mut Vec<Prim>) {
        self.flush_path(out);
        self.x = 0.0;
        self.y = 0.0;
        self.abs_mode = true;
        self.pen_down = false;
        self.path.clear();
        self.pen = 1;
        self.pen_colors.clear();
        self.pen_widths.clear();
        self.dash = false;
        self.chord_angle = 5.0;
        self.label_term = DEFAULT_LABEL_TERM;
        self.char_size = None;
        self.label_angle = 0.0;
    }

    fn handle(&mut self, op: [u8; 2], params: &[u8], out: &mut Vec<Prim>) {
        let numbers = parse_numbers(params);
        match &op {
            b"IN" | b"BP" => self.reset(out),
            b"DF" => self.reset(out),
            b"SP" => {
                if let Some(value) = numbers.first() {
                    self.flush_path(out);
                    self.pen = value.round().clamp(0.0, 255.0) as u8;
                }
            }
            b"PU" => {
                self.flush_path(out);
                self.pen_down = false;
                if !numbers.is_empty() {
                    self.process_coords(&numbers, self.abs_mode, false, out);
                }
            }
            b"PD" => {
                self.pen_down = true;
                if numbers.is_empty() {
                    if self.path.is_empty() {
                        self.path.push([self.x, self.y]);
                    }
                } else {
                    self.process_coords(&numbers, self.abs_mode, true, out);
                }
            }
            b"PA" | b"PR" => {
                let absolute = op == *b"PA";
                self.abs_mode = absolute;
                if !numbers.is_empty() {
                    let draw = self.pen_down;
                    self.process_coords(&numbers, absolute, draw, out);
                }
            }
            b"PE" => self.parse_polyline_encoded(params, out),
            b"AA" => {
                if numbers.len() >= 3 {
                    let chord = numbers.get(3).copied();
                    self.draw_arc(numbers[0], numbers[1], numbers[2], chord, out);
                }
            }
            b"AR" => {
                if numbers.len() >= 3 {
                    let cx = self.x + numbers[0];
                    let cy = self.y + numbers[1];
                    let chord = numbers.get(3).copied();
                    self.draw_arc(cx, cy, numbers[2], chord, out);
                }
            }
            b"AT" => {
                if numbers.len() >= 4 {
                    let end = [numbers[2], numbers[3]];
                    let through = [numbers[0], numbers[1]];
                    self.draw_arc_through(through, end, out);
                }
            }
            b"RT" => {
                if numbers.len() >= 4 {
                    let start = [self.x, self.y];
                    let through = [start[0] + numbers[0], start[1] + numbers[1]];
                    let end = [start[0] + numbers[2], start[1] + numbers[3]];
                    self.draw_arc_through(through, end, out);
                }
            }
            b"CI" => {
                if let Some(radius) = numbers.first().copied() {
                    self.draw_circle(radius, numbers.get(1).copied(), out);
                }
            }
            b"EA" | b"RA" | b"ER" | b"RR" => {
                if numbers.len() >= 2 {
                    let relative = op == *b"ER" || op == *b"RR";
                    let target_x = if relative {
                        self.x + numbers[0]
                    } else {
                        numbers[0]
                    };
                    let target_y = if relative {
                        self.y + numbers[1]
                    } else {
                        numbers[1]
                    };
                    let filled = op == *b"RA" || op == *b"RR";
                    self.draw_rectangle(target_x, target_y, filled, out);
                }
            }
            b"BZ" | b"BR" => {
                if numbers.len() >= 6 {
                    self.draw_beziers(&numbers, op == *b"BR", out);
                }
            }
            b"FP" | b"EP" | b"WG" | b"EW" => {
                self.ignored_fills += 1;
            }
            b"PW" => {
                self.flush_path(out);
                if numbers.is_empty() {
                    self.pen_widths.remove(&self.pen);
                } else {
                    let width = numbers[0].abs().clamp(0.05, 3.0) as f32;
                    let pen = numbers
                        .get(1)
                        .map(|value| value.round().clamp(0.0, 255.0) as u8)
                        .unwrap_or(self.pen);
                    self.pen_widths.insert(pen, width);
                }
            }
            b"PC" => {
                let (pen, r, g, b) = if numbers.len() >= 4 {
                    (
                        numbers[0].round().clamp(0.0, 255.0) as u8,
                        numbers[1],
                        numbers[2],
                        numbers[3],
                    )
                } else if numbers.len() >= 3 {
                    (self.pen, numbers[0], numbers[1], numbers[2])
                } else {
                    return;
                };
                self.flush_path(out);
                let r = r.round().clamp(0.0, 255.0) as u32;
                let g = g.round().clamp(0.0, 255.0) as u32;
                let b = b.round().clamp(0.0, 255.0) as u32;
                self.pen_colors
                    .insert(pen, ColorRef::Rgb((r << 16) | (g << 8) | b));
            }
            b"LT" => {
                self.flush_path(out);
                let first = numbers.first().map(|value| value.round() as i32);
                self.dash = !matches!(first, None | Some(0) | Some(1));
            }
            b"CT" => {
                if let Some(value) = numbers.first().copied() {
                    if value.is_finite() && value > 0.0 {
                        self.chord_angle = value.clamp(0.5, 180.0);
                    }
                }
            }
            b"SI" => {
                if let Some(value) = numbers.last().copied() {
                    if value.is_finite() && value.abs() > 1e-12 {
                        self.char_size = Some(TextSize::Absolute(value.abs()));
                    }
                }
            }
            b"SR" => {
                if let Some(value) = numbers.last().copied() {
                    if value.is_finite() && value.abs() > 1e-12 {
                        self.char_size = Some(TextSize::Relative(value.abs().clamp(0.002, 0.3)));
                    }
                }
            }
            b"DI" => {
                self.label_angle = if numbers.len() >= 2 {
                    let run = numbers[0];
                    let rise = numbers[1];
                    if run.abs() < 1e-12 && rise.abs() < 1e-12 {
                        0.0
                    } else {
                        rise.atan2(run).to_degrees()
                    }
                } else {
                    0.0
                };
            }
            b"PG" => self.flush_path(out),
            b"PM" | b"RP" | b"RO" | b"IP" | b"IW" | b"SC" | b"IR" | b"LO" | b"CP" => {}
            _ => {
                // Remaining configuration, font and PCL-adjacent commands do
                // not affect the vector geometry seen by the preview.
            }
        }
    }

    fn process_coords(&mut self, numbers: &[f64], absolute: bool, draw: bool, out: &mut Vec<Prim>) {
        for pair in numbers.chunks_exact(2) {
            let nx = if absolute { pair[0] } else { self.x + pair[0] };
            let ny = if absolute { pair[1] } else { self.y + pair[1] };
            if !nx.is_finite() || !ny.is_finite() {
                continue;
            }
            if draw {
                if !self.pen_down {
                    self.flush_path(out);
                    self.pen_down = true;
                }
                if self.path.is_empty() {
                    self.path.push([self.x, self.y]);
                }
                self.path.push([nx, ny]);
            } else {
                self.flush_path(out);
                self.pen_down = false;
            }
            self.x = nx;
            self.y = ny;
        }
    }

    fn parse_polyline_encoded(&mut self, params: &[u8], out: &mut Vec<Prim>) {
        self.flush_path(out);
        let mut cursor = PeCursor {
            data: params,
            pos: 0,
            base32: false,
        };
        let mut fractional_bits = 0u32;
        let mut pending_absolute = false;
        let mut pending_pen_up = false;
        let mut saw_pair = false;
        let mut last_pen_down = self.pen_down;

        let result = (|| -> Option<()> {
            while cursor.pos < cursor.data.len() {
                let byte = cursor.data[cursor.pos];
                let flag = byte & 0x7f;
                cursor.pos += 1;
                match flag {
                    b':' => {
                        let value = cursor.decode_value(None)?;
                        self.flush_path(out);
                        self.pen = value.clamp(0, 255) as u8;
                    }
                    b'<' => pending_pen_up = true,
                    b'>' => {
                        let value = cursor.decode_value(None)?;
                        fractional_bits = value.clamp(0, 16) as u32;
                    }
                    b'=' => pending_absolute = true,
                    b'7' => cursor.base32 = true,
                    _ => {
                        let raw_x = cursor.decode_value(Some(byte))?;
                        let raw_y = cursor.decode_value(None)?;
                        let scale = (1u64 << fractional_bits) as f64;
                        let dx = raw_x as f64 / scale;
                        let dy = raw_y as f64 / scale;
                        let (nx, ny) = if pending_absolute {
                            (dx, dy)
                        } else {
                            (self.x + dx, self.y + dy)
                        };
                        pending_absolute = false;
                        if !nx.is_finite() || !ny.is_finite() {
                            return None;
                        }
                        if pending_pen_up {
                            self.flush_path(out);
                            self.pen_down = false;
                            self.x = nx;
                            self.y = ny;
                            pending_pen_up = false;
                            last_pen_down = false;
                        } else {
                            if !self.pen_down {
                                self.pen_down = true;
                                self.path.clear();
                            }
                            if self.path.is_empty() {
                                self.path.push([self.x, self.y]);
                            }
                            self.path.push([nx, ny]);
                            self.x = nx;
                            self.y = ny;
                            last_pen_down = true;
                        }
                        saw_pair = true;
                    }
                }
            }
            Some(())
        })();

        self.flush_path(out);
        self.path.clear();
        if result.is_none() {
            self.encoded_errors += 1;
        }
        if saw_pair {
            self.pen_down = last_pen_down;
        }
    }

    fn current_color(&self) -> ColorRef {
        self.pen_colors
            .get(&self.pen)
            .copied()
            .unwrap_or_else(|| default_pen_color(self.pen))
    }

    fn current_width(&self) -> f32 {
        self.pen_widths.get(&self.pen).copied().unwrap_or(0.25)
    }

    fn push_stroke(&self, pts: Vec<[f64; 2]>, out: &mut Vec<Prim>) {
        if pts.len() < 2 {
            return;
        }
        out.push(Prim::Stroke {
            pts,
            color: self.current_color(),
            layer: "0".to_string(),
            width: self.current_width(),
            dash: self.dash,
        });
    }

    fn flush_path(&mut self, out: &mut Vec<Prim>) {
        if self.path.len() >= 2 {
            let pts = std::mem::take(&mut self.path);
            self.push_stroke(pts, out);
        } else {
            self.path.clear();
        }
    }

    fn append_or_emit(&mut self, pts: Vec<[f64; 2]>, out: &mut Vec<Prim>) {
        if pts.len() < 2 {
            if let Some(point) = pts.last() {
                self.x = point[0];
                self.y = point[1];
            }
            return;
        }
        let start = pts[0];
        let end = pts[pts.len() - 1];
        if self.pen_down {
            if self.path.is_empty() {
                self.path.push(start);
            }
            for point in pts.into_iter().skip(1) {
                self.path.push(point);
            }
        } else {
            self.push_stroke(pts, out);
        }
        self.x = end[0];
        self.y = end[1];
    }

    fn draw_arc(
        &mut self,
        cx: f64,
        cy: f64,
        sweep_degrees: f64,
        chord: Option<f64>,
        out: &mut Vec<Prim>,
    ) {
        let start = [self.x, self.y];
        let dx = start[0] - cx;
        let dy = start[1] - cy;
        let radius = dx.hypot(dy);
        if radius < 1e-9 || !radius.is_finite() || !sweep_degrees.is_finite() {
            return;
        }
        if sweep_degrees.abs() < 1e-9 {
            self.x = start[0];
            self.y = start[1];
            return;
        }
        let start_angle = dy.atan2(dx);
        let sweep = sweep_degrees.to_radians();
        let max_step = chord
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(self.chord_angle)
            .clamp(0.5, 90.0);
        let segments = ((sweep_degrees.abs() / max_step).ceil() as usize).clamp(2, MAX_SEGMENTS);
        let pts: Vec<[f64; 2]> = (0..=segments)
            .map(|index| {
                let angle = start_angle + sweep * (index as f64 / segments as f64);
                [cx + radius * angle.cos(), cy + radius * angle.sin()]
            })
            .collect();
        let end = pts[pts.len() - 1];
        if self.pen_down {
            if self.path.is_empty() {
                self.path.push(start);
            }
            for point in pts.into_iter().skip(1) {
                self.path.push(point);
            }
            self.x = end[0];
            self.y = end[1];
        } else {
            self.push_stroke(pts, out);
            self.x = end[0];
            self.y = end[1];
        }
    }

    fn draw_arc_through(&mut self, through: [f64; 2], end: [f64; 2], out: &mut Vec<Prim>) {
        let start = [self.x, self.y];
        if !through[0].is_finite()
            || !through[1].is_finite()
            || !end[0].is_finite()
            || !end[1].is_finite()
        {
            return;
        }
        let d = 2.0
            * (start[0] * (through[1] - end[1])
                + through[0] * (end[1] - start[1])
                + end[0] * (start[1] - through[1]));
        if d.abs() < 1e-9 {
            self.push_stroke(vec![start, end], out);
            self.x = end[0];
            self.y = end[1];
            return;
        }
        let s2 = start[0] * start[0] + start[1] * start[1];
        let m2 = through[0] * through[0] + through[1] * through[1];
        let e2 = end[0] * end[0] + end[1] * end[1];
        let cx =
            (s2 * (through[1] - end[1]) + m2 * (end[1] - start[1]) + e2 * (start[1] - through[1]))
                / d;
        let cy =
            (s2 * (end[0] - through[0]) + m2 * (start[0] - end[0]) + e2 * (through[0] - start[0]))
                / d;
        let a0 = (start[1] - cy).atan2(start[0] - cx);
        let a1 = (through[1] - cy).atan2(through[0] - cx);
        let a2 = (end[1] - cy).atan2(end[0] - cx);
        let delta1 = (a1 - a0).rem_euclid(std::f64::consts::TAU);
        let delta2 = (a2 - a0).rem_euclid(std::f64::consts::TAU);
        let sweep = if delta1 <= delta2 {
            delta2
        } else {
            delta2 - std::f64::consts::TAU
        };
        let radius = (start[0] - cx).hypot(start[1] - cy);
        if radius < 1e-9 {
            return;
        }
        let max_step = self.chord_angle.clamp(0.5, 90.0);
        let segments =
            ((sweep.to_degrees().abs() / max_step).ceil() as usize).clamp(2, MAX_SEGMENTS);
        let pts: Vec<[f64; 2]> = (0..=segments)
            .map(|index| {
                let angle = a0 + sweep * (index as f64 / segments as f64);
                [cx + radius * angle.cos(), cy + radius * angle.sin()]
            })
            .collect();
        self.append_or_emit(pts, out);
    }

    fn draw_circle(&mut self, radius: f64, chord: Option<f64>, out: &mut Vec<Prim>) {
        let radius = radius.abs();
        if !radius.is_finite() || radius < 1e-9 {
            return;
        }
        let max_step = chord
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(self.chord_angle)
            .clamp(0.5, 90.0);
        let segments = ((360.0 / max_step).ceil() as usize).clamp(12, MAX_SEGMENTS);
        let pts: Vec<[f64; 2]> = (0..=segments)
            .map(|index| {
                let angle = std::f64::consts::TAU * index as f64 / segments as f64;
                [self.x + radius * angle.cos(), self.y + radius * angle.sin()]
            })
            .collect();
        self.push_stroke(pts, out);
    }

    fn draw_rectangle(&mut self, target_x: f64, target_y: f64, filled: bool, out: &mut Vec<Prim>) {
        if !target_x.is_finite() || !target_y.is_finite() {
            return;
        }
        let p0 = [self.x, self.y];
        let p1 = [target_x, self.y];
        let p2 = [target_x, target_y];
        let p3 = [self.x, target_y];
        if (target_x - self.x).abs() < 1e-12 && (target_y - self.y).abs() < 1e-12 {
            return;
        }
        if filled {
            out.push(Prim::Fill {
                loops: vec![vec![p0, p1, p2, p3]],
                color: self.current_color(),
                layer: "0".to_string(),
                pattern: None,
            });
        } else {
            self.push_stroke(vec![p0, p1, p2, p3, p0], out);
        }
    }

    fn draw_beziers(&mut self, numbers: &[f64], relative: bool, out: &mut Vec<Prim>) {
        let mut start = [self.x, self.y];
        let mut index = 0usize;
        while index + 5 < numbers.len() {
            let (p1, p2, p3) = if relative {
                let p1 = [start[0] + numbers[index], start[1] + numbers[index + 1]];
                let p2 = [p1[0] + numbers[index + 2], p1[1] + numbers[index + 3]];
                let p3 = [p2[0] + numbers[index + 4], p2[1] + numbers[index + 5]];
                (p1, p2, p3)
            } else {
                (
                    [numbers[index], numbers[index + 1]],
                    [numbers[index + 2], numbers[index + 3]],
                    [numbers[index + 4], numbers[index + 5]],
                )
            };
            let mut pts = Vec::with_capacity(25);
            for step in 0..=24 {
                let t = step as f64 / 24.0;
                let mt = 1.0 - t;
                let x = mt * mt * mt * start[0]
                    + 3.0 * mt * mt * t * p1[0]
                    + 3.0 * mt * t * t * p2[0]
                    + t * t * t * p3[0];
                let y = mt * mt * mt * start[1]
                    + 3.0 * mt * mt * t * p1[1]
                    + 3.0 * mt * t * t * p2[1]
                    + t * t * t * p3[1];
                pts.push([x, y]);
            }
            if self.pen_down {
                if self.path.is_empty() {
                    self.path.push(start);
                }
                for point in pts.into_iter().skip(1) {
                    self.path.push(point);
                }
            } else {
                self.push_stroke(pts, out);
            }
            start = p3;
            self.x = p3[0];
            self.y = p3[1];
            index += 6;
        }
    }

    fn handle_label(
        &mut self,
        raw: &[u8],
        out: &mut Vec<Prim>,
        relative_texts: &mut Vec<(usize, f64)>,
    ) {
        let text = decode_label(raw);
        if text.is_empty() {
            return;
        }
        let (mut height, relative_ratio) = match self.char_size {
            Some(TextSize::Absolute(value)) => (value, None),
            Some(TextSize::Relative(ratio)) => (0.0, Some(ratio)),
            None => (0.0, None),
        };
        if height < 0.0 {
            height = 0.0;
        }
        let index = out.len();
        out.push(Prim::Text {
            at: [self.x, self.y],
            height,
            rot: self.label_angle,
            text,
            color: self.current_color(),
            layer: "0".to_string(),
            halign: 0,
            valign: 1,
        });
        if let Some(ratio) = relative_ratio {
            relative_texts.push((index, ratio));
        }
    }
}

struct PeCursor<'a> {
    data: &'a [u8],
    pos: usize,
    base32: bool,
}

impl PeCursor<'_> {
    fn decode_value(&mut self, first: Option<u8>) -> Option<i64> {
        let mut first = first;
        let mut value = 0i64;
        let mut shift = 0u32;
        loop {
            let byte = match first.take() {
                Some(byte) => byte,
                None => {
                    let byte = *self.data.get(self.pos)?;
                    self.pos += 1;
                    byte
                }
            };
            let (digit, terminator) = if self.base32 {
                if (95..=126).contains(&byte) {
                    ((byte - 95) as i64, true)
                } else if (63..=94).contains(&byte) {
                    ((byte - 63) as i64, false)
                } else {
                    return None;
                }
            } else if (191..=254).contains(&byte) {
                ((byte - 191) as i64, true)
            } else if (63..=126).contains(&byte) {
                ((byte - 63) as i64, false)
            } else {
                return None;
            };
            if shift >= 60 {
                return None;
            }
            value |= digit << shift;
            shift += if self.base32 { 5 } else { 6 };
            if terminator {
                break;
            }
        }
        let negative = value & 1 == 1;
        let magnitude = value >> 1;
        Some(if negative { -magnitude } else { magnitude })
    }
}

fn decode_label(raw: &[u8]) -> String {
    let raw = match raw.iter().position(|&byte| byte == 0) {
        Some(end) => &raw[..end],
        None => raw,
    };
    let text = match std::str::from_utf8(raw) {
        Ok(text) => text.to_string(),
        Err(_) => raw.iter().map(|&byte| byte as char).collect::<String>(),
    };
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_string()
}

fn default_pen_color(pen: u8) -> ColorRef {
    match pen {
        1 => ColorRef::Aci(7),
        2 => ColorRef::Aci(1),
        3 => ColorRef::Aci(3),
        4 => ColorRef::Aci(2),
        5 => ColorRef::Aci(5),
        6 => ColorRef::Aci(6),
        7 => ColorRef::Aci(4),
        _ => ColorRef::Aci(7),
    }
}

fn parse_numbers(params: &[u8]) -> Vec<f64> {
    let mut numbers = Vec::new();
    let mut token = String::new();
    let flush = |token: &mut String, numbers: &mut Vec<f64>| {
        if !token.is_empty() {
            if let Ok(value) = token.parse::<f64>() {
                if value.is_finite() {
                    numbers.push(value);
                }
            }
            token.clear();
        }
    };
    for &byte in params {
        let ch = byte as char;
        if ch.is_ascii_digit() || ch == '.' {
            token.push(ch);
        } else if ch == '+' || ch == '-' {
            if !token.is_empty() && !token.ends_with('e') && !token.ends_with('E') {
                flush(&mut token, &mut numbers);
            }
            token.push(ch);
        } else if ch == 'e' || ch == 'E' {
            if !token.is_empty() {
                token.push(ch);
            }
        } else {
            flush(&mut token, &mut numbers);
        }
    }
    flush(&mut token, &mut numbers);
    numbers
}

fn find_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|window| {
        window
            .iter()
            .zip(needle.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    })
}

fn find_start(data: &[u8]) -> Option<usize> {
    let mut first = 0usize;
    while first < data.len() && matches!(data[first], b' ' | b'\t' | b'\r' | b'\n' | 0) {
        first += 1;
    }
    if first + 1 < data.len()
        && data[first].is_ascii_alphabetic()
        && data[first + 1].is_ascii_alphabetic()
    {
        return Some(first);
    }
    if let Some(index) = find_ci(data, b"IN;") {
        return Some(index);
    }
    if let Some(index) = find_ci(data, b"BP;") {
        return Some(index);
    }
    for pattern in [
        b"SP".as_slice(),
        b"PU".as_slice(),
        b"PA".as_slice(),
        b"PD".as_slice(),
        b"AA".as_slice(),
        b"AR".as_slice(),
        b"CI".as_slice(),
        b"LB".as_slice(),
    ] {
        if let Some(index) = find_ci(data, pattern) {
            let next = data.get(index + 2).copied();
            if matches!(
                next,
                Some(b';') | Some(b' ') | Some(b'\t') | Some(b'-') | Some(b'+')
            ) || next.is_some_and(|byte| byte.is_ascii_digit())
            {
                return Some(index);
            }
        }
    }
    None
}

fn is_binary_hpgl(data: &[u8]) -> bool {
    const BINARY_MARKERS: [&[u8]; 2] = [b"\x1b%-1B", b"\x1b%-1b"];
    BINARY_MARKERS
        .iter()
        .any(|marker| data.windows(marker.len()).any(|window| window == *marker))
}

pub fn parse_plt(bytes: &[u8]) -> Result<ParsedDrawing, String> {
    if bytes.is_empty() {
        return Err("文件是空的".into());
    }
    if is_binary_hpgl(bytes) {
        return Err("暂不支持二进制 HP-GL/2 文件，请导出为 ASCII HP-GL/2".into());
    }
    let data = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let start = find_start(data).ok_or_else(|| {
        "没有读到 HP-GL/2 绘图指令，目前仅支持 ASCII HP-GL/2 绘图仪格式的 .plt".to_string()
    })?;

    let mut parser = PltParser::new(data, start);
    let mut prims = Vec::new();
    let mut relative_texts: Vec<(usize, f64)> = Vec::new();
    parser.parse(&mut prims, &mut relative_texts);

    if prims.is_empty() {
        let mut detail = Vec::new();
        if parser.ignored_fills > 0 {
            detail.push(format!("已跳过 {} 个多边形填充", parser.ignored_fills));
        }
        let suffix = if detail.is_empty() {
            String::new()
        } else {
            format!("（{}）", detail.join("；"))
        };
        return Err(format!("没有可绘制的 HP-GL/2 图元{suffix}"));
    }

    let geom_bounds = compute_bounds(&prims);
    let span = (geom_bounds[2] - geom_bounds[0]).hypot(geom_bounds[3] - geom_bounds[1]);
    let span = if span.is_finite() && span > 1e-9 {
        span
    } else {
        1.0
    };
    let default_height = (span * 0.02).max(1e-6);
    for (index, ratio) in relative_texts {
        if let Some(Prim::Text { height, .. }) = prims.get_mut(index) {
            *height = (span * ratio).max(default_height * 0.2);
        }
    }
    for prim in &mut prims {
        if let Prim::Text { height, .. } = prim {
            if *height <= 0.0 || *height < span * 0.0015 {
                *height = default_height;
            } else if *height > span * 0.4 {
                *height = span * 0.06;
            }
        }
    }

    let mut warnings = Vec::new();
    if parser.ignored_fills > 0 {
        warnings.push(format!("已跳过 {} 个多边形填充", parser.ignored_fills));
    }
    if parser.encoded_errors > 0 {
        warnings.push(format!(
            "已跳过 {} 段无法解析的编码折线",
            parser.encoded_errors
        ));
    }

    let mut layers = HashMap::new();
    layers.insert(
        "0".to_string(),
        LayerStyle {
            color: ColorRef::Aci(7),
            linetype: "CONTINUOUS".to_string(),
            off: false,
        },
    );
    let bounds = compute_bounds(&prims);
    Ok(ParsedDrawing {
        prims,
        layers,
        bounds,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke_count(drawing: &ParsedDrawing) -> usize {
        drawing
            .prims
            .iter()
            .filter(|prim| matches!(prim, Prim::Stroke { .. }))
            .count()
    }

    fn encode_value(value: i64, fractional_bits: u32, base32: bool) -> Vec<u8> {
        let scaled = (value as f64 * (1u64 << fractional_bits) as f64).round() as i64;
        let mut number = (scaled.abs() << 1) | i64::from(scaled < 0);
        let base = if base32 { 32 } else { 64 };
        let mut digits = Vec::new();
        loop {
            digits.push((number % base) as u8);
            number /= base;
            if number == 0 {
                break;
            }
        }
        let mut out = Vec::new();
        for &digit in digits.iter().rev().skip(1) {
            out.push(63 + digit);
        }
        let last = *digits.last().unwrap();
        out.push(if base32 { 95 + last } else { 191 + last });
        out
    }

    #[test]
    fn parses_basic_lines_and_rectangles() {
        let plt = b"IN;SP1;PU0,0;PD100,0,100,50,0,50,0,0;PU;EA200,80;ER20,30;";
        let drawing = parse_plt(plt).unwrap();
        assert_eq!(stroke_count(&drawing), 3);
        assert!(drawing.bounds[0] <= 0.0 && drawing.bounds[2] >= 200.0);
    }

    #[test]
    fn parses_relative_arcs_circles_and_labels() {
        let plt = b"IN;SP1;PU10,0;PD;AA0,0,90;PU;PA50,60;PD;CI10;PU;PA0,0;DI1,0;SI2,3;LBHELLO\x03;";
        let drawing = parse_plt(plt).unwrap();
        assert!(
            stroke_count(&drawing) >= 2,
            "strokes={} warnings={:?}",
            stroke_count(&drawing),
            drawing.warnings
        );
        let text = drawing
            .prims
            .iter()
            .find_map(|prim| match prim {
                Prim::Text { text, height, .. } => Some((text.as_str(), *height)),
                _ => None,
            })
            .unwrap();
        assert_eq!(text.0, "HELLO");
        assert!((text.1 - 3.0).abs() < 1e-9);
    }

    #[test]
    fn parses_polyline_encoded_relative_and_absolute() {
        let mut plt = b"IN;SP1;PU0,0;PE".to_vec();
        let mut params = Vec::new();
        for dx in [50i64, 0, 0, 40] {
            params.extend(encode_value(dx, 0, false));
        }
        params.extend(*b"=");
        params.extend(encode_value(10, 0, false));
        params.extend(encode_value(5, 0, false));
        plt.extend_from_slice(&params);
        plt.extend_from_slice(b";PU;");
        let drawing = parse_plt(&plt).unwrap();
        assert_eq!(stroke_count(&drawing), 1);
        assert!(
            drawing.bounds[0] <= 1.0 && drawing.bounds[2] >= 50.0,
            "bounds={:?} warnings={:?}",
            drawing.bounds,
            drawing.warnings
        );
    }

    #[test]
    fn parses_fractional_polyline_and_seven_bit_mode() {
        let mut params = Vec::new();
        params.extend(*b">");
        params.extend(encode_value(1, 0, false));
        params.extend(*b"7");
        params.extend(encode_value(25, 1, true));
        params.extend(encode_value(0, 1, true));
        let mut plt = b"IN;SP1;PU0,0;PE".to_vec();
        plt.extend_from_slice(&params);
        plt.extend_from_slice(b";");
        let drawing = parse_plt(plt.as_slice()).unwrap();
        assert!(drawing.bounds[2] >= 24.0);
    }

    #[test]
    fn skips_pjl_wrapper_and_handles_label_without_etx() {
        let plt = b"\x1b%-12345X@PJL ENTER LANGUAGE=HPGL2\r\nIN;SP1;PU0,0;PD10,0;LBPLOT;PU;";
        let drawing = parse_plt(plt).unwrap();
        assert_eq!(stroke_count(&drawing), 1);
        assert!(drawing
            .prims
            .iter()
            .any(|prim| matches!(prim, Prim::Text { text, .. } if text == "PLOT")));
    }

    #[test]
    fn rejects_binary_hpgl() {
        let error = match parse_plt(b"\x1b%-1B\x00\x01") {
            Err(error) => error,
            Ok(_) => panic!("binary HP-GL should be rejected"),
        };
        assert!(error.contains("二进制"));
    }
}
