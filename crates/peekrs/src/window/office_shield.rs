use super::*;

/// Toggle the preview between its pre-maximize rectangle and a borderless
/// cover of the current monitor's work area, driven by title-bar double-click.
///
/// `SetWindowPos` must run without holding a `State` borrow: Windows posts
/// `WM_SIZE` synchronously from inside it, and that handler needs `&mut State`
/// to resize hosted Office previews. Holding the borrow across the call made
/// the nested `with_state_mut` silently skip, leaving a larger window wrapped
/// around an unscaled Office preview.
pub(crate) fn toggle_maximize() {
    let Some((hwnd, saved)) = with_state(|state| (state.hwnd, state.maximized_rect)) else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    if let Some(saved) = saved {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                saved.left,
                saved.top,
                (saved.right - saved.left).max(1),
                (saved.bottom - saved.top).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        with_state_mut(|state| {
            state.maximized_rect = None;
            state.maximize_restored = true;
            state.maximized_by_setting = false;
        });
    } else {
        let mut current = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut current) }.is_err() {
            return;
        }
        let (x, y, width, height) = work_area();
        if unsafe {
            SetWindowPos(
                hwnd,
                None,
                x,
                y,
                width.max(1),
                height.max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .is_ok()
        {
            with_state_mut(|state| {
                state.maximized_rect = Some(current);
                state.maximize_restored = false;
                state.maximized_by_setting = false;
            });
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

pub(crate) fn reset_office_menu_state() {
    OFFICE_MENU_ACTIVE.store(false, Ordering::SeqCst);
    OFFICE_MENU_WAIT_RELEASE.store(false, Ordering::SeqCst);
    OFFICE_MENU_PENDING_UP.store(false, Ordering::SeqCst);
    OFFICE_MENU_TICKS.store(0, Ordering::SeqCst);
    OFFICE_MENU_IDLE_TICKS.store(0, Ordering::SeqCst);
}

pub(crate) fn send_office_mouse(flags: MOUSE_EVENT_FLAGS) -> bool {
    let inputs = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }];
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) == inputs.len() as u32 }
}

pub(crate) fn hide_office_shield() {
    // Keep the low-level mouse hook installed for the whole preview window
    // lifetime: it also catches the mouse side buttons over non-Office content.
    reset_office_menu_state();
    let shield = office_shield();
    if !shield.0.is_null() {
        unsafe {
            let _ = KillTimer(Some(shield), OFFICE_SHIELD_TIMER_ID);
            let _ = KillTimer(Some(shield), OFFICE_SHIELD_SCROLL_TIMER_ID);
            let _ = KillTimer(Some(shield), OFFICE_SHIELD_MENU_TIMER_ID);
            if GetCapture() == shield {
                let _ = ReleaseCapture();
            }
            let _ = ShowWindow(shield, SW_HIDE);
        }
    }
    OFFICE_SHIELD_DRAG.with(|cell| {
        cell.set(OfficeShieldDrag {
            active: false,
            dragging: false,
            start: (0, 0),
            last: (0, 0),
            accum_x: 0,
            accum_y: 0,
        });
    });
    OFFICE_SHIELD_LEFT.with(|cell| {
        cell.set(OfficeShieldLeft {
            active: false,
            dragging: false,
            start: (0, 0),
        });
    });
}

