# peekrs 项目交接档案

这份档案写给后续接手这个仓库的维护者。先读本文件，再打开仓库查看最新源码即可继续；有冲突时以 `main` 分支最新提交为准。

- 仓库：<https://github.com/Jonah-77/peekrs>
- 当前版本：1.0.0
- 档案更新：2026-12-26

## 1. 项目是什么

peekrs 是 Windows 上的轻量文件预览器：在资源管理器选中文件按空格弹出预览，再按空格或 Esc 关闭。项目使用 Rust 编写，直接调用 Win32 API，后台线程负责解码与渲染，慢操作不阻塞键盘；不同格式通过带版本号的 C ABI 插件扩展。

它是独立实现，不是 QuickLook 的移植或分支；插件包使用自己的 `.peekrs` 后缀，不兼容 QuickLook 的 `.qlplugin`。

空格预览的产品思路受到 [QuickLook](https://github.com/QL-Win/QuickLook) 的启发。peekrs 与 QuickLook 项目及作者没有隶属、合作或背书关系，也没有使用、移植或翻译其源代码；QuickLook 的名称与链接仅用于致谢和说明灵感来源。

## 2. 当前能力

### 主程序内置

- 文件夹大缩略图网格、`.lnk` 快捷方式解析；
- 纯文本、代码高亮（含 JSON / JSONL / JSONC 与 Jupyter `.ipynb`）、Markdown、RTF；
- 邮件 `.eml` / `.msg`；
- 字幕 `.srt` / `.vtt` / `.ass` / `.ssa`；
- PDF 与 PDF 兼容的 AI（`pdfium.dll`）；
- Office `doc / docx / docm / xls / xlsx / xlsm / ppt / pptx / pptm`，以及 WPS 的 `wps / et / dps`（依赖本机 Office 或 WPS 预览处理器，按扩展名与默认程序选择已注册的 Shell 预览处理器）；
- 图片 PNG / JPEG / GIF / BMP / WebP / TIFF / ICO、PSD、EMF / WMF，以及系统 WIC 支持的 HEIC / AVIF / JPEG XL 与常见相机 RAW；
- 压缩包 zip / cbz / rar / cbr / 7z / tar / tar.gz / tgz / tar.bz2 / tbz2；
- `.peekrs` 插件包信息卡片与安装；设置 →「插件」页检查、下载、校验并安装、更新或卸载官方插件。

### 官方 `.peekrs` 插件

插件包通过单独的插件 Release（`plugins-v*` 标签）发布，主程序 `v*` Release 只包含便携版和安装包；当前官方插件 Release 为 `plugins-v1.0.3`。插件按依赖、体积和常用程度分为两类：

- 默认内置插件：`web`、`torrent`，随主程序和便携版一起提供，设置 →「插件」页只展示版本并随主程序更新；插件 Release 中的同名包用于离线重装或手动更新；
- 可自选插件：`fonts`、`ebook`、`dxf`、`mesh3d`，不随主程序附带，可在设置 →「插件」页安装、更新、重新安装或卸载，也可下载 `.peekrs` 后按空格安装。

| 插件 | 分类 | 支持格式 | 说明 |
| --- | --- | --- | --- |
| `torrent` | 默认内置 | `.torrent` | 解析种子并生成文字摘要 |
| `web` | 默认内置 | `.html .htm .svg .mhtml .mht .mp4 .webm .mov .m4v .mp3 .wav .flac .m4a .aac .ogg .opus .csv .tsv .psv` | WebView2 子窗口，每预览独立 STA 线程，支持页内前进 / 后退与预热；MHTML / MHT 在本地解包（支持 base64、quoted-printable、嵌套 MIME 资源与 CSS / 图片 / 脚本的相对路径镜像），把资源地址重写为本地 `file://` 后显示 |
| `fonts` | 可自选 | `.ttf .otf .ttc .otc .woff .woff2` | 用字体本身绘制样张；WOFF 由插件解包，WOFF2 使用 `woff2-patched`；网页字体内存解码后写临时 SFNT 文件交给 GDI，绘制结束删除 |
| `ebook` | 可自选 | `.epub .mobi .azw3 .fb2 .cbz .cbr` | 电子书提取书名、目录与正文；漫画取前 8 页生成缩略图总览；MOBI / AZW3 只支持未压缩与 PalmDOC LZ77，遇到 DRM 或 HUFF/CDIC 会提示不支持，暂不支持 CHM |
| `dxf` | 可自选 | `.dxf .plt` | 原生 Rust 解析 ASCII 与二进制二维 DXF（不引入第三方解析依赖），并解析 ASCII HP-GL/2 绘图仪 PLT（`PA / PU / PD / PR`、`PE` 编码折线、`AA / AR / AT / RT` 圆弧、`CI` 圆、矩形与填充、`BZ / BR` 贝塞尔、`LB` 文字、PCL/PJL 外包装跳过）；共用自建 Win32/GDI 子窗口绘制线、多段线（含 bulge）、圆、弧、椭圆、样条、文字 / 多行文字、块引用与阵列、DIMENSION 匿名块、实体填充与图案填充；滚轮按光标缩放、左键拖动平移、双击适应窗口、带滚动条、状态栏按钮或 `R` 键旋转 90°；DXF 跳过 3D 实体与外部参照图片，PLT 跳过二进制 HP-GL/2 与多边形缓冲填充，并在底部状态栏提示；`release_window` 向预览线程投递关闭消息后立即返回 |
| `mesh3d` | 可自选 | `.stl .obj .3mf` | 原生 GDI 子窗口与 z-buffer 软件光栅器，不依赖图形运行时；STL 支持 ASCII / 二进制，OBJ 支持多边形扇形三角化与正负索引，3MF 用 `zip` 读取 `.model` 并解析对象、组件引用与 `build` 变换；包围球归一化、面法线双面光照、左键拖动旋转、滚轮缩放、双击 / `R` 键 / 状态栏按钮复位；超过 80,000 三角面按 stride 抽样并在状态栏提示；`release_window` 投递关闭消息后立即返回 |

插件列表与下载入口见根目录 [README](../README.md) 和 [plugins/README.md](../plugins/README.md)。

### 后续格式评估

- 本机后缀扫描（定向扫描 250,113 个文件、429 种后缀；全盘 2,100,886 个文件、5,057 种后缀）显示：`.stl` 333、`.obj` 2、`.3mf` 1，已落地为 `mesh3d` 可选插件；`.ipynb` 36、`.mht` 68、`.mhtml` 27、`.wps` 11 已作为零成本能力并入主程序（`.ipynb` 高亮、Office 白名单）或 `web` 插件（MHT 解包）；`dxf` 保持 `.dxf .plt`。
- **DWG（本机 129 个）**：与 DXF 同属 AutoCAD 几何，但 DWG 是私有二进制容器，且各版本格式持续变化。可选方案为：① 调用 ODA File Converter 转为 DXF 再交给现有 `dxf` 渲染（需要用户另装外部程序，许可证与分发受限，且属于进程外依赖）；② 引入 LibreDWG（GPLv3，解析覆盖有限，许可与动态加载风险高）；③ 自研 DWG 解析器（投入过大）。结论：暂不塞进 `dxf` 插件或主程序；若后续确有高频需求，单做成 `dwg` 可选插件，优先采用“检测本机 ODA File Converter / 用户指定转换器 → 转临时 DXF → 调用 `dxf` 解析绘制”的进程外方案，界面明确提示依赖，不实现原生 DWG 解析。
- **STEP / NX 等参数化 CAD（本机 `.stp` 42、`.step` 1、`.x_t` 40、`.prt` 66）**：属于 B-rep 参数化实体，不是三角网格，不能复用 `mesh3d` 的 STL/OBJ 渲染路径。开源方案 Open CASCADE（OCCT）可读 STEP 并做三角化显示，但体积、构建链和 LGPL 许可复杂；`.prt`（NX）与 `.x_t`（Parasolid）闭源且各版本兼容性差。结论：暂不立项；未来如做，应独立为进程外可选插件（如 `cad3d`），先评估 OCCT 只读 STEP 并输出网格的可行性，NX / Parasolid 不承诺，除非用户本机已有 CAD 提供命令行转换。
- 旧视频 `.avi` 19 / `.flv` 19 / `.wmv` 2：不为了少量旧格式给主程序或 `web` 插件引入 FFmpeg；继续依赖 WebView2 当前支持的 MP4 / WebM 等格式。
- 其他轻量候选：`.xmind`（3）、`.chm`（43，已有电子书插件后续可补）、`.odt/.ods/.odp`（可由系统 Office / WPS 预览处理器覆盖）、`.ps/.eps`（需 Ghostscript 或进程外转换，暂缓）；`jar` 730 与 `apk` 68 属于开发包 / 安装包，暂不提供反编译式预览。

## 3. 仓库结构

```text
crates/peekrs-abi/           插件 C ABI v1：PreviewRequest / PreviewResult / PluginVTable
crates/peekrs/               主程序
  src/
    app.rs                   进程、单实例、消息循环、命令行 --probe
    hook.rs                  低级键盘钩子（空格开关、Esc、Enter、方向键、Ctrl+F）
    selection.rs             Explorer 与第三方文件管理器取选中项
    window.rs                预览窗状态机、输入、绘制、渲染调度、历史、右键菜单
    render.rs                内置渲染分派（插件优先，然后 builtin）
    host.rs                  插件发现、加载、分发、运行中追加加载
    plugin_package.rs        .peekrs 读取、校验与安装
    plugin_updates.rs        官方插件目录、Release 下载校验、待更新替换与待卸载清理
    pdf.rs                   pdfium 动态加载、页面渲染、文本与图片对象
    office.rs / office_host.rs  系统 Office 预览宿主、内嵌图片提取
    archive.rs               压缩包列表与按需解压缓存
    gallery.rs               xlsx 内嵌图片提取与查看
    rtf.rs / subtitle.rs / metafile.rs / highlight.rs / markdown.rs / mail.rs / wic.rs
    paint.rs / theme.rs / settings.rs / tray.rs / toast.rs / update.rs / config.rs
    exif.rs / clipboard.rs / shell.rs / sort.rs / log.rs
plugins/
  peekrs-plugin-fonts/       官方字体插件
  peekrs-plugin-ebook/       官方电子书与漫画插件
  peekrs-plugin-dxf/         官方 CAD 图纸插件（二维 DXF / HP-GL/2 PLT）
  peekrs-plugin-mesh3d/      官方 3D 模型插件（STL / OBJ / 3MF）
  peekrs-plugin-torrent/     官方种子摘要插件
  peekrs-plugin-web/         官方 WebView2 插件
templates/plugin-template/   第三方插件模板（独立 Cargo 工程）
scripts/package.ps1          便携 zip 与安装包
scripts/pack-plugin.ps1      把插件目录打成 .peekrs
scripts/build-plugin-catalog.ps1 从 plugins/*/package/manifest.txt 生成 plugins.json
installer/peekrs.iss         Inno Setup 脚本
docs/plugin-development.md   插件开发指南
docs/plugin-abi.md           插件 ABI 字段说明
docs/project-handoff.md      本文件
.github/workflows/           CI 与标签发布
```

## 4. 构建、测试与发布

环境变量按本机实际工具链设置，示例：

```powershell
$env:CARGO_HOME = '<cargo-home>'
$env:RUSTUP_HOME = '<rustup-home>'
$env:CARGO_TARGET_DIR = '<target-dir>'
$cargo = '<cargo-home>\bin\cargo.exe'

& $cargo fmt --all
& $cargo clippy --workspace --all-targets -- -D warnings
& $cargo test --workspace
& $cargo build --release --workspace
```

插件打包：

```powershell
pwsh -NoProfile -File .\scripts\pack-plugin.ps1 -Name peekrs-plugin-fonts
pwsh -NoProfile -File .\scripts\pack-plugin.ps1 -Name peekrs-plugin-ebook
pwsh -NoProfile -File .\scripts\pack-plugin.ps1 -Name peekrs-plugin-dxf
pwsh -NoProfile -File .\scripts\pack-plugin.ps1 -Name peekrs-plugin-mesh3d
pwsh -NoProfile -File .\scripts\pack-plugin.ps1 -Name peekrs-plugin-torrent
pwsh -NoProfile -File .\scripts\pack-plugin.ps1 -Name peekrs-plugin-web
```

输出位于 `dist\plugins\<id>-<version>.peekrs`。完整发布包用 `pwsh .\scripts\package.ps1`（未构建时去掉 `-SkipBuild`，缺少 pdfium 时加 `-DownloadPdfium`，需要 Inno Setup 6 的 `ISCC.exe`）。便携版输出 `dist\peekrs-<version>-win64-portable.zip`，安装包输出 `dist\peekrs-<version>-win64-setup.exe`。

主程序发版：

1. 更新根目录 `Cargo.toml` 的 `[workspace.package].version`，同步 `Cargo.lock`；
2. 写 `docs/release-notes/vX.Y.Z.md`；
3. 提交并推送 `main`；日常提交不会自动触发 CI，本地运行 fmt / clippy / test 验证，需要云端完整检查时手动触发 `ci.yml`；
4. 创建并推送 `vX.Y.Z` 标签，`.github/workflows/release.yml` 会校验标签与 `Cargo.toml` 版本一致，构建便携包和安装包，并创建只包含这两个安装包的 GitHub Release；
5. 发布后核对 Release 资产是否齐全。

插件发版：

1. 按需修改要更新的插件版本号（`Cargo.toml`、`package/manifest.txt`、`src/lib.rs` 中的 `VERSION`）；
2. 同步更新根目录 README 与 `plugins/README.md` 中的下载链接；
3. 写 `docs/release-notes/plugins-vX.Y.Z.md`；
4. 提交并推送 `main`，创建并推送 `plugins-vX.Y.Z` 标签，`.github/workflows/plugins.yml` 会自动发现 `plugins/*/package/manifest.txt`、打包全部官方 `.peekrs`、调用 `scripts/build-plugin-catalog.ps1` 生成 `plugins.json` 目录与 `SHA256SUMS.txt` 并创建单独的插件 Release；
5. 发布后核对所有插件包、`plugins.json`、`SHA256SUMS.txt` 资产与 README 链接是否一致。官方插件的 `package/manifest.txt` 支持 `bundled=true`（随主程序内置）与 `catalog_order=N`（设置页排序）两个目录字段；新增插件只需放入 `plugins/` 并推插件标签，设置页会自动读取新数量。

`plugins-vX.Y.Z` 是整批插件的发布批次号，不要求等于每个插件包的版本号：各插件仍保留自己的 `version`，包名固定为 `<id>-<version>.peekrs`。主程序从资产文件名解析每个插件版本；`plugins.yml` 在发布前校验 `plugins.json`、清单与包文件名一一对应，避免后续更新检查因版本号不一致而找不到包。

日常修复和功能直接提交到 `main`，不在日常提交中改版本号、打标签或触发 CI / 发布；`.github/workflows/ci.yml` 为 `workflow_dispatch` 手动触发，只有明确发版或覆盖版本时才创建或移动 `v*` / `plugins-v*` 标签。

运行时文件：

- 用户插件：`%LOCALAPPDATA%\peekrs\plugins\<id>\`
- 配置与缓存：`%LOCALAPPDATA%\peekrs\`
- 日志：`%TEMP%\peekrs.log`
- 便携目录示例：`<便携目录>\peekrs.exe`、`plugins\`、`pdfium.dll`

部署便携版前先确认没有正在进行的预览操作，结束 `peekrs.exe` 后覆盖文件并重启，检查日志中的“已加载 N 个插件”。

## 5. 运行时架构

### 启动与驻留

`main.rs` 调用 `app.rs`，完成单实例校验后先调用 `plugin_updates::apply_pending_updates()` 处理待卸载插件并替换已校验的待更新插件，再执行 `Host::load()` 加载插件并进入消息循环常驻。

`Host::load()` 先扫描 `<exe目录>\plugins\`（顶层 `.dll` 或一级子目录里的 `.dll`），再扫描 `%LOCALAPPDATA%\peekrs\plugins\`，跳过 `.` 开头的临时目录，按 canonical path 去重。加载时查找 `peekrs_plugin_entry_v1`，校验 ABI，按需调用 `create` 与 `prewarm`。已映射的插件 DLL 在进程存活期间不卸载；`.peekrs` 安装通过 `Host::load_installed` 追加加载。

### 一次空格预览

1. `hook.rs` 捕获空格，根据 `window::is_visible()` 决定打开或关闭，取 Explorer 选中项交给预览窗；
2. `State::begin(path)` 保存当前文件夹缩略图缓存、解析 `.lnk`、递增请求编号、清理旧内容，再在后台线程调用 `render_file()`；
3. `render_file()` 先交给 `Host::render`，插件返回 `rc::OK` 即采用；`rc::DECLINED` 或 `rc::FAILED` 继续尝试下一个插件，最后由 `render::builtin` 兜底；
4. 结果通过 `PostMessage(MSG_RENDERED)` 回到 UI 线程，编号过期的结果直接丢弃；
5. `Rendered` 变体包括 `Image`、`Text`、`Folder`、`Archive`、`Pdf`、`Hwnd`、`OfficeHost`、`PluginPackage`、`Message`。

内置渲染顺序：`folder` → `.peekrs` → `pdf` → `office` → `mail` → `rtf` → `subtitle` → `archive` → `metafile` → `psd` → `try_image` → `wic` → `try_text`。

### 交互规则

- 空格打开 / 关闭，Esc 关闭，Enter 打开文件（在 `.peekrs` 卡片上是安装插件），双击标题栏最大化 / 还原；
- 多选时用 `←` / `→` 在选中项之间切换；单选时由 Explorer 处理方向键，预览跟随选区；
- 预览窗提供标题卡按钮：打开、返回、日夜切换、置顶、固定（最小化）；
- 文件夹预览只支持单击进入、悬停高亮、滚轮滚动、返回 / 前进（Backspace、标题栏返回、鼠标侧键）、底部统计；刻意不提供重命名、拖放、复制剪切粘贴、多选、删除、新建、刷新、`Ctrl+A`、`Enter`，不要擅自加回；
- 返回文件夹时使用最近 6 个文件夹的缩略图缓存，避免缩略图闪烁；
- PDF 支持连续多页滚动、文本与内嵌图片混合选择（左往右全包含，右往左橙色交叉）、`Ctrl+F` 跨页查找与复制；
- Office 通过本机预览处理器显示，支持复制文本 / 单元格 / 图片、右键菜单、内嵌图片提取，以及关闭查看窗后焦点回到后面的窗口；
- 图片支持滚轮缩放、左键选区、右键拖动平移、透明棋盘格。

## 6. `.peekrs` 插件体系

- 格式：平铺 ZIP，最多 24 个文件，单文件解压 ≤128 MB，总计 ≤192 MB；不允许目录、路径分隔符、`..`、`.` 开头文件名或控制字符；
- `manifest.txt`（UTF-8，`key=value`，`#` 注释）：`id`、`name`、`version`、`author`、`license`、`entry`、`extensions`、`description`；`id` 只允许小写字母、数字、`-`、`_`，最长 40；
- 安装位置：`%LOCALAPPDATA%\peekrs\plugins\<id>\`。先解压到临时目录再整体移动；目标目录已有插件且 DLL 被占用时提示先退出 peekrs；
- 安装成功会弹出提示框并立即调用 `Host::load_installed` 加载；已安装同一 `id` 时卡片显示「已安装」；
- 设置 →「插件」页只读取官方仓库的 `plugins-v*` Release：先解析 Releases 网页与 `expanded_assets` 页面里的版本、资产链接和 `sha256:` digest（不占 API 配额），页面不可用时再用 GitHub API 兜底；每个插件的版本从 `<id>-<version>.peekrs` 资产名读取，一个 Release 可同时包含多个不同版本的插件包；插件显示信息、内置分类与数量从 Release 资产 `plugins.json` 动态读取（离线或缺失时回退内置静态表）。页面列表区域可滚动：滚轮、PageUp / PageDown / Home / End 和可拖动滚动条；插件卡片按可视区域裁剪命中。<br>下载后按 digest 校验，再检查 manifest id、版本、目录结构与 ABI；首次安装立即加载，更新或重新安装写入 `.pending\<id>.peekrs` 与 `.pending\<id>.sha256`，下次启动在 `Host::load` 前替换。已安装的可选插件卡片提供「卸载」按钮（内置插件不可卸载），确认后若目录未被占用则立即删除，否则写入 `.remove\<id>` 标记并在下次启动 `Host::load` 前删除插件目录、清掉同 id 的待更新包。插件发布流水线同时生成 `plugins.json` 与 `SHA256SUMS.txt` 供自动目录和手动核对；
- ABI 细节见 `docs/plugin-abi.md` 和 `docs/plugin-development.md`；
- 插件选择 `<exe目录>\plugins\` 优先于 `%LOCALAPPDATA%\peekrs\plugins\`，排在前面的插件先匹配扩展名。

### 官方插件目录

详见 [plugins/README.md](../plugins/README.md)。

## 7. 维护注意事项

1. 离开文件夹内容时，`begin()` 中先把 `Content::Folder` 换成 `Content::Message(String::new())` 并清空网格状态，否则新内容到来前会露出旧网格；
2. `folder_thumb_cache` 依赖 `begin()` 开头调用 `save_folder_thumbs()`，调整顺序时保留这个前提；
3. 鼠标侧键返回由窗口消息统一处理，不要只修标题栏或只修内容区；
4. Office 预览宿主在独立 STA 线程，修改右键菜单或内嵌图片提取后要实际验证 Excel 右键、复制与图片提取；
5. 插件 DLL 在进程存活期间无法真正卸载：设置页更新走 `.pending`、卸载走 `.remove`，都在下次启动替换或删除；手动覆盖仍需先退出 peekrs；
6. `try_text` 是最后兜底，新增格式的内置解析要放在它前面，避免二进制文件被当文本；
7. 字体插件依赖 `woff2-patched 0.4.0`（Cargo 中别名为 `woff2`），`woff2 0.3.0` 与当前依赖不兼容；
8. 公开仓库只使用账号名 `Jonah-77` 与 GitHub noreply 邮箱；提交前检查所有改动文件，不要带入本机绝对路径、个人姓名、公司或客户名称、token 等敏感内容；
9. 脚本和文档也要检查语气与排版，保持维护者笔记的口吻，不要出现模板化的空洞总结、无意义的对称排比或机器生成声明；
10. 改动完成后按“fmt → clippy → test → release build → 便携版实际启动并查看日志”的顺序自检。

## 8. 接手检查清单

1. 打开仓库，查看 `git log --oneline -10` 和 `README.md`；
2. 读本文件、`docs/plugin-development.md`，需要改 ABI 时再读 `docs/plugin-abi.md` 与 `crates/peekrs-abi/src/lib.rs`；
3. 运行 fmt、clippy、test 确认基线通过；查看 GitHub Actions 最近一次运行是否成功；
4. 需要新增格式时，按“零成本进内置 / 低成本并入已有插件 / 重依赖做独立插件”判断；
5. 需要新增插件时，复制 `templates/plugin-template`，修改包名、入口 DLL、清单，打包后安装并实际预览验证；
6. 主程序发布前确认版本号、`docs/release-notes/vX.Y.Z.md` 与标签 `vX.Y.Z` 一致；插件发布前确认各插件 manifest 版本、包文件名与 README 下载链接一致，标签 `plugins-vX.Y.Z` 只是发布批次号，不要求等于每个插件版本；
7. 提交前检查是否有不该公开的路径、姓名、内部称呼或临时文件。