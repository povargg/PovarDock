//! Owns the live glass capture and sends finished panel pixels to the UI.

use super::{
    capture::Capture,
    optics::{Optics, Parameters},
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL, HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_ACCESS_LOST;
use windows::Win32::Graphics::Gdi::{ClientToScreen, InvalidateRect};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Performance::QueryPerformanceCounter;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, s, w};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const RETRY_DELAY: Duration = Duration::from_secs(3);
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_millis(850);
const RECOVERY_GRACE: Duration = Duration::from_millis(250);
const GEOMETRY_QUIET: Duration = Duration::from_millis(100);
pub(super) const PREPARATION_LIFETIME: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Bounds {
    Client,
    Fixed,
    Preparing(Instant),
}

impl Bounds {
    fn preparation_deadline(self) -> Option<Instant> {
        match self {
            Self::Preparing(until) => Some(until),
            _ => None,
        }
    }

    fn allows_hidden(self, now: Instant) -> bool {
        self.preparation_deadline().is_some_and(|until| now < until)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Request {
    pub monitor: isize,
    pub rect: RECT,
    pub lens: Parameters,
    pub bounds: Bounds,
}

impl Request {
    fn same_scene(self, other: Self) -> bool {
        self.monitor == other.monitor && self.rect == other.rect && self.lens == other.lens
    }
}

pub(super) struct Image {
    pub pixels: [u32; 2],
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Ticket {
    window: isize,
    revision: u64,
    request: Request,
    phase: Phase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Waiting,
    Ready,
    Capturing { since: i64, lease: u64 },
    Fallback,
}

struct Panel {
    revision: u64,
    request: Request,
    phase: Phase,
    image: Option<(u64, Arc<Image>)>,
}

impl Panel {
    fn prepared(&self, request: Request) -> Option<&Arc<Image>> {
        let (revision, image) = self.image.as_ref()?;
        (*revision == self.revision && image.pixels == request.lens.pixels && self.request.same_scene(request))
            .then_some(image)
    }
}

#[derive(Default)]
struct Panels {
    by_window: HashMap<isize, Panel>,
    sequence: u64,
    stopped: bool,
}

impl Panels {
    fn request(&mut self, window: isize, request: Request) -> Ticket {
        if self
            .by_window
            .get(&window)
            .is_none_or(|panel| !panel.request.same_scene(request))
        {
            let (phase, image) = self
                .by_window
                .remove(&window)
                .filter(|panel| panel.request.monitor == request.monitor)
                .map_or((Phase::Waiting, None), |panel| {
                    let image = panel
                        .image
                        .filter(|_| panel.request.lens.native_clip == request.lens.native_clip);
                    (panel.phase, image)
                });
            self.sequence = self.sequence.wrapping_add(1);
            self.by_window.insert(
                window,
                Panel {
                    revision: self.sequence,
                    request,
                    phase,
                    // This image is still safe to show while the same output
                    // and capture exclusion are preparing the new geometry.
                    image,
                },
            );
        }
        let panel = self.by_window.get_mut(&window).unwrap();
        panel.request = request;
        Ticket {
            window,
            revision: panel.revision,
            request,
            phase: panel.phase,
        }
    }

    fn change_phase(&mut self, ticket: Ticket, next: Phase) -> bool {
        let Some(panel) = self
            .by_window
            .get_mut(&ticket.window)
            .filter(|panel| panel.revision == ticket.revision && panel.phase == ticket.phase)
        else {
            return false;
        };
        if panel.phase == next {
            return false;
        }
        panel.phase = next;
        if !matches!(next, Phase::Capturing { .. }) {
            panel.image = None;
        }
        true
    }

    fn publish(&mut self, ticket: Ticket, image: Option<Arc<Image>>) -> bool {
        let Some(panel) = self.by_window.get_mut(&ticket.window).filter(|p| {
            p.revision == ticket.revision && p.phase == ticket.phase && matches!(p.phase, Phase::Capturing { .. })
        }) else {
            return false;
        };
        let changed = image.is_some() || panel.image.is_some();
        panel.image = image.map(|image| (ticket.revision, image));
        changed
    }

    fn remove(&mut self, ticket: Ticket) {
        if self
            .by_window
            .get(&ticket.window)
            .is_some_and(|p| p.revision == ticket.revision)
        {
            self.by_window.remove(&ticket.window);
        }
    }
}

#[derive(Default)]
struct Shared {
    panels: Mutex<Panels>,
    wake: Condvar,
}

struct Service {
    shared: Arc<Shared>,
    exclusions: HashMap<isize, Exclusion>,
    restore_timer: usize,
}

impl Service {
    fn start() -> Option<Self> {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("glass-backdrop".into())
            .spawn(move || run(&worker))
            .ok()?;
        Some(Self {
            shared,
            exclusions: HashMap::new(),
            restore_timer: 0,
        })
    }

    fn restore(&mut self, window: isize) {
        if let Some(exclusion) = self.exclusions.get_mut(&window) {
            exclusion.preparing_until = None;
            if exclusion.restore() {
                self.exclusions.remove(&window);
            } else {
                self.maintain_exclusions();
            }
        }
    }

    fn maintain_exclusions(&mut self) -> bool {
        if self.restore_timer == 0 {
            self.restore_timer = unsafe { SetTimer(None, 0, 100, Some(retry_affinity)) };
        }
        self.restore_timer != 0
    }

    fn set_preparation(&mut self, window: isize, until: Option<Instant>) {
        let Some(exclusion) = self.exclusions.get_mut(&window) else {
            return;
        };
        exclusion.preparing_until = until;
        if until.is_some() && !self.maintain_exclusions() {
            self.restore(window);
            self.shared
                .panels
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .by_window
                .remove(&window);
            self.shared.wake.notify_one();
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if self.restore_timer != 0 {
            let _ = unsafe { KillTimer(None, self.restore_timer) };
        }
        let mut panels = self.shared.panels.lock().unwrap_or_else(|e| e.into_inner());
        panels.stopped = true;
        self.shared.wake.notify_one();
    }
}

thread_local! {
    static SERVICE: RefCell<Option<Service>> = const { RefCell::new(None) };
}

unsafe extern "system" fn retry_affinity(_: HWND, _: u32, timer: usize, _: u32) {
    let _ = SERVICE.try_with(|slot| {
        if let Ok(mut service) = slot.try_borrow_mut()
            && let Some(service) = service.as_mut()
        {
            let now = Instant::now();
            let mut expired = Vec::new();
            service.exclusions.retain(|&window, entry| {
                if entry.preparing_until.is_some_and(|until| now >= until) {
                    entry.preparing_until = None;
                    expired.push(window);
                    return !entry.restore();
                }
                !entry.reported || !entry.restore()
            });
            if !expired.is_empty() {
                let mut panels = service.shared.panels.lock().unwrap_or_else(|e| e.into_inner());
                for window in expired {
                    panels.by_window.remove(&window);
                }
                service.shared.wake.notify_one();
            }
            if !service
                .exclusions
                .values()
                .any(|entry| entry.reported || entry.preparing_until.is_some())
            {
                let _ = unsafe { KillTimer(None, timer) };
                service.restore_timer = 0;
            }
        }
    });
}

pub(super) fn latest(window: HWND, request: Request) -> Option<Arc<Image>> {
    update(window, request, |panel| {
        panel.image.as_ref().map(|(_, image)| Arc::clone(image))
    })
    .flatten()
}

pub(super) fn prepare(window: HWND, request: Request) -> bool {
    update(window, request, |panel| {
        panel.phase == Phase::Fallback || panel.prepared(request).is_some()
    })
    .unwrap_or(false)
}

fn update<R>(window: HWND, request: Request, read: impl FnOnce(&Panel) -> R) -> Option<R> {
    SERVICE.with(|slot| {
        let mut service = slot.try_borrow_mut().ok()?;
        if service.is_none() {
            *service = Service::start();
        }
        let service = service.as_mut()?;
        let key = window.0 as isize;
        let ticket = service
            .shared
            .panels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .request(key, request);
        match ticket.phase {
            Phase::Waiting | Phase::Ready
                if ticket.phase == Phase::Ready
                    || request.bounds.allows_hidden(Instant::now())
                        && !unsafe { IsWindowVisible(window) }.as_bool() =>
            {
                service.restore(key);
                let phase = match service.exclusions.entry(key) {
                    std::collections::hash_map::Entry::Vacant(slot) => match Exclusion::start(window) {
                        Ok(exclusion) => {
                            let since = exclusion.since;
                            slot.insert(exclusion);
                            Phase::Capturing {
                                since,
                                lease: ticket.revision,
                            }
                        }
                        Err(_) => Phase::Fallback,
                    },
                    std::collections::hash_map::Entry::Occupied(_) => Phase::Fallback,
                };
                let accepted = service
                    .shared
                    .panels
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .change_phase(ticket, phase);
                if !accepted {
                    service.restore(key);
                }
            }
            Phase::Waiting | Phase::Ready | Phase::Fallback => service.restore(key),
            Phase::Capturing { .. } => {}
        }
        service.set_preparation(key, request.bounds.preparation_deadline());
        service.shared.wake.notify_one();
        let panels = service.shared.panels.lock().unwrap_or_else(|e| e.into_inner());
        panels.by_window.get(&key).map(read)
    })
}

pub(super) fn prepared(window: HWND, request: Request) -> Option<Arc<Image>> {
    SERVICE.with(|slot| {
        let service = slot.try_borrow().ok()?;
        let panels = service
            .as_ref()?
            .shared
            .panels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        panels.by_window.get(&(window.0 as isize))?.prepared(request).cloned()
    })
}

/// Shares a rendered starting frame when the dock and launcher use separate HWNDs.
pub(super) fn handoff(source: HWND, destination: HWND) {
    if source == destination {
        return;
    }
    SERVICE.with(|slot| {
        let Ok(mut service) = slot.try_borrow_mut() else { return };
        let Some(service) = service.as_mut() else { return };
        let source_key = source.0 as isize;
        let target_key = destination.0 as isize;
        let source = service
            .shared
            .panels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .by_window
            .get(&source_key)
            .and_then(|panel| {
                panel
                    .image
                    .as_ref()
                    .map(|(_, image)| (panel.request, Arc::clone(image)))
            });
        let Some((mut request, image)) = source else { return };
        service.restore(target_key);
        if service.exclusions.contains_key(&target_key) {
            return;
        }
        let Ok(exclusion) = Exclusion::start(destination) else {
            return;
        };
        request.bounds = Bounds::Preparing(Instant::now() + PREPARATION_LIFETIME);
        let since = exclusion.since;
        service.exclusions.insert(target_key, exclusion);
        let mut panels = service.shared.panels.lock().unwrap_or_else(|e| e.into_inner());
        panels.by_window.remove(&target_key);
        let ticket = panels.request(target_key, request);
        let phase = Phase::Capturing {
            since,
            lease: ticket.revision,
        };
        if panels.change_phase(ticket, phase) {
            panels.publish(Ticket { phase, ..ticket }, Some(image));
        }
        drop(panels);
        service.set_preparation(target_key, request.bounds.preparation_deadline());
        service.shared.wake.notify_one();
    });
}

pub(super) fn stop(window: HWND) {
    let _ = SERVICE.try_with(|service| {
        if let Ok(mut service) = service.try_borrow_mut()
            && let Some(service) = service.as_mut()
        {
            let key = window.0 as isize;
            service
                .shared
                .panels
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .by_window
                .remove(&key);
            service.restore(key);
            service.shared.wake.notify_one();
        }
    });
}

pub(super) fn client_rect(window: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    let mut origin = POINT::default();
    unsafe {
        GetClientRect(window, &mut rect).ok()?;
        if !ClientToScreen(window, &mut origin).as_bool() {
            return None;
        }
    }
    Some(RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x + rect.right,
        bottom: origin.y + rect.bottom,
    })
}

fn invalidate(window: isize) {
    unsafe {
        let _ = InvalidateRect(Some(HWND(window as _)), None, false);
    }
}

// PovarDock's own panes are excluded from Desktop Duplication only.
const WCA_EXCLUDED_FROM_DDA: i32 = 24;

#[repr(C)]
struct CompositionAttribute {
    attribute: i32,
    data: *mut BOOL,
    size: usize,
}

type SetCompositionAttribute = unsafe extern "system" fn(HWND, *const CompositionAttribute) -> BOOL;
type GetCompositionAttribute = unsafe extern "system" fn(HWND, *mut CompositionAttribute) -> BOOL;

impl CompositionAttribute {
    fn dda_exclusion(value: &mut BOOL) -> Self {
        Self {
            attribute: WCA_EXCLUDED_FROM_DDA,
            data: value,
            size: size_of::<BOOL>(),
        }
    }
}

struct Exclusion {
    window: HWND,
    set: SetCompositionAttribute,
    previous: BOOL,
    since: i64,
    preparing_until: Option<Instant>,
    restored: bool,
    reported: bool,
}

impl Exclusion {
    fn start(window: HWND) -> windows::core::Result<Self> {
        let mut previous = BOOL(0);
        let set;
        unsafe {
            let user32 = GetModuleHandleW(w!("user32.dll"))?;
            let proc = GetProcAddress(user32, s!("SetWindowCompositionAttribute"))
                .ok_or_else(|| Error::from_hresult(E_NOTIMPL))?;
            set = std::mem::transmute::<unsafe extern "system" fn() -> isize, SetCompositionAttribute>(proc);

            if let Some(proc) = GetProcAddress(user32, s!("GetWindowCompositionAttribute")) {
                let get = std::mem::transmute::<unsafe extern "system" fn() -> isize, GetCompositionAttribute>(proc);
                if !get(window, &mut CompositionAttribute::dda_exclusion(&mut previous)).as_bool() {
                    // We create these windows with exclusion disabled.
                    previous = BOOL(0);
                }
            }
            // Only Desktop Duplication should omit our own glass surfaces.
            if !set(window, &CompositionAttribute::dda_exclusion(&mut BOOL(1))).as_bool() {
                return Err(Error::from_hresult(E_FAIL));
            }
        }
        let mut exclusion = Self {
            window,
            set,
            previous,
            since: 0,
            preparing_until: None,
            restored: false,
            reported: false,
        };
        unsafe {
            QueryPerformanceCounter(&mut exclusion.since)?;
        }
        Ok(exclusion)
    }

    fn restore(&mut self) -> bool {
        if self.restored || !unsafe { IsWindow(Some(self.window)) }.as_bool() {
            self.restored = true;
            return true;
        }
        let mut previous = self.previous;
        if unsafe { (self.set)(self.window, &CompositionAttribute::dda_exclusion(&mut previous)) }.as_bool() {
            self.restored = true;
        } else if !self.reported {
            eprintln!("Liquid Glass could not restore Desktop Duplication exclusion");
            self.reported = true;
        }
        self.restored
    }
}

impl Drop for Exclusion {
    fn drop(&mut self) {
        self.restore();
    }
}

struct View {
    monitor: isize,
    optics: Option<Optics>,
    last: Option<(Ticket, Arc<Image>)>,
    retry_at: Instant,
    first_frame_due: Option<Instant>,
    stale_rect_since: Option<(u64, Instant)>,
    refreshed_revision: Option<u64>,
    lease: Option<u64>,
}

impl View {
    fn new(monitor: isize, now: Instant) -> Self {
        Self {
            monitor,
            optics: None,
            last: None,
            retry_at: now,
            first_frame_due: None,
            stale_rect_since: None,
            refreshed_revision: None,
            lease: None,
        }
    }

    fn fallback(&mut self, shared: &Shared, ticket: Ticket) {
        self.optics = None;
        self.last = None;
        self.retry_at = Instant::now() + RETRY_DELAY;
        self.first_frame_due = None;
        self.stale_rect_since = None;
        self.refreshed_revision = None;
        self.lease = None;
        phase(shared, ticket, Phase::Fallback);
    }

    fn present(&mut self, shared: &Shared, ticket: Ticket, bytes: Vec<u8>) {
        self.first_frame_due = None;
        self.stale_rect_since = None;
        if let Some((previous, last)) = self.last.as_mut()
            && previous.revision == ticket.revision
            && last.bytes == bytes
        {
            *previous = ticket;
            return;
        }
        let image = Arc::new(Image {
            pixels: ticket.request.lens.pixels,
            bytes,
        });
        self.last = Some((ticket, Arc::clone(&image)));
        publish(shared, ticket, Some(image));
    }

    fn no_new_frame(&mut self, shared: &Shared, ticket: Ticket, now: Instant) {
        if let Some((last, _)) = &self.last
            && last.request.rect == ticket.request.rect
            && last.revision != ticket.revision
            && let Some(optics) = &mut self.optics
        {
            if let Ok(Some(bytes)) = optics.repaint(ticket.request.lens) {
                self.present(shared, ticket, bytes);
            } else {
                self.fallback(shared, ticket);
            }
        } else if self.last.is_none() && self.first_frame_due.is_some_and(|deadline| now >= deadline) {
            self.fallback(shared, ticket);
        }
    }

    /// An excluded window can resize without producing a desktop present.
    fn needs_geometry_refresh(&mut self, ticket: Ticket, now: Instant) -> bool {
        if self.refreshed_revision == Some(ticket.revision)
            || !self
                .last
                .as_ref()
                .is_some_and(|(last, _)| last.request.rect != ticket.request.rect)
        {
            self.stale_rect_since = None;
            return false;
        }
        if let Some((revision, since)) = self.stale_rect_since
            && revision == ticket.revision
        {
            return now.duration_since(since) >= GEOMETRY_QUIET;
        }
        self.stale_rect_since = Some((ticket.revision, now));
        false
    }
}

fn publish(shared: &Shared, ticket: Ticket, image: Option<Arc<Image>>) {
    let changed = shared
        .panels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .publish(ticket, image);
    if changed {
        invalidate(ticket.window);
    }
}

fn phase(shared: &Shared, ticket: Ticket, next: Phase) {
    let updated = shared
        .panels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .change_phase(ticket, next);
    if updated {
        invalidate(ticket.window);
    }
}

struct Output {
    capture: Option<Capture>,
    retry_at: Instant,
    opened_after: i64,
    recover_until: Option<Instant>,
}

fn open_capture(monitor: isize) -> windows::core::Result<(Capture, i64)> {
    let mut opened_after = 0;
    unsafe {
        DwmFlush()?;
        QueryPerformanceCounter(&mut opened_after)?;
    }
    Ok((Capture::open(monitor)?, opened_after))
}

fn usable_desktop_frame(presented: i64, excluded_since: i64, fresh_capture: bool) -> bool {
    // DXGI can report a cursor update before a new duplication has delivered
    // an image. Its zero-initialized texture is not a backdrop.
    presented != 0 && (fresh_capture || presented >= excluded_since)
}

fn render_output(
    monitor: isize,
    tickets: &[Ticket],
    output: &mut Output,
    views: &mut HashMap<isize, View>,
    shared: &Shared,
) {
    let now = Instant::now();
    if output.recover_until.is_some_and(|until| now >= until) {
        fall_back_output(output, views, shared, tickets, now);
        return;
    }
    if output.capture.is_none() {
        if output.retry_at > now {
            return;
        }
        match open_capture(monitor) {
            Ok((capture, opened_after)) => {
                output.capture = Some(capture);
                output.opened_after = opened_after;
            }
            Err(_) if output.opened_after != 0 => {
                output.recover_until.get_or_insert(now + RECOVERY_GRACE);
                return;
            }
            Err(_) => {
                output.retry_at = now + RETRY_DELAY;
                for &ticket in tickets {
                    phase(shared, ticket, Phase::Fallback);
                }
                return;
            }
        }
    }
    let Some(capture) = &output.capture else { return };
    let mut needs_flush = false;
    let mut preparing = false;
    let mut active = Vec::with_capacity(tickets.len());
    for &ticket in tickets {
        let still_wanted = shared
            .panels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .by_window
            .get(&ticket.window)
            .is_some_and(|panel| panel.revision == ticket.revision);
        if !still_wanted {
            // A newer paint can replace this ticket between worker ticks.
            // Keep the output and view ready for that request.
            preparing = true;
            continue;
        }
        if !capture.contains(ticket.request.rect) {
            views.remove(&ticket.window);
            phase(shared, ticket, Phase::Fallback);
            continue;
        }
        let view = views.entry(ticket.window).or_insert_with(|| View::new(monitor, now));
        if view.retry_at > now {
            continue;
        }
        let Phase::Capturing { since, lease } = ticket.phase else {
            view.first_frame_due = None;
            phase(shared, ticket, Phase::Ready);
            preparing = true;
            continue;
        };
        if view.lease != Some(lease) {
            view.lease = Some(lease);
            view.optics = None;
            view.last = None;
            view.first_frame_due = Some(now + FIRST_FRAME_TIMEOUT);
            needs_flush |= output.opened_after < since;
        }
        active.push(ticket);
    }
    if active.is_empty() {
        // Waiting and Ready panels have yet to acknowledge exclusion on the UI thread.
        if !preparing {
            output.capture = None;
            output.retry_at = now + RETRY_DELAY;
        }
        return;
    }
    if needs_flush {
        // A hidden preview can join an already-live dock without causing a
        // desktop present. Refresh the shared source after its exclusion and
        // keep the dock's published bitmap while the new image arrives.
        refresh_output(output, views, &active);
        return;
    }
    let Some(capture) = &mut output.capture else { return };
    let device = capture.device().clone();
    let context = capture.context().clone();
    let error = match capture.acquire(0) {
        Ok(None) => {
            for ticket in active.iter().copied() {
                if let Some(view) = views.get_mut(&ticket.window) {
                    view.no_new_frame(shared, ticket, now);
                }
            }
            None
        }
        Ok(Some(frame)) => {
            for ticket in active.iter().copied() {
                let view = views.get_mut(&ticket.window).unwrap();
                let Phase::Capturing { since, .. } = ticket.phase else {
                    continue;
                };
                let new_source = output.opened_after >= since;
                if !usable_desktop_frame(frame.presented, since, new_source) {
                    view.no_new_frame(shared, ticket, now);
                    continue;
                }
                let request = ticket.request;
                let scale = request.lens.pixels[0] as f32 / request.lens.size[0];
                let padding = (48.0 * scale).ceil() as i32;
                let Some(region) = frame.region(request.rect, padding) else {
                    view.fallback(shared, ticket);
                    continue;
                };
                if view.optics.is_some()
                    && view
                        .last
                        .as_ref()
                        .is_some_and(|(last, _)| last.request.rect == request.rect)
                    && !frame.touches(region)
                {
                    view.no_new_frame(shared, ticket, now);
                    continue;
                }
                if view.optics.is_none() {
                    view.optics = Optics::new(&device, &context).ok();
                }
                match view
                    .optics
                    .as_mut()
                    .and_then(|optics| optics.render(&frame.texture, region, request.lens).ok())
                {
                    Some(bytes) => view.present(shared, ticket, bytes),
                    None => view.fallback(shared, ticket),
                }
            }
            if frame.presented != 0 {
                output.recover_until = None;
            }
            None
        }
        Err(error) => Some(error.code()),
    };
    match error {
        Some(DXGI_ERROR_ACCESS_LOST) => {
            output.recover_until.get_or_insert(now + RECOVERY_GRACE);
            refresh_output(output, views, &active);
        }
        Some(_) => fall_back_output(output, views, shared, &active, now),
        None if active.iter().any(|&ticket| {
            views
                .get_mut(&ticket.window)
                .unwrap()
                .needs_geometry_refresh(ticket, now)
        }) =>
        {
            refresh_output(output, views, &active);
        }
        None => {}
    }
}

fn refresh_output(output: &mut Output, views: &mut HashMap<isize, View>, tickets: &[Ticket]) {
    // Opening another panel can require a fresh desktop image. Rebuild the
    // device resources and keep the last frame for each existing panel.
    output.capture = None;
    for ticket in tickets {
        let view = views.get_mut(&ticket.window).unwrap();
        view.optics = None;
        view.stale_rect_since = None;
        view.refreshed_revision = Some(ticket.revision);
    }
}

fn fall_back_output(
    output: &mut Output,
    views: &mut HashMap<isize, View>,
    shared: &Shared,
    tickets: &[Ticket],
    now: Instant,
) {
    for &ticket in tickets {
        if let Some(view) = views.get_mut(&ticket.window) {
            view.fallback(shared, ticket);
        }
    }
    output.capture = None;
    output.opened_after = 0;
    output.recover_until = None;
    output.retry_at = now + RETRY_DELAY;
}

fn run(shared: &Shared) {
    let mut views = HashMap::<isize, View>::new();
    let mut outputs = HashMap::<isize, Output>::new();
    let mut next = Instant::now();
    loop {
        let mut panels = shared.panels.lock().unwrap_or_else(|e| e.into_inner());
        while !panels.stopped && panels.by_window.is_empty() {
            // Release DXGI sessions once all participating windows are gone.
            drop(panels);
            views.clear();
            outputs.clear();
            panels = shared.panels.lock().unwrap_or_else(|e| e.into_inner());
            if panels.by_window.is_empty() && !panels.stopped {
                panels = shared.wake.wait(panels).unwrap_or_else(|e| e.into_inner());
            }
        }
        if panels.stopped {
            return;
        }
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            drop(
                shared
                    .wake
                    .wait_timeout(panels, wait)
                    .unwrap_or_else(|e| e.into_inner()),
            );
            continue;
        }
        let tickets: Vec<_> = panels
            .by_window
            .iter()
            .map(|(&window, panel)| Ticket {
                window,
                revision: panel.revision,
                request: panel.request,
                phase: panel.phase,
            })
            .collect();
        drop(panels);

        let mut monitors = HashMap::<isize, Vec<Ticket>>::new();
        views.retain(|&window, _| tickets.iter().any(|t| t.window == window));
        for ticket in tickets {
            let window = HWND(ticket.window as _);
            if unsafe {
                IsIconic(window).as_bool()
                    || !IsWindowVisible(window).as_bool() && !ticket.request.bounds.allows_hidden(Instant::now())
            } {
                views.remove(&ticket.window);
                shared.panels.lock().unwrap_or_else(|e| e.into_inner()).remove(ticket);
                continue;
            }
            // The UI measured this rectangle when it painted. A later resize
            // updates the ticket; publication drops work for an old revision.
            if views
                .get(&ticket.window)
                .is_some_and(|view| view.monitor != ticket.request.monitor)
            {
                views.remove(&ticket.window);
            }
            monitors.entry(ticket.request.monitor).or_default().push(ticket);
        }
        outputs.retain(|monitor, _| monitors.contains_key(monitor));
        for (monitor, tickets) in monitors {
            let output = outputs.entry(monitor).or_insert_with(|| Output {
                capture: None,
                retry_at: Instant::now(),
                opened_after: 0,
                recover_until: None,
            });
            render_output(monitor, &tickets, output, &mut views, shared);
        }
        next = Instant::now() + FRAME_INTERVAL;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Request {
        Request {
            monitor: 1,
            rect: RECT {
                left: 10,
                top: 20,
                right: 12,
                bottom: 22,
            },
            lens: Parameters {
                size: [2.0; 2],
                pixels: [2; 2],
                radius: 2.0,
                native_clip: false,
                controls: [50; 6],
                tint: [0.0; 4],
            },
            bounds: Bounds::Client,
        }
    }

    fn image() -> Arc<Image> {
        Arc::new(Image {
            pixels: [2; 2],
            bytes: vec![0; 16],
        })
    }

    fn enable(panels: &mut Panels, window: isize, request: Request) -> Ticket {
        let waiting = panels.request(window, request);
        assert!(panels.change_phase(waiting, Phase::Ready));
        let ready = panels.request(window, request);
        assert!(panels.change_phase(
            ready,
            Phase::Capturing {
                since: 1,
                lease: ready.revision
            }
        ));
        panels.request(window, request)
    }

    #[test]
    fn new_view_is_eligible_on_its_creation_tick() {
        let tick = Instant::now() - Duration::from_millis(1);
        let view = View::new(1, tick);
        assert!(view.retry_at <= tick);
    }

    #[test]
    fn a_new_duplication_does_not_publish_a_cursor_only_surface() {
        assert!(!usable_desktop_frame(0, 5, true));
        assert!(!usable_desktop_frame(4, 5, false));
        assert!(usable_desktop_frame(4, 5, true));
        assert!(usable_desktop_frame(5, 5, false));
    }

    #[test]
    fn changed_panel_or_reused_window_rejects_late_frames() {
        let mut panels = Panels::default();
        let request = request();
        let window = 3;
        let ticket = enable(&mut panels, window, request);
        assert!(panels.publish(ticket, Some(image())));
        assert!(panels.by_window[&window].prepared(request).is_some());
        let mut moved = request;
        moved.rect.left -= 8;
        let replacement = panels.request(window, moved);
        assert!(replacement.phase == ticket.phase);
        assert!(panels.by_window[&window].image.is_some());
        assert!(panels.by_window[&window].prepared(moved).is_none());
        assert!(!panels.publish(ticket, Some(image())));
        panels.remove(ticket);
        assert!(panels.by_window.contains_key(&window));
        moved.monitor += 1;
        panels.request(window, moved);
        assert!(panels.by_window[&window].image.is_none());
        panels.by_window.remove(&window);
        panels.request(window, request);
        assert!(!panels.publish(ticket, Some(image())));
    }

    #[test]
    fn a_replaced_native_clip_requires_a_new_image() {
        let mut panels = Panels::default();
        let mut request = request();
        request.lens.native_clip = true;
        let window = 3;
        let first = enable(&mut panels, window, request);
        assert!(panels.publish(first, Some(image())));

        request.lens.native_clip = false;
        let second = panels.request(window, request);
        assert!(second.phase == first.phase);
        assert!(panels.by_window[&window].image.is_none());
        assert!(!panels.publish(first, Some(image())));
        assert!(panels.publish(second, Some(image())));
    }

    #[test]
    fn a_ready_panel_does_not_time_out_when_resized_after_idle() {
        let shared = Shared::default();
        let window = 3;
        let mut request = request();
        let active = enable(&mut shared.panels.lock().unwrap(), window, request);
        let now = Instant::now();
        let mut view = View::new(request.monitor, now);
        view.first_frame_due = Some(now);
        view.present(&shared, active, vec![0; 16]);

        request.rect.right += 1;
        let resized = shared.panels.lock().unwrap().request(window, request);
        view.no_new_frame(&shared, resized, now + FIRST_FRAME_TIMEOUT);
        assert!(!view.needs_geometry_refresh(resized, now + FIRST_FRAME_TIMEOUT));
        assert!(view.needs_geometry_refresh(resized, now + FIRST_FRAME_TIMEOUT + GEOMETRY_QUIET));
        let panels = shared.panels.lock().unwrap();
        let panel = &panels.by_window[&window];
        assert!(panel.phase == active.phase);
        assert!(panel.image.is_some());
    }

    #[test]
    fn a_popup_that_never_gets_a_frame_does_not_clear_the_dock() {
        let shared = Shared::default();
        let mut panels = shared.panels.lock().unwrap();
        let dock = enable(&mut panels, 1, request());
        let popup = enable(&mut panels, 2, request());
        drop(panels);

        let now = Instant::now();
        let deadline = now + FIRST_FRAME_TIMEOUT;
        let mut dock_view = View::new(dock.request.monitor, now);
        dock_view.present(&shared, dock, vec![0; 16]);
        let mut popup_view = View::new(popup.request.monitor, now);
        popup_view.first_frame_due = Some(deadline);
        let mut views = HashMap::from([(dock.window, dock_view), (popup.window, popup_view)]);
        let mut output = Output {
            capture: None,
            retry_at: now,
            opened_after: 1,
            recover_until: None,
        };

        refresh_output(&mut output, &mut views, &[dock, popup]);
        assert!(output.recover_until.is_none());
        views
            .get_mut(&dock.window)
            .unwrap()
            .no_new_frame(&shared, dock, deadline);
        views
            .get_mut(&popup.window)
            .unwrap()
            .no_new_frame(&shared, popup, deadline);
        let panels = shared.panels.lock().unwrap();
        assert!(panels.by_window[&dock.window].prepared(dock.request).is_some());
        assert!(panels.by_window[&popup.window].phase == Phase::Fallback);
    }

    #[test]
    fn prepared_bounds_keep_the_image_and_a_capture_failure_discards_it() {
        let mut panels = Panels::default();
        let mut request = request();
        let window = 3;
        let ticket = enable(&mut panels, window, request);
        assert!(panels.publish(ticket, Some(image())));
        let now = Instant::now();
        request.bounds = Bounds::Preparing(now + PREPARATION_LIFETIME);
        assert!(request.bounds.allows_hidden(now));
        assert!(!request.bounds.allows_hidden(now + PREPARATION_LIFETIME));
        assert_eq!(panels.request(window, request).revision, ticket.revision);
        request.bounds = Bounds::Fixed;
        assert_eq!(panels.request(window, request).revision, ticket.revision);
        assert!(panels.by_window[&window].image.is_some());
        assert!(panels.change_phase(ticket, Phase::Fallback));
        assert!(panels.by_window[&window].image.is_none());
        assert!(!panels.publish(ticket, Some(image())));
    }

    #[test]
    fn new_capture_lease_rejects_an_old_frame_even_with_the_same_panel_geometry() {
        let mut panels = Panels::default();
        let request = request();
        let window = 3;
        let old = enable(&mut panels, window, request);
        assert!(panels.change_phase(old, Phase::Fallback));
        let fallback = panels.request(window, request);
        assert!(panels.change_phase(fallback, Phase::Ready));
        let ready = panels.request(window, request);
        assert!(panels.change_phase(
            ready,
            Phase::Capturing {
                since: 9,
                lease: ready.revision
            }
        ));
        let new = panels.request(window, request);
        assert_eq!(new.revision, old.revision);
        assert!(!panels.publish(old, Some(image())));
        assert!(panels.publish(new, Some(image())));
    }
}
