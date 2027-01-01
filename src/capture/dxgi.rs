use super::geometry::{
    blit_bgra_region, validate_dxgi_surface_bounds, virtual_desktop_bounds, DEFAULT_DPI,
};
use super::types::{
    CaptureBackend, CaptureError, CaptureTiming, FrameBuffer, MonitorInfo, RectI,
};
use std::ffi::c_void;
use std::time::Instant;
use windows::core::{Interface, HRESULT};
use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    IDXGIResource, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, ReleaseDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFOEXW, SRCCOPY,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

const MONITORINFOF_PRIMARY_FLAG: u32 = 1;

struct OutputDupState {
    bounds: RectI,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output1: IDXGIOutput1,
    duplication: Option<IDXGIOutputDuplication>,
    /// Single staging texture serves both fresh readback and static-desktop reuse (saves 14.7 MB on 1440p).
    staging_tex: Option<ID3D11Texture2D>,
    has_cached_frame: bool,
    width: u32,
    height: u32,
}

impl OutputDupState {
    fn ensure_duplication(&mut self) -> Result<(), HRESULT> {
        if self.duplication.is_some() {
            return Ok(());
        }
        let dup = unsafe { self.output1.DuplicateOutput(&self.device)? };
        self.duplication = Some(dup);
        self.has_cached_frame = false;
        Ok(())
    }

