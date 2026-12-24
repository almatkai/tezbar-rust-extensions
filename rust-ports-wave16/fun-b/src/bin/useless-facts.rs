#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_fun_b::run("useless-facts").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
