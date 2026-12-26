#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_fun_04::run("arc-helper").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
