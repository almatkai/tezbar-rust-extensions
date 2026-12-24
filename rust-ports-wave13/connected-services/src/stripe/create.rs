//! Creating coupons and payment links.
use super::{amount, money, pair, problem, show_rows, Frame, Row, Session};
use crate::shared::{choice, confirm, field, finish, first, form_bool, form_clean, form_text, message, note, notify, random};
use chrono::{DateTime, Local, NaiveDate, NaiveTime, TimeZone};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const LINK_MESSAGE_LIMIT: usize = 500;

type Form = Vec<(String, String)>;

pub fn coupon_form(session: &Session, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let mut ids = vec![view.submit("Create Coupon", "save-coupon", Value::Null)];
    session.switches(&mut view);
    ids.extend(view.actions.iter().skip(1).filter_map(|a| a["id"].as_str().map(str::to_owned)));
    let fields = vec![
        note(&format!("Account: {}", session.label)),
        field("TextField", "id", "Coupon code", json!({"placeholder": "SPRING25. Empty: Stripe makes one"})),
        field("TextField", "name", "Name", json!({"placeholder": "Shown on receipts (optional)"})),
        choice("discountType", "Discount", "percentage", &[("percentage", "Percentage"), ("fixed", "Fixed amount")]),
        field("TextField", "percentOff", "Percent off", json!({"placeholder": "25, for a percentage"})),
        field("TextField", "amountOff", "Amount off", json!({"placeholder": "10.00, for a fixed amount"})),
        field("TextField", "currency", "Currency", json!({"placeholder": "USD", "defaultValue": "USD"})),
        choice("duration", "Applies", "once", &[("once", "Once"), ("repeating", "For several months"), ("forever", "Forever")]),
        field("TextField", "durationInMonths", "Months", json!({"placeholder": "3, only for several months"})),
        field("TextField", "maxRedemptions", "Use limit", json!({"placeholder": "No limit"})),
        field("DatePicker", "redeemBy", "Last day", json!({"placeholder": "2027-12-31 (optional)"})),
    ];
    finish(view, state, "Create Coupon", ui::node("Form", json!({"actionIds": ids}), fields))
}

fn whole(text: &str, label: &str, most: u32) -> Result<Option<u32>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let number = text.parse::<u32>().ok().filter(|n| (1..=most).contains(n));
    number.map(Some).ok_or_else(|| format!("{label} must be a whole number from 1 to {most}."))
}

/// The end of the chosen day, or the exact moment when the field gives one.
fn last_moment(text: &str, now: i64) -> Result<Option<i64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let moment = match NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        Ok(day) => NaiveTime::from_hms_opt(23, 59, 59)
            .and_then(|end| Local.from_local_datetime(&day.and_time(end)).latest())
            .map(|t| t.timestamp()),
        Err(_) => DateTime::parse_from_rfc3339(text).ok().map(|t| t.timestamp()),
    };
    let moment = moment.ok_or("Write the last day as year-month-day, such as 2027-12-31.")?;
    match moment - now {
        ..=0 => Err("The last day must be in the future.".into()),
        // Stripe's own limit is five years.
        left if left > 5 * 365 * 86_400 => Err("The last day can be at most five years away.".into()),
        _ => Ok(Some(moment)),
    }
}

/// The request for a coupon, and the same in words for the confirmation.
fn coupon_request(payload: &Value, now: i64) -> Result<(Form, String), String> {
    let mut form = vec![];
    let id = form_text(payload, "id").trim();
    if !id.is_empty() {
        if id.len() > 100 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err("The coupon code may have letters, digits, - and _, up to 100 of them.".into());
        }
        form.push(pair("id", id));
    }
    let name = ui::clean_line(form_text(payload, "name"), 400);
    if name.chars().count() > 40 {
        return Err("The name can have up to 40 characters.".into());
    }
    if !name.is_empty() {
        form.push(pair("name", &name));
    }
    let mut words = if form_text(payload, "discountType") == "fixed" {
        let currency = form_text(payload, "currency").trim().to_lowercase();
        if !money::is_currency(&currency) {
            return Err("The currency is a code of three letters, such as USD.".into());
        }
        let off = money::parse(form_text(payload, "amountOff"), &currency)?;
        form.extend([pair("amount_off", off), pair("currency", &currency)]);
        format!("{} off", money::format(off, &currency))
    } else {
        let percent = money::percent(form_text(payload, "percentOff"))?;
        form.push(pair("percent_off", &percent));
        format!("{percent}% off")
    };
    let duration = first(&[form_text(payload, "duration")], "once");
    let months = whole(form_text(payload, "durationInMonths"), "Months", 1200)?;
    words += &match (duration, months) {
        ("repeating", Some(n)) => {
            form.push(pair("duration_in_months", n));
            format!(" for {n} months")
        }
        ("repeating", None) => return Err("Enter for how many months the coupon applies.".into()),
        ("once", _) => ", once".into(),
        ("forever", _) => ", forever".into(),
        _ => return Err("Choose how long the coupon applies.".into()),
    };
    form.push(pair("duration", duration));
    if let Some(limit) = whole(form_text(payload, "maxRedemptions"), "The use limit", 100_000_000)? {
        form.push(pair("max_redemptions", limit));
        words += &format!(", up to {limit} uses");
    }
    if let Some(until) = last_moment(form_text(payload, "redeemBy"), now)? {
        form.push(pair("redeem_by", until));
        words += &format!(", until {}", super::date(&json!(until)));
    }
    Ok((form, words))
}

