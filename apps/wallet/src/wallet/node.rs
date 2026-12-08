//! LDK Node on its own thread. The app sends `Command`s and drains
//! `Update`s on a timer, so nothing the node does (syncing the chain,
//! finding a route) holds up the screen.

use ldk_node::bitcoin::secp256k1::PublicKey;
use ldk_node::bitcoin::Network;
use ldk_node::lightning::ln::msgs::SocketAddress;
use ldk_node::lightning_invoice::{Bolt11Invoice, Bolt11InvoiceDescription, Description};
use ldk_node::{Builder, Event, Node};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Mutinynet: a public signet with 30-second blocks, and a faucet that
/// sends coins and opens channels (faucet.mutinynet.com).
pub const ESPLORA_URL: &str = "https://mutinynet.com/api";

/// The chain the node runs on.
#[derive(Clone, Debug, PartialEq)]
pub enum Chain {
    /// Mutinynet over its Esplora server.
    Mutinynet,
    /// A local regtest bitcoind over RPC, for tests (tools/regtest).
    Regtest(BitcoindRpc),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BitcoindRpc {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

impl Chain {
    /// `http://user:password@host:port`, as `cheetah-regtest` prints it.
    pub fn regtest(url: &str) -> Option<Self> {
        let rest = url.trim().strip_prefix("http://")?;
        let (credentials, address) = rest.trim_end_matches('/').rsplit_once('@')?;
        let (user, password) = credentials.split_once(':')?;
        let (host, port) = address.rsplit_once(':')?;
        Some(Chain::Regtest(BitcoindRpc {
            host: host.to_string(),
            port: port.parse().ok()?,
            user: user.to_string(),
            password: password.to_string(),
        }))
    }

    /// What the screen says the wallet is on.
    pub fn label(&self) -> &'static str {
        match self {
            Chain::Mutinynet => "Signet · Mutinynet",
            Chain::Regtest(_) => "Regtest",
        }
    }
}

/// How often balances are re-read when nothing happens.
const BALANCES_EVERY: Duration = Duration::from_secs(2);
/// What invoices this wallet makes say they are for.
const INVOICE_DESCRIPTION: &str = "Cheetah wallet";
const INVOICE_EXPIRY_SECS: u32 = 3600;

pub enum Command {
    NewAddress,
    Invoice {
        sats: u64,
    },
    Pay {
        invoice: String,
    },
    /// Open a channel of `sats` to a node at `peer` (`pubkey@host:port`),
    /// paid for from the on-chain balance.
    OpenChannel {
        peer: String,
        sats: u64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    Started {
        node_id: String,
    },
    /// The node couldn't be built or started; nothing else will come.
    Failed(String),
    Balances {
        onchain_sats: u64,
        lightning_sats: u64,
        channels: usize,
        usable_channels: usize,
    },
    Address(String),
    Invoice(String),
    /// A payment was handed to the node; `Paid` or `PayFailed` follows.
    Paying,
    Paid {
        fee_sats: Option<u64>,
    },
    PayFailed(String),
    Received {
        sats: u64,
    },
    /// A channel open was handed to the node; `ChannelPending` follows
    /// once its funding transaction is out, `ChannelReady` once confirmed.
    ChannelOpening,
    ChannelPending,
    ChannelReady,
    /// A channel couldn't be opened, or closed.
    ChannelFailed(String),
    /// A request the node turned down (an address or invoice it couldn't make).
    Error(String),
}

/// The node thread's inbox, and what it has reported so far. Cloned into
/// every app the dev server makes (one per connection): a new app replays
/// the reports to catch up with the same node.
#[derive(Clone)]
pub struct NodeHandle {
    commands: Sender<Command>,
    reports: Arc<Mutex<Reports>>,
    chain: Chain,
}

#[derive(Default)]
struct Reports {
    /// Everything but balances, oldest first.
    log: Vec<Update>,
    /// The latest balances, and how many have come (they come every few
    /// seconds, so only the last is kept).
    balances: Option<Update>,
    balances_count: u64,
}

/// Where one app is in the reports.
#[derive(Default)]
pub struct Cursor {
    log: usize,
    balances_count: u64,
}

impl NodeHandle {
    /// Build and start a node keeping its keys, wallet and channels in
    /// `storage_dir`, on `chain`, on a thread of its own.
    pub fn spawn(storage_dir: PathBuf, chain: Chain) -> Self {
        let (commands, command_rx) = channel();
        let reports = Arc::new(Mutex::new(Reports::default()));
        let shared = Arc::clone(&reports);
        let node_chain = chain.clone();
        std::thread::Builder::new()
            .name("ldk-node".into())
            .spawn(move || run(&storage_dir, &node_chain, command_rx, &shared))
            .expect("ldk-node thread");
        Self {
            commands,
            reports,
            chain,
        }
    }

