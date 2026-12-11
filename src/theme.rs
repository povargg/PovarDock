use crate::config::{Backdrop, Config};
use crate::glass;
use crate::portfolio::{GLASS_CONTROLS, PortfolioPalette};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

/// Brand color from `assets/icon.svg`.
const BRAND: u32 = 0x0891B2;

fn rgba(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a,
    }
}

/// A user-chosen surface color from `dock_color`: `#RRGGBB`, or `#RRGGBBAA`
/// where `AA` sets how strongly the color covers the theme's acrylic.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tint {
    pub rgb: u32,
    pub alpha: Option<f32>,
}

impl Tint {
    /// How much of the theme's acrylic the color covers when `AA` is absent.
    const DEFAULT_ALPHA: f32 = 0.75;
    /// Below this strength the surface looks mostly like the theme's own
    /// acrylic, so the text follows the theme instead of the color.
    const TEXT_ALPHA: f32 = 0.4;

    /// Reads `#RRGGBB` or `#RRGGBBAA`. An empty string means no tint.
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.trim().strip_prefix('#')?;
        if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from_str_radix(hex, 16).ok()?;
        Some(if hex.len() == 6 {
            Self {
                rgb: value,
                alpha: None,
            }
        } else {
            Self {
                rgb: value >> 8,
                alpha: Some((value & 0xFF) as f32 / 255.0),
            }
        })
    }

    /// Only acrylic shows the blur through the color. Mica and solid surfaces
    /// take it at full strength, whatever `AA` says.
    fn on(self, backdrop: crate::config::Backdrop) -> Self {
        if backdrop == crate::config::Backdrop::Acrylic {
            self
        } else {
            Self {
                alpha: Some(1.0),
                ..self
            }
        }
    }

    /// Whether light text reads better on this color, by WCAG relative luminance.
    pub fn is_dark(self) -> bool {
        let channel = |shift: u32| {
            let c = ((self.rgb >> shift) & 0xFF) as f32 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let luminance = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0);
        // Above ~0.18, black text has more contrast than white.
        luminance < 0.18
    }
}

/// How strongly composition acrylic tints its blur without a dock color.
const ACCENT_ALPHA: f32 = 0x70 as f32 / 255.0;

/// `rgb` at opacity `alpha` laid over `below`, as one color.
fn over(below: D2D1_COLOR_F, rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    let top = rgba(rgb, 1.0);
    let out = alpha + below.a * (1.0 - alpha);
    if out <= 0.0 {
        return rgba(rgb, 0.0);
    }
    let mix = |t: f32, b: f32| (t * alpha + b * below.a * (1.0 - alpha)) / out;
    D2D1_COLOR_F {
        r: mix(top.r, below.r),
        g: mix(top.g, below.g),
        b: mix(top.b, below.b),
        a: out,
    }
}

/// What composition draws behind a surface.
#[derive(Clone, Copy, PartialEq)]
enum Accent {
    Off,
    /// Lets Direct2D supply the material inside our own window region.
    Transparent,
    /// The tint alone. Cheap enough to redraw on every frame of a resize.
    Tint,
    /// The tint over a blur of what is behind the surface.
    Blur,
}

pub struct Palette {
    pub glass: Option<glass::Style>,
    liquid_glass: bool,
    glass_rim: Option<f32>,
    pub background: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub subtext: D2D1_COLOR_F,
    pub placeholder: D2D1_COLOR_F,
    pub row_selected: D2D1_COLOR_F,
    pub divider: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub text_selection: D2D1_COLOR_F,
    pub tile: D2D1_COLOR_F,
    pub scrollbar: D2D1_COLOR_F,
    /// An opaque background color, for marks on the accent color.
    pub background_solid: D2D1_COLOR_F,
    /// The color composition acrylic lays over its blur, behind the surface.
    pub acrylic_tint: D2D1_COLOR_F,
}

