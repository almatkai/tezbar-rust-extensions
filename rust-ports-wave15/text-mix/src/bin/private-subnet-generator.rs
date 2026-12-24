#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_text_mix::run("private-subnet-generator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
