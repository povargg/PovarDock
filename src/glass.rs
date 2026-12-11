//! Direct2D presentation of the Liquid Glass material.

#[path = "glass/capture.rs"]
mod capture;
#[path = "glass/desktop.rs"]
mod desktop;
#[path = "glass/optics.rs"]
mod optics;

use std::{
    cell::RefCell,
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::{HWND, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::{Common::*, *};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, CreateRoundRectRgn, DeleteObject, InvalidateRect, MONITOR_DEFAULTTONULL, MonitorFromRect,
    SetWindowRgn,
};
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindowVisible, KillTimer, SIZE_MINIMIZED, SetTimer, WM_NCDESTROY, WM_SHOWWINDOW, WM_SIZE,
};
use windows_numerics::{Matrix3x2, Vector2};

const REPAINT_TIMER: usize = 0xD6A4;
const RETRY_MS: u32 = 2000;

#[derive(Clone, Copy, PartialEq)]
pub struct Style {
    pub dark: bool,
    pub controls: [u8; 6],
}

/// At zero transparency, the tint leaves a faint hint of the desktop.
pub fn tint_opacity(dark: bool, transparency: u8) -> f32 {
    const MIN_TRANSPARENCY_OPACITY: f32 = 0.98;
    if dark {
        let remaining = 1.0 - f32::from(transparency.min(200)) / 200.0;
        0.10 + (MIN_TRANSPARENCY_OPACITY - 0.10) * remaining.powf(2.3)
    } else {
        let remaining = 1.0 - f32::from(transparency.min(100)) / 100.0;
        0.18 + (MIN_TRANSPARENCY_OPACITY - 0.18) * remaining
    }
}

pub fn stop(window: HWND) {
    desktop::stop(window);
}

pub fn handoff(source: HWND, destination: HWND) {
    desktop::handoff(source, destination);
}

