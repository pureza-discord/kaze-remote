//! Abstração desacoplada de transporte WebRTC (`RtcTransport` / `RtcSession`).
//!
//! Isola o restante do Kaze Link (Host, Captura, Codec, Input, UI) da biblioteca WebRTC
//! concreta, permitindo trocar `webrtc-rs` por `str0m` (ou outro backend) trocando apenas
//! um adaptador, sem alterar nenhuma outra camada.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use bytes::Bytes;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::media::Sample;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::TrackLocal;

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone)]
pub struct IceServerCfg {
    pub urls: Vec<String>,
    pub username: Option<String>,
    pub credential: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RtcSessionConfig {
    pub ice_servers: Vec<IceServerCfg>,
    pub include_loopback: bool,
}

pub type DataChannelEchoHandler = Arc<dyn Fn(&str, &[u8]) -> Option<Vec<u8>> + Send + Sync>;

/// Interface agnóstica de uma sessão WebRTC ativa (vídeo H.264 + DataChannels).
pub trait RtcSession: Send + Sync {
    fn accept_offer_and_create_answer<'a>(&'a self, offer_sdp: String) -> BoxFut<'a, Result<String>>;
    fn write_h264_sample<'a>(&'a self, annex_b: Bytes, duration: Duration) -> BoxFut<'a, Result<()>>;
    fn close<'a>(&'a self) -> BoxFut<'a, Result<()>>;
}

/// Fábrica agnóstica de transporte WebRTC (hoje implementada por `WebRtcRsTransport`; pronta p/ `str0m`).
pub trait RtcTransport: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn create_host_session<'a>(
        &'a self,
        cfg: RtcSessionConfig,
        on_dc_msg: DataChannelEchoHandler,
    ) -> BoxFut<'a, Result<Box<dyn RtcSession>>>;
}

/// Implementação concreta usando `webrtc-rs` v0.12 (100% puro Rust, MIT/Apache-2.0).
pub struct WebRtcRsTransport;

struct WebRtcRsSession {
    pc: Arc<RTCPeerConnection>,
    video_track: Arc<TrackLocalStaticSample>,
}

impl RtcSession for WebRtcRsSession {
    fn accept_offer_and_create_answer<'a>(&'a self, offer_sdp: String) -> BoxFut<'a, Result<String>> {
        Box::pin(async move {
            let desc = RTCSessionDescription::offer(offer_sdp)?;
            self.pc.set_remote_description(desc).await?;
            let answer = self.pc.create_answer(None).await?;
            let mut gather = self.pc.gathering_complete_promise().await;
            self.pc.set_local_description(answer).await?;
            let _ = tokio::time::timeout(Duration::from_secs(2), gather.recv()).await;
            let local = self
                .pc
                .local_description()
                .await
                .ok_or_else(|| anyhow!("local_description indisponível"))?;
            Ok(local.sdp)
        })
    }

    fn write_h264_sample<'a>(&'a self, annex_b: Bytes, duration: Duration) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            self.video_track
                .write_sample(&Sample {
                    data: annex_b,
                    duration,
                    ..Default::default()
                })
                .await?;
            Ok(())
        })
    }

    fn close<'a>(&'a self) -> BoxFut<'a, Result<()>> {
        Box::pin(async move {
            self.pc.close().await?;
            Ok(())
        })
    }
}

impl RtcTransport for WebRtcRsTransport {
    fn backend_name(&self) -> &'static str {
        "webrtc-rs 0.12 (MIT/Apache-2.0, Pure Rust)"
    }

    fn create_host_session<'a>(
        &'a self,
        cfg: RtcSessionConfig,
        on_dc_msg: DataChannelEchoHandler,
    ) -> BoxFut<'a, Result<Box<dyn RtcSession>>> {
        Box::pin(async move {
            let mut m = MediaEngine::default();
            m.register_default_codecs()?;
            let mut registry = Registry::new();
            registry = register_default_interceptors(registry, &mut m)?;
            let mut se = SettingEngine::default();
            if cfg.include_loopback {
                se.set_include_loopback_candidate(true);
            }
            let api = APIBuilder::new()
                .with_media_engine(m)
                .with_interceptor_registry(registry)
                .with_setting_engine(se)
                .build();

            let ice_servers: Vec<RTCIceServer> = cfg
                .ice_servers
                .into_iter()
                .map(|s| RTCIceServer {
                    urls: s.urls,
                    username: s.username.unwrap_or_default(),
                    credential: s.credential.unwrap_or_default(),
                    ..Default::default()
                })
                .collect();

            let pc = Arc::new(
                api.new_peer_connection(RTCConfiguration {
                    ice_servers,
                    ..Default::default()
                })
                .await?,
            );

            let video_track = Arc::new(TrackLocalStaticSample::new(
                RTCRtpCodecCapability {
                    mime_type: MIME_TYPE_H264.to_owned(),
                    clock_rate: 90000,
                    sdp_fmtp_line:
                        "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                            .to_owned(),
                    ..Default::default()
                },
                "video".to_owned(),
                "kaze-host".to_owned(),
            ));
            let _ = pc
                .add_track(Arc::clone(&video_track) as Arc<dyn TrackLocal + Send + Sync>)
                .await?;

            pc.on_data_channel(Box::new(move |dc| {
                let handler = Arc::clone(&on_dc_msg);
                let dc_cb = Arc::clone(&dc);
                let label = dc.label().to_owned();
                Box::pin(async move {
                    dc.on_message(Box::new(move |msg: DataChannelMessage| {
                        let h = Arc::clone(&handler);
                        let d = Arc::clone(&dc_cb);
                        let lbl = label.clone();
                        Box::pin(async move {
                            if let Some(reply) = (h)(&lbl, &msg.data) {
                                let _ = d.send_text(String::from_utf8_lossy(&reply).to_string()).await;
                            }
                        })
                    }));
                })
            }));

            Ok(Box::new(WebRtcRsSession { pc, video_track }) as Box<dyn RtcSession>)
        })
    }
}
