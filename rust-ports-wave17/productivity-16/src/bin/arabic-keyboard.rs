#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_16::run("arabic-keyboard").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