pub fn prepare(window: HWND, rect: RECT, dpi: u32, style: Style, radius: f32, tint: D2D1_COLOR_F) -> bool {
    let bounds = desktop::Bounds::Preparing(Instant::now() + desktop::PREPARATION_LIFETIME);
    let Some(request) = request_at(window, rect, dpi as f32, style, radius, tint, bounds) else {
        return true;
    };
    desktop::latest(window, request).is_some_and(|image| image.pixels == request.lens.pixels)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct WindowClip {
    size: [i32; 2],
    diameter: i32,
}

impl WindowClip {
    fn new(size: [i32; 2], dpi: f32, radius: f32) -> Option<Self> {
        let short_side = size[0].min(size[1]);
        if short_side <= 0 {
            return None;
        }
        let diameter = (radius * 2.0 * dpi / 96.0).round() as i32;
        Some(Self {
            size,
            diameter: diameter.clamp(0, short_side),
        })
    }
}

thread_local! {
    // The launcher and bottom dock can share an HWND.
    static WINDOW_CLIPS: RefCell<HashMap<isize, WindowClip>> = RefCell::new(HashMap::new());
}

pub(crate) fn window_clip_matches(window: HWND, size: [i32; 2], dpi: f32, radius: f32) -> bool {
    let Some(expected) = WindowClip::new(size, dpi, radius) else {
        return false;
    };
    WINDOW_CLIPS.with(|clips| {
        clips
            .borrow()
            .get(&(window.0 as isize))
            .is_some_and(|clip| *clip == expected)
    })
}

pub(crate) fn set_window_clip(window: HWND, clip: Option<([i32; 2], u32, f32)>) -> bool {
    let clip = clip.and_then(|(size, dpi, radius)| WindowClip::new(size, dpi as f32, radius));
    let key = window.0 as isize;
    if WINDOW_CLIPS.with(|clips| clips.borrow().get(&key).copied()) == clip {
        return true;
    }
    unsafe {
        if let Some(WindowClip {
            size: [width, height],
            diameter,
        }) = clip
        {
            let region = if diameter == 0 {
                CreateRectRgn(0, 0, width, height)
            } else {
                CreateRoundRectRgn(0, 0, width, height, diameter, diameter)
            };
            if region.is_invalid() {
                return false;
            }
            if SetWindowRgn(window, Some(region), false) == 0 {
                let _ = DeleteObject(region.into());
                return false;
            }
        } else if SetWindowRgn(window, None, false) == 0 {
            return false;
        }
    }
    WINDOW_CLIPS.with(|clips| {
        let mut clips = clips.borrow_mut();
        if let Some(clip) = clip {
            clips.insert(key, clip);
        } else {
            clips.remove(&key);
        }
    });
    true
}

pub fn window_message(window: HWND, message: u32, param: WPARAM) {
    if message == WM_NCDESTROY {
        let _ = WINDOW_CLIPS.try_with(|clips| clips.borrow_mut().remove(&(window.0 as isize)));
    }
    if message == WM_NCDESTROY
        || (message == WM_SHOWWINDOW && param.0 == 0)
        || (message == WM_SIZE && param.0 == SIZE_MINIMIZED as usize)
    {
        let _ = unsafe { KillTimer(Some(window), REPAINT_TIMER) };
        stop(window);
    }
}

unsafe extern "system" fn retry_paint(window: HWND, _: u32, timer: usize, _: u32) {
    unsafe {
        let _ = KillTimer(Some(window), timer);
        let _ = InvalidateRect(Some(window), None, false);
    }
}

/// The bitmap is tied to this Direct2D render target. Capture is tied to the HWND.
#[derive(Default)]
pub struct Cache {
    bitmap: Option<(Arc<desktop::Image>, ID2D1Bitmap)>,
    retry_at: Option<Instant>,
    selection: Option<Selection>,
}

impl Cache {
    pub fn paint(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        style: Option<Style>,
        radius: f32,
        tint: D2D1_COLOR_F,
        anchor: Option<RECT>,
    ) -> bool {
        let Some(style) = style else {
            self.bitmap = None;
            self.retry_at = None;
            self.selection = None;
            return false;
        };
        if self.retry_at.is_some_and(|at| Instant::now() < at) {
            return false;
        }
        let window = unsafe { rt.GetHwnd() };
        let Some(request) = request_for(window, rt, style, radius, tint, anchor)
            .filter(|_| unsafe { IsWindowVisible(window) }.as_bool())
        else {
            stop(window);
            self.bitmap = None;
            return false;
        };
        let Some(image) = desktop::latest(window, request) else {
            self.bitmap = None;
            return false;
        };
        if self.draw_image(rt, image) {
            self.retry_at = None;
            true
        } else {
            stop(window);
            self.bitmap = None;
            self.retry_at = Some(Instant::now() + Duration::from_millis(u64::from(RETRY_MS)));
            let _ = unsafe { SetTimer(Some(window), REPAINT_TIMER, RETRY_MS, Some(retry_paint)) };
            false
        }
    }

    /// Paint a prewarmed popup before showing its HWND. The hidden paint
    /// consumes an exact prepared frame without changing its capture lease.
    pub fn paint_prepared(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        style: Option<Style>,
        radius: f32,
        tint: D2D1_COLOR_F,
        anchor: Option<RECT>,
    ) -> bool {
        let window = unsafe { rt.GetHwnd() };
        let image = style
            .and_then(|style| request_for(window, rt, style, radius, tint, anchor))
            .and_then(|request| desktop::prepared(window, request));
        image.is_some_and(|image| self.draw_image(rt, image))
    }

    /// Use the same bitmap that was just painted behind the controls.
    pub fn selection(&mut self, rt: &ID2D1HwndRenderTarget, painted: bool) -> Option<Selection> {
        if !painted {
            return None;
        }
        let (_, bitmap) = self.bitmap.as_ref()?;
        if self.selection.is_none() {
            self.selection = Selection::new(rt, bitmap);
        }
        let selection = self.selection.as_mut()?;
        unsafe {
            selection.texture.SetBitmap(bitmap);
            selection.bitmap_size = bitmap.GetSize();
        }
        Some(selection.clone())
    }

    fn draw_image(&mut self, rt: &ID2D1HwndRenderTarget, image: Arc<desktop::Image>) -> bool {
        if !self
            .bitmap
            .as_ref()
            .is_some_and(|(current, _)| Arc::ptr_eq(current, &image))
        {
            let Some(bitmap) = self.upload(rt, &image) else {
                return false;
            };
            self.bitmap = Some((image, bitmap));
        }
        let Some((_, bitmap)) = &self.bitmap else { return false };
        let size = unsafe { rt.GetSize() };
        unsafe {
            rt.Clear(Some(&D2D1_COLOR_F::default()));
            rt.DrawBitmap(
                bitmap,
                Some(&D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: size.width,
                    bottom: size.height,
                }),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        true
    }

    fn upload(&self, rt: &ID2D1HwndRenderTarget, image: &desktop::Image) -> Option<ID2D1Bitmap> {
        let [width, height] = image.pixels;
        let pitch = width.checked_mul(4)?;
        let bytes = (pitch as usize).checked_mul(height as usize)?;
        if image.bytes.len() != bytes {
            return None;
        }
        let data = image.bytes.as_ptr().cast();
        unsafe {
            if let Some((previous, bitmap)) = &self.bitmap
                && previous.pixels == image.pixels
                && bitmap.CopyFromMemory(None, data, pitch).is_ok()
            {
                return Some(bitmap.clone());
            }
            rt.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(data),
                pitch,
                &D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                },
            )
            .ok()
        }
    }
}

