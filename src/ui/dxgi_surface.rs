use crate::capture::CaptureError;
use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory,
    ID2D1Factory1, ID2D1HwndRenderTarget, ID2D1RenderTarget, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_IMMEDIATELY,
    D2D1_RENDER_TARGET_PROPERTIES,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIDevice3, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
    IDXGISwapChain2, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use std::cell::RefCell;
use std::mem::ManuallyDrop;
use windows::Win32::System::Threading::WaitForSingleObject;

struct SharedGpuDevice {
    factory_raw: usize,
    d3d_device: ID3D11Device,
    dxgi_factory: IDXGIFactory2,
    d2d_device: ID2D1Device,
}

thread_local! {
    /// Single thread-local `ID2D1Factory` shared across Editor, Overlay, and `FlipSurface`
    /// so factory-bound resources (`ID2D1StrokeStyle`, `ID2D1PathGeometry`) NEVER hit
    /// `D2DERR_WRONG_FACTORY` when reusing the warm `ID2D1Device` across windows.
    static SHARED_D2D_FACTORY: RefCell<Option<ManuallyDrop<ID2D1Factory>>> = const { RefCell::new(None) };

    /// Warm thread-local D3D11 + D2D1 device shared across Overlay/Editor surfaces so
    /// re-opening avoids full hardware device initialization while swapchains/backbuffers
    /// are still fully released and trimmed on hide.
    /// Wrapped in `ManuallyDrop` so DXGI/D3D11 COM objects never release under the Windows
    /// Loader Lock during process/thread teardown (`LdrShutdownProcess` deadlock).
    static SHARED_GPU: RefCell<Option<ManuallyDrop<SharedGpuDevice>>> = const { RefCell::new(None) };
}

/// Returns the shared thread-local `ID2D1Factory`, creating it once on first use.
pub fn shared_d2d_factory() -> Result<ID2D1Factory, CaptureError> {
    if let Some(existing) = SHARED_D2D_FACTORY.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|f| (**f).clone())
    }) {
        return Ok(existing);
    }
    let factory: ID2D1Factory = unsafe {
        D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
            .map_err(|e| CaptureError::Win32(format!("D2D1CreateFactory failed: {e}")))?
    };
    SHARED_D2D_FACTORY.with(|cell| {
        *cell.borrow_mut() = Some(ManuallyDrop::new(factory.clone()));
    });
    Ok(factory)
}

/// Explicitly releases the warm shared D3D11/D2D1 device and factory BEFORE process exit (outside loader lock).
pub fn shutdown_shared_gpu() {
    let taken = SHARED_GPU.with(|cell| cell.borrow_mut().take());
    if let Some(gpu) = taken {
        drop(ManuallyDrop::into_inner(gpu));
    }
    let fac = SHARED_D2D_FACTORY.with(|cell| cell.borrow_mut().take());
    if let Some(f) = fac {
        drop(ManuallyDrop::into_inner(f));
    }
}

fn acquire_shared_gpu(
    shared_factory: &ID2D1Factory,
) -> Result<(ID3D11Device, IDXGIFactory2, ID2D1Device), CaptureError> {
    let want_raw = shared_factory.as_raw() as usize;
    if let Some((d3d, fac, d2d)) = SHARED_GPU.with(|cell| {
        cell.borrow()
            .as_ref()
            .filter(|g| g.factory_raw == want_raw)
            .map(|g| (g.d3d_device.clone(), g.dxgi_factory.clone(), g.d2d_device.clone()))
    }) {
        return Ok((d3d, fac, d2d));
    }
    unsafe {
        let feature_levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0];
        let mut d3d_device: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut d3d_device),
            None,
            None,
        )
        .map_err(|e| CaptureError::Win32(format!("D3D11CreateDevice failed: {e}")))?;
        let d3d_device =
            d3d_device.ok_or_else(|| CaptureError::Win32("null ID3D11Device".into()))?;

        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| CaptureError::Win32(format!("cast IDXGIDevice failed: {e}")))?;
        let adapter: IDXGIAdapter = dxgi_device
            .GetAdapter()
            .map_err(|e| CaptureError::Win32(format!("GetAdapter failed: {e}")))?;
        let dxgi_factory: IDXGIFactory2 = adapter
            .GetParent()
            .map_err(|e| CaptureError::Win32(format!("GetParent IDXGIFactory2 failed: {e}")))?;

        let d2d_factory: ID2D1Factory1 = shared_factory
            .cast()
            .map_err(|e| CaptureError::Win32(format!("cast ID2D1Factory1 failed: {e}")))?;
        let d2d_device = d2d_factory
            .CreateDevice(&dxgi_device)
            .map_err(|e| CaptureError::Win32(format!("CreateDevice D2D failed: {e}")))?;

        SHARED_GPU.with(|cell| {
            if let Some(old) = cell.borrow_mut().take() {
                drop(ManuallyDrop::into_inner(old));
            }
            *cell.borrow_mut() = Some(ManuallyDrop::new(SharedGpuDevice {
                factory_raw: want_raw,
                d3d_device: d3d_device.clone(),
                dxgi_factory: dxgi_factory.clone(),
                d2d_device: d2d_device.clone(),
            }));
        });
        Ok((d3d_device, dxgi_factory, d2d_device))
    }
}

