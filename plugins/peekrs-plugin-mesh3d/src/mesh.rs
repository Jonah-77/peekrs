//! Mesh parsing for STL (ASCII / binary), Wavefront OBJ and 3MF.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

/// Rendering a million-triangle file in software would freeze the preview;
/// sample down above this limit and say so in the status bar.
const MAX_RENDER_TRIANGLES: usize = 80_000;

pub struct Model {
    /// Triangles normalised so the model's bounding sphere is the unit sphere.
    pub triangles: Vec<[[f32; 3]; 3]>,
    pub format: &'static str,
    pub triangle_count: usize,
    pub warnings: Vec<String>,
}

pub fn parse(path: &Path, bytes: &[u8]) -> Result<Model, String> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match extension.as_str() {
        "stl" => parse_stl(bytes),
        "obj" => parse_obj(bytes),
        "3mf" => parse_3mf(bytes),
        _ => Err("仅支持 STL、OBJ 与 3MF 格式".into()),
    }
}

fn build_model(
    triangles: Vec<[[f32; 3]; 3]>,
    format: &'static str,
    mut warnings: Vec<String>,
) -> Result<Model, String> {
    let triangles: Vec<[[f32; 3]; 3]> = triangles
        .into_iter()
        .filter(|triangle| {
            triangle
                .iter()
                .all(|vertex| vertex.iter().all(|v| v.is_finite()))
        })
        .collect();
    if triangles.is_empty() {
        return Err("模型中没有可显示的三角面".into());
    }
    let triangle_count = triangles.len();
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for triangle in &triangles {
        for vertex in triangle {
            for axis in 0..3 {
                min[axis] = min[axis].min(vertex[axis]);
                max[axis] = max[axis].max(vertex[axis]);
            }
        }
    }
    let center = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    let mut radius = 0.0f32;
    for triangle in &triangles {
        for vertex in triangle {
            let dx = vertex[0] - center[0];
            let dy = vertex[1] - center[1];
            let dz = vertex[2] - center[2];
            radius = radius.max((dx * dx + dy * dy + dz * dz).sqrt());
        }
    }
    if !radius.is_finite() || radius <= 1e-9 {
        return Err("模型尺寸为零，无法显示".into());
    }

    let mut triangles = triangles;
    if triangles.len() > MAX_RENDER_TRIANGLES {
        let stride = triangles.len().div_ceil(MAX_RENDER_TRIANGLES);
        triangles = triangles
            .into_iter()
            .enumerate()
            .filter_map(|(index, triangle)| (index % stride == 0).then_some(triangle))
            .collect();
        warnings.push(format!(
            "模型共 {triangle_count} 个三角面，已抽样显示 {} 个",
            triangles.len()
        ));
    }

    let normalize = |vertex: [f32; 3]| -> [f32; 3] {
        [
            (vertex[0] - center[0]) / radius,
            (vertex[1] - center[1]) / radius,
            (vertex[2] - center[2]) / radius,
        ]
    };
    let triangles = triangles
        .into_iter()
        .map(|triangle| {
            [
                normalize(triangle[0]),
                normalize(triangle[1]),
                normalize(triangle[2]),
            ]
        })
        .collect();

    Ok(Model {
        triangles,
        format,
        triangle_count,
        warnings,
    })
}

fn parse_stl(bytes: &[u8]) -> Result<Model, String> {
    if bytes.len() >= 84 {
        let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
        let expected = 84usize.saturating_add(count.saturating_mul(50));
        if count > 0 && expected == bytes.len() {
            return parse_binary_stl(bytes, count);
        }
    }
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim_start();
    if trimmed.to_ascii_lowercase().starts_with("solid")
        && text.to_ascii_lowercase().contains("facet")
    {
        return parse_ascii_stl(&text);
    }
    if bytes.len() >= 84 {
        let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
        let expected = 84usize.saturating_add(count.saturating_mul(50));
        if count > 0 && expected <= bytes.len() {
            return parse_binary_stl(bytes, count);
        }
    }
    Err("无法识别的 STL 文件：既不是有效的 ASCII STL，也不是完整的二进制 STL".into())
}

