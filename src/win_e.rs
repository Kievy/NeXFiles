//! Direct Win+E binding for an open NeXFiles window. The shell owns the
//! reserved combination, so RegisterHotKey alone cannot replace it.
use std::cell::Cell;
use std::sync::mpsc;
use windows::Win32::{
    Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const OPEN: u32 = WM_APP + 1;
thread_local! { static HELD: Cell<bool> = const { Cell::new(false) }; }

// Only consume an unmodified Win+E pair, once per physical press.
fn transition(held: bool, down: bool, win: bool, extra: bool) -> (bool, bool) {
    (
        down && (held || (win && !extra)),
        down && !held && win && !extra,
    )
}
unsafe extern "system" fn shortcut(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32 {
            let event = &*(l.0 as *const KBDLLHOOKSTRUCT);
            if event.vkCode == VK_E.0 as u32 && !event.flags.contains(LLKHF_INJECTED) {
                let pressed = |v: VIRTUAL_KEY| GetAsyncKeyState(v.0 as i32) < 0;
                let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                let held = HELD.get();
                let (next, launch) = transition(
                    held,
                    down,
                    pressed(VK_LWIN) || pressed(VK_RWIN),
                    pressed(VK_CONTROL) || pressed(VK_MENU) || pressed(VK_SHIFT),
                );
                if launch
                    && PostThreadMessageW(GetCurrentThreadId(), OPEN, WPARAM(0), LPARAM(0)).is_err()
                {
                    return CallNextHookEx(None, code, w, l);
                }
                HELD.set(next);
                if held || next {
                    return LRESULT(1);
                }
            }
        }
        CallNextHookEx(None, code, w, l)
    }
}

pub struct Binding(u32);
impl Binding {
    pub fn start() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("win-e".into())
            .spawn(move || unsafe {
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                let hook = GetModuleHandleW(None).and_then(|h| {
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(shortcut), Some(HINSTANCE(h.0)), 0)
                });
                let hook = match hook {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = tx.send(Err(e.to_string()));
                        return;
                    }
                };
                if tx.send(Ok(GetCurrentThreadId())).is_ok() {
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        if msg.message == OPEN {
                            let _ = std::process::Command::new(&exe).spawn();
                        } else {
                            DispatchMessageW(&msg);
                        }
                    }
                }
                let _ = UnhookWindowsHookEx(hook);
            })
            .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?.map(Self)
    }
}
impl Drop for Binding {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.0, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

#[test]
fn only_plain_win_e_once() {
    assert_eq!(transition(false, true, false, false), (false, false));
    assert_eq!(transition(false, true, true, true), (false, false));
    assert_eq!(transition(false, true, true, false), (true, true));
    assert_eq!(transition(true, true, true, false), (true, false));
    assert_eq!(transition(true, false, false, false), (false, false));
}
