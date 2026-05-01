use anyhow::{Context, Result};
use rand::{Rng, SeedableRng, rngs::SmallRng};
use solana_client::nonblocking::rpc_client::RpcClient;
use solana_sdk::{
    commitment_config::CommitmentConfig,
    signature::{Keypair, Signature, Signer},
    transaction::VersionedTransaction,
};
use std::time::Duration;
use tokio::time::sleep;
use tracing::{info, warn};

use crate::{config::{Settings, SOL_MINT}, jupiter::JupiterClient};

const FEE_RESERVE_LAMPORTS: u64 = 10_000_000; // 0.01 SOL buffer for fees

pub struct Trader {
    pub index: usize,
    keypair: Keypair,
    settings: Settings,
    jupiter: JupiterClient,
    rpc: RpcClient,
}

impl Trader {
    pub fn new(index: usize, keypair: Keypair, settings: Settings) -> Self {
        let rpc = RpcClient::new_with_commitment(
            settings.rpc_url.clone(),
            CommitmentConfig::confirmed(),
        );
        Self { index, keypair, jupiter: JupiterClient::new(), settings, rpc }
    }

    fn w(&self) -> usize { self.index + 1 }

    fn pubkey_short(&self) -> String {
        let s = self.keypair.pubkey().to_string();
        format!("{}..{}", &s[..4], &s[s.len()-4..])
    }

    pub async fn run_cycle(&self) -> Result<()> {
        let mut rng = SmallRng::from_entropy();

        let buffer = (self.settings.cycle_secs / 5).max(30);
        let window = self.settings.cycle_secs.saturating_sub(buffer);
        let delay = if window > 0 { rng.gen_range(0..=window) } else { 0 };

        info!("[w{}] {} — trades in {}m {:02}s", self.w(), self.pubkey_short(), delay/60, delay%60);
        sleep(Duration::from_secs(delay)).await;

        let balance = self.rpc.get_balance(&self.keypair.pubkey()).await
            .context("Failed to fetch balance")?;

        if balance < self.settings.max_trade_lamports + FEE_RESERVE_LAMPORTS {
            anyhow::bail!("[w{}] Low balance: {:.4} SOL", self.w(), balance as f64 / 1e9);
        }
        info!("[w{}] Balance: {:.4} SOL", self.w(), balance as f64 / 1e9);

        self.execute_pair(&mut rng).await
    }

    async fn execute_pair(&self, rng: &mut SmallRng) -> Result<()> {
        let max   = self.settings.max_trade_lamports;
        let min   = (max / 10).max(1);
        // net must not exceed max-min, otherwise gen_range(min..=(max-net)) panics
        let net   = rng.gen_range(0..=self.settings.net_lamports.min(max.saturating_sub(min)));
        let token = self.settings.token_mint.to_string();

        // net_mode: 1=net buy, -1=net sell, 0=random per cycle
        let net_sell = match self.settings.net_mode {
            -1 => true,
            1  => false,
            _  => rng.gen_bool(0.5),
        };
        let (buy_sol, sell_sol) = if net_sell {
            let buy = rng.gen_range(min..=(max - net));
            (buy, buy + net)
        } else {
            let sell = rng.gen_range(min..=(max - net));
            (sell + net, sell)
        };

        let sell_first = rng.gen_bool(0.5);
        let dir = if net_sell { "net SELL" } else { "net BUY" };
        let order = if sell_first { "SELL→BUY" } else { "BUY→SELL" };
        let pause = {
            let lo = (self.settings.cycle_secs / 10).max(5);
            let hi = (self.settings.cycle_secs / 5).max(lo);
            rng.gen_range(lo..=hi)
        };

        info!("[w{}] {dir} | {order} | buy {:.6} SOL | sell ~{:.6} SOL | net {:.6} SOL",
            self.w(), buy_sol as f64/1e9, sell_sol as f64/1e9, net as f64/1e9);

        if sell_first {
            // SELL first: use a price quote to estimate tokens_to_sell,
            // then buy. Token amount = ref_tokens * sell_sol / buy_sol.
            let ref_q = self.jupiter.quote(SOL_MINT, &token, buy_sol, self.settings.slippage_bps)
                .await.context("Price quote failed")?;
            let ref_tokens: u64 = ref_q.out_amount.parse().context("Invalid out_amount")?;
            let tokens_to_sell = (ref_tokens as u128 * sell_sol as u128 / buy_sol as u128) as u64;

            let token_bal = self.token_balance().await;
            info!("[w{}] token balance: {token_bal}, need: {tokens_to_sell}", self.w());
            if token_bal < tokens_to_sell {
                warn!("[w{}] insufficient tokens ({token_bal} < {tokens_to_sell}), switching to BUY→SELL", self.w());
                // Fall through to BUY→SELL block below by re-entering that path inline.
                info!("[w{}] BUY {:.6} SOL...", self.w(), buy_sol as f64/1e9);
                let (sig, tokens_received) = self.swap_with_retry(SOL_MINT, &token, buy_sol)
                    .await.context("Buy failed")?;
                info!("[w{}] BUY ok  sig={sig}", self.w());
                let tokens_to_sell2 = (tokens_received as u128 * sell_sol as u128 / buy_sol as u128) as u64;
                info!("[w{}] waiting {}m {}s...", self.w(), pause/60, pause%60);
                sleep(Duration::from_secs(pause)).await;
                info!("[w{}] SELL {tokens_to_sell2} tokens...", self.w());
                let (sig, _) = self.swap_with_retry(&token, SOL_MINT, tokens_to_sell2)
                    .await.context("Sell failed")?;
                info!("[w{}] SELL ok  sig={sig}", self.w());
                return Ok(());
            }

            info!("[w{}] SELL {tokens_to_sell} tokens...", self.w());
            let (sig, _) = self.swap_with_retry(&token, SOL_MINT, tokens_to_sell)
                .await.context("Sell failed")?;
            info!("[w{}] SELL ok  sig={sig}", self.w());

            info!("[w{}] waiting {}m {}s...", self.w(), pause/60, pause%60);
            sleep(Duration::from_secs(pause)).await;

            info!("[w{}] BUY {:.6} SOL...", self.w(), buy_sol as f64/1e9);
            let (sig, _) = self.swap_with_retry(SOL_MINT, &token, buy_sol)
                .await.context("Buy failed")?;
            info!("[w{}] BUY ok  sig={sig}", self.w());
        } else {
            // BUY first: use actual received tokens to size the sell.
            info!("[w{}] BUY {:.6} SOL...", self.w(), buy_sol as f64/1e9);
            let (sig, tokens_received) = self.swap_with_retry(SOL_MINT, &token, buy_sol)
                .await.context("Buy failed")?;
            info!("[w{}] BUY ok  sig={sig}", self.w());

            let tokens_to_sell = (tokens_received as u128 * sell_sol as u128 / buy_sol as u128) as u64;

            info!("[w{}] waiting {}m {}s...", self.w(), pause/60, pause%60);
            sleep(Duration::from_secs(pause)).await;

            info!("[w{}] SELL {tokens_to_sell} tokens...", self.w());
            let (sig, _) = self.swap_with_retry(&token, SOL_MINT, tokens_to_sell)
                .await.context("Sell failed")?;
            info!("[w{}] SELL ok  sig={sig}", self.w());
        }

        Ok(())
    }