    fn ensure_textures(&mut self, desc: &D3D11_TEXTURE2D_DESC) -> Result<(), HRESULT> {
        let needs_alloc = self.width != desc.Width
            || self.height != desc.Height
            || self.staging_tex.is_none();
        if !needs_alloc {
            return Ok(());
        }

        let mut staging_desc = *desc;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.BindFlags = 0;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        staging_desc.MiscFlags = 0;
        staging_desc.ArraySize = 1;
        staging_desc.MipLevels = 1;

        let mut staging_tex = None;
        unsafe {
            self.device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging_tex))?;
        }
        self.staging_tex = staging_tex;
        self.width = desc.Width;
        self.height = desc.Height;
        self.has_cached_frame = false;
        Ok(())
    }

    fn reset_duplication(&mut self) {
        self.duplication = None;
        self.has_cached_frame = false;
    }

    /// Captures this output into `dst` (virtual desktop coordinates).
    /// Returns `(backend, acquire_us, copy_us)`.
    fn capture_into(
        &mut self,
        dst: &mut [u8],
        dst_bounds: RectI,
    ) -> Result<(CaptureBackend, u64, u64), CaptureError> {
        // Wait for a genuine presented frame (skipping pointer-only LastPresentTime == 0 updates).
        let mut waited_unpresented = 0u32;
        let mut access_retried = false;
        for _attempt in 0..8 {
            if let Err(err) = self.ensure_duplication() {
                if !access_retried {
                    access_retried = true;
                    self.reset_duplication();
                    continue;
                }
                return Err(CaptureError::Win32(format!(
                    "DuplicateOutput failed: {err}"
                )));
            }

            let t_acq = Instant::now();
            let timeout_ms = if self.has_cached_frame { 0 } else { 50 };
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;

            let acq_res = {
                let dup = self.duplication.as_ref().expect("duplication ensured");
                unsafe { dup.AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource) }
            };
            let acquire_us = t_acq.elapsed().as_micros() as u64;

            match acq_res {
                Ok(()) => {
                    // Pointer-only / unpresented frame: LastPresentTime == 0 means the image texture
                    // was NOT updated by DWM (often solid black on initial call!).
                    if frame_info.LastPresentTime == 0 {
                        if let Some(dup) = self.duplication.as_ref() {
                            unsafe {
                                let _ = dup.ReleaseFrame();
                            }
                        }
                        if self.has_cached_frame {
                            let t_copy = Instant::now();
                            self.map_staging_to_dst(dst, dst_bounds)?;
                            let copy_us = t_copy.elapsed().as_micros() as u64;
                            return Ok((CaptureBackend::DxgiCached, acquire_us, copy_us));
                        }
                        waited_unpresented += 1;
                        if waited_unpresented < 6 {
                            std::thread::sleep(std::time::Duration::from_millis(16));
                            continue;
                        }
                        return Err(CaptureError::Win32(
                            "DXGI returned only LastPresentTime==0 frames".into(),
                        ));
                    }

                    let res = match resource {
                        Some(r) => r,
                        None => {
                            if let Some(dup) = self.duplication.as_ref() {
                                unsafe {
                                    let _ = dup.ReleaseFrame();
                                }
                            }
                            return Err(CaptureError::Win32(
                                "AcquireNextFrame returned null resource".into(),
                            ));
                        }
                    };
                    let tex: ID3D11Texture2D = match res.cast() {
                        Ok(t) => t,
                        Err(e) => {
                            if let Some(dup) = self.duplication.as_ref() {
                                unsafe {
                                    let _ = dup.ReleaseFrame();
                                }
                            }
                            return Err(CaptureError::Win32(format!(
                                "resource cast to Texture2D failed: {e}"
                            )));
                        }
                    };

                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    unsafe { tex.GetDesc(&mut desc) };
                    if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                        if let Some(dup) = self.duplication.as_ref() {
                            unsafe {
                                let _ = dup.ReleaseFrame();
                            }
                        }
                        return Err(CaptureError::Win32(format!(
                            "unsupported DXGI format: {:?}",
                            desc.Format
                        )));
                    }

                    if let Err(e) = self.ensure_textures(&desc) {
                        if let Some(dup) = self.duplication.as_ref() {
                            unsafe {
                                let _ = dup.ReleaseFrame();
                            }
                        }
                        return Err(CaptureError::Win32(format!(
                            "staging texture alloc failed: {e}"
                        )));
                    }

                    let t_copy = Instant::now();
                    let copy_result = self.copy_fresh_to_dst(&tex, dst, dst_bounds);
                    if let Some(dup) = self.duplication.as_ref() {
                        unsafe {
                            let _ = dup.ReleaseFrame();
                        }
                    }
                    let copy_us = t_copy.elapsed().as_micros() as u64;
                    copy_result?;
                    self.has_cached_frame = true;
                    return Ok((CaptureBackend::DxgiFresh, acquire_us, copy_us));
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    if self.has_cached_frame {
                        let t_copy = Instant::now();
                        self.map_staging_to_dst(dst, dst_bounds)?;
                        let copy_us = t_copy.elapsed().as_micros() as u64;
                        return Ok((CaptureBackend::DxgiCached, acquire_us, copy_us));
                    }
                    return Err(CaptureError::Win32(
                        "DXGI_ERROR_WAIT_TIMEOUT without cached frame".into(),
                    ));
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST && !access_retried => {
                    access_retried = true;
                    self.reset_duplication();
                    continue;
                }
                Err(e) => {
                    return Err(CaptureError::Win32(format!(
                        "AcquireNextFrame failed: {e}"
                    )));
                }
            }
        }
        Err(CaptureError::Win32("DXGI retry exhausted".into()))
    }

    fn copy_fresh_to_dst(
        &self,
        src_tex: &ID3D11Texture2D,
        dst: &mut [u8],
        dst_bounds: RectI,
    ) -> Result<(), CaptureError> {
        let staging = self
            .staging_tex
            .as_ref()
            .ok_or_else(|| CaptureError::Win32("staging texture missing".into()))?;
        unsafe {
            let src_res: ID3D11Resource = src_tex
                .cast()
                .map_err(|e| CaptureError::Win32(e.to_string()))?;
            let staging_res: ID3D11Resource = staging
                .cast()
                .map_err(|e| CaptureError::Win32(e.to_string()))?;
            self.context.CopyResource(&staging_res, &src_res);
        }
        self.map_staging_to_dst(dst, dst_bounds)
    }

    fn map_staging_to_dst(
        &self,
        dst: &mut [u8],
        dst_bounds: RectI,
    ) -> Result<(), CaptureError> {
        let staging = self
            .staging_tex
            .as_ref()
            .ok_or_else(|| CaptureError::Win32("staging texture missing".into()))?;
        unsafe {
            let staging_res: ID3D11Resource = staging
                .cast()
                .map_err(|e| CaptureError::Win32(e.to_string()))?;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| CaptureError::Win32(format!("Map staging texture failed: {e}")))?;

            let row_pitch = mapped.RowPitch as usize;
            if !validate_dxgi_surface_bounds(self.width, self.height, self.bounds, row_pitch) {
                self.context.Unmap(&staging_res, 0);
                return Err(CaptureError::Win32(
                    "DXGI surface dimensions differ from monitor bounds (rotated or resized)"
                        .into(),
                ));
            }
            let total_bytes = row_pitch * self.height as usize;
            let src_slice = std::slice::from_raw_parts(mapped.pData as *const u8, total_bytes);
            blit_bgra_region(dst, dst_bounds, src_slice, self.bounds, row_pitch);

            self.context.Unmap(&staging_res, 0);
        }
        Ok(())
    }

    /// Release the CPU-mappable staging texture when idle to keep tray RAM minimal.
    #[allow(dead_code)]
    fn drop_staging(&mut self) {
        self.staging_tex = None;
    }
}

