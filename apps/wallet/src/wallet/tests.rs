use super::*;
use runtime::app::{Event, ViewContext, Viewport};
use runtime::views::Views;
use std::path::Path;

fn event(kind: &str, key: Option<&str>, payload: &str) -> Event {
    Event {
        id: 0,
        key: key.map(str::to_string),
        kind: kind.into(),
        payload: payload.into(),
    }
}

/// A wallet that has started, been funded and opened a channel.
fn funded() -> WalletApp {
    let mut app = WalletApp::new(None);
    app.update(event("host", None, r#"{"safeTop":59,"safeBottom":34}"#));
    app.apply(Update::Started {
        node_id: "02e2a3f5c1d0b8a7f6e5d4c3b2a1908f7e6d5c4b3a291807f6e5d4c3b2a19080ff".into(),
    });
    app.apply(Update::Balances {
        onchain_sats: 98_765,
        lightning_sats: 50_000,
        channels: 1,
        usable_channels: 1,
    });
    app
}

fn find<'e>(element: &'e Element, key: &str) -> Option<&'e Element> {
    if element.key.as_deref() == Some(key) {
        return Some(element);
    }
    element.children.iter().find_map(|child| find(child, key))
}

fn text_of(screen: &Element, key: &str) -> String {
    find(screen, key)
        .unwrap_or_else(|| panic!("nothing with key {key}"))
        .props
        .text
        .clone()
        .unwrap_or_default()
}

fn screen(app: &WalletApp, views: &Views) -> Element {
    app.view(
        &ViewContext::new(
            Viewport {
                width: 393.0,
                height: 852.0,
            },
            None,
        )
        .with_views(views),
    )
}

fn haptics(app: &mut WalletApp) -> Vec<String> {
    app.take_native_calls()
        .into_iter()
        .filter(|call| call.module == "haptics")
        .map(|call| call.method)
        .collect()
}

#[test]
fn presses_tap_and_news_from_the_node_buzzes_once_live() {
    let mut app = funded();
    // Replayed on connect (as `funded` does before any poll): no buzz.
    app.apply(Update::Paid { fee_sats: Some(0) });
    assert!(haptics(&mut app).is_empty(), "replayed news is quiet");

    app.update(event("click", Some("receive:address"), ""));
    assert_eq!(haptics(&mut app), ["light"]);

    app.update(event("timer", None, "poll"));
    app.apply(Update::Received { sats: 1_000 });
    app.apply(Update::PayFailed("no route".into()));
    assert_eq!(haptics(&mut app), ["success", "error"]);
}

#[test]
fn groups_sats() {
    assert_eq!(sats(0), "0 sats");
    assert_eq!(sats(1), "1 sat");
    assert_eq!(sats(999), "999 sats");
    assert_eq!(sats(1_000), "1,000 sats");
    assert_eq!(sats(148_765), "148,765 sats");
    assert_eq!(sats(21_000_000), "21,000,000 sats");
}

#[test]
fn shows_the_balance_the_node_reports() {
    let app = funded();
    let views = Views::parse(&app.views()).unwrap();
    let screen = screen(&app, &views);
    assert_eq!(text_of(&screen, "wallet:total"), "148,765 sats");
    assert_eq!(text_of(&screen, "wallet:onchain"), "98,765 sats");
    assert_eq!(text_of(&screen, "wallet:lightning"), "50,000 sats");
    assert_eq!(text_of(&screen, "wallet:channels"), "1 channel ready");
    assert_eq!(text_of(&screen, "wallet:node-id"), "02e2a3f5…a19080ff");
}

#[test]
fn buttons_wait_for_the_node_and_pay_waits_for_an_invoice() {
    let mut app = WalletApp::new(None);
    let views = Views::parse(&app.views()).unwrap();
    assert_eq!(
        text_of(&screen(&app, &views), "wallet:status"),
        "Starting your node…"
    );
    assert!(find(&screen(&app, &views), "receive:address").is_none());

    app.apply(Update::Started {
        node_id: "02ab".into(),
    });
    assert!(find(&screen(&app, &views), "receive:address").is_some());
    assert!(find(&screen(&app, &views), "pay:send").is_none());
    app.update(event("change", Some("pay:invoice"), "lntbs1..."));
    assert!(find(&screen(&app, &views), "pay:send").is_some());
}

#[test]
fn says_how_a_payment_went() {
    let mut app = funded();
    let views = Views::parse(&app.views()).unwrap();
    app.update(event("change", Some("pay:invoice"), "lntbs1..."));
    app.apply(Update::Paying);
    assert_eq!(text_of(&screen(&app, &views), "pay:note"), "Paying…");
    app.apply(Update::Paid { fee_sats: Some(3) });
    assert_eq!(
        text_of(&screen(&app, &views), "pay:note"),
        "Paid. The fee was 3 sats."
    );
    assert!(app.pay_draft.is_empty(), "the paid invoice is cleared");
    app.apply(Update::Received { sats: 1_000 });
    assert_eq!(
        text_of(&screen(&app, &views), "pay:note"),
        "Received 1,000 sats."
    );
}

