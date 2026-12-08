//! The wallet end to end on a real phone, on regtest, driven by an agent:
//!
//!   cargo run -p cheetah-regtest --bin wallet-e2e [-- --port 8787]
//!
//! Starts bitcoind and a Lightning peer on this machine, then the wallet's
//! dev server on regtest, and waits for the phone's dev build to connect
//! (stop any other dev server on the port first). Then, only through the
//! screen, the way a person would: get an address and fund it, open a
//! channel to the peer, pay the peer's invoice, and get paid on its own,
//! checking the balances the screen shows at each step. Mining and the
//! peer's side are done here.
//!
//! Exits 0 when every step passes. On a failure it saves the screen to
//! target/wallet-e2e-failure.png and exits 1. Each run starts from fresh
//! nodes; the wallet's log is in the run's temp folder.

use cheetah_regtest::{parse_sats, run_dir, wait_for, Agent, Bitcoind, Peer, Result};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const FUNDING_SATS: u64 = 100_000;
const PAY_SATS: u64 = 5_000;
const RECEIVE_SATS: u64 = 1_000;
const PEER_PORT: u16 = 19735;

const SHORT: Duration = Duration::from_secs(30);
const LONG: Duration = Duration::from_secs(120);

fn main() {
    let port = std::env::args()
        .skip_while(|arg| arg != "--port")
        .nth(1)
        .and_then(|port| port.parse().ok())
        .unwrap_or(8787u16);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = run_dir("wallet-e2e");
    let mut server: Option<Child> = None;
    let result = run(&root, &dir, port, &mut server);
    if let Err(error) = &result {
        eprintln!("\nFAILED: {error}");
        let shot = root.join("target").join("wallet-e2e-failure.png");
        match Agent::connect(port).and_then(|mut agent| agent.screenshot(&shot)) {
            Ok(()) => eprintln!("The screen is in {}", shot.display()),
            Err(error) => eprintln!("(no screenshot: {error})"),
        }
    }
    if let Some(mut server) = server {
        let _ = server.kill();
        let _ = server.wait();
    }
    eprintln!("Run folder (wallet log, node data): {}", dir.display());
    std::process::exit(if result.is_ok() { 0 } else { 1 });
}

/// Print a step as it starts and how long it took.
fn step<T>(name: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
    let start = Instant::now();
    eprint!("  {name}... ");
    let value = work().map_err(|error| format!("{name}: {error}"))?;
    eprintln!("ok ({:.1}s)", start.elapsed().as_secs_f32());
    Ok(value)
}

fn run(root: &Path, dir: &Path, port: u16, server: &mut Option<Child>) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    if std::net::TcpListener::bind(("0.0.0.0", port)).is_err() {
        return Err(format!(
            "port {port} is in use: stop the other dev server first (or pass --port)"
        )
        .into());
    }

    eprintln!("Setting up regtest:");
    let bitcoind = step("start bitcoind", Bitcoind::start)?;
    let peer = step("start a funded Lightning peer", || {
        Peer::start(&bitcoind, &dir.join("peer"), PEER_PORT)
    })?;

    step("build the wallet", || {
        let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
            .args(["build", "-q", "-p", "wallet"])
            .current_dir(root)
            .status()?;
        Ok(status.success().then_some(()).ok_or("cargo build failed")?)
    })?;
    // The token file is the server's; a stale one would point at the last.
    let token_file = std::env::temp_dir().join(format!("cheetah-agent-token-{port}"));
    let _ = std::fs::remove_file(&token_file);
    let exe = root
        .join("target")
        .join("debug")
        .join(format!("wallet{}", std::env::consts::EXE_SUFFIX));
    let log = std::fs::File::create(dir.join("wallet.log"))?;
    *server = Some(step("start the wallet's dev server on regtest", || {
        let child = Command::new(&exe)
            .args(["--lan", "--port", &port.to_string()])
            .args(["--regtest", &bitcoind.rpc_url()?])
            .arg("--data")
            .arg(dir.join("wallet"))
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .spawn()?;
        wait_for("the dev server", SHORT, || {
            Ok(token_file.exists().then_some(()))
        })?;
        Ok(child)
    })?);

    eprintln!("\nOpen the dev build on the phone (same Wi-Fi, port {port}).");
    let mut agent = step("wait for the phone", || {
        wait_for("the phone to connect", Duration::from_secs(300), || {
            let mut agent = Agent::connect(port)?;
            agent.elements()?;
            Ok(Some(agent))
        })
    })?;

    eprintln!("\nOn the phone:");
    step("the wallet's node is up on regtest", || {
        agent.wait_text("wallet:status", LONG, |status| status == "Regtest")
    })?;

    step(&format!("fund it with {FUNDING_SATS} sats"), || {
        agent.tap("receive:address")?;
        let address = agent.wait_text("wallet:address", SHORT, |text| text.starts_with("bcrt1"))?;
        bitcoind.send(&address, FUNDING_SATS)?;
        bitcoind.mine(6)?;
        agent.wait_text("wallet:onchain", LONG, |text| {
            parse_sats(text) == Some(FUNDING_SATS)
        })
    })?;

    step("open a channel to the peer", || {
        agent.type_text("channel:peer", &peer.address())?;
        agent.tap("channel:open")?;
        agent.wait_text("channel:note", LONG, |note| {
            note.starts_with("Funding sent")
        })?;
        bitcoind.mine(6)?;
        agent.wait_text("wallet:channels", LONG, |text| text == "1 channel ready")?;
        peer.drain_events()
    })?;

    let start = lightning(&mut agent)?;
    step(&format!("pay the peer's {PAY_SATS} sat invoice"), || {
        let invoice = peer.invoice(PAY_SATS)?;
        agent.type_text("pay:invoice", &invoice)?;
        agent.tap("pay:send")?;
        let note = agent.wait_text("pay:note", LONG, |note| {
            note.starts_with("Paid") || note.contains("fail") || note.starts_with("Couldn't")
        })?;
        if !note.starts_with("Paid") {
            return Err(note.into());
        }
        agent.wait_text("wallet:lightning", SHORT, |text| {
            parse_sats(text) == Some(start - PAY_SATS)
        })
    })?;

    step(&format!("get paid {RECEIVE_SATS} sats by the peer"), || {
        agent.tap("receive:invoice")?;
        let invoice =
            agent.wait_text("wallet:invoice", SHORT, |text| text.starts_with("lnbcrt"))?;
        peer.pay(&invoice)?;
        agent.wait_text("pay:note", SHORT, |note| {
            note == format!("Received {} sats.", group(RECEIVE_SATS))
        })?;
        agent.wait_text("wallet:lightning", SHORT, |text| {
            parse_sats(text) == Some(start - PAY_SATS + RECEIVE_SATS)
        })
    })?;

    eprintln!("\nPASSED: funded, opened a channel, paid and got paid, on the phone.");
    Ok(())
}

fn lightning(agent: &mut Agent) -> Result<u64> {
    let text = agent
        .text("wallet:lightning")?
        .ok_or("no Lightning balance on screen")?;
    Ok(parse_sats(&text).ok_or(format!("can't read {text:?} as sats"))?)
}

/// 1000 -> "1,000", as the wallet writes amounts.
fn group(sats: u64) -> String {
    let digits = sats.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}
