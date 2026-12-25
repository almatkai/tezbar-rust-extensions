#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_data_02::run("james-webb-space-telescope").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
