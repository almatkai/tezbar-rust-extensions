#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_money_b::run("evm-toolkit").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
