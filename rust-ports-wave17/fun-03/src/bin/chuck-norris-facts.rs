#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_fun_03::run("chuck-norris-facts").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
