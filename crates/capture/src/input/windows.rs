//! Input tracker on Windows. The cursor position, buttons and cursor shape are polled
//! at ~120 Hz; keys come from a low-level keyboard hook (no permission needed); the
//! text caret is read from the focused thread's Win32 caret while typing. Positions
//! are converted to the recorded display's logical coordinates (see `monitors.rs`).

use super::LiveInputEvent;
use crate::monitors::Display;
use ::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use ::windows::Win32::Graphics::Gdi::ClientToScreen;
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::System::Threading::GetCurrentThreadId;
use ::windows::Win32::UI::Input::KeyboardAndMouse::*;
use ::windows::Win32::UI::WindowsAndMessaging::*;
use screencraft_core::input::{Button, CaretEvent, ClickEvent, CursorKind, InputLog, KeyEvent, MoveEvent};
use screencraft_core::project::Rect;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Buffers {
    moves: Vec<(Instant, f64, f64, CursorKind)>,
    clicks: Vec<(Instant, f64, f64, Button, bool)>,
    keys: Vec<(Instant, &'static str, u8, String)>,
    carets: Vec<(Instant, f64, f64, f64, f64)>,
}

/// Modifier bits currently held: 1 = windows, 2 = shift, 4 = alt, 8 = control.
fn held_mods() -> u8 {
    let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000 != 0;
    let mut m = 0u8;
    if down(VK_LWIN) || down(VK_RWIN) { m |= 1; }
    if down(VK_SHIFT) { m |= 2; }
    if down(VK_MENU) { m |= 4; }
    if down(VK_CONTROL) { m |= 8; }
    m
}

/// Printable name of a key for the on-screen shortcut display. Ordinary typing is never stored
/// as text: only shortcuts (windows / alt / control held) and non-character keys get one.
fn key_label(vk: u32, mods: u8) -> String {
    let v = vk as u16;
    let special = match VIRTUAL_KEY(v) {
        VK_RETURN => Some("Return"),
        VK_TAB => Some("Tab"),
        VK_ESCAPE => Some("Esc"),
        VK_BACK => Some("Backspace"),
        VK_DELETE => Some("Delete"),
        VK_LEFT => Some("←"),
        VK_RIGHT => Some("→"),
        VK_UP => Some("↑"),
        VK_DOWN => Some("↓"),
        VK_HOME => Some("Home"),
        VK_END => Some("End"),
        VK_PRIOR => Some("Page Up"),
        VK_NEXT => Some("Page Down"),
        _ => None,
    };
    if let Some(n) = special {
        return n.to_string();
    }
    if (0x70..=0x7B).contains(&v) {
        return format!("F{}", v - 0x6F);
    }
    if mods & (1 | 4 | 8) != 0 {
        if (0x30..=0x39).contains(&v) || (0x41..=0x5A).contains(&v) {
            return (v as u8 as char).to_string();
        }
        if v == VK_SPACE.0 {
            return "Space".to_string();
        }
    }
    String::new()
}

/// The keyboard hook is a plain function, so it reaches the active buffers here.
static HOOK_TARGET: Mutex<Option<Arc<Mutex<Buffers>>>> = Mutex::new(None);
static LIVE_TARGET: Mutex<Option<SyncSender<LiveInputEvent>>> = Mutex::new(None);
static HELD: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

/// Translate a virtual key into Unicode characters using the foreground window's keyboard layout.
fn translate_key_chars(vk: u32, scan_code: u32, mods: u8) -> Vec<char> {
    let mut state = [0u8; 256];
    if mods & 2 != 0 {
        state[VK_SHIFT.0 as usize] = 0x80;
    }
    if mods & 4 != 0 {
        state[VK_MENU.0 as usize] = 0x80;
    }
    if mods & 8 != 0 {
        state[VK_CONTROL.0 as usize] = 0x80;
    }
    unsafe {
        if (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 {
            state[VK_CAPITAL.0 as usize] = 0x01;
        }
        let fg = GetForegroundWindow();
        let tid = if fg != HWND::default() { GetWindowThreadProcessId(fg, None) } else { 0 };
        let layout = GetKeyboardLayout(tid);
        let mut buf = [0u16; 8];
        // Flag 0x4 (Windows 10 1607+): do not modify kernel keyboard state (preserves dead keys).
        let n = ToUnicodeEx(vk, scan_code, &state, &mut buf, 0x4, Some(layout));
        if n > 0 {
            let s = String::from_utf16_lossy(&buf[..n as usize]);
            s.chars().filter(|c| !c.is_control()).collect()
        } else {
            Vec::new()
        }
    }
}

fn is_special_live_key(vk: u32) -> Option<&'static str> {
    match VIRTUAL_KEY(vk as u16) {
        VK_RETURN => Some("Return"),
        VK_TAB => Some("Tab"),
        VK_ESCAPE => Some("Esc"),
        VK_DELETE => Some("Delete"),
        VK_LEFT => Some("←"),
        VK_RIGHT => Some("→"),
        VK_UP => Some("↑"),
        VK_DOWN => Some("↓"),
        VK_HOME => Some("Home"),
        VK_END => Some("End"),
        VK_PRIOR => Some("Page Up"),
        VK_NEXT => Some("Page Down"),
        _ => None,
    }
}

fn emit_live_key(info: &KBDLLHOOKSTRUCT, mods: u8, now: Instant) {
    let Ok(live_guard) = LIVE_TARGET.try_lock() else { return };
    let Some(tx) = live_guard.as_ref() else { return };
    let vk = info.vkCode;
    if VIRTUAL_KEY(vk as u16) == VK_BACK {
        let _ = tx.try_send(LiveInputEvent::Backspace { at: now });
        return;
    }
    if mods & (1 | 4 | 8) != 0 || is_special_live_key(vk).is_some() || (0x70..=0x7B).contains(&(vk as u16)) {
        let label = key_label(vk, mods);
        if !label.is_empty() {
            let _ = tx.try_send(LiveInputEvent::Shortcut { at: now, mods, label });
        }
        return;
    }
    // Skip modifier-only keys
    if key_code(vk).is_none() {
        return;
    }
    for ch in translate_key_chars(vk, info.scanCode, mods) {
        let _ = tx.try_send(LiveInputEvent::TypedChar { at: now, ch });
    }
}

pub struct InputTracker {
    stop: Arc<AtomicBool>,
    buffers: Arc<Mutex<Buffers>>,
    poll: Option<JoinHandle<()>>,
    hook: Option<(JoinHandle<()>, u32)>,
}

/// Windows virtual-key codes -> the macOS key codes the typing logic understands.
/// Everything that types a character becomes "0"; modifiers are ignored.
fn key_code(vk: u32) -> Option<&'static str> {
    let vk = VIRTUAL_KEY(vk as u16);
    Some(match vk {
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU | VK_LWIN
        | VK_RWIN | VK_CAPITAL | VK_NUMLOCK | VK_SCROLL | VK_APPS => return None,
        VK_BACK => "51",
        VK_RETURN => "36",
        VK_TAB => "48",
        VK_ESCAPE => "53",
        VK_LEFT => "123",
        VK_RIGHT => "124",
        VK_DOWN => "125",
        VK_UP => "126",
        VK_DELETE => "117",
        _ => "0",
    })
}

