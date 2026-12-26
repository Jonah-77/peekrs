# 官方插件

peekrs 的插件包使用 `.peekrs` 后缀，通过单独的插件 Release（`plugins-v*` 标签）发布，主程序的 `v*` Release 只提供便携版和安装包。`plugins-vX.Y.Z` 是整批发布号，每个插件包保留自己的版本号，文件名固定为 `<id>-<version>.peekrs`。

在 peekrs 的「设置 → 插件」页可以检查并安装可自选插件，下载后会自动校验 SHA-256、清单、id、版本与 ABI；首次安装立即加载生效，已安装插件的更新或重新安装会在重启 peekrs 时自动替换，已安装的可选插件也可以直接卸载（已加载的插件在重启后移除）。设置页的插件列表、内置 / 按需分类与总数来自官方插件 Release 附带的 `plugins.json` 目录（由 `scripts/build-plugin-catalog.ps1` 根据 `plugins/*/package/manifest.txt` 自动生成），因此仓库新增插件不需要更新主程序；列表超出可视区域时支持滚轮、键盘 PageUp / PageDown / Home / End 与拖动滚动条。也可以手动在资源管理器选中 `.peekrs` 文件按空格，确认信息后按 Enter 或点击「安装插件」，安装成功后程序会弹出提示并立即生效；手动覆盖已安装插件前请先退出 peekrs。插件安装到 `%LOCALAPPDATA%\peekrs\plugins\<id>\`。每次插件 Release 还会附带 `plugins.json` 与 `SHA256SUMS.txt`，可用于核对目录和手动检查下载文件。

插件按依赖、体积和常用程度分为两类：零成本或顺带支持的能力直接进主程序或并入已有插件；需要额外依赖且不常用的做成可自选插件。

## 默认内置插件

以下插件随主程序安装包和便携版一起提供，安装主程序后即可使用，不需要单独安装。插件 Release 中的同名包用于离线重装或手动更新。

| 插件 | 版本 | 支持格式 | 功能 | 源码入口 | 下载 |
| --- | --- | --- | --- | --- | --- |
| 种子摘要 `torrent` | 1.0.0 | `.torrent` | 解析种子文件，显示名称、大小、文件数量与主要文件列表 | [peekrs-plugin-torrent](peekrs-plugin-torrent) | [torrent-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/torrent-1.0.0.peekrs) |
| 网页与媒体 `web` | 1.0.1 | `.html .htm .svg .mhtml .mht .mp4 .webm .mov .m4v .mp3 .wav .flac .m4a .aac .ogg .opus .csv .tsv .psv` | 使用系统 WebView2 渲染网页、SVG、MHT 与表格，并播放常见音视频；MHTML / MHT 解包到本地目录后重写资源链接再显示 | [peekrs-plugin-web](peekrs-plugin-web) | [web-1.0.1.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/web-1.0.1.peekrs) |

## 可自选插件

以下格式依赖较重或使用频率相对较低，不随主程序附带，需要时按需下载安装。

| 插件 | 版本 | 支持格式 | 功能 | 源码入口 | 下载 |
| --- | --- | --- | --- | --- | --- |
| 字体预览 `fonts` | 1.0.0 | `.ttf .otf .ttc .otc .woff .woff2` | 用字体本身绘制样张，支持 TrueType / OpenType 单字体与合集，以及网页字体 WOFF、WOFF2 | [peekrs-plugin-fonts](peekrs-plugin-fonts) | [fonts-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/fonts-1.0.0.peekrs) |
| 电子书与漫画 `ebook` | 1.0.0 | `.epub .mobi .azw3 .fb2 .cbz .cbr` | 电子书显示书名、目录与正文；CBZ / CBR 漫画生成前几页缩略图总览。MOBI / AZW3 不支持 DRM 或 HUFF/CDIC 压缩，暂不支持 CHM | [peekrs-plugin-ebook](peekrs-plugin-ebook) | [ebook-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/ebook-1.0.0.peekrs) |
| CAD 图纸 `dxf` | 1.0.2 | `.dxf .plt` | DXF 与 HP-GL/2 绘图仪 PLT 二维预览：线、多段线、编码折线、圆、弧、椭圆、样条、文字、块引用、填充与标注；滚轮缩放、拖动平移、双击适应窗口、状态栏按钮或 `R` 键顺时针旋转 90°。跳过 DXF 3D 实体与外参图片；PLT 暂不支持二进制 HP-GL/2 与多边形缓冲填充 | [peekrs-plugin-dxf](peekrs-plugin-dxf) | [dxf-1.0.2.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/dxf-1.0.2.peekrs) |
| 3D 模型 `mesh3d` | 1.0.0 | `.stl .obj .3mf` | 原生 GDI 子窗口与软件光栅器渲染三角网格：左键拖动旋转、滚轮缩放、双击或 `R` 键复位视图。STL 支持 ASCII / 二进制，OBJ 支持多边形与负索引，3MF 支持对象、组件引用与 `build` 变换；不解析贴图、材质与动画，超过 8 万三角面时抽样显示 | [peekrs-plugin-mesh3d](peekrs-plugin-mesh3d) | [mesh3d-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/mesh3d-1.0.0.peekrs) |

## 内置能力

主程序不装插件也能预览以下格式：

- 文件夹、`.lnk` 快捷方式
- 纯文本、代码与 JSON / JSONL / JSONC / Jupyter `.ipynb` 高亮、Markdown、RTF
- 邮件 `.eml` / `.msg`
- 字幕 `.srt` / `.vtt` / `.ass` / `.ssa`
- PDF 与 PDF 兼容的 AI（需要 `pdfium.dll`）
- Office `doc / docx / docm / xls / xlsx / xlsm / ppt / pptx / pptm` 以及 WPS 的 `wps / et / dps`（依赖本机 Office 或 WPS 的预览组件）
- 图片 PNG / JPEG / GIF / BMP / WebP / TIFF / ICO、PSD 合成图、EMF / WMF，以及系统 WIC 支持的 HEIC / AVIF / JPEG XL 和常见相机 RAW
- 压缩包 zip / cbz / rar / cbr / 7z / tar / tar.gz / tgz / tar.bz2 / tbz2

## 制作自己的插件

第三方插件开发从 [`templates/plugin-template`](../templates/plugin-template) 开始，打包命令：

```powershell
pwsh .\scripts\pack-plugin.ps1 -Path <插件目录>
```

输出文件位于 `dist\plugins\<id>-<version>.peekrs`。完整字段、返回值与注意事项见 [插件开发指南](../docs/plugin-development.md) 和 [插件 ABI 规范](../docs/plugin-abi.md)。