/// Pre-warmed DXGI Desktop Duplication session across all attached outputs.
pub struct DxgiSession {
    monitors: Vec<MonitorInfo>,
    virtual_bounds: RectI,
    outputs: Vec<OutputDupState>,
}

impl DxgiSession {
    /// Initializes monitors and pre-warms D3D11 + DXGI duplication outputs.
    pub fn prewarm() -> Result<Self, CaptureError> {
        let monitors = enumerate_monitors();
        if monitors.is_empty() {
            return Err(CaptureError::NoOutputs);
        }
        let virtual_bounds = virtual_desktop_bounds(&monitors);
        let outputs = init_dxgi_outputs().unwrap_or_default();
        Ok(Self {
            monitors,
            virtual_bounds,
            outputs,
        })
    }

    pub fn monitors(&self) -> &[MonitorInfo] {
        &self.monitors
    }

    pub fn virtual_bounds(&self) -> RectI {
        self.virtual_bounds
    }

    pub fn refresh_monitors(&mut self) {
        let latest = enumerate_monitors();
        if !latest.is_empty() {
            self.virtual_bounds = virtual_desktop_bounds(&latest);
            if latest != self.monitors {
                self.monitors = latest;
                self.outputs = init_dxgi_outputs().unwrap_or_default();
            }
        }
    }

    /// Captures the full virtual desktop into a caller-provided reusable buffer (zero page-fault churn).
    pub fn freeze_desktop_into(
        &mut self,
        frame: &mut FrameBuffer,
    ) -> Result<CaptureTiming, CaptureError> {
        let total_start = Instant::now();
        let vb = self.virtual_bounds;
        if vb.is_empty() {
            return Err(CaptureError::NoOutputs);
        }
        let target_len = (vb.width() as usize) * (vb.height() as usize) * 4;
        if frame.width != vb.width() as u32
            || frame.height != vb.height() as u32
            || frame.origin_x != vb.left
            || frame.origin_y != vb.top
            || frame.pixels.len() != target_len
        {
            *frame = FrameBuffer::new(vb.width() as u32, vb.height() as u32, vb.left, vb.top);
        }

        if !self.outputs.is_empty() && self.outputs.len() == self.monitors.len() {
            let mut acquire_us = 0u64;
            let mut copy_us = 0u64;
            let mut last_backend = CaptureBackend::DxgiFresh;
            let mut any_failed = false;

            let num_outputs = self.outputs.len();
            for out in &mut self.outputs {
                match out.capture_into(&mut frame.pixels, vb) {
                    Ok((backend, acq, cp)) => {
                        acquire_us += acq;
                        copy_us += cp;
                        last_backend = backend;
                    }
                    Err(_) => {
                        if capture_region_gdi_into(&mut frame.pixels, vb, out.bounds).is_err() {
                            any_failed = true;
                        } else {
                            last_backend = if num_outputs > 1 {
                                CaptureBackend::Composite
                            } else {
                                CaptureBackend::GdiBitBlt
                            };
                        }
                    }
                }
            }

            if !any_failed {
                return Ok(CaptureTiming {
                    backend: last_backend,
                    total_us: total_start.elapsed().as_micros() as u64,
                    acquire_us,
                    copy_us,
                });
            }
        }

        let t_copy = Instant::now();
        capture_region_gdi_into(&mut frame.pixels, vb, vb)?;
        let copy_us = t_copy.elapsed().as_micros() as u64;
        Ok(CaptureTiming {
            backend: CaptureBackend::GdiBitBlt,
            total_us: total_start.elapsed().as_micros() as u64,
            acquire_us: 0,
            copy_us,
        })
    }

