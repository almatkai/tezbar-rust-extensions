#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_fun_01::run("capture-fullpage-of-website").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