impl Palette {
    fn for_material(material: MaterialKey, translucent: bool) -> Self {
        let MaterialKey {
            dark,
            palette,
            glass,
            tint,
            ..
        } = material;
        let Some(colors) = palette.colors(dark) else {
            return Self::with_tint(dark, translucent, tint);
        };
        let text_dark = tint
            .filter(|t| t.alpha.unwrap_or(Tint::DEFAULT_ALPHA) >= Tint::TEXT_ALPHA)
            .map_or(dark, Tint::is_dark);
        let text = palette.colors(text_dark).unwrap();
        let opaque = rgba(colors.surface, 1.0);
        let mut result = Self::new(dark, translucent);
        result.background = rgba(colors.surface, result.background.a);
        if let Some(tint) = tint {
            let alpha = tint.alpha.unwrap_or(Tint::DEFAULT_ALPHA);
            result.background = over(result.background, tint.rgb, alpha);
        }
        result.text = rgba(text.ink, 1.0);
        result.subtext = rgba(text.muted, 1.0);
        result.placeholder = rgba(text.muted, 0.82);
        result.divider = rgba(colors.line, 0.40);
        result.tile = rgba(colors.raised, 0.78);
        result.row_selected = rgba(text.accent, if text_dark { 0.19 } else { 0.14 });
        result.accent = rgba(text.accent, 1.0);
        result.text_selection = rgba(text.accent, if text_dark { 0.40 } else { 0.27 });
        result.scrollbar = rgba(colors.line, 0.76);
        result.background_solid = opaque;
        result.acrylic_tint = rgba(colors.surface, 0.74);
        if palette == PortfolioPalette::LiquidGlass {
            result.liquid_glass = true;
            result.background.a = if translucent {
                glass::tint_opacity(dark, glass[0])
            } else {
                1.0
            };
            if translucent {
                if glass[4] > 0 {
                    result.glass_rim = Some(f32::from(glass[4].min(100)) / 100.0);
                }
                if material.glass_live {
                    result.glass = Some(glass::Style { dark, controls: glass });
                }
            }
            result.acrylic_tint.a = ACCENT_ALPHA;
        }
        result
    }

    pub fn is_glass(&self) -> bool {
        self.liquid_glass
    }

    /// The palette for `dark` and `translucent`, recolored by `tint`. A
    /// translucent surface keeps the theme's own acrylic and lays the color
    /// over it at the tint's strength: at none it looks like the theme, at
    /// full strength it is the color alone. Text is light or dark for the
    /// color's brightness, or the theme's while the color is too faint to set
    /// the surface's look.
    pub fn with_tint(dark: bool, translucent: bool, tint: Option<Tint>) -> Self {
        let Some(tint) = tint else {
            return Self::new(dark, translucent);
        };
        let alpha = tint.alpha.unwrap_or(Tint::DEFAULT_ALPHA);
        let text_dark = if alpha < Tint::TEXT_ALPHA { dark } else { tint.is_dark() };
        let theme = Self::new(dark, translucent);
        let mut palette = Self::new(text_dark, translucent);
        if translucent {
            palette.background = over(theme.background, tint.rgb, alpha);
            palette.acrylic_tint = theme.acrylic_tint;
        } else {
            palette.background = over(theme.background, tint.rgb, alpha);
        }
        palette
    }

