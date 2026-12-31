//! How many coins a wallet holds, read from a Solana RPC service.
//!
//! Only the owner's public address goes out, and nothing is ever sent to the
//! chain. A failed reading keeps the last answer.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// After this time a wallet is read again.
const AGAIN: Duration = Duration::from_secs(3600);
/// After a failure sooner.
const RETRY: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(20);
const LARGEST_ANSWER: u64 = 1 << 20;
/// Readings at the same time.
const MOST: usize = 4;

/// The coin a server asks its users to hold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coin {
    /// The JSON-RPC address of a Solana node, `https://…`. It may contain the
    /// key of the service, so it is never written to the log.
    pub rpc: String,
    /// The coin's mint address.
    pub mint: String,
    /// Whole coins a holder has at least.
    pub minimum: f64,
}

impl Coin {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let near = ["http://127.0.0.1", "http://localhost"];
        if !self.rpc.starts_with("https://") && !near.iter().any(|n| self.rpc.starts_with(n)) {
            return Err("sign_in.coin.rpc must start with https://".to_owned());
        }
        if bs58::decode(&self.mint).into_vec().map(|b| b.len()) != Ok(32) {
            return Err("sign_in.coin.mint is not an address".to_owned());
        }
        if !(self.minimum.is_finite() && self.minimum > 0.0) {
            return Err("sign_in.coin.minimum must be above zero".to_owned());
        }
        Ok(())
    }
}

struct Reading {
    holder: Option<bool>,
    /// `None` while a reading is under way.
    next: Option<Instant>,
}

pub(crate) struct Reader {
    coin: Option<Coin>,
    /// Readings of an earlier coin are dropped.
    turn: u64,
    known: HashMap<String, Reading>,
    sender: Sender<(u64, String, Result<f64, String>)>,
    answers: Receiver<(u64, String, Result<f64, String>)>,
}

impl Default for Reader {
    fn default() -> Self {
        let (sender, answers) = unbounded();
        Self {
            coin: None,
            turn: 0,
            known: HashMap::new(),
            sender,
            answers,
        }
    }
}

impl Reader {
    pub(crate) fn set(&mut self, coin: Option<Coin>) {
        if self.coin != coin {
            self.coin = coin;
            self.turn += 1;
            self.known.clear();
        }
    }

    pub(crate) fn known(&self, address: &str) -> Option<bool> {
        self.known.get(address).and_then(|reading| reading.holder)
    }

    /// Take the answers that came, and read `address` when it is due.
    pub(crate) fn want(&mut self, address: &str, now: Instant) {
        while let Ok((turn, address, coins)) = self.answers.try_recv() {
            let (Some(coin), true) = (&self.coin, turn == self.turn) else {
                continue;
            };
            let Some(reading) = self.known.get_mut(&address) else {
                continue;
            };
            match coins {
                Ok(coins) => {
                    reading.holder = Some(coins >= coin.minimum);
                    reading.next = Some(now + AGAIN);
                }
                Err(why) => {
                    bevy::log::warn!("[sign-in] the coins of a wallet could not be read: {why}");
                    reading.next = Some(now + RETRY);
                }
            }
        }
        let Some(coin) = self.coin.clone() else {
            return;
        };
        let under_way = self.known.values().filter(|r| r.next.is_none()).count();
        let due = self
            .known
            .get(address)
            .is_none_or(|reading| reading.next.is_some_and(|next| next <= now));
        if !due || under_way >= MOST {
            return;
        }
        // A wallet that nobody has asked for since is forgotten.
        self.known
            .retain(|_, reading| reading.next.is_none_or(|next| now < next + AGAIN));
        let holder = self.known(address);
        let reading = Reading { holder, next: None };
        self.known.insert(address.to_owned(), reading);
        let (sender, turn, address) = (self.sender.clone(), self.turn, address.to_owned());
        std::thread::spawn(move || {
            let coins = read(&coin, &address);
            let _ = sender.send((turn, address, coins));
        });
    }
}

fn read(coin: &Coin, owner: &str) -> Result<f64, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .tls_config(lunco_assets_transport::tls_config())
        .build()
        .into();
    // An error of the client may name the address with the service's key.
    let hide = |error: ureq::Error| match error {
        ureq::Error::StatusCode(status) => format!("the service answered {status}"),
        _ => "the service could not be reached".to_owned(),
    };
    let question = json!({
        "jsonrpc": "2.0", "id": 1, "method": "getTokenAccountsByOwner",
        "params": [owner, { "mint": coin.mint }, { "encoding": "jsonParsed", "commitment": "finalized" }],
    });
    let mut answer = agent
        .post(&coin.rpc)
        .content_type("application/json")
        .send(question.to_string())
        .map_err(hide)?;
    let answer = answer
        .body_mut()
        .with_config()
        .limit(LARGEST_ANSWER)
        .read_to_string()
        .map_err(hide)?;
    let answer: Value =
        serde_json::from_str(&answer).map_err(|_| "the answer is not JSON".to_owned())?;
    sum(&answer, &coin.mint, owner)
}

