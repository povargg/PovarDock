//! Opt-in whole-monitor capture using the documented DXGI Desktop Duplication API.
//!
//! The caller owns policy (including retries, excluding its own window, protected
//! display affinity, and publication). This module only opens one attached output
//! and lends acquired frames whose guard releases the duplication frame on drop.

use std::mem::size_of;
use windows::Win32::Foundation::{E_FAIL, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE180,
    DXGI_MODE_ROTATION_ROTATE270,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1,
    IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::{Error, Interface, Result};

const MAX_FRAME_WAIT_MS: u32 = 1_000;

pub(super) struct Capture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    desktop: RECT,
    rotation: DXGI_MODE_ROTATION,
    dirty: Vec<RECT>,
}

impl Capture {
    /// Opens the attached DXGI output whose monitor handle matches `monitor`.
    pub(super) fn open(monitor: isize) -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut selected: Option<(IDXGIAdapter1, IDXGIOutput)> = None;
            'adapters: for adapter_index in 0.. {
                let adapter = match factory.EnumAdapters1(adapter_index) {
                    Ok(adapter) => adapter,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => return Err(error),
                };
                for output_index in 0.. {
                    let output = match adapter.EnumOutputs(output_index) {
                        Ok(output) => output,
                        Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                        Err(error) => return Err(error),
                    };
                    let desc = output.GetDesc()?;
                    if desc.Monitor == HMONITOR(monitor as *mut _) && desc.AttachedToDesktop.as_bool() {
                        selected = Some((adapter, output));
                        break 'adapters;
                    }
                }
            }
            let (adapter, output) = selected.ok_or_else(|| Error::from_hresult(DXGI_ERROR_NOT_FOUND))?;
            let output_desc = output.GetDesc()?;
            let adapter: IDXGIAdapter = adapter.cast()?;
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                Some(&adapter),
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            let context = context.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            let duplication = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
            let desc = duplication.GetDesc();
            Ok(Self {
                device,
                context,
                duplication,
                desktop: output_desc.DesktopCoordinates,
                rotation: desc.Rotation,
                dirty: Vec::new(),
            })
        }
    }

    pub(super) fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub(super) fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    pub(super) fn contains(&self, panel: RECT) -> bool {
        inside(panel, self.desktop)
    }

    /// Polls for at most `timeout_ms`. `Ok(None)` means no frame arrived in time.
    pub(super) fn acquire(&mut self, timeout_ms: u32) -> Result<Option<Frame<'_>>> {
        unsafe {
            let mut info = Default::default();
            let mut resource = None;
            match self
                .duplication
                .AcquireNextFrame(timeout_ms.min(MAX_FRAME_WAIT_MS), &mut info, &mut resource)
            {
                Ok(()) => {}
                Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                Err(error) => return Err(error),
            }
            let guard = FrameGuard(&self.duplication);
            let texture: ID3D11Texture2D = resource.ok_or_else(|| Error::from_hresult(E_FAIL))?.cast()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            let dirty = if self.rotation == DXGI_MODE_ROTATION_IDENTITY {
                dirty_rects(&self.duplication, info.TotalMetadataBufferSize, &mut self.dirty)
            } else {
                None
            };
            // DXGI already masks protected pixels in the returned texture.
            Ok(Some(Frame {
                texture,
                presented: info.LastPresentTime,
                _guard: guard,
                desktop: self.desktop,
                rotation: self.rotation,
                texture_size: [desc.Width, desc.Height],
                dirty,
            }))
        }
    }
}

/// A duplication frame. Dropping it always releases the acquired DXGI frame.
pub(super) struct Frame<'a> {
    pub texture: ID3D11Texture2D,
    pub presented: i64,
    _guard: FrameGuard<'a>,
    desktop: RECT,
    rotation: DXGI_MODE_ROTATION,
    texture_size: [u32; 2],
    dirty: Option<&'a [RECT]>,
}

impl Frame<'_> {
    /// Returns a cropped texture box and affine UV map for a panel wholly on this
    /// monitor. `padding` expands the crop, clipped to monitor bounds.
    pub(super) fn region(&self, panel: RECT, padding: i32) -> Option<Region> {
        region_for(panel, self.desktop, padding, self.rotation, self.texture_size)
    }

    pub(super) fn touches(&self, region: Region) -> bool {
        self.dirty
            .is_none_or(|rects| rects.iter().any(|rect| intersects(*rect, region.crop)))
    }
}

