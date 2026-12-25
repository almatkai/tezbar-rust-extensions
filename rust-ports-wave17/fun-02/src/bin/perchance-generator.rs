#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_fun_02::run("perchance-generator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
