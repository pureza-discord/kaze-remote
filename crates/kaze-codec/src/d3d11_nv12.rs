//! Conversão BGRA -> NV12 (e escala) 100% na GPU via D3D11 Video Processor + IMFDXGIDeviceManager.
//!
//! Elimina a conversão escalar em CPU (~12 ms em 1080p) e entrega superfícies `ID3D11Texture2D` NV12
//! zero-copy diretamente ao Media Foundation Hardware H.264 MFT (AMD AMF / NVIDIA NVENC / Intel QSV).

use std::ffi::c_void;

use windows::core::{Interface, IUnknown};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoContext,
    ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIDeviceManager, IMFSample, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer,
    MFCreateSample,
};

const NV12_POOL_LEN: usize = 3;

/// Pipeline GPU D3D11: BGRA (textura ou buffer) -> NV12 (`ID3D11Texture2D`) -> `IMFSample` zero-copy.
pub struct D3d11Nv12Converter {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    video_dev: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext,
    vp_enum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    dxgi_mgr: IMFDXGIDeviceManager,
    bgra_tex: ID3D11Texture2D,
    bgra_in_view: ID3D11VideoProcessorInputView,
    nv12_pool: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    pool_idx: usize,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
}

unsafe impl Send for D3d11Nv12Converter {}

impl D3d11Nv12Converter {
    pub fn new(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Result<Self, String> {
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            let levels = [D3D_FEATURE_LEVEL_11_0];
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .map_err(|e| format!("D3D11CreateDevice(VIDEO_SUPPORT): {e}"))?;

            let device = device.ok_or_else(|| "D3D11Device nulo".to_string())?;
            let ctx = ctx.ok_or_else(|| "D3D11DeviceContext nulo".to_string())?;

            // Proteção multithread obrigatória para compartilhar device entre D3D11 e Media Foundation MFT
            if let Ok(mt) = device.cast::<ID3D10Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }

            let video_dev: ID3D11VideoDevice = device
                .cast()
                .map_err(|e| format!("ID3D11VideoDevice indisponível: {e}"))?;
            let video_ctx: ID3D11VideoContext = ctx
                .cast()
                .map_err(|e| format!("ID3D11VideoContext indisponível: {e}"))?;

            let mut reset_token = 0u32;
            let mut dxgi_mgr: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_mgr)
                .map_err(|e| format!("MFCreateDXGIDeviceManager: {e}"))?;
            let dxgi_mgr = dxgi_mgr.ok_or_else(|| "IMFDXGIDeviceManager nulo".to_string())?;
            let dev_unk: IUnknown = device.cast().map_err(|e| format!("IUnknown cast: {e}"))?;
            dxgi_mgr
                .ResetDevice(&dev_unk, reset_token)
                .map_err(|e| format!("ResetDevice: {e}"))?;

