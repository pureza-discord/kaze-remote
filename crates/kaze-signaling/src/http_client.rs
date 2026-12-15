//! Cliente HTTPS nativo (WinHTTP) para o servidor de sinalização Cloudflare Workers,
//! além de descoberta de IP LAN real e STUN público com detecção de tipo de NAT.

use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket as StdUdpSocket};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts, URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

use crate::stun_discover_public_addr;

pub const DEFAULT_SIGNALING_URL: &str = "https://kaze-signaling.filipaocav.workers.dev";

pub const PUBLIC_STUN_SERVERS: &[&str] = &[
    "stun.cloudflare.com:3478",
    "stun.l.google.com:19302",
    "stun1.l.google.com:19302",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NatDiscoveryResult {
    pub public_addr: Option<SocketAddr>,
    pub nat_type: String,
    pub stun_server_used: Option<String>,
    pub rtt_ms: Option<f64>,
}

/// Descobre o IP IPv4 real da interface LAN ativa (sem retornar 127.0.0.1).
pub fn discover_lan_ipv4s() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for probe in ["1.1.1.1:80", "8.8.8.8:80"] {
        if let Ok(sock) = StdUdpSocket::bind("0.0.0.0:0") {
            if sock.connect(probe).is_ok() {
                if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
                    let ip = *v4.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() && !out.contains(&ip) {
                        out.push(ip);
                    }
                }
            }
        }
    }
    out
}

