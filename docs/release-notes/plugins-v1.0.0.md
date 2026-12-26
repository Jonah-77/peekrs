# peekrs 插件包 1.0.0

peekrs 官方插件包的单独发布版本。主程序请到 `v1.0.0` Release 下载便携版或安装包。

## 默认内置插件

以下插件随主程序安装包和便携版一起提供，安装主程序后即可使用，不需要单独安装。这里的同名包用于离线重装或手动更新。

- `torrent` 1.0.0：`.torrent` 种子摘要；
- `web` 1.0.0：`.html / .htm / .svg / .mhtml / 音频 / 视频 / CSV / TSV / PSV`，使用系统 WebView2 渲染与播放。

## 可自选插件

以下插件不随主程序附带，按需下载后使用：

- `fonts` 1.0.0：`.ttf / .otf / .ttc / .otc / .woff / .woff2` 字体样张；
- `ebook` 1.0.0：`.epub / .mobi / .azw3 / .fb2 / .cbz / .cbr` 电子书正文与漫画缩略图总览；
- `dxf` 1.0.0：`.dxf` 二维 CAD 图纸预览，支持线、多段线、圆、弧、椭圆、样条、文字、块引用、填充与标注，滚轮缩放、拖动平移、双击适应窗口。

## 插件目录

本 Release 附带 `plugins.json`，由 `plugins/*/package/manifest.txt` 自动生成；主程序设置页据此动态显示插件列表、内置 / 按需分类与数量，插件较多时列表区域支持滚轮、键盘与拖动滚动条。手动核对插件包可使用 `SHA256SUMS.txt`。

## 安装

在资源管理器选中 `.peekrs` 文件按空格，确认信息后按 Enter 或点击「安装插件」。安装成功会弹出提示并立即生效，更新插件前请先退出 peekrs。

后续插件更新时会使用新的 `plugins-v*` 标签发布，并同步更新 README 和 `plugins/README.md` 中的下载链接。