    async fn token_balance(&self) -> u64 {
        let result: anyhow::Result<u64> = async {
            let resp: serde_json::Value = reqwest::Client::new()
                .post(&self.settings.rpc_url)
                .json(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "getTokenAccountsByOwner",
                    "params": [
                        self.keypair.pubkey().to_string(),
                        { "mint": self.settings.token_mint.to_string() },
                        { "encoding": "jsonParsed", "commitment": "confirmed" }
                    ]
                }))
                .send().await?
                .json().await?;

            let total: u64 = resp["result"]["value"]
                .as_array()
                .unwrap_or(&vec![])
                .iter()
                .filter_map(|a| {
                    a["account"]["data"]["parsed"]["info"]["tokenAmount"]["amount"]
                        .as_str()
                        .and_then(|s| s.parse::<u64>().ok())
                })
                .sum();
            Ok(total)
        }.await;

        match result {
            Ok(bal) => { info!("[w{}] token balance: {bal}", self.w()); bal }
            Err(e)  => { warn!("[w{}] token_balance error: {e:#}", self.w()); 0 }
        }
    }

    async fn swap_with_retry(
        &self, input: &str, output: &str, amount: u64,
    ) -> Result<(Signature, u64)> {
        let mut last_err = anyhow::anyhow!("no attempts");
        for attempt in 1..=3_u32 {
            // Double slippage on each retry: 1x → 2x → 4x
            let slippage = self.settings.slippage_bps * (1 << (attempt - 1));
            match self.swap(input, output, amount, slippage).await {
                Ok(v) => return Ok(v),
                Err(e) => {
                    warn!("[w{}] attempt {attempt}/3 (slip={slippage}bps): {e:#}", self.w());
                    last_err = e;
                    if attempt < 3 { sleep(Duration::from_secs(5 * attempt as u64)).await; }
                }
            }
        }
        Err(last_err)
    }

    async fn swap(&self, input: &str, output: &str, amount: u64, slippage_bps: u16) -> Result<(Signature, u64)> {
        let quote = self.jupiter
            .quote(input, output, amount, slippage_bps)
            .await.context("Quote failed")?;

        let out_amount: u64 = quote.out_amount.parse().context("Invalid out_amount")?;
        info!("[w{}] quote: {amount} -> {out_amount}  impact={}%", self.w(), quote.price_impact_pct);

        let swap_resp = self.jupiter
            .get_swap_tx(quote, &self.keypair.pubkey().to_string())
            .await.context("Swap tx failed")?;

        #[allow(deprecated)]
        let tx_bytes = base64::decode(&swap_resp.swap_transaction)
            .context("base64 decode failed")?;
        let vtx: VersionedTransaction = bincode::deserialize(&tx_bytes)
            .context("deserialize failed")?;
        let signed = VersionedTransaction::try_new(vtx.message, &[&self.keypair])
            .context("sign failed")?;

        let sig = self.rpc.send_and_confirm_transaction(&signed).await
            .context("send_and_confirm failed")?;

        Ok((sig, out_amount))
    }
}
