use tezbar_daily_menubar::calendar::Calendar;

fn main() -> Result<(), String> {
    tezbar_daily_menubar::serve_native(Calendar::default())
}
