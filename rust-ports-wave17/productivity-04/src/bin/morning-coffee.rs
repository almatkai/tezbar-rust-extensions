#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_04::run("morning-coffee").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