    /// Captures the full virtual desktop as quickly as possible using safe zero-initialized allocation.
    /// Falls back to GDI `BitBlt` cleanly for any output where DXGI is unavailable.
    pub fn freeze_desktop(&mut self) -> Result<(FrameBuffer, CaptureTiming), CaptureError> {
        let vb = self.virtual_bounds;
        if vb.is_empty() {
            return Err(CaptureError::NoOutputs);
        }
        let mut frame = FrameBuffer::new(vb.width() as u32, vb.height() as u32, vb.left, vb.top);
        let timing = self.freeze_desktop_into(&mut frame)?;
        Ok((frame, timing))
    }

    /// Captures once and forces a fresh alpha=255 pass only if needed (DXGI frames occasionally leave alpha=0).
    pub fn freeze_desktop_opaque(&mut self) -> Result<(FrameBuffer, CaptureTiming), CaptureError> {
        let (mut frame, timing) = self.freeze_desktop()?;
        // DXGI desktop surfaces sometimes store arbitrary/zero alpha bytes; force opaque for PNG/clipboard.
        force_opaque_alpha(&mut frame.pixels);
        Ok((frame, timing))
    }

    /// Marks any cached DXGI staging frame stale so the next capture must acquire a fresh desktop frame.
    pub fn invalidate_cache(&mut self) {
        for out in &mut self.outputs {
            out.has_cached_frame = false;
        }
    }

    /// Ensures the staging texture holds a real presented desktop frame on hybrid GPUs.
    pub fn prime_first_frame(&mut self) -> Result<(), CaptureError> {
        let _ = self.freeze_desktop()?;
        Ok(())
    }
}

/// Counts sampled non-black pixels `(non_black, total)` to detect blank/uninitialized frames.
pub fn sample_non_black(frame: &FrameBuffer) -> (usize, usize) {
    if frame.width == 0 || frame.height == 0 {
        return (0, 0);
    }
    let step_x = (frame.width / 32).max(1) as usize;
    let step_y = (frame.height / 18).max(1) as usize;
    let mut non_black = 0usize;
    let mut total = 0usize;
    let mut y = 0usize;
    while y < frame.height as usize {
        let mut x = 0usize;
        while x < frame.width as usize {
            let off = (y * frame.width as usize + x) * 4;
            if frame.pixels[off] > 0 || frame.pixels[off + 1] > 0 || frame.pixels[off + 2] > 0 {
                non_black += 1;
            }
            total += 1;
            x += step_x;
        }
        y += step_y;
    }
    (non_black, total)
}

/// Forces every BGRA pixel's alpha channel to 255 using word-wide `u64` OR.
pub fn force_opaque_alpha(bgra: &mut [u8]) {
    const ALPHA_MASK_U64: u64 = 0xFF00_0000_FF00_0000;
    let mut chunks = bgra.chunks_exact_mut(8);
    for chunk in &mut chunks {
        let word = u64::from_ne_bytes(chunk.try_into().unwrap());
        chunk.copy_from_slice(&(word | ALPHA_MASK_U64).to_ne_bytes());
    }
    let rem = chunks.into_remainder();
    for px in rem.chunks_exact_mut(4) {
        px[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn force_opaque_alpha_handles_aligned_and_unaligned_lengths() {
        for len in [0usize, 1, 3, 4, 7, 8, 9, 12, 15, 16, 20, 100, 1028] {
            let mut buf: Vec<u8> = (0..len).map(|i| (i * 13 % 251) as u8).collect();
            let orig = buf.clone();
            force_opaque_alpha(&mut buf);
            let full_pixels = len / 4;
            for p in 0..full_pixels {
                let off = p * 4;
                assert_eq!(buf[off], orig[off], "len={len} B altered at px {p}");
                assert_eq!(buf[off + 1], orig[off + 1], "len={len} G altered at px {p}");
                assert_eq!(buf[off + 2], orig[off + 2], "len={len} R altered at px {p}");
                assert_eq!(buf[off + 3], 255, "len={len} A not opaque at px {p}");
            }
            for i in (full_pixels * 4)..len {
                assert_eq!(buf[i], orig[i], "len={len} trailing byte {i} altered");
            }
        }
    }
}

pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(monitor_enum_proc),
            LPARAM(&mut monitors as *mut Vec<MonitorInfo> as isize),
        );
    }
    monitors
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _).as_bool() {
        let rc = info.monitorInfo.rcMonitor;
        let mut dpi_x = DEFAULT_DPI;
        let mut dpi_y = DEFAULT_DPI;
        let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let name_end = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let device_name = String::from_utf16_lossy(&info.szDevice[..name_end]);
        list.push(MonitorInfo {
            device_name,
            bounds: RectI::new(rc.left, rc.top, rc.right, rc.bottom),
            dpi_x,
            dpi_y,
            is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0,
        });
    }
    BOOL(1)
}

