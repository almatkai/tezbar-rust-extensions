use tezbar_design_tool_ports::{ruler, Port};

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--measure-overlay") {
        return ruler::run_overlay(args.next().as_deref() == Some("drag"));
    }
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(tezbar_visible_replies::serve(Port::Ruler))
}