    /// A translucent fill lets the acrylic or mica backdrop show through.
    pub fn new(dark: bool, translucent: bool) -> Self {
        if dark {
            Self {
                glass: None,
                liquid_glass: false,
                glass_rim: None,
                background: if translucent {
                    rgba(0x1C1C1C, 0.3)
                } else {
                    rgba(0x202020, 1.0)
                },
                text: rgba(0xF5F5F5, 1.0),
                subtext: rgba(0xFFFFFF, 0.58),
                placeholder: rgba(0xFFFFFF, 0.42),
                row_selected: rgba(0xFFFFFF, 0.08),
                divider: rgba(0xFFFFFF, 0.08),
                accent: rgba(0x22D3EE, 1.0),
                text_selection: rgba(BRAND, 0.6),
                tile: rgba(0xFFFFFF, 0.07),
                scrollbar: rgba(0xFFFFFF, 0.22),
                background_solid: rgba(0x1C1C1C, 1.0),
                acrylic_tint: rgba(0x1C1C1C, ACCENT_ALPHA),
            }
        } else {
            Self {
                glass: None,
                liquid_glass: false,
                glass_rim: None,
                background: if translucent {
                    rgba(0xF3F3F3, 0.4)
                } else {
                    rgba(0xF9F9F9, 1.0)
                },
                text: rgba(0x1B1B1B, 1.0),
                subtext: rgba(0x000000, 0.58),
                placeholder: rgba(0x000000, 0.42),
                row_selected: rgba(0x000000, 0.055),
                divider: rgba(0x000000, 0.08),
                accent: rgba(BRAND, 1.0),
                text_selection: rgba(BRAND, 0.3),
                tile: rgba(0x000000, 0.05),
                scrollbar: rgba(0x000000, 0.25),
                background_solid: rgba(0xFFFFFF, 1.0),
                acrylic_tint: rgba(0xFFFFFF, ACCENT_ALPHA),
            }
        }
    }
}

pub fn transparency_available() -> bool {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::System::Registry::*;
    use windows::core::w;
    let mut enabled = 1u32;
    let mut size = 4u32;
    let mut power = SYSTEM_POWER_STATUS::default();
    unsafe {
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut enabled as *mut u32).cast()),
            Some(&mut size),
        );
        let saver = GetSystemPowerStatus(&mut power).is_ok() && power.SystemStatusFlag != 0;
        enabled != 0 && !saver
    }
}

/// Nonactivating surfaces need the composition acrylic policy as well as DWM's backdrop.
fn composition_accent(hwnd: windows::Win32::Foundation::HWND, accent: Accent, palette: &Palette) -> bool {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::core::{BOOL, s, w};
    #[repr(C)]
    struct Policy {
        state: u32,
        flags: u32,
        tint: u32,
        animation: u32,
    }
    #[repr(C)]
    struct Attribute {
        attribute: u32,
        data: *mut Policy,
        size: usize,
    }
    unsafe {
        let Ok(module) = GetModuleHandleW(w!("user32.dll")) else {
            return false;
        };
        let Some(proc) = GetProcAddress(module, s!("SetWindowCompositionAttribute")) else {
            return false;
        };
        let set: unsafe extern "system" fn(windows::Win32::Foundation::HWND, *mut Attribute) -> BOOL =
            std::mem::transmute(proc);
        let alpha = (palette.acrylic_tint.a * 255.0).round() as u32;
        let tint = alpha << 24
            | ((palette.acrylic_tint.b * 255.0) as u32) << 16
            | ((palette.acrylic_tint.g * 255.0) as u32) << 8
            | (palette.acrylic_tint.r * 255.0) as u32;
        let mut accent = Policy {
            state: match accent {
                Accent::Off => 0,
                Accent::Transparent | Accent::Tint => 2,
                Accent::Blur => 4,
            },
            flags: 2,
            tint: if accent == Accent::Transparent { 0 } else { tint },
            animation: 0,
        };
        let mut attribute = Attribute {
            attribute: 19,
            data: &mut accent,
            size: size_of::<Policy>(),
        };
        set(hwnd, &mut attribute).as_bool()
    }
}

