#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_fun_b::run("developer-excuse").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
