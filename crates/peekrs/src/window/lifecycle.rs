use super::*;

/// Creates the single preview window (hidden) and, for the resident process,
/// installs the tray icon. A detached pinned preview skips the tray.
pub fn init(host: Host, detached: bool) -> Result<(), String> {
    *HOST.lock().unwrap_or_else(|error| error.into_inner()) = Some(host);

    unsafe {
        let module = GetModuleHandleW(None).map_err(|error| error.to_string())?;
        let instance = HINSTANCE(module.0);

        // Icon resource 1 is the one `build.rs` embeds from `assets/peekrs.ico`.
        let icon = LoadIconW(Some(instance), PCWSTR(1 as *const u16)).unwrap_or_default();

        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("peekrs-preview"),
            ..Default::default()
        };
        RegisterClassW(&class);

        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            w!("peekrs-preview"),
            w!("peekrs"),
            // Clip children out of the main window's DC: Office preview
            // handlers and WebView2 live in child windows, and without this
            // the buffered repaint of the card covers them with white.
            WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN,
            0,
            0,
            640,
            480,
            None,
            None,
            Some(instance),
            None,
        )
        .map_err(|error| format!("创建预览窗口失败：{error}"))?;

        // Windows 11 rounds popup corners on request; older builds ignore it.
        let preference = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const c_void,
            size_of::<i32>() as u32,
        );
        // Windows 11 paints an accent/gray active-window border on top of the
        // custom client frame. It flashes on activation (clicking a header
        // button) and looks like a gray ring around the preview. Suppress it;
        // the canvas and cards draw the whole visual frame themselves.
        let border = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const _ as *const c_void,
            size_of::<u32>() as u32,
        );

        let tooltip = create_header_tooltip(hwnd, instance);

        // The child window plugin previews are parented to. It lives on this
        // thread with the preview window and is only shown while a plugin's
        // own child window is on screen.
        let content_class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(content_wndproc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("peekrs-content"),
            ..Default::default()
        };
        RegisterClassW(&content_class);
        let container = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("peekrs-content"),
            w!(""),
            WS_CHILD | WS_CLIPCHILDREN,
            0,
            0,
            10,
            10,
            Some(hwnd),
            None,
            Some(instance),
            None,
        )
        .map_err(|error| format!("创建内容容器失败：{error}"))?;
        CONTENT_HOST.store(container.0 as isize, Ordering::SeqCst);

        // The find box: a real EDIT control so typing, caret movement and IME
        // composition all come from Windows instead of being re-invented.
        let find_edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            0,
            0,
            10,
            10,
            Some(hwnd),
            Some(HMENU(ID_FIND_EDIT as *mut c_void)),
            Some(instance),
            None,
        )
        .map_err(|error| format!("创建查找框失败：{error}"))?;
        let _ = ShowWindow(find_edit, SW_HIDE);
        FIND_EDIT.store(find_edit.0 as isize, Ordering::SeqCst);
        let previous = SetWindowLongPtrW(
            find_edit,
            GWLP_WNDPROC,
            find_edit_proc as *const () as usize as isize,
        );
        FIND_EDIT_OLD_PROC.store(previous, Ordering::SeqCst);

        STATE.with(|state| {
            if let Ok(mut state) = state.try_borrow_mut() {
                state.hwnd = hwnd;
                state.header_tooltip = tooltip;
                state.detached = detached;
                MAIN_WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);
            }
        });
        if !detached {
            crate::tray::add(hwnd, icon);
        }
        // Installed for the whole preview window lifetime: besides forwarding
        // wheel input to hosted Office content it also catches mouse side
        // buttons while focus is inside a plugin child (WebView2 etc.), where
        // the child would otherwise swallow XBUTTON and never let the host
        // return to the previous file or folder.
        install_office_wheel_hook();
    }

    Ok(())
}

pub fn hwnd() -> HWND {
    with_state(|state| state.hwnd).unwrap_or_default()
}

/// Closes the resident window so a freshly spawned `--restart` process can
/// take over after plugin updates or uninstalls that require unloading a DLL.
pub(crate) fn request_restart_exit() {
    let main = hwnd();
    if main.0.is_null() {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            Some(main),
            WM_COMMAND,
            WPARAM(crate::tray::ID_QUIT),
            LPARAM(0),
        );
    }
}