pub async fn coupon(ctx: &ExtensionContext, session: &Session, state: &mut Value, payload: &Value) -> CoreResult {
    let (form, words) = match coupon_request(payload, Local::now().timestamp()) {
        Ok(request) => request,
        Err(reason) => return Ok(ui::toast("Coupon not created", &reason, false)),
    };
    if !confirm(ctx, "Create this coupon?", &format!("{words}. {}", session.place()), "Create").await? {
        return Ok(sdk::unchanged());
    }
    let made = match session.api.change(Method::POST, "/coupons", &form, state).await {
        Ok(made) => made,
        Err(reason) => return Ok(ui::toast("Coupon not created", &reason, false)),
    };
    let id = ui::text(&made, "id");
    let copied = ui::copy_text(ctx, id, "").await.is_ok();
    let mut view = ui::View::default();
    view.action("Copy Coupon Code", "copy", id);
    view.action("View in Stripe Dashboard", "open", format!("{}/coupons/{}", session.dashboard, sdk::encode_component(id)));
    view.action("Create Another Coupon", "refresh", Value::Null);
    let text = format!("# {}\n\n{}\n\nAccount: {}", ui::escape_markdown(id), ui::escape_markdown(&words), ui::escape_markdown(&session.label));
    let note = if copied { "Code copied" } else { "" };
    Ok(notify(message(view, state, "Coupon Created", &text, None), "Coupon created", note, true))
}

/// Eight characters without the ones that are easy to mix up.
fn random_code() -> Result<String, String> {
    const LETTERS: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    Ok(random::<8>()?.iter().map(|b| char::from(LETTERS[usize::from(b % 32)])).collect())
}

pub async fn quick_coupon(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let typed = &payload["argumentValues"]["percentage"];
    let percent = money::percent(&typed.as_str().map(str::to_owned).unwrap_or_else(|| typed.to_string()))?;
    let session = Session::open(ctx, payload).await.map_err(|_| {
        "No Stripe API key for this account and mode. Add one in the extension settings or in Manage Stripe Accounts."
    })?;
    let code = random_code()?;
    let text = format!("{percent}% off, once, with the code {code}. {}", session.place());
    if !confirm(ctx, "Create this coupon?", &text, "Create").await? {
        return Ok(sdk::no_view("Cancelled"));
    }
    let form = [pair("id", &code), pair("percent_off", &percent), pair("duration", "once")];
    let made = session.api.change(Method::POST, "/coupons", &form, state).await?;
    let id = first(&[ui::text(&made, "id")], &code).to_owned();
    Ok(match ui::copy_text(ctx, &id, "").await {
        Ok(_) => sdk::no_view(&format!("Coupon {id} created and copied")),
        Err(_) => sdk::no_view(&format!("Coupon {id} created")),
    })
}

