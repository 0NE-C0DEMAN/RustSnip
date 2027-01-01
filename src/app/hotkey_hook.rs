//! Global low-level keyboard chord hook for `Win+Alt` snip and `Win+Alt+Space`
//! instant fullscreen capture. Pure state machine (`ChordState`) is fully unit-tested
//! and the Win32 `WH_KEYBOARD_LL` wrapper never blocks input: it posts custom messages
//! to the tray window and returns in microseconds.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{mpsc, Mutex};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;

extern "system" {
    fn GetTickCount64() -> u64;
}
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_LMENU, VK_LWIN, VK_RMENU, VK_RWIN, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, IsWindow, PeekMessageW, PostMessageW,
    PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, PM_NOREMOVE, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
    WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_USER,
};

pub const WM_HOTKEY_CHORD_SNIP: u32 = WM_USER + 50;
pub const WM_HOTKEY_CHORD_FULLSCREEN: u32 = WM_USER + 51;
pub const WM_INSTANT_FULLSCREEN: u32 = WM_HOTKEY_CHORD_FULLSCREEN;

/// Unassigned virtual key used to mask the Windows Start Menu gesture.
const VK_NONE: u16 = 0xFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordAction {
    Snip,
    Fullscreen,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChordDecision {
    /// Consume the original key event (return `LRESULT(1)` from the hook).
    pub consume: bool,
    pub action: Option<ChordAction>,
    /// Inject the harmless unassigned key event to suppress Start Menu / menu focus flash.
    pub inject_none: bool,
}

fn is_win_key(vk: u32) -> bool {
    vk == VK_LWIN.0 as u32 || vk == VK_RWIN.0 as u32
}

fn is_alt_key(vk: u32) -> bool {
    vk == VK_LMENU.0 as u32 || vk == VK_RMENU.0 as u32
}

/// Minimum idle time before a physically-up modifier is considered stale and self-healed.
/// Prevents `GetAsyncKeyState` lag during rapid `Win -> Alt` presses from cancelling chords.
pub const STALE_MODIFIER_TIMEOUT_MS: u64 = 2500;

/// Pure, allocation-free chord state machine.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ChordState {
    win_down: bool,
    alt_down: bool,
    chord_held: bool,
    other_key: bool,
    consumed: bool,
    space_down: bool,
    /// Sticky across chord resets: `Space` was consumed as part of a fullscreen
    /// chord and its matching keyup has not arrived yet.
    space_consumed: bool,
    /// Independent monotonic press timestamps (`GetTickCount64`) so unrelated typing
    /// keys never keep a swallowed modifier alive forever.
    win_down_ms: Option<u64>,
    alt_down_ms: Option<u64>,
}

const EMPTY_CHORD: ChordState = ChordState {
    win_down: false,
    alt_down: false,
    chord_held: false,
    other_key: false,
    consumed: false,
    space_down: false,
    space_consumed: false,
    win_down_ms: None,
    alt_down_ms: None,
};

