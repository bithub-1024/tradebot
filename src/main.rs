use anyhow::Result;
use solana_sdk::signature::Signer;
use std::{sync::Arc, time::{Duration, Instant}};
use tokio::time::sleep;
use tracing::{error, info};

mod config;
mod jupiter;
mod trading;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("tradebot=info".parse()?),
        )
        .init();

    dotenv::dotenv().ok();

    let config = config::Config::from_env()?;
    let s = &config.settings;

    info!("=== Tradebot ===");
    info!("Wallets    : {}", config.keypairs.len());
    for (i, kp) in config.keypairs.iter().enumerate() {
        info!("  [{}] {}", i + 1, kp.pubkey());
    }
    info!("Token      : {}", s.token_mint);
    info!("Direction  : {}", match s.net_mode { -1 => "NET SELL", 1 => "NET BUY", _ => "RANDOM each cycle" });
    info!("Net/cycle  : 0 – {:.4} SOL (random)", s.net_lamports as f64 / 1e9);
    info!("Max trade  : {:.4} SOL", s.max_trade_lamports as f64 / 1e9);
    info!("Slippage   : {} bps", s.slippage_bps);
    info!("Cycle      : {} min", s.cycle_secs / 60);

    let traders: Vec<Arc<trading::Trader>> = config.keypairs
        .into_iter()
        .enumerate()
        .map(|(i, kp)| Arc::new(trading::Trader::new(i, kp, s.clone())))
        .collect();

    let cycle = Duration::from_secs(s.cycle_secs);
    let mut n = 0u64;

    loop {
        n += 1;
        let start = Instant::now();
        info!("--- cycle #{n} ({} wallets) ---", traders.len());

        let handles: Vec<_> = traders.iter().map(|t| {
            let t = Arc::clone(t);
            tokio::spawn(async move {
                if let Err(e) = t.run_cycle().await {
                    error!("[w{}] {e:#}", t.index + 1);
                }
            })
        }).collect();

        for h in handles { let _ = h.await; }

        let elapsed = start.elapsed();
        if elapsed < cycle {
            let rem = cycle - elapsed;
            info!("next cycle in {} min", rem.as_secs() / 60);
            sleep(rem).await;
        }
    }
}
