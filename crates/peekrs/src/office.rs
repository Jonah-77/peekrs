//! Office documents are previewed by the preview handler of whichever
//! application the user has set as the default for that file type.
//!
//! Excel and PowerPoint use the shell preview handler directly. Word's
//! preview handler draws a borderless web layout without paper size, so Word
//! documents are first exported to PDF by a hidden Word automation instance
//! and then rendered by the PDF viewer; if Word is unavailable the Word
//! preview handler is still used as a fallback.
//!
//! peekrs deliberately ships no Office/WPS renderer of its own: if the machine
//! has Microsoft Office installed it uses Office's shell preview handler; if
//! WPS Office is the default it uses WPS's handler; if neither is available
//! there is nothing to preview and a short explanation is shown instead.

use std::path::Path;

use crate::render::{HostTarget, Rendered};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OfficeKind {
    Word,
    Excel,
    PowerPoint,
}

impl OfficeKind {
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
        match extension.as_str() {
            "doc" | "docx" | "docm" | "wps" => Some(Self::Word),
            "xls" | "xlsx" | "xlsm" | "et" => Some(Self::Excel),
            "ppt" | "pptx" | "pptm" | "dps" => Some(Self::PowerPoint),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Word => "Word 文档",
            Self::Excel => "表格",
            Self::PowerPoint => "幻灯片",
        }
    }
}

/// Built-in entry point: `None` when this is not an Office file; a `Message`
/// when it is an Office file that the machine's default Office/WPS component
/// cannot preview.
pub fn preview(
    path: &Path,
    index: usize,
    host: Option<HostTarget>,
    generation: u64,
) -> Option<Rendered> {
    let kind = OfficeKind::from_path(path)?;
    if kind == OfficeKind::Word {
        if let Some(rendered) = crate::word_pdf::preview(path, index) {
            crate::log::write(&format!(
                "Office 预览：{path:?} 使用 Word 导出的纸张分页预览"
            ));
            return Some(rendered);
        }
    }
    let Some(target) = host else {
        return Some(Rendered::Message(
            "Office 预览需要系统预览窗口，当前无法启动。".to_string(),
        ));
    };

    match crate::office_host::start(
        path,
        target.container,
        target.width,
        target.height,
        generation,
    ) {
        Ok(token) => {
            crate::log::write(&format!(
                "Office 预览：{path:?} 使用本机「{}」预览组件",
                kind.label()
            ));
            Some(Rendered::OfficeHost { host: token })
        }
        Err(message) => {
            crate::log::write(&format!("Office 预览失败：{path:?}：{message}"));
            let reason = explain_failure(path, &message);
            Some(Rendered::Message(format!(
                "无法预览这个{}：{message}\n\n{reason}\n\npeekrs 不自带 Office/WPS 组件，只调用本机已安装且设为默认打开程序的预览组件。",
                kind.label()
            )))
        }
    }
}

/// Turns a handler failure into a plain-language cause so the user knows
/// whether to install a suite, check the default app, or repair the file.
fn explain_failure(path: &Path, message: &str) -> &'static str {
    if message.contains("没有找到可用的") {
        return "没有找到可用的预览组件：可能没有安装 Microsoft Office / WPS Office，或系统默认打开程序不是它们。";
    }
    if message.contains("不接受这个文件") {
        if crate::office_host::default_program(path).is_some() {
            return "默认打开程序的预览组件无法读取这个文件：文件可能已损坏、被加密，或该程序没有安装预览组件。";
        }
        return "默认打开程序没有提供可用的预览组件。";
    }
    if message.contains("创建预览处理器失败") {
        return "预览组件注册不完整：请修复或重新安装默认的 Office/WPS。";
    }
    if message.contains("超时") {
        return "预览组件启动超时：默认的 Office/WPS 可能正忙，稍等片刻再按空格重试。";
    }
    "系统预览组件启动失败。"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_office_extensions() {
        assert_eq!(
            OfficeKind::from_path(Path::new(r"C:\a\合同.DOCX")),
            Some(OfficeKind::Word)
        );
        assert_eq!(
            OfficeKind::from_path(Path::new("a.doc")),
            Some(OfficeKind::Word)
        );
        assert_eq!(
            OfficeKind::from_path(Path::new("账单.XLS")),
            Some(OfficeKind::Excel)
        );
        assert_eq!(
            OfficeKind::from_path(Path::new("幻灯片.pptx")),
            Some(OfficeKind::PowerPoint)
        );
        assert_eq!(
            OfficeKind::from_path(Path::new("文档.WPS")),
            Some(OfficeKind::Word)
        );
        assert_eq!(
            OfficeKind::from_path(Path::new("台账.ET")),
            Some(OfficeKind::Excel)
        );
        assert_eq!(
            OfficeKind::from_path(Path::new("汇报.DPS")),
            Some(OfficeKind::PowerPoint)
        );
        assert_eq!(OfficeKind::from_path(Path::new("x.pdf")), None);
        assert_eq!(OfficeKind::from_path(Path::new("docx")), None);
    }
}
