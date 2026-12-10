//! Nonactivating window picker anchored to a running app's dock icon.

#[path = "window_previews/layout.rs"]
mod layout;

use super::{State, StateCell, TIP_MS, WINDOWS_HIDE_MS, WINDOWS_HIDE_TIMER, WINDOWS_TIMER, logic, render};
use crate::commands::open_windows::{self, Window};
use crate::theme::Palette;
use layout::{contain, pixels};
use std::mem::size_of;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::{Dwm::*, Gdi::*};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Result;

pub(super) use layout::Layout;

const PREWARM_LEAD_MS: u32 = 200;
const PREWARM_GRACE_MS: u32 = 100;
const PREWARM_RETRY_MS: u32 = 16;

#[derive(Debug, PartialEq, Eq)]
enum HoverChange {
    Keep,
    Hide,
    Open(usize, u32),
    Retarget(usize),
}

fn hover_change(current: Option<usize>, next: Option<usize>, shown: bool, live: bool) -> HoverChange {
    match next {
        _ if current == next && (next.is_some() || !shown) => HoverChange::Keep,
        None => HoverChange::Hide,
        Some(slot) if current.is_some() && shown && live => HoverChange::Retarget(slot),
        Some(slot) => HoverChange::Open(slot, if shown { 0 } else { TIP_MS }),
    }
}

struct Opening {
    show_at: Instant,
}

impl Opening {
    fn new(now: Instant, delay: u32) -> Self {
        Self {
            show_at: now + Duration::from_millis(u64::from(delay)),
        }
    }

    fn timer_delay(&self, now: Instant, ready: bool) -> Option<u32> {
        if now < self.show_at {
            return Some(self.show_at.duration_since(now).as_millis().max(1) as u32);
        }
        let deadline = self.show_at + Duration::from_millis(u64::from(PREWARM_GRACE_MS));
        (!ready && now < deadline).then_some(PREWARM_RETRY_MS)
    }
}

pub(super) struct Entry {
    target: isize,
    pub title: String,
    thumbnail: Option<Thumbnail>,
}

impl Entry {
    pub fn has_thumbnail(&self) -> bool {
        self.thumbnail.is_some()
    }
}

/// DWM owns the images. Each registration is released when it goes off the page.
struct Thumbnail(isize);

impl Thumbnail {
    fn register(destination: HWND, source: HWND, area: RECT) -> Option<Self> {
        unsafe {
            let thumbnail = Self(DwmRegisterThumbnail(destination, source).ok()?);
            let size = DwmQueryThumbnailSourceSize(thumbnail.0).ok()?;
            let destination = contain(area, size)?;
            DwmUpdateThumbnailProperties(
                thumbnail.0,
                &DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                    rcDestination: destination,
                    opacity: 255,
                    fVisible: true.into(),
                    ..Default::default()
                },
            )
            .ok()?;
            Some(thumbnail)
        }
    }
}

impl Drop for Thumbnail {
    fn drop(&mut self) {
        let _ = unsafe { DwmUnregisterThumbnail(self.0) };
    }
}

pub(super) struct Previews {
    pub hwnd: HWND,
    pub slot: Option<usize>,
    opening: Option<Opening>,
    rect: Option<RECT>,
    renderer: render::Renderer,
    entries: Vec<Entry>,
    layout: Option<Layout>,
    first: usize,
    hover: Option<usize>,
    name_hook: HWINEVENTHOOK,
}

impl Previews {
    pub fn new() -> Result<Self> {
        Ok(Self {
            hwnd: HWND::default(),
            slot: None,
            opening: None,
            rect: None,
            renderer: render::Renderer::new()?,
            entries: Vec::new(),
            layout: None,
            first: 0,
            hover: None,
            name_hook: HWINEVENTHOOK::default(),
        })
    }

    fn clear(&mut self) {
        self.unhook();
        self.slot = None;
        self.opening = None;
        self.rect = None;
        self.entries.clear();
        self.layout = None;
        self.first = 0;
        self.hover = None;
    }

