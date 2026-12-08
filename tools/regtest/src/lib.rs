//! Regtest for Cheetah wallets, all on this machine:
//!
//! - [`Bitcoind`]: a regtest bitcoind (downloaded at build time) with a
//!   funded wallet, to send coins and mine blocks on demand.
//! - [`Peer`]: an LDK node on that chain, the other side of the wallet's
//!   channel: it makes invoices for the wallet to pay, and pays the wallet's.
//! - [`Agent`]: the wallet's dev server `/agent` endpoint, to read the
//!   phone's screen and tap and type into it by key.
//!
//! `wallet-e2e` puts them together into one run on a real phone.

use ldk_node::bitcoin::{Address, Amount, Network};
use ldk_node::lightning::ln::msgs::SocketAddress;
use ldk_node::lightning_invoice::{Bolt11Invoice, Bolt11InvoiceDescription, Description};
use ldk_node::{Builder, Event, Node};
use serde_json::{json, Value};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;

/// Wait for `check` to give a value, trying every 250 ms until `timeout`;
/// `what` names it in the error.
pub fn wait_for<T>(
    what: &str,
    timeout: Duration,
    mut check: impl FnMut() -> Result<Option<T>>,
) -> Result<T> {
    let start = Instant::now();
    let mut last_error = None;
    while start.elapsed() < timeout {
        match check() {
            Ok(Some(value)) => return Ok(value),
            Ok(None) => {}
            Err(error) => last_error = Some(error.to_string()),
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(match last_error {
        Some(error) => format!("timed out waiting for {what} (last error: {error})"),
        None => format!("timed out waiting for {what}"),
    }
    .into())
}

/// A regtest bitcoind in a temp folder, gone when this is dropped. Its
/// wallet starts with 101 blocks mined to it, so it has coins to send.
pub struct Bitcoind {
    node: corepc_node::Node,
    /// The wallet coins are mined to and sent from.
    wallet: corepc_node::Client,
    /// Where mined coins go.
    miner: Address,
}

impl Bitcoind {
    pub fn start() -> Result<Self> {
        let exe = std::env::var("BITCOIND_EXE")
            .ok()
            .map_or_else(corepc_node::downloaded_exe_path, Ok)?;
        let mut conf = corepc_node::Conf::default();
        // Lightning nodes read blocks over RPC and REST.
        conf.args.push("-rest");
        conf.args.push("-txindex");
        // The wallet is made below, not by `with_conf`: on Windows that
        // sometimes races bitcoind still starting ("Could not create or load
        // wallet"), and a failed start leaves bitcoind running.
        conf.wallet = None;
        let node = corepc_node::Node::with_conf(&exe, &conf)?;
        let wallet = wait_for("bitcoind's wallet", Duration::from_secs(30), || {
            Ok(node.create_wallet("default").ok())
        })?;
        let miner = wallet.new_address()?;
        let bitcoind = Self {
            node,
            wallet,
            miner,
        };
        // Coinbase coins spend after 100 blocks.
        bitcoind.mine(101)?;
        Ok(bitcoind)
    }

    /// `http://user:password@127.0.0.1:port`, for `wallet --regtest`.
    pub fn rpc_url(&self) -> Result<String> {
        let (user, password) = self.credentials()?;
        Ok(format!(
            "http://{user}:{password}@{}",
            self.node.params.rpc_socket
        ))
    }

    fn credentials(&self) -> Result<(String, String)> {
        let cookie = self
            .node
            .params
            .get_cookie_values()?
            .ok_or("bitcoind wrote no cookie")?;
        Ok((cookie.user, cookie.password))
    }

    pub fn mine(&self, blocks: usize) -> Result<()> {
        self.wallet.generate_to_address(blocks, &self.miner)?;
        Ok(())
    }

    /// Send `sats` to `address` from bitcoind's wallet (not yet mined).
    pub fn send(&self, address: &str, sats: u64) -> Result<()> {
        let address = Address::from_str(address)?.require_network(Network::Regtest)?;
        self.wallet
            .send_to_address(&address, Amount::from_sat(sats))?;
        Ok(())
    }

    pub fn height(&self) -> Result<u64> {
        Ok(self.wallet.get_block_count()?.0)
    }

    fn rpc(&self) -> Result<(String, u16, String, String)> {
        let (user, password) = self.credentials()?;
        let socket = self.node.params.rpc_socket;
        Ok((socket.ip().to_string(), socket.port(), user, password))
    }
}

/// An LDK node on [`Bitcoind`]'s chain, listening on 127.0.0.1 for the
/// wallet to open a channel to it. Stopped when dropped.
pub struct Peer {
    node: Node,
    port: u16,
}

impl Peer {
    /// Start in `dir` (a fresh folder makes a fresh node), listening on
    /// `port`, then fund it on-chain: accepting a channel keeps some coins
    /// back for fee bumping.
    pub fn start(bitcoind: &Bitcoind, dir: &Path, port: u16) -> Result<Self> {
        let (host, rpc_port, user, password) = bitcoind.rpc()?;
        let mut builder = Builder::new();
        builder.set_network(Network::Regtest);
        builder.set_storage_dir_path(dir.display().to_string());
        builder.set_chain_source_bitcoind_rpc(host, rpc_port, user, password);
        builder.set_gossip_source_p2p();
        builder.set_listening_addresses(vec![SocketAddress::from_str(&format!(
            "127.0.0.1:{port}"
        ))?])?;
        builder.set_node_alias("cheetah-regtest-peer".into())?;
        let node = builder.build()?;
        node.start()?;
        let peer = Self { node, port };

        let address = peer.node.onchain_payment().new_address()?;
        bitcoind.send(&address.to_string(), 200_000)?;
        bitcoind.mine(6)?;
        wait_for("the peer to see its coins", Duration::from_secs(60), || {
            peer.node.sync_wallets()?;
            Ok((peer.node.list_balances().spendable_onchain_balance_sats > 0).then_some(()))
        })?;
        Ok(peer)
    }

    /// `pubkey@127.0.0.1:port`, for the wallet's channel field.
    pub fn address(&self) -> String {
        format!("{}@127.0.0.1:{}", self.node.node_id(), self.port)
    }

    pub fn invoice(&self, sats: u64) -> Result<String> {
        let description =
            Bolt11InvoiceDescription::Direct(Description::new("cheetah-regtest".into())?);
        Ok(self
            .node
            .bolt11_payment()
            .receive(sats * 1000, &description, 3600)?
            .to_string())
    }

    /// Pay `invoice` and wait until it's settled.
    pub fn pay(&self, invoice: &str) -> Result<()> {
        let invoice = Bolt11Invoice::from_str(invoice.trim())?;
        let id = self.node.bolt11_payment().send(&invoice, None)?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            let Some(event) = self.node.next_event() else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let outcome = match &event {
                Event::PaymentSuccessful { payment_id, .. } if *payment_id == Some(id) => {
                    Some(Ok(()))
                }
                Event::PaymentFailed {
                    payment_id, reason, ..
                } if *payment_id == Some(id) => {
                    Some(Err(format!("the peer's payment failed: {reason:?}").into()))
                }
                _ => None,
            };
            self.node.event_handled()?;
            if let Some(outcome) = outcome {
                return outcome;
            }
        }
        Err("timed out waiting for the peer's payment".into())
    }

    /// Hand back events the peer isn't waiting on (channel opens and
    /// payments in), so its queue doesn't grow.
    pub fn drain_events(&self) -> Result<()> {
        while self.node.next_event().is_some() {
            self.node.event_handled()?;
        }
        Ok(())
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.node.stop();
    }
}

/// The dev server's `/agent` endpoint: the connected phone's screen, read
/// and driven by key (see tools/devserver/src/agent.rs).
pub struct Agent {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    next_id: u64,
}

impl Agent {
    /// Connect to the dev server on `port`, with the token it wrote to the
    /// temp folder.
    pub fn connect(port: u16) -> Result<Self> {
        let token_file = std::env::temp_dir().join(format!("cheetah-agent-token-{port}"));
        let token = std::fs::read_to_string(&token_file)
            .map_err(|error| format!("no agent token in {}: {error}", token_file.display()))?;
        let url = format!("ws://127.0.0.1:{port}/agent?token={}", token.trim());
        let (socket, _) = tungstenite::connect(url)?;
        Ok(Self { socket, next_id: 0 })
    }

    fn request(&mut self, mut request: Value) -> Result<Value> {
        self.next_id += 1;
        request["id"] = self.next_id.into();
        self.socket.send(Message::text(request.to_string()))?;
        loop {
            if let Message::Text(text) = self.socket.read()? {
                let reply: Value = serde_json::from_str(&text)?;
                if reply["ok"] == true {
                    return Ok(reply);
                }
                return Err(reply["error"]
                    .as_str()
                    .unwrap_or("the agent request failed")
                    .to_string()
                    .into());
            }
        }
    }

    /// What's on screen: `{frame, kind, key?, text?, label?}` per element.
    pub fn elements(&mut self) -> Result<Vec<Value>> {
        let reply = self.request(json!({"t": "elements"}))?;
        Ok(reply["elements"].as_array().cloned().unwrap_or_default())
    }

    /// The text of the element with `key`, if it's on screen.
    pub fn text(&mut self, key: &str) -> Result<Option<String>> {
        Ok(self
            .elements()?
            .into_iter()
            .find(|element| element["key"] == key)
            .and_then(|element| element["text"].as_str().map(str::to_string)))
    }

    pub fn tap(&mut self, key: &str) -> Result<()> {
        self.request(json!({"t": "tap", "key": key}))?;
        Ok(())
    }

    pub fn type_text(&mut self, key: &str, text: &str) -> Result<()> {
        self.request(json!({"t": "type", "key": key, "text": text}))?;
        Ok(())
    }

    /// The screen as a PNG (painted on this machine from the live tree).
    pub fn screenshot(&mut self, out: &Path) -> Result<()> {
        let reply = self.request(json!({"t": "screen", "scale": 2}))?;
        let png = reply["png"].as_str().ok_or("no png in the reply")?;
        std::fs::write(out, decode_base64(png)?)?;
        Ok(())
    }

    /// Wait for the element with `key` to show text that `done` accepts.
    pub fn wait_text(
        &mut self,
        key: &str,
        timeout: Duration,
        done: impl Fn(&str) -> bool,
    ) -> Result<String> {
        let mut last = None;
        let result = wait_for(&format!("{key} on screen"), timeout, || {
            let text = self.text(key)?;
            last = text.clone();
            Ok(text.filter(|text| done(text)))
        });
        result.map_err(|error| match last {
            Some(text) => format!("{error}; it showed {text:?}").into(),
            None => error,
        })
    }
}

/// "45,056 sats" -> 45056.
pub fn parse_sats(text: &str) -> Option<u64> {
    text.trim()
        .strip_suffix("sats")
        .or_else(|| text.trim().strip_suffix("sat"))?
        .trim()
        .replace(',', "")
        .parse()
        .ok()
}

/// Standard base64 (the agent's PNGs), without a dependency for it.
fn decode_base64(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => return Err(format!("not base64: {:?}", byte as char).into()),
        };
        buffer = (buffer << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Ok(out)
}

/// A fresh folder under the temp folder for one run.
pub fn run_dir(name: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    std::env::temp_dir().join(format!("cheetah-regtest-{name}-{stamp}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sats() {
        assert_eq!(parse_sats("45,056 sats"), Some(45_056));
        assert_eq!(parse_sats("0 sats"), Some(0));
        assert_eq!(parse_sats("1 sat"), Some(1));
        assert_eq!(parse_sats("No channels yet"), None);
    }

    #[test]
    fn decodes_base64() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("iVBORw0KGgo=").unwrap(), b"\x89PNG\r\n\x1a\n");
    }

    /// Needs bitcoind (downloaded at build time): `cargo test -p
    /// cheetah-regtest -- --ignored`.
    #[test]
    #[ignore]
    fn bitcoind_mines_and_a_peer_starts_funded() {
        let bitcoind = Bitcoind::start().unwrap();
        assert!(bitcoind.height().unwrap() >= 101);
        assert!(bitcoind.rpc_url().unwrap().starts_with("http://"));
        let dir = run_dir("peer-test");
        let peer = Peer::start(&bitcoind, &dir, 19735).unwrap();
        assert!(peer.address().ends_with("@127.0.0.1:19735"));
        assert!(peer.invoice(1_000).unwrap().starts_with("lnbcrt"));
        drop(peer);
        let _ = std::fs::remove_dir_all(dir);
    }
}
