#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_data_04::run("laravel-shift").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
