//! Captura de tela Windows com DXGI Desktop Duplication (dirty rects + zero-queue),
//! fallback GDI, gerador sintético para testes e Mailbox de 1 único frame.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use kaze_proto::MonitorDescriptor;
use thiserror::Error;
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("monitor não encontrado (id={0})")]
    MonitorNotFound(u32),
    #[error("falha DXGI/D3D11: {0}")]
    Dxgi(String),
    #[error("falha GDI: {0}")]
    Gdi(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub frame_id: u64,
    pub capture_ts_us: u64,
    pub width: u32,
    pub height: u32,
    /// Pixels em formato BGRA8 (4 bytes/pixel, stride = width * 4).
    pub bgra: Vec<u8>,
    pub dirty_rects: Vec<DirtyRect>,
}

#[derive(Debug, Clone)]
pub enum CaptureOutcome {
    Frame(CapturedFrame),
    Unchanged,
}

/// Mailbox de profundidade 1 (Zero-Queue).
///
/// Sempre mantém apenas o frame mais recente: se o consumidor ainda não retirou o
/// frame anterior, o novo frame sobrescreve o antigo e incrementa `dropped_frames`.
pub struct LatestFrameMailbox<T> {
    slot: Mutex<Option<T>>,
    pushed: AtomicU64,
    dropped: AtomicU64,
}

impl<T> Default for LatestFrameMailbox<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> LatestFrameMailbox<T> {
    pub fn new() -> Self {
        Self {
            slot: Mutex::new(None),
            pushed: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    pub fn push_latest(&self, item: T) {
        let mut guard = self.slot.lock().unwrap();
        if guard.is_some() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        *guard = Some(item);
        self.pushed.fetch_add(1, Ordering::Relaxed);
    }

    pub fn take_latest(&self) -> Option<T> {
        self.slot.lock().unwrap().take()
    }

    pub fn depth(&self) -> usize {
        usize::from(self.slot.lock().unwrap().is_some())
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn pushed_count(&self) -> u64 {
        self.pushed.load(Ordering::Relaxed)
    }
}

/// Enumera monitores ativos via DXGI (fallback para monitor primário via GetSystemMetrics).
pub fn list_monitors() -> Vec<MonitorDescriptor> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
            let mut result = Vec::new();
            let mut id_counter = 0u32;
            let mut adapter_idx = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
                let mut out_idx = 0u32;
                while let Ok(output) = adapter.EnumOutputs(out_idx) {
                    if let Ok(desc) = output.GetDesc() {
                        if desc.AttachedToDesktop.as_bool() {
                            let w = (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(0) as u32;
                            let h = (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(0) as u32;
                            let name = String::from_utf16_lossy(
                                &desc.DeviceName[..desc
                                    .DeviceName
                                    .iter()
                                    .position(|&c| c == 0)
                                    .unwrap_or(desc.DeviceName.len())],
                            );
                            result.push(MonitorDescriptor {
                                id: id_counter,
                                name,
                                width: w,
                                height: h,
                                x: desc.DesktopCoordinates.left,
                                y: desc.DesktopCoordinates.top,
                                is_primary: desc.DesktopCoordinates.left == 0 && desc.DesktopCoordinates.top == 0,
                                refresh_hz: 60,
                            });
                            id_counter += 1;
                        }
                    }
                    out_idx += 1;
                }
                adapter_idx += 1;
            }
            if !result.is_empty() {
                return result;
            }
        }

        let w = GetSystemMetrics(SM_CXSCREEN).max(1) as u32;
        let h = GetSystemMetrics(SM_CYSCREEN).max(1) as u32;
        vec![MonitorDescriptor {
            id: 0,
            name: "DISPLAY1".into(),
            width: w,
            height: h,
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            is_primary: true,
            refresh_hz: 60,
        }]
    }
}

pub trait ScreenCapturer: Send {
    fn dimensions(&self) -> (u32, u32);
    fn capture_next(&mut self, timeout: Duration) -> Result<CaptureOutcome, CaptureError>;
}

/// Capturador principal via DXGI Desktop Duplication com extração de Dirty Rects.
pub struct DxgiCapturer {
    monitor_id: u32,
    width: u32,
    height: u32,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    epoch: Instant,
    next_frame_id: u64,
    force_full_next: bool,
    meta_buf: Vec<u8>,
}

// Ponteiros COM D3D11/DXGI usados exclusivamente a partir da thread dona do capturer.
unsafe impl Send for DxgiCapturer {}

impl DxgiCapturer {
    pub fn new(monitor_id: u32) -> Result<Self, CaptureError> {
        let (device, context, duplication, width, height) = Self::init_duplication(monitor_id)?;
        let staging = Self::create_staging(&device, width, height)?;
        Ok(Self {
            monitor_id,
            width,
            height,
            device,
            context,
            duplication,
            staging,
            epoch: Instant::now(),
            next_frame_id: 1,
            force_full_next: true,
            meta_buf: Vec::with_capacity(4096),
        })
    }