    pub(super) fn update_glass_clip(&self, dpi: u32, palette: &Palette) {
        let clip = self.rect.filter(|_| palette.glass.is_some()).map(|rect| {
            (
                [rect.right - rect.left, rect.bottom - rect.top],
                dpi,
                render::BACKGROUND_RADIUS,
            )
        });
        crate::glass::set_window_clip(self.hwnd, clip);
    }

    fn unhook(&mut self) {
        if !self.name_hook.is_invalid() {
            let _ = unsafe { UnhookWinEvent(self.name_hook) };
            self.name_hook = HWINEVENTHOOK::default();
        }
    }

    fn end(&self, layout: &Layout) -> usize {
        (self.first + layout.capacity).min(self.entries.len())
    }

    fn update_thumbnails(&mut self, scale: f32) {
        for entry in &mut self.entries {
            entry.thumbnail = None;
        }
        let Some(layout) = &self.layout else { return };
        let end = self.end(layout);
        for (index, entry) in self.entries[self.first..end].iter_mut().enumerate() {
            if let Some(area) = layout.thumbnail(index) {
                entry.thumbnail = Thumbnail::register(self.hwnd, HWND(entry.target as _), pixels(area, scale));
            }
        }
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    fn scroll(&mut self, forward: bool, scale: f32) {
        let Some(layout) = self.layout.as_ref().filter(|layout| layout.paged) else {
            return;
        };
        let first = if forward && self.end(layout) < self.entries.len() {
            self.first + layout.capacity
        } else if !forward {
            self.first.saturating_sub(layout.capacity)
        } else {
            self.first
        };
        if first != self.first {
            self.first = first;
            self.hover = None;
            self.update_thumbnails(scale);
        }
    }

    fn hit(&self, lp: LPARAM, scale: f32) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        let point = POINT {
            x: i32::from(lp.0 as i16),
            y: i32::from((lp.0 >> 16) as i16),
        };
        let index = layout.hit(point, scale, self.end(layout) - self.first)?;
        Some(self.first + index)
    }

    fn paint(&mut self, dpi: u32, palette: &Palette, prepared: bool) -> Result<()> {
        let Some(layout) = &self.layout else { return Ok(()) };
        let end = self.end(layout);
        let page = layout
            .paged
            .then(|| format!("{}–{end} of {} · Scroll for more", self.first + 1, self.entries.len()));
        self.renderer.draw_windows(
            self.hwnd,
            dpi,
            palette,
            render::WindowPreviews {
                layout,
                entries: &self.entries[self.first..end],
                hover: self.hover.map(|index| index - self.first),
                page: page.as_deref(),
                prepared,
            },
        )
    }
}

impl Drop for Previews {
    fn drop(&mut self) {
        self.unhook();
    }
}

fn title(window: &Window, app_name: &str) -> String {
    let text = window.title.trim();
    if text.is_empty() {
        app_name.to_owned()
    } else {
        text.to_owned()
    }
}

impl State {
    pub(super) fn hover_windows(&mut self, slot: Option<usize>) {
        let _ = unsafe { KillTimer(Some(self.hwnd), WINDOWS_HIDE_TIMER) };
        let slot = slot.filter(|&slot| {
            self.can_preview_windows()
                && self.press.is_none()
                && self
                    .item_at(slot)
                    .is_some_and(|item| logic::show_window_list(self.window_list_mode, item.windows.len()))
        });
        let shown = unsafe { IsWindowVisible(self.window_previews.hwnd) }.as_bool();
        let live = self.palette.glass.is_some();
        match hover_change(self.window_previews.slot, slot, shown, live) {
            HoverChange::Keep => {}
            HoverChange::Hide => self.hide_windows(),
            HoverChange::Open(slot, delay) => {
                self.hide_windows();
                self.hide_tip();
                self.window_previews.slot = Some(slot);
                self.window_previews.opening = Some(Opening::new(Instant::now(), delay));
                let lead = if live { PREWARM_LEAD_MS } else { 0 };
                self.arm_windows(delay.saturating_sub(lead));
            }
            HoverChange::Retarget(slot) => {
                if self.place_windows(slot).is_none() {
                    self.hide_windows();
                    return;
                }
                self.window_previews.update_glass_clip(self.dpi, &self.palette);
                if let Err(error) = self.window_previews.paint(self.dpi, &self.palette, false) {
                    eprintln!("Dock window previews: {error}");
                    self.hide_windows();
                    return;
                }
                self.window_previews.update_thumbnails(self.dpi as f32 / 96.0);
                self.prefetch_jump_list();
            }
        }
    }