fn parse_binary_stl(bytes: &[u8], count: usize) -> Result<Model, String> {
    let mut triangles = Vec::with_capacity(count.min(1_000_000));
    let mut offset = 84usize;
    for _ in 0..count {
        if offset + 50 > bytes.len() {
            break;
        }
        let read = |base: usize| -> f32 {
            f32::from_le_bytes([
                bytes[base],
                bytes[base + 1],
                bytes[base + 2],
                bytes[base + 3],
            ])
        };
        // Bytes 0..12 are the facet normal; vertices start at byte 12.
        let a = [read(offset + 12), read(offset + 16), read(offset + 20)];
        let b = [read(offset + 24), read(offset + 28), read(offset + 32)];
        let c = [read(offset + 36), read(offset + 40), read(offset + 44)];
        triangles.push([a, b, c]);
        offset += 50;
    }
    build_model(triangles, "STL", Vec::new())
}

fn parse_ascii_stl(text: &str) -> Result<Model, String> {
    let mut triangles = Vec::new();
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("vertex"))
        {
            let Some(x) = parts.next().and_then(|value| value.parse::<f32>().ok()) else {
                continue;
            };
            let Some(y) = parts.next().and_then(|value| value.parse::<f32>().ok()) else {
                continue;
            };
            let Some(z) = parts.next().and_then(|value| value.parse::<f32>().ok()) else {
                continue;
            };
            vertices.push([x, y, z]);
            if vertices.len() == 3 {
                triangles.push([vertices[0], vertices[1], vertices[2]]);
                vertices.clear();
            }
        }
    }
    build_model(triangles, "STL", Vec::new())
}

fn parse_obj(bytes: &[u8]) -> Result<Model, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    let mut triangles: Vec<[[f32; 3]; 3]> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("v") => {
                let values: Vec<f32> = parts.take(3).filter_map(|v| v.parse().ok()).collect();
                if values.len() == 3 {
                    vertices.push([values[0], values[1], values[2]]);
                }
            }
            Some("f") => {
                let seed = vertices.len() as i64;
                let mut face: Vec<[f32; 3]> = Vec::new();
                for token in parts {
                    let index_text = token.split('/').next().unwrap_or("");
                    let Ok(raw) = index_text.parse::<i64>() else {
                        continue;
                    };
                    let index = if raw > 0 {
                        raw - 1
                    } else if raw < 0 {
                        seed + raw
                    } else {
                        continue;
                    };
                    if index >= 0 && (index as usize) < vertices.len() {
                        face.push(vertices[index as usize]);
                    }
                }
                if face.len() >= 3 {
                    for index in 1..face.len() - 1 {
                        triangles.push([face[0], face[index], face[index + 1]]);
                    }
                }
            }
            _ => {}
        }
    }
    build_model(triangles, "OBJ", Vec::new())
}

// ---------------------------------------------------------------------------
// 3MF: a ZIP container whose `*.model` entry is XML with mesh vertices and
// triangles. Only the standard mesh objects and build-item transforms are
// needed for preview; materials and textures are ignored.

#[derive(Clone, Copy)]
struct Transform {
    m: [[f32; 3]; 3],
    t: [f32; 3],
}

impl Transform {
    fn identity() -> Self {
        Self {
            m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            t: [0.0; 3],
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let values: Vec<f32> = text
            .split_whitespace()
            .filter_map(|value| value.parse().ok())
            .collect();
        if values.len() != 12 {
            return None;
        }
        Some(Self {
            m: [
                [values[0], values[1], values[2]],
                [values[3], values[4], values[5]],
                [values[6], values[7], values[8]],
            ],
            t: [values[9], values[10], values[11]],
        })
    }

    fn apply(&self, point: [f32; 3]) -> [f32; 3] {
        [
            point[0] * self.m[0][0] + point[1] * self.m[1][0] + point[2] * self.m[2][0] + self.t[0],
            point[0] * self.m[0][1] + point[1] * self.m[1][1] + point[2] * self.m[2][1] + self.t[1],
            point[0] * self.m[0][2] + point[1] * self.m[1][2] + point[2] * self.m[2][2] + self.t[2],
        ]
    }
}

struct Object3mf {
    mesh: Option<Vec<[[f32; 3]; 3]>>,
    components: Vec<(String, Transform)>,
}

fn parse_3mf(bytes: &[u8]) -> Result<Model, String> {
    let cursor = std::io::Cursor::new(bytes);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|_| "3MF 文件不是有效的 ZIP 包".to_string())?;
    let mut model_xml = None;
    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|_| "无法读取 3MF 压缩包内容".to_string())?;
        let name = file.name().to_ascii_lowercase();
        if name.ends_with(".model") {
            let mut text = String::new();
            file.read_to_string(&mut text)
                .map_err(|_| "3MF 模型 XML 不是有效的 UTF-8 文本".to_string())?;
            model_xml = Some(text);
            break;
        }
    }
    let xml = model_xml.ok_or_else(|| "3MF 压缩包里没有找到模型文件".to_string())?;
    parse_3mf_model(&xml)
}

