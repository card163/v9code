use std::{net::SocketAddr, time::Duration};

use v9_platform::{build_state, cleanup, routes, Config};

#[tokio::main]
async fn main() {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "v9_platform=info,warn".into()))
        .init();

    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("configuration error: {e}");
            std::process::exit(2);
        }
    };
    let bind = cfg.bind;
    let (github, google) = (cfg.github.is_some(), cfg.google.is_some());
    let public_url = cfg.public_url.clone();
    let stun_listen = cfg.stun_listen;
    let state = match build_state(cfg).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    if let Some(addr) = stun_listen {
        match tokio::net::UdpSocket::bind(addr).await {
            Ok(socket) => {
                tracing::info!("STUN on udp {addr}");
                tokio::spawn(v9_platform::stun::serve(socket));
            }
            Err(e) => {
                eprintln!("cannot listen for STUN on udp {addr}: {e}");
                std::process::exit(1);
            }
        }
    }

    cleanup(&state).await;
    v9_platform::push::start(&state);
    let janitor = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            cleanup(&janitor).await;
        }
    });

    let listener = match tokio::net::TcpListener::bind(bind).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cannot listen on {bind}: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!("v9-platform {} listening on {bind}, public url {public_url}, github={github} google={google}", env!("CARGO_PKG_VERSION"));

    let app = routes::router(state.clone());
    let hub_state = state.clone();
    let shutdown = async move {
        wait_for_signal().await;
        tracing::info!("shutting down");
        hub_state.hub.close_all();
        // let the sockets send their close frames
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    if let Err(e) = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).with_graceful_shutdown(shutdown).await {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
