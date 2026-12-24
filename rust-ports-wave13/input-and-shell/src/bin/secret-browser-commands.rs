#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_input_and_shell::run("secret-browser-commands").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