fn parse_3mf_model(xml: &str) -> Result<Model, String> {
    let mut objects: Vec<(String, Object3mf)> = Vec::new();
    let mut build_items: Vec<(String, Transform)> = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find('<') {
        let start = cursor + relative;
        let Some(end_relative) = xml[start..].find('>') else {
            break;
        };
        let end = start + end_relative;
        let tag = &xml[start + 1..end];
        let name = tag
            .split(|ch: char| ch.is_whitespace() || ch == '/')
            .next()
            .unwrap_or("");
        cursor = end + 1;
        match name {
            "object" => {
                let Some(id) = attribute(tag, "id") else {
                    continue;
                };
                let close = "</object>";
                let Some(body_end) = xml[cursor..].find(close) else {
                    continue;
                };
                let body_end = cursor + body_end;
                let inner = &xml[cursor..body_end];
                cursor = body_end + close.len();
                let mesh = parse_3mf_mesh(inner);
                let components = parse_3mf_components(inner);
                objects.push((
                    id,
                    Object3mf {
                        mesh: (!mesh.is_empty()).then_some(mesh),
                        components,
                    },
                ));
            }
            "item" => {
                if let (Some(object_id), _) = (attribute(tag, "objectid"), tag) {
                    let transform = attribute(tag, "transform")
                        .and_then(|text| Transform::parse(&text))
                        .unwrap_or_else(Transform::identity);
                    build_items.push((object_id, transform));
                }
            }
            _ => {}
        }
    }
    if objects.is_empty() {
        return Err("3MF 模型中没有找到对象".into());
    }

    let lookup: HashMap<String, usize> = objects
        .iter()
        .enumerate()
        .map(|(index, (id, _))| (id.clone(), index))
        .collect();
    let mut cache: HashMap<String, Vec<[[f32; 3]; 3]>> = HashMap::new();

    fn resolve(
        id: &str,
        objects: &[(String, Object3mf)],
        lookup: &HashMap<String, usize>,
        cache: &mut HashMap<String, Vec<[[f32; 3]; 3]>>,
        depth: usize,
    ) -> Vec<[[f32; 3]; 3]> {
        if depth > 16 {
            return Vec::new();
        }
        if let Some(cached) = cache.get(id) {
            return cached.clone();
        }
        let Some(&index) = lookup.get(id) else {
            return Vec::new();
        };
        let object = &objects[index].1;
        let mut triangles = object.mesh.clone().unwrap_or_default();
        for (component_id, transform) in &object.components {
            for triangle in resolve(component_id, objects, lookup, cache, depth + 1) {
                triangles.push([
                    transform.apply(triangle[0]),
                    transform.apply(triangle[1]),
                    transform.apply(triangle[2]),
                ]);
            }
        }
        cache.insert(id.to_string(), triangles.clone());
        triangles
    }

    let mut triangles = Vec::new();
    if build_items.is_empty() {
        for (id, object) in &objects {
            if object.mesh.is_some() || !object.components.is_empty() {
                triangles.extend(resolve(id, &objects, &lookup, &mut cache, 0));
            }
        }
    } else {
        for (object_id, transform) in &build_items {
            for triangle in resolve(object_id, &objects, &lookup, &mut cache, 0) {
                triangles.push([
                    transform.apply(triangle[0]),
                    transform.apply(triangle[1]),
                    transform.apply(triangle[2]),
                ]);
            }
        }
    }
    build_model(triangles, "3MF", Vec::new())
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        let mut from = 0usize;
        while let Some(relative) = tag[from..].find(&needle) {
            let index = from + relative;
            let boundary = index == 0
                || tag[..index]
                    .chars()
                    .next_back()
                    .is_some_and(|ch| ch.is_whitespace());
            if boundary {
                let rest = &tag[index + needle.len()..];
                let end = rest.find(quote)?;
                return Some(rest[..end].to_string());
            }
            from = index + needle.len();
        }
    }
    None
}