    fn init_duplication(
        monitor_id: u32,
    ) -> Result<(ID3D11Device, ID3D11DeviceContext, IDXGIOutputDuplication, u32, u32), CaptureError>
    {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let factory = CreateDXGIFactory1::<IDXGIFactory1>()
                .map_err(|e| CaptureError::Dxgi(format!("CreateDXGIFactory1: {e}")))?;

            let mut current_id = 0u32;
            let mut adapter_idx = 0u32;
            while let Ok(adapter1) = factory.EnumAdapters1(adapter_idx) {
                let mut out_idx = 0u32;
                while let Ok(output) = adapter1.EnumOutputs(out_idx) {
                    if let Ok(desc) = output.GetDesc() {
                        if desc.AttachedToDesktop.as_bool() {
                            if current_id == monitor_id {
                                let w = (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(1) as u32;
                                let h = (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(1) as u32;
                                let adapter: IDXGIAdapter = adapter1
                                    .cast()
                                    .map_err(|e| CaptureError::Dxgi(format!("cast IDXGIAdapter: {e}")))?;

                                let mut device = None;
                                let mut context = None;
                                D3D11CreateDevice(
                                    &adapter,
                                    D3D_DRIVER_TYPE_UNKNOWN,
                                    HMODULE::default(),
                                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                                    Some(&[D3D_FEATURE_LEVEL_11_0]),
                                    D3D11_SDK_VERSION,
                                    Some(&mut device),
                                    None,
                                    Some(&mut context),
                                )
                                .map_err(|e| CaptureError::Dxgi(format!("D3D11CreateDevice: {e}")))?;

                                let device = device.ok_or_else(|| {
                                    CaptureError::Dxgi("D3D11CreateDevice retornou device nulo".into())
                                })?;
                                let context = context.ok_or_else(|| {
                                    CaptureError::Dxgi("D3D11CreateDevice retornou context nulo".into())
                                })?;
                                let output1: IDXGIOutput1 = output
                                    .cast()
                                    .map_err(|e| CaptureError::Dxgi(format!("cast IDXGIOutput1: {e}")))?;
                                let duplication = output1
                                    .DuplicateOutput(&device)
                                    .map_err(|e| CaptureError::Dxgi(format!("DuplicateOutput: {e}")))?;

                                return Ok((device, context, duplication, w, h));
                            }
                            current_id += 1;
                        }
                    }
                    out_idx += 1;
                }
                adapter_idx += 1;
            }
            Err(CaptureError::MonitorNotFound(monitor_id))
        }
    }

    fn create_staging(device: &ID3D11Device, width: u32, height: u32) -> Result<ID3D11Texture2D, CaptureError> {
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut tex = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .map_err(|e| CaptureError::Dxgi(format!("CreateTexture2D staging: {e}")))?;
            tex.ok_or_else(|| CaptureError::Dxgi("staging texture nula".into()))
        }
    }

    fn reinit(&mut self) -> Result<(), CaptureError> {
        let (device, context, duplication, width, height) = Self::init_duplication(self.monitor_id)?;
        let staging = Self::create_staging(&device, width, height)?;
        self.device = device;
        self.context = context;
        self.duplication = duplication;
        self.staging = staging;
        self.width = width;
        self.height = height;
        self.force_full_next = true;
        Ok(())
    }
}

impl ScreenCapturer for DxgiCapturer {
    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn capture_next(&mut self, timeout: Duration) -> Result<CaptureOutcome, CaptureError> {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut desktop_res = None;
            let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;

            match self
                .duplication
                .AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_res)
            {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    return Ok(CaptureOutcome::Unchanged);
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    self.reinit()?;
                    return Ok(CaptureOutcome::Unchanged);
                }
                Err(e) => {
                    return Err(CaptureError::Dxgi(format!("AcquireNextFrame: {e}")));
                }
            }

            // Se não acumulou frames novos e não é o primeiro frame forçado, economiza 100% da banda/CPU.
            if frame_info.AccumulatedFrames == 0
                && frame_info.TotalMetadataBufferSize == 0
                && !self.force_full_next
            {
                let _ = self.duplication.ReleaseFrame();
                return Ok(CaptureOutcome::Unchanged);
            }