pub async fn prices(session: &Session, state: &mut Value) -> Value {
    let prices = match session.api.list("/prices?active=true&limit=100&expand%5B%5D=data.product").await {
        Ok(prices) => prices,
        Err(reason) => return problem(session, state, &reason, false),
    };
    let mut products: Vec<(String, Vec<Row>)> = vec![];
    for price in prices.iter().filter(|p| p["product"]["active"] == true) {
        let (id, product) = (ui::text(price, "id"), &price["product"]);
        let name = ui::clean_line(first(&[ui::text(product, "name")], "Unnamed product"), 120);
        let cost = amount(price, "unit_amount").unwrap_or_else(|| "Customer chooses or tiered".into());
        let every = match (ui::text(&price["recurring"], "interval"), price["recurring"]["interval_count"].as_u64()) {
            ("", _) => String::new(),
            (interval, None | Some(1)) => format!(" every {interval}"),
            (interval, Some(n)) => format!(" every {n} {interval}s"),
        };
        let mut row = Row {
            id: id.into(),
            title: format!("{cost}{every}"),
            subtitle: ui::clean_line(first(&[ui::text(price, "nickname"), ui::text(product, "description")], ""), 160),
            note: if super::reference(&product["default_price"]) == id { "Default price".into() } else { String::new() },
            ..Row::default()
        };
        row.actions.push(("Create Payment Link", "link", json!({"price": id, "title": format!("{name}, {cost}{every}")})));
        row.open("View Product in Dashboard", &format!("{}/products/{}", session.dashboard, ui::text(product, "id")));
        row.copy("Copy Price ID", id);
        match products.iter_mut().find(|p| p.0 == name) {
            Some((_, rows)) if row.note.is_empty() => rows.push(row),
            Some((_, rows)) => rows.insert(0, row),
            None => products.push((name, vec![row])),
        }
    }
    let frame = Frame {
        title: "Choose a Price".into(),
        placeholder: "Search products",
        empty: ("No active products", "Create a product with a price first."),
        empty_action: Some(("Create Product", "open", json!(format!("{}/products/create", session.dashboard)))),
        ..Frame::default()
    };
    show_rows(session, state, frame, products)
}

pub fn link_form(session: &Session, state: &mut Value, price: &Value) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("Create Payment Link", "save-link", price.clone())];
    let back = view.callback("back", Value::Null);
    let fields = vec![
        note(&format!("{}. Account: {}", ui::text(price, "title"), session.label)),
        field("TextField", "quantity", "Quantity", json!({"defaultValue": "1", "required": true})),
        field("Checkbox", "allowPromotionCodes", "Discounts", json!({"label": "Allow promotion codes", "defaultValue": false})),
        choice("afterCompletionType", "After payment", "hosted_confirmation",
            &[("hosted_confirmation", "Show Stripe's thank-you page"), ("redirect", "Open my own page")]),
        field("TextField", "redirectUrl", "My page", json!({"placeholder": "https://example.com/thanks"})),
        field("TextArea", "customMessage", "Thank-you text", json!({"placeholder": "Optional, on Stripe's page"})),
    ];
    let root = ui::node("Form", json!({"actionIds": ids, "backActionId": back}), fields);
    finish(view, state, "Create Payment Link", root)
}

fn link_request(payload: &Value, price: &str) -> Result<(Form, u32), String> {
    let quantity = whole(form_text(payload, "quantity"), "The quantity", 999_999)?.unwrap_or(1);
    let mut form = vec![
        pair("line_items[0][price]", price),
        pair("line_items[0][quantity]", quantity),
        pair("allow_promotion_codes", form_bool(payload, "allowPromotionCodes")),
    ];
    if form_text(payload, "afterCompletionType") == "redirect" {
        let url = web::safe_link(form_text(payload, "redirectUrl")).ok_or("Enter the full web address of your page.")?;
        form.extend([pair("after_completion[type]", "redirect"), pair("after_completion[redirect][url]", url)]);
    } else {
        let text = form_clean(payload, "customMessage");
        if text.chars().count() > LINK_MESSAGE_LIMIT {
            return Err(format!("The thank-you text can have up to {LINK_MESSAGE_LIMIT} characters."));
        }
        if !text.is_empty() {
            form.push(pair("after_completion[type]", "hosted_confirmation"));
            form.push(pair("after_completion[hosted_confirmation][custom_message]", text));
        }
    }
    Ok((form, quantity))
}

