# 官方插件

peekrs 的插件都是独立的 `.peekrs` 插件包。下载后不需要解压：在资源管理器里选中 `.peekrs` 文件按空格，确认信息后按 Enter 或点击「安装插件」，安装成功后程序会弹出提示并立即生效。更新插件前请先退出 peekrs。

插件统一安装到 `%LOCALAPPDATA%\peekrs\plugins\<id>\`。各插件的源码与打包清单都在本目录对应子目录中。

| 插件 | 版本 | 支持格式 | 功能 | 源码入口 | 下载 |
| --- | --- | --- | --- | --- | --- |
| 字体预览 `fonts` | 1.0.0 | `.ttf .otf .ttc .otc .woff .woff2` | 用字体本身绘制样张，支持 TrueType / OpenType 单字体与合集，以及网页字体 WOFF、WOFF2 | [peekrs-plugin-fonts](peekrs-plugin-fonts) | [fonts-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/v1.0.0/fonts-1.0.0.peekrs) |
| 电子书与漫画 `ebook` | 1.0.0 | `.epub .mobi .azw3 .fb2 .cbz .cbr` | 电子书显示书名、目录与正文；CBZ / CBR 漫画生成前几页缩略图总览。MOBI / AZW3 不支持 DRM 或 HUFF/CDIC 压缩，暂不支持 CHM | [peekrs-plugin-ebook](peekrs-plugin-ebook) | [ebook-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/v1.0.0/ebook-1.0.0.peekrs) |
| 种子摘要 `torrent` | 1.0.0 | `.torrent` | 解析种子文件，显示名称、大小、文件数量与主要文件列表 | [peekrs-plugin-torrent](peekrs-plugin-torrent) | [torrent-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/v1.0.0/torrent-1.0.0.peekrs) |
| 网页与媒体 `web` | 1.0.0 | `.html .htm .svg .mhtml .mp4 .webm .mov .m4v .mp3 .wav .flac .m4a .aac .ogg .opus .csv .tsv .psv` | 使用系统 WebView2 渲染网页、SVG 与表格，并播放常见音视频 | [peekrs-plugin-web](peekrs-plugin-web) | [web-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/v1.0.0/web-1.0.0.peekrs) |

## 内置能力

主程序不装插件也能预览以下格式：

- 文件夹、`.lnk` 快捷方式
- 纯文本、代码与 JSON / JSONL / JSONC 高亮、Markdown、RTF
- 邮件 `.eml` / `.msg`
- 字幕 `.srt` / `.vtt` / `.ass` / `.ssa`
- PDF 与 PDF 兼容的 AI（需要 `pdfium.dll`）
- Office `doc / docx / docm / xls / xlsx / xlsm / ppt / pptx / pptm`（依赖本机 Office 或 WPS 的预览组件）
- 图片 PNG / JPEG / GIF / BMP / WebP / TIFF / ICO、PSD 合成图、EMF / WMF，以及系统 WIC 支持的 HEIC / AVIF / JPEG XL 和常见相机 RAW
- 压缩包 zip / cbz / rar / cbr / 7z / tar / tar.gz / tgz / tar.bz2 / tbz2

## 制作自己的插件

第三方插件开发从 [`templates/plugin-template`](../templates/plugin-template) 开始，打包命令：

```powershell
pwsh .\scripts\pack-plugin.ps1 -Path <插件目录>
```

输出文件位于 `dist\plugins\<id>-<version>.peekrs`。完整字段、返回值与注意事项见 [插件开发指南](../docs/plugin-development.md) 和 [插件 ABI 规范](../docs/plugin-abi.md)。