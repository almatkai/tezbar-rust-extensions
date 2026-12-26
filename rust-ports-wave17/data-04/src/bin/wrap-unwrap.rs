#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_data_04::run("wrap-unwrap").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
