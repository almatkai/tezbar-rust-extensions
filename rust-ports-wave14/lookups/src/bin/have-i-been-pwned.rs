#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_lookups::run("have-i-been-pwned").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
