use std::ffi::c_void;

use sideeye_core::{badge_visibility, FrontMaskGeometry, ShieldReason, ShieldState};
use windows::core::{Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateDevice, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1PathGeometry1,
    ID2D1SolidColorBrush, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_ROUNDED_RECT,
};
use windows_numerics::Vector2;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_WRITE, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD, D3D11_SAMPLER_DESC, D3D11_TEXTURE2D_DESC,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

static BLUR_HLSL: &str = include_str!("blur.hlsl");

#[repr(C)]
#[derive(Clone, Copy)]
struct BlurParams {
    texel_size: [f32; 2],
    dir: [f32; 2],
    blur_radius: f32,
    strength: f32,
    tint_alpha: f32,
    sweeping: f32,
    mask_start: [f32; 2],
    mask_end: [f32; 2],
    screen_size: [f32; 2],
    has_desktop: f32,
    _pad: f32,
}

struct RenderTargetPair {
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
}

pub struct OverlayRenderer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    _dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    swap_chain: IDXGISwapChain1,
    backbuffer_rtv: ID3D11RenderTargetView,
    d2d_ctx: ID2D1DeviceContext,
    d2d_factory: ID2D1Factory1,
    title_format: IDWriteTextFormat,
    subtitle_format: IDWriteTextFormat,
    vs_fullscreen: ID3D11VertexShader,
    ps_downsample: ID3D11PixelShader,
    ps_blur: ID3D11PixelShader,
    ps_composite: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    cbuffer: ID3D11Buffer,
    rt_a: RenderTargetPair,
    rt_b: RenderTargetPair,
    width: u32,
    height: u32,
    half_w: u32,
    half_h: u32,
    dpi_scale: f32,
    shows_badge: bool,
}

impl OverlayRenderer {
    pub fn new(
        hwnd: HWND,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        width: u32,
        height: u32,
        dpi_scale: f32,
        shows_badge: bool,
    ) -> Result<Self, String> {
        unsafe {
            let dxgi_device: IDXGIDevice = device
                .cast()
                .map_err(|e| format!("cast IDXGIDevice: {e}"))?;
            let adapter = dxgi_device
                .GetAdapter()
                .map_err(|e| format!("GetAdapter: {e}"))?;
            let factory: IDXGIFactory2 = adapter
                .GetParent()
                .map_err(|e| format!("GetParent IDXGIFactory2: {e}"))?;

            let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width.max(1),
                Height: height.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: windows::Win32::Graphics::Dxgi::DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };

            let swap_chain = factory
                .CreateSwapChainForComposition(device, &sc_desc, None)
                .map_err(|e| format!("CreateSwapChainForComposition: {e}"))?;

            let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)
                .map_err(|e| format!("DCompositionCreateDevice: {e}"))?;
            let dcomp_target = dcomp_device
                .CreateTargetForHwnd(hwnd, true)
                .map_err(|e| format!("CreateTargetForHwnd: {e}"))?;
            let dcomp_visual = dcomp_device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual: {e}"))?;
            dcomp_visual
                .SetContent(&swap_chain)
                .map_err(|e| format!("SetContent: {e}"))?;
            dcomp_target
                .SetRoot(&dcomp_visual)
                .map_err(|e| format!("SetRoot: {e}"))?;
            dcomp_device
                .Commit()
                .map_err(|e| format!("DComp Commit: {e}"))?;

            let backbuffer: ID3D11Texture2D = swap_chain
                .GetBuffer(0)
                .map_err(|e| format!("GetBuffer(0): {e}"))?;
            let mut backbuffer_rtv = None;
            device
                .CreateRenderTargetView(&backbuffer, None, Some(&mut backbuffer_rtv))
                .map_err(|e| format!("CreateRenderTargetView: {e}"))?;
            let backbuffer_rtv = backbuffer_rtv.ok_or("backbuffer RTV null")?;