impl ChordState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets the chord while keeping the sticky Space-consumed latch so an
    /// unmatched Space keyup is still swallowed even after Win/Alt release.
    pub fn reset(&mut self) {
        let sticky_space = self.space_consumed;
        *self = EMPTY_CHORD;
        self.space_consumed = sticky_space;
    }

    /// Hard reset used on hook install/drop.
    pub fn clear_all(&mut self) {
        *self = EMPTY_CHORD;
    }

    /// Reconciles stale modifier flags independently once a modifier's own press timestamp
    /// exceeds `STALE_MODIFIER_TIMEOUT_MS` AND Windows confirms the physical key is up
    /// (e.g. swallowed key-up from UAC or Win+L). Unrelated typing keys do NOT reset the clock,
    /// and rapid human `Win -> Alt` taps never get wiped by lagging `GetAsyncKeyState`.
    pub fn reconcile_modifiers_at(
        &mut self,
        vk: u32,
        phys_win_down: bool,
        phys_alt_down: bool,
        now_ms: u64,
    ) {
        if self.win_down && !phys_win_down && !is_win_key(vk) {
            let win_age = self
                .win_down_ms
                .map(|t| now_ms.saturating_sub(t))
                .unwrap_or(STALE_MODIFIER_TIMEOUT_MS);
            if win_age >= STALE_MODIFIER_TIMEOUT_MS {
                self.win_down = false;
                self.win_down_ms = None;
                if !self.alt_down {
                    self.reset();
                }
            }
        }
        if self.alt_down && !phys_alt_down && !is_alt_key(vk) {
            let alt_age = self
                .alt_down_ms
                .map(|t| now_ms.saturating_sub(t))
                .unwrap_or(STALE_MODIFIER_TIMEOUT_MS);
            if alt_age >= STALE_MODIFIER_TIMEOUT_MS {
                self.alt_down = false;
                self.alt_down_ms = None;
                if !self.win_down {
                    self.reset();
                }
            }
        }
    }

    pub fn reconcile_modifiers(&mut self, vk: u32, phys_win_down: bool, phys_alt_down: bool) {
        let base = self.win_down_ms.max(self.alt_down_ms).unwrap_or(0);
        let now_ms = base.saturating_add(STALE_MODIFIER_TIMEOUT_MS);
        self.reconcile_modifiers_at(vk, phys_win_down, phys_alt_down, now_ms);
    }

    pub fn on_key_down_at(&mut self, vk: u32, now_ms: u64) -> ChordDecision {
        if is_win_key(vk) && !self.win_down {
            self.win_down_ms = Some(now_ms);
        } else if is_alt_key(vk) && !self.alt_down {
            self.alt_down_ms = Some(now_ms);
        }
        self.on_key_down(vk)
    }

    pub fn on_key_up_at(&mut self, vk: u32, _now_ms: u64) -> ChordDecision {
        if is_win_key(vk) {
            self.win_down_ms = None;
        } else if is_alt_key(vk) {
            self.alt_down_ms = None;
        }
        self.on_key_up(vk)
    }

    pub fn on_key_down(&mut self, vk: u32) -> ChordDecision {
        let mut dec = ChordDecision::default();
        if is_win_key(vk) {
            if self.win_down {
                return dec; // key-repeat
            }
            self.win_down = true;
            if self.alt_down {
                self.chord_held = true;
            }
            return dec;
        }
        if is_alt_key(vk) {
            if self.alt_down {
                return dec; // key-repeat
            }
            self.alt_down = true;
            if self.win_down {
                self.chord_held = true;
            }
            return dec;
        }
        if vk == VK_SPACE.0 as u32 && self.win_down && self.alt_down && !self.other_key {
            dec.consume = true;
            self.consumed = true;
            self.chord_held = true;
            if !self.space_down && !self.space_consumed {
                self.space_down = true;
                self.space_consumed = true;
                dec.action = Some(ChordAction::Fullscreen);
                dec.inject_none = true;
            }
            return dec;
        }
        if self.win_down || self.alt_down || self.chord_held {
            self.other_key = true;
        }
        dec
    }

    pub fn on_key_up(&mut self, vk: u32) -> ChordDecision {
        let mut dec = ChordDecision::default();
        if vk == VK_SPACE.0 as u32 && (self.space_down || self.space_consumed) {
            self.space_down = false;
            self.space_consumed = false;
            dec.consume = true;
            return dec;
        }
        if is_win_key(vk) {
            if !self.win_down {
                return dec;
            }
            self.win_down = false;
            self.maybe_fire_on_release(&mut dec);
            return dec;
        }
        if is_alt_key(vk) {
            if !self.alt_down {
                return dec;
            }
            self.alt_down = false;
            self.maybe_fire_on_release(&mut dec);
            return dec;
        }
        dec
    }

    fn maybe_fire_on_release(&mut self, dec: &mut ChordDecision) {
        if self.win_down || self.alt_down {
            return; // the other half of the chord is still held
        }
        if self.chord_held && !self.other_key && !self.consumed {
            dec.action = Some(ChordAction::Snip);
            dec.inject_none = true;
        }
        self.reset();
    }
}