pub(crate) fn show_office_shield() {
    // Never bring the shield back on top of an open Office context menu.
    if OFFICE_MENU_ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    let container = container();
    if container.0.is_null() {
        return;
    }
    unsafe {
        if !IsWindowVisible(container).as_bool() {
            return;
        }
        let mut client = RECT::default();
        let _ = GetClientRect(container, &mut client);
        let width = client.right.max(0);
        let height = client.bottom.max(0);
        if width <= 0 || height <= 0 {
            return;
        }
        let mut shield = office_shield();
        if shield.0.is_null() {
            // Create hidden first so the layered alpha is in place before the
            // shield is ever painted, avoiding a one-frame solid flash.
            let created = CreateWindowExW(
                WS_EX_LAYERED,
                w!("STATIC"),
                w!(""),
                WS_CHILD,
                0,
                0,
                width,
                height,
                Some(container),
                None,
                None,
                None,
            );
            let Ok(created) = created else {
                crate::log::write(&format!("Office 输入保护层创建失败：{created:?}"));
                return;
            };
            shield = created;
            let _ = SetLayeredWindowAttributes(shield, COLORREF(0), 1, LWA_ALPHA);
            let _ = SetWindowLongPtrW(
                shield,
                GWLP_WNDPROC,
                office_shield_wndproc as *const () as usize as isize,
            );
            OFFICE_SHIELD.store(shield.0 as isize, Ordering::SeqCst);
        }
        // Always bring the shield to the top of the container's children:
        // the Office preview handler creates its own child window asynchronously.
        let _ = SetWindowPos(
            shield,
            Some(HWND_TOP),
            0,
            0,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    install_office_wheel_hook();
}

pub(crate) struct OfficeTargetSearch {
    pub(crate) point: POINT,
    pub(crate) best: HWND,
    pub(crate) best_area: i64,
    pub(crate) fallback: HWND,
    pub(crate) fallback_area: i64,
}

pub(crate) unsafe extern "system" fn office_target_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = &mut *(lparam.0 as *mut OfficeTargetSearch);
    let shield = office_shield();
    if hwnd == shield || !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return BOOL(1);
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return BOOL(1);
    }
    let area = i64::from(width) * i64::from(height);
    if area < search.fallback_area {
        search.fallback = hwnd;
        search.fallback_area = area;
    }
    if search.point.x >= rect.left
        && search.point.x < rect.right
        && search.point.y >= rect.top
        && search.point.y < rect.bottom
        && area <= search.best_area
    {
        search.best = hwnd;
        search.best_area = area;
    }
    BOOL(1)
}

pub(crate) fn is_workbook_path(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        matches!(
            extension.to_string_lossy().to_ascii_lowercase().as_str(),
            "xlsx" | "xlsm" | "xltx" | "xltm"
        )
    })
}

/// Deepest visible Office window under a screen point, ignoring our shield.
pub(crate) fn office_target_at(point: POINT) -> HWND {
    let container = container();
    if container.0.is_null() {
        return HWND::default();
    }
    let mut search = OfficeTargetSearch {
        point,
        best: HWND::default(),
        best_area: i64::MAX,
        fallback: HWND::default(),
        fallback_area: i64::MAX,
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(container),
            Some(office_target_proc),
            LPARAM(&mut search as *mut _ as isize),
        );
    }
    if !search.best.0.is_null() {
        search.best
    } else if !search.fallback.0.is_null() {
        search.fallback
    } else {
        container
    }
}

pub(crate) fn post_office_wheel(cursor: POINT, horizontal: bool, delta: i32) {
    if delta == 0 {
        return;
    }
    if scroll_excel_at(cursor, horizontal, delta) {
        return;
    }
    let target = office_target_at(cursor);
    if target.0.is_null() {
        return;
    }
    let mut wparam = ((delta as u32) & 0xFFFF) << 16;
    if horizontal {
        // Excel / Word treat Shift+wheel as horizontal scrolling.
        wparam |= 0x0004;
    }
    let lparam =
        LPARAM(((((cursor.y as u32) & 0xFFFF) << 16) | ((cursor.x as u32) & 0xFFFF)) as isize);
    unsafe {
        let _ = PostMessageW(Some(target), WM_MOUSEWHEEL, WPARAM(wparam as usize), lparam);
    }
}

/// Excel previews are COM/OLE child windows inside Excel itself. Excel refuses
/// WM_MOUSEWHEEL while its window is inactive, so hovering a normal preview
/// did nothing until the user clicked inside the sheet to activate Excel.
/// WM_VSCROLL/WM_HSCROLL with the sheet's own scrollbar handle scrolls the
/// inactive sheet directly, matching PDF/image wheel scrolling without
/// stealing keyboard focus from Explorer.
pub(crate) struct ExcelScrollTargets {
    pub(crate) sheet: HWND,
    pub(crate) vertical: HWND,
    pub(crate) horizontal: HWND,
}

