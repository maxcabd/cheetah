//! A Lightning wallet on LDK Node: balances, an on-chain address to fund
//! it, an invoice to receive, and a field to pay an invoice. On Mutinynet,
//! or a local regtest for tests; see `node.rs`.
//!
//! The node runs on its own thread. A timer drains what it reports every
//! half second, so the screen never waits on it.

// Written against the runtime crate's own paths (`crate::app`, ...): phone
// builds compile this file inside the runtime (feature `wallet`), and the
// dev server's main.rs re-exports the same paths.
use crate::app::{Action, App, Event, HostInfo, ViewContext};
use crate::element::Element;
use crate::native_api::NativeCall;
use serde::Serialize;

pub mod node;

use node::{Chain, Command, Cursor, NodeHandle, Update};

/// How often the node's updates are drained.
const POLL_MS: u64 = 500;
/// What "Request" asks for.
const REQUEST_SATS: u64 = 1_000;
/// The size of channel "Open channel" opens, paid from the on-chain balance.
const CHANNEL_SATS: u64 = 50_000;
/// Kept back on-chain for the channel's funding fee.
const CHANNEL_FEE_ROOM: u64 = 2_000;

#[derive(Default)]
enum Status {
    #[default]
    Starting,
    Ready,
    Failed(String),
}

/// How a line of feedback reads: plain, good news, or a problem.
#[derive(Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Tone {
    #[default]
    Muted,
    Good,
    Bad,
}

pub struct WalletApp {
    host: HostInfo,
    node: Option<NodeHandle>,
    /// Where this app is in what the node reported.
    cursor: Cursor,
    status: Status,
    node_id: String,
    onchain_sats: u64,
    lightning_sats: u64,
    channels: usize,
    usable_channels: usize,
    address: String,
    invoice: String,
    /// The invoice being typed or pasted into the pay field.
    pay_draft: String,
    /// What happened to the last payment, sent or received.
    note: String,
    note_tone: Tone,
    /// The node address typed or pasted into the channel field.
    channel_draft: String,
    /// How the last channel open is going.
    channel_note: String,
    channel_tone: Tone,
    actions: Vec<Action>,
    /// Haptics for the host to play after the next frame.
    calls: Vec<NativeCall>,
    /// Past the first poll: a new app first replays what the node already
    /// reported, and that shouldn't buzz again.
    live: bool,
}

impl WalletApp {
    /// A wallet reporting from `node`; tests pass `None` and feed `apply`.
    pub fn new(node: Option<NodeHandle>) -> Self {
        Self {
            host: HostInfo::default(),
            node,
            cursor: Cursor::default(),
            status: Status::default(),
            node_id: String::new(),
            onchain_sats: 0,
            lightning_sats: 0,
            channels: 0,
            usable_channels: 0,
            address: String::new(),
            invoice: String::new(),
            pay_draft: String::new(),
            note: String::new(),
            note_tone: Tone::Muted,
            channel_draft: String::new(),
            channel_note: String::new(),
            channel_tone: Tone::Muted,
            actions: vec![Action::Timer {
                name: "poll".into(),
                ms: POLL_MS,
            }],
            calls: Vec::new(),
            live: false,
        }
    }

    /// Play a haptic: `light`, `success` or `error` (the host's `haptics`).
    fn haptic(&mut self, style: &str) {
        self.calls.push(NativeCall::new("haptics", style, "{}"));
    }

    /// A haptic for news from the node, once it's live (not replayed).
    fn feedback(&mut self, style: &str) {
        if self.live {
            self.haptic(style);
        }
    }

    fn send(&mut self, command: Command) {
        if !matches!(self.status, Status::Ready) {
            return;
        }
        if let Some(node) = &self.node {
            node.send(command);
        }
    }

    fn poll(&mut self) {
        let updates: Vec<Update> = match &self.node {
            Some(node) => node.updates(&mut self.cursor),
            None => Vec::new(),
        };
        for update in updates {
            self.apply(update);
        }
        self.live = true;
        // A failed node reports nothing more.
        if !matches!(self.status, Status::Failed(_)) {
            self.actions.push(Action::Timer {
                name: "poll".into(),
                ms: POLL_MS,
            });
        }
    }