/// One material policy for launcher, dock and its owned popups. Persistent
/// acrylic uses composition blur because DWM's system material falls back
/// to solid when the nonactivating dock is inactive.
pub fn apply_backdrop(
    hwnd: windows::Win32::Foundation::HWND,
    material: MaterialKey,
    uses_window_region: bool,
) -> Palette {
    use windows::Win32::Graphics::Dwm::*;
    use windows::Win32::UI::Controls::MARGINS;
    let backdrop = material.backdrop;
    let material_key = MaterialKey {
        tint: material.tint.map(|tint| tint.on(backdrop)),
        ..material
    };
    let translucent = backdrop != Backdrop::Solid && material.transparency;
    let mut palette = Palette::for_material(material_key, translucent);
    let shaped_live_glass = palette.glass.is_some() && uses_window_region;
    if palette.glass.is_none() {
        glass::stop(hwnd);
    }
    // DWM's caption and dark-mode flags follow the text the tint chose.
    let caption_dark = palette.text.r > 0.5;
    unsafe {
        let set = |attr, value: i32| DwmSetWindowAttribute(hwnd, attr, (&value as *const i32).cast(), 4);
        let _ = set(DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(caption_dark));
        let _ = set(
            DWMWA_WINDOW_CORNER_PREFERENCE,
            if shaped_live_glass {
                DWMWCP_DONOTROUND.0
            } else {
                DWMWCP_ROUND.0
            },
        );
        let _ = set(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE as i32);
        let accent = backdrop == Backdrop::Acrylic && translucent;
        let material = if translucent && !shaped_live_glass && backdrop == Backdrop::Mica {
            DWMSBT_MAINWINDOW
        } else {
            DWMSBT_NONE
        };
        {
            use windows::Win32::UI::WindowsAndMessaging::*;
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_CAPTION.0 as isize));
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        let system = set(DWMWA_SYSTEMBACKDROP_TYPE, material.0).is_ok();
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS::default());
        // Acrylic and automatic DWM corners can extend outside an HWND's
        // rounded region. On live glass the bitmap supplies the whole material.
        let policy = if shaped_live_glass {
            Accent::Transparent
        } else if accent {
            Accent::Blur
        } else {
            Accent::Off
        };
        let composition = composition_accent(hwnd, policy, &palette);
        let applied = if accent || shaped_live_glass {
            composition
        } else {
            system
        };
        if !applied {
            let solid = Palette::for_material(material_key, false);
            palette = Palette {
                // The live bitmap supplies its own backdrop. Keep attempting
                // it while showing a solid fill if no Windows backdrop exists.
                glass: palette.glass,
                glass_rim: palette.glass_rim,
                ..solid
            };
        }
    }
    palette
}

/// The material for a persistent surface while it changes size. Composition
/// acrylic blurs again on every resize, so motion uses a flat color. A dock
/// color keeps its strength through the motion, without the blur, so the
/// surface does not turn solid and back.
pub fn apply_moving_backdrop(hwnd: windows::Win32::Foundation::HWND, material: MaterialKey) -> Palette {
    let mut solid = apply_backdrop(
        hwnd,
        MaterialKey {
            backdrop: Backdrop::Solid,
            glass_live: false,
            ..material
        },
        true,
    );
    solid.glass = None;
    if material.palette == PortfolioPalette::LiquidGlass {
        return solid;
    }
    let Some(_) = material.tint.filter(|tint| {
        material.backdrop == Backdrop::Acrylic
            && tint.alpha.unwrap_or(Tint::DEFAULT_ALPHA) < 1.0
            && material.transparency
    }) else {
        return solid;
    };
    let palette = Palette::for_material(material, true);
    if composition_accent(hwnd, Accent::Tint, &palette) {
        palette
    } else {
        solid
    }
}

/// Prepare the live backdrop for a hidden surface's first paint.
pub fn prepare_glass(
    hwnd: windows::Win32::Foundation::HWND,
    rect: windows::Win32::Foundation::RECT,
    dpi: u32,
    palette: &Palette,
    radius: f32,
) -> bool {
    palette
        .glass
        .is_none_or(|style| glass::prepare(hwnd, rect, dpi, style, radius, live_tint(palette)))
}

fn live_tint(palette: &Palette) -> D2D1_COLOR_F {
    let mut tint = palette.background;
    if let Some(style) = palette.glass {
        tint.a = glass::tint_opacity(style.dark, style.controls[0]);
    }
    tint
}

/// The shared tint and hairline, in device-independent coordinates.
pub fn paint_background(
    rt: &windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    palette: &Palette,
    radius: f32,
    glass: &mut glass::Cache,
    anchor: Option<windows::Win32::Foundation::RECT>,
) -> bool {
    paint_background_with(rt, brush, palette, radius, glass, anchor, false)
}