#[test]
fn opens_a_channel_only_with_an_address_and_enough_on_chain() {
    let mut app = funded();
    let views = Views::parse(&app.views()).unwrap();
    // A usable button has its key; a gray one has none.
    assert_eq!(app.model().open_label, "Open a 50,000 sat channel");
    assert!(find(&screen(&app, &views), "channel:open").is_none());
    app.update(event("change", Some("channel:peer"), "02ab@1.2.3.4:9735"));
    assert!(find(&screen(&app, &views), "channel:open").is_some());

    // Too little on-chain for the channel and its fee: the button waits.
    app.apply(Update::Balances {
        onchain_sats: 51_000,
        lightning_sats: 0,
        channels: 0,
        usable_channels: 0,
    });
    assert!(find(&screen(&app, &views), "channel:open").is_none());

    app.apply(Update::ChannelOpening);
    assert_eq!(
        text_of(&screen(&app, &views), "channel:note"),
        "Opening the channel…"
    );
    app.apply(Update::ChannelPending);
    assert!(
        app.channel_draft.is_empty(),
        "the opened address is cleared"
    );
    app.apply(Update::ChannelReady);
    assert_eq!(
        text_of(&screen(&app, &views), "channel:note"),
        "The channel is ready."
    );
}

#[test]
fn a_node_that_fails_to_start_says_why_and_stops_polling() {
    let mut app = WalletApp::new(None);
    let _ = app.take_actions();
    app.apply(Update::Failed("Couldn't start the node: no network".into()));
    app.update(event("timer", None, "poll"));
    assert!(app.take_actions().is_empty());
    let views = Views::parse(&app.views()).unwrap();
    assert_eq!(
        text_of(&screen(&app, &views), "wallet:status"),
        "Couldn't start the node: no network"
    );
}

/// The whole screen, scrolled content and all, as a PNG in
/// target/render/wallet.png: laid out and painted as a phone would, for
/// looking at without one.
#[test]
fn renders_the_screen() {
    let mut app = funded();
    app.apply(Update::Address(
        "tb1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh".into(),
    ));
    app.apply(Update::Invoice("lntbs10u1pnxyzabpp5qqqsyqcyq5rqwzqfqqqsyqcyq5rqwzqfqqqsyqcyq5rqwzqfqypqdq5xysxxatsyp3k7enxv4jsxqzpusp5zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygs9qrsgq".into()));
    app.apply(Update::Paid { fee_sats: Some(1) });

    let assets = cheetah_render::default_assets();
    let fonts = cheetah_render::text::Fonts::load(&assets).unwrap();
    let measurer = cheetah_render::text::Measurer { fonts: &fonts };
    let views = Views::parse(&app.views()).unwrap();
    let (width, height) = (393.0, 1500.0);
    let element =
        app.view(&ViewContext::new(Viewport { width, height }, Some(&measurer)).with_views(&views));
    let root = runtime::tree::build(element);
    let frames = runtime::layout::compute(&root, width, height, Some(&measurer));
    let (png, _) = cheetah_render::draw(&root, &frames, (width, height), 2.0, &assets).unwrap();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/render/wallet.png");
    std::fs::create_dir_all(out.parent().unwrap()).unwrap();
    std::fs::write(&out, png).unwrap();
}

/// Against Mutinynet, with a node of its own in a temp folder: a tap on
/// New address reaches the node, and its address comes back to the screen.
/// Needs the network: `cargo test -p wallet -- --ignored`.
#[test]
#[ignore]
fn a_live_node_starts_and_makes_an_address() {
    let dir = std::env::temp_dir().join(format!("cheetah-wallet-test-{}", std::process::id()));
    let mut app = WalletApp::new(Some(NodeHandle::spawn(dir.clone(), Chain::Mutinynet)));
    let views = Views::parse(&app.views()).unwrap();
    let wait = |app: &mut WalletApp, done: &dyn Fn(&WalletApp) -> bool| {
        for _ in 0..240 {
            app.update(event("timer", None, "poll"));
            if done(app) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        panic!("timed out; status: {}", app.model().status);
    };
    wait(&mut app, &|app| matches!(app.status, Status::Ready));
    assert_eq!(app.node_id.len(), 66);
    app.update(event("click", Some("receive:address"), ""));
    wait(&mut app, &|app| !app.address.is_empty());
    assert!(
        app.address.starts_with("tb1"),
        "a signet address: {}",
        app.address
    );
    assert_eq!(
        text_of(&screen(&app, &views), "wallet:address"),
        app.address
    );
    let _ = std::fs::remove_dir_all(dir);
}
