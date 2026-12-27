# peekrs 插件 ABI v1

插件是一个 `cdylib`（Windows 上就是 `.dll`），导出唯一符号；宿主加载后读一张函数表，之后所有调用都通过这张表完成。整套约定定义在 `crates/peekrs-abi` 里，插件只依赖这个 crate。

## 入口

```rust
use peekrs_abi::{rc, PluginVTable, PreviewRequest, PreviewResult};

static NAME: &[u8] = b"torrent\0";
static VERSION: &[u8] = b"0.1.0\0";
static EXTENSIONS: &[u8] = b";.torrent;.magnet\0";

#[no_mangle]
pub extern "C" fn peekrs_plugin_entry_v1() -> *const PluginVTable {
    // 通常用 OnceLock<Table> 存一张静态表，Table 内部 unsafe impl Send + Sync
    &TABLE.get_or_init(build_table).0
}
```

宿主只查找 `peekrs_plugin_entry_v1` 这一个符号（`peekrs_abi::ENTRY_SYMBOL`）。

## 函数表

| 字段 | 说明 |
| --- | --- |
| `struct_size` | 插件侧 `size_of::<PluginVTable>()`，宿主据此判断能读到哪些字段 |
| `abi_version` | 编译时的 `ABI_VERSION`，不等于宿主的就是不兼容，直接跳过 |
| `name` | UTF-8、NUL 结尾，用于日志 |
| `version` | UTF-8、NUL 结尾，用于日志 |
| `extensions` | 分号分隔、小写、带点，如 `";.torrent;.magnet"` |
| `create` | 实例化时调用一次，返回值会作为后续每个回调的第一个参数；可空 |
| `destroy` | 卸载前调用一次；可空 |
| `can_handle` | 便宜的过滤，返回 1 接受 / 0 拒绝；可空 |
| `render` | 真正干活；返回 `rc::OK` / `rc::DECLINED` / `rc::FAILED` |
| `free_result` | 释放 `render` 产出的内存；**必须**提供 |
| `release_window` | 当 `kind::HWND` 结果离开屏幕时调用；从不返回窗口的插件可以留空 |
| `navigate` | 可选的页内前进 / 后退：`direction` 为 -1 后退、+1 前进，返回 1 表示插件自己已跳转，0 表示交回宿主做文件历史导航；可空 |
| `reserved` | `[usize; 2]`，留给以后追加的函数指针 |

`is_compatible()` 会同时检查版本、`struct_size`、`name`、`extensions`、`render`、`free_result`。

## 请求

```rust
#[repr(C)]
pub struct PreviewRequest {
    pub struct_size: u32,
    pub abi_version: u32,
    pub path: *const u16,   // UTF-16，不保证 NUL 结尾
    pub path_len: u32,      // 码元数
    pub width: i32,         // 宿主能给的逻辑宽度
    pub height: i32,
    pub dpi_scale: f32,     // 1.0 = 96 dpi
    pub dark: u32,          // 1 = 宿主当前是深色
    pub parent_hwnd: isize, // 宿主内容容器 HWND；0 表示这次不能承载子窗口
    pub content_width: i32, // 容器客户区宽（物理像素）
    pub content_height: i32,// 容器客户区高（物理像素）
}
```

`path` 只在 `render` 调用期间有效，插件不能把它存下来。用 `request.path_string()` 拿 `String`。

`width` / `height` 是宿主给出的**可用上限**（光标所在显示器的逻辑工作区）。插件按需返回像素尺寸，窗口大小、居中和标题栏都由宿主统一决定：预览窗口固定在屏幕正中，内建预览和插件预览一视同仁。

文本结果用等宽字体绘制，不自动换行；行内写 `\t` 时宿主把它当列分隔符，第二列按所有行里最宽的标签统一对齐——中英混排的标签靠空格是排不齐的。

窗口高度也会跟着文本行数收紧，所以只返回真正需要的行就好，不必自己补空行撑高窗口；纯文本 / 图片结果不参与鼠标交互（点击、悬停都由宿主处理）。

## 结果

```rust
#[repr(C)]
pub struct PreviewResult {
    pub struct_size: u32,
    pub kind: u32,      // kind::NONE / IMAGE / TEXT / HWND
    pub width: i32,     // IMAGE：像素宽
    pub height: i32,
    pub stride: i32,    // IMAGE：一行字节数
    pub pixels: *mut u8,   // BGRA8，自上而下
    pub text: *mut u16,    // TEXT：NUL 结尾
    pub title: *mut u16,
    pub error: *mut u16,
    pub hwnd: isize,       // HWND：插件创建的子窗口
    pub reserved: [u32; 4],
}
```

四种可用形态：

