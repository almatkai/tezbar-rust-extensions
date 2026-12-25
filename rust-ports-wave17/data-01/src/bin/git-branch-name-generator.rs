#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_data_01::run("git-branch-name-generator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