/// Loads a freshly installed plugin directory into the running host. Used by
/// the settings page after an optional plugin finishes installing.
pub(crate) fn load_installed_plugin(directory: &Path) -> Result<usize, String> {
    let mut guard = HOST.lock().unwrap_or_else(|error| error.into_inner());
    guard
        .as_mut()
        .map(|host| host.load_installed(directory))
        .unwrap_or_else(|| Err("插件宿主尚未初始化".into()))
}

/// The host-owned container plugins parent their windows to.
pub(crate) fn container() -> HWND {
    HWND(CONTENT_HOST.load(Ordering::SeqCst) as *mut c_void)
}

/// Fits a plugin-owned child window to the host container. Child windows do
/// not resize themselves when their parent changes size, so switching from a
/// folder/other-sized preview into a WebView2/plugin preview used to leave
/// the plugin drawing at the old size inside the new window.
pub(crate) unsafe fn fit_child_to_container(child: HWND) {
    if child.0.is_null() {
        return;
    }
    let container = container();
    if container.0.is_null() {
        return;
    }
    let mut client = RECT::default();
    if GetClientRect(container, &mut client).is_ok() {
        let _ = SetWindowPos(
            child,
            None,
            0,
            0,
            client.right.max(1),
            client.bottom.max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

pub(crate) fn hide_container() {
    let container = container();
    if !container.0.is_null() {
        unsafe {
            let _ = ShowWindow(container, SW_HIDE);
        }
    }
}

/// Moves and resizes the container to cover the preview window's content area.
/// Called before a render request (so the plugin sees the final size) and
/// whenever the window moves or resizes.
pub(crate) fn layout_container(hwnd: HWND) {
    let container = container();
    if container.0.is_null() || hwnd.0.is_null() {
        return;
    }
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let area = content_area(&client, dpi);
        let width = (area.right - area.left).max(0);
        let height = (area.bottom - area.top).max(0);
        let _ = SetWindowPos(
            container,
            None,
            area.left,
            area.top,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        // A hosted plugin child must follow the container to the new size.
        let mut child = GetWindow(container, GW_CHILD).unwrap_or_default();
        while !child.0.is_null() {
            fit_child_to_container(child);
            match GetWindow(child, GW_HWNDNEXT) {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
        // Round the plugin host to match the card it sits in.
        if width > 0 && height > 0 {
            let radius = scale(8, dpi).max(1);
            let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius * 2, radius * 2);
            if SetWindowRgn(container, Some(region), true) == 0 {
                let _ = DeleteObject(HGDIOBJ(region.0));
            }
        }
        // Keep the Office input shield covering the container after every
        // move/resize; `present` raises it above the Office window.
        let shield = office_shield();
        if !shield.0.is_null() {
            let _ = SetWindowPos(
                shield,
                None,
                0,
                0,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

/// Paints the container background (visible for a moment before a plugin's
/// window covers it, or when the plugin paints nothing).
pub(crate) unsafe extern "system" fn content_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut paint_struct = PAINTSTRUCT::default();
            let device = BeginPaint(hwnd, &mut paint_struct);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            fill(device, &client, theme::current().background);
            let _ = EndPaint(hwnd, &paint_struct);
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            let device = HDC(wparam.0 as *mut c_void);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            fill(device, &client, theme::current().background);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

pub fn is_visible() -> bool {
    with_state(|state| !state.hwnd.0.is_null() && unsafe { IsWindowVisible(state.hwnd).as_bool() })
        .unwrap_or(false)
}

/// Whether the current preview stays open when focus leaves it (pinned,
/// topmost or the keep-open setting). The trigger key and Esc close it even
/// while another application owns the foreground.
pub fn keeps_open() -> bool {
    crate::config::keep_open() || with_state(|state| state.pinned || state.topmost).unwrap_or(false)
}

/// Whether the find bar is open: the hook then leaves Esc, arrows and the
/// trigger key to the box instead of closing or stepping the preview.
/// True when the preview was opened for more than one selected file. The
/// keyboard hook only lets arrows switch files in that case; a single-file
/// preview that happens to have focus keeps its arrow keys.
pub fn owns_multiple_files() -> bool {
    with_state(|state| state.batch.len() > 1).unwrap_or(false)
}

pub fn find_active() -> bool {
    with_state(|state| state.find.is_some()).unwrap_or(false)
}

/// Whether the find input box currently holds keyboard focus. The hook only
/// hands keys to the box when it is really focused, so clicking back into the
/// preview restores normal space / arrow behavior.
pub fn find_edit_focused() -> bool {
    let edit = find_edit();
    !edit.0.is_null() && unsafe { GetFocus() == edit }
}

pub fn hide() {
    with_state_mut(State::close_preview);
}

/// Waits briefly for the Office host thread to finish `Unload` while keeping
/// this UI thread responsive to window messages sent by the COM server. Does
/// not dispatch queued messages, so it is safe inside the close path.
pub(crate) fn wait_office_unload(done: std::sync::mpsc::Receiver<()>) {
    let deadline = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < deadline {
        if done.try_recv().is_ok() {
            break;
        }
        let mut message = MSG::default();
        unsafe {
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Shows `path`, or hides the window when it is already up.
pub fn toggle_selection(foreground: HWND) {
    if is_visible() {
        hide();
        return;
    }

    let paths = crate::selection::selected_paths_direct(foreground);
    if !paths.is_empty() {
        crate::log::write(&format!(
            "空格：前台={} 选中 {} 项，首项={}",
            crate::hook::class_of_window(foreground),
            paths.len(),
            paths[0].display()
        ));
        show_selection(paths, Some(foreground));
        return;
    }

    // Third-party file managers have no shell view to ask. Ask them to copy
    // their selection on a worker thread and keep the UI pumping messages; the
    // result comes back as MSG_BRIDGE.
    if crate::selection::is_file_manager_window(foreground) {
        crate::log::write(&format!(
            "空格：前台={} 开始剪贴板桥接",
            crate::hook::class_of_window(foreground)
        ));
        with_state_mut(|state| state.pending_source = Some(foreground.0 as isize));
        crate::selection::start_clipboard_bridge(foreground);
        return;
    }

    crate::log::write(&format!(
        "空格：前台={} 但没有取到选中项（{}）",
        crate::hook::class_of_window(foreground),
        crate::hook::gate_report(foreground)
    ));
}

/// Posts `MSG_BRIDGE` to the preview window from a worker thread.
pub fn notify_bridge_ready() {
    let window = MAIN_WINDOW.load(Ordering::SeqCst);
    if window == 0 {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(window as *mut c_void)),
            MSG_BRIDGE,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

pub(crate) fn handle_bridge_result() {
    let Some(paths) = crate::selection::take_bridge_result() else {
        return;
    };
    if paths.is_empty() {
        crate::log::write("剪贴板桥接没有取到文件");
        return;
    }
    crate::log::write(&format!(
        "剪贴板桥接：选中 {} 项，首项={}",
        paths.len(),
        paths[0].display()
    ));
    let source = with_state_mut(|state| state.pending_source.take()).flatten();
    with_state_mut(|state| state.show_batch(paths, source));
}

/// Starts a preview of a whole shell selection without stealing focus from the
/// file manager: the first item is shown, the preview follows the selection as
/// the user moves around, and a multi-selection gets title-bar arrows.
pub(crate) fn show_selection(paths: Vec<PathBuf>, source: Option<HWND>) {
    with_state_mut(|state| {
        state.show_batch(paths, source.map(|window| window.0 as isize));
    });
}

/// Previews paths given on the command line. There is no selection to follow.
pub fn show_paths(paths: Vec<PathBuf>) {
    with_state_mut(|state| state.show_batch(paths, None));
}

/// Opens this process as a detached pinned preview with the exact rectangle and
/// theme of the window it replaces. It has no keyboard hook or tray icon, so
/// space on an Explorer icon opens a separate preview instead of touching this
/// window; closing this window exits its process.
pub fn show_detached(
    path: PathBuf,
    rect: RECT,
    topmost: bool,
    theme_override: Theme,
    parent: isize,
) {
    let _ = theme::apply(theme_override);
    with_state_mut(|state| state.detached_rect = Some(rect));
    // `begin` only pre-positions the hidden window for detached previews; the
    // window stays hidden until the first real render arrives, then appears at
    // the exact inherited rectangle over the resident window.
    show_paths(vec![path]);
    with_state_mut(|state| {
        state.detached = true;
        state.detach_parent = parent;
        state.theme_override = Some(theme_override);
        state.pinned = true;
        state.topmost = topmost;
        if !state.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(state.hwnd), None, false);
            }
        }
    });
}

/// True when the preview still represents exactly the shell selection `paths`.
pub(crate) fn selection_matches(state: &State, paths: &[PathBuf]) -> bool {
    if state.batch != paths {
        return false;
    }
    let Some(current) = state.selected_path.as_ref() else {
        return false;
    };
    if paths.len() > 1 {
        state.batch.get(state.batch_index) == Some(current)
    } else {
        state.batch_index == 0 && state.batch.first() == Some(current)
    }
}

/// True while an Office preview handler is still being attached to the
/// container; Windows may briefly hand foreground to a helper frame then.
pub(crate) fn office_attaching(state: &State) -> bool {
    state.loading_since.is_some() && state.loading_text.starts_with("正在调用本机")
}

/// True when a window belongs to the Office preview process currently hosted
/// inside our content container. Excel / Word / PowerPoint preview servers run
/// out of process and may keep a helper frame as the foreground window even
/// after their child attaches; such windows must count as "still in preview".
pub(crate) struct OfficePidSearch {
    pub(crate) pid: u32,
    pub(crate) found: bool,
}

pub(crate) unsafe extern "system" fn office_pid_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = &mut *(lparam.0 as *mut OfficePidSearch);
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid != 0 && pid == search.pid {
        search.found = true;
        return BOOL(0);
    }
    BOOL(1)
}

/// True when `window` is `main`, a child of it, or reached through its
/// parent/owner chain. WebView2 and Office host windows can live in another
/// process and hang off our window through an owned top-level window, which
/// plain `GetAncestor(GA_ROOT)` does not always resolve back to `main`.
pub(crate) fn window_belongs_to(mut window: HWND, main: HWND) -> bool {
    if window.0.is_null() || main.0.is_null() {
        return false;
    }
    for _ in 0..32 {
        if window == main {
            return true;
        }
        if unsafe { IsChild(main, window).as_bool() } {
            return true;
        }
        let parent = unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(window) }
            .unwrap_or_default();
        if !parent.0.is_null() && parent != window {
            window = parent;
            continue;
        }
        let owner = unsafe { GetWindow(window, GW_OWNER) }.unwrap_or_default();
        if !owner.0.is_null() && owner != window {
            window = owner;
            continue;
        }
        break;
    }
    false
}

pub(crate) fn foreground_is_our_preview() -> bool {
    let main = HWND(MAIN_WINDOW.load(Ordering::SeqCst) as *mut c_void);
    if main.0.is_null() || !unsafe { IsWindowVisible(main).as_bool() } {
        return false;
    }
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() {
        return false;
    }
    if foreground == main || unsafe { IsChild(main, foreground).as_bool() } {
        return true;
    }
    // Embedded Office owns top-level windows of its own process while active.
    with_state(|state| state.office_host.is_some()).unwrap_or(false)
        && foreground_is_hosted_office(foreground)
}

pub(crate) fn foreground_is_hosted_office(foreground: HWND) -> bool {
    if foreground.0.is_null() {
        return true;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(foreground, Some(&mut pid));
    }
    if pid == 0 {
        return false;
    }
    let container = container();
    if container.0.is_null() {
        return false;
    }
    let mut search = OfficePidSearch { pid, found: false };
    unsafe {
        let _ = EnumChildWindows(
            Some(container),
            Some(office_pid_proc),
            LPARAM(&mut search as *mut _ as isize),
        );
    }
    search.found
}

/// Runs on the selection timer while a preview is visible. The preview never
/// takes focus from Explorer: Explorer handles the arrow keys itself, this poll
/// notices the new selected item, and the preview swaps to it in place. When
/// the user moves to an unrelated app the preview closes like QuickLook, unless
/// it was pinned or made topmost.
pub(crate) fn selection_tick() {
    let Some((hwnd_raw, source, office_loading, office_hosted)) = with_state(|state| {
        if state.hwnd.0.is_null() || !unsafe { IsWindowVisible(state.hwnd).as_bool() } {
            return None;
        }
        Some((
            state.hwnd.0 as isize,
            state.source,
            office_attaching(state),
            state.office_host.is_some(),
        ))
    })
    .flatten() else {
        return;
    };
    let hwnd = HWND(hwnd_raw as *mut c_void);
    let foreground = unsafe { GetForegroundWindow() };
    let ours = foreground == hwnd || unsafe { IsChild(hwnd, foreground).as_bool() };

    if ours {
        // Clicked into the preview to scroll/copy. Keep it open and leave any
        // manual multi-selection index alone; following resumes if focus goes
        // back to the file manager.
        with_state_mut(|state| {
            state.activated_at = Some(Instant::now());
            state.foreign_foreground = None;
        });
        return;
    }

    let file_manager = crate::hook::is_explorer_window(foreground)
        || crate::selection::is_file_manager_window(foreground);
    if !file_manager {
        if office_loading || (office_hosted && foreground_is_hosted_office(foreground)) {
            with_state_mut(|state| state.foreign_foreground = None);
            return;
        }
        let now = Instant::now();
        let stable = with_state_mut(|state| match state.foreign_foreground {
            Some((last, since)) if last == foreground.0 as isize => {
                now.duration_since(since) >= Duration::from_millis(300)
            }
            _ => {
                state.foreign_foreground = Some((foreground.0 as isize, now));
                false
            }
        })
        .unwrap_or(false);
        if !stable {
            return;
        }
        let pinned = crate::config::keep_open()
            || with_state(|state| state.pinned || state.topmost).unwrap_or(false);
        if !pinned {
            hide();
        }
        return;
    }

    with_state_mut(|state| state.foreign_foreground = None);
    if source != Some(foreground.0 as isize) {
        // Another Explorer window became active; adopt its selection.
        with_state_mut(|state| state.source = Some(foreground.0 as isize));
    }

    // Once pinned (固定) or topmost (置顶), this preview is independent from
    // the file manager: selecting other icons in Explorer must not replace
    // what is on screen.
    if crate::config::keep_open()
        || with_state(|state| state.pinned || state.topmost).unwrap_or(false)
    {
        return;
    }

    if !crate::config::arrow_nav() || !crate::hook::is_explorer_window(foreground) {
        return;
    }

    // A double-click in Explorer must not start re-rendering the newly
    // selected file between its two clicks: that steals/loses activation and
    // the file never opens. Defer following briefly after a real mouse click;
    // keyboard navigation has no such delay.
    let mouse = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 };
    if mouse & 0x8001 != 0 {
        with_state_mut(|state| state.last_mouse_click = Some(Instant::now()));
    }
    if with_state(|state| {
        state
            .last_mouse_click
            .is_some_and(|at| at.elapsed() < Duration::from_millis(450))
    })
    .unwrap_or(false)
    {
        return;
    }

    let paths = crate::selection::selected_paths_direct_quiet(foreground);
    if paths.is_empty() || with_state(|state| selection_matches(state, &paths)).unwrap_or(false) {
        return;
    }

    let multi = paths.len() > 1;
    with_state_mut(|state| {
        state.source = Some(foreground.0 as isize);
        // Keep the current file if it is still part of a changed multi-select;
        // otherwise start from the first selected item.
        let index = if multi {
            paths
                .iter()
                .position(|path| state.selected_path.as_ref() == Some(path))
                .unwrap_or(0)
        } else {
            0
        };
        let target = paths[index].clone();
        state.batch = paths;
        state.batch_index = index;
        state.clear_history();
        state.begin(target);
    });
    // A single selection stays in Explorer so the arrows move the icon there;
    // a multi-selection hands the keyboard to the preview so ←/→ walk the
    // selected files instead.
    if multi {
        activate_preview(hwnd);
    }
}

/// Brings the preview to the foreground even when the process is not currently
/// allowed to change focus, by briefly attaching to the foreground thread.
pub(crate) fn activate_preview(hwnd: HWND) {
    unsafe {
        if hwnd.0.is_null() || GetForegroundWindow() == hwnd {
            return;
        }
        let foreground = GetForegroundWindow();
        let current = GetCurrentThreadId();
        let other = if foreground.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, None)
        };
        let attached =
            other != 0 && other != current && AttachThreadInput(current, other, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(current, other, false);
        }
    }
}

/// Resolves a chain of `.lnk` shortcuts to the existing file or folder they
/// point at. Falls back to the last path when a shortcut is broken or loops.
pub(crate) fn resolve_shortcuts(path: PathBuf) -> PathBuf {
    let mut current = path;
    let mut seen = Vec::new();
    while current
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
    {
        if seen.contains(&current) {
            break;
        }
        let Some(target) = crate::shell::resolve_shortcut(&current) else {
            break;
        };
        if target == current || !target.exists() {
            break;
        }
        seen.push(current);
        current = target;
    }
    current
}
