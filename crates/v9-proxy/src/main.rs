use std::collections::HashMap;
use std::sync::Arc;

use tokio::net::TcpListener;
use v9_proxy::collab::Collab;
use v9_proxy::config::{parse_args, USAGE};
use v9_proxy::{log, serve};

#[tokio::main]
async fn main() {
    let env: HashMap<String, String> = std::env::vars().collect();
    let cfg = match parse_args(std::env::args().skip(1), &env) {
        Ok(c) => Arc::new(c),
        Err(e) if e.is_empty() => {
            println!("{USAGE}");
            return;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    let listener = TcpListener::bind(cfg.listen).await.unwrap_or_else(|e| {
        eprintln!("cannot bind {}: {e}", cfg.listen);
        std::process::exit(1);
    });
    let collab = if cfg.collab {
        Some(Collab::start(cfg.clone()).await.unwrap_or_else(|e| {
            eprintln!("cannot start the collaboration server: {e}");
            std::process::exit(1);
        }))
    } else {
        None
    };
    let names: Vec<&str> = cfg.agents.iter().map(|a| a.name.as_str()).collect();
    log!("listening on ws://{}/ , agents: {}", cfg.listen, names.join(", "));
    if let Some(c) = &collab {
        log!("agents can delegate to each other through the collaboration server on {}", c.addr());
    }
    serve(listener, cfg, collab).await;
    log!("shutting down");
}