/// True when keyboard focus is in a Win32 password box. Keys typed there are never logged,
/// so a password can't end up in input.json or in the shortcut overlay.
fn in_password_field() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg == HWND::default() {
            return false;
        }
        let tid = GetWindowThreadProcessId(fg, None);
        let mut gui = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        if GetGUIThreadInfo(tid, &mut gui).is_err() || gui.hwndFocus == HWND::default() {
            return false;
        }
        let mut class = [0u16; 32];
        let n = GetClassNameW(gui.hwndFocus, &mut class) as usize;
        let name = String::from_utf16_lossy(&class[..n]);
        // ES_PASSWORD = 0x20; only meaningful on edit controls
        name.eq_ignore_ascii_case("Edit") && (GetWindowLongW(gui.hwndFocus, GWL_STYLE) & 0x20) != 0
    }
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Never block or panic here: Windows drops low-level hooks that stall, and a panic across
    // this extern boundary aborts the process. try_lock skips one event instead.
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let msg = wparam.0 as u32;
        if let Ok(mut held) = HELD.try_lock() {
            let held = held.get_or_insert_with(Default::default);
            if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                // held keys auto-repeat; only the first press counts for InputLog
                let first_press = held.insert(info.vkCode);
                let now = Instant::now();
                let mods = held_mods();
                // Guide stream records ordinary typing anywhere (including password fields)
                // and supports held-key repeat for Backspace/typing when live_tx is active.
                if first_press || VIRTUAL_KEY(info.vkCode as u16) == VK_BACK {
                    emit_live_key(info, mods, now);
                }
                if first_press {
                    // plain typing in a password box is dropped from InputLog; shortcuts (ctrl/alt/win) are kept
                    let secret = mods & (1 | 4 | 8) == 0 && in_password_field();
                    if !secret {
                        if let Some(k) = key_code(info.vkCode) {
                            if let Ok(target) = HOOK_TARGET.try_lock() {
                                if let Some(b) = target.as_ref() {
                                    let label = key_label(info.vkCode, mods);
                                    if let Ok(mut b) = b.try_lock() {
                                        b.keys.push((now, k, mods, label));
                                    }
                                }
                            }
                        }
                    }
                }
            } else if msg == WM_KEYUP || msg == WM_SYSKEYUP {
                held.remove(&info.vkCode);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn hook_loop(ready: std::sync::mpsc::Sender<u32>) {
    unsafe {
        let module = GetModuleHandleW(None).ok();
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module.map(Into::into), 0);
        let _ = ready.send(GetCurrentThreadId());
        let Ok(hook) = hook else {
            eprintln!("[screencraft] keyboard hook unavailable");
            return;
        };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(hook);
    }
}

