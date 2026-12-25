#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_fun_01::run("the-blue-cloud").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