            // Direct2D & DirectWrite setup bound to SwapChain backbuffer.
            let d2d_device: ID2D1Device = D2D1CreateDevice(&dxgi_device, None)
                .map_err(|e| format!("D2D1CreateDevice: {e}"))?;
            let d2d_ctx = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| format!("CreateDeviceContext: {e}"))?;
            let d2d_factory: ID2D1Factory1 = d2d_device
                .GetFactory()
                .and_then(|f| f.cast())
                .map_err(|e| format!("D2D GetFactory: {e}"))?;

            let dxgi_surface: IDXGISurface = backbuffer
                .cast()
                .map_err(|e| format!("cast IDXGISurface: {e}"))?;
            let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let target_bmp = d2d_ctx
                .CreateBitmapFromDxgiSurface(&dxgi_surface, Some(&bmp_props))
                .map_err(|e| format!("CreateBitmapFromDxgiSurface: {e}"))?;
            d2d_ctx.SetTarget(&target_bmp);

            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory: {e}"))?;
            let font_family = to_wide("Segoe UI");
            let locale = to_wide("en-US");
            let title_format = dwrite
                .CreateTextFormat(
                    PCWSTR(font_family.as_ptr()),
                    None,
                    DWRITE_FONT_WEIGHT_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STRETCH_NORMAL,
                    28.0 * dpi_scale,
                    PCWSTR(locale.as_ptr()),
                )
                .map_err(|e| format!("title CreateTextFormat: {e}"))?;
            let _ = title_format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = title_format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let subtitle_format = dwrite
                .CreateTextFormat(
                    PCWSTR(font_family.as_ptr()),
                    None,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    DWRITE_FONT_STYLE_NORMAL,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STRETCH_NORMAL,
                    15.0 * dpi_scale,
                    PCWSTR(locale.as_ptr()),
                )
                .map_err(|e| format!("subtitle CreateTextFormat: {e}"))?;
            let _ = subtitle_format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = subtitle_format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            // Compile shaders.
            let vs_blob = compile_shader("vs_fullscreen\0", "vs_5_0\0")?;
            let ps_down_blob = compile_shader("ps_downsample\0", "ps_5_0\0")?;
            let ps_blur_blob = compile_shader("ps_blur\0", "ps_5_0\0")?;
            let ps_comp_blob = compile_shader("ps_composite\0", "ps_5_0\0")?;

            let mut vs_fullscreen = None;
            device
                .CreateVertexShader(blob_slice(&vs_blob), None, Some(&mut vs_fullscreen))
                .map_err(|e| format!("CreateVertexShader: {e}"))?;
            let mut ps_downsample = None;
            device
                .CreatePixelShader(blob_slice(&ps_down_blob), None, Some(&mut ps_downsample))
                .map_err(|e| format!("CreatePixelShader downsample: {e}"))?;
            let mut ps_blur = None;
            device
                .CreatePixelShader(blob_slice(&ps_blur_blob), None, Some(&mut ps_blur))
                .map_err(|e| format!("CreatePixelShader blur: {e}"))?;
            let mut ps_composite = None;
            device
                .CreatePixelShader(blob_slice(&ps_comp_blob), None, Some(&mut ps_composite))
                .map_err(|e| format!("CreatePixelShader composite: {e}"))?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device
                .CreateSamplerState(&samp_desc, Some(&mut sampler))
                .map_err(|e| format!("CreateSamplerState: {e}"))?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<BlurParams>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cbuffer = None;
            device
                .CreateBuffer(&cb_desc, None, Some(&mut cbuffer))
                .map_err(|e| format!("CreateBuffer cbuffer: {e}"))?;

            let (half_w, half_h) = blur_rt_size(width, height);
            let rt_a = create_rt_pair(device, half_w, half_h)?;
            let rt_b = create_rt_pair(device, half_w, half_h)?;

            Ok(Self {
                device: device.clone(),
                context: context.clone(),
                _dcomp_device: dcomp_device,
                _dcomp_target: dcomp_target,
                _dcomp_visual: dcomp_visual,
                swap_chain,
                backbuffer_rtv,
                d2d_ctx,
                d2d_factory,
                title_format,
                subtitle_format,
                vs_fullscreen: vs_fullscreen.unwrap(),
                ps_downsample: ps_downsample.unwrap(),
                ps_blur: ps_blur.unwrap(),
                ps_composite: ps_composite.unwrap(),
                sampler: sampler.unwrap(),
                cbuffer: cbuffer.unwrap(),
                rt_a,
                rt_b,
                width: width.max(1),
                height: height.max(1),
                half_w,
                half_h,
                dpi_scale,
                shows_badge,
            })
        }
    }

    pub fn render(
        &self,
        desktop_srv: Option<&ID3D11ShaderResourceView>,
        state: &ShieldState,
        max_radius: f64,
    ) {
        let mask_geom = state.front_mask_geometry(self.width as f64, self.height as f64);
        self.render_with_mask(desktop_srv, state, max_radius, mask_geom, state.hiddenness(), false);
    }

    pub fn render_with_mask(
        &self,
        desktop_srv: Option<&ID3D11ShaderResourceView>,
        state: &ShieldState,
        max_radius: f64,
        mask_geom: FrontMaskGeometry,
        badge_hiddenness: f64,
        force_badge: bool,
    ) {
        let sweeping = state.is_sweeping();
        let strength = state.strength() as f32;
        let blur_radius = (max_radius * state.strength()) as f32;

        let mut params = BlurParams {
            texel_size: [1.0 / self.half_w as f32, 1.0 / self.half_h as f32],
            dir: [1.0, 0.0],
            blur_radius,
            strength,
            tint_alpha: (ShieldState::FULL_TINT as f32) * strength,
            sweeping: if sweeping { 1.0 } else { 0.0 },
            mask_start: [mask_geom.start_x as f32, mask_geom.start_y as f32],
            mask_end: [mask_geom.end_x as f32, mask_geom.end_y as f32],
            screen_size: [self.width as f32, self.height as f32],
            has_desktop: if desktop_srv.is_some() { 1.0 } else { 0.0 },
            _pad: 0.0,
        };

        unsafe {
            let ctx = &self.context;
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&self.vs_fullscreen, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

            let half_vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: self.half_w as f32,
                Height: self.half_h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            let full_vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: self.width as f32,
                Height: self.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };

            if let Some(srv) = desktop_srv {
                // 1. Downsample desktop to rt_a
                ctx.RSSetViewports(Some(&[half_vp]));
                ctx.OMSetRenderTargets(Some(&[Some(self.rt_a.rtv.clone())]), None);
                ctx.PSSetShader(&self.ps_downsample, None);
                ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
                ctx.Draw(3, 0);
                ctx.PSSetShaderResources(0, Some(&[None]));

                // 2. Horizontal blur rt_a -> rt_b
                params.dir = [1.0, 0.0];
                self.upload_cbuffer(&params);
                ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
                ctx.OMSetRenderTargets(Some(&[Some(self.rt_b.rtv.clone())]), None);
                ctx.PSSetShader(&self.ps_blur, None);
                ctx.PSSetShaderResources(0, Some(&[Some(self.rt_a.srv.clone())]));
                ctx.Draw(3, 0);
                ctx.PSSetShaderResources(0, Some(&[None]));

                // 3. Vertical blur rt_b -> rt_a
                params.dir = [0.0, 1.0];
                self.upload_cbuffer(&params);
                ctx.OMSetRenderTargets(Some(&[Some(self.rt_a.rtv.clone())]), None);
                ctx.PSSetShaderResources(0, Some(&[Some(self.rt_b.srv.clone())]));
                ctx.Draw(3, 0);
                ctx.PSSetShaderResources(0, Some(&[None]));
            }

            // 4. Composite blurred + frontMask onto SwapChain backbuffer
            self.upload_cbuffer(&params);
            ctx.RSSetViewports(Some(&[full_vp]));
            ctx.OMSetRenderTargets(Some(&[Some(self.backbuffer_rtv.clone())]), None);
            ctx.ClearRenderTargetView(&self.backbuffer_rtv, &[0.0, 0.0, 0.0, 0.0]);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
            ctx.PSSetShader(&self.ps_composite, None);
            if desktop_srv.is_some() {
                ctx.PSSetShaderResources(0, Some(&[Some(self.rt_a.srv.clone())]));
            }
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);

            // 5. Centered Shield Badge via Direct2D/DirectWrite
            if self.shows_badge || force_badge {
                let vis = badge_visibility(badge_hiddenness) as f32;
                if vis > 0.002 {
                    self.draw_badge(state.reason(), vis);
                }
            }

            let _ = self.swap_chain.Present(0, DXGI_PRESENT(0));
            let _ = self.device.GetImmediateContext();
        }
    }

    unsafe fn upload_cbuffer(&self, params: &BlurParams) {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if self
            .context
            .Map(&self.cbuffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
            .is_ok()
        {
            std::ptr::copy_nonoverlapping(
                params as *const BlurParams as *const c_void,
                mapped.pData,
                std::mem::size_of::<BlurParams>(),
            );
            self.context.Unmap(&self.cbuffer, 0);
        }
    }

    unsafe fn draw_badge(&self, reason: ShieldReason, vis: f32) {
        let ctx = &self.d2d_ctx;
        ctx.BeginDraw();

        let scale = (0.92 + 0.08 * vis) * self.dpi_scale;
        let card_w = 380.0 * scale;
        let card_h = 190.0 * scale;
        let cx = self.width as f32 * 0.5;
        let cy = self.height as f32 * 0.5;

        let rect = D2D_RECT_F {
            left: cx - card_w * 0.5,
            top: cy - card_h * 0.5,
            right: cx + card_w * 0.5,
            bottom: cy + card_h * 0.5,
        };
        let rrect = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 30.0 * scale,
            radiusY: 30.0 * scale,
        };

        let bg_color = if reason == ShieldReason::Intruder {
            D2D1_COLOR_F {
                r: 0.75,
                g: 0.10,
                b: 0.15,
                a: 0.78 * vis,
            }
        } else {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.52 * vis,
            }
        };
        let border_color = D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.18 * vis,
        };
        let text_color = D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: vis,
        };
        let sub_color = D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.75 * vis,
        };

        if let (Ok(bg_brush), Ok(border_brush), Ok(text_brush), Ok(sub_brush)) = (
            ctx.CreateSolidColorBrush(&bg_color, None),
            ctx.CreateSolidColorBrush(&border_color, None),
            ctx.CreateSolidColorBrush(&text_color, None),
            ctx.CreateSolidColorBrush(&sub_color, None),
        ) {
            ctx.FillRoundedRectangle(&rrect, &bg_brush);
            ctx.DrawRoundedRectangle(&rrect, &border_brush, 1.0 * scale, None);

            // Vector badge icon centered above the title.
            self.draw_badge_icon(reason, cx, cy - 42.0 * scale, scale, &text_brush);

            let (title, subtitle) = match reason {
                ShieldReason::Intruder => (
                    "Side eye detected",
                    "Someone else is looking at your screen",
                ),
                ShieldReason::Absent => (
                    "Screen hidden",
                    "Come back to pick up where you left off",
                ),
                ShieldReason::LookingAway | ShieldReason::None => (
                    "Screen hidden",
                    "Look back to pick up where you left off",
                ),
            };

            let title_w = to_wide(title);
            let title_rect = D2D_RECT_F {
                left: rect.left + 16.0 * scale,
                top: cy - 6.0 * scale,
                right: rect.right - 16.0 * scale,
                bottom: cy + 32.0 * scale,
            };
            ctx.DrawText(
                &title_w[..title_w.len() - 1],
                &self.title_format,
                &title_rect,
                &text_brush,
                Default::default(),
                Default::default(),
            );

            let sub_w = to_wide(subtitle);
            let sub_rect = D2D_RECT_F {
                left: rect.left + 16.0 * scale,
                top: cy + 34.0 * scale,
                right: rect.right - 16.0 * scale,
                bottom: cy + 64.0 * scale,
            };
            ctx.DrawText(
                &sub_w[..sub_w.len() - 1],
                &self.subtitle_format,
                &sub_rect,
                &sub_brush,
                Default::default(),
                Default::default(),
            );
        }

        let _ = ctx.EndDraw(None, None);
    }

    unsafe fn draw_badge_icon(
        &self,
        reason: ShieldReason,
        cx: f32,
        cy: f32,
        scale: f32,
        brush: &ID2D1SolidColorBrush,
    ) {
        let ctx = &self.d2d_ctx;
        let stroke = 3.0 * scale;
        match reason {
            ShieldReason::Absent => {
                // Padlock icon
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - 14.0 * scale,
                        top: cy - 2.0 * scale,
                        right: cx + 14.0 * scale,
                        bottom: cy + 18.0 * scale,
                    },
                    radiusX: 4.0 * scale,
                    radiusY: 4.0 * scale,
                };
                ctx.FillRoundedRectangle(&body, brush);
                if let Ok(path) = self.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(
                            Vector2 {
                                X: cx - 8.5 * scale,
                                Y: cy - 2.0 * scale,
                            },
                            Default::default(),
                        );
                        sink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
                            point: Vector2 {
                                X: cx + 8.5 * scale,
                                Y: cy - 2.0 * scale,
                            },
                            size: D2D_SIZE_F {
                                width: 8.5 * scale,
                                height: 11.0 * scale,
                            },
                            rotationAngle: 0.0,
                            sweepDirection:
                                windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_CLOCKWISE,
                            arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_SMALL,
                        });
                        sink.EndFigure(Default::default());
                        let _ = sink.Close();
                        ctx.DrawGeometry(&path, brush, stroke, None);
                    }
                }
            }
            ShieldReason::Intruder => {
                // Two eyes side-by-side
                for dx in [-15.0 * scale, 15.0 * scale] {
                    self.draw_eye_outline(cx + dx, cy, 12.0 * scale, stroke * 0.85, brush);
                }
            }
            ShieldReason::LookingAway | ShieldReason::None => {
                // Eye with diagonal slash
                self.draw_eye_outline(cx, cy, 18.0 * scale, stroke, brush);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - 16.0 * scale,
                        Y: cy + 14.0 * scale,
                    },
                    Vector2 {
                        X: cx + 16.0 * scale,
                        Y: cy - 14.0 * scale,
                    },
                    brush,
                    stroke,
                    None,
                );
            }
        }
    }

    unsafe fn draw_eye_outline(
        &self,
        cx: f32,
        cy: f32,
        half_w: f32,
        stroke: f32,
        brush: &ID2D1SolidColorBrush,
    ) {
        let Ok(path): Result<ID2D1PathGeometry1, _> = self.d2d_factory.CreatePathGeometry() else {
            return;
        };
        if let Ok(sink) = path.Open() {
            let h = half_w * 0.72;
            sink.BeginFigure(
                Vector2 {
                    X: cx - half_w,
                    Y: cy,
                },
                Default::default(),
            );
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: Vector2 {
                    X: cx - half_w * 0.45,
                    Y: cy - h,
                },
                point2: Vector2 {
                    X: cx + half_w * 0.45,
                    Y: cy - h,
                },
                point3: Vector2 {
                    X: cx + half_w,
                    Y: cy,
                },
            });
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: Vector2 {
                    X: cx + half_w * 0.45,
                    Y: cy + h,
                },
                point2: Vector2 {
                    X: cx - half_w * 0.45,
                    Y: cy + h,
                },
                point3: Vector2 {
                    X: cx - half_w,
                    Y: cy,
                },
            });
            sink.EndFigure(windows::Win32::Graphics::Direct2D::Common::D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.d2d_ctx.DrawGeometry(&path, brush, stroke, None);
        }
        let pupil = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: half_w * 0.28,
            radiusY: half_w * 0.28,
        };
        self.d2d_ctx.FillEllipse(&pupil, brush);
    }
}

