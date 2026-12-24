#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_small_fun::run("xkcd-password-generator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
