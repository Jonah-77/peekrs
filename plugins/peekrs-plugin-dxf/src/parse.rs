//! Minimal 2D DXF reader.
//!
//! It accepts both ASCII DXF and AutoCAD binary DXF (the `AutoCAD Binary DXF`
//! signature) and turns the common 2D entities into a flat list of strokes,
//! filled loops and labels. It deliberately does not implement ACIS solids,
//! 3D surfaces or external references: those are reported as skipped instead
//! of failing the whole file.

use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorRef {
    ByLayer,
    ByBlock,
    Aci(u8),
    Rgb(u32),
}

#[derive(Clone, Debug)]
pub struct LayerStyle {
    pub color: ColorRef,
    pub linetype: String,
    pub off: bool,
}

#[derive(Clone, Debug)]
pub enum Prim {
    Stroke {
        pts: Vec<[f64; 2]>,
        color: ColorRef,
        layer: String,
        width: f32,
        dash: bool,
    },
    Fill {
        loops: Vec<Vec<[f64; 2]>>,
        color: ColorRef,
        layer: String,
        pattern: Option<String>,
    },
    Text {
        at: [f64; 2],
        height: f64,
        rot: f64,
        text: String,
        color: ColorRef,
        layer: String,
        halign: u8,
        valign: u8,
    },
}

#[derive(Clone, Debug)]
enum RawPrim {
    Stroke {
        pts: Vec<[f64; 2]>,
        color: ColorRef,
        layer: String,
        width: f32,
        linetype: String,
    },
    Fill {
        loops: Vec<Vec<[f64; 2]>>,
        color: ColorRef,
        layer: String,
        pattern: Option<String>,
    },
    Text {
        at: [f64; 2],
        height: f64,
        rot: f64,
        text: String,
        color: ColorRef,
        layer: String,
        halign: u8,
        valign: u8,
    },
    Insert {
        name: String,
        at: [f64; 2],
        sx: f64,
        sy: f64,
        rot: f64,
        cols: i32,
        rows: i32,
        col_space: f64,
        row_space: f64,
        color: ColorRef,
        layer: String,
    },
    RawBlock {
        name: String,
        color: ColorRef,
        layer: String,
    },
}

#[derive(Clone, Debug)]
struct Block {
    base: [f64; 2],
    prims: Vec<RawPrim>,
}

pub struct ParsedDrawing {
    pub prims: Vec<Prim>,
    pub layers: HashMap<String, LayerStyle>,
    pub bounds: [f64; 4],
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug)]
struct Pair {
    code: i32,
    s: String,
}

impl Pair {
    fn f(&self) -> Option<f64> {
        self.s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
    }
    fn i(&self) -> Option<i64> {
        self.s
            .trim()
            .parse::<i64>()
            .ok()
            .or_else(|| self.f().map(|v| v as i64))
    }
}

#[derive(Default)]
struct Ctx {
    skipped: HashMap<String, usize>,
    missing_blocks: HashSet<String>,
}

impl Ctx {
    fn skip(&mut self, name: &str) {
        *self.skipped.entry(name.to_string()).or_insert(0) += 1;
    }
}

pub fn parse_dxf(bytes: &[u8]) -> Result<ParsedDrawing, String> {
    if bytes.is_empty() {
        return Err("文件是空的".into());
    }
    let pairs = if bytes.starts_with(b"AutoCAD Binary DXF") {
        parse_binary(bytes)?
    } else {
        parse_ascii(bytes)?
    };
    if pairs.is_empty() {
        return Err("没有读到 DXF 数据".into());
    }

    let mut idx = 0usize;
    let mut layers: HashMap<String, LayerStyle> = HashMap::new();
    layers.insert(
        "0".to_string(),
        LayerStyle {
            color: ColorRef::Aci(7),
            linetype: "CONTINUOUS".to_string(),
            off: false,
        },
    );
    let mut blocks: HashMap<String, Block> = HashMap::new();
    let mut raw: Vec<RawPrim> = Vec::new();
    let mut ctx = Ctx::default();

    // Top-level sections.
    while let Some((name, fields)) = read_entity(&pairs, &mut idx) {
        match name.as_str() {
            "EOF" => break,
            "SECTION" => {
                let section = first_s(&fields, 2).to_ascii_uppercase();
                match section.as_str() {
                    "TABLES" => parse_tables(&pairs, &mut idx, &mut layers),
                    "BLOCKS" => parse_blocks(&pairs, &mut idx, &mut blocks, &mut ctx),
                    "ENTITIES" => {
                        raw.extend(parse_entities(&pairs, &mut idx, &mut ctx, &["ENDSEC"]));
                        // consume ENDSEC if present; loop top-level will skip it
                    }
                    _ => skip_section(&pairs, &mut idx),
                }
            }
            _ => {}
        }
    }

    let mut warnings = Vec::new();
    if let Some(count) = count_skipped(
        &ctx,
        &[
            "3DSOLID",
            "REGION",
            "BODY",
            "SURFACE",
            "EXTRUDEDSURFACE",
            "LOFTEDSURFACE",
            "REVOLVEDSURFACE",
            "SWEPTSURFACE",
            "PLANESURFACE",
        ],
    ) {
        warnings.push(format!("已跳过 {count} 个 3D 实体或 ACIS 对象"));
    }
    if let Some(count) = count_skipped(
        &ctx,
        &[
            "IMAGE",
            "UNDERLAY",
            "PDFUNDERLAY",
            "DWFUNDERLAY",
            "DGNUNDERLAY",
            "WIPEOUT",
        ],
    ) {
        warnings.push(format!("已跳过 {count} 个外参图片或底图"));
    }
    if let Some(count) = count_skipped(&ctx, &["MESH", "POLYFACE"]) {
        warnings.push(format!("已跳过 {count} 个网格实体"));
    }
    if !ctx.missing_blocks.is_empty() {
        let mut names: Vec<&String> = ctx.missing_blocks.iter().collect();
        names.sort();
        let shown: Vec<&str> = names.iter().take(3).map(|s| s.as_str()).collect();
        warnings.push(format!("缺少块定义：{}", shown.join("、")));
    }

    let mut out = Vec::new();
    let mut stack = Vec::new();
    for prim in raw {
        expand_prim(
            prim,
            Xf::identity(),
            "",
            ColorRef::ByLayer,
            &blocks,
            &layers,
            &mut ctx,
            0,
            &mut stack,
            &mut out,
        );
    }

    if out.is_empty() {
        let detail = if warnings.is_empty() {
            String::new()
        } else {
            format!("（{}）", warnings.join("；"))
        };
        return Err(format!("没有可绘制的二维图元{detail}"));
    }

    let bounds = compute_bounds(&out);
    Ok(ParsedDrawing {
        prims: out,
        layers,
        bounds,
        warnings,
    })
}

fn count_skipped(ctx: &Ctx, names: &[&str]) -> Option<usize> {
    let total: usize = names.iter().filter_map(|name| ctx.skipped.get(*name)).sum();
    (total > 0).then_some(total)
}

