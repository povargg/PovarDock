//! Read Explorer's desktop order and switch or create desktops.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_CONTROL, VK_D, VK_LCONTROL, VK_LEFT, VK_LWIN, VK_MENU, VK_RIGHT, VK_RWIN, VK_SHIFT,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::commands::open_windows::Target;

pub const STEP_PREVIOUS: usize = 0;
pub const STEP_NEXT: usize = 1;
pub const STEP_NEXT_EXISTING: usize = 2;

const KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Desktops {
    /// The desktop that shows, from 0.
    pub current: usize,
    /// Each desktop's name, or "Desktop n" if the user never named it.
    pub names: Vec<String>,
}

impl Desktops {
    pub fn label(&self) -> String {
        let number = format!("Desktop {}", self.current + 1);
        let name = &self.names[self.current];
        if name == &number {
            number
        } else {
            format!("{number} · {name}")
        }
    }
}

/// Reads the desktops. With one desktop, Explorer may not have written the list yet.
pub fn read() -> Desktops {
    let ids = reg_binary(KEY, w!("VirtualDesktopIDs"));
    let current = reg_binary(KEY, w!("CurrentVirtualDesktop"));
    let (current, count) = position(&ids, &current);
    let names = (0..count)
        .map(|i| {
            ids.as_chunks::<16>()
                .0
                .get(i)
                .and_then(|id| {
                    let sub = HSTRING::from(format!(
                        r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops\Desktops\{}",
                        guid(id)
                    ));
                    reg_string(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), w!("Name"))
                })
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| format!("Desktop {}", i + 1))
        })
        .collect();
    Desktops { current, names }
}

pub fn coordinates() -> (usize, usize) {
    position(
        &reg_binary(KEY, w!("VirtualDesktopIDs")),
        &reg_binary(KEY, w!("CurrentVirtualDesktop")),
    )
}

/// The current desktop's index and the number of desktops, from Explorer's
/// list of 16-byte desktop IDs.
fn position(ids: &[u8], current: &[u8]) -> (usize, usize) {
    let count = (ids.len() / 16).max(1);
    let index = ids
        .as_chunks::<16>()
        .0
        .iter()
        .position(|id| id[..] == *current)
        .unwrap_or(0);
    (index, count)
}

/// A desktop ID as its registry key name, such as `{2EDA9EEE-5A3A-4CC0-...}`.
fn guid(id: &[u8]) -> String {
    let u32le = u32::from_le_bytes([id[0], id[1], id[2], id[3]]);
    let u16le = |i: usize| u16::from_le_bytes([id[i], id[i + 1]]);
    let hex = |range: std::ops::Range<usize>| id[range].iter().map(|b| format!("{b:02X}")).collect::<String>();
    format!(
        "{{{u32le:08X}-{:04X}-{:04X}-{}-{}}}",
        u16le(4),
        u16le(6),
        hex(8..10),
        hex(10..16)
    )
}

/// The patched Windows 11 24H2 and later interface can append all missing
/// desktops without visiting each one along the way.
pub fn select_direct(target: usize) -> bool {
    if !supports_direct_selection() {
        return false;
    }
    match ensure_desktop(target as u32)
        .and_then(|()| winvd::switch_desktop(target as u32).map_err(|error| format!("{error:?}")))
    {
        Ok(()) => true,
        Err(error) => {
            eprintln!("Desktop manager: {error:?}");
            false
        }
    }
}

fn ensure_desktop(target: u32) -> Result<(), String> {
    let describe = |error| format!("{error:?}");
    let mut count = winvd::get_desktop_count().map_err(describe)?;
    while count <= target {
        winvd::create_desktop().map_err(describe)?;
        let actual = winvd::get_desktop_count().map_err(describe)?;
        if actual <= count {
            return Err("Windows did not create the requested desktop.".into());
        }
        count = actual;
    }
    Ok(())
}

