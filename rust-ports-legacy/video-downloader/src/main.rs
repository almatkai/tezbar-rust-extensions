pub mod extension;
mod output;
pub mod paths;
pub mod process;
mod process_tree;
pub mod tools;
pub mod types;
pub mod utils;
pub mod views;

use extension::VideoDownloaderExtension;
use serde_json::json;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--protocol-info") {
        let info = json!({
            "id": extension::ID,
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": 1,
            "commands": ["index"],
            "fixtureSupport": false
        });
        println!("{}", serde_json::to_string(&info)?);
        return Ok(());
    }

    let ext = VideoDownloaderExtension::default();
    tezbar_visible_replies::serve(ext).await?;
    Ok(())
}
