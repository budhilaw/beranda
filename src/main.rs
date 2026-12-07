use axum::{Extension, extract::ConnectInfo};
use beranda::config::Config;
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    server::graceful::GracefulShutdown,
    service::TowerToHyperService,
};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    pin::pin,
    sync::Arc,
    time::Duration,
};
use tokio::sync::Semaphore;
use tower::Layer;

const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONNECTIONS: usize = 512;

fn main() -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    match std::env::args().nth(1).as_deref() {
        Some("healthcheck") => return healthcheck(cfg.addr),
        Some("backup") => return backup(&cfg),
        Some("reset-password") => {
            let username = std::env::args().nth(2).ok_or_else(|| anyhow::anyhow!("usage: beranda reset-password <username>"))?;
            let link = beranda::reset_link(&cfg, &username)?;
            println!("Open this link within one hour to choose a new password for {username}:\n  {link}");
            return Ok(());
        }
        Some("migrate-media") => {
            let moved = beranda::migrate_media(&cfg)?;
            println!("Moved {moved} file{} to the bucket.", if moved == 1 { "" } else { "s" });
            return Ok(());
        }
        Some(other) => {
            anyhow::bail!(
                "unknown command “{other}”. Run without arguments to serve, or with “healthcheck”, “backup <folder>”, “migrate-media” or “reset-password <username>”."
            )
        }
        None => {}
    }
    // Two workers are plenty for a personal site and keep idle memory low.
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(8).enable_all().build()?.block_on(serve(cfg))
}

async fn serve(cfg: Config) -> anyhow::Result<()> {
    let addr = cfg.addr;
    let base_url = cfg.base_url.clone();
    if cfg.secure_cookies() && !cfg.trust_proxy {
        eprintln!(
            "warning: BERANDA_BASE_URL is https but BERANDA_TRUST_PROXY is off. Behind a proxy every visitor shares one address, \
             so the sign-in and comment limits apply to everyone at once. Set BERANDA_TRUST_PROXY=1 if a proxy you run is in front."
        );
    }
    let (router, setup_token) = beranda::build(cfg).await?;
    if let Some(token) = setup_token {
        println!("No owner account yet. Create it at:\n  {base_url}/admin/setup?token={token}");
    }

    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("beranda listening on http://{addr}");

    // axum::serve sets no timer, so hyper never times out a client that dribbles its headers.
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new()).header_read_timeout(HEADER_TIMEOUT);
    let graceful = GracefulShutdown::new();
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut stop = pin!(shutdown());

    loop {
        let permit = tokio::select! {
            permit = slots.clone().acquire_owned() => permit?,
            _ = &mut stop => break,
        };
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(e) => {
                    eprintln!("accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            _ = &mut stop => break,
        };
        let service = TowerToHyperService::new(Extension(ConnectInfo(peer)).layer(router.clone()));
        let conn = graceful.watch(http.serve_connection(TokioIo::new(stream), service));
        tokio::spawn(async move {
            let _ = conn.await;
            drop(permit);
        });
    }

    tokio::select! {
        _ = graceful.shutdown() => {}
        _ = tokio::time::sleep(Duration::from_secs(10)) => {}
    }
    Ok(())
}

async fn shutdown() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} }
    }
    #[cfg(not(unix))]
    let _ = ctrl_c.await;
}

/// `beranda backup <folder> [--keep N]`: safe to run while the site is serving.
fn backup(cfg: &Config) -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let (dest, keep) = match args.as_slice() {
        [dest] => (dest, 0),
        [dest, flag, n] if flag == "--keep" => (dest, n.parse().map_err(|_| anyhow::anyhow!("--keep takes a number, like --keep 7"))?),
        _ => anyhow::bail!("usage: beranda backup <folder> [--keep N]"),
    };
    let folder = beranda::backup(cfg, std::path::Path::new(dest), keep)?;
    println!("Backup written to {}", folder.display());
    Ok(())
}

/// `beranda healthcheck`: lets a container check itself without curl in the image.
fn healthcheck(addr: SocketAddr) -> anyhow::Result<()> {
    let target = if addr.ip().is_unspecified() { SocketAddr::from(([127, 0, 0, 1], addr.port())) } else { addr };
    let mut stream = TcpStream::connect_timeout(&target, Duration::from_secs(3))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut reply = [0u8; 12];
    stream.read_exact(&mut reply)?;
    anyhow::ensure!(reply.ends_with(b"200"), "unexpected reply: {}", String::from_utf8_lossy(&reply));
    Ok(())
}