/// Target-local brushes shared by the dock and search while they draw into the same HWND.
#[derive(Clone)]
pub struct Selection {
    texture: ID2D1BitmapBrush,
    bitmap_size: D2D_SIZE_F,
    sheen: ID2D1LinearGradientBrush,
}

impl Selection {
    fn new(rt: &ID2D1HwndRenderTarget, bitmap: &ID2D1Bitmap) -> Option<Self> {
        let stop = |position, r, g, b, a| D2D1_GRADIENT_STOP {
            position,
            color: D2D1_COLOR_F { r, g, b, a },
        };
        unsafe {
            let texture = rt.CreateBitmapBrush(bitmap, None, None).ok()?;
            let stops = rt
                .CreateGradientStopCollection(
                    &[
                        stop(0.0, 0.96, 0.99, 1.0, 0.62),
                        stop(0.56, 0.40, 0.52, 0.68, 0.15),
                        stop(1.0, 0.87, 0.82, 0.98, 0.33),
                    ],
                    D2D1_GAMMA_2_2,
                    D2D1_EXTEND_MODE_CLAMP,
                )
                .ok()?;
            let sheen = rt
                .CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default(), None, &stops)
                .ok()?;
            Some(Self {
                texture,
                bitmap_size: bitmap.GetSize(),
                sheen,
            })
        }
    }

    pub fn paint(&self, rt: &ID2D1HwndRenderTarget, shape: &D2D1_ROUNDED_RECT) {
        unsafe {
            let area = shape.rect;
            let mut transform = Matrix3x2::identity();
            rt.GetTransform(&mut transform);
            self.texture.SetTransform(&selection_transform(
                rt.GetSize(),
                self.bitmap_size,
                area,
                [transform.M31, transform.M32],
            ));
            rt.FillRoundedRectangle(shape, &self.texture);

            self.sheen.SetStartPoint(Vector2 { X: 0.0, Y: area.top });
            self.sheen.SetEndPoint(Vector2 { X: 0.0, Y: area.bottom });
            self.sheen.SetOpacity(0.29);
            rt.FillRoundedRectangle(shape, &self.sheen);
            self.sheen.SetOpacity(0.94);
            rt.DrawRoundedRectangle(shape, &self.sheen, 1.0, None);
        }
    }
}

