//! `testserver` binary: run the YDM test server from the command line.

use std::net::{IpAddr, SocketAddr};

use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "testserver", version, about = "YDM local HTTP test server")]
struct Args {
    /// Address to bind.
    #[arg(long, default_value = "127.0.0.1")]
    host: IpAddr,
    /// Port to bind (0 = random).
    #[arg(long, default_value_t = 8080)]
    port: u16,
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let args = Args::parse();
    let server = testserver::TestServer::spawn(SocketAddr::new(args.host, args.port)).await?;
    println!("testserver listening on {}", server.url());
    println!(
        "try: curl -r 0-99 '{}/file?size=10M' | xxd | head",
        server.url()
    );
    tokio::signal::ctrl_c().await?;
    Ok(())
}