/// Descobre o endereço IP:porta público usando o MESMO UdpSocket que será usado pelo QUIC
/// e compara dois servidores STUN públicos distintos para detectar NAT Cone vs Simétrico (CGNAT).
pub fn discover_public_addr_and_nat(sock: &StdUdpSocket, timeout: Duration) -> NatDiscoveryResult {
    let mut results: Vec<(String, SocketAddr, f64)> = Vec::new();
    for &srv in PUBLIC_STUN_SERVERS {
        let Ok(mut addrs) = srv.to_socket_addrs() else {
            continue;
        };
        let Some(target) = addrs.find(|a| a.is_ipv4()) else {
            continue;
        };
        let t0 = Instant::now();
        if let Ok(mapped) = stun_discover_public_addr(sock, target, timeout) {
            results.push((srv.to_string(), mapped, t0.elapsed().as_secs_f64() * 1000.0));
            if results.len() >= 2 {
                break;
            }
        }
    }

    match results.as_slice() {
        [] => NatDiscoveryResult {
            public_addr: None,
            nat_type: "UDP Bloqueado / Sem Internet".into(),
            stun_server_used: None,
            rtt_ms: None,
        },
        [(srv, addr, rtt)] => NatDiscoveryResult {
            public_addr: Some(*addr),
            nat_type: "P2P (1 STUN)".into(),
            stun_server_used: Some(srv.clone()),
            rtt_ms: Some(*rtt),
        },
        [(srv1, addr1, rtt1), (_, addr2, _), ..] => {
            let nat_type = if addr1 == addr2 {
                "Cone (P2P OK)".to_string()
            } else {
                "Simetrico (CGNAT)".to_string()
            };
            NatDiscoveryResult {
                public_addr: Some(*addr1),
                nat_type,
                stun_server_used: Some(srv1.clone()),
                rtt_ms: Some(*rtt1),
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpRegisterReq {
    pub access_code: String,
    pub permanent_id: String,
    pub fingerprint: String,
    pub device_name: String,
    pub local_addrs: Vec<String>,
    pub public_addr: Option<String>,
    pub nat_type: String,
    pub ttl_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpHeartbeatReq {
    pub access_code: String,
    pub permanent_id: String,
    pub fingerprint: String,
    pub device_name: String,
    pub local_addrs: Vec<String>,
    pub public_addr: Option<String>,
    pub nat_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpResolveReq {
    pub code: String,
    pub client_name: String,
    pub client_fingerprint: String,
    pub client_local_addrs: Vec<String>,
    pub client_public_addr: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpResolvedHost {
    pub access_code: String,
    pub permanent_id: String,
    pub fingerprint: String,
    pub device_name: String,
    pub local_addrs: Vec<String>,
    pub public_addr: Option<String>,
    pub nat_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpResolveResp {
    pub found: bool,
    pub reason: String,
    #[serde(default)]
    pub relay_session_id: Option<String>,
    pub host: Option<HttpResolvedHost>,
    #[serde(default)]
    pub device_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PunchSignal {
    pub client_name: String,
    pub client_fingerprint: String,
    pub client_local_addrs: Vec<String>,
    pub client_public_addr: Option<String>,
    #[serde(default)]
    pub relay_session_id: String,
    #[serde(default)]
    pub ts_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PollResp {
    #[serde(default)]
    punches: Vec<PunchSignal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteFriendRequest {
    pub id: String,
    pub from_id: String,
    pub from_name: String,
    pub to_id: String,
    pub status: String,
    pub ts_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FriendInboxResp {
    #[serde(default)]
    pub incoming: Vec<RemoteFriendRequest>,
    #[serde(default)]
    pub accepted_outgoing: Vec<RemoteFriendRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpPresenceItem {
    pub permanent_id: String,
    pub online: bool,
    pub host_active: bool,
    pub device_name: String,
    #[serde(default)]
    pub local_addrs: Vec<String>,
    pub public_addr: Option<String>,
    pub nat_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PresenceResp {
    #[serde(default)]
    items: Vec<HttpPresenceItem>,
}

#[derive(Debug, Clone)]
pub struct HttpSignalingClient {
    base_url: String,
    timeout_ms: i32,
}

impl HttpSignalingClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let u = base_url.into().trim().trim_end_matches('/').to_string();
        Self {
            base_url: u,
            timeout_ms: 4500,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn health(&self) -> Result<f64, String> {
        let t0 = Instant::now();
        let (status, body) = winhttp_request("GET", &format!("{}/health", self.base_url), None, self.timeout_ms)?;
        if status != 200 {
            return Err(format!("HTTP {status}"));
        }
        let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| format!("JSON invalido: {e}"))?;
        if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
            Ok(t0.elapsed().as_secs_f64() * 1000.0)
        } else {
            Err("resposta /health invalida".into())
        }
    }

    pub fn register_host(&self, req: &HttpRegisterReq) -> Result<(), String> {
        let payload = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        let (status, body) = winhttp_request(
            "POST",
            &format!("{}/v1/host/register", self.base_url),
            Some(&payload),
            self.timeout_ms,
        )?;
        if status == 200 {
            Ok(())
        } else {
            Err(format!("register HTTP {status}: {}", String::from_utf8_lossy(&body)))
        }
    }

    pub fn heartbeat(&self, req: &HttpHeartbeatReq) -> Result<(), String> {
        let payload = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        let (status, _) = winhttp_request(
            "POST",
            &format!("{}/v1/host/heartbeat", self.base_url),
            Some(&payload),
            self.timeout_ms,
        )?;
        if status == 200 {
            Ok(())
        } else {
            Err(format!("heartbeat HTTP {status}"))
        }
    }

    pub fn unregister(&self, access_code: &str, permanent_id: &str) -> Result<(), String> {
        let payload = serde_json::to_vec(&serde_json::json!({
            "access_code": access_code,
            "permanent_id": permanent_id
        }))
        .map_err(|e| e.to_string())?;
        let _ = winhttp_request(
            "POST",
            &format!("{}/v1/host/unregister", self.base_url),
            Some(&payload),
            2000,
        );
        Ok(())
    }

    pub fn resolve_code(&self, req: &HttpResolveReq) -> Result<HttpResolveResp, String> {
        let payload = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        let (status, body) = winhttp_request(
            "POST",
            &format!("{}/v1/code/resolve", self.base_url),
            Some(&payload),
            self.timeout_ms,
        )?;
        if status != 200 && status != 400 && status != 404 {
            return Err(format!("sinalizacao HTTP {status}"));
        }
        serde_json::from_slice(&body).map_err(|e| format!("JSON resolve invalido: {e}"))
    }

    pub fn poll_punches(&self, permanent_id: &str, code: &str) -> Result<Vec<PunchSignal>, String> {
        let url = format!(
            "{}/v1/host/poll?permanent_id={}&code={}",
            self.base_url, permanent_id, code
        );
        let (status, body) = winhttp_request("GET", &url, None, self.timeout_ms)?;
        if status != 200 {
            return Err(format!("poll HTTP {status}"));
        }
        let parsed: PollResp = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        Ok(parsed.punches)
    }

    pub fn send_friend_request(&self, from_id: &str, from_name: &str, to_id: &str) -> Result<(), String> {
        let payload = serde_json::to_vec(&serde_json::json!({
            "from_id": from_id,
            "from_name": from_name,
            "to_id": to_id
        }))
        .map_err(|e| e.to_string())?;
        let (status, body) = winhttp_request(
            "POST",
            &format!("{}/v1/friends/request", self.base_url),
            Some(&payload),
            self.timeout_ms,
        )?;
        if status == 200 {
            Ok(())
        } else {
            Err(format!("friend request HTTP {status}: {}", String::from_utf8_lossy(&body)))
        }
    }

    pub fn get_friend_inbox(&self, id: &str) -> Result<FriendInboxResp, String> {
        let url = format!("{}/v1/friends/inbox?id={}", self.base_url, id);
        let (status, body) = winhttp_request("GET", &url, None, self.timeout_ms)?;
        if status != 200 {
            return Err(format!("inbox HTTP {status}"));
        }
        serde_json::from_slice(&body).map_err(|e| e.to_string())
    }

    pub fn respond_friend_request(&self, from_id: &str, to_id: &str, accept: bool) -> Result<(), String> {
        let payload = serde_json::to_vec(&serde_json::json!({
            "from_id": from_id,
            "to_id": to_id,
            "accept": accept
        }))
        .map_err(|e| e.to_string())?;
        let (status, _) = winhttp_request(
            "POST",
            &format!("{}/v1/friends/respond", self.base_url),
            Some(&payload),
            self.timeout_ms,
        )?;
        if status == 200 {
            Ok(())
        } else {
            Err(format!("respond HTTP {status}"))
        }
    }

    pub fn query_presence(&self, ids: &[String]) -> Result<Vec<HttpPresenceItem>, String> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let payload = serde_json::to_vec(&serde_json::json!({ "ids": ids })).map_err(|e| e.to_string())?;
        let (status, body) = winhttp_request(
            "POST",
            &format!("{}/v1/presence/query", self.base_url),
            Some(&payload),
            self.timeout_ms,
        )?;
        if status != 200 {
            return Err(format!("presence HTTP {status}"));
        }
        let resp: PresenceResp = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        Ok(resp.items)
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Requisição HTTP/HTTPS nativa via WinHTTP (sem abrir console nem spawnar subprocessos).
pub fn winhttp_request(
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    timeout_ms: i32,
) -> Result<(u32, Vec<u8>), String> {
    let url_w = to_wide(url);
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 1024];

    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        lpszExtraInfo: PWSTR(extra_buf.as_mut_ptr()),
        dwExtraInfoLength: extra_buf.len() as u32,
        ..Default::default()
    };

    unsafe {
        WinHttpCrackUrl(&url_w[..url_w.len() - 1], 0, &mut comps)
            .map_err(|e| format!("URL invalida ({url}): {e}"))?;

        let host = String::from_utf16_lossy(&host_buf[..comps.dwHostNameLength as usize]);
        let path_part = String::from_utf16_lossy(&path_buf[..comps.dwUrlPathLength as usize]);
        let extra_part = String::from_utf16_lossy(&extra_buf[..comps.dwExtraInfoLength as usize]);
        let full_path = if path_part.is_empty() {
            format!("/{extra_part}")
        } else {
            format!("{path_part}{extra_part}")
        };
        let is_https = comps.nScheme.0 == 2; // INTERNET_SCHEME_HTTPS
        let port = comps.nPort;

        let ua = to_wide("KazeLink/1.0.1");
        let h_session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h_session.is_null() {
            return Err("WinHttpOpen falhou".into());
        }

        let _ = WinHttpSetTimeouts(h_session, timeout_ms, timeout_ms, timeout_ms, timeout_ms);

        let host_w = to_wide(&host);
        let h_connect = WinHttpConnect(h_session, PCWSTR(host_w.as_ptr()), port, 0);
        if h_connect.is_null() {
            let _ = WinHttpCloseHandle(h_session);
            return Err(format!("WinHttpConnect falhou em {host}:{port}"));
        }

        let method_w = to_wide(method);
        let path_w = to_wide(&full_path);
        let flags = if is_https { WINHTTP_FLAG_SECURE } else { Default::default() };
        let h_request = WinHttpOpenRequest(
            h_connect,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if h_request.is_null() {
            let _ = WinHttpCloseHandle(h_connect);
            let _ = WinHttpCloseHandle(h_session);
            return Err("WinHttpOpenRequest falhou".into());
        }

        let headers_w = to_wide("Content-Type: application/json\r\nAccept: application/json\r\n");
        let headers_slice = &headers_w[..headers_w.len() - 1];
        let (ptr_body, len_body) = match body {
            Some(b) if !b.is_empty() => (Some(b.as_ptr() as *const std::ffi::c_void), b.len() as u32),
            _ => (None, 0u32),
        };

        let send_res = WinHttpSendRequest(
            h_request,
            Some(headers_slice),
            ptr_body,
            len_body,
            len_body,
            0,
        );
        if let Err(e) = send_res {
            let _ = WinHttpCloseHandle(h_request);
            let _ = WinHttpCloseHandle(h_connect);
            let _ = WinHttpCloseHandle(h_session);
            return Err(format!("falha de rede ao conectar em {host}: {e}"));
        }

        if let Err(e) = WinHttpReceiveResponse(h_request, std::ptr::null_mut()) {
            let _ = WinHttpCloseHandle(h_request);
            let _ = WinHttpCloseHandle(h_connect);
            let _ = WinHttpCloseHandle(h_session);
            return Err(format!("sem resposta de {host}: {e}"));
        }

        let mut status_code: u32 = 0;
        let mut status_size = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            h_request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut std::ffi::c_void),
            &mut status_size,
            std::ptr::null_mut(),
        );

        let mut out = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(h_request, &mut avail).is_err() || avail == 0 {
                break;
            }
            let chunk_len = avail.min(64 * 1024) as usize;
            let mut buf = vec![0u8; chunk_len];
            let mut read = 0u32;
            if WinHttpReadData(
                h_request,
                buf.as_mut_ptr() as *mut std::ffi::c_void,
                chunk_len as u32,
                &mut read,
            )
            .is_err()
                || read == 0
            {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
            if out.len() > 4 * 1024 * 1024 {
                break;
            }
        }

        let _ = WinHttpCloseHandle(h_request);
        let _ = WinHttpCloseHandle(h_connect);
        let _ = WinHttpCloseHandle(h_session);
        Ok((status_code, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_discovery_finds_non_loopback_or_graceful() {
        let ips = discover_lan_ipv4s();
        for ip in ips {
            assert!(!ip.is_loopback());
            assert!(!ip.is_unspecified());
        }
    }
}
