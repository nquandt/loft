//! Pages in real browsers talk to a native peer, and to each other, with a relay on this machine. Needs
//! `LOFT_WEB_TOOLS`, a folder with wasi-sdk, wasm-bindgen and Playwright; see `web_tools`.

use std::{path::PathBuf, process::Stdio, time::Instant};

use loft_net::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    process::Command,
    sync::OnceCell,
};

use crate::kit::*;

const PAGE: &str = "<!doctype html><script type=module>
import init, { run } from './browser.js';
const [relay, key] = location.hash.slice(1).split(',');
init().then(() => run(relay, key)).then(r => window.result = r, e => window.result = String(e));
</script>";

const DIRECT_PAGE: &str = "<!doctype html><script type=module>
import init, { open } from './direct.js';
const [relay, me, them] = location.hash.slice(1).split(',');
init().then(() => open(relay, me, them)).then(it => window.it = it, e => console.error(e));
</script>";

/// Prints what each step found, for the test to compare.
const DIRECT_DRIVER: &str = "
const [playwright, engines, url, relay] = process.argv.slice(2);
const { default: browsers } = await import(playwright);
const opened = await Promise.all(engines.split(',').map(engine => browsers[engine].launch()));
const [a, b] = await Promise.all(opened.map(browser => browser.newPage()));
for (const [page, me, them] of [[a, 1, 2], [b, 2, 1]]) {
  page.on('console', m => console.error(m.text()));
  page.on('pageerror', e => console.error(e));
  // Lets the test lose what the page sends, without the browser knowing.
  await page.addInitScript(() => {
    const { send } = RTCDataChannel.prototype;
    RTCDataChannel.prototype.send = function (data) { if (!window.lose) send.call(this, data); };
  });
  await page.goto(`${url}#${relay},${me},${them}`);
}
const both = (test, arg) => Promise.all([a, b].map(p => p.waitForFunction(test, arg, { timeout: 30000 })));
const say = text => process.stdout.write(text + '\\n');
await both(() => window.it?.direct);
say('direct');
for (const page of [a, b]) await page.evaluate(() => it.send(80, 65536, true));
await both(() => it.messages === 80);
say('moved');
for (const page of [a, b]) await page.evaluate(() => { window.lose = true; it.send(3, 1000, false); });
await both(() => it.messages === 83 && !it.direct);
say('relay');
for (const page of [a, b]) await page.evaluate(() => { window.lose = false; });
await both(() => it.direct);
for (const page of [a, b]) await page.evaluate(() => it.send(20, 100, false));
await both(() => it.messages === 103);
say(await a.evaluate(() => it.in_order) && await b.evaluate(() => it.in_order) ? 'in order' : 'mixed up');
await Promise.all(opened.map(browser => browser.close()));
";

const DRIVER: &str = "
const [playwright, engine, url] = process.argv.slice(2);
const browser = await (await import(playwright)).default[engine].launch();
const page = await browser.newPage();
page.on('console', m => console.error(m.text()));
page.on('pageerror', e => console.error(e));
await page.goto(url);
await page.waitForFunction(() => window.result, null, { timeout: 40000 });
console.log(await page.evaluate(() => window.result));
await browser.close();
";

struct Tools {
    root: PathBuf,
}

impl Tools {
    fn find(&self, start: &str, rest: &str) -> PathBuf {
        let names = std::fs::read_dir(&self.root).unwrap().map(|e| e.unwrap().path());
        let found = names.filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(start));
        found.map(|p| p.join(rest)).find(|p| p.exists()).unwrap_or_else(|| panic!("no {start}"))
    }

    async fn build_page(&self, example: &str) -> PathBuf {
        let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let build = Command::new(env!("CARGO"))
            .args(["build", "-p", "loft-net", "--example", example, "--profile", "web"])
            .args(["--target", "wasm32-unknown-unknown", "--target-dir"])
            .arg(target.join("wasm"))
            // ring has C code, and Apple's clang cannot make wasm.
            .env("CC_wasm32_unknown_unknown", self.find("wasi-sdk", "bin/clang"))
            .env("AR_wasm32_unknown_unknown", self.find("wasi-sdk", "bin/llvm-ar"))
            .env("CFLAGS_wasm32_unknown_unknown", "--target=wasm32-unknown-unknown")
            .status();
        assert!(build.await.unwrap().success());
        let www = target.join("www").join(example);
        let bindgen = Command::new(self.find("wasm-bindgen", "wasm-bindgen"))
            .args(["--target", "web", "--no-typescript", "--out-dir"])
            .arg(&www)
            .arg(target.join(format!("wasm/wasm32-unknown-unknown/web/examples/{example}.wasm")))
            .status();
        assert!(bindgen.await.unwrap().success());
        www
    }
}