pub(crate) unsafe extern "system" fn excel_scroll_target_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let targets = &mut *(lparam.0 as *mut ExcelScrollTargets);
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let class = window_class_name(hwnd).to_ascii_lowercase();
    if class == "excel7" {
        targets.sheet = hwnd;
    }
    if class.contains("scrollbar") {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            if width > 0 && height > 0 {
                if height > width && targets.vertical.0.is_null() {
                    targets.vertical = hwnd;
                } else if width > height && targets.horizontal.0.is_null() {
                    targets.horizontal = hwnd;
                }
            }
        }
    }
    BOOL(1)
}

pub(crate) fn excel_scroll_targets() -> Option<ExcelScrollTargets> {
    let container = container();
    if container.0.is_null() {
        return None;
    }
    let mut targets = ExcelScrollTargets {
        sheet: HWND::default(),
        vertical: HWND::default(),
        horizontal: HWND::default(),
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(container),
            Some(excel_scroll_target_proc),
            LPARAM(&mut targets as *mut _ as isize),
        );
    }
    if targets.sheet.0.is_null() {
        return None;
    }
    Some(targets)
}

/// Returns true when the wheel was handled through Excel's native scroll
/// messages. `delta` uses wheel sign (positive = up/left, negative =
/// down/right), matching `WM_MOUSEWHEEL` semantics.
pub(crate) fn scroll_excel_at(_cursor: POINT, horizontal: bool, delta: i32) -> bool {
    if delta == 0 {
        return false;
    }
    let Some(targets) = excel_scroll_targets() else {
        return false;
    };
    let bar = if horizontal {
        targets.horizontal
    } else {
        targets.vertical
    };
    if bar.0.is_null() {
        return false;
    }
    let notches = ((delta.abs() + 60) / 120).max(1);
    // Excel's own wheel scroll jumps three rows per notch, which is unusable
    // for sheets with tall rows (e.g. a photo product table where one row is
    // taller than the preview). Scroll one row/column per notch instead, so
    // one notch advances exactly one line/item regardless of row height.
    let steps = notches;
    let backward = delta < 0;
    let (message, code) = if horizontal {
        if backward {
            (WM_HSCROLL, SB_LINERIGHT)
        } else {
            (WM_HSCROLL, SB_LINELEFT)
        }
    } else if backward {
        (WM_VSCROLL, SB_LINEDOWN)
    } else {
        (WM_VSCROLL, SB_LINEUP)
    };
    for _ in 0..steps {
        unsafe {
            let _ = PostMessageW(
                Some(targets.sheet),
                message,
                WPARAM(code),
                LPARAM(bar.0 as isize),
            );
        }
    }
    true
}

pub(crate) fn forward_office_wheel(message: u32, wparam: WPARAM, lparam: LPARAM) {
    let point = POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    forward_office_wheel_at(point, message, ((wparam.0 >> 16) as u16 as i16) as i32);
}

pub(crate) fn forward_office_wheel_at(point: POINT, message: u32, delta: i32) {
    if delta == 0 {
        return;
    }
    if message == WM_MOUSEHWHEEL {
        // Horizontal wheel positive means scroll right; our helper uses
        // positive for left, like a drag toward the left.
        if scroll_excel_at(point, true, -delta) {
            return;
        }
    } else {
        let horizontal = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        if scroll_excel_at(point, horizontal, delta) {
            return;
        }
    }
    let target = office_target_at(point);
    if target.0.is_null() {
        return;
    }
    let wparam = WPARAM((((delta as u32) & 0xFFFF) << 16) as usize);
    let lparam =
        LPARAM(((((point.y as u32) & 0xFFFF) << 16) | ((point.x as u32) & 0xFFFF)) as isize);
    unsafe {
        let _ = PostMessageW(Some(target), message, wparam, lparam);
    }
}

