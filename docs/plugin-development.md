# peekrs 插件开发指南

这份文档写给想给 peekrs 增加一种（或几种）文件格式预览的人。读完你应该能：

1. 判断一个格式应该做进主程序、并入现有插件，还是做成独立插件；
2. 用 `templates/plugin-template` 写出一个能跑的插件；
3. 把它打成 `.peekrs` 安装包；
4. 在 peekrs 里按空格预览插件包，确认后安装并立即看到效果。

> 只想看底层 ABI 每个字段的逐字节说明，可以再读 [plugin-abi.md](plugin-abi.md)。日常开发看这一份就够了。

---

## 1. 先决定：做进哪里？

不要为每个扩展名都单独建插件。按成本从低到高判断：

| 情况 | 建议 | 例子 |
| --- | --- | --- |
| 主程序已有同引擎/同解码器，只差一个扩展名或几行转换代码 | **内置**（零新增依赖） | RTF 并入文本/文档；EMF/WMF 并入图片 |
| 一个插件已经有重依赖（如 WebView2、PDF 引擎、压缩包解码器），多支持几种格式几乎不增加体积和内存 | **并入已有插件**，顺手支持 | 字体插件里 TTF/OTF/TTC/OTC 外再支持 WOFF/WOFF2；电子书插件里 EPUB 外再支持 FB2/CBZ/CBR |
| 依赖较重、格式不常用，或者只有一部分用户需要 | **独立插件**，用户按需安装 | 字体样张、CAD、PostScript、电子书 |

再额外看三点：

- **常用性**：资源管理器里天天见的（图片、PDF、Office、文本、压缩包）留在主程序；
- **常驻开销**：加载后即使不预览也占内存/启动时间的东西（WebView2、外部引擎）尽量放插件，并优先按需加载；
- **顺手成本**：如果为了支持 B 格式而新增的依赖已经因为 A 格式装上了，且代码只是多几行，就不要拆第二个插件——用户装一次就能多认一种格式，体验更好。

---

## 2. 插件包 `.peekrs` 长什么样

`.peekrs` 是一个普通 ZIP 文件，只是扩展名不同。里面**必须平铺**，不能有子文件夹：

```text
example-0.1.0.peekrs
├── manifest.txt              ← 必须，UTF-8 文本
└── peekrs_plugin_example.dll ← 清单里 entry 指定的入口 DLL
```

`manifest.txt` 每行 `key=value`，# 开头是注释：

```ini
id=example
name=示例插件
version=0.1.0
author=你的名字
license=MIT
entry=peekrs_plugin_example.dll
extensions=.example
description=一句话说明这个插件能预览什么。
```

| 键 | 必填 | 说明 |
| --- | --- | --- |
| `id` | 是 | 小写字母、数字、`-`、`_`，最长 40。决定安装目录 `%LOCALAPPDATA%\peekrs\plugins\<id>\`，也用来避免重复安装 |
| `name` | 否 | 安装卡片上的显示名，缺省用 `id` |
| `version` | 否 | 显示用，缺省 `0.0.0` |
| `entry` | 是 | DLL 文件名，不能带路径，扩展名必须是 `.dll` |
| `extensions` | 是 | 负责的扩展名，逗号、分号或空格分隔；不区分大小写，写不写点号都可以，宿主会统一成小写带点形式 |
| `author` / `license` / `description` | 否 | 显示在安装确认卡片里 |

限制与安全规则：

- 整个包最多 24 个文件，单个文件解压后不超过 128 MB，合计不超过 192 MB；
- 文件名不能含 `/`、`\`、`:`、控制字符，不能以 `.` 开头；
- 安装前只读取 `manifest.txt` 和目录做检查，**不会执行 DLL**；
- 用户在资源管理器选中 `.peekrs` 按空格，看到插件信息和「安装插件」按钮，按 Enter 或点击按钮才会解压安装到 `%LOCALAPPDATA%\peekrs\plugins\<id>\`；
- 官方插件还可以在 peekrs「设置 → 插件」页直接安装、更新或卸载，下载只接受官方 `plugins-v*` Release，并额外校验 SHA-256 与 ABI。

### 安装、覆盖与生效

- 首次安装：解压完成后立刻加载新 DLL 并追加到正在运行的宿主，无需重启；随后按空格预览对应文件即可。
- 已经安装过的同一个 `id`：卡片显示「已安装」。
- 在设置 →「插件」页更新或重新安装已安装插件时，新包会先放进 `%LOCALAPPDATA%\peekrs\plugins\.pending\`；确认结果提示后程序会自动重启，并在加载插件前完成替换，完成后直接停在插件页，不需要手动覆盖。
- 在设置 →「插件」页卸载已安装的可选插件时，程序会先确认；没有加载的插件目录立即删除，已经加载的 DLL 会在 `%LOCALAPPDATA%\peekrs\plugins\.remove\` 留下待移除标记，确认结果提示后程序自动重启，并在启动时删除整个插件目录。内置插件随主程序提供，不能单独卸载。
- 手动在资源管理器按空格安装新版覆盖：Windows 会锁住已加载的 DLL，所以先退出 peekrs 再覆盖；卸载第三方插件也可以退出 peekrs 后直接删除 `%LOCALAPPDATA%\peekrs\plugins\<id>\`。
- 便携版主程序旁边的 `plugins\*.dll` 仍然会被加载，和用户安装的 `.peekrs` 插件按「程序目录优先，然后用户目录」的顺序尝试。扩展名冲突时，先声明并返回成功的插件生效。

---

## 3. 五分钟写出第一个插件

### 3.1 复制模板

在仓库里复制 `templates/plugin-template`，例如复制到 `plugins/peekrs-plugin-example`（也可以放在仓库外的任意目录）。

模板文件：

```text
Cargo.toml                     # cdylib 配置 + peekrs-abi 依赖
package/manifest.txt           # 插件包清单
src/lib.rs                     # render / free_result / 入口表
```

把 `Cargo.toml` 的 `name`、`[lib] name` 改成自己的，例如：

```toml
[package]
name = "peekrs-plugin-example"
version = "0.1.0"
edition = "2021"

