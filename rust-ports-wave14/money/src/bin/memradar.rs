#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_money::run("memradar").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