- `PreviewResult::image(width, height, &bgra)` —— 自己画好的位图；
- `PreviewResult::text(body)` —— 纯文本，字体、换行、滚动由宿主负责，需要的话 `.with_title(...)`；
- `PreviewResult::window(hwnd)` —— 插件自己的子窗口（网页、视频这类需要真窗口的预览），见下节；
- `PreviewResult::message("为什么看不了")` —— 一行说明，宿主显示成紧凑窗口。

## 窗口结果（`kind::HWND`）

不想把画面拍成位图、希望滚动 / 播放 / 动画都是活的，就返回一个子窗口：

1. 宿主在预览窗里固定放着一个内容容器窗口（`request.parent_hwnd`），尺寸、位置、显示与隐藏都由宿主维护；不要自己去改它。
2. 插件在自己的线程上创建 `WS_CHILD` 窗口，父窗口设为 `request.parent_hwnd`，初始大小按 `content_width` / `content_height` 来。收到 `WM_SIZE` 时同步自己的内容（WebView2 的 `SetBounds`、视频画面尺寸等）。
3. `render` 返回 `PreviewResult::window(hwnd)`。宿主把容器放到内容区并显示出来，子窗口随之可见。
4. 预览关闭、切到别的文件、被新一次渲染取代时，宿主在 **UI 线程** 调用 `release_window(instance, hwnd)`。这时子窗口还在屏幕上，插件要在自己的线程上销毁它（停掉渲染、关掉控制器、`DestroyWindow`）。所以 `release_window` 必须很快返回——通常是 `PostThreadMessage` 给自己的消息循环发一条退出消息，其余清理交给那个线程。
5. 同一时刻每个插件最多只有一个窗口活着；`request.parent_hwnd == 0` 时不要返回 `HWND`（例如可以退回 `message`）。

键盘钩子在宿主这边是全局的，所以子窗口获得焦点时空格 / Esc / ←→ 依然能关掉或翻页预览；滚轮、点击、文字选择这些交给子窗口自己处理。

## 所有权

**谁分配，谁释放。**

- `PreviewRequest::path` 归宿主，只在调用期间有效；
- `pixels` / `text` / `title` / `error` 归插件，宿主用完立刻调 `free_result`；
- `free_result` 里必须调用 `peekrs_abi::free_owned`，因为这个函数会被编译进**插件**的二进制，`dealloc` 走的才是插件自己的分配器。宿主如果自己 `Vec::from_raw_parts` 去释放，跨 CRT 就会炸。

`free_owned` 之后结构体被清零，重复调用是安全的。

## 版本演进

1. 只追加字段，占用 `reserved`；已有字段的名字和含义不改。
2. 双方都只读 `struct_size` 覆盖到的字段——这是新增字段不会打坏旧插件的唯一原因。
3. 破坏性改动（改字段类型、换语义）才提升 `ABI_VERSION` 主版本，届时入口符号变成 `peekrs_plugin_entry_v2`，两代可以共存。
4. 宿主的规则很简单：版本不等就跳过并在日志里写一行，不做兼容猜测。

## 线程与生命周期

- 库加载后整个进程生命周期都保持映射，插件可以放心持有静态状态。
- `render` 跑在宿主的工作线程上，不是 UI 线程：窗口会先显示“正在生成预览…”占位，你的结果回来后再替换。所以慢一点不会卡住按键，但等待时间用户是看得见的——该缓存就缓存。
- 同一时刻只有一个 `render` 会执行（宿主用锁串行化），插件不必为并发重入加锁；但不要假设它总在同一个线程上，线程局部的缓存不可靠。`HWND` 插件需要 STA（WebView2、COM）时，在 `render` 里另起一条带消息循环的线程，不要占用宿主的渲染线程。
- `release_window` 在宿主 UI 线程上同步调用，不能等自己的线程干完活再返回；并且只清理宿主传回来的那个窗口，不要波及其它状态。
- 宿主从两个目录加载，先 `exe\plugins\` 后 `%LOCALAPPDATA%\peekrs\plugins\`，同扩展名按加载顺序先到先得。

## 错误处理

| 返回 | 宿主行为 |
| --- | --- |
| `rc::OK` | 使用结果，不再问后面的插件 |
| `rc::DECLINED` | 当作没认领，继续问下一个，最后落到内置渲染器 |
| `rc::FAILED` | 记日志，同样继续往后问 |
| `kind::NONE` + `error` | 显示这条说明，不再往后问 |

插件内部 panic 会被宿主 `catch_unwind` 兜住，效果等同 `rc::DECLINED`：这一次预览降级到内置渲染器，进程继续活着。不过 panic 后的静态状态可能已经不一致，仍然请在自己这侧处理掉。