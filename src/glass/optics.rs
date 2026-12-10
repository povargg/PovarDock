use std::mem::size_of;

use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Error, HRESULT, Result};

use super::capture::Region;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Parameters {
    pub size: [f32; 2],
    pub pixels: [u32; 2],
    pub radius: f32,
    pub controls: [u8; 6],
    /// Straight palette sRGB RGBA, each component in 0..1.
    pub tint: [f32; 4],
    /// The window region clips the opaque surface to the panel shape.
    pub native_clip: bool,
}

#[repr(C)]
struct Constants {
    shape: [f32; 4],
    optics: [f32; 4],
    tint: [f32; 4],
    uv_origin_x: [f32; 4],
    uv_y: [f32; 4],
}

#[repr(C)]
struct BlurConstants {
    axis_center: [f32; 4],
    offsets: [f32; 8],
    weights: [f32; 8],
}

impl BlurConstants {
    fn new(params: Parameters, horizontal: bool) -> Self {
        let sigma = (f32::from(params.controls[5].min(100)) / 100.0 * 6.0).clamp(0.001, 6.0);
        let gaussian = |offset: f32| (-0.5 * (offset / sigma).powi(2)).exp();
        let mut offsets = [0.0; 8];
        let mut weights = [0.0; 8];
        let mut normalization = 1.0;
        for pair in 0..8 {
            let first = (pair * 2 + 1) as f32;
            let first_weight = gaussian(first);
            let second_weight = gaussian(first + 1.0);
            let weight = first_weight + second_weight;
            offsets[pair] = (first * first_weight + (first + 1.0) * second_weight) / weight.max(f32::MIN_POSITIVE);
            weights[pair] = weight;
            normalization += 2.0 * weight;
        }
        for weight in &mut weights {
            *weight /= normalization;
        }
        Self {
            axis_center: [
                if horizontal { 1.0 } else { 0.0 },
                if horizontal { 0.0 } else { 1.0 },
                1.0 / normalization,
                0.0,
            ],
            offsets,
            weights,
        }
    }
}

#[derive(Clone)]
struct BlurTarget {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    _texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    uav: ID3D11UnorderedAccessView,
}

impl Constants {
    fn new(params: Parameters, region: &Region) -> Self {
        let [_, refraction, distortion, dispersion, edge, _] = params.controls;
        let [width, height] = params.size;
        let px_per_dip = if width > 0.0 {
            params.pixels[0] as f32 / width
        } else {
            1.0
        };
        Self {
            shape: [width, height, params.radius, px_per_dip],
            optics: [
                f32::from(refraction.min(200)) / 100.0,
                f32::from(distortion.min(200)) / 100.0,
                f32::from(dispersion.min(200)) / 100.0,
                f32::from(edge.min(100)) / 100.0,
            ],
            tint: [
                params.tint[0].clamp(0.0, 1.0),
                params.tint[1].clamp(0.0, 1.0),
                params.tint[2].clamp(0.0, 1.0),
                params.tint[3].clamp(0.0, 1.0),
            ],
            uv_origin_x: [region.origin[0], region.origin[1], region.x_axis[0], region.x_axis[1]],
            uv_y: [
                region.y_axis[0],
                region.y_axis[1],
                u8::from(params.native_clip) as f32,
                0.0,
            ],
        }
    }
}

pub(super) struct Optics {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    shader: ID3D11ComputeShader,
    blur_shader: ID3D11ComputeShader,
    constants: ID3D11Buffer,
    blur_constants: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    crop: Option<(u32, u32, DXGI_FORMAT, ID3D11Texture2D)>,
    crop_view: Option<ID3D11ShaderResourceView>,
    region: Option<Region>,
    blur_horizontal: Option<BlurTarget>,
    blur_vertical: Option<BlurTarget>,
    output: Option<(u32, u32, ID3D11Texture2D, ID3D11UnorderedAccessView)>,
    staging: Option<(u32, u32, ID3D11Texture2D)>,
}