fn init_dxgi_outputs() -> Result<Vec<OutputDupState>, HRESULT> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut states = Vec::new();
    let mut adapter_idx = 0u32;

    loop {
        let adapter: IDXGIAdapter1 = match unsafe { factory.EnumAdapters1(adapter_idx) } {
            Ok(a) => a,
            Err(_) => break,
        };
        adapter_idx += 1;

        let mut output_idx = 0u32;
        let mut adapter_outputs = Vec::new();
        loop {
            let output = match unsafe { adapter.EnumOutputs(output_idx) } {
                Ok(o) => o,
                Err(_) => break,
            };
            output_idx += 1;

            let mut desc = windows::Win32::Graphics::Dxgi::DXGI_OUTPUT_DESC::default();
            if unsafe { output.GetDesc(&mut desc) }.is_err() {
                continue;
            }
            if !desc.AttachedToDesktop.as_bool() {
                continue;
            }
            let output1: IDXGIOutput1 = match output.cast() {
                Ok(o) => o,
                Err(_) => continue,
            };
            let rc = desc.DesktopCoordinates;
            let bounds = RectI::new(rc.left, rc.top, rc.right, rc.bottom);
            if bounds.is_empty() {
                continue;
            }
            adapter_outputs.push((output1, bounds));
        }

        if adapter_outputs.is_empty() {
            continue;
        }

        let feature_levels = [D3D_FEATURE_LEVEL_11_0];
        let mut device = None;
        let mut context = None;
        let base_adapter = adapter.cast().ok();
        let hr = unsafe {
            D3D11CreateDevice(
                base_adapter.as_ref(),
                if base_adapter.is_some() {
                    D3D_DRIVER_TYPE_UNKNOWN
                } else {
                    D3D_DRIVER_TYPE_HARDWARE
                },
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        if hr.is_err() {
            continue;
        }
        let (Some(device), Some(context)) = (device, context) else {
            continue;
        };

        for (output1, bounds) in adapter_outputs {
            let dup = unsafe { output1.DuplicateOutput(&device).ok() };
            states.push(OutputDupState {
                bounds,
                device: device.clone(),
                context: context.clone(),
                output1,
                duplication: dup,
                staging_tex: None,
                has_cached_frame: false,
                width: 0,
                height: 0,
            });
        }
    }

    Ok(states)
}

pub fn capture_region_gdi_into(
    dst: &mut [u8],
    dst_bounds: RectI,
    region: RectI,
) -> Result<(), CaptureError> {
    let overlap = dst_bounds.intersect(region);
    if overlap.is_empty() {
        return Err(CaptureError::InvalidRegion);
    }
    let w = overlap.width();
    let h = overlap.height();

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.0 == 0 {
            return Err(CaptureError::Win32("GetDC(desktop) failed".into()));
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmp = CreateCompatibleBitmap(screen_dc, w, h);
        let old = SelectObject(mem_dc, bmp);

        let blit_ok = BitBlt(
            mem_dc,
            0,
            0,
            w,
            h,
            screen_dc,
            overlap.left,
            overlap.top,
            SRCCOPY,
        )
        .is_ok();

        let mut ok = false;
        if blit_ok {
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut temp = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                Some(temp.as_mut_ptr() as *mut c_void),
                &mut bi,
                DIB_RGB_COLORS,
            );
            if lines > 0 {
                blit_bgra_region(dst, dst_bounds, &temp, overlap, w as usize * 4);
                ok = true;
            }
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);

        if !ok {
            return Err(CaptureError::Win32("GDI BitBlt capture failed".into()));
        }
    }
    Ok(())
}