fn cursor_kinds() -> Vec<(isize, CursorKind)> {
    let pairs = [
        (IDC_ARROW, CursorKind::Arrow),
        (IDC_IBEAM, CursorKind::IBeam),
        (IDC_HAND, CursorKind::Pointer),
        (IDC_CROSS, CursorKind::Crosshair),
        (IDC_SIZEALL, CursorKind::OpenHand),
        (IDC_SIZEWE, CursorKind::ResizeLeftRight),
        (IDC_SIZENS, CursorKind::ResizeUpDown),
        (IDC_NO, CursorKind::NotAllowed),
    ];
    pairs
        .iter()
        .filter_map(|(id, k)| unsafe { LoadCursorW(None, *id).ok().map(|h| (h.0 as isize, *k)) })
        .collect()
}

fn current_cursor(kinds: &[(isize, CursorKind)]) -> CursorKind {
    unsafe {
        let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
        if GetCursorInfo(&mut ci).is_err() {
            return CursorKind::Arrow;
        }
        kinds.iter().find(|(h, _)| *h == ci.hCursor.0 as isize).map(|(_, k)| *k).unwrap_or(CursorKind::Arrow)
    }
}

/// The focused thread's caret in physical screen pixels, when the app has one.
fn caret() -> Option<(f64, f64, f64, f64)> {
    unsafe {
        let fg = GetForegroundWindow();
        let tid = GetWindowThreadProcessId(fg, None);
        let mut gui = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(tid, &mut gui).ok()?;
        if gui.hwndCaret == HWND::default() {
            return None;
        }
        let r = gui.rcCaret;
        let mut p = POINT { x: r.left, y: r.top };
        if !ClientToScreen(gui.hwndCaret, &mut p).as_bool() {
            return None;
        }
        Some((p.x as f64, p.y as f64, (r.right - r.left).max(1) as f64, (r.bottom - r.top).max(1) as f64))
    }
}