static HOOK_TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static HOOK_STATE: Mutex<ChordState> = Mutex::new(EMPTY_CHORD);

/// Installs the process-wide `WH_KEYBOARD_LL` chord hook. The hook lives on its own
/// dedicated message-pump thread so the tray UI thread's heavy work (PNG encode,
/// clipboard retries, OCR, rasterization) can never starve hook callbacks and trip
/// Windows' `LowLevelHooksTimeout` silent removal. Drop unhooks and joins the thread.
pub struct HotkeyHook {
    thread_id: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

impl HotkeyHook {
    pub fn install(tray_hwnd: HWND) -> Result<Self, String> {
        if tray_hwnd.0 == 0 || !unsafe { IsWindow(tray_hwnd).as_bool() } {
            return Err("HotkeyHook requires a valid tray HWND".into());
        }
        HOOK_TARGET_HWND.store(tray_hwnd.0, Ordering::SeqCst);
        if let Ok(mut st) = HOOK_STATE.lock() {
            st.clear_all();
        }
        let (tx, rx) = mpsc::channel::<Result<u32, String>>();
        let spawn_res = std::thread::Builder::new()
            .name("rustsnip-hotkey-hook".into())
            .spawn(move || unsafe {
                let hinstance: HINSTANCE = match GetModuleHandleW(None) {
                    Ok(h) => h.into(),
                    Err(e) => {
                        let _ = tx.send(Err(format!("GetModuleHandleW failed: {e}")));
                        return;
                    }
                };
                let hook = match SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(keyboard_hook_proc),
                    hinstance,
                    0,
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = tx.send(Err(format!("SetWindowsHookExW(WH_KEYBOARD_LL) failed: {e}")));
                        return;
                    }
                };
                // Force this thread's message queue to exist BEFORE signaling readiness,
                // so Drop's PostThreadMessageW(WM_QUIT) can never fail or deadlock.
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                let _ = tx.send(Ok(GetCurrentThreadId()));
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(hook);
            });
        let join = match spawn_res {
            Ok(j) => j,
            Err(e) => {
                HOOK_TARGET_HWND.store(0, Ordering::SeqCst);
                return Err(format!("failed to spawn hotkey hook thread: {e}"));
            }
        };

        let ready = match rx.recv() {
            Ok(r) => r,
            Err(_) => {
                HOOK_TARGET_HWND.store(0, Ordering::SeqCst);
                let _ = join.join();
                return Err("hotkey hook thread exited before installing".to_string());
            }
        };
        match ready {
            Ok(thread_id) => Ok(Self {
                thread_id,
                join: Some(join),
            }),
            Err(e) => {
                let _ = join.join();
                HOOK_TARGET_HWND.store(0, Ordering::SeqCst);
                Err(e)
            }
        }
    }
}