/// Whole coins in all accounts that `owner` has for `mint`.
fn sum(answer: &Value, mint: &str, owner: &str) -> Result<f64, String> {
    if let Some(error) = answer.get("error") {
        return Err(format!("the service refused: {}", error["code"]));
    }
    let accounts = answer["result"]["value"]
        .as_array()
        .ok_or("the answer has no accounts")?;
    let mut coins = 0.0;
    for account in accounts {
        let info = &account["account"]["data"]["parsed"]["info"];
        if info["mint"] != mint || info["owner"] != owner {
            return Err("the answer is about another coin or wallet".to_owned());
        }
        let amount: u64 = info["tokenAmount"]["amount"]
            .as_str()
            .and_then(|text| text.parse().ok())
            .ok_or("an account has no amount")?;
        let decimals = info["tokenAmount"]["decimals"]
            .as_u64()
            .and_then(|d| i32::try_from(d).ok())
            .ok_or("an account has no decimals")?;
        coins += amount as f64 / 10f64.powi(decimals);
    }
    Ok(coins)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};

    const MINT: &str = "So11111111111111111111111111111111111111112";

    fn account(mint: &str, amount: &str) -> Value {
        json!({ "account": { "data": { "parsed": { "info": {
            "mint": mint, "owner": "ann", "tokenAmount": { "amount": amount, "decimals": 6 }
        }}}}})
    }
    fn answer(accounts: &[Value]) -> Value {
        json!({ "jsonrpc": "2.0", "id": 1, "result": { "context": { "slot": 1 }, "value": accounts } })
    }

    #[test]
    fn adds_all_accounts_of_the_one_coin() {
        let two = answer(&[account(MINT, "600000000000"), account(MINT, "400000000000")]);
        assert_eq!(sum(&two, MINT, "ann"), Ok(1_000_000.0));
        assert_eq!(sum(&answer(&[]), MINT, "ann"), Ok(0.0));
        assert!(sum(&answer(&[account("lookalike", "1")]), MINT, "ann").is_err());
        assert!(sum(&two, MINT, "bob").is_err());
        assert!(sum(&json!({ "error": { "code": -32602 } }), MINT, "ann").is_err());
        assert!(sum(&json!({}), MINT, "ann").is_err());
    }

    #[test]
    fn refuses_settings_that_cannot_work() {
        let coin = |rpc: &str, mint: &str, minimum| Coin {
            rpc: rpc.to_owned(),
            mint: mint.to_owned(),
            minimum,
        };
        assert!(
            coin("https://rpc.example/key", MINT, 1e6)
                .validate()
                .is_ok()
        );
        assert!(coin("http://rpc.example", MINT, 1e6).validate().is_err());
        assert!(
            coin("https://rpc.example", "short", 1e6)
                .validate()
                .is_err()
        );
        assert!(coin("https://rpc.example", MINT, 0.0).validate().is_err());
    }

    /// A stand-in for the service answers once each: enough, a failure, too few.
    #[test]
    fn a_failure_keeps_what_was_known() {
        let service = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let rpc = format!("http://{}", service.local_addr().unwrap());
        std::thread::spawn(move || {
            for (status, amount) in [
                ("200 OK", "5000000"),
                ("500 Oops", "0"),
                ("200 OK", "4999999"),
            ] {
                let (mut stream, _) = service.accept().unwrap();
                let mut request = Vec::new();
                let mut part = [0; 1024];
                while !String::from_utf8_lossy(&request).contains("finalized") {
                    let count = stream.read(&mut part).unwrap();
                    request.extend_from_slice(&part[..count]);
                }
                let body = answer(&[account(MINT, amount)]).to_string();
                write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let mut reader = Reader::default();
        reader.want("ann", Instant::now());
        assert!(reader.known.is_empty(), "nothing is read without a coin");
        reader.set(Some(Coin {
            rpc,
            mint: MINT.to_owned(),
            minimum: 5.0,
        }));
        let mut now = Instant::now();
        let mut read = |now: Instant| {
            reader.want("ann", now);
            let end = Instant::now() + Duration::from_secs(10);
            while reader.known["ann"].next.is_none() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
                reader.want("ann", now);
            }
            reader.known("ann")
        };
        assert_eq!(read(now), Some(true));
        now += AGAIN;
        assert_eq!(read(now), Some(true), "the service failed");
        now += RETRY;
        assert_eq!(read(now), Some(false));
    }
}
