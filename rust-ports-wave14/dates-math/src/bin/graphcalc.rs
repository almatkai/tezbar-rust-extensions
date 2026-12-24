#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_dates_math::run("graphcalc").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