    fn can_preview_windows(&self) -> bool {
        !self.window_previews_blocked
            && self.visible
            && !self.suspended
            && !self.fullscreen
            && self.revealed
            && self.slide_to <= 0.5
    }

    fn arm_windows(&mut self, delay: u32) {
        if unsafe { SetTimer(Some(self.hwnd), WINDOWS_TIMER, delay, None) } == 0 {
            self.hide_windows();
        }
    }

    pub(super) fn hide_windows(&mut self) {
        let previews = &mut self.window_previews;
        let showing = unsafe { GetWindowLongPtrW(previews.hwnd, GWL_STYLE) } & WS_VISIBLE.0 as isize != 0;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), WINDOWS_TIMER);
            let _ = KillTimer(Some(self.hwnd), WINDOWS_HIDE_TIMER);
            if showing {
                let _ = ShowWindow(previews.hwnd, SW_HIDE);
            }
        }
        if showing || previews.slot.is_some() {
            // A hidden popup may have a capture request without a WM_SHOWWINDOW to cancel it.
            crate::glass::stop(previews.hwnd);
        }
        previews.clear();
    }

    pub(super) fn leave_windows(&mut self) {
        if self.window_previews.slot.is_none() {
            return;
        }
        if !unsafe { IsWindowVisible(self.window_previews.hwnd) }.as_bool() {
            self.hide_windows();
            return;
        }
        unsafe { SetTimer(Some(self.hwnd), WINDOWS_HIDE_TIMER, WINDOWS_HIDE_MS, None) };
    }

    pub(super) fn step_windows(&mut self) {
        let _ = unsafe { KillTimer(Some(self.hwnd), WINDOWS_TIMER) };
        let Some(slot) = self
            .window_previews
            .slot
            .filter(|_| self.window_previews.opening.is_some())
        else {
            return;
        };
        if !self.can_preview_windows() {
            self.hide_windows();
            return;
        }
        let Some(rect) = self.window_previews.rect.or_else(|| self.place_windows(slot)) else {
            self.hide_windows();
            return;
        };
        self.window_previews.update_glass_clip(self.dpi, &self.palette);
        let ready = crate::theme::prepare_glass(
            self.window_previews.hwnd,
            rect,
            self.dpi,
            &self.palette,
            render::BACKGROUND_RADIUS,
        );
        if let Some(delay) = self
            .window_previews
            .opening
            .as_ref()
            .and_then(|opening| opening.timer_delay(Instant::now(), ready))
        {
            self.arm_windows(delay);
            return;
        }
        self.prefetch_jump_list();
        self.show_windows();
    }

    fn place_windows(&mut self, slot: usize) -> Option<RECT> {
        let item = self
            .item_at(slot)
            .filter(|item| logic::show_window_list(self.window_list_mode, item.windows.len()))?;
        let entries: Vec<_> = item
            .windows
            .iter()
            .map(|window| Entry {
                target: window.hwnd,
                title: title(window, &item.app.name),
                thumbnail: None,
            })
            .collect();
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !unsafe { GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool() {
            return None;
        }
        let scale = self.dpi as f32 / 96.0;
        let anchor = self.item_rect(slot);
        let gap = (6.0 * scale).round() as i32;
        let dip = |px| (px as f32 / scale).floor() as i32;
        let available = SIZE {
            cx: dip(info.rcWork.right - info.rcWork.left - 2 * gap),
            cy: dip(anchor.top - info.rcWork.top - 2 * gap),
        };
        let list_width = (logic::LIST_TEXT_MAX + 2.0 * logic::LIST_PAD.0) as i32;
        let layout = Layout::fit(entries.len(), available, list_width)?;
        let width = (layout.width as f32 * scale).round() as i32;
        let height = (layout.height as f32 * scale).round() as i32;
        let left =
            ((anchor.left + anchor.right - width) / 2).clamp(info.rcWork.left + gap, info.rcWork.right - gap - width);
        let top = anchor.top - gap - height;
        let previews = &mut self.window_previews;
        let no_size = previews
            .rect
            .is_some_and(|rect| rect.right - rect.left == width && rect.bottom - rect.top == height);
        let mut client = RECT::default();
        let mut origin = POINT::default();
        unsafe {
            SetWindowPos(
                previews.hwnd,
                None,
                left,
                top,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER | if no_size { SWP_NOSIZE } else { SET_WINDOW_POS_FLAGS(0) },
            )
            .ok()?;
            GetClientRect(previews.hwnd, &mut client).ok()?;
            if !ClientToScreen(previews.hwnd, &mut origin).as_bool() {
                return None;
            }
        }
        // Match the physical client bounds queried by the first glass paint.
        let rect = RECT {
            left: origin.x,
            top: origin.y,
            right: origin.x + client.right,
            bottom: origin.y + client.bottom,
        };
        previews.slot = Some(slot);
        previews.rect = Some(rect);
        previews.entries = entries;
        previews.layout = Some(layout);
        previews.first = 0;
        previews.hover = None;
        Some(rect)
    }

    fn show_windows(&mut self) {
        self.hide_tip();
        let previews = &mut self.window_previews;
        previews.update_thumbnails(self.dpi as f32 / 96.0);
        if let Err(error) = previews.paint(self.dpi, &self.palette, true) {
            eprintln!("Dock window previews: {error}");
            self.hide_windows();
            return;
        }
        let placed = unsafe {
            SetWindowPos(
                previews.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            )
        };
        if placed.is_err() {
            self.hide_windows();
            return;
        }
        previews.opening = None;
        // A Direct2D HWND target may defer presentation while the window is hidden.
        if let Err(error) = previews.paint(self.dpi, &self.palette, false) {
            eprintln!("Dock window previews: {error}");
            self.hide_windows();
            return;
        }
        let _ = unsafe { InvalidateRect(Some(previews.hwnd), None, false) };
        if previews.name_hook.is_invalid() {
            previews.name_hook = unsafe {
                SetWinEventHook(
                    EVENT_OBJECT_NAMECHANGE,
                    EVENT_OBJECT_NAMECHANGE,
                    None,
                    Some(super::window_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
        }
    }

    /// Update titles in place so click targets stay stable when Z-order changes.
    pub(super) fn refresh_window_titles(&mut self) {
        let previews = &mut self.window_previews;
        let Some(slot) = previews.slot.filter(|_| !previews.entries.is_empty()) else {
            return;
        };
        let Some(item) = slot.checked_sub(1).and_then(|i| self.items.get(i + self.scroll)) else {
            self.hide_windows();
            return;
        };
        let mut changed = false;
        for entry in &mut previews.entries {
            let Some(window) = item.windows.iter().find(|window| window.hwnd == entry.target) else {
                self.hide_windows();
                return;
            };
            let text = title(window, &item.app.name);
            if text != entry.title {
                entry.title = text;
                changed = true;
            }
        }
        if changed {
            let _ = unsafe { InvalidateRect(Some(previews.hwnd), None, false) };
        }
    }
}

pub(super) fn message(cell: &StateCell, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Ok(mut state) = cell.try_borrow_mut() else {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    };
    let scale = state.dpi as f32 / 96.0;
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            state.away = 0;
            unsafe {
                let _ = KillTimer(Some(state.hwnd), WINDOWS_HIDE_TIMER);
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                });
            }
            let previews = &mut state.window_previews;
            let hover = previews.hit(lp, scale);
            if previews.hover != hover {
                previews.hover = hover;
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            state.leave_windows();
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = (wp.0 >> 16) as i16;
            if delta != 0 {
                let forward = (msg == WM_MOUSEWHEEL && delta < 0) || (msg == WM_MOUSEHWHEEL && delta > 0);
                state.window_previews.scroll(forward, scale);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let previews = &state.window_previews;
            if let Some(index) = previews.hit(lp, scale) {
                let target = previews.entries[index].target;
                state.hide_windows();
                drop(state);
                let result = if msg == WM_MBUTTONUP {
                    open_windows::close(target)
                } else {
                    open_windows::focus(target)
                };
                if let Err(error) = result {
                    eprintln!("Dock window: {error}");
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let _ = unsafe { BeginPaint(hwnd, &mut paint) };
            let State {
                window_previews,
                palette,
                dpi,
                ..
            } = &mut *state;
            if unsafe { IsWindowVisible(hwnd) }.as_bool()
                && let Err(error) = window_previews.paint(*dpi, palette, false)
            {
                eprintln!("Dock window previews: {error}");
            }
            let _ = unsafe { EndPaint(hwnd, &paint) };
            LRESULT(0)
        }
        WM_CLOSE => {
            state.hide_windows();
            LRESULT(0)
        }
        _ => {
            drop(state);
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;

    #[test]
    fn a_visible_live_preview_retargets_without_opening_again() {
        assert_eq!(hover_change(Some(1), Some(2), true, true), HoverChange::Retarget(2));
        assert_eq!(hover_change(Some(2), Some(2), true, true), HoverChange::Keep);
        assert_eq!(hover_change(Some(2), Some(1), true, true), HoverChange::Retarget(1));
        assert_eq!(hover_change(Some(2), Some(3), true, false), HoverChange::Open(3, 0));
    }

    #[test]
    fn cancellation_clears_a_pending_or_visible_preview() {
        assert_eq!(hover_change(Some(1), None, false, true), HoverChange::Hide);
        assert_eq!(hover_change(Some(1), None, true, true), HoverChange::Hide);
        assert_eq!(hover_change(None, None, true, true), HoverChange::Hide);
        assert_eq!(hover_change(None, None, false, true), HoverChange::Keep);
        assert_eq!(
            hover_change(Some(1), Some(2), false, true),
            HoverChange::Open(2, TIP_MS)
        );
    }

    #[test]
    fn preview_opening_honors_hover_delay_and_bounds_glass_wait() {
        let opened = Instant::now();
        let opening = Opening::new(opened, TIP_MS);
        assert_eq!(opening.timer_delay(opened, false), Some(TIP_MS));
        let prepare = opened + Duration::from_millis(u64::from(TIP_MS - PREWARM_LEAD_MS));
        assert_eq!(opening.timer_delay(prepare, false), Some(PREWARM_LEAD_MS));
        let due = opened + Duration::from_millis(u64::from(TIP_MS));
        assert_eq!(opening.timer_delay(due, true), None);
        assert_eq!(opening.timer_delay(due, false), Some(PREWARM_RETRY_MS));
        let fallback = due + Duration::from_millis(u64::from(PREWARM_GRACE_MS));
        assert_eq!(opening.timer_delay(fallback, false), None);
    }

    struct TestWindow(HWND);

    impl TestWindow {
        fn new(title: windows::core::PCWSTR, visible: bool) -> Self {
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                    w!("STATIC"),
                    title,
                    WS_POPUP,
                    -20_000,
                    -20_000,
                    300,
                    160,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("create a top-level test window");
            if visible {
                let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
            }
            Self(hwnd)
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    #[test]
    #[ignore = "requires Windows DWM and a window station"]
    fn registers_two_live_dwm_thumbnails_and_releases_both() {
        let first = TestWindow::new(w!("Preview source A"), true);
        let second = TestWindow::new(w!("Preview source B"), true);
        let popup = TestWindow::new(w!("Preview destination"), false);
        let left = RECT {
            left: 6,
            top: 24,
            right: 144,
            bottom: 128,
        };
        let right = RECT {
            left: 156,
            top: 24,
            right: 294,
            bottom: 128,
        };
        let a = Thumbnail::register(popup.0, first.0, left).expect("first thumbnail");
        let b = Thumbnail::register(popup.0, second.0, right).expect("second thumbnail");
        assert!(!unsafe { IsWindowVisible(popup.0) }.as_bool());
        let handles = [a.0, b.0];
        assert_ne!(handles[0], handles[1]);
        drop((a, b));
        for handle in handles {
            assert!(unsafe { DwmQueryThumbnailSourceSize(handle) }.is_err());
        }
    }
}
