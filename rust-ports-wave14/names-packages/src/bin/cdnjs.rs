#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_names_packages::run("cdnjs").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
