//! `loft-attic [--data FOLDER] [--site URL] [--relay URL] [--files SIZE]`
//!
//! `--files` is how much space small files may take, such as `500MB` or `10GB`. `0` keeps none.

use std::{path::PathBuf, sync::Arc};

use loft_attic::{Options, run};
use loft_net::Relays;
use loft_store::{KeySource, Store};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut data = PathBuf::from("loft-attic-data");
    let mut options =
        Options { site: "https://loft.femur.dev".into(), relays: Relays::Public, files: None };
    let mut limit = 2_000_000_000;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--data" => data = value()?.into(),
            "--site" => options.site = value()?.trim_end_matches('/').into(),
            "--relay" => options.relays = Relays::Custom(vec![value()?]),
            "--files" => {
                limit = size(&value()?).ok_or("--files needs a size, for example 500MB or 10GB")?;
            }
            _ => {
                return Err("usage: loft-attic [--data FOLDER] [--site URL] [--relay URL] \
                            [--files SIZE]"
                    .into());
            }
        }
    }
    if !options.site.starts_with("https://") {
        return Err("--site must start with https://, for example https://loft.femur.dev".into());
    }
    std::fs::create_dir_all(&data)?;
    let open = |name| Store::open(data.join(name), KeySource::File(data.join("key")));
    let store = open("attic.db").await?;
    options.files = Some((Arc::new(open("attic-files.db").await?), limit));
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

fn size(text: &str) -> Option<u64> {
    let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let unit = match text[end..].trim().to_ascii_uppercase().as_str() {
        "" => 1,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        _ => return None,
    };
    text[..end].parse::<u64>().ok()?.checked_mul(unit)
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn reads_sizes() {
        let sizes = ["0", "500MB", "2 gb", "MB", "5TB", ""].map(size);
        assert_eq!(sizes, [Some(0), Some(500_000_000), Some(2_000_000_000), None, None, None]);
    }
}
