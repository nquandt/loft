//! `loft-attic [--data FOLDER] [--site URL] [--relay URL]`

use std::path::PathBuf;

use loft_attic::{Options, run};
use loft_net::Relays;
use loft_store::{KeySource, Store};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut data = PathBuf::from("loft-attic-data");
    let mut options = Options { site: "https://loft.femur.dev".into(), relays: Relays::Public };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--data" => data = value()?.into(),
            "--site" => options.site = value()?.trim_end_matches('/').into(),
            "--relay" => options.relays = Relays::Custom(vec![value()?]),
            _ => return Err("usage: loft-attic [--data FOLDER] [--site URL] [--relay URL]".into()),
        }
    }
    if !options.site.starts_with("https://") {
        return Err("--site must start with https://, for example https://loft.femur.dev".into());
    }
    std::fs::create_dir_all(&data)?;
    let store = Store::open(data.join("attic.db"), KeySource::File(data.join("key"))).await?;
    let site = options.site.clone();
    let work = run(store, options, |attic| {
        println!("The attic is running. Its address: {}", attic.public_id());
        if let Some(link) = attic.claim_link(&site) {
            println!(
                "\nIt has no owner yet. Open this link in loft to make it yours, and show it to nobody:\n{link}\n"
            );
        } else {
            println!(
                "\nKeep this link with your 24 words. A new device needs both when you have no other device left:\n{}\n",
                attic.place_link(&site)
            );
        }
    });
    tokio::select! {
        result = work => result,
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}