pub fn paint_prepared_background(
    rt: &windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    palette: &Palette,
    radius: f32,
    glass: &mut glass::Cache,
    anchor: Option<windows::Win32::Foundation::RECT>,
) {
    paint_background_with(rt, brush, palette, radius, glass, anchor, true);
}

fn paint_background_with(
    rt: &windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    palette: &Palette,
    radius: f32,
    glass: &mut glass::Cache,
    anchor: Option<windows::Win32::Foundation::RECT>,
    prepared: bool,
) -> bool {
    let size = unsafe { rt.GetSize() };
    let (width, height) = (size.width, size.height);
    use windows::Win32::Graphics::Direct2D::Common::*;
    use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;
    unsafe {
        // DWM owns the antialiased outer silhouette. Fill through that edge:
        // a second rounded alpha mask exposes the theme acrylic between the
        // independently rasterized curves, especially with an opaque tint.
        let tint = live_tint(palette);
        let painted = if prepared {
            glass.paint_prepared(rt, palette.glass, radius, tint, anchor)
        } else {
            glass.paint(rt, palette.glass, radius, tint, anchor)
        };
        if painted {
            return true;
        }
        let (mut dpi, mut dpi_y) = (96.0, 96.0);
        rt.GetDpi(&mut dpi, &mut dpi_y);
        let pixel = 96.0 / dpi;
        let pixels = rt.GetPixelSize();
        let clipped =
            glass::window_clip_matches(rt.GetHwnd(), [pixels.width as i32, pixels.height as i32], dpi, radius);
        let mut fallback = palette.background;
        if clipped && palette.glass.is_some() {
            // Until the live texture arrives, keep the controls legible on
            // the custom surface without putting Acrylic under its corners.
            fallback.a = 1.0;
        }
        rt.Clear(Some(&fallback));
        let radius = if palette.is_glass() || anchor.is_some() || clipped {
            radius
        } else {
            8.0
        }
        .min(width * 0.5)
        .min(height * 0.5);
        let rim = |inset| D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: inset,
                top: inset,
                right: width - inset,
                bottom: height - inset,
            },
            radiusX: (radius - inset).max(0.0),
            radiusY: (radius - inset).max(0.0),
        };
        let border = if let Some(edge) = palette.glass_rim {
            let inset = pixel * 1.5;
            if width > 2.0 * inset && height > 2.0 * inset {
                brush.SetColor(&rgba(0x000000, 0.08 + 0.14 * edge));
                rt.DrawRoundedRectangle(&rim(inset), brush, pixel, None);
            }
            rgba(0xFFFFFF, 0.27 + 0.24 * edge)
        } else {
            D2D1_COLOR_F {
                a: if palette.text.r > 0.5 { 0.14 } else { 0.12 },
                ..palette.text
            }
        };
        brush.SetColor(&border);
        rt.DrawRoundedRectangle(&rim(pixel / 2.0), brush, pixel, None);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_glass_is_opt_in_and_respects_the_windows_transparency_mode() {
        let material = MaterialKey {
            dark: true,
            backdrop: Backdrop::Acrylic,
            tint: None,
            palette: PortfolioPalette::LiquidGlass,
            glass: [50; GLASS_CONTROLS.len()],
            glass_live: false,
            transparency: true,
        };
        let live = MaterialKey {
            glass_live: true,
            ..material
        };
        let acrylic = Palette::for_material(material, true);
        assert!(acrylic.glass.is_none());
        assert!(acrylic.glass_rim.is_some());
        assert!(acrylic.background.a < 1.0);
        let live_palette = Palette::for_material(live, true);
        assert!(live_palette.glass.is_some());
        assert!(live_palette.glass_rim.is_some());
        let solid = Palette::for_material(live, false);
        assert!(solid.glass.is_none());
        assert!(solid.glass_rim.is_none());
        assert_eq!(solid.background.a, 1.0);
        let ordinary = Palette::for_material(
            MaterialKey {
                palette: PortfolioPalette::Windows,
                ..material
            },
            true,
        );
        assert!(ordinary.glass_rim.is_none());
    }

    #[test]
    fn tints_parse_with_and_without_alpha() {
        assert_eq!(
            Tint::parse("#1E3A8A"),
            Some(Tint {
                rgb: 0x1E3A8A,
                alpha: None
            })
        );
        let tint = Tint::parse(" #ff000080 ").unwrap();
        assert_eq!(tint.rgb, 0xFF0000);
        assert!((tint.alpha.unwrap() - 128.0 / 255.0).abs() < 1e-6);
        for bad in ["", "1E3A8A", "#12345", "#1234567", "#GGGGGG", "#123456789"] {
            assert_eq!(Tint::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn tints_choose_readable_text() {
        assert!(Tint::parse("#000000").unwrap().is_dark());
        assert!(Tint::parse("#1E3A8A").unwrap().is_dark());
        assert!(!Tint::parse("#FFFFFF").unwrap().is_dark());
        assert!(!Tint::parse("#FDE047").unwrap().is_dark());
        // Light text on a dark tint, whatever the theme says.
        let palette = Palette::with_tint(false, true, Tint::parse("#101010"));
        assert!(palette.text.r > 0.5);
        // The default strength over the light theme's 40% fill.
        assert!((palette.background.a - (0.75 + 0.4 * 0.25)).abs() < 1e-6);
        // A solid surface is always opaque.
        assert_eq!(
            Palette::with_tint(true, false, Tint::parse("#10101040")).background.a,
            1.0
        );
    }

    #[test]
    fn a_faint_tint_keeps_the_themes_text() {
        // Black at 6% over the light theme's acrylic: dark text, as the theme has.
        let faint = Tint::parse("#00000010");
        assert!(Palette::with_tint(false, true, faint).text.r < 0.5);
        assert!(Palette::with_tint(true, true, faint).text.r > 0.5);
        // At full strength the color decides, even if transparency is unavailable.
        assert!(Palette::with_tint(false, true, Tint::parse("#000000FF")).text.r > 0.5);
        assert!(Palette::with_tint(false, false, faint).text.r < 0.5);
    }

    #[test]
    fn only_acrylic_shows_through_a_tint() {
        use crate::config::Backdrop;
        let tint = Tint::parse("#1E3A8A1A").unwrap();
        assert_eq!(tint.on(Backdrop::Acrylic), tint);
        for backdrop in [Backdrop::Mica, Backdrop::Solid] {
            let palette = Palette::with_tint(true, true, Some(tint.on(backdrop)));
            assert_eq!(palette.background.a, 1.0);
        }
    }

    #[test]
    fn the_color_lies_over_the_themes_acrylic_at_its_strength() {
        let close = |a: D2D1_COLOR_F, b: D2D1_COLOR_F| {
            (a.r - b.r).abs() < 1e-5 && (a.g - b.g).abs() < 1e-5 && (a.b - b.b).abs() < 1e-5 && (a.a - b.a).abs() < 1e-5
        };
        for dark in [true, false] {
            let theme = Palette::new(dark, true);
            // No strength: the theme's own acrylic, accent and fill.
            let none = Palette::with_tint(dark, true, Tint::parse("#1E3A8A00"));
            assert!(close(none.background, theme.background) && close(none.acrylic_tint, theme.acrylic_tint));
            // Full strength: the color alone.
            let full = Palette::with_tint(dark, true, Tint::parse("#1E3A8AFF"));
            assert!(close(full.background, rgba(0x1E3A8A, 1.0)));
            // In between, more strength covers more of the theme.
            let low = Palette::with_tint(dark, true, Tint::parse("#1E3A8A33")).background;
            let high = Palette::with_tint(dark, true, Tint::parse("#1E3A8ACC")).background;
            assert!(theme.background.a < low.a && low.a < high.a && high.a < 1.0);
        }
        // The accent keeps the theme's usual strength.
        assert_eq!((Palette::new(true, true).acrylic_tint.a * 255.0).round(), 112.0);
    }
    #[test]
    fn opaque_fallback_preserves_tint_strength_and_theme() {
        for dark in [false, true] {
            for value in ["#00000010", "#FFFFFF10", "#00000000", "#FFFFFFFF"] {
                let tint = Tint::parse(value).unwrap();
                let expected = over(Palette::new(dark, false).background, tint.rgb, tint.alpha.unwrap());
                let actual = Palette::with_tint(dark, false, Some(tint)).background;
                assert_eq!(
                    (actual.r, actual.g, actual.b, actual.a),
                    (expected.r, expected.g, expected.b, expected.a)
                );
            }
            // A contrasting tint changes text, but subsequent applications still use the real theme.
            let contrast = Tint::parse(if dark { "#FFFFFF80" } else { "#00000080" });
            assert_ne!(Palette::with_tint(dark, true, contrast).text.r > 0.5, dark);
            let fallback = Palette::with_tint(dark, false, contrast);
            let expected = over(
                Palette::new(dark, false).background,
                contrast.unwrap().rgb,
                128.0 / 255.0,
            );
            assert_eq!(
                (fallback.background.r, fallback.background.g, fallback.background.b),
                (expected.r, expected.g, expected.b)
            );
            let restored = Palette::with_tint(dark, true, None);
            assert_eq!(restored.text.r > 0.5, dark);
        }
    }
}

/// The material inputs whose changes require DWM calls.
#[derive(Clone, Copy, PartialEq)]
pub struct MaterialKey {
    dark: bool,
    backdrop: Backdrop,
    tint: Option<Tint>,
    palette: PortfolioPalette,
    glass: [u8; GLASS_CONTROLS.len()],
    glass_live: bool,
    transparency: bool,
}

impl MaterialKey {
    pub fn new(dark: bool, config: &Config) -> Self {
        let glass = config.palette == PortfolioPalette::LiquidGlass;
        Self {
            dark,
            backdrop: if glass { Backdrop::Acrylic } else { config.backdrop },
            tint: if glass { None } else { config.dock_tint() },
            palette: config.palette,
            glass: if glass { config.glass } else { [0; GLASS_CONTROLS.len()] },
            glass_live: glass && config.glass_live,
            transparency: transparency_available(),
        }
    }

    pub fn refreshed(self) -> Self {
        Self {
            transparency: transparency_available(),
            ..self
        }
    }
}

/// Classify the borrowed broadcast payload before any modal-loop deferral.
pub unsafe fn filter_broadcast(
    msg: u32,
    wp: windows::Win32::Foundation::WPARAM,
    lp: windows::Win32::Foundation::LPARAM,
) -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::*;
    if msg == WM_SETTINGCHANGE {
        let immersive = if lp.0 == 0 {
            false
        } else {
            unsafe {
                windows::core::PCWSTR(lp.0 as _)
                    .to_string()
                    .is_ok_and(|name| name == "ImmersiveColorSet")
            }
        };
        setting_message(wp.0, immersive)
    } else if msg == WM_POWERBROADCAST && wp.0 != 10 {
        // PBT_APMPOWERSTATUSCHANGE includes battery-saver transitions.
        None
    } else {
        Some(msg)
    }
}

fn setting_message(action: usize, immersive: bool) -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::*;
    if immersive {
        Some(WM_THEMECHANGED)
    } else if action == SPI_SETWORKAREA.0 as usize {
        Some(WM_SETTINGCHANGE)
    } else {
        None
    }
}

#[cfg(test)]
mod broadcast_tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    #[test]
    fn only_theme_and_work_area_settings_trigger_work() {
        assert_eq!(setting_message(0, false), None);
        assert_eq!(
            setting_message(SPI_SETWORKAREA.0 as usize, false),
            Some(WM_SETTINGCHANGE)
        );
        assert_eq!(setting_message(0, true), Some(WM_THEMECHANGED));
    }
}