fn intersects(rect: RECT, crop: D3D11_BOX) -> bool {
    rect.left < crop.right as i32
        && rect.right > crop.left as i32
        && rect.top < crop.bottom as i32
        && rect.bottom > crop.top as i32
}

/// Move rectangles, rotated outputs and missing metadata take the conservative path.
fn dirty_rects<'a>(duplication: &IDXGIOutputDuplication, bytes: u32, buffer: &'a mut Vec<RECT>) -> Option<&'a [RECT]> {
    if bytes == 0 || bytes > 1024 * 1024 {
        return None;
    }
    let mut move_bytes = 0;
    unsafe { duplication.GetFrameMoveRects(0, std::ptr::null_mut(), &mut move_bytes) }.ok()?;
    if move_bytes != 0 {
        return None;
    }
    buffer.resize((bytes as usize).div_ceil(size_of::<RECT>()), RECT::default());
    let mut written = 0;
    unsafe { duplication.GetFrameDirtyRects(bytes, buffer.as_mut_ptr(), &mut written) }.ok()?;
    buffer
        .get(..written as usize / size_of::<RECT>())
        .filter(|rects| !rects.is_empty())
}

struct FrameGuard<'a>(&'a IDXGIOutputDuplication);

impl Drop for FrameGuard<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.ReleaseFrame() };
    }
}

/// Bounds and panel-normalized affine texture coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Region {
    pub crop: D3D11_BOX,
    pub origin: [f32; 2],
    pub x_axis: [f32; 2],
    pub y_axis: [f32; 2],
}

fn region_for(
    panel: RECT,
    desktop: RECT,
    padding: i32,
    rotation: DXGI_MODE_ROTATION,
    texture_size: [u32; 2],
) -> Option<Region> {
    let dw = desktop.right.checked_sub(desktop.left)?;
    let dh = desktop.bottom.checked_sub(desktop.top)?;
    if dw <= 0 || dh <= 0 || !inside(panel, desktop) {
        return None;
    }
    let pad = padding.max(0);
    let left = panel.left.saturating_sub(pad).max(desktop.left);
    let top = panel.top.saturating_sub(pad).max(desktop.top);
    let right = panel.right.saturating_add(pad).min(desktop.right);
    let bottom = panel.bottom.saturating_add(pad).min(desktop.bottom);
    let local = |x: i32, y: i32| (x - desktop.left, y - desktop.top);
    let (pl, pt) = local(left, top);
    let (pr, pb) = local(right, bottom);
    let (panel_l, panel_t) = local(panel.left, panel.top);
    let (panel_r, panel_b) = local(panel.right, panel.bottom);
    let map = |x: i32, y: i32| -> Option<(i32, i32)> {
        Some(match rotation {
            DXGI_MODE_ROTATION_IDENTITY => (x, y),
            DXGI_MODE_ROTATION_ROTATE90 => (y, dw.checked_sub(x)?),
            DXGI_MODE_ROTATION_ROTATE180 => (dw.checked_sub(x)?, dh.checked_sub(y)?),
            DXGI_MODE_ROTATION_ROTATE270 => (dh.checked_sub(y)?, x),
            _ => return None,
        })
    };
    let points = [map(pl, pt)?, map(pr, pt)?, map(pl, pb)?, map(pr, pb)?];
    let min_x = points.iter().map(|p| p.0).min()?;
    let max_x = points.iter().map(|p| p.0).max()?;
    let min_y = points.iter().map(|p| p.1).min()?;
    let max_y = points.iter().map(|p| p.1).max()?;
    let (raw_l, raw_r, raw_t, raw_b) = (min_x, max_x, min_y, max_y);
    let (tex_w, tex_h) = (texture_size[0] as i32, texture_size[1] as i32);
    if raw_l < 0 || raw_t < 0 || raw_r > tex_w || raw_b > tex_h || raw_l >= raw_r || raw_t >= raw_b {
        return None;
    }
    let (p0x, p0y) = map(panel_l, panel_t)?;
    let (px1, py1) = map(panel_r, panel_t)?;
    let (px2, py2) = map(panel_l, panel_b)?;
    let width = (raw_r - raw_l) as f32;
    let height = (raw_b - raw_t) as f32;
    Some(Region {
        crop: D3D11_BOX {
            left: raw_l as u32,
            top: raw_t as u32,
            front: 0,
            right: raw_r as u32,
            bottom: raw_b as u32,
            back: 1,
        },
        origin: [(p0x - raw_l) as f32 / width, (p0y - raw_t) as f32 / height],
        x_axis: [(px1 - p0x) as f32 / width, (py1 - p0y) as f32 / height],
        y_axis: [(px2 - p0x) as f32 / width, (py2 - p0y) as f32 / height],
    })
}