    /// Take in one thing the node reported.
    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Started { node_id } => {
                println!("wallet: node {node_id}");
                self.node_id = node_id;
                self.status = Status::Ready;
            }
            Update::Failed(error) => self.status = Status::Failed(error),
            Update::Balances {
                onchain_sats,
                lightning_sats,
                channels,
                usable_channels,
            } => {
                self.onchain_sats = onchain_sats;
                self.lightning_sats = lightning_sats;
                self.channels = channels;
                self.usable_channels = usable_channels;
            }
            // Printed too: in dev mode they can be copied from the terminal.
            Update::Address(address) => {
                println!("wallet: address {address}");
                self.address = address;
            }
            Update::Invoice(invoice) => {
                println!("wallet: invoice {invoice}");
                self.invoice = invoice;
            }
            Update::Paying => self.note(Tone::Muted, "Paying…".into()),
            Update::Paid { fee_sats } => {
                self.pay_draft.clear();
                let fee =
                    fee_sats.map_or(String::new(), |fee| format!(" The fee was {}.", sats(fee)));
                self.note(Tone::Good, format!("Paid.{fee}"));
                self.feedback("success");
            }
            Update::PayFailed(error) | Update::Error(error) => {
                self.note(Tone::Bad, error);
                self.feedback("error");
            }
            Update::Received { sats: amount } => {
                self.invoice.clear();
                self.note(Tone::Good, format!("Received {}.", sats(amount)));
                self.feedback("success");
            }
            Update::ChannelOpening => self.channel_note(Tone::Muted, "Opening the channel…".into()),
            Update::ChannelPending => {
                self.channel_draft.clear();
                self.channel_note(
                    Tone::Muted,
                    "Funding sent. The channel is ready after it confirms.".into(),
                );
            }
            Update::ChannelReady => {
                self.channel_note(Tone::Good, "The channel is ready.".into());
                self.feedback("success");
            }
            Update::ChannelFailed(error) => {
                self.channel_note(Tone::Bad, error);
                self.feedback("error");
            }
        }
    }

    fn channel_note(&mut self, tone: Tone, text: String) {
        self.channel_note = text;
        self.channel_tone = tone;
    }

    fn note(&mut self, tone: Tone, text: String) {
        self.note = text;
        self.note_tone = tone;
    }

    fn model(&self) -> WalletModel {
        let (status, status_tone) = match &self.status {
            Status::Starting => ("Starting your node…".to_string(), Tone::Muted),
            Status::Ready => (
                self.node
                    .as_ref()
                    .map_or(Chain::Mutinynet.label(), |node| node.chain().label())
                    .to_string(),
                Tone::Good,
            ),
            Status::Failed(error) => (error.clone(), Tone::Bad),
        };
        let channels = match (self.channels, self.usable_channels) {
            (0, _) => "No channels yet".to_string(),
            (all, usable) if usable == all => plural(all, "channel", "ready"),
            (all, usable) => format!("{usable} of {all} channels ready"),
        };
        let ready = matches!(self.status, Status::Ready);
        WalletModel {
            safe_top: self.host.safe_top.max(20.0),
            bottom_space: self.host.safe_bottom.max(self.host.keyboard_inset) + 16.0,
            glass: self.host.glass,
            status,
            status_tone,
            total: sats(self.onchain_sats + self.lightning_sats),
            onchain: sats(self.onchain_sats),
            lightning: sats(self.lightning_sats),
            channels,
            node_id: short(&self.node_id),
            address: self.address.clone(),
            invoice: self.invoice.clone(),
            request_label: format!("Request {}", sats(REQUEST_SATS)),
            pay_draft: self.pay_draft.clone(),
            can_pay: ready && !self.pay_draft.trim().is_empty(),
            ready,
            note: self.note.clone(),
            note_tone: self.note_tone,
            channel_draft: self.channel_draft.clone(),
            open_label: format!(
                "Open a {} channel",
                sats(CHANNEL_SATS).trim_end_matches('s')
            ),
            can_open: ready
                && !self.channel_draft.trim().is_empty()
                && self.onchain_sats >= CHANNEL_SATS + CHANNEL_FEE_ROOM,
            channel_hint: format!(
                "Paste a node's pubkey@host:port. The channel takes {} from your on-chain balance.",
                sats(CHANNEL_SATS)
            ),
            channel_note: self.channel_note.clone(),
            channel_tone: self.channel_tone,
        }
    }
}