pub async fn link(ctx: &ExtensionContext, session: &Session, state: &mut Value, payload: &Value, price: &Value) -> CoreResult {
    let (form, quantity) = match link_request(payload, ui::text(price, "price")) {
        Ok(request) => request,
        Err(reason) => return Ok(ui::toast("Payment link not created", &reason, false)),
    };
    let text = format!("Anyone with the link can pay for {quantity} x {}. {}", ui::text(price, "title"), session.place());
    if !confirm(ctx, "Create this payment link?", &text, "Create").await? {
        return Ok(sdk::unchanged());
    }
    let made = match session.api.change(Method::POST, "/payment_links", &form, state).await {
        Ok(made) => made,
        Err(reason) => return Ok(ui::toast("Payment link not created", &reason, false)),
    };
    let Some(url) = web::safe_link(ui::text(&made, "url")) else {
        return Ok(ui::toast("The payment link was created", "Stripe did not return its address. Find it in the dashboard.", false));
    };
    let copied = ui::copy_text(ctx, &url, "").await.is_ok();
    state["screen"] = Value::Null;
    let mut view = ui::View::default();
    view.action("Copy Payment Link", "copy", &*url);
    view.action("Open Payment Link", "open", &*url);
    view.action("View in Stripe Dashboard", "open", format!("{}/payment-links/{}", session.dashboard, ui::text(&made, "id")));
    view.action("Create Another Link", "refresh", Value::Null);
    let text = format!("# Payment link ready\n\n{}\n\n{}", ui::escape_markdown(ui::text(price, "title")), ui::escape_markdown(&url));
    let note = if copied { "Link copied" } else { "" };
    Ok(notify(message(view, state, "Payment Link Created", &text, None), "Payment link created", note, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn coupon(values: Value) -> Result<(Form, String), String> {
        coupon_request(&json!({"formValues": values}), NOW)
    }

    fn get<'a>(form: &'a Form, key: &str) -> Option<&'a str> {
        form.iter().find(|f| f.0 == key).map(|f| f.1.as_str())
    }

    #[test]
    fn coupons_use_the_currency_unit() {
        let (form, words) = coupon(json!({"discountType": "fixed", "amountOff": "10.50", "currency": "USD", "duration": "once"})).unwrap();
        assert_eq!((get(&form, "amount_off"), get(&form, "currency")), (Some("1050"), Some("usd")));
        assert!(words.starts_with("10.50 USD off"));
        let (form, _) = coupon(json!({"discountType": "fixed", "amountOff": "1000", "currency": "jpy", "duration": "forever"})).unwrap();
        assert_eq!(get(&form, "amount_off"), Some("1000"));
        assert!(get(&form, "percent_off").is_none());
    }

    #[test]
    fn coupons_are_checked_before_they_are_sent() {
        let base = |extra: Value| {
            let mut all = json!({"percentOff": "25", "duration": "once"});
            all.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            coupon(all)
        };
        assert!(base(json!({})).is_ok());
        for bad in [
            json!({"percentOff": "0"}), json!({"duration": "repeating"}), json!({"duration": "x"}), json!({"id": "a b"}),
            json!({"id": "\u{421}\u{41a}\u{418}\u{414}\u{41a}\u{410}"}), json!({"name": "x".repeat(41)}),
            json!({"maxRedemptions": "0"}), json!({"maxRedemptions": "1.5"}), json!({"redeemBy": "2001-01-01"}),
            json!({"redeemBy": "soon"}), json!({"redeemBy": "2099-01-01"}), json!({"discountType": "fixed", "currency": "dollars"}),
        ] {
            assert!(base(bad.clone()).is_err(), "{bad}");
        }
        let (form, _) = base(json!({"duration": "repeating", "durationInMonths": "3", "redeemBy": "2027-06-01"})).unwrap();
        assert_eq!(get(&form, "duration_in_months"), Some("3"));
        assert!(get(&form, "redeem_by").unwrap().parse::<i64>().unwrap() > NOW);
    }

    #[test]
    fn links_need_a_valid_page() {
        let make = |values: Value| link_request(&json!({"formValues": values}), "price_1");
        let (form, quantity) = make(json!({"quantity": "2", "allowPromotionCodes": true, "customMessage": "Thanks"})).unwrap();
        assert_eq!((quantity, get(&form, "allow_promotion_codes")), (2, Some("true")));
        assert_eq!(get(&form, "after_completion[hosted_confirmation][custom_message]"), Some("Thanks"));
        assert!(make(json!({"afterCompletionType": "redirect", "redirectUrl": "javascript:1"})).is_err());
        assert!(make(json!({"quantity": "-1"})).is_err());
        let (form, _) = make(json!({"afterCompletionType": "redirect", "redirectUrl": "https://a.example/x"})).unwrap();
        assert_eq!(get(&form, "after_completion[redirect][url]"), Some("https://a.example/x"));
    }

    #[test]
    fn random_codes_are_easy_to_read() {
        let code = random_code().unwrap();
        assert!(code.len() == 8 && !code.contains(['0', 'O', '1', 'I']));
    }
}
