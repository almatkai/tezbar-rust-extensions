#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_fun_03::run("learning-snacks").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