#[derive(Serialize)]
struct WalletModel {
    safe_top: f32,
    /// Room under the last card for the home indicator, or the keyboard
    /// while it's up, so the end of the page can scroll into view.
    bottom_space: f32,
    /// Liquid Glass buttons (iOS 26).
    glass: bool,
    status: String,
    status_tone: Tone,
    total: String,
    onchain: String,
    lightning: String,
    channels: String,
    node_id: String,
    address: String,
    invoice: String,
    request_label: String,
    pay_draft: String,
    can_pay: bool,
    ready: bool,
    note: String,
    note_tone: Tone,
    channel_draft: String,
    open_label: String,
    can_open: bool,
    channel_hint: String,
    channel_note: String,
    channel_tone: Tone,
}

impl App for WalletApp {
    fn view(&self, context: &ViewContext) -> Element {
        context.view("Wallet", &self.model())
    }

    fn update(&mut self, event: Event) {
        match event.kind.as_str() {
            "host" => {
                if let Ok(host) = serde_json::from_str::<HostInfo>(&event.payload) {
                    self.host = host;
                }
            }
            "timer" if event.payload == "poll" => self.poll(),
            "change" if event.key.as_deref() == Some("pay:invoice") => {
                self.pay_draft = event.payload;
            }
            "change" if event.key.as_deref() == Some("channel:peer") => {
                self.channel_draft = event.payload;
            }
            "click" => {
                // Gray buttons have no key, so every click here is a press.
                if self.ready() {
                    self.haptic("light");
                }
                self.click(event.key.as_deref());
            }
            _ => {}
        }
    }

    fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    fn take_native_calls(&mut self) -> Vec<NativeCall> {
        std::mem::take(&mut self.calls)
    }

    fn views(&self) -> Vec<(&'static str, &'static str)> {
        vec![("views/wallet.view", include_str!("views/wallet.view"))]
    }
}

impl WalletApp {
    fn ready(&self) -> bool {
        matches!(self.status, Status::Ready)
    }

    fn click(&mut self, key: Option<&str>) {
        match key {
            Some("receive:address") => self.send(Command::NewAddress),
            Some("receive:invoice") => self.send(Command::Invoice { sats: REQUEST_SATS }),
            Some("pay:send") => {
                let invoice = self.pay_draft.trim().to_string();
                if !invoice.is_empty() {
                    self.note(Tone::Muted, "Checking the invoice…".into());
                    self.send(Command::Pay { invoice });
                }
            }
            Some("channel:open") => {
                let peer = self.channel_draft.trim().to_string();
                if !peer.is_empty() {
                    self.send(Command::OpenChannel {
                        peer,
                        sats: CHANNEL_SATS,
                    });
                }
            }
            _ => {}
        }
    }
}

/// `12345` as "12,345 sats".
fn sats(amount: u64) -> String {
    let digits = amount.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{grouped} {}", if amount == 1 { "sat" } else { "sats" })
}

fn plural(count: usize, noun: &str, state: &str) -> String {
    format!(
        "{count} {noun}{} {state}",
        if count == 1 { "" } else { "s" }
    )
}

/// A node id's first and last eight characters.
fn short(id: &str) -> String {
    if id.len() <= 20 {
        return id.to_string();
    }
    format!("{}…{}", &id[..8], &id[id.len() - 8..])
}

#[cfg(test)]
mod tests;
