use tezbar_daily_menubar::weather::Weather;

fn main() -> Result<(), String> {
    tezbar_daily_menubar::serve_native(Weather::default())
}
