# peekrs

在资源管理器里选中文件，按空格看一眼，再按空格关掉。

Windows 上的空格预览有很多实现，但主流那个是 .NET + WPF 的：插件生态很丰富，代价是进程一崩整套预览就没了，Office 文件还要等 Word/WPS 现场转换几十秒。peekrs 换个思路——核心用 Rust 直接操作 HWND，插件用一套带版本号的 C ABI，慢的活交给插件自己去后台做，核心永远不阻塞。

> 状态：0.1.0，能用但很薄。图片和纯文本内置，Office/PDF/视频还没做。

## 现在能做什么

- **空格预览**：在资源管理器窗口（含桌面）按空格打开，空格或 Esc 关闭，Ctrl/Alt/Shift 组合键不拦截。
- **图片**：PNG / JPEG / GIF / BMP / WebP / TIFF / ICO，等比缩放到窗口内，用 `HALFTONE` 拉伸。
- **文本**：UTF-8（含 BOM）与 UTF-16 LE/BE，超过 2 MB 截断并提示，二进制文件直接拒绝。
- **插件**：从 `plugins\*.dll` 与 `%LOCALAPPDATA%\peekrs\plugins\*.dll` 加载，按扩展名分发；示例插件 `peekrs-plugin-torrent` 会把种子文件渲染成一张摘要卡。
- **单实例**：命名互斥体，第二份进程直接退出，不会抢空格键。
- **崩溃不扩散**：窗口只创建一次，预览之间只做显示/隐藏；关闭预览不会结束进程。

## 结构

```
crates/peekrs-abi     插件 ABI：PreviewRequest / PreviewResult / PluginVTable
crates/peekrs         主程序：热键、单实例、预览窗、内置渲染、插件加载
plugins/peekrs-plugin-torrent   示例插件（bencode 解析 + 摘要卡）
docs/plugin-abi.md     ABI 规范：字段、所有权、版本演进
```

主程序模块划分：`app`（COM/互斥体/消息循环）、`hook`（低级键盘钩子与过滤）、`selection`（从 shell 取选中项）、`host`（插件加载与分发）、`render`（内置图片/文本）、`window`（唯一那个窗口）。

## 构建与运行

```powershell
cargo build --release
cargo test --workspace
```

产物在 `target\release\peekrs.exe`（如果设了 `CARGO_TARGET_DIR`，去那里找）。

- `peekrs.exe` 直接跑：常驻，等空格。
- `peekrs.exe <文件>`：启动并立即预览该文件，用来手工验证窗口，不必打开资源管理器。
- 插件放 `peekrs.exe` 同级 `plugins\` 目录，或 `%LOCALAPPDATA%\peekrs\plugins\`。
- 日志在 `%TEMP%\peekrs.log`，启动失败、插件被跳过、取不到选中项都会写进去。

开机自启暂时靠快捷方式放 `shell:startup`，程序本身还没做这个开关。

## 插件

最小插件是一个 `cdylib`，导出唯一符号：

```rust
#[no_mangle]
pub extern "C" fn peekrs_plugin_entry_v1() -> *const PluginVTable
```

`PluginVTable` 里声明名字、版本、认领的扩展名，以及 `create` / `can_handle` / `render` / `free_result` / `destroy` 五个回调。返回结果有两种：BGRA 像素，或一段文本（核心负责字体和滚动）。完整字段、所有权规则和版本演进见 [docs/plugin-abi.md](docs/plugin-abi.md)，可直接照抄 `plugins/peekrs-plugin-torrent`。

两条硬约定：

1. **谁分配谁释放。** 结果里的缓冲区由插件分配，也由插件导出的 `free_result`（内部调用 `peekrs_abi::free_owned`）释放，这样跨 DLL 也不会用错分配器。
2. **`render` 不许长时间阻塞。** 它跑在 UI 线程；要等 Word 导出 PDF 这种活，插件应该先返回一张“正在生成”的文本或位图，再自己想办法刷新。

## 已知限制

- 只在资源管理器前台时响应空格；其他文件管理器（Total Commander、Files）还没接。
- 没有托盘图标、没有设置界面、没有开机自启开关、没有深浅色跟随。
- 一次只看一个文件，左右键在同目录切换还没做。
- Office / PDF / 视频 / 压缩包 / 电子书都还没有内置渲染器。

## 路线图

1. **0.2**：PDF（pdfium）+ 左右键在同目录翻页 + 记忆窗口尺寸。
2. **0.3**：Office 走“导出 PDF 再渲染”的管线（外部转换器，可缓存），这条同时解决“慢”和“卡死”。
3. **0.4**：插件 ABI 增加 `HWND` 结果类型，把视频（libmpv）和网页（WebView2）交给插件，核心继续只做窗口。
4. 之后：托盘、设置页、多显示器与 DPI 细节、随系统主题切换。

## 与 QuickLook 的关系

peekrs 是独立实现：没有复制、翻译或链接 QuickLook（GPL-3.0）的任何代码，只参照了"选中文件按空格预览"这个公开行为。名称、图标、界面均不沿用，也不声称兼容或替代它。

这条边界值得写下来，因为它很容易被无意越过：把 GPL 代码逐行翻译成另一种语言，在法律上仍然是衍生作品，翻译不会洗掉许可义务。要参考的应该是公开的行为和 Windows API 文档，而不是别人的实现。

**插件许可政策**：核心与本仓库内的官方插件是 MIT。第三方插件可以自选许可，但 GPL 系插件请走进程外方式接入——GPLv3 把动态加载视为组合作品，混在同一个进程里分发会把许可义务带进整个组合。

## 许可

MIT，见 [LICENSE](LICENSE)。ABI 有意保持稳定：v1 的插件应当能被后续版本的宿主加载。

## 贡献

欢迎 issue 和 PR。改 ABI 请先开 issue 讨论，因为那是唯一会让所有插件同时失效的地方。