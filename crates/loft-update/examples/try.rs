//! Updates one installed program as loft does it, without a window:
//!   try PLACE KEY VERSION PROGRAM

use std::{env, error::Error, path::Path};

use loft_update::{Install, Updater};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let [place, key, version, program] = &env::args().skip(1).collect::<Vec<_>>()[..] else {
        return Err("see the top of examples/try.rs".into());
    };
    let key = data_encoding::HEXLOWER.decode(key.trim().as_bytes())?;
    let updater = Updater::new(place, key.try_into().map_err(|_| "not a key")?, version.parse()?)?;
    let Some(release) = updater.look().await? else {
        println!("nothing newer than {version}");
        return Ok(());
    };
    let install = Install::of(Path::new(program));
    let ready = updater.get(&release, &install, |_| ()).await?;
    ready.install()?;
    install.clean();
    println!("{} took the place of {version}", ready.version);
    Ok(())
}
