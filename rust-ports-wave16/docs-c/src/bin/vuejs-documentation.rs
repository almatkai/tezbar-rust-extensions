#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_docs_c::run("vuejs-documentation").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
