//! Example peekrs plugin: a `.torrent` summary card.
//!
//! It is deliberately dependency free - a plugin only needs `peekrs-abi`, and
//! this is the smallest useful shape a third-party plugin can take:
//!
//! 1. declare a `static` table with name, version, extensions and callbacks;
//! 2. export `peekrs_plugin_entry_v1` returning a pointer to it;
//! 3. build results with the helpers from `peekrs-abi`, and free them with
//!    `peekrs_abi::free_owned` so the plugin's allocator does the freeing.

use std::ffi::c_void;
use std::sync::OnceLock;

use peekrs_abi::{free_owned, rc, PluginVTable, PreviewRequest, PreviewResult};

/// `PluginVTable` holds raw pointers, so it cannot be `Sync` on its own; the
/// table is immutable once built, which makes the promise sound.
struct Table(PluginVTable);
unsafe impl Sync for Table {}
unsafe impl Send for Table {}

static NAME: &[u8] = b"torrent\0";
static VERSION: &[u8] = b"0.1.0\0";
static EXTENSIONS: &[u8] = b";.torrent\0";

static TABLE: OnceLock<Table> = OnceLock::new();

fn table() -> &'static Table {
    TABLE.get_or_init(|| {
        Table(PluginVTable {
            name: NAME.as_ptr(),
            version: VERSION.as_ptr(),
            extensions: EXTENSIONS.as_ptr(),
            render: Some(render),
            free_result: Some(free_result),
            ..PluginVTable::default()
        })
    })
}

/// The one symbol the host looks for.
#[no_mangle]
pub extern "C" fn peekrs_plugin_entry_v1() -> *const PluginVTable {
    &table().0
}

unsafe extern "C" fn free_result(_instance: *mut c_void, result: *mut PreviewResult) {
    if !result.is_null() {
        free_owned(&mut *result);
    }
}

unsafe extern "C" fn render(
    _instance: *mut c_void,
    request: *const PreviewRequest,
    result: *mut PreviewResult,
) -> i32 {
    if request.is_null() || result.is_null() {
        return rc::FAILED;
    }

    let Some(path) = (*request).path_string() else {
        return rc::DECLINED;
    };

    let card = match summarize(&path) {
        Ok(card) => card,
        Err(message) => PreviewResult::message(&message),
    };

    let title = std::path::Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.clone());

    *result = card.with_title(&title);
    rc::OK
}

fn summarize(path: &str) -> Result<PreviewResult, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("无法读取种子文件：{error}"))?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("种子文件超过 32 MB，跳过解析。".to_string());
    }

    let (value, _) = parse(&bytes).map_err(|error| format!("不是合法的种子文件：{error}"))?;
    let Some(top) = value.as_dict() else {
        return Err("种子文件的顶层不是字典。".to_string());
    };

    let Some(info) = top.get(b"info".as_slice()).and_then(Value::as_dict) else {
        return Err("种子文件缺少 info 段。".to_string());
    };

    let name = info
        .get(b"name.utf-8".as_slice())
        .or_else(|| info.get(b"name".as_slice()))
        .and_then(Value::as_bytes)
        .map(|raw| String::from_utf8_lossy(raw).into_owned())
        .unwrap_or_else(|| "（无名称）".to_string());

    let piece_length = info
        .get(b"piece length".as_slice())
        .and_then(Value::as_int)
        .unwrap_or(0)
        .max(0);

    let pieces = info
        .get(b"pieces".as_slice())
        .and_then(Value::as_bytes)
        .map(|raw| raw.len() / 20)
        .unwrap_or(0);

    let (total, files) = match info.get(b"files".as_slice()).and_then(Value::as_list) {
        Some(list) => {
            let total: i64 = list
                .iter()
                .filter_map(|entry| entry.as_dict())
                .filter_map(|entry| entry.get(b"length".as_slice()))
                .filter_map(Value::as_int)
                .sum();
            (total, Some(list.len()))
        }
        None => (
            info.get(b"length".as_slice())
                .and_then(Value::as_int)
                .unwrap_or(0),
            None,
        ),
    };

    let private = info
        .get(b"private".as_slice())
        .and_then(Value::as_int)
        .map(|flag| flag == 1)
        .unwrap_or(false);

    let trackers = top
        .get(b"announce".as_slice())
        .and_then(Value::as_bytes)
        .map(|raw| String::from_utf8_lossy(raw).into_owned())
        .unwrap_or_else(|| "（未声明）".to_string());

    // `label\tvalue`: the host aligns the second column, which no amount of
    // space padding can do once CJK and Latin labels share a card.
    let mut body = String::new();
    body.push_str(&format!("名称\t{name}\n"));
    body.push_str(&format!("总大小\t{}\n", human_size(total)));
    if let Some(count) = files {
        body.push_str(&format!("文件数\t{count} 个\n"));
    }
    body.push_str(&format!(
        "分片\t{} × {} 片\n",
        human_size(piece_length),
        pieces
    ));
    body.push_str(&format!(
        "类型\t{}\n",
        if private {
            "私有种子"
        } else {
            "公开种子"
        }
    ));
    body.push_str(&format!("Tracker\t{trackers}\n"));

    Ok(PreviewResult::text(&body))
}

