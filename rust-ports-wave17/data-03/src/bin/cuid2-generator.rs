#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_data_03::run("cuid2-generator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
