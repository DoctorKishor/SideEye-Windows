use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView,
    ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::HMONITOR;

pub struct MonitorDuplicator {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub adapter: IDXGIAdapter1,
    output1: IDXGIOutput1,
    duplication: Option<IDXGIOutputDuplication>,
    desktop_tex: Option<ID3D11Texture2D>,
    desktop_srv: Option<ID3D11ShaderResourceView>,
    width: u32,
    height: u32,
    has_frame: bool,
}

impl MonitorDuplicator {
    pub fn for_monitor(hmonitor: HMONITOR, fallback_rect: RECT) -> Result<Self, String> {
        unsafe {
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().map_err(|e| format!("CreateDXGIFactory1: {e}"))?;

            let mut adapter_idx = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
                adapter_idx += 1;
                let mut output_idx = 0u32;
                while let Ok(output) = adapter.EnumOutputs(output_idx) {
                    output_idx += 1;
                    if let Ok(desc) = output.GetDesc() {
                        if desc.Monitor == hmonitor {
                            let output1: IDXGIOutput1 = output
                                .cast()
                                .map_err(|e| format!("cast IDXGIOutput1: {e}"))?;
                            let mut device = None;
                            let mut context = None;
                            D3D11CreateDevice(
                                &adapter,
                                D3D_DRIVER_TYPE_UNKNOWN,
                                HMODULE::default(),
                                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                                None,
                                D3D11_SDK_VERSION,
                                Some(&mut device),
                                None,
                                Some(&mut context),
                            )
                            .map_err(|e| format!("D3D11CreateDevice: {e}"))?;

                            let device = device.ok_or("D3D11 device null")?;
                            let context = context.ok_or("D3D11 context null")?;

                            let w = (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(1) as u32;
                            let h = (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(1) as u32;

                            let dup = Self {
                                device,
                                context,
                                adapter,
                                output1,
                                duplication: None,
                                desktop_tex: None,
                                desktop_srv: None,
                                width: w,
                                height: h,
                                has_frame: false,
                            };
                            return Ok(dup);
                        }
                    }
                }
            }

            let _ = fallback_rect;
            Err("Monitor output not found in DXGI".to_string())
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn desktop_srv(&self) -> Option<&ID3D11ShaderResourceView> {
        if self.has_frame {
            self.desktop_srv.as_ref()
        } else {
            None
        }
    }

    pub fn release_duplication(&mut self) {
        self.duplication = None;
        self.desktop_tex = None;
        self.desktop_srv = None;
        self.has_frame = false;
    }

    fn recreate_duplication(&mut self) {
        unsafe {
            self.duplication = self.output1.DuplicateOutput(&self.device).ok();
        }
    }

    fn ensure_desktop_texture(&mut self, desc: &D3D11_TEXTURE2D_DESC) {
        let needs_new = self.desktop_tex.as_ref().map_or(true, |t| unsafe {
            let mut cur = D3D11_TEXTURE2D_DESC::default();
            t.GetDesc(&mut cur);
            cur.Width != desc.Width || cur.Height != desc.Height || cur.Format != desc.Format
        });
        if !needs_new {
            return;
        }
        unsafe {
            let mut tex_desc = *desc;
            tex_desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
            tex_desc.Usage = D3D11_USAGE_DEFAULT;
            tex_desc.CPUAccessFlags = 0;
            tex_desc.MiscFlags = 0;
            tex_desc.MipLevels = 1;
            tex_desc.ArraySize = 1;
            if tex_desc.Format == Default::default() {
                tex_desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
            }
            let mut tex = None;
            if self
                .device
                .CreateTexture2D(&tex_desc, None, Some(&mut tex))
                .is_ok()
            {
                if let Some(tex) = tex {
                    let mut srv = None;
                    if self
                        .device
                        .CreateShaderResourceView(&tex, None, Some(&mut srv))
                        .is_ok()
                    {
                        self.desktop_tex = Some(tex);
                        self.desktop_srv = srv;
                    }
                }
            }
        }
    }

    /// Captures the latest desktop frame if available. Reuses the cached texture on timeout.
    pub fn acquire_latest(&mut self) {
        if self.duplication.is_none() {
            self.recreate_duplication();
        }
        let Some(dupl) = self.duplication.take() else {
            return;
        };

        let mut keep_dupl = true;
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            match dupl.AcquireNextFrame(0, &mut info, &mut resource) {
                Ok(()) => {
                    if let Some(res) = resource {
                        if let Ok(tex) = res.cast::<ID3D11Texture2D>() {
                            let mut desc = D3D11_TEXTURE2D_DESC::default();
                            tex.GetDesc(&mut desc);
                            self.ensure_desktop_texture(&desc);
                            if let Some(dst) = self.desktop_tex.as_ref() {
                                self.context.CopyResource(dst, &tex);
                                self.has_frame = true;
                            }
                        }
                    }
                    let _ = dupl.ReleaseFrame();
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    keep_dupl = false;
                    self.has_frame = false;
                }
                Err(_) => {
                    keep_dupl = false;
                }
            }
        }
        if keep_dupl {
            self.duplication = Some(dupl);
        }
    }
}