fn human_size(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes.max(0) as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

/// Just enough bencode to read a torrent: strings, integers, lists, dicts.
enum Value<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    List(Vec<Value<'a>>),
    Dict(Vec<(&'a [u8], Value<'a>)>),
}

impl<'a> Value<'a> {
    fn as_dict(&self) -> Option<&Vec<(&'a [u8], Value<'a>)>> {
        match self {
            Value::Dict(entries) => Some(entries),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<&Vec<Value<'a>>> {
        match self {
            Value::List(items) => Some(items),
            _ => None,
        }
    }

    fn as_bytes(&self) -> Option<&'a [u8]> {
        match self {
            Value::Bytes(bytes) => Some(bytes),
            _ => None,
        }
    }

    fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(value) => Some(*value),
            _ => None,
        }
    }
}

trait DictLookup<'a> {
    fn get(&self, key: &[u8]) -> Option<&Value<'a>>;
}

impl<'a> DictLookup<'a> for Vec<(&'a [u8], Value<'a>)> {
    fn get(&self, key: &[u8]) -> Option<&Value<'a>> {
        self.iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value)
    }
}

fn parse(bytes: &[u8]) -> Result<(Value<'_>, usize), String> {
    let mut cursor = 0usize;
    let value = parse_value(bytes, &mut cursor)?;
    Ok((value, cursor))
}

fn parse_value<'a>(bytes: &'a [u8], cursor: &mut usize) -> Result<Value<'a>, String> {
    let tag = *bytes.get(*cursor).ok_or("意外的结尾")?;
    *cursor += 1;

    match tag {
        b'i' => {
            let end = find(bytes, *cursor, b'e')?;
            let digits = std::str::from_utf8(&bytes[*cursor..end]).map_err(|_| "整数不是 UTF-8")?;
            let value = digits.parse::<i64>().map_err(|_| "整数格式错误")?;
            *cursor = end + 1;
            Ok(Value::Int(value))
        }
        b'l' => {
            let mut items = Vec::new();
            while *bytes.get(*cursor).ok_or("列表未闭合")? != b'e' {
                items.push(parse_value(bytes, cursor)?);
            }
            *cursor += 1;
            Ok(Value::List(items))
        }
        b'd' => {
            let mut entries = Vec::new();
            while *bytes.get(*cursor).ok_or("字典未闭合")? != b'e' {
                let key = match parse_value(bytes, cursor)? {
                    Value::Bytes(key) => key,
                    _ => return Err("字典的键必须是字符串".to_string()),
                };
                let value = parse_value(bytes, cursor)?;
                entries.push((key, value));
            }
            *cursor += 1;
            Ok(Value::Dict(entries))
        }
        b'0'..=b'9' => {
            let start = *cursor - 1;
            let colon = find(bytes, start, b':')?;
            let length = std::str::from_utf8(&bytes[start..colon])
                .map_err(|_| "长度不是数字")?
                .parse::<usize>()
                .map_err(|_| "长度格式错误")?;
            let from = colon + 1;
            let to = from + length;
            if to > bytes.len() {
                return Err("字符串越界".to_string());
            }
            *cursor = to;
            Ok(Value::Bytes(&bytes[from..to]))
        }
        other => Err(format!("未知的标记 0x{other:02x}")),
    }
}

fn find(bytes: &[u8], from: usize, needle: u8) -> Result<usize, String> {
    bytes
        .get(from..)
        .and_then(|tail| tail.iter().position(|byte| *byte == needle))
        .map(|offset| from + offset)
        .ok_or_else(|| "找不到结束符".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_small_torrent() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"d4:infod4:name4:test6:lengthi1024e12:piece lengthi256e6:pieces20:");
        raw.extend_from_slice(&[0u8; 20]);
        raw.extend_from_slice(b"ee");

        let (value, _) = parse(&raw).expect("parse");
        let info = value.as_dict().unwrap().get(b"info").unwrap();
        let name = info.as_dict().unwrap().get(b"name").unwrap();
        assert_eq!(name.as_bytes().unwrap(), b"test");
    }

    #[test]
    fn sizes_are_human() {
        assert_eq!(human_size(1024), "1.00 KB");
        assert_eq!(human_size(512), "512 B");
    }
}
