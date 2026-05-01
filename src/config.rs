use anyhow::{Context, Result};
use solana_sdk::{pubkey::Pubkey, signature::{Keypair, SeedDerivable}};
use std::str::FromStr;

pub const SOL_MINT: &str = "So11111111111111111111111111111111111111112";
const LAMPORTS_PER_SOL: f64 = 1_000_000_000.0;

#[derive(Clone)]
pub struct Settings {
    pub rpc_url: String,
    pub token_mint: Pubkey,
    pub cycle_secs: u64,
    pub net_lamports: u64,   // max net per cycle (buy or sell direction)
    pub net_mode: i8,        // 1 = always net buy, -1 = always net sell, 0 = random each cycle
    pub max_trade_lamports: u64,
    pub slippage_bps: u16,
}

pub struct Config {
    pub keypairs: Vec<Keypair>,
    pub settings: Settings,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let rpc_url = std::env::var("RPC_URL")
            .unwrap_or_else(|_| "https://api.mainnet-beta.solana.com".to_string());

        let token_mint = Pubkey::from_str(
            &std::env::var("TOKEN_MINT").context("TOKEN_MINT not set")?,
        )
        .context("Invalid TOKEN_MINT")?;

        let cycle_minutes: u64 = std::env::var("CYCLE_MINUTES")
            .unwrap_or_else(|_| "720".to_string())
            .parse()
            .context("Invalid CYCLE_MINUTES")?;
        anyhow::ensure!(cycle_minutes >= 2, "CYCLE_MINUTES must be at least 2");

        let net_buy_sol: f64 = std::env::var("NET_BUY_SOL")
            .unwrap_or_else(|_| "0.01".to_string())
            .parse()
            .context("Invalid NET_BUY_SOL")?;

        let max_trade_sol: f64 = std::env::var("MAX_TRADE_SOL")
            .unwrap_or_else(|_| "0.1".to_string())
            .parse()
            .context("Invalid MAX_TRADE_SOL")?;

        let slippage_bps: u16 = std::env::var("SLIPPAGE_BPS")
            .unwrap_or_else(|_| "100".to_string())
            .parse()
            .context("Invalid SLIPPAGE_BPS")?;

        let net_mode: i8 = std::env::var("NET_BUY")
            .unwrap_or_else(|_| "1".to_string())
            .trim().parse()
            .context("Invalid NET_BUY — use 1 (accumulate), -1 (spend), or 0 (random)")?;
        anyhow::ensure!(
            matches!(net_mode, -1 | 0 | 1),
            "NET_BUY must be 1, 0, or -1"
        );

        anyhow::ensure!(
            net_buy_sol < max_trade_sol,
            "NET_BUY_SOL ({net_buy_sol}) must be less than MAX_TRADE_SOL ({max_trade_sol})"
        );

        Ok(Self {
            keypairs: load_keypairs()?,
            settings: Settings {
                rpc_url,
                token_mint,
                cycle_secs: cycle_minutes * 60,
                net_lamports: (net_buy_sol * LAMPORTS_PER_SOL) as u64,
                net_mode,
                max_trade_lamports: (max_trade_sol * LAMPORTS_PER_SOL) as u64,
                slippage_bps,
            },
        })
    }
}

fn load_keypairs() -> Result<Vec<Keypair>> {
    let path = std::env::var("WALLETS_FILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "wallets.txt".to_string());

    if std::path::Path::new(&path).exists() {
        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("Failed to read {path}"))?;
        let kps: Vec<Keypair> = content
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .enumerate()
            .map(|(i, line)| {
                parse_keypair(line)
                    .with_context(|| format!("Bad key on line {} of {path}", i + 1))
            })
            .collect::<Result<_>>()?;
        anyhow::ensure!(!kps.is_empty(), "No keys found in {path}");
        return Ok(kps);
    }

    let key = std::env::var("WALLET_PRIVATE_KEY")
        .with_context(|| format!("Neither '{path}' nor WALLET_PRIVATE_KEY is set"))?;
    Ok(vec![parse_keypair(key.trim()).context("Failed to parse WALLET_PRIVATE_KEY")?])
}

fn parse_keypair(s: &str) -> Result<Keypair> {
    if s.starts_with('[') {
        let bytes: Vec<u8> = serde_json::from_str(s).context("Invalid JSON keypair")?;
        return from_bytes(&bytes);
    }
    from_bytes(&bs58::decode(s).into_vec().context("Invalid base58 key")?)
}

fn from_bytes(b: &[u8]) -> Result<Keypair> {
    match b.len() {
        32 => Keypair::from_seed(b).map_err(|e| anyhow::anyhow!("{e}")),
        64 => Keypair::from_bytes(b).map_err(|e| anyhow::anyhow!("{e}")),
        n  => anyhow::bail!("Expected 32 or 64 bytes, got {n}"),
    }
}
