#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_07::run("knowyourmeme").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
