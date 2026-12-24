#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_project_openers::run("fork-repositories").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