fn invalidate_shared_gpu() {
    let taken = SHARED_GPU.with(|cell| cell.borrow_mut().take());
    if let Some(gpu) = taken {
        drop(ManuallyDrop::into_inner(gpu));
    }
}

/// Double-buffered hardware DXGI flip-swapchain (`DXGI_SWAP_EFFECT_FLIP_DISCARD`) backing a
/// Direct2D `ID2D1DeviceContext` for tear-free, zero-trail 120Hz–240Hz rendering.
/// Gracefully falls back to `ID2D1HwndRenderTarget` only when hardware D3D11 is unavailable.
pub struct FlipSurface {
    backend: SurfaceBackend,
    width: u32,
    height: u32,
    is_flip_swapchain: bool,
}

enum SurfaceBackend {
    Flip {
        d3d_device: ID3D11Device,
        d2d_device: ID2D1Device,
        d2d_ctx: ID2D1DeviceContext,
        swap_chain: IDXGISwapChain1,
        waitable: HANDLE,
        target_bmp: Option<ID2D1Bitmap1>,
    },
    HwndFallback {
        rt: ID2D1HwndRenderTarget,
    },
}

impl Drop for FlipSurface {
    fn drop(&mut self) {
        self.release_inner();
    }
}

impl FlipSurface {
    pub fn create(
        hwnd: HWND,
        width: u32,
        height: u32,
        shared_factory: &windows::Win32::Graphics::Direct2D::ID2D1Factory,
    ) -> Result<Self, CaptureError> {
        let w = width.max(1);
        let h = height.max(1);
        match Self::try_create_flip(hwnd, w, h, shared_factory) {
            Ok(s) => Ok(s),
            Err(_) => Self::create_fallback(hwnd, w, h, shared_factory),
        }
    }

    fn try_create_flip(
        hwnd: HWND,
        width: u32,
        height: u32,
        shared_factory: &windows::Win32::Graphics::Direct2D::ID2D1Factory,
    ) -> Result<Self, CaptureError> {
        let (d3d_device, factory, d2d_device) = acquire_shared_gpu(shared_factory)?;
        unsafe {
            let d2d_ctx = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| CaptureError::Win32(format!("CreateDeviceContext failed: {e}")))?;

            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            };

            let swap_chain = match factory.CreateSwapChainForHwnd(&d3d_device, hwnd, &desc, None, None) {
                Ok(sc) => sc,
                Err(e) => {
                    invalidate_shared_gpu();
                    return Err(CaptureError::Win32(format!("CreateSwapChainForHwnd failed: {e}")));
                }
            };

            // Disable DXGI Alt+Enter interception on our windows.
            let _ = factory.MakeWindowAssociation(
                hwnd,
                windows::Win32::Graphics::Dxgi::DXGI_MWA_NO_ALT_ENTER,
            );

            let waitable = if let Ok(sc2) = swap_chain.cast::<IDXGISwapChain2>() {
                let _ = sc2.SetMaximumFrameLatency(1);
                sc2.GetFrameLatencyWaitableObject()
            } else {
                HANDLE(0)
            };

