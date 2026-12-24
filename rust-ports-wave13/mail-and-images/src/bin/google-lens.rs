#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_mail_and_images::run("google-lens").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
