use std::net::SocketAddrV4;
use tezbar_todoist::{Api, Port};

#[tokio::main(worker_threads = 2)]
async fn main() {
    let address: SocketAddrV4 = std::env::args()
        .nth(1)
        .expect("pass the IPv4 loopback address")
        .parse()
        .expect("invalid fixture address");
    let api = Api::loopback(address).expect("invalid fixture endpoint");
    tezbar_extension_sdk::serve(Port::new(api))
        .await
        .expect("fixture protocol failed");
}