unsafe fn create_rt_pair(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<RenderTargetPair, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width.max(1),
        Height: height.max(1),
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        ..Default::default()
    };
    let mut tex = None;
    device
        .CreateTexture2D(&desc, None, Some(&mut tex))
        .map_err(|e| format!("CreateTexture2D RT: {e}"))?;
    let tex = tex.ok_or("RT texture null")?;
    let mut rtv = None;
    device
        .CreateRenderTargetView(&tex, None, Some(&mut rtv))
        .map_err(|e| format!("CreateRenderTargetView RT: {e}"))?;
    let mut srv = None;
    device
        .CreateShaderResourceView(&tex, None, Some(&mut srv))
        .map_err(|e| format!("CreateShaderResourceView RT: {e}"))?;
    Ok(RenderTargetPair {
        rtv: rtv.unwrap(),
        srv: srv.unwrap(),
    })
}

unsafe fn compile_shader(entry: &str, target: &str) -> Result<ID3DBlob, String> {
    let mut blob = None;
    let mut err_blob = None;
    let res = D3DCompile(
        BLUR_HLSL.as_ptr() as *const c_void,
        BLUR_HLSL.len(),
        PCSTR::null(),
        None,
        None,
        PCSTR(entry.as_ptr()),
        PCSTR(target.as_ptr()),
        0,
        0,
        &mut blob,
        Some(&mut err_blob),
    );
    if res.is_err() {
        let msg = err_blob
            .map(|b| {
                let slice =
                    std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize());
                String::from_utf8_lossy(slice).into_owned()
            })
            .unwrap_or_else(|| "unknown HLSL error".to_string());
        return Err(format!("D3DCompile({entry}): {msg}"));
    }
    blob.ok_or_else(|| "D3DCompile returned null blob".to_string())
}

unsafe fn blob_slice(blob: &ID3DBlob) -> &[u8] {
    std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
}

pub(crate) fn blur_rt_size(width: u32, height: u32) -> (u32, u32) {
    ((width / 4).max(1), (height / 4).max(1))
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::blur_rt_size;

    #[test]
    fn blur_rt_size_uses_quarter_resolution() {
        assert_eq!(blur_rt_size(1920, 1080), (480, 270));
        assert_eq!(blur_rt_size(2, 2), (1, 1));
    }
}
