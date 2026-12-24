#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_icons_design::run("brand-fetch").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