/// Move the original foreground window before switching to its destination.
pub fn move_window(target: usize, window: &Target) -> Result<(), String> {
    if !supports_direct_selection() {
        return Err("Moving windows requires Windows 11 build 26100.2605 or newer.".into());
    }
    let hwnd = windows_winvd::Win32::Foundation::HWND(window.hwnd as _);
    let is_current = || window.valid() && winvd::is_window_on_current_desktop(hwnd).unwrap_or(false);
    if !is_current() {
        return Err("The active window is no longer on this desktop.".into());
    }
    if winvd::is_pinned_window(hwnd).unwrap_or(false) || winvd::is_pinned_app(hwnd).unwrap_or(false) {
        return Err("The active window is already visible on every desktop.".into());
    }
    ensure_desktop(target as u32)?;
    if !is_current() {
        return Err("The active window is no longer on this desktop.".into());
    }
    winvd::move_window_to_desktop(target as u32, &hwnd).map_err(|error| format!("{error:?}"))
}

fn supports_direct_selection() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(check_desktop_manager_build)
}

fn check_desktop_manager_build() -> bool {
    // winvd's Explorer interface requires Windows 11 build 26100.2605.
    const WINDOWS_VERSION: PCWSTR = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let build = reg_string(HKEY_LOCAL_MACHINE, WINDOWS_VERSION, w!("CurrentBuildNumber"))
        .and_then(|text| text.parse::<u32>().ok())
        .unwrap_or_default();
    if build != 26100 {
        return build > 26100;
    }
    let mut revision = 0u32;
    let mut size = size_of::<u32>() as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            WINDOWS_VERSION,
            w!("UBR"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut revision).cast()),
            Some(&mut size),
        )
        .is_ok()
    };
    read && revision >= 2605
}

/// Fallback for older Explorer shells. Acknowledgement is read before sending
/// another key so a delayed switch cannot move beyond the user's target.
pub fn send_desktop_key(step: &Step) -> bool {
    let key_to_send = match step {
        Step::Move(false) => VK_LEFT,
        Step::Move(true) => VK_RIGHT,
        Step::Create => VK_D,
        _ => return false,
    };
    let key = |vk: VIRTUAL_KEY, up: bool| {
        let mut flags = if up { KEYEVENTF_KEYUP } else { Default::default() };
        if matches!(vk, VK_LWIN | VK_LEFT | VK_RIGHT) {
            // The Windows and arrow keys are extended keys.
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: flags,
                    dwExtraInfo: crate::win_key::INJECTED_INPUT_TAG,
                    ..Default::default()
                },
            },
        }
    };
    let inputs = [
        key(VK_LCONTROL, false),
        key(VK_LWIN, false),
        key(key_to_send, false),
        key(key_to_send, true),
        key(VK_LWIN, true),
        key(VK_LCONTROL, true),
    ];
    // Fails when an elevated window has the focus; Windows blocks the keys then.
    if unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) } != inputs.len() as u32 {
        eprintln!("Dock desktops: {}", windows::core::Error::from_thread());
        return false;
    }
    true
}

/// Each hop waits for Explorer to acknowledge the previous one in the registry.
pub struct Jump {
    target: usize,
    deadline: Instant,
    pending: Option<((usize, usize), Instant)>,
    direct: bool,
    pub follow: Option<Target>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Wait,
    Move(bool),
    Create,
    Arrived,
    Cancel,
}

impl Jump {
    pub fn new(target: usize, now: Instant, direct: bool) -> Self {
        Self {
            target,
            deadline: now + Duration::from_secs(if direct { 2 } else { 12 }),
            pending: None,
            direct,
            follow: None,
        }
    }

    pub fn retarget(&mut self, target: usize, now: Instant) {
        self.target = target;
        self.deadline = now + Duration::from_secs(12);
        self.direct = false;
        self.follow = None;
    }

    pub fn advance(&mut self, position: (usize, usize), now: Instant, keys_down: bool) -> Step {
        let (current, count) = position;
        if now >= self.deadline {
            return Step::Cancel;
        }
        if let Some((from, expires)) = self.pending {
            if from == position {
                return if now < expires { Step::Wait } else { Step::Cancel };
            }
            self.pending = None;
        }
        if current == self.target && self.target < count {
            return Step::Arrived;
        }
        // An Alt/Shift/Win shortcut can still be physically held when WM_HOTKEY arrives.
        if self.direct || keys_down {
            return Step::Wait;
        }
        self.pending = Some((position, now + Duration::from_millis(1500)));
        if self.target >= count {
            Step::Create
        } else {
            Step::Move(current < self.target)
        }
    }
}

