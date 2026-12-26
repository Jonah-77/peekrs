# peekrs

在 Windows 资源管理器里选中文件，按空格看一眼，再按空格或 Esc 关闭。

peekrs 是一个用 Rust 写的轻量文件预览器：核心直接操作 Win32 窗口，后台线程负责解码和渲染，慢操作不阻塞键盘；预览类型通过一套带版本号的 C ABI 插件扩展。它是独立实现，不是 QuickLook 的移植或分支。

## 功能概览

- **空格预览**：资源管理器（含桌面）选中文件后按空格打开，按空格 / Esc 关闭；也支持 Total Commander、Directory Opus、7-Zip、XYplorer、Q-Dir、Files、OneCommander 等第三方文件管理器。
- **多选与切换**：单选时焦点留在资源管理器，方向键移动选择并自动跟随；多选时预览窗获得焦点，用 `←` / `→` 在选中项间切换。
- **预览窗口**：标题卡提供「打开 / 日夜切换 / 置顶 / 固定（最小化）」按钮；支持拖动、双击标题栏最大化 / 还原、右键标题栏复制路径或定位文件。设置里可选窗口大小：自适应、贴边模式、最大化；贴边模式下无法预览的提示窗口仍保持自适应大小。
- **文件夹**：固定的 960×640 大缩略图网格，文件夹在前、自然排序；异步加载系统缩略图并适配亮暗主题；底部统计文件夹数、文件数和总大小；支持滚轮、滚动条、返回按钮、鼠标侧键和 Backspace 前进 / 后退。
- **快捷方式**：预览 `.lnk` 快捷方式时自动解析并直接预览它指向的文件或文件夹。
- **压缩包**：`zip / cbz / rar / cbr / 7z / tar / tar.gz / tgz / tar.bz2` 逐级浏览，按需解压单个条目并交给对应渲染器预览。
- **Office**：`doc(x)(m)` 通过本机 Microsoft Word 导出 PDF 后按真实纸张分页预览（保留页边距与页面边界，首次约 3–4 秒，之后复用缓存），未安装 Word 或导出失败时回退系统预览处理器；`xls(x)(m) / ppt(x)(m)` 与 WPS 的 `.wps / .et / .dps` 调用本机已安装的 Microsoft Office 或 WPS 预览处理器，不修改源文件；支持左键选中文本 / 单元格 / 图片并复制（按住可拖选单元格区域）、右键菜单复制、右键拖动滚动、滚轮滚动、滚动条操作；可后台预热（关 / 上次使用 / 全部）。
- **PDF / AI**：通过 `pdfium.dll` 渲染，连续多页滚动、按需渲染与滚动条、`Ctrl` + 滚轮缩放、右键拖动平移、右键菜单复制文本 / 全选 / 复制当前页为图片；支持文本选择复制、跨页 `Ctrl+F` 查找、点击内嵌图片按原始分辨率复制；左键按住拖出即时选框（松手选框消失但选中内容保留高亮），从左往右只选中完全框住的内容，从右往左变为橙色交叉选框、碰到即选中，可混合选中文字与内嵌图片并复制。
- **图片与设计稿**：PNG / JPEG / GIF / BMP / WebP / TIFF / ICO、PSD 合成图、EMF / WMF 图元文件、PDF 兼容的 AI，以及通过系统 WIC 解码的 HEIC / AVIF / JPEG XL 和常见相机 RAW；支持滚轮缩放、左键框选区域、右键拖动平移、右键菜单复制图片 / 选区，以及透明背景棋盘格。
- **文本与文档**：纯文本、代码（语法高亮，含 JSONL / NDJSON 与 Jupyter `.ipynb`）、Markdown、RTF（显示正文）、`.eml` / `.msg` 邮件、SRT / VTT / ASS / SSA 字幕（整理为时间轴）；支持左键选中复制、右键菜单复制 / 全选和文内 `Ctrl+F` 查找。
- **表格与媒体**：CSV / TSV / PSV 表格视图；HTML / SVG、MHTML / MHT、音频、视频通过 WebView2 插件渲染和播放。
- **插件体系**：主程序只保留高频低依赖能力，其余格式按需装官方插件：`fonts`（TTF / OTF / TTC / OTC / WOFF / WOFF2 字体样张）、`ebook`（EPUB / FB2 / MOBI / AZW3 正文、CBZ / CBR 漫画缩略图总览）、`dxf`（二维 DXF 与 HP-GL/2 PLT 图纸）、`mesh3d`（STL / OBJ / 3MF 三维模型）、`torrent`（种子摘要）、`web`（网页 / MHT / 表格 / SVG / 音视频）。插件包后缀 `.peekrs`；可在设置 →「插件」中查看版本、安装、更新或卸载官方插件，也可以把 `.peekrs` 放进资源管理器按空格确认安装；附带模板与《插件开发指南》。
- **设置与系统集成**：托盘设置页可调预览键、方向键跟随、切换窗口时保持打开、图片缩放上限、预览窗口大小、外观模式、开机自启、Office 预热，并管理官方插件；支持高 DPI、深浅色主题、启动提示、单实例和检查更新（只提示 / 下载到桌面，不自动安装）。