// ---------------------------------------------------------------------------
// Pair readers

fn parse_ascii(data: &[u8]) -> Result<Vec<Pair>, String> {
    let mut pairs = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let Some(code_line) = next_line(data, &mut pos) else {
            break;
        };
        let code_text = String::from_utf8_lossy(code_line);
        let code_text = code_text.trim();
        if code_text.is_empty() {
            continue;
        }
        let code: i32 = code_text
            .parse()
            .map_err(|_| format!("DXF 组码格式不正确：{code_text}"))?;
        let Some(value_line) = next_line(data, &mut pos) else {
            return Err("DXF 在组码之后意外结束".into());
        };
        pairs.push(Pair {
            code,
            s: decode_bytes(value_line),
        });
    }
    Ok(pairs)
}

fn next_line<'a>(data: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    if *pos >= data.len() {
        return None;
    }
    let start = *pos;
    let mut end = start;
    while end < data.len() && data[end] != b'\n' {
        end += 1;
    }
    *pos = if end < data.len() { end + 1 } else { end };
    let mut line = &data[start..end];
    if line.last() == Some(&b'\r') {
        line = &line[..line.len() - 1];
    }
    Some(line)
}

fn decode_bytes(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn parse_binary(data: &[u8]) -> Result<Vec<Pair>, String> {
    const SIGNATURE: &[u8] = b"AutoCAD Binary DXF\r\n\x1a\0";
    if !data.starts_with(SIGNATURE) {
        return Err("不是有效的二进制 DXF".into());
    }
    let mut pos = SIGNATURE.len();
    let mut pairs = Vec::new();

    let read_u8 = |pos: &mut usize| -> Result<u8, String> {
        let byte = *data.get(*pos).ok_or("二进制 DXF 意外结束")?;
        *pos += 1;
        Ok(byte)
    };
    let read_exact = |pos: &mut usize, len: usize| -> Result<&[u8], String> {
        if *pos + len > data.len() {
            return Err("二进制 DXF 意外结束".into());
        }
        let slice = &data[*pos..*pos + len];
        *pos += len;
        Ok(slice)
    };
    let read_string = |pos: &mut usize| -> Result<String, String> {
        let start = *pos;
        while *pos < data.len() && data[*pos] != 0 {
            *pos += 1;
        }
        if *pos >= data.len() {
            return Err("二进制 DXF 字符串未结束".into());
        }
        let text = decode_bytes(&data[start..*pos]);
        *pos += 1;
        Ok(text)
    };

    while pos < data.len() {
        let first = read_u8(&mut pos)?;
        let code: i32 = if first == 255 {
            let bytes = read_exact(&mut pos, 2)?;
            u16::from_le_bytes([bytes[0], bytes[1]]) as i32
        } else {
            first as i32
        };
        let text = match code {
            0..=9
            | 100
            | 102
            | 105
            | 300..=309
            | 320..=369
            | 390..=399
            | 410..=419
            | 430..=439
            | 470..=479
            | 480..=481
            | 999
            | 1000..=1009 => read_string(&mut pos)?,
            10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059 => {
                let bytes = read_exact(&mut pos, 8)?;
                let value = f64::from_le_bytes(bytes.try_into().unwrap());
                format!("{value}")
            }
            60..=79 | 170..=179 | 270..=289 | 370..=389 | 400..=409 | 1060..=1070 => {
                let bytes = read_exact(&mut pos, 2)?;
                i16::from_le_bytes([bytes[0], bytes[1]]).to_string()
            }
            90..=99 | 420..=429 | 440..=459 | 1071 => {
                let bytes = read_exact(&mut pos, 4)?;
                i32::from_le_bytes(bytes.try_into().unwrap()).to_string()
            }
            160..=169 => {
                let bytes = read_exact(&mut pos, 8)?;
                i64::from_le_bytes(bytes.try_into().unwrap()).to_string()
            }
            290..=299 => read_u8(&mut pos)?.to_string(),
            310..=319 => {
                let len = read_u8(&mut pos)? as usize;
                let _ = read_exact(&mut pos, len)?;
                String::new()
            }
            // Unknown group codes: stop instead of silently misparsing.
            other => return Err(format!("二进制 DXF 含未知组码 {other}")),
        };
        let end = code == 0 && text == "EOF";
        pairs.push(Pair { code, s: text });
        if end {
            break;
        }
    }
    Ok(pairs)
}

// ---------------------------------------------------------------------------
// Entity reading

fn read_entity(pairs: &[Pair], idx: &mut usize) -> Option<(String, Vec<Pair>)> {
    if *idx >= pairs.len() {
        return None;
    }
    // Find the next 0 group; tolerate stray non-zero pairs between entities.
    while *idx < pairs.len() && pairs[*idx].code != 0 {
        *idx += 1;
    }
    if *idx >= pairs.len() {
        return None;
    }
    let name = pairs[*idx].s.trim().to_ascii_uppercase();
    *idx += 1;
    let mut fields = Vec::new();
    while *idx < pairs.len() && pairs[*idx].code != 0 {
        fields.push(pairs[*idx].clone());
        *idx += 1;
    }
    Some((name, fields))
}

fn skip_section(pairs: &[Pair], idx: &mut usize) {
    while let Some((name, _)) = read_entity(pairs, idx) {
        if name == "ENDSEC" || name == "EOF" {
            break;
        }
    }
}

fn parse_tables(pairs: &[Pair], idx: &mut usize, layers: &mut HashMap<String, LayerStyle>) {
    loop {
        let Some((name, fields)) = read_entity(pairs, idx) else {
            return;
        };
        match name.as_str() {
            "ENDSEC" | "EOF" => return,
            "LAYER" => {
                let layer_name = first_s(&fields, 2);
                if layer_name.is_empty() {
                    continue;
                }
                let raw_color = first_i(&fields, 62).unwrap_or(7);
                let off = raw_color < 0;
                let aci = raw_color.unsigned_abs().min(255) as u8;
                let linetype = {
                    let value = first_s(&fields, 6);
                    if value.is_empty() {
                        "CONTINUOUS".to_string()
                    } else {
                        value.to_ascii_uppercase()
                    }
                };
                layers.insert(
                    normalize_layer(&layer_name),
                    LayerStyle {
                        color: ColorRef::Aci(aci),
                        linetype,
                        off,
                    },
                );
            }
            _ => {}
        }
    }
}

fn parse_blocks(
    pairs: &[Pair],
    idx: &mut usize,
    blocks: &mut HashMap<String, Block>,
    ctx: &mut Ctx,
) {
    loop {
        let Some((name, fields)) = read_entity(pairs, idx) else {
            return;
        };
        match name.as_str() {
            "ENDSEC" | "EOF" => return,
            "BLOCK" => {
                let block_name = first_s(&fields, 2).to_ascii_uppercase();
                let base = [
                    first_f64(&fields, 10).unwrap_or(0.0),
                    first_f64(&fields, 20).unwrap_or(0.0),
                ];
                let mut prims = Vec::new();
                while let Some((child, child_fields)) = read_entity(pairs, idx) {
                    if child == "ENDBLK" || child == "ENDSEC" || child == "EOF" {
                        break;
                    }
                    parse_entity(child, child_fields, pairs, idx, ctx, &mut prims);
                }
                if !block_name.is_empty() {
                    blocks.insert(block_name, Block { base, prims });
                }
            }
            _ => {}
        }
    }
}

fn parse_entities(pairs: &[Pair], idx: &mut usize, ctx: &mut Ctx, stops: &[&str]) -> Vec<RawPrim> {
    let mut prims = Vec::new();
    while let Some((name, fields)) = read_entity(pairs, idx) {
        if stops.iter().any(|stop| *stop == name) || name == "EOF" {
            break;
        }
        parse_entity(name, fields, pairs, idx, ctx, &mut prims);
    }
    prims
}

fn parse_entity(
    name: String,
    fields: Vec<Pair>,
    pairs: &[Pair],
    idx: &mut usize,
    ctx: &mut Ctx,
    out: &mut Vec<RawPrim>,
) {
    let layer = {
        let value = first_s(&fields, 8);
        if value.is_empty() {
            "0".to_string()
        } else {
            normalize_layer(&value)
        }
    };
    let color = entity_color(&fields);
    let linetype = {
        let value = first_s(&fields, 6).to_ascii_uppercase();
        if value.is_empty() || value == "BYLAYER" {
            String::new()
        } else {
            value
        }
    };
    let width = match first_i(&fields, 370) {
        Some(value) if value > 0 => (value as f32) / 100.0,
        _ => 0.25,
    };
    let push_stroke = |pts: Vec<[f64; 2]>, out: &mut Vec<RawPrim>| {
        if pts.len() >= 2 {
            out.push(RawPrim::Stroke {
                pts,
                color,
                layer: layer.clone(),
                width,
                linetype: linetype.clone(),
            });
        }
    };

    match name.as_str() {
        "LINE" => {
            let p1 = [
                first_f64(&fields, 10).unwrap_or(0.0),
                first_f64(&fields, 20).unwrap_or(0.0),
            ];
            let p2 = [
                first_f64(&fields, 11).unwrap_or(0.0),
                first_f64(&fields, 21).unwrap_or(0.0),
            ];
            push_stroke(vec![p1, p2], out);
        }
        "CIRCLE" => {
            let center = [
                first_f64(&fields, 10).unwrap_or(0.0),
                first_f64(&fields, 20).unwrap_or(0.0),
            ];
            let radius = first_f64(&fields, 40).unwrap_or(0.0).abs();
            if radius > 0.0 {
                let n = 96;
                let mut pts = Vec::with_capacity(n + 1);
                for i in 0..=n {
                    let a = std::f64::consts::TAU * i as f64 / n as f64;
                    pts.push([center[0] + radius * a.cos(), center[1] + radius * a.sin()]);
                }
                push_stroke(pts, out);
            }
        }
        "ARC" => {
            let center = [
                first_f64(&fields, 10).unwrap_or(0.0),
                first_f64(&fields, 20).unwrap_or(0.0),
            ];
            let radius = first_f64(&fields, 40).unwrap_or(0.0).abs();
            let start = first_f64(&fields, 50).unwrap_or(0.0).to_radians();
            let end = first_f64(&fields, 51).unwrap_or(360.0).to_radians();
            if radius > 0.0 {
                let mut sweep = (end - start) % std::f64::consts::TAU;
                if sweep <= 0.0 {
                    sweep += std::f64::consts::TAU;
                }
                let n = ((sweep / std::f64::consts::TAU) * 96.0).ceil().max(8.0) as usize;
                let mut pts = Vec::with_capacity(n + 1);
                for i in 0..=n {
                    let a = start + sweep * i as f64 / n as f64;
                    pts.push([center[0] + radius * a.cos(), center[1] + radius * a.sin()]);
                }
                push_stroke(pts, out);
            }
        }
        "ELLIPSE" => {
            let center = [
                first_f64(&fields, 10).unwrap_or(0.0),
                first_f64(&fields, 20).unwrap_or(0.0),
            ];
            let major = [
                first_f64(&fields, 11).unwrap_or(1.0),
                first_f64(&fields, 21).unwrap_or(0.0),
            ];
            let ratio = first_f64(&fields, 40).unwrap_or(1.0).abs();
            let start = first_f64(&fields, 41).unwrap_or(0.0);
            let end = first_f64(&fields, 42).unwrap_or(std::f64::consts::TAU);
            let mut sweep = (end - start) % std::f64::consts::TAU;
            if sweep <= 0.0 {
                sweep += std::f64::consts::TAU;
            }
            let minor = [-major[1] * ratio, major[0] * ratio];
            let n = ((sweep / std::f64::consts::TAU) * 128.0).ceil().max(16.0) as usize;
            let mut pts = Vec::with_capacity(n + 1);
            for i in 0..=n {
                let t = start + sweep * i as f64 / n as f64;
                pts.push([
                    center[0] + major[0] * t.cos() + minor[0] * t.sin(),
                    center[1] + major[1] * t.cos() + minor[1] * t.sin(),
                ]);
            }
            push_stroke(pts, out);
        }
        "LWPOLYLINE" => {
            let closed = first_i(&fields, 70).unwrap_or(0) & 1 != 0;
            let mut verts: Vec<(f64, f64, f64)> = Vec::new();
            let mut cur: Option<(f64, f64, f64)> = None;
            for pair in &fields {
                match pair.code {
                    10 => {
                        if let Some(v) = cur.take() {
                            verts.push(v);
                        }
                        cur = Some((pair.f().unwrap_or(0.0), 0.0, 0.0));
                    }
                    20 => {
                        if let Some(v) = cur.as_mut() {
                            v.1 = pair.f().unwrap_or(0.0);
                        }
                    }
                    42 => {
                        if let Some(v) = cur.as_mut() {
                            v.2 = pair.f().unwrap_or(0.0);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(v) = cur.take() {
                verts.push(v);
            }
            let pts = polyline_points(&verts, closed);
            push_stroke(pts, out);
        }
        "POLYLINE" => {
            let flags = first_i(&fields, 70).unwrap_or(0);
            let closed = flags & 1 != 0;
            let polyface = flags & 64 != 0;
            let mut verts: Vec<(f64, f64, f64)> = Vec::new();
            while let Some((child, child_fields)) = read_entity(pairs, idx) {
                match child.as_str() {
                    "VERTEX" => {
                        if polyface {
                            continue;
                        }
                        let x = first_f64(&child_fields, 10).unwrap_or(0.0);
                        let y = first_f64(&child_fields, 20).unwrap_or(0.0);
                        let bulge = first_f64(&child_fields, 42).unwrap_or(0.0);
                        verts.push((x, y, bulge));
                    }
                    "SEQEND" => break,
                    "ENDSEC" | "EOF" => break,
                    _ => {}
                }
            }
            if polyface {
                ctx.skip("POLYFACE");
            } else {
                let pts = polyline_points(&verts, closed);
                push_stroke(pts, out);
            }
        }
        "SPLINE" => {
            if let Some(pts) = spline_points(&fields) {
                push_stroke(pts, out);
            }
        }
        "SOLID" | "TRACE" => {
            let p1 = [
                first_f64(&fields, 10).unwrap_or(0.0),
                first_f64(&fields, 20).unwrap_or(0.0),
            ];
            let p2 = [
                first_f64(&fields, 11).unwrap_or(0.0),
                first_f64(&fields, 21).unwrap_or(0.0),
            ];
            let p3 = [
                first_f64(&fields, 12).unwrap_or(0.0),
                first_f64(&fields, 22).unwrap_or(0.0),
            ];
            let p4 = [
                first_f64(&fields, 13).unwrap_or(p3[0]),
                first_f64(&fields, 23).unwrap_or(p3[1]),
            ];
            // SOLID/TRACE store the quad as p1, p2, p4, p3.
            let mut loop_pts = vec![p1, p2, p4, p3];
            if (p4[0] - p3[0]).abs() < 1e-12 && (p4[1] - p3[1]).abs() < 1e-12 {
                loop_pts.pop();
            }
            out.push(RawPrim::Fill {
                loops: vec![loop_pts],
                color,
                layer,
                pattern: None,
            });
        }
        "3DFACE" => {
            let p1 = [
                first_f64(&fields, 10).unwrap_or(0.0),
                first_f64(&fields, 20).unwrap_or(0.0),
            ];
            let p2 = [
                first_f64(&fields, 11).unwrap_or(0.0),
                first_f64(&fields, 21).unwrap_or(0.0),
            ];
            let p3 = [
                first_f64(&fields, 12).unwrap_or(0.0),
                first_f64(&fields, 22).unwrap_or(0.0),
            ];
            let p4 = [
                first_f64(&fields, 13).unwrap_or(p3[0]),
                first_f64(&fields, 23).unwrap_or(p3[1]),
            ];
            let mut pts = vec![p1, p2, p3];
            if (p4[0] - p3[0]).abs() > 1e-12 || (p4[1] - p3[1]).abs() > 1e-12 {
                pts.push(p4);
            }
            pts.push(p1);
            push_stroke(pts, out);
        }
        "POINT" => {
            let p = [
                first_f64(&fields, 10).unwrap_or(0.0),
                first_f64(&fields, 20).unwrap_or(0.0),
            ];
            let s = (first_f64(&fields, 40).unwrap_or(1.0) * 0.5)
                .abs()
                .max(1e-6);
            push_stroke(vec![[p[0] - s, p[1]], [p[0] + s, p[1]]], out);
            push_stroke(vec![[p[0], p[1] - s], [p[0], p[1] + s]], out);
        }
        "TEXT" => {
            let height = first_f64(&fields, 40).unwrap_or(2.5).abs();
            let mut text = first_s(&fields, 1);
            text = decode_dxf_text(&text);
            if text.trim().is_empty() || height <= 0.0 {
                return;
            }
            let halign = first_i(&fields, 72).unwrap_or(0).clamp(0, 5) as u8;
            let valign = first_i(&fields, 73).unwrap_or(0).clamp(0, 3) as u8;
            let at10 = [
                first_f64(&fields, 10).unwrap_or(0.0),
                first_f64(&fields, 20).unwrap_or(0.0),
            ];
            let at11 = match (first_f64(&fields, 11), first_f64(&fields, 21)) {
                (Some(x), Some(y)) => Some([x, y]),
                _ => None,
            };
            let at = if halign == 0 && valign == 0 {
                at10
            } else {
                at11.unwrap_or(at10)
            };
            out.push(RawPrim::Text {
                at,
                height,
                rot: first_f64(&fields, 50).unwrap_or(0.0),
                text,
                color,
                layer,
                halign,
                valign,
            });
        }
        "MTEXT" => {
            let height = first_f64(&fields, 40).unwrap_or(2.5).abs();
            let at = [
                first_f64(&fields, 10).unwrap_or(0.0),
                first_f64(&fields, 20).unwrap_or(0.0),
            ];
            let mut raw_text = String::new();
            for pair in &fields {
                if pair.code == 1 || pair.code == 3 {
                    raw_text.push_str(&pair.s);
                }
            }
            let lines = clean_mtext(&raw_text);
            let lines: Vec<String> = lines
                .into_iter()
                .filter(|line| !line.trim().is_empty())
                .collect();
            if lines.is_empty() || height <= 0.0 {
                return;
            }
            let rot = match first_f64(&fields, 50) {
                Some(angle) => angle,
                None => {
                    let dx = first_f64(&fields, 11).unwrap_or(1.0);
                    let dy = first_f64(&fields, 21).unwrap_or(0.0);
                    if dx.abs() + dy.abs() < 1e-12 {
                        0.0
                    } else {
                        dy.atan2(dx).to_degrees()
                    }
                }
            };
            let attachment = first_i(&fields, 71).unwrap_or(1).clamp(1, 9) as u8;
            let halign = match attachment {
                1 | 4 | 7 => 0,
                2 | 5 | 8 => 1,
                _ => 2,
            };
            let spacing = height * 1.5;
            let count = lines.len() as f64;
            let y_shift = match attachment {
                1..=3 => 0.0,
                4..=6 => (count - 1.0) * spacing * 0.5,
                _ => (count - 1.0) * spacing,
            };
            let rad = rot.to_radians();
            for (i, line) in lines.into_iter().enumerate() {
                let offset = y_shift - i as f64 * spacing;
                let pos = [at[0] - offset * rad.sin(), at[1] + offset * rad.cos()];
                out.push(RawPrim::Text {
                    at: pos,
                    height,
                    rot,
                    text: line,
                    color,
                    layer: layer.clone(),
                    halign,
                    valign: 0,
                });
            }
        }
        "INSERT" => {
            let block_name = first_s(&fields, 2).to_ascii_uppercase();
            if block_name.is_empty() {
                return;
            }
            let sx = first_f64(&fields, 41).unwrap_or(1.0);
            let sy = first_f64(&fields, 42).unwrap_or(sx);
            let cols = first_i(&fields, 70).unwrap_or(1).clamp(1, 10_000) as i32;
            let rows = first_i(&fields, 71).unwrap_or(1).clamp(1, 10_000) as i32;
            out.push(RawPrim::Insert {
                name: block_name,
                at: [
                    first_f64(&fields, 10).unwrap_or(0.0),
                    first_f64(&fields, 20).unwrap_or(0.0),
                ],
                sx: if sx.abs() < 1e-12 { 1.0 } else { sx },
                sy: if sy.abs() < 1e-12 { 1.0 } else { sy },
                rot: first_f64(&fields, 50).unwrap_or(0.0),
                cols,
                rows,
                col_space: first_f64(&fields, 44).unwrap_or(0.0),
                row_space: first_f64(&fields, 45).unwrap_or(0.0),
                color,
                layer,
            });
        }
        "DIMENSION" => {
            let block_name = first_s(&fields, 2).to_ascii_uppercase();
            if !block_name.is_empty() {
                out.push(RawPrim::RawBlock {
                    name: block_name,
                    color,
                    layer,
                });
            } else {
                ctx.skip("DIMENSION");
            }
        }
        "LEADER" => {
            let pts = collect_points(&fields, 10, 20);
            push_stroke(pts, out);
        }
        "HATCH" => {
            if let Some((loops, pattern)) = parse_hatch(&fields, ctx) {
                if !loops.is_empty() {
                    out.push(RawPrim::Fill {
                        loops,
                        color,
                        layer,
                        pattern,
                    });
                }
            }
        }
        "RAY" | "XLINE" => {
            ctx.skip("RAY");
        }
        "ATTDEF" | "ATTRIB" | "SEQEND" | "VERTEX" | "ENDBLK" | "ENDSEC" | "BLOCK" | "VIEWPORT"
        | "ACAD_PROXY_ENTITY" => {}
        other => {
            let upper = other.to_ascii_uppercase();
            if matches!(
                upper.as_str(),
                "3DSOLID"
                    | "REGION"
                    | "BODY"
                    | "SURFACE"
                    | "EXTRUDEDSURFACE"
                    | "LOFTEDSURFACE"
                    | "REVOLVEDSURFACE"
                    | "SWEPTSURFACE"
                    | "PLANESURFACE"
                    | "MESH"
                    | "IMAGE"
                    | "UNDERLAY"
                    | "PDFUNDERLAY"
                    | "DWFUNDERLAY"
                    | "DGNUNDERLAY"
                    | "WIPEOUT"
            ) {
                ctx.skip(&upper);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Entity helpers

fn first_f64(fields: &[Pair], code: i32) -> Option<f64> {
    fields.iter().find(|p| p.code == code).and_then(Pair::f)
}

fn first_i(fields: &[Pair], code: i32) -> Option<i64> {
    fields.iter().find(|p| p.code == code).and_then(Pair::i)
}

fn first_s(fields: &[Pair], code: i32) -> String {
    fields
        .iter()
        .find(|p| p.code == code)
        .map(|p| p.s.trim().to_string())
        .unwrap_or_default()
}

fn normalize_layer(name: &str) -> String {
    name.trim().to_ascii_uppercase()
}

fn entity_color(fields: &[Pair]) -> ColorRef {
    if let Some(rgb) = first_i(fields, 420) {
        return ColorRef::Rgb((rgb as u32) & 0x00FF_FFFF);
    }
    match first_i(fields, 62) {
        Some(0) => ColorRef::ByBlock,
        None | Some(256) => ColorRef::ByLayer,
        Some(value) => ColorRef::Aci(value.unsigned_abs().min(255) as u8),
    }
}

fn collect_points(fields: &[Pair], cx: i32, cy: i32) -> Vec<[f64; 2]> {
    let mut points = Vec::new();
    let mut x: Option<f64> = None;
    for pair in fields {
        if pair.code == cx {
            if let Some(prev) = x.take() {
                points.push([prev, 0.0]);
            }
            x = pair.f();
        } else if pair.code == cy {
            if let Some(px) = x.take() {
                points.push([px, pair.f().unwrap_or(0.0)]);
            }
        }
    }
    if let Some(px) = x {
        points.push([px, 0.0]);
    }
    points
}

fn polyline_points(verts: &[(f64, f64, f64)], closed: bool) -> Vec<[f64; 2]> {
    if verts.len() < 2 {
        return Vec::new();
    }
    let mut pts = Vec::new();
    let n = verts.len();
    let edges = if closed { n } else { n - 1 };
    pts.push([verts[0].0, verts[0].1]);
    for i in 0..edges {
        let a = &verts[i];
        let b = &verts[(i + 1) % n];
        let p1 = [a.0, a.1];
        let p2 = [b.0, b.1];
        append_bulge(&mut pts, p1, p2, a.2);
    }
    pts
}

fn append_bulge(out: &mut Vec<[f64; 2]>, p1: [f64; 2], p2: [f64; 2], bulge: f64) {
    if bulge.abs() < 1e-9 {
        out.push(p2);
        return;
    }
    let dx = p2[0] - p1[0];
    let dy = p2[1] - p1[1];
    let chord = dx.hypot(dy);
    if chord < 1e-12 {
        out.push(p2);
        return;
    }
    let theta = 4.0 * bulge.atan();
    let half = theta * 0.5;
    let tan_half = half.tan();
    if tan_half.abs() < 1e-12 {
        out.push(p2);
        return;
    }
    let h = (chord * 0.5) / tan_half;
    let mx = (p1[0] + p2[0]) * 0.5;
    let my = (p1[1] + p2[1]) * 0.5;
    let nx = -dy / chord;
    let ny = dx / chord;
    let center = [mx + nx * h, my + ny * h];
    let radius = (p1[0] - center[0]).hypot(p1[1] - center[1]);
    let start = (p1[1] - center[1]).atan2(p1[0] - center[0]);
    let n = ((theta.abs() / std::f64::consts::TAU) * 96.0)
        .ceil()
        .max(4.0) as usize;
    for i in 1..=n {
        let a = start + theta * i as f64 / n as f64;
        out.push([center[0] + radius * a.cos(), center[1] + radius * a.sin()]);
    }
}

fn spline_points(fields: &[Pair]) -> Option<Vec<[f64; 2]>> {
    let degree = first_i(fields, 71).unwrap_or(3).clamp(1, 12) as usize;
    let knots: Vec<f64> = fields
        .iter()
        .filter(|p| p.code == 40)
        .filter_map(Pair::f)
        .collect();
    let ctrl = collect_points(fields, 10, 20);
    let weights: Vec<f64> = fields
        .iter()
        .filter(|p| p.code == 42)
        .filter_map(Pair::f)
        .collect();
    let fit = collect_points(fields, 11, 21);
    let closed = first_i(fields, 70).unwrap_or(0) & 1 != 0;

    if ctrl.len() > degree && knots.len() > ctrl.len() + degree {
        let n = ctrl.len();
        let first_u = knots[degree];
        let last_u = knots[n];
        let weights: Vec<f64> = if weights.len() == n {
            weights
        } else {
            vec![1.0; n]
        };
        let samples = (n * 24).clamp(32, 400);
        let mut pts = Vec::with_capacity(samples + 1);
        for i in 0..=samples {
            let u = first_u + (last_u - first_u) * i as f64 / samples as f64;
            pts.push(bspline_at(&ctrl, &weights, &knots, degree, u));
        }
        if closed && pts.first() != pts.last() {
            if let Some(first) = pts.first().copied() {
                pts.push(first);
            }
        }
        return Some(pts);
    }
    if fit.len() >= 2 {
        return Some(fit);
    }
    if ctrl.len() >= 2 {
        return Some(ctrl);
    }
    None
}

fn bspline_at(
    ctrl: &[[f64; 2]],
    weights: &[f64],
    knots: &[f64],
    degree: usize,
    u: f64,
) -> [f64; 2] {
    let n = ctrl.len();
    if n == 0 {
        return [0.0, 0.0];
    }
    let u = u.clamp(knots[degree], knots[n]);
    let mut k = degree;
    for i in degree..n {
        if u >= knots[i] && u <= knots[i + 1] {
            k = i;
            break;
        }
        if i + 1 == n {
            k = i;
        }
    }
    let mut d: Vec<[f64; 3]> = Vec::with_capacity(degree + 1);
    for j in 0..=degree {
        let idx = k + j - degree;
        let w = weights.get(idx).copied().unwrap_or(1.0);
        let p = ctrl[idx];
        d.push([p[0] * w, p[1] * w, w]);
    }
    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let idx = k + j - degree;
            let left = knots[idx];
            let right = knots[idx + degree + 1 - r];
            let denom = right - left;
            let alpha = if denom.abs() < 1e-12 {
                0.0
            } else {
                (u - left) / denom
            };
            let prev = d[j - 1];
            let cur = d[j];
            d[j] = [
                prev[0] * (1.0 - alpha) + cur[0] * alpha,
                prev[1] * (1.0 - alpha) + cur[1] * alpha,
                prev[2] * (1.0 - alpha) + cur[2] * alpha,
            ];
        }
    }
    let p = d[degree];
    let w = if p[2].abs() < 1e-12 { 1.0 } else { p[2] };
    [p[0] / w, p[1] / w]
}

fn decode_dxf_text(text: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' && i + 2 < chars.len() && chars[i + 1] == '%' {
            match chars[i + 2].to_ascii_lowercase() {
                'd' => {
                    out.push('°');
                    i += 3;
                    continue;
                }
                'c' => {
                    out.push('⌀');
                    i += 3;
                    continue;
                }
                'p' => {
                    out.push('±');
                    i += 3;
                    continue;
                }
                '%' => {
                    out.push('%');
                    i += 3;
                    continue;
                }
                _ => {}
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn clean_mtext(raw: &str) -> Vec<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                if i + 1 >= chars.len() {
                    break;
                }
                let next = chars[i + 1];
                match next {
                    'P' | 'p' => {
                        out.push('\n');
                        i += 2;
                    }
                    '\\' | '{' | '}' => {
                        out.push(next);
                        i += 2;
                    }
                    '~' => {
                        out.push(' ');
                        i += 2;
                    }
                    'U' | 'u' => {
                        // \U+XXXX
                        if i + 6 < chars.len() && chars[i + 2] == '+' {
                            let hex: String = chars[i + 3..i + 7].iter().collect();
                            if let Ok(code) = u32::from_str_radix(&hex, 16) {
                                if let Some(ch) = char::from_u32(code) {
                                    out.push(ch);
                                }
                            }
                            i += 7;
                        } else {
                            i += 2;
                        }
                    }
                    'L' | 'l' | 'O' | 'o' | 'K' | 'k' => {
                        i += 2;
                    }
                    _ => {
                        // Formatting switch with parameters: \fArial|b1|i0; or \H2.5x;
                        let mut j = i + 1;
                        while j < chars.len() && chars[j] != ';' && chars[j] != ' ' {
                            if chars[j] == '\\' || chars[j] == '{' || chars[j] == '}' {
                                break;
                            }
                            j += 1;
                        }
                        if j < chars.len() && chars[j] == ';' {
                            i = j + 1;
                        } else {
                            i += 2;
                        }
                    }
                }
            }
            '{' | '}' => {
                i += 1;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out.split('\n')
        .map(|line| line.trim_end().to_string())
        .collect()
}

type HatchShape = (Vec<Vec<[f64; 2]>>, Option<String>);

fn parse_hatch(fields: &[Pair], ctx: &mut Ctx) -> Option<HatchShape> {
    let solid_flag = first_i(fields, 70).unwrap_or(0) == 1;
    let pattern_name = {
        let name = first_s(fields, 2).to_ascii_uppercase();
        if name.is_empty() || name == "SOLID" || solid_flag {
            None
        } else {
            Some(name)
        }
    };

    // Split path definitions at every group 92.
    let mut path_starts = Vec::new();
    for (i, pair) in fields.iter().enumerate() {
        if pair.code == 92 {
            path_starts.push(i);
        }
    }
    if path_starts.is_empty() {
        return None;
    }

    let mut loops: Vec<Vec<[f64; 2]>> = Vec::new();
    for (idx, start) in path_starts.iter().enumerate() {
        let end = path_starts.get(idx + 1).copied().unwrap_or(fields.len());
        let slice = &fields[*start..end];
        let flags = slice[0].i().unwrap_or(0);
        let mut loop_pts: Vec<[f64; 2]> = Vec::new();

        if flags & 2 != 0 {
            // Polyline boundary path.
            let mut verts: Vec<(f64, f64, f64)> = Vec::new();
            let mut cur: Option<(f64, f64, f64)> = None;
            let mut closed = false;
            for pair in slice.iter().skip(1) {
                match pair.code {
                    70 => {}
                    73 => closed = pair.i().unwrap_or(0) != 0,
                    10 => {
                        if let Some(v) = cur.take() {
                            verts.push(v);
                        }
                        cur = Some((pair.f().unwrap_or(0.0), 0.0, 0.0));
                    }
                    20 => {
                        if let Some(v) = cur.as_mut() {
                            v.1 = pair.f().unwrap_or(0.0);
                        }
                    }
                    42 => {
                        if let Some(v) = cur.as_mut() {
                            v.2 = pair.f().unwrap_or(0.0);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(v) = cur.take() {
                verts.push(v);
            }
            loop_pts = polyline_points(&verts, closed);
        } else {
            // Edge boundary path: a sequence of edge definitions, each starting
            // with group 72 (edge type).
            let mut edges: Vec<&[Pair]> = Vec::new();
            let mut edge_starts = Vec::new();
            for (i, pair) in slice.iter().enumerate().skip(1) {
                if pair.code == 72 {
                    edge_starts.push(i);
                }
            }
            for (i, start) in edge_starts.iter().enumerate() {
                let end = edge_starts.get(i + 1).copied().unwrap_or(slice.len());
                edges.push(&slice[*start..end]);
            }
            for edge in edges {
                let edge_type = edge[0].i().unwrap_or(0);
                match edge_type {
                    1 => {
                        let p1 = [
                            first_f64(edge, 10).unwrap_or(0.0),
                            first_f64(edge, 20).unwrap_or(0.0),
                        ];
                        let p2 = [
                            first_f64(edge, 11).unwrap_or(0.0),
                            first_f64(edge, 21).unwrap_or(0.0),
                        ];
                        if loop_pts.last() != Some(&p1) {
                            loop_pts.push(p1);
                        }
                        loop_pts.push(p2);
                    }
                    2 => {
                        let center = [
                            first_f64(edge, 10).unwrap_or(0.0),
                            first_f64(edge, 20).unwrap_or(0.0),
                        ];
                        let radius = first_f64(edge, 40).unwrap_or(0.0).abs();
                        let start = first_f64(edge, 50).unwrap_or(0.0).to_radians();
                        let end = first_f64(edge, 51).unwrap_or(360.0).to_radians();
                        let ccw = first_i(edge, 73).unwrap_or(1) != 0;
                        if radius > 0.0 {
                            let mut sweep = (end - start) % std::f64::consts::TAU;
                            if sweep <= 0.0 {
                                sweep += std::f64::consts::TAU;
                            }
                            let sweep = if ccw {
                                sweep
                            } else {
                                sweep - std::f64::consts::TAU
                            };
                            let n = ((sweep.abs() / std::f64::consts::TAU) * 96.0)
                                .ceil()
                                .max(4.0) as usize;
                            for i in 0..=n {
                                let a = start + sweep * i as f64 / n as f64;
                                let p =
                                    [center[0] + radius * a.cos(), center[1] + radius * a.sin()];
                                if loop_pts.last() != Some(&p) {
                                    loop_pts.push(p);
                                }
                            }
                        }
                    }
                    3 => {
                        let center = [
                            first_f64(edge, 10).unwrap_or(0.0),
                            first_f64(edge, 20).unwrap_or(0.0),
                        ];
                        let major = [
                            first_f64(edge, 11).unwrap_or(1.0),
                            first_f64(edge, 21).unwrap_or(0.0),
                        ];
                        let ratio = first_f64(edge, 40).unwrap_or(1.0).abs();
                        let start = first_f64(edge, 50).unwrap_or(0.0).to_radians();
                        let end = first_f64(edge, 51).unwrap_or(360.0).to_radians();
                        let mut sweep = (end - start) % std::f64::consts::TAU;
                        if sweep <= 0.0 {
                            sweep += std::f64::consts::TAU;
                        }
                        let minor = [-major[1] * ratio, major[0] * ratio];
                        let n = ((sweep.abs() / std::f64::consts::TAU) * 96.0)
                            .ceil()
                            .max(4.0) as usize;
                        for i in 0..=n {
                            let t = start + sweep * i as f64 / n as f64;
                            let p = [
                                center[0] + major[0] * t.cos() + minor[0] * t.sin(),
                                center[1] + major[1] * t.cos() + minor[1] * t.sin(),
                            ];
                            if loop_pts.last() != Some(&p) {
                                loop_pts.push(p);
                            }
                        }
                    }
                    4 => {
                        // Spline edge: reuse the regular spline sampler by
                        // translating group indices.
                        let mut mapped = Vec::new();
                        for pair in edge.iter().skip(1) {
                            let code = match pair.code {
                                94 => 71, // degree
                                73 | 74 | 95 | 96 | 97 => 0,
                                11 => 11,
                                21 => 21,
                                other => other,
                            };
                            if code != 0 {
                                mapped.push(Pair {
                                    code,
                                    s: pair.s.clone(),
                                });
                            }
                        }
                        if let Some(mut pts) = spline_points(&mapped) {
                            if pts.len() >= 2 {
                                if let Some(first) = pts.first().copied() {
                                    if loop_pts.last() != Some(&first) {
                                        loop_pts.push(first);
                                    }
                                    loop_pts.extend(pts.drain(1..));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if loop_pts.len() >= 3 {
            loops.push(loop_pts);
        }
    }
    if loops.is_empty() {
        if solid_flag {
            ctx.skip("HATCH");
        }
        return None;
    }
    Some((loops, pattern_name))
}

// ---------------------------------------------------------------------------
// Block expansion

#[derive(Clone, Copy, Debug)]
struct Xf {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

impl Xf {
    fn identity() -> Self {
        Xf {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        }
    }
    fn translate(x: f64, y: f64) -> Self {
        Xf {
            tx: x,
            ty: y,
            ..Self::identity()
        }
    }
    fn insert(at: [f64; 2], sx: f64, sy: f64, rot_deg: f64) -> Self {
        let (sin, cos) = rot_deg.to_radians().sin_cos();
        Xf {
            a: cos * sx,
            b: -sin * sy,
            c: sin * sx,
            d: cos * sy,
            tx: at[0],
            ty: at[1],
        }
    }
    fn mul(self, other: Xf) -> Xf {
        // self * other
        Xf {
            a: self.a * other.a + self.b * other.c,
            b: self.a * other.b + self.b * other.d,
            c: self.c * other.a + self.d * other.c,
            d: self.c * other.b + self.d * other.d,
            tx: self.a * other.tx + self.b * other.ty + self.tx,
            ty: self.c * other.tx + self.d * other.ty + self.ty,
        }
    }
    fn point(self, p: [f64; 2]) -> [f64; 2] {
        [
            self.a * p[0] + self.b * p[1] + self.tx,
            self.c * p[0] + self.d * p[1] + self.ty,
        ]
    }
    fn vector(self, v: [f64; 2]) -> [f64; 2] {
        [self.a * v[0] + self.b * v[1], self.c * v[0] + self.d * v[1]]
    }
}

fn layer_off(layers: &HashMap<String, LayerStyle>, layer: &str) -> bool {
    layers.get(layer).map(|style| style.off).unwrap_or(false)
}

fn effective_layer(layer: &str, inherited: &str) -> String {
    if layer == "0" && !inherited.is_empty() {
        inherited.to_string()
    } else {
        layer.to_string()
    }
}

fn inherit_color(color: ColorRef, ctx_color: ColorRef) -> ColorRef {
    match color {
        ColorRef::ByBlock => match ctx_color {
            ColorRef::ByBlock => ColorRef::ByLayer,
            other => other,
        },
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
fn expand_prim(
    prim: RawPrim,
    parent: Xf,
    inherited_layer: &str,
    ctx_color: ColorRef,
    blocks: &HashMap<String, Block>,
    layers: &HashMap<String, LayerStyle>,
    ctx: &mut Ctx,
    depth: usize,
    stack: &mut Vec<String>,
    out: &mut Vec<Prim>,
) {
    if depth > 12 {
        ctx.skip("INSERT");
        return;
    }
    match prim {
        RawPrim::Stroke {
            pts,
            color,
            layer,
            width,
            linetype,
        } => {
            let layer = effective_layer(&layer, inherited_layer);
            if layer_off(layers, &layer) {
                return;
            }
            let color = inherit_color(color, ctx_color);
            let pts: Vec<[f64; 2]> = pts
                .into_iter()
                .map(|p| parent.point(p))
                .filter(|p| p[0].is_finite() && p[1].is_finite())
                .collect();
            if pts.len() < 2 {
                return;
            }
            let linetype = if linetype.is_empty() {
                layers
                    .get(&layer)
                    .map(|s| s.linetype.clone())
                    .unwrap_or_default()
            } else {
                linetype
            };
            let scale = parent.det_scale();
            out.push(Prim::Stroke {
                pts,
                color,
                layer,
                width: (width * scale as f32).max(0.05),
                dash: is_dashed(&linetype),
            });
        }
        RawPrim::Fill {
            loops,
            color,
            layer,
            pattern,
        } => {
            let layer = effective_layer(&layer, inherited_layer);
            if layer_off(layers, &layer) {
                return;
            }
            let color = inherit_color(color, ctx_color);
            let loops: Vec<Vec<[f64; 2]>> = loops
                .into_iter()
                .map(|lp| lp.into_iter().map(|p| parent.point(p)).collect())
                .filter(|lp: &Vec<[f64; 2]>| lp.len() >= 3)
                .collect();
            if loops.is_empty() {
                return;
            }
            out.push(Prim::Fill {
                loops,
                color,
                layer,
                pattern,
            });
        }
        RawPrim::Text {
            at,
            height,
            rot,
            text,
            color,
            layer,
            halign,
            valign,
        } => {
            let layer = effective_layer(&layer, inherited_layer);
            if layer_off(layers, &layer) {
                return;
            }
            let color = inherit_color(color, ctx_color);
            let at = parent.point(at);
            let y_scale = parent.c.hypot(parent.d);
            let x_scale = parent.a.hypot(parent.b);
            if y_scale < 1e-12 || x_scale < 1e-12 {
                return;
            }
            let rad = rot.to_radians();
            let dir = parent.vector([rad.cos(), rad.sin()]);
            let new_rot = dir[1].atan2(dir[0]).to_degrees();
            out.push(Prim::Text {
                at,
                height: (height * y_scale).abs(),
                rot: new_rot,
                text,
                color,
                layer,
                halign,
                valign,
            });
        }
        RawPrim::Insert {
            name,
            at,
            sx,
            sy,
            rot,
            cols,
            rows,
            col_space,
            row_space,
            color,
            layer,
        } => {
            let layer = effective_layer(&layer, inherited_layer);
            if layer_off(layers, &layer) {
                return;
            }
            let Some(block) = blocks.get(&name) else {
                ctx.missing_blocks.insert(name);
                return;
            };
            if stack.contains(&name) {
                return;
            }
            let insert_color = inherit_color(color, ctx_color);
            stack.push(name.clone());
            let base = Xf::translate(-block.base[0], -block.base[1]);
            let angle = rot.to_radians();
            for row in 0..rows.max(1) {
                for col in 0..cols.max(1) {
                    let local_x = col as f64 * col_space * sx;
                    let local_y = row as f64 * row_space * sy;
                    let offset_x = local_x * angle.cos() - local_y * angle.sin();
                    let offset_y = local_x * angle.sin() + local_y * angle.cos();
                    let cell_at = [at[0] + offset_x, at[1] + offset_y];
                    let local = Xf::insert(cell_at, sx, sy, rot).mul(base);
                    let total = parent.mul(local);
                    for child in &block.prims {
                        expand_prim(
                            child.clone(),
                            total,
                            &layer,
                            insert_color,
                            blocks,
                            layers,
                            ctx,
                            depth + 1,
                            stack,
                            out,
                        );
                    }
                }
            }
            stack.pop();
        }
        RawPrim::RawBlock { name, color, layer } => {
            let layer = effective_layer(&layer, inherited_layer);
            if layer_off(layers, &layer) {
                return;
            }
            let Some(block) = blocks.get(&name) else {
                ctx.missing_blocks.insert(name);
                return;
            };
            if stack.contains(&name) {
                return;
            }
            let color = inherit_color(color, ctx_color);
            stack.push(name.clone());
            let base = Xf::translate(-block.base[0], -block.base[1]);
            let total = parent.mul(base);
            for child in &block.prims {
                expand_prim(
                    child.clone(),
                    total,
                    &layer,
                    color,
                    blocks,
                    layers,
                    ctx,
                    depth + 1,
                    stack,
                    out,
                );
            }
            stack.pop();
        }
    }
}

impl Xf {
    fn det_scale(self) -> f64 {
        let det = (self.a * self.d - self.b * self.c).abs();
        det.sqrt()
    }
}

fn is_dashed(linetype: &str) -> bool {
    let name = linetype.to_ascii_uppercase();
    ["DASH", "HIDDEN", "CENTER", "DOT", "PHANTOM", "BORDER"]
        .iter()
        .any(|part| name.contains(part))
}

pub(crate) fn compute_bounds(prims: &[Prim]) -> [f64; 4] {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut add = |x: f64, y: f64| {
        if x.is_finite() && y.is_finite() {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    };
    for prim in prims {
        match prim {
            Prim::Stroke { pts, .. } => {
                for p in pts {
                    add(p[0], p[1]);
                }
            }
            Prim::Fill { loops, .. } => {
                for lp in loops {
                    for p in lp {
                        add(p[0], p[1]);
                    }
                }
            }
            Prim::Text {
                at,
                height,
                text,
                rot,
                ..
            } => {
                // Approximate extents: enough to keep text-only drawings from
                // collapsing to a point.
                let width = (text.chars().count() as f64) * height * 0.6;
                let rad = rot.to_radians();
                let dx = width * rad.cos();
                let dy = width * rad.sin();
                let ex = height * -rad.sin();
                let ey = height * rad.cos();
                add(at[0], at[1]);
                add(at[0] + dx, at[1] + dy);
                add(at[0] + ex, at[1] + ey);
                add(at[0] + dx + ex, at[1] + dy + ey);
            }
        }
    }
    if !min_x.is_finite() || !max_x.is_finite() {
        return [-1.0, -1.0, 1.0, 1.0];
    }
    if (max_x - min_x).abs() < 1e-9 {
        min_x -= 0.5;
        max_x += 0.5;
    }
    if (max_y - min_y).abs() < 1e-9 {
        min_y -= 0.5;
        max_y += 0.5;
    }
    [min_x, min_y, max_x, max_y]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulged_polyline_closes_cleanly() {
        let mut pts = vec![[0.0, 0.0]];
        append_bulge(&mut pts, [0.0, 0.0], [10.0, 0.0], 1.0);
        assert!(pts.len() > 10);
        let last = pts.last().unwrap();
        assert!((last[0] - 10.0).abs() < 1e-6 && last[1].abs() < 1e-6);
    }

    #[test]
    fn parses_small_ascii_document() {
        let dxf = "0\nSECTION\n2\nENTITIES\n0\nLINE\n8\n0\n10\n0\n20\n0\n11\n10\n21\n5\n0\nENDSEC\n0\nEOF\n";
        let parsed = parse_dxf(dxf.as_bytes()).unwrap();
        assert_eq!(parsed.prims.len(), 1);
        assert_eq!(parsed.bounds, [0.0, 0.0, 10.0, 5.0]);
    }
}