/// Serves the page and its two files.
async fn serve(www: PathBuf, page: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let www = www.clone();
            // One task each: WebKit also opens connections on which it asks nothing.
            tokio::spawn(async move {
                let mut request = [0; 4096];
                let len = stream.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..len]);
                let path = request.split(' ').nth(1).unwrap_or_default().trim_start_matches('/');
                let (kind, body) = match path {
                    "" => ("text/html", page.into()),
                    "favicon.ico" => ("text/plain", Vec::new()),
                    _ => {
                        let script = path.ends_with(".js");
                        let kind = if script { "text/javascript" } else { "application/wasm" };
                        (kind, std::fs::read(www.join(path)).unwrap_or_default())
                    }
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&[head.as_bytes(), &body].concat()).await;
            });
        }
    });
    url
}

/// The page dials, sends, gets each message back, and dials again after a restart of the peer.
async fn talk(tools: &Tools, page: &str, engine: &str) {
    let (_server, relays) = relay().await;
    let Relays::Custom(urls) = relays.clone() else { panic!() };
    let key: String =
        connection_key(1).public().0.iter().map(|byte| format!("{byte:02x}")).collect();
    let driver = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("driver-{engine}.mjs"));
    std::fs::write(&driver, DRIVER).unwrap();
    let browser = Command::new("node")
        .arg(&driver)
        .arg(tools.root.join("pw/node_modules/playwright/index.js"))
        .args([engine, &format!("{page}#{},{key}", urls[0])])
        .env("PLAYWRIGHT_BROWSERS_PATH", tools.root.join("pw/browsers"))
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let begin = Instant::now();
    for round in 1..=2 {
        let (net, mut events) = start(1, relays.clone(), Limits::default()).await;
        let mut conn = connected(&mut events).await;
        assert_eq!(conn.peer(), peer(2));
        for _ in 0..3 {
            let message = within(20, "a message", conn.receive()).await.unwrap();
            conn.send(&message).await.unwrap();
        }
        // The page says when it has everything.
        within(20, "the last message", conn.receive()).await.unwrap();
        println!("{engine}: round {round} done after {:?}", begin.elapsed());
        net.close().await;
    }
    let output = within(30, "the browser", browser.wait_with_output()).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok", "{engine}");
}

/// Two pages open a direct path, lose it, and find it again.
async fn two_pages(engines: &str) {
    static FILES: OnceCell<PathBuf> = OnceCell::const_new();
    let tools = Tools { root: std::env::var("LOFT_WEB_TOOLS").expect("LOFT_WEB_TOOLS").into() };
    let files = FILES.get_or_init(|| tools.build_page("direct")).await;
    let page = serve(files.clone(), DIRECT_PAGE).await;
    let (server, relays) = relay().await;
    let Relays::Custom(urls) = relays else { panic!() };
    let name = engines.replace(',', "-");
    let driver = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("direct-{name}.mjs"));
    std::fs::write(&driver, DIRECT_DRIVER).unwrap();
    let mut browser = Command::new("node")
        .arg(&driver)
        .arg(tools.root.join("pw/node_modules/playwright/index.js"))
        .args([engines, &page, &urls[0]])
        .env("PLAYWRIGHT_BROWSERS_PATH", tools.root.join("pw/browsers"))
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(browser.stdout.take().unwrap()).lines();
    let relayed = || server.metrics().server.bytes_sent.get();
    let mut before = 0;
    for step in ["direct", "moved", "relay", "in order"] {
        let line = within(60, step, lines.next_line()).await.unwrap();
        assert_eq!(line.as_deref(), Some(step), "{engines}");
        println!("{engines}: {step}, relay {} bytes", relayed() - before);
        if step == "moved" {
            // Ten megabytes went the other way.
            assert!(relayed() - before < 100_000, "{engines}: {}", relayed() - before);
        }
        before = relayed();
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs LOFT_WEB_TOOLS"]
async fn chromium_and_webkit_talk_directly() {
    two_pages("chromium,webkit").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs LOFT_WEB_TOOLS"]
async fn webkit_and_webkit_talk_directly() {
    two_pages("webkit,webkit").await;
}

/// Both engines use the same files, so only the first one builds them.
static PAGE_FILES: OnceCell<PathBuf> = OnceCell::const_new();

async fn a_page_talks(engine: &str) {
    let tools = Tools { root: std::env::var("LOFT_WEB_TOOLS").expect("LOFT_WEB_TOOLS").into() };
    let files = PAGE_FILES.get_or_init(|| tools.build_page("browser")).await;
    talk(&tools, &serve(files.clone(), PAGE).await, engine).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs LOFT_WEB_TOOLS"]
async fn chromium_talks_to_a_native_peer() {
    a_page_talks("chromium").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs LOFT_WEB_TOOLS"]
async fn webkit_talks_to_a_native_peer() {
    a_page_talks("webkit").await;
}
