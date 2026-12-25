//! peekrs 插件模板：读取文件开头，返回一张文字摘要卡片。
//!
//! 复制 `templates/plugin-template` 为 `plugins/peekrs-plugin-example`（或者
//! 任何你喜欢的文件夹），改包名、DLL 名、`manifest.txt` 和下面的 `render`
//! 逻辑，就能做出支持任意格式的插件。

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use peekrs_abi::{rc, PluginVTable, PreviewRequest, PreviewResult};

/// 插件入口：根据扩展名决定是否接手这个文件。
unsafe extern "C" fn render(
    _instance: *mut c_void,
    request: *const PreviewRequest,
    result: *mut PreviewResult,
) -> i32 {
    // 宿主保证 request 在一次 render 调用期间有效。
    let request = unsafe { &*request };
    let Some(path) = request.path_string().map(PathBuf::from) else {
        return rc::DECLINED;
    };
    if !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("example"))
    {
        // 不是自己负责的格式：交给下一个插件或主程序内置渲染。
        return rc::DECLINED;
    }

    let response = match preview(&path) {
        Ok(text) => PreviewResult::text(&text),
        // 想看错误原因时，用 rc::OK + PreviewResult::message 把一句话交给宿主显示。
        Err(message) => PreviewResult::message(&message),
    };
    unsafe { *result = response };
    rc::OK
}

fn preview(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("读取失败：{error}"))?;
    // 限制预览读取量：大文件不要整份读入内存。
    let sample = &bytes[..bytes.len().min(16 * 1024)];
    let text = String::from_utf8_lossy(sample);
    let lines = text.lines().count();
    let first = text.lines().next().unwrap_or("").trim();
    let first = if first.chars().count() > 80 {
        format!("{}…", first.chars().take(80).collect::<String>())
    } else {
        first.to_string()
    };
    Ok(format!(
        "格式    .example\n\
         大小    {} 字节\n\
         行数    {lines}\n\
         开头    {first}",
        bytes.len()
    ))
}

/// 宿主在展示完结果后调用，释放插件返回的像素 / 文本 / 错误字符串。
/// 对于只返回文字或位图的插件，这一行固定写法即可。
unsafe extern "C" fn free_result(_instance: *mut c_void, result: *mut PreviewResult) {
    unsafe { peekrs_abi::free_owned(&mut *result) };
}

/// `PluginVTable` 里是裸指针，但表一旦建好就不再改动，可以安全共享。
struct Table(PluginVTable);
unsafe impl Sync for Table {}
unsafe impl Send for Table {}

static NAME: &[u8] = b"example\0";
static VERSION: &[u8] = b"0.1.0\0";
/// 分号开头、分号分隔、全部小写。
static EXTENSIONS: &[u8] = b";.example\0";
static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();

/// 宿主加载 DLL 时只找这个固定符号。
#[no_mangle]
pub extern "C" fn peekrs_plugin_entry_v1() -> *const PluginVTable {
    &TABLE
        .get_or_init(|| {
            Table(PluginVTable {
                name: NAME.as_ptr(),
                version: VERSION.as_ptr(),
                extensions: EXTENSIONS.as_ptr(),
                render: Some(render),
                free_result: Some(free_result),
                ..PluginVTable::default()
            })
        })
        .0
}