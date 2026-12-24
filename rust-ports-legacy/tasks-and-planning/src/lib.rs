mod ui;

pub mod things;
pub mod ticktick;
pub mod todo_list;

pub async fn serve(port: impl tezbar_extension_sdk::Extension) {
    if let Err(error) = tezbar_visible_replies::serve(port).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
