#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_mail_and_images::run("youtube-companion").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