pub(crate) fn window_class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 64];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    let length = length.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length.min(buffer.len())])
}

pub(crate) fn is_scrollbar_window(hwnd: HWND) -> bool {
    let container = container();
    let mut current = hwnd;
    while !current.0.is_null() && current != container {
        let class = window_class_name(current).to_ascii_lowercase();
        if class.contains("scrollbar") {
            return true;
        }
        current = unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(current) }
            .unwrap_or_default();
    }
    false
}

/// Wheel messages go to the focused window, which is usually Explorer (or the
/// app underneath) for an inactive preview. Catch them while the pointer is
/// inside the Office content and hand them to the Office child under the
/// cursor, so the sheet scrolls without activating the preview.
pub(crate) unsafe extern "system" fn office_wheel_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0
        && !OFFICE_MENU_ACTIVE.load(Ordering::SeqCst)
        && (wparam.0 == WM_XBUTTONDOWN as usize || wparam.0 == WM_XBUTTONUP as usize)
    {
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        // A WebView2 child may own the real foreground window even though it
        // is hosted under our preview; either the foreground belongs to us or
        // the pointer is over our window (WindowFromPoint returns the deepest
        // child, which is still a descendant of the preview HWND).
        let main = HWND(MAIN_WINDOW.load(Ordering::SeqCst) as *mut c_void);
        let visible = !main.0.is_null() && IsWindowVisible(main).as_bool();
        let under = if visible {
            WindowFromPoint(info.pt)
        } else {
            HWND::default()
        };
        let foreground = if visible {
            GetForegroundWindow()
        } else {
            HWND::default()
        };
        let under_belongs = window_belongs_to(under, main);
        let foreground_belongs = window_belongs_to(foreground, main);
        let over_preview = visible && (under_belongs || foreground_belongs);
        let button = ((info.mouseData >> 16) & 0xFFFF) as u16;
        crate::log::write(&format!(
            "侧键: btn={} under={:?}({}) fg={:?}({}) under_belongs={} fg_belongs={} fg_ours={} visible={}",
            button,
            under.0,
            window_class_name(under),
            foreground.0,
            window_class_name(foreground),
            under_belongs,
            foreground_belongs,
            foreground_is_our_preview(),
            visible
        ));
        if (foreground_is_our_preview() || over_preview) && info.flags & 0x0000_0001 == 0 {
            if wparam.0 == WM_XBUTTONDOWN as usize
                && (button == XBUTTON1 || button == XBUTTON2)
                && !main.0.is_null()
            {
                let _ = PostMessageW(
                    Some(main),
                    WM_XBUTTONDOWN,
                    WPARAM((button as usize) << 16),
                    lparam,
                );
            }
            // Consume both down and up so a focused WebView2 never also runs
            // its own side-button handler.
            return LRESULT(1);
        }
    }
    if code >= 0 && OFFICE_MENU_ACTIVE.load(Ordering::SeqCst) {
        let message = wparam.0 as u32;
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        // Ignore the synthetic right-button events we sent to open the menu.
        if info.flags & 0x0000_0001 == 0 {
            if message == WM_MOUSEMOVE {
                OFFICE_MENU_IDLE_TICKS.store(0, Ordering::SeqCst);
            } else if matches!(
                message,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
            ) {
                // A real click on a menu command (or outside to dismiss it):
                // wait for the matching release, because Excel runs the chosen
                // command on mouse-up.
                OFFICE_MENU_WAIT_RELEASE.store(true, Ordering::SeqCst);
                OFFICE_MENU_IDLE_TICKS.store(0, Ordering::SeqCst);
            } else if matches!(
                message,
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP
            ) && OFFICE_MENU_WAIT_RELEASE.swap(false, Ordering::SeqCst)
            {
                let shield = office_shield();
                if !shield.0.is_null() {
                    let _ = PostMessageW(
                        Some(shield),
                        MSG_OFFICE_RESTORE_SHIELD,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }
    if code >= 0
        && OFFICE_MENU_ACTIVE.load(Ordering::SeqCst)
        && (wparam.0 == WM_MOUSEWHEEL as usize || wparam.0 == WM_MOUSEHWHEEL as usize)
    {
        // Do not scroll the sheet behind an open context menu.
        return LRESULT(1);
    }
    if code >= 0 && (wparam.0 == WM_MOUSEWHEEL as usize || wparam.0 == WM_MOUSEHWHEEL as usize) {
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        let container = container();
        let mut rect = RECT::default();
        let over_own_surface = with_state(|state| {
            if state.office_host.is_none() {
                return false;
            }
            let under = WindowFromPoint(info.pt);
            under == state.hwnd || unsafe { IsChild(state.hwnd, under).as_bool() }
        })
        .unwrap_or(false);
        if over_own_surface
            && !container.0.is_null()
            && IsWindowVisible(container).as_bool()
            && GetWindowRect(container, &mut rect).is_ok()
            && info.pt.x >= rect.left
            && info.pt.x < rect.right
            && info.pt.y >= rect.top
            && info.pt.y < rect.bottom
        {
            let delta = ((info.mouseData >> 16) as u16 as i16) as i32;
            forward_office_wheel_at(info.pt, wparam.0 as u32, delta);
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

pub(crate) fn install_office_wheel_hook() {
    if OFFICE_WHEEL_HOOK.load(Ordering::SeqCst) != 0 {
        return;
    }
    unsafe {
        match SetWindowsHookExW(WH_MOUSE_LL, Some(office_wheel_hook_proc), None, 0) {
            Ok(hook) => {
                OFFICE_WHEEL_HOOK.store(hook.0 as isize, Ordering::SeqCst);
            }
            Err(error) => {
                crate::log::write(&format!("安装 Office 滚轮钩子失败：{error}"));
            }
        }
    }
}

pub(crate) fn uninstall_office_wheel_hook() {
    let hook = OFFICE_WHEEL_HOOK.swap(0, Ordering::SeqCst);
    if hook != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(hook as *mut c_void));
        }
    }
}

/// A scrollbar, cell range or text range needs real press/move/release input.
/// Hide the shield and hand a left press to the Office child under the cursor.
/// Posting the press directly avoids depending on synthetic system input
/// (SendInput can be rejected or swallowed by security/hook software), and the
/// matching physical release still reaches the Office window because the
/// shield is hidden; Excel captures the mouse for drag selection on its own.
pub(crate) fn begin_office_drag_passthrough(shield: HWND) {
    unsafe {
        if GetCapture() == shield {
            let _ = ReleaseCapture();
        }
        let mut cursor = POINT::default();
        let target = if GetCursorPos(&mut cursor).is_ok() {
            office_target_at(cursor)
        } else {
            HWND::default()
        };
        let _ = ShowWindow(shield, SW_HIDE);

        let mut delivered = false;
        if !target.0.is_null() {
            let mut client = cursor;
            if ScreenToClient(target, &mut client).as_bool() {
                let lparam = LPARAM(
                    (((client.y as u32) & 0xFFFF) << 16 | ((client.x as u32) & 0xFFFF)) as isize,
                );
                delivered =
                    PostMessageW(Some(target), WM_LBUTTONDOWN, WPARAM(0x0001), lparam).is_ok();
            }
        }
        if !delivered {
            let inputs = [INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_LEFTDOWN,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }];
            let sent = SendInput(&inputs, size_of::<INPUT>() as i32);
            if sent == 0 {
                crate::log::write("Office 左键：投递按下失败，无法开始选择");
            }
        }
        OFFICE_LEFT_UP_TICKS.store(0, Ordering::SeqCst);
        let _ = SetTimer(Some(shield), OFFICE_SHIELD_SCROLL_TIMER_ID, 20, None);
    }
}

pub(crate) fn reset_office_drag() {
    OFFICE_SHIELD_DRAG.with(|cell| {
        cell.set(OfficeShieldDrag {
            active: false,
            dragging: false,
            start: (0, 0),
            last: (0, 0),
            accum_x: 0,
            accum_y: 0,
        });
    });
    OFFICE_SHIELD_LEFT.with(|cell| {
        cell.set(OfficeShieldLeft {
            active: false,
            dragging: false,
            start: (0, 0),
        });
    });
}

/// Near-invisible child covering a hosted Office preview. All mouse input is
/// stopped here so Excel/Word/PowerPoint cannot edit the document while
/// previewing; scrolling and right-button panning are forwarded to the real
/// preview child window.
pub(crate) unsafe extern "system" fn office_shield_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut paint);
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut cursor = POINT::default();
            if GetCursorPos(&mut cursor).is_ok() {
                let target = office_target_at(cursor);
                if is_scrollbar_window(target) {
                    begin_office_drag_passthrough(hwnd);
                    return LRESULT(0);
                }
            }
            // Let Excel/Word/PowerPoint receive the real press/move/release so
            // the left button can select text, cells or embedded pictures
            // natively; the timer brings the shield back once the button is up.
            begin_office_drag_passthrough(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            OFFICE_SHIELD_LEFT.with(|cell| {
                cell.set(OfficeShieldLeft {
                    active: false,
                    dragging: false,
                    start: (0, 0),
                });
            });
            LRESULT(0)
        }
        // Double click could enter edit mode inside Excel; keep it as a plain
        // click selection instead.
        WM_LBUTTONDBLCLK | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MBUTTONDBLCLK => LRESULT(0),
        WM_XBUTTONDOWN => handle_xbutton(wparam),
        WM_XBUTTONUP => LRESULT(1),
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            OFFICE_SHIELD_DRAG.with(|cell| {
                cell.set(OfficeShieldDrag {
                    active: true,
                    dragging: false,
                    start: (x, y),
                    last: (x, y),
                    accum_x: 0,
                    accum_y: 0,
                });
            });
            let _ = SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            OFFICE_SHIELD_LEFT.with(|cell| {
                let mut left = cell.get();
                if left.active
                    && !left.dragging
                    && ((x - left.start.0).abs() >= 4 || (y - left.start.1).abs() >= 4)
                {
                    left.dragging = true;
                    cell.set(left);
                }
            });
            let mut send = (0i32, 0i32);
            OFFICE_SHIELD_DRAG.with(|cell| {
                let mut drag = cell.get();
                if !drag.active {
                    return;
                }
                let dx = x - drag.last.0;
                let dy = y - drag.last.1;
                drag.last = (x, y);
                if !drag.dragging {
                    if (x - drag.start.0).abs() < 4 && (y - drag.start.1).abs() < 4 {
                        cell.set(drag);
                        return;
                    }
                    drag.dragging = true;
                }
                // 60 physical pixels of drag = one wheel notch (120 units),
                // which is rougly the same visual travel as PDF/image panning.
                drag.accum_y += dy * 2;
                drag.accum_x += dx * 2;
                if drag.accum_y.abs() >= 120 {
                    let delta = (drag.accum_y / 120) * 120;
                    drag.accum_y -= delta;
                    send.0 = delta;
                }
                if drag.accum_x.abs() >= 120 {
                    let delta = (drag.accum_x / 120) * 120;
                    drag.accum_x -= delta;
                    send.1 = delta;
                }
                cell.set(drag);
            });
            let mut cursor = POINT { x, y };
            unsafe {
                let _ = ClientToScreen(hwnd, &mut cursor);
            }
            if send.0 != 0 {
                post_office_wheel(cursor, false, send.0);
            }
            if send.1 != 0 {
                post_office_wheel(cursor, true, send.1);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let drag = OFFICE_SHIELD_DRAG.with(|cell| {
                let drag = cell.get();
                cell.set(OfficeShieldDrag {
                    active: false,
                    dragging: false,
                    start: (0, 0),
                    last: (0, 0),
                    accum_x: 0,
                    accum_y: 0,
                });
                drag
            });
            if drag.active {
                let left_active = OFFICE_SHIELD_LEFT.with(|cell| cell.get().active);
                if !left_active && GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                if !drag.dragging {
                    let mut cursor = POINT::default();
                    let target = if GetCursorPos(&mut cursor).is_ok() {
                        office_target_at(cursor)
                    } else {
                        HWND::default()
                    };
                    OFFICE_MENU_TARGET.store(target.0 as isize, Ordering::SeqCst);
                    if let Some(main) = with_state(|state| state.hwnd) {
                        let _ = PostMessageW(Some(main), MSG_OFFICE_MENU, WPARAM(0), LPARAM(0));
                    }
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            reset_office_drag();
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            forward_office_wheel(message, wparam, lparam);
            LRESULT(0)
        }
        MSG_OFFICE_RESTORE_SHIELD => {
            let _ = KillTimer(Some(hwnd), OFFICE_SHIELD_MENU_TIMER_ID);
            reset_office_menu_state();
            if with_state(|state| state.office_host.is_some()).unwrap_or(false) {
                let _ = SetTimer(Some(hwnd), OFFICE_SHIELD_TIMER_ID, 180, None);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == OFFICE_SHIELD_TIMER_ID {
                let _ = KillTimer(Some(hwnd), OFFICE_SHIELD_TIMER_ID);
                if with_state(|state| state.office_host.is_some()).unwrap_or(false) {
                    show_office_shield();
                }
                LRESULT(0)
            } else if wparam.0 == OFFICE_SHIELD_MENU_TIMER_ID {
                let ticks = OFFICE_MENU_TICKS.fetch_add(1, Ordering::SeqCst) + 1;
                if OFFICE_MENU_PENDING_UP.load(Ordering::SeqCst) && ticks >= 1 {
                    let _ = send_office_mouse(MOUSEEVENTF_RIGHTUP);
                    OFFICE_MENU_PENDING_UP.store(false, Ordering::SeqCst);
                    crate::log::write("Office 右键：已发送右键按下与松开，等待菜单关闭");
                }
                if OFFICE_MENU_ACTIVE.load(Ordering::SeqCst)
                    && !OFFICE_MENU_WAIT_RELEASE.load(Ordering::SeqCst)
                {
                    // Excel's modern context menu is not a classic HMENU, so
                    // there is no reliable "menu open" window to poll. Keep the
                    // shield hidden until the user clicks a command / outside
                    // (the hook observes that) or no input happens for a while.
                    let idle = OFFICE_MENU_IDLE_TICKS.fetch_add(1, Ordering::SeqCst) + 1;
                    if idle >= 300 {
                        crate::log::write("Office 右键：菜单长时间无操作，恢复保护层");
                        let _ = KillTimer(Some(hwnd), OFFICE_SHIELD_MENU_TIMER_ID);
                        reset_office_menu_state();
                        if with_state(|state| state.office_host.is_some()).unwrap_or(false) {
                            show_office_shield();
                        }
                    }
                } else {
                    OFFICE_MENU_IDLE_TICKS.store(0, Ordering::SeqCst);
                }
                LRESULT(0)
            } else if wparam.0 == OFFICE_SHIELD_SCROLL_TIMER_ID {
                let down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 } & 0x8000;
                if down == 0 {
                    // Physical key-up is visible to GetAsyncKeyState before
                    // Excel's thread finishes dispatching the matching
                    // WM_LBUTTONUP. Keep the shield hidden a little longer so
                    // the release reaches the preview and object selection
                    // (e.g. an embedded picture) completes, not just the press.
                    let ticks = OFFICE_LEFT_UP_TICKS.fetch_add(1, Ordering::SeqCst) + 1;
                    if ticks >= 3 {
                        let _ = KillTimer(Some(hwnd), OFFICE_SHIELD_SCROLL_TIMER_ID);
                        OFFICE_LEFT_UP_TICKS.store(0, Ordering::SeqCst);
                        if with_state(|state| state.office_host.is_some()).unwrap_or(false) {
                            show_office_shield();
                        }
                    }
                } else {
                    OFFICE_LEFT_UP_TICKS.store(0, Ordering::SeqCst);
                }
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}