    pub fn chain(&self) -> &Chain {
        &self.chain
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// What was reported since `cursor`, which moves past it.
    pub fn updates(&self, cursor: &mut Cursor) -> Vec<Update> {
        let reports = self.reports.lock().unwrap();
        let mut updates = reports.log[cursor.log.min(reports.log.len())..].to_vec();
        cursor.log = reports.log.len();
        if reports.balances_count != cursor.balances_count {
            updates.extend(reports.balances.clone());
            cursor.balances_count = reports.balances_count;
        }
        updates
    }
}

fn report(reports: &Mutex<Reports>, update: Update) {
    let mut reports = reports.lock().unwrap();
    if matches!(update, Update::Balances { .. }) {
        reports.balances = Some(update);
        reports.balances_count += 1;
    } else {
        reports.log.push(update);
    }
}

fn run(storage_dir: &Path, chain: &Chain, commands: Receiver<Command>, reports: &Mutex<Reports>) {
    let node = match start(storage_dir, chain) {
        Ok(node) => node,
        Err(error) => {
            report(reports, Update::Failed(error));
            return;
        }
    };
    report(
        reports,
        Update::Started {
            node_id: node.node_id().to_string(),
        },
    );
    let mut balances_at: Option<Instant> = None;
    loop {
        match commands.recv_timeout(Duration::from_millis(250)) {
            Ok(command) => report(reports, handle(&node, command)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        while let Some(event) = node.next_event() {
            if let Some(update) = describe(&event) {
                report(reports, update);
            }
            let _ = node.event_handled();
            // Something happened: show the balances it changed now.
            balances_at = None;
        }
        if balances_at.is_none_or(|at| at.elapsed() >= BALANCES_EVERY) {
            report(reports, balances(&node));
            balances_at = Some(Instant::now());
        }
    }
    let _ = node.stop();
}

fn start(storage_dir: &Path, chain: &Chain) -> Result<Node, String> {
    std::fs::create_dir_all(storage_dir)
        .map_err(|error| format!("Couldn't make {}: {error}", storage_dir.display()))?;
    let mut builder = Builder::new();
    // Keys, wallet and channels; the seed is a `keys_seed` file in here.
    builder.set_storage_dir_path(storage_dir.display().to_string());
    match chain {
        Chain::Mutinynet => {
            builder.set_network(Network::Signet);
            builder.set_chain_source_esplora(ESPLORA_URL.into(), None);
        }
        Chain::Regtest(rpc) => {
            builder.set_network(Network::Regtest);
            builder.set_chain_source_bitcoind_rpc(
                rpc.host.clone(),
                rpc.port,
                rpc.user.clone(),
                rpc.password.clone(),
            );
        }
    }
    // Gossip from peers: Mutinynet's rapid gossip sync server serves an
    // empty snapshot. Paying across the wallet's own channel needs none.
    builder.set_gossip_source_p2p();
    let node = builder
        .build()
        .map_err(|error| format!("Couldn't set up the node: {error}"))?;
    node.start()
        .map_err(|error| format!("Couldn't start the node: {error}"))?;
    Ok(node)
}

fn handle(node: &Node, command: Command) -> Update {
    match command {
        Command::NewAddress => match node.onchain_payment().new_address() {
            Ok(address) => Update::Address(address.to_string()),
            Err(error) => Update::Error(format!("Couldn't make an address: {error}")),
        },
        Command::Invoice { sats } => {
            let description =
                Description::new(INVOICE_DESCRIPTION.into()).map(Bolt11InvoiceDescription::Direct);
            let invoice = description
                .map_err(|error| error.to_string())
                .and_then(|description| {
                    node.bolt11_payment()
                        .receive(sats * 1000, &description, INVOICE_EXPIRY_SECS)
                        .map_err(|error| error.to_string())
                });
            match invoice {
                Ok(invoice) => Update::Invoice(invoice.to_string()),
                Err(error) => Update::Error(format!("Couldn't make an invoice: {error}")),
            }
        }
        Command::Pay { invoice } => {
            let Ok(invoice) = Bolt11Invoice::from_str(invoice.trim()) else {
                return Update::PayFailed("That isn't a Lightning invoice.".into());
            };
            if invoice.amount_milli_satoshis().is_none() {
                return Update::PayFailed("That invoice has no amount.".into());
            }
            match node.bolt11_payment().send(&invoice, None) {
                Ok(_) => Update::Paying,
                Err(error) => Update::PayFailed(format!("Couldn't pay: {error}")),
            }
        }
        Command::OpenChannel { peer, sats } => {
            let Some((node_id, address)) = parse_peer(&peer) else {
                return Update::ChannelFailed(
                    "That isn't a node address. Use pubkey@host:port.".into(),
                );
            };
            match node.open_channel(node_id, address, sats, None, None) {
                Ok(_) => Update::ChannelOpening,
                Err(error) => Update::ChannelFailed(format!("Couldn't open a channel: {error}")),
            }
        }
    }
}

/// `pubkey@host:port`, as faucets and explorers give a node's address.
fn parse_peer(peer: &str) -> Option<(PublicKey, SocketAddress)> {
    let (node_id, address) = peer.trim().split_once('@')?;
    Some((
        PublicKey::from_str(node_id).ok()?,
        SocketAddress::from_str(address).ok()?,
    ))
}

fn balances(node: &Node) -> Update {
    let balances = node.list_balances();
    let channels = node.list_channels();
    Update::Balances {
        onchain_sats: balances.total_onchain_balance_sats,
        lightning_sats: balances.total_lightning_balance_sats,
        usable_channels: channels.iter().filter(|channel| channel.is_usable).count(),
        channels: channels.len(),
    }
}

fn describe(event: &Event) -> Option<Update> {
    match event {
        Event::PaymentSuccessful { fee_paid_msat, .. } => Some(Update::Paid {
            fee_sats: fee_paid_msat.map(|msat| msat.div_ceil(1000)),
        }),
        Event::PaymentFailed { reason, .. } => Some(Update::PayFailed(match reason {
            Some(reason) => format!("The payment failed: {reason:?}."),
            None => "The payment failed.".into(),
        })),
        Event::PaymentReceived { amount_msat, .. } => Some(Update::Received {
            sats: amount_msat / 1000,
        }),
        Event::ChannelPending { .. } => Some(Update::ChannelPending),
        Event::ChannelReady { .. } => Some(Update::ChannelReady),
        Event::ChannelClosed { reason, .. } => Some(Update::ChannelFailed(match reason {
            Some(reason) => format!("The channel closed: {reason}."),
            None => "The channel closed.".into(),
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_peer, BitcoindRpc, Chain};

    #[test]
    fn reads_a_bitcoind_url() {
        assert_eq!(
            Chain::regtest("http://__cookie__:p4ss:w0rd@127.0.0.1:18443/"),
            Some(Chain::Regtest(BitcoindRpc {
                host: "127.0.0.1".into(),
                port: 18443,
                user: "__cookie__".into(),
                password: "p4ss:w0rd".into(),
            }))
        );
        assert_eq!(Chain::regtest("127.0.0.1:18443"), None, "no scheme");
        assert_eq!(Chain::regtest("http://127.0.0.1:18443"), None, "no login");
    }

    #[test]
    fn reads_a_node_address() {
        let id = "02eadbd9e7557375161df8b646776a547c5cbc2e95b3071ec81553f8ec8ea0b8c4";
        let (node_id, address) = parse_peer(&format!(" {id}@45.79.52.207:9735 ")).unwrap();
        assert_eq!(node_id.to_string(), id);
        assert_eq!(address.to_string(), "45.79.52.207:9735");
        assert!(parse_peer(&format!("{id}@example.com:9735")).is_some());
        assert!(parse_peer(id).is_none(), "no address");
        assert!(parse_peer("nope@45.79.52.207:9735").is_none(), "not a key");
        assert!(
            parse_peer(&format!("{id}@45.79.52.207")).is_none(),
            "no port"
        );
    }
}
