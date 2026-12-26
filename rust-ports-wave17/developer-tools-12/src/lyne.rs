//! Guide lines on the screen, drawn by the app Lyne. macOS only.
use crate::kit::{self, given, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as encode, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const BUNDLE: &str = "net.lyneapp.lyne";
const STORE: &str = "https://apps.apple.com/us/app/lyne-precision-simplified/id6478086157";

struct Order {
    title: &'static str,
    about: &'static str,
    /// The first part of the address, and what is told afterwards.
    verb: &'static str,
    said: &'static str,
    /// Field, its title and its name in the address.
    positions: &'static [(&'static str, &'static str, &'static str)],
    layout: (&'static str, &'static str),
}

const HORIZONTAL: Order = Order {
    title: "Create Horizontal Lines",
    about: "Draws a horizontal line at every position. The name of a layout is optional.",
    verb: "create-horizontal",
    said: "Horizontal Lines Created ✨",
    positions: &[("horizontal_line_positions", "Line Positions", "lines")],
    layout: ("horizontal_line_layout", "Line Layout"),
};
const VERTICAL: Order = Order {
    title: "Create Vertical Lines",
    about: "Draws a vertical line at every position. The name of a layout is optional.",
    verb: "create-vertical",
    said: "Vertical Lines Created ✨",
    positions: &[("vertical_line_positions", "Line Positions", "lines")],
    layout: ("vertical_line_layout", "Line Layout"),
};
const RECTANGLE: Order = Order {
    title: "Create Rectangle",
    about: "Draws horizontal and vertical lines that form a rectangle. The name of a layout is optional.",
    verb: "create-rectangle",
    said: "Rectangle Created ✨",
    positions: &[("horizontal_line_positions", "Horizontal Line Positions", "hlines"), ("vertical_line_positions", "Vertical Line Positions", "vlines")],
    layout: ("rectangle_layout", "Rectangle Layout"),
};

/// `100, 200` → `100,200`.
fn positions(raw: &str) -> Option<String> {
    let all: Option<Vec<String>> = raw.split(',').map(|one| kit::leading_integer(one).map(|n| n.to_string())).collect();
    all.map(|all| all.join(","))
}

impl Order {
    /// The address that Lyne listens to, or the fields that are wrong.
    fn address(&self, payload: &Value) -> Result<String, Vec<(&'static str, String)>> {
        let (mut parts, mut errors) = (vec![], vec![]);
        for (field, title, name) in self.positions {
            match positions(given(payload, field)) {
                Some(numbers) => parts.push(format!("{name}={numbers}")),
                None => errors.push((*field, format!("{title} are not valid. Example: 100, 200, 300"))),
            }
        }
        let layout = given(payload, self.layout.0);
        if !layout.is_empty() {
            parts.push(format!("layout={}", encode(layout)));
        }
        if errors.is_empty() { Ok(format!("lyne://{}?{}", self.verb, parts.join("&"))) } else { Err(errors) }
    }
}

fn installed(apps: &Value) -> bool {
    kit::array(apps).iter().any(|app| ui::text(app, "bundleId").eq_ignore_ascii_case(BUNDLE))
}

impl App for Order {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let mut fields = vec![kit::describe(self.title, self.about)];
        for (id, title, _) in self.positions {
            fields.push(kit::field("TextField", id, title, screen, json!(""), json!({"placeholder": "100, 200, 300", "info": "Whole numbers separated by commas"})));
        }
        fields.push(kit::field("TextField", self.layout.0, self.layout.1, screen, json!(""), json!({"placeholder": "Name of a layout (optional)"})));
        let mut ids = vec![view.submit("Submit", "draw", Value::Null)];
        kit::link(view, &mut ids, "Get Lyne on the App Store", STORE);
        Page::new(self.title, kit::form(fields, ids))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "draw" {
            return Ok(After::Redraw);
        }
        kit::typed(screen, payload);
        if !installed(&ctx.host("host.apps.list", json!({})).await?) {
            return Err(Fault::titled("Lyne is not installed", "The second action of this form opens its page in the App Store."));
        }
        let address = self.address(payload).map_err(|errors| kit::invalid(screen, payload, &errors))?;
        ui::checked(sdk::open(ctx, &address).await?, "Tezbar could not reach Lyne")?;
        // The lines appear on the screen, so the window makes room.
        let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
        Ok(After::Reply(ui::hud(self.said)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if !cfg!(target_os = "macos") {
        return Err("Lyne exists only for macOS".into());
    }
    let order = match command {
        "create-horizontal-lines" => &HORIZONTAL,
        "create-vertical-lines" => &VERTICAL,
        _ => &RECTANGLE,
    };
    kit::serve(order, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_hold_numbers_and_an_encoded_layout() {
        let form = |values: Value| json!({"formValues": values});
        assert_eq!(HORIZONTAL.address(&form(json!({"horizontal_line_positions": "100, 200px ,-3"}))).unwrap(), "lyne://create-horizontal?lines=100,200,-3");
        assert_eq!(VERTICAL.address(&form(json!({"vertical_line_positions": "5", "vertical_line_layout": " Сетка & 2 "}))).unwrap(), "lyne://create-vertical?lines=5&layout=%D0%A1%D0%B5%D1%82%D0%BA%D0%B0%20%26%202");
        assert_eq!(RECTANGLE.address(&form(json!({"horizontal_line_positions": "1,2", "vertical_line_positions": "3,4", "rectangle_layout": "a"}))).unwrap(), "lyne://create-rectangle?hlines=1,2&vlines=3,4&layout=a");
        let wrong = RECTANGLE.address(&form(json!({"horizontal_line_positions": "1,,2", "vertical_line_positions": "x"}))).unwrap_err();
        assert_eq!(wrong.iter().map(|(field, _)| *field).collect::<Vec<_>>(), ["horizontal_line_positions", "vertical_line_positions"]);
        assert!(HORIZONTAL.address(&form(json!({}))).is_err());
    }

    #[test]
    fn the_app_is_found_by_its_identifier() {
        assert!(installed(&json!([{"name": "x"}, {"name": "Lyne", "bundleId": "net.lyneapp.lyne"}])));
        assert!(!installed(&json!([{"name": "Lyne"}])) && !installed(&json!(null)));
    }
}