            let mut surface = Self {
                backend: SurfaceBackend::Flip {
                    d3d_device,
                    d2d_device,
                    d2d_ctx,
                    swap_chain,
                    waitable,
                    target_bmp: None,
                },
                width,
                height,
                is_flip_swapchain: true,
            };
            surface.bind_backbuffer()?;
            Ok(surface)
        }
    }

    fn create_fallback(
        hwnd: HWND,
        width: u32,
        height: u32,
        shared_factory: &windows::Win32::Graphics::Direct2D::ID2D1Factory,
    ) -> Result<Self, CaptureError> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width, height },
                presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
            };
            let rt = shared_factory
                .CreateHwndRenderTarget(&props, &hwnd_props)
                .map_err(|e| CaptureError::Win32(format!("CreateHwndRenderTarget failed: {e}")))?;
            Ok(Self {
                backend: SurfaceBackend::HwndFallback { rt },
                width,
                height,
                is_flip_swapchain: false,
            })
        }
    }

    fn bind_backbuffer(&mut self) -> Result<(), CaptureError> {
        let SurfaceBackend::Flip {
            d2d_ctx,
            swap_chain,
            target_bmp,
            ..
        } = &mut self.backend
        else {
            return Ok(());
        };
        unsafe {
            let dxgi_surface: IDXGISurface = swap_chain
                .GetBuffer(0)
                .map_err(|e| CaptureError::Win32(format!("GetBuffer(0) failed: {e}")))?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = d2d_ctx
                .CreateBitmapFromDxgiSurface(&dxgi_surface, Some(&props))
                .map_err(|e| {
                    CaptureError::Win32(format!("CreateBitmapFromDxgiSurface failed: {e}"))
                })?;
            d2d_ctx.SetTarget(&bmp);
            *target_bmp = Some(bmp);
            Ok(())
        }
    }

    pub fn backend_name(&self) -> &'static str {
        if self.is_flip_swapchain {
            "dxgi_flip_discard"
        } else {
            "d2d_hwnd_fallback"
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Returns a `&ID2D1RenderTarget` compatible with existing `render_overlay` / `render_editor`.
    pub fn render_target(&self) -> Result<ID2D1RenderTarget, CaptureError> {
        match &self.backend {
            SurfaceBackend::Flip { d2d_ctx, .. } => d2d_ctx
                .cast::<ID2D1RenderTarget>()
                .map_err(|e| CaptureError::Win32(e.to_string())),
            SurfaceBackend::HwndFallback { rt } => rt
                .cast::<ID2D1RenderTarget>()
                .map_err(|e| CaptureError::Win32(e.to_string())),
        }
    }

    /// Creates a premultiplied BGRA bitmap compatible with this surface's render target.
    pub fn create_bitmap_bgra(
        &self,
        width: u32,
        height: u32,
        pixels: &[u8],
        stride: u32,
    ) -> Option<ID2D1Bitmap> {
        let rt = self.render_target().ok()?;
        let bmp_props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            rt.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(pixels.as_ptr() as *const _),
                stride,
                &bmp_props,
            )
            .ok()
        }
    }

    /// Resizes the swapchain backbuffers without flicker.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), CaptureError> {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.width && h == self.height {
            return Ok(());
        }
        match &mut self.backend {
            SurfaceBackend::Flip {
                d2d_ctx,
                swap_chain,
                target_bmp,
                ..
            } => {
                unsafe {
                    d2d_ctx.SetTarget(None);
                    *target_bmp = None;
                    swap_chain
                        .ResizeBuffers(
                            0,
                            w,
                            h,
                            DXGI_FORMAT_UNKNOWN,
                            DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
                        )
                        .map_err(|e| CaptureError::Win32(format!("ResizeBuffers failed: {e}")))?;
                }
                self.width = w;
                self.height = h;
                self.bind_backbuffer()?;
                Ok(())
            }
            SurfaceBackend::HwndFallback { rt } => {
                unsafe {
                    rt.Resize(&D2D_SIZE_U { width: w, height: h })
                        .map_err(|e| CaptureError::Win32(format!("RT Resize failed: {e}")))?;
                }
                self.width = w;
                self.height = h;
                Ok(())
            }
        }
    }

    /// Optional short non-blocking wait on DXGI waitable object before drawing (max 1ms stall).
    pub fn wait_ready(&self, timeout_ms: u32) {
        if let SurfaceBackend::Flip { waitable, .. } = &self.backend {
            if waitable.0 != 0 {
                unsafe {
                    let _ = WaitForSingleObject(*waitable, timeout_ms);
                }
            }
        }
    }

    /// Draws with `f` and presents. Returns `Err` if device lost (caller recreates surface).
    pub fn render_and_present(
        &mut self,
        sync_interval: u32,
        f: impl FnOnce(&ID2D1RenderTarget),
    ) -> Result<(u64, u64), CaptureError> {
        // Honor SetMaximumFrameLatency(1) without stalling if DWM is slow (max 1ms wait).
        self.wait_ready(1);
        let rt = self.render_target()?;
        let t_draw = std::time::Instant::now();
        unsafe {
            rt.BeginDraw();
            f(&rt);
            rt.EndDraw(None, None)
                .map_err(|e| CaptureError::Win32(format!("EndDraw failed: {e}")))?;
        }
        let draw_us = t_draw.elapsed().as_micros() as u64;

        let t_pres = std::time::Instant::now();
        if let SurfaceBackend::Flip { swap_chain, .. } = &self.backend {
            let hr = unsafe { swap_chain.Present(sync_interval, 0) };
            if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
                invalidate_shared_gpu();
                return Err(CaptureError::Win32("DXGI device lost".into()));
            }
            if hr.is_err() {
                return Err(CaptureError::Win32(format!("Present failed: {hr:?}")));
            }
        }
        let present_us = t_pres.elapsed().as_micros() as u64;
        Ok((draw_us, present_us))
    }

    fn release_inner(&mut self) {
        if let SurfaceBackend::Flip {
            d3d_device,
            d2d_device,
            d2d_ctx,
            target_bmp,
            waitable,
            ..
        } = &mut self.backend
        {
            unsafe {
                d2d_ctx.SetTarget(None);
                *target_bmp = None;
                d2d_device.ClearResources(0);
                if let Ok(dxgi3) = d3d_device.cast::<IDXGIDevice3>() {
                    dxgi3.Trim();
                }
                if waitable.0 != 0 {
                    let _ = CloseHandle(*waitable);
                    waitable.0 = 0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{D2dResources, EditorD2dResources};
    use windows::core::w;
    use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW, WS_POPUP,
    };

    unsafe extern "system" fn test_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: windows::Win32::Foundation::WPARAM,
        lparam: windows::Win32::Foundation::LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    #[test]
    fn shared_gpu_renders_editor_then_overlay_stroke_styles_without_wrong_factory() {
        let hinst = unsafe { GetModuleHandleW(None).unwrap().into() };
        let cls = w!("RustSnipFactoryTestWnd");
        unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(test_wndproc),
                hInstance: hinst,
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
        let hwnd1 = unsafe {
            CreateWindowExW(
                Default::default(),
                cls,
                w!("t1"),
                WS_POPUP,
                0,
                0,
                128,
                128,
                None,
                None,
                hinst,
                None,
            )
        };
        let hwnd2 = unsafe {
            CreateWindowExW(
                Default::default(),
                cls,
                w!("t2"),
                WS_POPUP,
                0,
                0,
                128,
                128,
                None,
                None,
                hinst,
                None,
            )
        };
        assert_ne!(hwnd1.0, 0);
        assert_ne!(hwnd2.0, 0);

        let ed_res = EditorD2dResources::new().expect("editor d2d");
        let ov_res = D2dResources::new().expect("overlay d2d");
        assert_eq!(
            ed_res.factory.as_raw(),
            ov_res.factory.as_raw(),
            "Editor and Overlay MUST share one ID2D1Factory"
        );

        let mut ed_surf = FlipSurface::create(hwnd1, 128, 128, &ed_res.factory).expect("ed surf");
        ed_surf
            .render_and_present(0, |rt| unsafe {
                if let Ok(b) = rt.CreateSolidColorBrush(
                    &D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
                    None,
                ) {
                    rt.DrawRectangle(
                        &D2D_RECT_F { left: 4.0, top: 4.0, right: 64.0, bottom: 64.0 },
                        &b,
                        2.0,
                        Some(&ed_res.round_stroke),
                    );
                }
            })
            .expect("editor render must succeed");
        drop(ed_surf);

        let mut ov_surf = FlipSurface::create(hwnd2, 128, 128, &ov_res.factory).expect("ov surf");
        ov_surf
            .render_and_present(0, |rt| unsafe {
                if let Ok(b) = rt.CreateSolidColorBrush(
                    &D2D1_COLOR_F { r: 1.0, g: 0.2, b: 0.2, a: 1.0 },
                    None,
                ) {
                    rt.DrawRectangle(
                        &D2D_RECT_F { left: 10.0, top: 10.0, right: 90.0, bottom: 90.0 },
                        &b,
                        2.0,
                        Some(&ov_res.dashed_stroke),
                    );
                    rt.DrawRectangle(
                        &D2D_RECT_F { left: 16.0, top: 16.0, right: 80.0, bottom: 80.0 },
                        &b,
                        2.0,
                        Some(&ov_res.round_stroke),
                    );
                }
            })
            .expect("overlay render after editor must NOT hit D2DERR_WRONG_FACTORY");
        drop(ov_surf);

        unsafe {
            let _ = DestroyWindow(hwnd1);
            let _ = DestroyWindow(hwnd2);
        }
        shutdown_shared_gpu();
    }
}