            let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                InputWidth: src_w,
                InputHeight: src_h,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                OutputWidth: dst_w,
                OutputHeight: dst_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };

            let vp_enum = video_dev
                .CreateVideoProcessorEnumerator(&content_desc)
                .map_err(|e| format!("CreateVideoProcessorEnumerator: {e}"))?;
            let vp = video_dev
                .CreateVideoProcessor(&vp_enum, 0)
                .map_err(|e| format!("CreateVideoProcessor: {e}"))?;

            // Desabilita pós-processamento automático (deinterlace/denoise) para latência mínima e texto nítido
            video_ctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            let src_rect = RECT {
                left: 0,
                top: 0,
                right: src_w as i32,
                bottom: src_h as i32,
            };
            let dst_rect = RECT {
                left: 0,
                top: 0,
                right: dst_w as i32,
                bottom: dst_h as i32,
            };
            video_ctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&src_rect));
            video_ctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&dst_rect));
            video_ctx.VideoProcessorSetOutputTargetRect(&vp, true, Some(&dst_rect));

            let bgra_desc = D3D11_TEXTURE2D_DESC {
                Width: src_w,
                Height: src_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut bgra_tex: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&bgra_desc, None, Some(&mut bgra_tex))
                .map_err(|e| format!("CreateTexture2D(BGRA): {e}"))?;
            let bgra_tex = bgra_tex.ok_or_else(|| "bgra_tex nulo".to_string())?;

            let in_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut bgra_in_view: Option<ID3D11VideoProcessorInputView> = None;
            video_dev
                .CreateVideoProcessorInputView(&bgra_tex, &vp_enum, &in_view_desc, Some(&mut bgra_in_view))
                .map_err(|e| format!("CreateVideoProcessorInputView: {e}"))?;
            let bgra_in_view = bgra_in_view.ok_or_else(|| "bgra_in_view nulo".to_string())?;

            let nv12_desc = D3D11_TEXTURE2D_DESC {
                Width: dst_w,
                Height: dst_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let out_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };

            let mut nv12_pool = Vec::with_capacity(NV12_POOL_LEN);
            for _ in 0..NV12_POOL_LEN {
                let mut nv12_tex: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&nv12_desc, None, Some(&mut nv12_tex))
                    .map_err(|e| format!("CreateTexture2D(NV12): {e}"))?;
                let nv12_tex = nv12_tex.ok_or_else(|| "nv12_tex nulo".to_string())?;
                let mut out_view: Option<ID3D11VideoProcessorOutputView> = None;
                video_dev
                    .CreateVideoProcessorOutputView(&nv12_tex, &vp_enum, &out_view_desc, Some(&mut out_view))
                    .map_err(|e| format!("CreateVideoProcessorOutputView(NV12): {e}"))?;
                let out_view = out_view.ok_or_else(|| "nv12 out_view nulo".to_string())?;
                nv12_pool.push((nv12_tex, out_view));
            }

            Ok(Self {
                device,
                ctx,
                video_dev,
                video_ctx,
                vp_enum,
                vp,
                dxgi_mgr,
                bgra_tex,
                bgra_in_view,
                nv12_pool,
                pool_idx: 0,
                src_w,
                src_h,
                dst_w,
                dst_h,
            })
        }
    }

    pub fn dxgi_manager_raw(&self) -> usize {
        self.dxgi_mgr.as_raw() as usize
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn dims(&self) -> (u32, u32, u32, u32) {
        (self.src_w, self.src_h, self.dst_w, self.dst_h)
    }

    /// Faz upload DMA do buffer BGRA (ou usa textura GPU) -> converte BGRA->NV12 na GPU -> retorna `IMFSample` zero-copy!
    pub fn bgra_to_nv12_sample(
        &mut self,
        bgra: &[u8],
        sample_time_100ns: i64,
        duration_100ns: i64,
    ) -> Result<IMFSample, String> {
        let row_pitch = self.src_w * 4;
        if bgra.len() < (row_pitch * self.src_h) as usize {
            return Err("buffer BGRA menor que dimensões da textura".into());
        }
        unsafe {
            self.ctx.UpdateSubresource(
                &self.bgra_tex,
                0,
                None,
                bgra.as_ptr() as *const c_void,
                row_pitch,
                0,
            );
            self.blit_current_to_nv12_sample(sample_time_100ns, duration_100ns)
        }
    }

    /// Caminho 100% GPU-to-GPU (zero cópia para RAM): recebe uma textura BGRA já residente na GPU.
    pub fn gpu_texture_to_nv12_sample(
        &mut self,
        src_tex: &ID3D11Texture2D,
        sample_time_100ns: i64,
        duration_100ns: i64,
    ) -> Result<IMFSample, String> {
        unsafe {
            self.ctx.CopyResource(&self.bgra_tex, src_tex);
            self.blit_current_to_nv12_sample(sample_time_100ns, duration_100ns)
        }
    }

    unsafe fn blit_current_to_nv12_sample(
        &mut self,
        sample_time_100ns: i64,
        duration_100ns: i64,
    ) -> Result<IMFSample, String> {
        let idx = self.pool_idx % self.nv12_pool.len();
        self.pool_idx = self.pool_idx.wrapping_add(1);
        let (ref nv12_tex, ref out_view) = self.nv12_pool[idx];

        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(self.bgra_in_view.clone())),
            ..Default::default()
        }];
        let blt_res = self
            .video_ctx
            .VideoProcessorBlt(&self.vp, out_view, 0, &streams);
        // Libera referência do ManuallyDrop após VideoProcessorBlt
        drop(std::mem::ManuallyDrop::take(&mut streams[0].pInputSurface));
        blt_res.map_err(|e| format!("VideoProcessorBlt: {e}"))?;

        let surf_unk: IUnknown = nv12_tex.cast().map_err(|e| format!("nv12 cast: {e}"))?;
        let media_buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &surf_unk, 0, false)
            .map_err(|e| format!("MFCreateDXGISurfaceBuffer: {e}"))?;

        let sample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
        sample
            .AddBuffer(&media_buf)
            .map_err(|e| format!("AddBuffer(DXGI): {e}"))?;
        let _ = sample.SetSampleTime(sample_time_100ns);
        let _ = sample.SetSampleDuration(duration_100ns);
        Ok(sample)
    }

    #[allow(dead_code)]
    fn _keep_alive(&self) {
        let _ = (&self.video_dev, &self.vp_enum);
    }
}
