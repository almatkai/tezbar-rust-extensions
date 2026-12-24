#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_text_b::run("nato-phonetic-alphabet").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