fn selection_transform(
    panel: D2D_SIZE_F,
    bitmap: D2D_SIZE_F,
    area: D2D_RECT_F,
    [offset_x, offset_y]: [f32; 2],
) -> Matrix3x2 {
    const ZOOM: f32 = 1.10;
    let x = (area.left + area.right) * 0.5;
    let y = (area.top + area.bottom) * 0.5;
    // The parent bitmap covers the entire HWND; morph content is drawn after translation.
    Matrix3x2 {
        M11: panel.width / bitmap.width * ZOOM,
        M22: panel.height / bitmap.height * ZOOM,
        M31: x - ZOOM * (x + offset_x),
        M32: y - ZOOM * (y + offset_y),
        ..Default::default()
    }
}

fn request_for(
    window: HWND,
    rt: &ID2D1HwndRenderTarget,
    style: Style,
    radius: f32,
    tint: D2D1_COLOR_F,
    anchor: Option<RECT>,
) -> Option<desktop::Request> {
    let (rect, bounds) = if let Some(rect) = anchor {
        (rect, desktop::Bounds::Fixed)
    } else {
        (desktop::client_rect(window)?, desktop::Bounds::Client)
    };
    let D2D_SIZE_U { width, height } = unsafe { rt.GetPixelSize() };
    if rect.right - rect.left != width as i32 || rect.bottom - rect.top != height as i32 {
        return None;
    }
    let (mut dpi, mut dpi_y) = (96.0, 96.0);
    unsafe { rt.GetDpi(&mut dpi, &mut dpi_y) };
    request_at(window, rect, dpi, style, radius, tint, bounds)
}

fn request_at(
    window: HWND,
    rect: RECT,
    dpi: f32,
    style: Style,
    radius: f32,
    tint: D2D1_COLOR_F,
    bounds: desktop::Bounds,
) -> Option<desktop::Request> {
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    let scale = 96.0 / dpi.max(1.0);
    let size = [width as f32 * scale, height as f32 * scale];
    if size[0] < 2.0 || size[1] < 2.0 {
        return None;
    }
    let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) };
    if monitor.is_invalid() {
        return None;
    }
    // Let the exact HWND region supply the silhouette. Compositing a second
    // alpha edge inside it leaves gaps between the two pixel masks.
    let native_clip = window_clip_matches(window, [width, height], dpi, radius);
    Some(desktop::Request {
        monitor: monitor.0 as isize,
        rect,
        bounds,
        lens: optics::Parameters {
            size,
            pixels: [width as u32, height as u32],
            radius,
            native_clip,
            controls: style.controls,
            tint: [tint.r, tint.g, tint.b, tint.a],
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_samples_the_panel_under_its_center_at_scaled_dpi_during_morph() {
        let panel = D2D_SIZE_F {
            width: 400.0,
            height: 200.0,
        };
        let bitmap = D2D_SIZE_F {
            width: 600.0,
            height: 300.0,
        };
        let area = D2D_RECT_F {
            left: 20.0,
            top: 10.0,
            right: 100.0,
            bottom: 50.0,
        };
        let transform = selection_transform(panel, bitmap, area, [110.0, 100.0]);

        assert!((255.0 * transform.M11 + transform.M31 - 60.0).abs() < 0.001);
        assert!((195.0 * transform.M22 + transform.M32 - 30.0).abs() < 0.001);
        assert!((transform.M11 - 1.10 / 1.50).abs() < 0.001);
        assert!((transform.M22 - 1.10 / 1.50).abs() < 0.001);
    }

    #[test]
    fn glass_tint_allows_the_desktop_through_at_every_setting() {
        for dark in [false, true] {
            let low = tint_opacity(dark, 200);
            let default = tint_opacity(dark, 100);
            let high = tint_opacity(dark, 0);
            assert!((0.0..0.3).contains(&low));
            assert!((high - 0.98).abs() < 0.001);
            assert!(low <= default && default < high && high < 1.0);
        }
    }
}