[lib]
name = "peekrs_plugin_example"
crate-type = ["cdylib"]

[dependencies]
peekrs-abi = { path = "../../crates/peekrs-abi" }
```

`[lib] name` 生成的 `peekrs_plugin_example.dll` 要和 `manifest.txt` 的 `entry`、以及 `src/lib.rs` 里的 `EXTENSIONS` 对应好。

### 3.2 最小可运行代码

核心只有三件事：

```rust
use std::ffi::c_void;
use std::path::PathBuf;
use peekrs_abi::{rc, PluginVTable, PreviewRequest, PreviewResult};

unsafe extern "C" fn render(
    _instance: *mut c_void,
    request: *const PreviewRequest,
    result: *mut PreviewResult,
) -> i32 {
    let request = unsafe { &*request };
    let Some(path) = request.path_string().map(PathBuf::from) else {
        return rc::DECLINED;
    };
    if !path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("example")) {
        return rc::DECLINED;
    }
    let text = format!("文件：{}\n大小：{} 字节", path.display(), std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0));
    unsafe { *result = PreviewResult::text(&text) };
    rc::OK
}

unsafe extern "C" fn free_result(_instance: *mut c_void, result: *mut PreviewResult) {
    unsafe { peekrs_abi::free_owned(&mut *result) };
}
```

再加上一个常量表，导出固定名字的入口函数：

```rust
struct Table(PluginVTable);
unsafe impl Sync for Table {}
unsafe impl Send for Table {}

static NAME: &[u8] = b"example\0";
static VERSION: &[u8] = b"0.1.0\0";
static EXTENSIONS: &[u8] = b";.example\0";
static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();