fn next_self_closing<'a>(text: &'a str, cursor: &mut usize, tag_name: &str) -> Option<&'a str> {
    loop {
        let relative = text[*cursor..].find('<')?;
        let start = *cursor + relative;
        let end = text[start..].find('>')? + start;
        let tag = &text[start + 1..end];
        *cursor = end + 1;
        if tag.split_whitespace().next() == Some(tag_name) {
            return Some(tag);
        }
    }
}

fn parse_3mf_mesh(xml: &str) -> Vec<[[f32; 3]; 3]> {
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    let mut triangles = Vec::new();
    let mut cursor = 0usize;
    while let Some(tag) = next_self_closing(xml, &mut cursor, "vertex") {
        let Some(x) = attribute(tag, "x").and_then(|v| v.parse::<f32>().ok()) else {
            continue;
        };
        let Some(y) = attribute(tag, "y").and_then(|v| v.parse::<f32>().ok()) else {
            continue;
        };
        let Some(z) = attribute(tag, "z").and_then(|v| v.parse::<f32>().ok()) else {
            continue;
        };
        vertices.push([x, y, z]);
    }
    let mut cursor = 0usize;
    while let Some(tag) = next_self_closing(xml, &mut cursor, "triangle") {
        let index = |name: &str| -> Option<usize> { attribute(tag, name)?.parse::<usize>().ok() };
        let (Some(a), Some(b), Some(c)) = (index("v1"), index("v2"), index("v3")) else {
            continue;
        };
        if a < vertices.len() && b < vertices.len() && c < vertices.len() {
            triangles.push([vertices[a], vertices[b], vertices[c]]);
        }
    }
    triangles
}

fn parse_3mf_components(xml: &str) -> Vec<(String, Transform)> {
    let mut components = Vec::new();
    let mut cursor = 0usize;
    while let Some(tag) = next_self_closing(xml, &mut cursor, "component") {
        let Some(object_id) = attribute(tag, "objectid") else {
            continue;
        };
        let transform = attribute(tag, "transform")
            .and_then(|text| Transform::parse(&text))
            .unwrap_or_else(Transform::identity);
        components.push((object_id, transform));
    }
    components
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ascii_stl() {
        let text = "solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid t\n";
        let model = parse_stl(text.as_bytes()).unwrap();
        assert_eq!(model.format, "STL");
        assert_eq!(model.triangles.len(), 1);
    }

    #[test]
    fn parses_binary_stl() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0u8; 80]);
        bytes.extend_from_slice(&1u32.to_le_bytes());
        for value in [0.0f32, 0.0, 1.0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for vertex in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for value in vertex {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        bytes.extend_from_slice(&[0u8; 2]);
        let model = parse_stl(&bytes).unwrap();
        assert_eq!(model.format, "STL");
        assert_eq!(model.triangles.len(), 1);
        assert!(model.triangles[0][1][0] > 0.0);
    }

    #[test]
    fn parses_obj_quads_and_negative_indices() {
        let obj = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1 2 3 4\nf -4 -2 -1\n";
        let model = parse_obj(obj.as_bytes()).unwrap();
        assert_eq!(model.format, "OBJ");
        assert_eq!(model.triangle_count, 3);
        assert_eq!(model.triangles.len(), 3);
    }

    #[test]
    fn parses_simple_3mf_xml() {
        let xml = r#"<model><resources><object id="1" type="model"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources><build><item objectid="1" transform="1 0 0 0 1 0 0 0 1 2 0 0"/></build></model>"#;
        let model = parse_3mf_model(xml).unwrap();
        assert_eq!(model.format, "3MF");
        assert_eq!(model.triangle_count, 1);
    }

    #[test]
    fn parses_zipped_3mf_and_rejects_missing_model() {
        use std::io::{Cursor, Write};
        let xml = r#"<model><resources><object id="1" type="model"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="2" y="0" z="0"/><vertex x="0" y="3" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources><build><item objectid="1"/></build></model>"#;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            writer
                .start_file("3D/3dmodel.model", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(xml.as_bytes()).unwrap();
            writer.finish().unwrap();
        }
        let bytes = cursor.into_inner();
        let model = parse_3mf(&bytes).unwrap();
        assert_eq!(model.format, "3MF");
        assert_eq!(model.triangles.len(), 1);

        let mut empty = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut empty);
            writer
                .start_file("readme.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"no model").unwrap();
            writer.finish().unwrap();
        }
        assert!(parse_3mf(&empty.into_inner()).is_err());
    }

    #[test]
    fn rejects_empty_mesh() {
        assert!(parse_obj(b"# only comments\n").is_err());
    }
}