## 官方插件

主程序 Release 只包含便携版和安装包；插件包在单独的 [插件 Release](https://github.com/Jonah-77/peekrs/releases/tag/plugins-v1.0.3)（`plugins-v*` 标签）发布。插件按依赖、体积和常用程度分为两类。

插件包统一使用 `.peekrs` 后缀。推荐在 peekrs 的「设置 → 插件」页检查并安装可自选插件：程序只读取 `Jonah-77/peekrs` 的官方 `plugins-v*` Release，下载后校验 SHA-256、清单、id、版本、ABI 与目录结构；首次安装会立即加载生效，已安装插件的更新或重新安装会先保存到待更新目录，重启 peekrs 时自动替换；已安装的可选插件可直接卸载，已经加载的插件会在重启后删除其目录。也可以手动下载 `.peekrs`，在资源管理器选中按空格，确认卡片信息后按 Enter 或点击「安装插件」；手动覆盖已安装插件前请先退出 peekrs。

### 默认内置插件

以下插件随主程序安装包和便携版一起提供，安装主程序后即可使用，不需要单独安装插件包；设置 →「插件」页只显示其版本，并随主程序 Release 一起更新。插件 Release 中的同名 `.peekrs` 用于离线重装或手动更新。

| 插件 | 支持格式 | 功能 | 源码 | 下载 |
| --- | --- | --- | --- | --- |
| 种子摘要 `torrent` | `.torrent` | 解析种子文件，显示名称、大小、文件数量与主要文件列表 | [plugins/peekrs-plugin-torrent](plugins/peekrs-plugin-torrent) | [torrent-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/torrent-1.0.0.peekrs) |
| 网页与媒体 `web` | `.html .htm .svg .mhtml .mht .mp4 .webm .mov .m4v .mp3 .wav .flac .m4a .aac .ogg .opus .csv .tsv .psv` | 使用系统 WebView2 渲染网页、SVG、MHT 与表格，并播放常见音视频 | [plugins/peekrs-plugin-web](plugins/peekrs-plugin-web) | [web-1.0.1.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/web-1.0.1.peekrs) |

### 可自选插件

以下格式依赖较重或使用频率相对较低，不随主程序附带，需要时按需下载安装。以后新增插件也按同样标准判断：零成本或顺带支持的能力直接进主程序或并入已有插件，需要额外依赖且不常用的做成可自选插件。

| 插件 | 支持格式 | 功能 | 源码 | 下载 |
| --- | --- | --- | --- | --- |
| 字体预览 `fonts` | `.ttf .otf .ttc .otc .woff .woff2` | 用字体本身绘制样张，支持单字体、字体合集与网页字体 | [plugins/peekrs-plugin-fonts](plugins/peekrs-plugin-fonts) | [fonts-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/fonts-1.0.0.peekrs) |
| 电子书与漫画 `ebook` | `.epub .mobi .azw3 .fb2 .cbz .cbr` | 电子书显示书名、目录与正文；CBZ / CBR 漫画生成前几页缩略图总览 | [plugins/peekrs-plugin-ebook](plugins/peekrs-plugin-ebook) | [ebook-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/ebook-1.0.0.peekrs) |
| CAD 图纸 `dxf` | `.dxf .plt` | DXF 与 HP-GL/2 绘图仪 PLT 二维预览：线、多段线、编码折线、圆、弧、椭圆、样条、文字、块引用、填充与标注；支持滚轮缩放、拖动平移、双击适应窗口与旋转 90° | [plugins/peekrs-plugin-dxf](plugins/peekrs-plugin-dxf) | [dxf-1.0.2.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/dxf-1.0.2.peekrs) |
| 3D 模型 `mesh3d` | `.stl .obj .3mf` | 原生软件渲染三维网格，支持左键拖动旋转、滚轮缩放、双击或 `R` 键复位视图；STL 支持 ASCII 与二进制，OBJ 支持多边形与负索引，3MF 解析模型与组件变换；超过 8 万三角面时抽样显示并在状态栏提示 | [plugins/peekrs-plugin-mesh3d](plugins/peekrs-plugin-mesh3d) | [mesh3d-1.0.0.peekrs](https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/mesh3d-1.0.0.peekrs) |

所有官方插件源码都在 [`plugins/`](plugins) 下，说明见 [plugins/README.md](plugins/README.md)；制作第三方插件请从 [templates/plugin-template](templates/plugin-template) 开始。

## 下载与构建

发布版只会在维护者明确发版时创建，见「版本与发布约定」。目前从源码构建：

```powershell
cargo build --release --workspace
cargo test --workspace
```

产物为 `target\release\peekrs.exe`（若设置了 `CARGO_TARGET_DIR`，去对应目录查找）。直接运行 `peekrs.exe` 会常驻等待空格；也可以用 `peekrs.exe <文件> [更多文件…]` 立即预览指定文件，方便调试。

PDF 预览需要 `pdfium.dll` 与 `peekrs.exe` 放在同一目录，或放到 `%LOCALAPPDATA%\peekrs\pdfium.dll`。Office 预览依赖本机安装的 Microsoft Office 或 WPS；网页 / 表格 / 音视频依赖 Microsoft Edge WebView2 运行时。

配置与缓存位于 `%LOCALAPPDATA%\peekrs`，日志位于 `%TEMP%\peekrs.log`。

## 打包

```powershell
# 需要 Inno Setup 6 的 ISCC.exe（加入 PATH、装在默认目录，或用 -InnoSetupDir 指定）
pwsh .\scripts\package.ps1
# 构建机没有 pdfium.dll 时自动下载
pwsh .\scripts\package.ps1 -DownloadPdfium
```

输出到 `dist\`：`peekrs-<版本>-win64-portable.zip`（便携版）与 `peekrs-<版本>-win64-setup.exe`（安装包）。版本号取自根目录 `Cargo.toml`。

## 仓库结构

```
crates/peekrs-abi              插件 ABI：PreviewRequest / PreviewResult / PluginVTable
crates/peekrs                  主程序：热键、单实例、预览窗、内置渲染、插件加载、.peekrs 安装包
plugins/peekrs-plugin-fonts    官方字体插件（TTF/OTF/TTC/OTC/WOFF/WOFF2）
plugins/peekrs-plugin-ebook    官方电子书与漫画插件（EPUB/FB2/MOBI/AZW3/CBZ/CBR）
plugins/peekrs-plugin-dxf      官方 CAD 图纸插件（二维 DXF / HP-GL/2 PLT）
plugins/peekrs-plugin-mesh3d   官方 3D 模型插件（STL / OBJ / 3MF）
plugins/peekrs-plugin-torrent  官方种子文件摘要插件
plugins/peekrs-plugin-web      官方 WebView2 插件（网页 / 表格 / SVG / 音频 / 视频）
templates/plugin-template      第三方插件起步模板（含 manifest.txt 与最小 lib.rs）
installer/peekrs.iss            Inno Setup 安装包脚本
scripts/package.ps1             本地打包脚本（便携版 zip + 安装包 exe）
scripts/pack-plugin.ps1         把任意插件目录打成 .peekrs 插件包
licenses/pdfium-LICENSE.txt     pdfium 运行库许可
docs/plugin-development.md      插件开发指南（面向插件作者，含打包与安装）
docs/plugin-abi.md              插件 ABI 规范
docs/project-handoff.md         项目交接档案（供后续维护者接手使用）
plugins/README.md               官方插件列表与下载入口
.github/workflows/ci.yml        手动触发的完整检查（格式、clippy、测试与打包校验）
.github/workflows/release.yml   主程序发布（v* 标签：便携版 + 安装包）
.github/workflows/plugins.yml   插件发布（plugins-v* 标签：自动打包 plugins/ 下全部官方插件 + plugins.json 目录 + SHA256SUMS.txt）
```

主程序按职责拆分模块：`app`（进程与消息循环）、`hook`（键盘钩子）、`selection`（Shell 与第三方文件管理器取选中项）、`host`（插件加载分发）、`plugin_package`（`.peekrs` 读取与安装）、`plugin_updates`（官方插件目录、下载校验与待更新替换）、`render`（内置渲染分派）、`pdf`、`office` / `office_host`、`archive`、`highlight`、`markdown`、`mail`、`rtf`、`subtitle`、`metafile`、`wic`、`window`（预览窗与后台渲染）、`settings`、`paint`、`config`、`theme`、`tray`、`toast`、`update`。

### 插件包与开发文档

在设置 →「插件」页可直接检查官方插件更新、安装可自选插件、重新安装或卸载已装插件；插件列表和总数由官方插件 Release 附带的 `plugins.json` 目录动态生成，仓库新增插件无需更新主程序，插件较多时页面可滚轮或拖动滚动条浏览。下载前只接受官方 `plugins-v*` Release 地址，并校验 SHA-256、清单、id、版本、ABI 与目录结构；卸载会先请求确认，未加载的插件立即删除，正在运行的插件在下次启动时于加载插件前移除。也可在资源管理器选中 `.peekrs` 文件按空格，确认卡片上的信息后按 Enter 或点击「安装插件」；首次安装立即生效，安装成功会弹出提示框，手动覆盖已安装插件前需要退出 peekrs。官方插件包通过单独的插件 Release 发布，资产附带 `plugins.json` 与 `SHA256SUMS.txt`，下载入口见上表与 [plugins/README.md](plugins/README.md)。插件开发从 `templates/plugin-template` 开始，打包用 `pwsh .\scripts\pack-plugin.ps1 -Path <插件目录>`，完整说明见 [docs/plugin-development.md](docs/plugin-development.md)。

新接手的维护者请先读 [docs/project-handoff.md](docs/project-handoff.md)。

## 版本与发布约定

- 版本号只在**发版时**变更；日常修复、功能和重构直接提交到 `main`，不递增版本号、不打 tag、不创建 GitHub Release。
- 日常推送 `main` 不会自动运行 CI 或发布：`.github/workflows/ci.yml` 改为 `workflow_dispatch` 手动触发，本地按需运行 fmt / clippy / test；只有明确要发版或覆盖版本时，才创建或移动 `v*` / `plugins-v*` 标签触发对应发布流水线。
- 当前版本基线为 `1.0.0`。
- 主程序发版：更新 `Cargo.toml` 版本与 `Cargo.lock` → 按需写 `docs/release-notes/vX.Y.Z.md` → 提交 → 创建并推送 `vX.Y.Z` 标签，由 `.github/workflows/release.yml` 构建便携版和安装包并创建 Release；主程序 Release 只放这两个安装包。
- 插件发版：按需修改插件版本号 → 更新 README 与 `plugins/README.md` 中的下载链接 → 写 `docs/release-notes/plugins-vX.Y.Z.md` → 提交 → 创建并推送 `plugins-vX.Y.Z` 标签，由 `.github/workflows/plugins.yml` 自动发现 `plugins/*/package/manifest.txt`、打包全部官方 `.peekrs`、生成 `plugins.json` 目录与校验和，并创建单独的插件 Release。
- 发布标签必须与 `Cargo.toml` 中的主程序版本一致，流水线会校验。
- 历史 `0.29.x` 开发记录已清理，不再作为版本号延续。

## 已知限制

- 第三方文件管理器通过剪贴板桥接读取选中项，会短暂改写并恢复剪贴板（不保留 OLE 私有格式）。
- Office 预览依赖本机 Office / WPS 预览处理器；未安装或默认程序不支持预览时只显示说明。Excel / PowerPoint 首次冷启动需要数秒，预热后通常 0.1–0.4 秒；Word 纸张分页预览依赖 Microsoft Word，首次导出约 3–4 秒，同一文件再次打开直接使用缓存，未安装 Word 时回退系统预览处理器（无纸张边界）。
- 压缩包不支持加密条目、`.tar.xz` 和单文件 `.gz`，每个目录最多列出 60 项。
- 图片解码有像素与内存上限，PDF 单页有最大边长限制；超出时显示原因而不是硬解。
- 音视频和网页依赖 WebView2 运行时，播放格式取决于 WebView2 内置解码器。
- 字体样张和电子书 / 漫画由官方 `.peekrs` 插件提供，不安装时对应文件只显示无法预览；电子书插件不支持带 DRM 或 HUFF/CDIC 压缩的 MOBI / AZW3，暂不支持 CHM；漫画插件只显示前 8 页的缩略图总览，不提供翻页阅读。
- CAD 图纸由官方 `dxf` 可选插件提供，支持 ASCII / 二进制二维 DXF，以及 ASCII HP-GL/2 绘图仪 PLT（含 `PE` 编码折线、圆弧、圆、矩形、文字与常用填充）；暂不渲染 3D 实体（如 3DSOLID、REGION、MESH）、外部参照图片与部分复杂标注，PLT 暂不支持二进制 HP-GL/2 与多边形缓冲填充，遇到时会跳过并在底部状态栏提示；DWG 暂不支持。三维模型由官方 `mesh3d` 可选插件提供，只渲染三角网格本身，不解析材质、贴图、灯光与动画；大型模型超过 8 万三角面时抽样显示。STEP / NX 等参数化 CAD 格式与 DWG 需要重型 CAD 内核或外部转换器，暂不内置，评估结论见项目档案。
- 插件更新和卸载时 Windows 会锁定已加载的 DLL：在设置 →「插件」中更新或重新安装会保存到待更新目录，卸载会写入待移除标记，二者都在重启 peekrs 时自动生效；手动覆盖安装前需要先退出 peekrs。

## 插件与许可

插件是导出 `peekrs_plugin_entry_v1` 的 `cdylib`，可返回 BGRA 位图、文本或自建子窗口；完整字段和所有权规则见 [docs/plugin-abi.md](docs/plugin-abi.md)，面向插件作者的入门文档见 [docs/plugin-development.md](docs/plugin-development.md)，示例见 `plugins/` 下的官方插件和 `templates/plugin-template`。

项目使用 MIT 许可，见 [LICENSE](LICENSE)。

## 致谢 QuickLook

peekrs 的空格预览交互受到 [QuickLook](https://github.com/QL-Win/QuickLook) 的启发，在此向 QuickLook 项目及其作者、插件开发者致敬。

peekrs 与 QuickLook 项目及作者没有隶属、合作或背书关系，也没有使用、移植或翻译 QuickLook 的源代码。peekrs 的程序、预览窗口、渲染器、`.peekrs` 插件体系与插件包格式均为独立实现，采用 MIT 许可；QuickLook 的名称与仓库链接仅用于说明设计灵感来源，两者的插件格式互不兼容。

插件可以自选许可，但 GPL 系插件请通过进程外方式接入，避免动态加载带来的许可义务扩散。