            let mut dirty_rects = Vec::new();
            if frame_info.TotalMetadataBufferSize > 0 {
                let needed = frame_info.TotalMetadataBufferSize as usize;
                if self.meta_buf.len() < needed {
                    self.meta_buf.resize(needed, 0);
                }
                let mut dirty_bytes = 0u32;
                let rect_ptr = self.meta_buf.as_mut_ptr() as *mut RECT;
                if self
                    .duplication
                    .GetFrameDirtyRects(needed as u32, rect_ptr, &mut dirty_bytes)
                    .is_ok()
                {
                    let count = (dirty_bytes as usize) / std::mem::size_of::<RECT>();
                    let slice = std::slice::from_raw_parts(rect_ptr as *const RECT, count);
                    dirty_rects.reserve(count);
                    for r in slice {
                        let x = r.left.max(0) as u32;
                        let y = r.top.max(0) as u32;
                        let right = (r.right.max(r.left) as u32).min(self.width);
                        let bottom = (r.bottom.max(r.top) as u32).min(self.height);
                        if right > x && bottom > y {
                            dirty_rects.push(DirtyRect {
                                x,
                                y,
                                width: right - x,
                                height: bottom - y,
                            });
                        }
                    }
                }
            }
            if self.force_full_next || dirty_rects.is_empty() {
                dirty_rects.clear();
                dirty_rects.push(DirtyRect {
                    x: 0,
                    y: 0,
                    width: self.width,
                    height: self.height,
                });
                self.force_full_next = false;
            }

            let res = desktop_res.ok_or_else(|| {
                let _ = self.duplication.ReleaseFrame();
                CaptureError::Dxgi("AcquireNextFrame sem recurso de desktop".into())
            })?;
            let gpu_tex: ID3D11Texture2D = match res.cast() {
                Ok(t) => t,
                Err(e) => {
                    let _ = self.duplication.ReleaseFrame();
                    return Err(CaptureError::Dxgi(format!("cast ID3D11Texture2D: {e}")));
                }
            };

            self.context.CopyResource(&self.staging, &gpu_tex);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if let Err(e) = self
                .context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            {
                let _ = self.duplication.ReleaseFrame();
                return Err(CaptureError::Dxgi(format!("Map staging: {e}")));
            }

            let row_bytes = (self.width * 4) as usize;
            let total_bytes = row_bytes * self.height as usize;
            let mut bgra = vec![0u8; total_bytes];
            let src_pitch = mapped.RowPitch as usize;
            let src_ptr = mapped.pData as *const u8;
            if src_pitch == row_bytes {
                std::ptr::copy_nonoverlapping(src_ptr, bgra.as_mut_ptr(), total_bytes);
            } else {
                for row in 0..self.height as usize {
                    std::ptr::copy_nonoverlapping(
                        src_ptr.add(row * src_pitch),
                        bgra.as_mut_ptr().add(row * row_bytes),
                        row_bytes,
                    );
                }
            }

            self.context.Unmap(&self.staging, 0);
            let _ = self.duplication.ReleaseFrame();

            let frame_id = self.next_frame_id;
            self.next_frame_id += 1;
            Ok(CaptureOutcome::Frame(CapturedFrame {
                frame_id,
                capture_ts_us: self.epoch.elapsed().as_micros() as u64,
                width: self.width,
                height: self.height,
                bgra,
                dirty_rects,
            }))
        }
    }
}

/// Capturador fallback via GDI (útil se DXGI falhar em ambiente headless/RDP).
pub struct GdiCapturer {
    width: u32,
    height: u32,
    epoch: Instant,
    next_frame_id: u64,
}

impl GdiCapturer {
    pub fn primary() -> Self {
        unsafe {
            let w = GetSystemMetrics(SM_CXSCREEN).max(1) as u32;
            let h = GetSystemMetrics(SM_CYSCREEN).max(1) as u32;
            Self {
                width: w,
                height: h,
                epoch: Instant::now(),
                next_frame_id: 1,
            }
        }
    }
}

