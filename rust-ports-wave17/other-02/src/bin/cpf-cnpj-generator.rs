#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_other_02::run("cpf-cnpj-generator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
