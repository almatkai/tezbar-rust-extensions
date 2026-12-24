use tezbar_todoist::{Api, Port};

#[tokio::main(worker_threads = 2)]
async fn main() {
    let result = async {
        let api = Api::production()?;
        tezbar_visible_replies::serve(Port::new(api)).await
    }
    .await;
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