fn inside(panel: RECT, desktop: RECT) -> bool {
    panel.left < panel.right
        && panel.top < panel.bottom
        && panel.left >= desktop.left
        && panel.top >= desktop.top
        && panel.right <= desktop.right
        && panel.bottom <= desktop.bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_rect_must_overlap_the_padded_source_to_trigger_a_redraw() {
        let crop = D3D11_BOX {
            left: 40,
            top: 60,
            right: 180,
            bottom: 120,
            front: 0,
            back: 1,
        };
        assert!(intersects(
            RECT {
                left: 150,
                top: 70,
                right: 210,
                bottom: 90
            },
            crop
        ));
        assert!(!intersects(
            RECT {
                left: 180,
                top: 70,
                right: 210,
                bottom: 90
            },
            crop
        ));
        assert!(!intersects(
            RECT {
                left: 70,
                top: 10,
                right: 80,
                bottom: 60
            },
            crop
        ));
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn offset_monitor_and_panel_map_to_expected_texture_region() {
        let region = region_for(
            rect(1200, 100, 1400, 300),
            rect(1000, -100, 1800, 700),
            20,
            DXGI_MODE_ROTATION_IDENTITY,
            [800, 800],
        )
        .unwrap();
        assert_eq!(
            (region.crop.left, region.crop.top, region.crop.right, region.crop.bottom),
            (180, 180, 420, 420)
        );
        assert_eq!(region.origin, [20.0 / 240.0, 20.0 / 240.0]);
        assert_eq!(region.x_axis, [200.0 / 240.0, 0.0]);
        assert_eq!(region.y_axis, [0.0, 200.0 / 240.0]);
    }

    #[test]
    fn clipping_padding_at_monitor_edge_keeps_panel_inside_crop() {
        let region = region_for(
            rect(-1900, 500, -1800, 600),
            rect(-1920, 0, 0, 1080),
            64,
            DXGI_MODE_ROTATION_IDENTITY,
            [1920, 1080],
        )
        .unwrap();
        assert_eq!(
            (region.crop.left, region.crop.top, region.crop.right, region.crop.bottom),
            (0, 436, 184, 664)
        );
        assert_eq!(region.origin, [20.0 / 184.0, 64.0 / 228.0]);
    }

    #[test]
    fn rotated_outputs_produce_raw_texture_affine_maps() {
        let desktop = rect(-300, 50, 300, 850);
        let panel = rect(-200, 150, 100, 450);
        let ninety = region_for(panel, desktop, 0, DXGI_MODE_ROTATION_ROTATE90, [800, 600]).unwrap();
        assert_eq!(
            (ninety.crop.left, ninety.crop.top, ninety.crop.right, ninety.crop.bottom),
            (100, 200, 400, 500)
        );
        assert_eq!(ninety.origin, [0.0, 1.0]);
        assert_eq!(ninety.x_axis, [0.0, -1.0]);
        assert_eq!(ninety.y_axis, [1.0, 0.0]);

        let one_eighty = region_for(panel, desktop, 0, DXGI_MODE_ROTATION_ROTATE180, [600, 800]).unwrap();
        assert_eq!(one_eighty.origin, [1.0, 1.0]);
        assert_eq!(one_eighty.x_axis, [-1.0, 0.0]);
        assert_eq!(one_eighty.y_axis, [0.0, -1.0]);

        let two_seventy = region_for(panel, desktop, 0, DXGI_MODE_ROTATION_ROTATE270, [800, 600]).unwrap();
        assert_eq!(two_seventy.origin, [1.0, 0.0]);
        assert_eq!(two_seventy.x_axis, [0.0, 1.0]);
        assert_eq!(two_seventy.y_axis, [-1.0, 0.0]);
    }

    #[test]
    fn rejects_panel_not_wholly_on_single_monitor() {
        assert!(
            region_for(
                rect(90, 20, 110, 40),
                rect(0, 0, 100, 100),
                12,
                DXGI_MODE_ROTATION_IDENTITY,
                [100, 100]
            )
            .is_none()
        );
    }
}