#[no_mangle]
pub extern "C" fn peekrs_plugin_entry_v1() -> *const PluginVTable {
    &TABLE.get_or_init(|| Table(PluginVTable {
        name: NAME.as_ptr(),
        version: VERSION.as_ptr(),
        extensions: EXTENSIONS.as_ptr(),
        render: Some(render),
        free_result: Some(free_result),
        ..PluginVTable::default()
    })).0
}
```

`PluginVTable::default()` 会自动填好 `struct_size` 和 `abi_version`，其他用不到的回调保持 `None` 即可。

### 3.3 构建并打包

在仓库根目录运行：

```powershell
pwsh .\scripts\pack-plugin.ps1 -Path .\plugins\peekrs-plugin-example
```

或按包名（位于 `plugins/` 下）：

```powershell
pwsh .\scripts\pack-plugin.ps1 -Name peekrs-plugin-example
```

脚本会 `cargo build --release`，把 `package\manifest.txt` 和生成的 DLL 压成 `dist\plugins\example-0.1.0.peekrs`。也可以自己手动建一个 ZIP，改名成 `.peekrs`，保证根目录只有 `manifest.txt` 和 DLL。

### 3.4 安装看效果

1. 打开资源管理器，选中 `.peekrs` 文件按空格；
2. peekrs 打开插件包卡片，列出名称、版本、作者、说明、支持的扩展名和安装位置；
3. 按 Enter 或点击「安装插件」；
4. 卡片提示「已安装并立即生效」后，按空格关闭预览，再去选中一个 `.example` 文件按空格。

---

## 4. 三种返回结果

`render` 把结果写进 `*result` 并返回 `rc::OK`；不认识这个格式就返回 `rc::DECLINED`，宿主会继续问下一个插件或内置渲染器。要显示一句错误，返回 `rc::OK` 且写 `PreviewResult::message("原因")`。

### 4.1 位图：`PreviewResult::image(width, height, &bgra)`

- 像素格式：**BGRA8，自上而下，紧密排列**，`stride = width * 4`；
- 透明通道按普通 alpha 处理，主程序会自己预乘；不透明图片把 alpha 填 `255`；
- 上限：单张图最多 4000 万像素且不超过 256 MB；超过会显示错误提示；
- 最好按 `request.width` / `request.height` 缩放后再返回，不要把几千万像素的原图直接丢回来；
- 调用 `PreviewResult::image` 会复制一份像素进插件自己的分配器，之后 `free_owned` 会正确释放。

### 4.2 文字：`PreviewResult::text(&text)`

适合摘要卡片、纯文本阅读、Markdown 式内容。宿主用等宽字体原样显示，不自动重排空格，所以列对齐的卡片可以直接用空格排版。

- 尽量控制在几百 KB 内；大段二进制内容先截断或只展示摘要；
- 支持中文，`\n` 换行；
- 可以用 `.with_title("……")` 给结果加标题（可选）。

### 4.3 自建子窗口：`PreviewResult::window(hwnd)`

如果你需要真实的浏览器、视频播放器、分页阅读器，或者复用系统控件，就在 `request.parent_hwnd` 上创建一个 `WS_CHILD` 子窗口，把它的 `HWND` 返回：

```rust
unsafe { *result = PreviewResult::window(child_hwnd) };
```

宿主规则：

- 子窗口必须把 `request.parent_hwnd` 当父窗口，位置从 `(0, 0)` 开始，大小用 `request.content_width` / `request.content_height`；
- 主程序会在内容区盖住整个子窗口，不要自己创建顶层窗口或抢焦点；
- 预览被替换或关闭时，宿主在 UI 线程调用 `PluginVTable::release_window(instance, hwnd)`。这里只做标脏或 `PostMessage` 通知自己的线程销毁窗口，**不要在这里等待长任务或直接做重活**；
- 如果插件自己维护了页面/章节历史，可以实现 `navigate(instance, hwnd, direction)`：`-1` 返回、`+1` 前进；处理了返回 `1`，退到头了返回 `0`，主程序会接着按文件历史往回走；
- 同一时刻一个插件最多只有一个窗口在屏幕上；
- 子窗口通常应在自己拥有消息循环的线程上创建，COM/WebView2 这类对象要用 STA 线程；插件库会一直映射到进程结束，所以静态状态和回调指针在进程内长期有效。

---

## 5. `PreviewRequest` 里有什么

| 字段 | 含义 |
| --- | --- |
| `path` / `path_len` | 待预览文件的绝对路径，UTF-16（没有结尾 0），用 `request.path_string()` 直接取 `String` |
| `width` / `height` | 建议的预览内容尺寸（像素） |
| `dpi_scale` | 系统 DPI 缩放，1.0 为 100% |
| `dark` | 非 0 表示当前是深色主题，自绘子窗口应跟随 |
| `parent_hwnd` | 返回 `kind::HWND` 时用作父窗口的容器句柄 |
| `content_width` / `content_height` | 容器内容区的实际像素宽高 |

完整布局见 `crates/peekrs-abi/src/lib.rs`。

---

## 6. 内存、线程与崩溃边界

- **谁分配谁释放**：`PreviewResult` 里的 `pixels`、`text`、`title`、`error` 都必须由插件自己的分配器分配；宿主调用你的 `free_result`，你在里面调用 `peekrs_abi::free_owned(&mut *result)` 即可；
- **返回后不要再碰缓冲区**：宿主在 `free_result` 前会复制像素/字符串；不要返回指向栈或临时 `Vec` 的指针；
- **panic 隔离**：宿主用 `catch_unwind` 包住插件调用，插件 panic 只会让当前预览失败，不会带崩主程序；但仍建议在 `render` 里自己 `catch_unwind` 并返回友好错误，同时不要跨 FFI 边界展开 panic；
- **耗时操作**：`render` 在后台渲染线程调用，可以阻塞；不要占用 UI 线程（`release_window` 是 UI 线程）。如果返回 `HWND`，重活在子窗口自己的线程里做；
- **缓存**：插件 DLL 在进程内常驻，可以用 `OnceLock` 或静态缓存来共享昂贵资源；但请设上限，并在不使用时释放大块内存；
- **可选启动预热**：导出 `peekrs_plugin_prewarm_v1`（无参数、无返回）会在加载后调用一次，适合提前初始化重型运行时。

---

## 7. 质量与资源占用清单

提交插件前按这几条过一遍：

- [ ] **限制输入**：读文件前看大小，例如字体 64 MB、文档 256 MB；超出直接返回清晰提示；
- [ ] **限制输出**：位图不超过 4000 万像素/256 MB，文本不把整个大文件拼成字符串；
- [ ] **延迟加载**：外部 DLL/运行时在真正预览时才初始化，不要启动即常驻；
- [ ] **只声明真正支持的扩展名**：别为了抢文件去声明一堆解析不了的格式；
- [ ] **不认识的扩展名/损坏文件**：分别返回 `rc::DECLINED` 和 `PreviewResult::message(...)`；
- [ ] **中文字体**：自绘位图注意在中文系统上使用支持 CJK 的字体；
- [ ] **打包检查**：`.peekrs` 是平铺 ZIP，根目录有 `manifest.txt`，`entry` 和 DLL 文件名一致；
- [ ] **实测**：先在资源管理器按空格安装，再分别预览正常、损坏、超大三种文件。

需要第三方依赖时，优先选纯 Rust、按需初始化、体积小的 crate；GPL 系依赖请放到独立进程里调用，避免动态加载带来的许可扩散。

---

## 8. 常见问题

**问：按空格打开 `.peekrs` 只看到「插件包无法安装：……」？**
答：按提示检查 `manifest.txt` 是否在 ZIP 根目录、是否有文件夹层级、`id` 格式、`entry` 是否存在。最常见的是用资源管理器「发送到压缩文件夹」时多包了一层目录。

**问：安装成功但预览还是旧行为？**
答：安装成功后程序会弹出提示框，确认提示的是“已立即加载生效”；如果提示需要重启，点「确定」后 peekrs 会自动重启并完成加载。在设置 →「插件」页更新、重新安装或卸载会在结果提示确认后自动重启处理，也可以手动退出 peekrs 后再按空格覆盖安装。

**问：我的插件和另一个插件声明了同一个扩展名？**
答：按加载顺序尝试，先返回 `rc::OK` 的生效；都返回 `rc::DECLINED` 时回落到内置渲染。

**问：插件能调用主程序内部的模块吗？**
答：不能，也不建议。插件只通过 `peekrs-abi` 的 C ABI 与主程序通信，自己带需要的依赖。

**问：插件包后缀为什么是 `.peekrs`？**
答：这是 peekrs 自己的插件包格式，和 QuickLook 的 `.qlplugin` 不通用，安装位置和确认流程也由 peekrs 自己管理。

---

## 9. 仓库里可参考的插件

| 目录 | 负责格式 | 说明了什么 |
| --- | --- | --- |
| `plugins/peekrs-plugin-fonts` | `.ttf .otf .ttc .otc .woff .woff2` | 位图输出；网页字体内存解码后写临时文件交给 GDI |
| `plugins/peekrs-plugin-ebook` | `.epub .mobi .azw3 .fb2 .cbz .cbr` | 文本输出与拼图位图；ZIP / RAR 读取、MOBI 记录解析 |
| `plugins/peekrs-plugin-torrent` | `.torrent` | 纯文本摘要卡片 |
| `plugins/peekrs-plugin-dxf` | `.dxf .plt` | 自建 Win32/GDI 子窗口、双缓冲绘制、缩放 / 平移 / 旋转 / 滚动条与 `release_window` 线程退出 |
| `plugins/peekrs-plugin-web` | 网页、SVG、CSV/TSV/PSV、音频、视频 | `HWND` 子窗口、WebView2 线程模型、`release_window`、`navigate`、预热 |

更底层的 C ABI 布局、版本约定与每个回调的精确签名见 [plugin-abi.md](plugin-abi.md)。