impl ScreenCapturer for GdiCapturer {
    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn capture_next(&mut self, _timeout: Duration) -> Result<CaptureOutcome, CaptureError> {
        unsafe {
            let hdc_screen = GetDC(None);
            if hdc_screen.is_invalid() {
                return Err(CaptureError::Gdi("GetDC retornou nulo".into()));
            }
            let hdc_mem = CreateCompatibleDC(hdc_screen);
            let hbmp = CreateCompatibleBitmap(hdc_screen, self.width as i32, self.height as i32);
            let old = SelectObject(hdc_mem, hbmp);
            let _ = BitBlt(
                hdc_mem,
                0,
                0,
                self.width as i32,
                self.height as i32,
                hdc_screen,
                0,
                0,
                SRCCOPY,
            );

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: self.width as i32,
                    biHeight: -(self.height as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bgra = vec![0u8; (self.width * self.height * 4) as usize];
            GetDIBits(
                hdc_mem,
                hbmp,
                0,
                self.height,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );

            SelectObject(hdc_mem, old);
            let _ = DeleteObject(hbmp);
            let _ = DeleteDC(hdc_mem);
            ReleaseDC(None, hdc_screen);

            let frame_id = self.next_frame_id;
            self.next_frame_id += 1;
            Ok(CaptureOutcome::Frame(CapturedFrame {
                frame_id,
                capture_ts_us: self.epoch.elapsed().as_micros() as u64,
                width: self.width,
                height: self.height,
                bgra,
                dirty_rects: vec![DirtyRect {
                    x: 0,
                    y: 0,
                    width: self.width,
                    height: self.height,
                }],
            }))
        }
    }
}

/// Capturador sintético determinístico para testes unitários/CI sem depender de monitor ativo.
pub struct SyntheticCapturer {
    width: u32,
    height: u32,
    frame_id: u64,
    epoch: Instant,
    static_mode: bool,
}

impl SyntheticCapturer {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            frame_id: 0,
            epoch: Instant::now(),
            static_mode: false,
        }
    }

    pub fn set_static(&mut self, static_mode: bool) {
        self.static_mode = static_mode;
    }
}

impl ScreenCapturer for SyntheticCapturer {
    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn capture_next(&mut self, _timeout: Duration) -> Result<CaptureOutcome, CaptureError> {
        if self.static_mode && self.frame_id > 0 {
            return Ok(CaptureOutcome::Unchanged);
        }
        self.frame_id += 1;
        let mut bgra = vec![0u8; (self.width * self.height * 4) as usize];
        // Fundo escuro Obsidian Ink (#080B10 -> B=16, G=11, R=8)
        for px in bgra.chunks_exact_mut(4) {
            px[0] = 16;
            px[1] = 11;
            px[2] = 8;
            px[3] = 255;
        }
        // Barra móvel ciano (#5BC8E8 -> B=232, G=200, R=91) simulando alteração de tela
        let box_x = ((self.frame_id * 16) % (self.width.saturating_sub(64).max(1) as u64)) as u32;
        let box_y = 40.min(self.height.saturating_sub(64));
        let bw = 64.min(self.width);
        let bh = 64.min(self.height);
        for y in box_y..(box_y + bh) {
            for x in box_x..(box_x + bw) {
                let idx = ((y * self.width + x) * 4) as usize;
                bgra[idx] = 232;
                bgra[idx + 1] = 200;
                bgra[idx + 2] = 91;
                bgra[idx + 3] = 255;
            }
        }
        Ok(CaptureOutcome::Frame(CapturedFrame {
            frame_id: self.frame_id,
            capture_ts_us: self.epoch.elapsed().as_micros() as u64,
            width: self.width,
            height: self.height,
            bgra,
            dirty_rects: vec![DirtyRect {
                x: box_x,
                y: box_y,
                width: bw,
                height: bh,
            }],
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mailbox_enforces_zero_queue_depth_one() {
        let mb = LatestFrameMailbox::new();
        assert_eq!(mb.depth(), 0);
        mb.push_latest(1);
        mb.push_latest(2);
        mb.push_latest(3);
        assert_eq!(mb.depth(), 1);
        assert_eq!(mb.dropped_count(), 2);
        assert_eq!(mb.pushed_count(), 3);
        assert_eq!(mb.take_latest(), Some(3));
        assert_eq!(mb.depth(), 0);
        assert_eq!(mb.take_latest(), None);
    }

    #[test]
    fn monitors_and_synthetic_capture() {
        let mons = list_monitors();
        assert!(!mons.is_empty());

        let mut cap = SyntheticCapturer::new(1280, 720);
        let CaptureOutcome::Frame(f1) = cap.capture_next(Duration::from_millis(10)).unwrap() else {
            panic!("esperado frame 1");
        };
        assert_eq!(f1.width, 1280);
        assert_eq!(f1.height, 720);
        assert_eq!(f1.bgra.len(), 1280 * 720 * 4);

        cap.set_static(true);
        assert!(matches!(
            cap.capture_next(Duration::from_millis(10)).unwrap(),
            CaptureOutcome::Unchanged
        ));
    }
}