fn poll_loop(
    stop: Arc<AtomicBool>,
    buffers: Arc<Mutex<Buffers>>,
    display: Display,
    live_tx: Option<SyncSender<LiveInputEvent>>,
) {
    let kinds = cursor_kinds();
    let mut last_pos = (i32::MIN, i32::MIN);
    let mut kind = CursorKind::Arrow;
    let (mut left, mut right) = (false, false);
    let mut tick = 0u32;
    while !stop.load(Ordering::SeqCst) {
        let now = Instant::now();
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_ok() {
            // cursor shape is comparatively expensive; refresh at ~30 Hz
            if tick % 4 == 0 {
                kind = current_cursor(&kinds);
            }
            let (x, y) = display.to_logical(p.x as f64, p.y as f64);
            let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000 != 0;
            let (l, r) = (down(VK_LBUTTON), down(VK_RBUTTON));
            let mut b = buffers.lock().unwrap_or_else(|e| e.into_inner());
            let kind_changed = b.moves.last().map(|m| m.3 != kind).unwrap_or(true);
            if (p.x, p.y) != last_pos || kind_changed {
                b.moves.push((now, x, y, kind));
                last_pos = (p.x, p.y);
            }
            if l != left {
                left = l;
                b.clicks.push((now, x, y, Button::Left, l));
                if l {
                    if let Some(tx) = live_tx.as_ref() {
                        let _ = tx.try_send(LiveInputEvent::Click { at: now, x, y, button: Button::Left });
                    }
                }
            }
            if r != right {
                right = r;
                b.clicks.push((now, x, y, Button::Right, r));
                if r {
                    if let Some(tx) = live_tx.as_ref() {
                        let _ = tx.try_send(LiveInputEvent::Click { at: now, x, y, button: Button::Right });
                    }
                }
            }
        }
        // while typing, follow the text caret (~16 Hz)
        if tick % 7 == 0 {
            let typing = buffers.lock().unwrap_or_else(|e| e.into_inner()).keys.last().map(|k| now.duration_since(k.0) < Duration::from_secs(2)).unwrap_or(false);
            if typing {
                if let Some((x, y, w, h)) = caret() {
                    let (lx, ly) = display.to_logical(x, y);
                    buffers.lock().unwrap_or_else(|e| e.into_inner()).carets.push((now, lx, ly, w / display.scale, h / display.scale));
                }
            }
        }
        tick = tick.wrapping_add(1);
        thread::sleep(Duration::from_millis(8));
    }
}

impl InputTracker {
    /// Start logging; positions are mapped through `display`'s coordinate space.
    #[allow(dead_code)]
    pub fn start(display: Display) -> Self {
        Self::start_with_live(display, None)
    }

    /// Start logging and optionally forward live events without blocking.
    pub fn start_with_live(display: Display, live_tx: Option<SyncSender<LiveInputEvent>>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let buffers = Arc::new(Mutex::new(Buffers::default()));
        *HOOK_TARGET.lock().unwrap_or_else(|e| e.into_inner()) = Some(buffers.clone());
        *LIVE_TARGET.lock().unwrap_or_else(|e| e.into_inner()) = live_tx.clone();
        let (s, b) = (stop.clone(), buffers.clone());
        let poll = thread::Builder::new()
            .name("screencraft-input".into())
            .spawn(move || poll_loop(s, b, display, live_tx))
            .ok();
        let (tx, rx) = std::sync::mpsc::channel();
        let hook = thread::Builder::new()
            .name("screencraft-keys".into())
            .spawn(move || hook_loop(tx))
            .ok()
            .and_then(|h| rx.recv_timeout(Duration::from_secs(2)).ok().map(|tid| (h, tid)));
        Self { stop, buffers, poll, hook }
    }

    /// Stop logging and convert the log to times relative to `zero`.
    pub fn finish(mut self, zero: Instant, bounds: Rect) -> InputLog {
        self.stop.store(true, Ordering::SeqCst);
        if let Some((h, tid)) = self.hook.take() {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            let _ = h.join();
        }
        if let Some(t) = self.poll.take() {
            let _ = t.join();
        }
        *HOOK_TARGET.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *LIVE_TARGET.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let buf = std::mem::take(&mut *self.buffers.lock().unwrap_or_else(|e| e.into_inner()));
        let rel = |at: Instant| at.saturating_duration_since(zero).as_secs_f64() * 1000.0;
        InputLog {
            bounds,
            moves: buf.moves.iter().map(|m| MoveEvent { t: rel(m.0), x: m.1, y: m.2, cursor: m.3 }).collect(),
            clicks: buf.clicks.iter().map(|c| ClickEvent { t: rel(c.0), x: c.1, y: c.2, button: c.3, down: c.4 }).collect(),
            keys: buf.keys.iter().map(|k| KeyEvent { t: rel(k.0), key: k.1.to_string(), down: true, mods: k.2, label: k.3.clone() }).collect(),
            carets: buf.carets.iter().map(|c| CaretEvent { t: rel(c.0), x: c.1, y: c.2, w: c.3, h: c.4 }).collect(),
        }
    }
}
