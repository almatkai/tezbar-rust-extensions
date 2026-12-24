#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    let path = std::env::var_os("NAVIGATION_QA_CERT").ok_or("Missing fixture certificate")?;
    let pem = std::fs::read(path).map_err(|_| "Could not read fixture certificate")?;
    let certificate =
        reqwest::Certificate::from_pem(&pem).map_err(|_| "Invalid fixture certificate")?;
    let client = mastodon_search_v2::http::configure(reqwest::Client::builder())
        .https_only(true)
        .tls_built_in_root_certs(false)
        .add_root_certificate(certificate)
        .build()
        .map_err(|_| "Could not initialize fixture client")?;
    tezbar_extension_sdk::serve(mastodon_search_v2::Adapter::with_client(client)).await
}
