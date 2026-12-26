# peekrs 插件包 1.0.3

peekrs 官方插件包的更新版本。主程序请到 `v1.0.0` Release 下载便携版或安装包。

## 本次更新

- 新增可自选插件 `mesh3d` 1.0.0：预览 STL（ASCII / 二进制）、OBJ（多边形与负索引）与 3MF（对象、组件引用与 `build` 变换）；使用原生 Win32/GDI 子窗口和软件光栅器渲染，左键拖动旋转、滚轮缩放、双击或 `R` 键复位视图；超过 8 万三角面时抽样显示并在状态栏提示。
- `web` 1.0.1：新增 `.mht` 支持（与 `.mhtml` 一起处理）。插件把 MHTML 归档解包到本地插件数据目录，完整解码 base64 / quoted-printable / 8bit 内容，镜像 HTML、CSS、图片、脚本等资源目录并把绝对资源地址重写为本地文件链接，再交给 WebView2 显示；不会直接依赖 WebView2 对本地 `.mht` 的原生支持。
- 主程序同步新增零成本格式：Jupyter `.ipynb` 归入 JSON 语法高亮；Office 预览白名单加入 WPS 的 `.wps / .et / .dps`（需要本机已注册对应的 WPS 预览处理器）。

## 默认内置插件

- `torrent` 1.0.0：`.torrent` 种子摘要；
- `web` 1.0.1：`.html / .htm / .svg / .mhtml / .mht / 音频 / 视频 / CSV / TSV / PSV`，使用系统 WebView2 渲染与播放。

## 可自选插件

- `fonts` 1.0.0：`.ttf / .otf / .ttc / .otc / .woff / .woff2` 字体样张；
- `ebook` 1.0.0：`.epub / .mobi / .azw3 / .fb2 / .cbz / .cbr` 电子书正文与漫画缩略图总览；
- `dxf` 1.0.2：`.dxf .plt` 二维 CAD 图纸预览，支持滚轮缩放、拖动平移、双击适应窗口、滚动条与旋转 90°；
- `mesh3d` 1.0.0：`.stl .obj .3mf` 三维网格预览，支持拖动旋转、滚轮缩放与复位视图。

## 插件目录

本 Release 附带 `plugins.json` 与 `SHA256SUMS.txt`。设置 →「插件」页从 `plugins.json` 动态读取插件列表、内置 / 按需分类与总数，安装和更新时校验 SHA-256、清单、id、版本、ABI 与目录结构。

## 安装

在设置 →「插件」页检查更新并安装，或在资源管理器选中 `.peekrs` 文件按空格，确认信息后按 Enter 或点击「安装插件」。安装成功会弹出提示并立即加载生效，更新插件前请先退出 peekrs。

## 暂不纳入本版的格式

DWG 需要 ODA File Converter / LibreDWG 等外部依赖或独立解析器，STEP / NX 等参数化 CAD 需要 Open CASCADE 级别的重型内核，旧视频 AVI / FLV / WMV 不为少量文件引入 FFmpeg；评估结论记录在 `docs/project-handoff.md`，后续如做应各自成为独立可选插件或进程外转换方案。