pub fn modifiers_down() -> bool {
    [VK_MENU, VK_CONTROL, VK_SHIFT, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 })
}

fn reg_binary(sub: PCWSTR, value: PCWSTR) -> Vec<u8> {
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(
            HKEY_CURRENT_USER,
            sub,
            value,
            RRF_RT_REG_BINARY,
            None,
            None,
            Some(&mut size),
        )
        .is_err()
        {
            return Vec::new();
        }
        let mut data = vec![0u8; size as usize];
        if RegGetValueW(
            HKEY_CURRENT_USER,
            sub,
            value,
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .is_err()
        {
            return Vec::new();
        }
        data.truncate(size as usize);
        data
    }
}

fn reg_string(root: HKEY, sub: PCWSTR, value: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 256];
    let mut size = size_of_val(&buffer) as u32;
    unsafe {
        RegGetValueW(
            root,
            sub,
            value,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_current_desktop_in_the_list() {
        let a = [1u8; 16];
        let b = [2u8; 16];
        let c = [3u8; 16];
        let ids: Vec<u8> = [a, b, c].concat();
        assert_eq!(position(&ids, &b), (1, 3));
        assert_eq!(position(&ids, &c), (2, 3));
        // An unknown or missing current desktop falls back to the first.
        assert_eq!(position(&ids, &[9u8; 16]), (0, 3));
        // Before the user adds a desktop, Explorer may write no list.
        assert_eq!(position(&[], &[]), (0, 1));
    }

    #[test]
    fn formats_ids_as_registry_key_names() {
        let id = [
            0xEE, 0x9E, 0xDA, 0x2E, 0x3A, 0x5A, 0xC0, 0x4C, 0x8A, 0xBD, 0x84, 0x14, 0xB8, 0x76, 0x5F, 0x35,
        ];
        assert_eq!(guid(&id), "{2EDA9EEE-5A3A-4CC0-8ABD-8414B8765F35}");
    }

    #[test]
    fn jump_waits_for_released_modifiers_and_real_desktop_changes() {
        let now = Instant::now();
        let mut jump = Jump::new(2, now, false);
        assert_eq!(jump.advance((0, 3), now, true), Step::Wait);
        assert_eq!(jump.advance((0, 3), now, false), Step::Move(true));
        assert_eq!(jump.advance((0, 3), now, false), Step::Wait);
        assert_eq!(jump.advance((1, 3), now, false), Step::Move(true));
        assert_eq!(jump.advance((2, 3), now, false), Step::Arrived);
    }

    #[test]
    fn jump_handles_retargeting_missing_desktops_and_refused_switches() {
        let now = Instant::now();
        let mut jump = Jump::new(2, now, false);
        assert_eq!(jump.advance((0, 3), now, false), Step::Move(true));
        jump.retarget(0, now);
        assert_eq!(jump.advance((0, 3), now, false), Step::Wait);
        assert_eq!(jump.advance((1, 3), now, false), Step::Move(false));
        assert_eq!(jump.advance((1, 3), now + Duration::from_secs(2), false), Step::Cancel);
    }

    #[test]
    fn creates_only_the_missing_desktops_and_waits_for_explorer() {
        let now = Instant::now();
        let mut jump = Jump::new(2, now, false);
        assert_eq!(jump.advance((0, 1), now, true), Step::Wait);
        assert_eq!(jump.advance((0, 1), now, false), Step::Create);
        assert_eq!(jump.advance((0, 1), now, false), Step::Wait);
        assert_eq!(jump.advance((1, 2), now, false), Step::Create);
        assert_eq!(jump.advance((2, 3), now, false), Step::Arrived);
    }

    #[test]
    fn waits_for_a_direct_switch_without_sending_shortcuts() {
        let now = Instant::now();
        let mut jump = Jump::new(2, now, true);
        assert_eq!(jump.advance((0, 1), now, false), Step::Wait);
        assert_eq!(jump.advance((0, 3), now, false), Step::Wait);
        assert_eq!(jump.advance((2, 3), now, true), Step::Arrived);
    }

    #[test]
    fn reads_this_machine_without_failing() {
        let desktops = read();
        assert!(desktops.current < desktops.names.len());
        assert!(desktops.names.iter().all(|name| !name.is_empty()));
    }
}