impl Optics {
    pub(super) fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Self> {
        unsafe {
            let (mut shader, mut blur_shader, mut constants, mut blur_constants, mut sampler) =
                (None, None, None, None, None);
            device.CreateComputeShader(
                include_bytes!(concat!(env!("OUT_DIR"), "/liquid-glass.cso")),
                None,
                Some(&mut shader),
            )?;
            device.CreateComputeShader(
                include_bytes!(concat!(env!("OUT_DIR"), "/liquid-glass-blur.cso")),
                None,
                Some(&mut blur_shader),
            )?;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<Constants>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut constants),
            )?;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<BlurConstants>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut blur_constants),
            )?;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MinLOD: 0.0,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            Ok(Self {
                device: device.clone(),
                context: context.clone(),
                shader: shader.unwrap(),
                blur_shader: blur_shader.unwrap(),
                constants: constants.unwrap(),
                blur_constants: blur_constants.unwrap(),
                sampler: sampler.unwrap(),
                crop: None,
                crop_view: None,
                region: None,
                blur_horizontal: None,
                blur_vertical: None,
                output: None,
                staging: None,
            })
        }
    }

    fn create_blur_target(&self, width: u32, height: u32) -> Result<BlurTarget> {
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_TYPELESS,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_UNORDERED_ACCESS.0) as u32,
                ..Default::default()
            };
            let (mut texture, mut view, mut uav) = (None, None, None);
            self.device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.unwrap();
            self.device.CreateShaderResourceView(
                &texture,
                Some(&D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_SRV {
                            MostDetailedMip: 0,
                            MipLevels: 1,
                        },
                    },
                }),
                Some(&mut view),
            )?;
            self.device.CreateUnorderedAccessView(
                &texture,
                Some(&D3D11_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_UAV { MipSlice: 0 },
                    },
                }),
                Some(&mut uav),
            )?;
            Ok(BlurTarget {
                width,
                height,
                format: DXGI_FORMAT_R8G8B8A8_TYPELESS,
                _texture: texture,
                view: view.unwrap(),
                uav: uav.unwrap(),
            })
        }
    }

    fn ensure_blur_targets(&mut self, width: u32, height: u32) -> Result<()> {
        let matches = |target: &Option<BlurTarget>| {
            target
                .as_ref()
                .is_some_and(|t| t.width == width && t.height == height && t.format == DXGI_FORMAT_R8G8B8A8_TYPELESS)
        };
        if !matches(&self.blur_horizontal) || !matches(&self.blur_vertical) {
            self.blur_horizontal = Some(self.create_blur_target(width, height)?);
            self.blur_vertical = Some(self.create_blur_target(width, height)?);
        }
        Ok(())
    }

    fn blur_pass(&self, params: Parameters, source: &ID3D11ShaderResourceView, target: &BlurTarget, horizontal: bool) {
        let constants = BlurConstants::new(params, horizontal);
        unsafe {
            self.context
                .UpdateSubresource(&self.blur_constants, 0, None, (&raw const constants).cast(), 0, 0);
            self.context.CSSetShader(&self.blur_shader, None);
            self.context
                .CSSetConstantBuffers(1, Some(&[Some(self.blur_constants.clone())]));
            self.context.CSSetShaderResources(0, Some(&[Some(source.clone())]));
            self.context.CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            let uav = Some(target.uav.clone());
            self.context.CSSetUnorderedAccessViews(0, 1, Some(&uav), None);
            self.context
                .Dispatch(target.width.div_ceil(8), target.height.div_ceil(8), 1);
            self.context.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
            self.context.CSSetShaderResources(0, Some(&[None]));
        }
    }

    pub(super) fn render(&mut self, texture: &ID3D11Texture2D, region: Region, params: Parameters) -> Result<Vec<u8>> {
        if params.pixels[0] == 0 || params.pixels[1] == 0 {
            return Err(Error::new(HRESULT(0x80070057u32 as i32), "Optics output size is empty"));
        }
        let crop_width = region.crop.right.saturating_sub(region.crop.left);
        let crop_height = region.crop.bottom.saturating_sub(region.crop.top);
        if crop_width == 0 || crop_height == 0 {
            return Err(Error::new(HRESULT(0x80070057u32 as i32), "Optics source crop is empty"));
        }
        let mut source_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut source_desc) };
        if region.crop.right > source_desc.Width || region.crop.bottom > source_desc.Height {
            return Err(Error::new(
                HRESULT(0x80070057u32 as i32),
                "Optics source crop exceeds texture",
            ));
        }

        unsafe {
            let crop =
                if self.crop.as_ref().is_none_or(|(w, h, format, _)| {
                    *w != crop_width || *h != crop_height || *format != source_desc.Format
                }) {
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: crop_width,
                        Height: crop_height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_TYPELESS,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        ..Default::default()
                    };
                    let (mut crop, mut view) = (None, None);
                    self.device.CreateTexture2D(&desc, None, Some(&mut crop))?;
                    let crop = crop.unwrap();
                    self.device.CreateShaderResourceView(
                        &crop,
                        Some(&D3D11_SHADER_RESOURCE_VIEW_DESC {
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
                            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                                Texture2D: D3D11_TEX2D_SRV {
                                    MostDetailedMip: 0,
                                    MipLevels: 1,
                                },
                            },
                        }),
                        Some(&mut view),
                    )?;
                    self.crop = Some((crop_width, crop_height, source_desc.Format, crop));
                    self.crop_view = view;
                    self.crop.as_ref().unwrap().3.clone()
                } else {
                    self.crop.as_ref().unwrap().3.clone()
                };
            self.context
                .CopySubresourceRegion(&crop, 0, 0, 0, 0, texture, 0, Some(&region.crop));
        }
        self.region = Some(region);
        self.render_crop(params, &region)
    }

    /// Re-renders the last copied desktop crop after settings change without acquiring a new frame.
    pub(super) fn repaint(&mut self, params: Parameters) -> Result<Option<Vec<u8>>> {
        let Some(region) = self.region else { return Ok(None) };
        if self.crop.is_none() || self.crop_view.is_none() {
            return Ok(None);
        }
        self.render_crop(params, &region).map(Some)
    }

    fn render_crop(&mut self, params: Parameters, region: &Region) -> Result<Vec<u8>> {
        if params.pixels[0] == 0 || params.pixels[1] == 0 {
            return Err(Error::new(HRESULT(0x80070057u32 as i32), "Optics output size is empty"));
        }
        let [width, height] = params.pixels;
        unsafe {
            let crop_view = self.crop_view.as_ref().unwrap().clone();
            let mut scene_view = crop_view.clone();
            if params.controls[5] > 0 {
                let (crop_width, crop_height, _, _) = self.crop.as_ref().unwrap();
                self.ensure_blur_targets(*crop_width, *crop_height)?;
                let horizontal = self.blur_horizontal.as_ref().unwrap().clone();
                let vertical = self.blur_vertical.as_ref().unwrap().clone();
                self.blur_pass(params, &crop_view, &horizontal, true);
                self.blur_pass(params, &horizontal.view, &vertical, false);
                scene_view = vertical.view;
            }
            let uav = if self
                .output
                .as_ref()
                .is_none_or(|(w, h, _, _)| *w != width || *h != height)
            {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
                    ..Default::default()
                };
                let (mut output, mut uav) = (None, None);
                self.device.CreateTexture2D(&desc, None, Some(&mut output))?;
                let output = output.unwrap();
                self.device.CreateUnorderedAccessView(&output, None, Some(&mut uav))?;
                self.output = Some((width, height, output, uav.unwrap()));
                Some(self.output.as_ref().unwrap().3.clone())
            } else {
                Some(self.output.as_ref().unwrap().3.clone())
            };
            let (stage, stage_width, stage_height) = if self
                .staging
                .as_ref()
                .is_none_or(|(w, h, _)| *w != width || *h != height)
            {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..Default::default()
                };
                let mut staging = None;
                self.device.CreateTexture2D(&desc, None, Some(&mut staging))?;
                self.staging = Some((width, height, staging.unwrap()));
                let (w, h, stage) = self.staging.as_ref().unwrap();
                (stage.clone(), *w, *h)
            } else {
                let (w, h, stage) = self.staging.as_ref().unwrap();
                (stage.clone(), *w, *h)
            };

            let constants = Constants::new(params, region);
            self.context
                .UpdateSubresource(&self.constants, 0, None, (&raw const constants).cast(), 0, 0);
            self.context.CSSetShader(&self.shader, None);
            self.context
                .CSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            self.context.CSSetShaderResources(0, Some(&[Some(scene_view)]));
            self.context.CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.context.CSSetUnorderedAccessViews(0, 1, Some(&uav), None);
            self.context.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
            self.context.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
            self.context.CSSetShaderResources(0, Some(&[None]));
            self.context.CopyResource(&stage, &self.output.as_ref().unwrap().2);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let row_bytes = (stage_width as usize) * 4;
            let mut bytes = vec![0u8; row_bytes * stage_height as usize];
            for row in 0..stage_height as usize {
                std::ptr::copy_nonoverlapping(
                    (mapped.pData as *const u8).add(row * mapped.RowPitch as usize),
                    bytes.as_mut_ptr().add(row * row_bytes),
                    row_bytes,
                );
            }
            self.context.Unmap(&stage, 0);
            Ok(bytes)
        }
    }
}