impl Drop for HotkeyHook {
    fn drop(&mut self) {
        HOOK_TARGET_HWND.store(0, Ordering::SeqCst);
        if let Ok(mut st) = HOOK_STATE.lock() {
            st.clear_all();
        }
        let mut posted = false;
        for _ in 0..50 {
            if unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
                posted = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let _ = posted;
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Sends a harmless masked (unassigned `0xFF`) synthetic key tap so Windows does not
/// open the Start Menu or focus the active window's menu bar on Win/Alt release.
fn inject_suppress_start_menu() {
    let make_input = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(VK_NONE),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        make_input(KEYBD_EVENT_FLAGS(0)),
        make_input(KEYEVENTF_KEYUP),
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

unsafe extern "system" fn keyboard_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0;
        if !injected {
            let vk = kb.vkCode;
            let msg = wparam.0 as u32;
            let now_ms = GetTickCount64();
            let phys_win = (GetAsyncKeyState(VK_LWIN.0 as i32) as u16 & 0x8000) != 0
                || (GetAsyncKeyState(VK_RWIN.0 as i32) as u16 & 0x8000) != 0;
            let phys_alt = (GetAsyncKeyState(VK_LMENU.0 as i32) as u16 & 0x8000) != 0
                || (GetAsyncKeyState(VK_RMENU.0 as i32) as u16 & 0x8000) != 0;
            let decision = match msg {
                WM_KEYDOWN | WM_SYSKEYDOWN => HOOK_STATE.lock().ok().map(|mut st| {
                    st.reconcile_modifiers_at(vk, phys_win, phys_alt, now_ms);
                    st.on_key_down_at(vk, now_ms)
                }),
                WM_KEYUP | WM_SYSKEYUP => HOOK_STATE.lock().ok().map(|mut st| {
                    st.reconcile_modifiers_at(vk, phys_win, phys_alt, now_ms);
                    st.on_key_up_at(vk, now_ms)
                }),
                _ => None,
            };
            if let Some(dec) = decision {
                if dec.inject_none {
                    inject_suppress_start_menu();
                }
                if let Some(action) = dec.action {
                    let hwnd = HWND(HOOK_TARGET_HWND.load(Ordering::SeqCst));
                    if hwnd.0 != 0 {
                        let message = match action {
                            ChordAction::Snip => WM_HOTKEY_CHORD_SNIP,
                            ChordAction::Fullscreen => WM_HOTKEY_CHORD_FULLSCREEN,
                        };
                        let _ = PostMessageW(hwnd, message, WPARAM(0), LPARAM(0));
                    }
                }
                if dec.consume {
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VK_R: u32 = 0x52;
    const VK_G: u32 = 0x47;
    const VK_D: u32 = 0x44;
    const VK_S: u32 = 0x53;
    const VK_SHIFT_L: u32 = 0xA0;
    const VK_TAB: u32 = 0x09;
    const WIN_L: u32 = VK_LWIN.0 as u32;
    const WIN_R: u32 = VK_RWIN.0 as u32;
    const ALT_L: u32 = VK_LMENU.0 as u32;
    const ALT_R: u32 = VK_RMENU.0 as u32;
    const SPACE: u32 = VK_SPACE.0 as u32;

    fn tap_win_alt() -> ChordDecision {
        let mut st = ChordState::new();
        assert_eq!(st.on_key_down(WIN_L), ChordDecision::default());
        assert_eq!(st.on_key_down(ALT_L), ChordDecision::default());
        let mut fired = ChordDecision::default();
        let d1 = st.on_key_up(WIN_L);
        assert_eq!(d1.action, None);
        let d2 = st.on_key_up(ALT_L);
        if d2.action.is_some() {
            fired = d2;
        }
        fired
    }

    #[test]
    fn rapid_win_alt_chord_fires_even_when_async_key_state_lags_false() {
        let mut st = ChordState::new();
        // Rapid Win down -> Alt down (phys_win lags false at +35ms) -> Win up -> Alt up.
        assert_eq!(st.on_key_down_at(WIN_L, 1_000), ChordDecision::default());
        st.reconcile_modifiers_at(ALT_L, false, false, 1_035);
        assert_eq!(st.on_key_down_at(ALT_L, 1_035), ChordDecision::default());
        st.reconcile_modifiers_at(WIN_L, false, false, 1_090);
        assert_eq!(st.on_key_up_at(WIN_L, 1_090).action, None);
        st.reconcile_modifiers_at(ALT_L, false, false, 1_120);
        let d = st.on_key_up_at(ALT_L, 1_120);
        assert_eq!(d.action, Some(ChordAction::Snip));
        assert!(d.inject_none);
    }

    #[test]
    fn reconcile_modifiers_clears_stale_win_after_timeout_and_swallowed_keyup() {
        let mut st = ChordState::new();
        // Simulate Win keydown whose keyup was swallowed by the OS (e.g. Win+Shift+S or Win+L).
        assert_eq!(st.on_key_down_at(WIN_L, 1_000), ChordDecision::default());
        // After > 2500ms idle with physical Win released, stale win_down clears cleanly.
        st.reconcile_modifiers_at(ALT_L, false, true, 1_000 + STALE_MODIFIER_TIMEOUT_MS + 10);
        assert_eq!(st.on_key_down_at(ALT_L, 4_000), ChordDecision::default());
        assert_eq!(st.on_key_up_at(ALT_L, 4_050).action, None);
        // Subsequent genuine Win+Alt tap works normally.
        assert_eq!(st.on_key_down_at(WIN_L, 5_000), ChordDecision::default());
        assert_eq!(st.on_key_down_at(ALT_L, 5_040), ChordDecision::default());
        assert_eq!(st.on_key_up_at(WIN_L, 5_080).action, None);
        assert_eq!(st.on_key_up_at(ALT_L, 5_110).action, Some(ChordAction::Snip));
    }

    #[test]
    fn reconcile_modifiers_preserves_physically_held_win_after_timeout() {
        let mut st = ChordState::new();
        assert_eq!(st.on_key_down_at(WIN_L, 1_000), ChordDecision::default());
        st.reconcile_modifiers_at(ALT_L, true, true, 1_000 + STALE_MODIFIER_TIMEOUT_MS + 500);
        assert_eq!(st.on_key_down_at(ALT_L, 4_000), ChordDecision::default());
        assert_eq!(st.on_key_up_at(WIN_L, 4_050).action, None);
        assert_eq!(st.on_key_up_at(ALT_L, 4_100).action, Some(ChordAction::Snip));
    }

    #[test]
    fn stale_win_self_heals_during_continuous_typing_and_does_not_hijack_alt_space() {
        let mut st = ChordState::new();
        // Win key-down arrives at t=1000, key-up is swallowed by OS.
        assert_eq!(st.on_key_down_at(WIN_L, 1_000), ChordDecision::default());
        // User types normal keys every 500ms; clock must NOT reset win_down_ms.
        for step in 1..=6u64 {
            let t = 1_000 + step * 500;
            st.reconcile_modifiers_at(VK_R, false, false, t);
            let _ = st.on_key_down_at(VK_R, t);
            let _ = st.on_key_up_at(VK_R, t + 40);
        }
        // At t=4100 (>2500ms since win_down_ms=1000), Alt+Space must pass through cleanly.
        st.reconcile_modifiers_at(ALT_L, false, true, 4_100);
        assert_eq!(st.on_key_down_at(ALT_L, 4_100), ChordDecision::default());
        let sp = st.on_key_down_at(SPACE, 4_150);
        assert_eq!(sp.action, None);
        assert!(!sp.consume);
    }

    #[test]
    fn win_alt_other_key_then_space_does_not_fire_fullscreen() {
        let mut st = ChordState::new();
        let _ = st.on_key_down_at(WIN_L, 1_000);
        let _ = st.on_key_down_at(ALT_L, 1_020);
        let _ = st.on_key_down_at(VK_D, 1_040);
        let _ = st.on_key_up_at(VK_D, 1_060);
        let sp = st.on_key_down_at(SPACE, 1_080);
        assert_eq!(sp.action, None);
        assert!(!sp.consume);
    }

    #[test]
    fn win_alt_tap_and_release_triggers_snip_with_suppression() {
        let d = tap_win_alt();
        assert_eq!(d.action, Some(ChordAction::Snip));
        assert!(d.inject_none);
        assert!(!d.consume);
    }

    #[test]
    fn win_alt_release_order_both_ways_triggers_once() {
        for (first, second) in [(ALT_L, WIN_L), (WIN_L, ALT_L)] {
            let mut st = ChordState::new();
            let _ = st.on_key_down(WIN_R);
            let _ = st.on_key_down(ALT_R);
            let _ = st.on_key_up(first);
            let d = st.on_key_up(second);
            assert_eq!(d.action, Some(ChordAction::Snip));
            // Subsequent stray keyups must not double fire.
            assert_eq!(st.on_key_up(second).action, None);
        }
    }

    #[test]
    fn win_alt_space_triggers_fullscreen_consumes_space_and_suppresses_snip() {
        let mut st = ChordState::new();
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(ALT_L);
        let d = st.on_key_down(SPACE);
        assert_eq!(d.action, Some(ChordAction::Fullscreen));
        assert!(d.consume);
        assert!(d.inject_none);
        // Space keyup is consumed too.
        let up_space = st.on_key_up(SPACE);
        assert!(up_space.consume);
        assert_eq!(up_space.action, None);
        // Releasing Win+Alt must NOT fire snip.
        let _ = st.on_key_up(WIN_L);
        let d2 = st.on_key_up(ALT_L);
        assert_eq!(d2.action, None);
    }

    #[test]
    fn win_alt_space_key_repeat_does_not_double_fire() {
        let mut st = ChordState::new();
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(ALT_L);
        let first = st.on_key_down(SPACE);
        assert_eq!(first.action, Some(ChordAction::Fullscreen));
        for _ in 0..5 {
            let rep = st.on_key_down(SPACE);
            assert_eq!(rep.action, None);
            assert!(rep.consume);
        }
        let _ = st.on_key_up(SPACE);
        let _ = st.on_key_up(WIN_L);
        assert_eq!(st.on_key_up(ALT_L).action, None);
    }

    #[test]
    fn win_alt_r_g_d_pass_through_without_firing_snip() {
        for other in [VK_R, VK_G, VK_D] {
            let mut st = ChordState::new();
            let _ = st.on_key_down(WIN_L);
            let _ = st.on_key_down(ALT_L);
            let dk = st.on_key_down(other);
            assert!(!dk.consume);
            assert_eq!(dk.action, None);
            let _ = st.on_key_up(other);
            let _ = st.on_key_up(WIN_L);
            let du = st.on_key_up(ALT_L);
            assert_eq!(du.action, None, "Win+Alt+{other:#x} must not trigger snip");
            assert!(!du.consume);
        }
    }

    #[test]
    fn plain_win_tap_and_alt_tab_pass_through() {
        let mut st = ChordState::new();
        assert_eq!(st.on_key_down(WIN_L).action, None);
        assert_eq!(st.on_key_up(WIN_L).action, None);

        let mut st = ChordState::new();
        assert_eq!(st.on_key_down(ALT_L).action, None);
        let tab = st.on_key_down(VK_TAB);
        assert_eq!(tab.action, None);
        assert!(!tab.consume);
        let _ = st.on_key_up(VK_TAB);
        assert_eq!(st.on_key_up(ALT_L).action, None);

        // Alt+Space (window menu) passes through untouched.
        let mut st = ChordState::new();
        let _ = st.on_key_down(ALT_L);
        let d = st.on_key_down(SPACE);
        assert!(!d.consume);
        assert_eq!(d.action, None);
    }

    #[test]
    fn win_shift_s_passes_through_untouched() {
        let mut st = ChordState::new();
        let _ = st.on_key_down(WIN_L);
        let shift = st.on_key_down(VK_SHIFT_L);
        assert!(!shift.consume);
        let s = st.on_key_down(VK_S);
        assert!(!s.consume);
        assert_eq!(s.action, None);
        let _ = st.on_key_up(VK_S);
        let _ = st.on_key_up(VK_SHIFT_L);
        assert_eq!(st.on_key_up(WIN_L).action, None);
    }

    #[test]
    fn key_repeat_on_held_win_and_alt_does_not_double_fire() {
        let mut st = ChordState::new();
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(ALT_L);
        let _ = st.on_key_down(ALT_L);
        let _ = st.on_key_up(ALT_L);
        let d = st.on_key_up(WIN_L);
        assert_eq!(d.action, Some(ChordAction::Snip));
        // Extra keyups after reset are inert.
        assert_eq!(st.on_key_up(WIN_L).action, None);
        assert_eq!(st.on_key_up(ALT_L).action, None);
    }

    #[test]
    fn hook_rejects_invalid_window_handle() {
        assert!(HotkeyHook::install(HWND(1)).is_err());
    }

    #[test]
    fn hook_installs_and_drops_cleanly_against_real_window() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
        };
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("RustSnipHookTest"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                None,
                None,
            )
        };
        if hwnd.0 == 0 {
            return; // headless environment: nothing to verify
        }
        let hook = HotkeyHook::install(hwnd).expect("install hotkey hook");
        drop(hook); // bounded teardown: queue exists, WM_QUIT posted, thread joined
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn win_tab_passes_through_untouched() {
        let mut st = ChordState::new();
        let _ = st.on_key_down(WIN_L);
        let tab = st.on_key_down(VK_TAB);
        assert!(!tab.consume);
        assert_eq!(tab.action, None);
        let _ = st.on_key_up(VK_TAB);
        let up = st.on_key_up(WIN_L);
        assert_eq!(up.action, None);
        assert!(!up.consume);
    }

    #[test]
    fn releasing_win_alt_before_space_still_consumes_space_keyup() {
        let mut st = ChordState::new();
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(ALT_L);
        let fire = st.on_key_down(SPACE);
        assert_eq!(fire.action, Some(ChordAction::Fullscreen));
        // Release chord first, Space keyup arrives afterwards.
        let _ = st.on_key_up(WIN_L);
        let _ = st.on_key_up(ALT_L);
        let space_up = st.on_key_up(SPACE);
        assert!(space_up.consume, "Space keyup must stay consumed");
        assert_eq!(space_up.action, None);
        // After the keyup the latch is clear and a fresh chord works.
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(ALT_L);
        let _ = st.on_key_up(ALT_L);
        assert_eq!(st.on_key_up(WIN_L).action, Some(ChordAction::Snip));
    }

    #[test]
    fn re_tapping_win_alt_while_space_held_does_not_refire_fullscreen() {
        let mut st = ChordState::new();
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(ALT_L);
        assert_eq!(st.on_key_down(SPACE).action, Some(ChordAction::Fullscreen));
        let _ = st.on_key_up(WIN_L);
        let _ = st.on_key_up(ALT_L);
        // New chord while Space is still physically held (auto-repeat keydown).
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(ALT_L);
        let repeat = st.on_key_down(SPACE);
        assert!(repeat.consume);
        assert_eq!(repeat.action, None);
        let _ = st.on_key_up(SPACE);
        let _ = st.on_key_up(ALT_L);
        assert_eq!(st.on_key_up(WIN_L).action, None);
    }

    #[test]
    fn win_alt_then_other_key_suppresses_snip_even_after_key_release() {
        let mut st = ChordState::new();
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(ALT_L);
        let _ = st.on_key_down(VK_D);
        let _ = st.on_key_up(VK_D);
        let _ = st.on_key_up(WIN_L);
        assert_eq!(st.on_key_up(ALT_L).action, None);
    }

    #[test]
    fn fullscreen_then_extra_keys_still_no_snip_and_state_resets() {
        let mut st = ChordState::new();
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(ALT_L);
        let _ = st.on_key_down(SPACE);
        let _ = st.on_key_down(VK_G);
        let _ = st.on_key_up(VK_G);
        let _ = st.on_key_up(SPACE);
        let _ = st.on_key_up(WIN_L);
        assert_eq!(st.on_key_up(ALT_L).action, None);
        // Fresh chord after reset works again.
        let _ = st.on_key_down(WIN_L);
        let _ = st.on_key_down(ALT_L);
        let _ = st.on_key_up(ALT_L);
        assert_eq!(st.on_key_up(WIN_L).action, Some(ChordAction::Snip));
    }
}
