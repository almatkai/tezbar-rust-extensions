use tezbar_tasks_and_planning::{serve, ticktick::TickTick};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let address = std::env::args()
        .nth(1)
        .expect("pass the IPv4 loopback fixture address")
        .parse()
        .expect("invalid fixture address");
    serve(TickTick::loopback(address).expect("expected an IPv4 loopback fixture")).await;
}
