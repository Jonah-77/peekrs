//! The preview window.
//!
//! One borderless window is created at startup and reused for every preview: it
//! is shown, resized and repainted in place, and hidden (never destroyed) when
//! the preview closes. Keeping the HWND alive is the whole point - the crash
//! that motivated this rewrite was a viewer trying to show a window that had
//! already been destroyed.
//!
//! Rendering never happens on this thread. `show_path` puts "正在生成" in the
//! window immediately and hands the file to a worker; when the worker posts
//! `MSG_RENDERED`, the window swaps in the real content. That keeps the space
//! bar responsive when a plugin has to start Word, and it means a plugin that
//! panics costs one preview instead of the whole process.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{
    GlobalFree, COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    AlphaBlend, BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, FillRect, GetDC, GetDIBits, GetMonitorInfoW, GetObjectW, GetStockObject,
    GetTextExtentExPointW, GetTextExtentPoint32W, GetTextMetricsW, IntersectClipRect,
    InvalidateRect, MonitorFromPoint, RedrawWindow, ReleaseDC, RestoreDC, SaveDC, ScreenToClient,
    SelectClipRgn, SelectObject, SetBkColor, SetBkMode, SetStretchBltMode, SetTextColor,
    SetWindowRgn, StretchDIBits, AC_SRC_ALPHA, AC_SRC_OVER, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BLENDFUNCTION, COLORONCOLOR, DEFAULT_GUI_FONT, DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CALCRECT,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, HALFTONE,
    HBITMAP, HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, RDW_ERASE,
    RDW_INVALIDATE, RDW_UPDATENOW, SRCCOPY, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, GetDoubleClickTime, GetFocus, GetKeyState, ReleaseCapture,
    SendInput, SetCapture, SetFocus, TrackMouseEvent, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEINPUT, MOUSE_EVENT_FLAGS, TME_LEAVE, TRACKMOUSEEVENT, VIRTUAL_KEY, VK_A, VK_BACK, VK_C,
    VK_CONTROL, VK_DOWN, VK_E, VK_END, VK_ESCAPE, VK_F, VK_HOME, VK_LBUTTON, VK_LEFT, VK_NEXT,
    VK_P, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, ShellExecuteW, SIIGBF_BIGGERSIZEOK,
    SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT, SIIGBF_SCALEUP, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CallWindowProcW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, EnumChildWindows, GetClassNameW, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetWindow, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsChild, IsWindow, IsWindowVisible, KillTimer, LoadCursorW,
    LoadIconW, MessageBoxW, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, SetWindowsHookExW, ShowWindow, TrackPopupMenu,
    UnhookWindowsHookEx, WindowFromPoint, CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL,
    GWLP_WNDPROC, GW_CHILD, GW_HWNDNEXT, GW_OWNER, HHOOK, HMENU, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, MB_ICONINFORMATION, MB_OK,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, MINMAXINFO, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_MINIMIZE,
    SW_SHOW, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TPM_TOPALIGN, WH_MOUSE_LL, WINDOW_EX_STYLE, WM_ACTIVATE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCLBUTTONDOWN,
    WM_NCPAINT, WM_NULL, WM_PAINT, WM_PRINTCLIENT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETFONT,
    WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_THICKFRAME, XBUTTON1, XBUTTON2,
};

use crate::highlight::{self, Language, TokenKind};
use crate::host::Host;
use crate::markdown;
use crate::render::{FolderEntry, HostTarget, Rendered};
use crate::theme::{self, Theme};

mod clipboard;
mod content_paint;
mod lifecycle;
mod office_shield;
mod paint;
mod paint_media;
mod render;
mod state_actions;
mod state_core;
mod state_find;
mod state_hit;
mod state_view;
#[cfg(test)]
mod tests;
mod text_paint;
mod types;
mod wndproc;

pub(crate) use clipboard::*;
pub(crate) use content_paint::*;
pub(crate) use lifecycle::*;
pub(crate) use office_shield::*;
pub(crate) use paint::*;
pub(crate) use paint_media::*;
pub(crate) use render::*;
pub(crate) use text_paint::*;
pub(crate) use types::*;
pub(crate) use wndproc::*;
