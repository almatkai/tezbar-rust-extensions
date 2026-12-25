#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_fun_02::run("simon").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
