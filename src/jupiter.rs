use anyhow::{Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

const QUOTE_API: &str = "https://lite-api.jup.ag/swap/v1/quote";
const SWAP_API:  &str = "https://lite-api.jup.ag/swap/v1/swap";

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct QuoteResponse {
    pub in_amount: String,
    pub out_amount: String,
    pub other_amount_threshold: String,
    pub swap_mode: String,
    pub slippage_bps: u16,
    pub price_impact_pct: String,
    pub route_plan: Vec<serde_json::Value>,
    #[serde(flatten)]
    pub extra: serde_json::Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SwapRequest {
    quote_response: QuoteResponse,
    user_public_key: String,
    wrap_and_unwrap_sol: bool,
    dynamic_compute_unit_limit: bool,
    prioritization_fee_lamports: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwapResponse {
    pub swap_transaction: String,
}

pub struct JupiterClient {
    http: Client,
}

impl JupiterClient {
    pub fn new() -> Self {
        Self {
            http: Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .expect("reqwest client"),
        }
    }

    pub async fn quote(
        &self,
        input_mint: &str,
        output_mint: &str,
        amount: u64,
        slippage_bps: u16,
    ) -> Result<QuoteResponse> {
        self.http
            .get(QUOTE_API)
            .query(&[
                ("inputMint",       input_mint),
                ("outputMint",      output_mint),
                ("amount",          &amount.to_string()),
                ("slippageBps",     &slippage_bps.to_string()),
                ("swapMode",        "ExactIn"),
                ("dexes",           "Raydium,Raydium CLMM,Raydium CP"),
            ])
            .send().await?.error_for_status()?
            .json().await.context("Failed to parse quote")
    }

    pub async fn get_swap_tx(&self, quote: QuoteResponse, user_pubkey: &str) -> Result<SwapResponse> {
        self.http
            .post(SWAP_API)
            .json(&SwapRequest {
                quote_response:              quote,
                user_public_key:             user_pubkey.to_string(),
                wrap_and_unwrap_sol:         true,
                dynamic_compute_unit_limit:  true,
                prioritization_fee_lamports: 10_000,
            })
            .send().await?.error_for_status()?
            .json().await.context("Failed to parse swap response")
    }
}
