//! Binário auto-hospedável de sinalização mínima + STUN + UDP Relay E2EE do Kaze Link.

use std::net::SocketAddr;

use kaze_signaling::{run_stun_server, run_udp_relay, SignalingServer};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let signal_bind: SocketAddr = "0.0.0.0:45892".parse()?;
    let stun_bind: SocketAddr = "0.0.0.0:45893".parse()?;
    let relay_bind: SocketAddr = "0.0.0.0:45894".parse()?;

    let stun = run_stun_server(stun_bind).await?;
    let relay = run_udp_relay(relay_bind).await?;
    let server = SignalingServer::bind(signal_bind, Some(relay)).await?;

    println!("=== Kaze Link Signaling / STUN / Relay ===");
    println!("Signaling TCP : {}", server.local_addr()?);
    println!("STUN UDP      : {stun}");
    println!("Relay UDP E2EE: {relay}");

    server.run().await?;
    Ok(())
}
