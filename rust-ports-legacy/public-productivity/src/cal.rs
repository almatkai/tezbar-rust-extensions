mod edit;

use crate::{
    array, clipped,
    http::{self, Api},
    numeric_id, slug, text,
    ui::{self, Screen},
    REFRESH, RUN, SEARCH,
};
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use url::Url;

const EVENTS: &str = "2024-06-14";
const BOOKINGS: &str = "2026-02-25";
const SCHEDULES: &str = "2024-06-11";
const OOO: &str = "2024-06-14";
const TEAMS: &str = "2024-08-13";
const STATUSES: &[(&str, &str)] = &[
    ("upcoming", "Upcoming"),
    ("unconfirmed", "Pending Confirmation"),
    ("past", "Past"),
    ("cancelled", "Cancelled"),
];

#[derive(Clone, Copy)]
struct Region {
    api: &'static str,
    app: &'static str,
    public: &'static str,
}

impl Region {
    fn new(prefs: &Value) -> Self {
        if prefs["region"] == "eu" {
            Self {
                api: http::CAL_EU,
                app: "https://app.cal.eu",
                public: "https://cal.eu",
            }
        } else {
            Self {
                api: http::CAL_GLOBAL,
                app: "https://app.cal.com",
                public: "https://cal.com",
            }
        }
    }

    fn booking_url(self, raw: &str) -> Option<Url> {
        ui::safe_url(raw).filter(|url| {
            matches!(url.host_str(), Some("cal.com" | "cal.eu"))
                && !url.path().trim_matches('/').is_empty()
        })
    }
}

async fn get(api: &Api<'_>, path: &str, version: &str) -> Result<Value, String> {
    api.json(Method::GET, path, version, &[], None).await
}

async fn account(api: &Api<'_>, region: Region) -> Result<Value, String> {
    let me = get(api, "/v2/me", "").await?;
    if numeric_id(&me["id"]).is_none() || !slug(text(&me, "username")) {
        return Err("Cal.com did not verify an account.".into());
    }
    Ok(json!({"id":me["id"],"username":me["username"],"origin":region.api}))
}

fn title(command: &str) -> &'static str {
    match command {
        "index" => "Share Meeting Link",
        "view-bookings" => "View Bookings",
        "view-availability" => "View Availability",
        "out-of-office" => "Out of Office",
        _ => "Create Out of Office",
    }
}

fn hosted(booking: &Value, account: &Value) -> bool {
    array(&booking["hosts"])
        .iter()
        .any(|host| numeric_id(&host["id"]).is_some() && host["id"] == account["id"])
}

fn matches_status(booking: &Value, scope: &str) -> bool {
    let status = text(booking, "status").to_ascii_lowercase();
    match scope {
        "upcoming" => status == "accepted" || status == "upcoming",
        "unconfirmed" => status == "pending" || status == "unconfirmed",
        _ => false,
    }
}

async fn load(
    api: &Api<'_>,
    region: Region,
    command: &str,
    state: &mut Value,
) -> Result<(), String> {
    let user = account(api, region).await?;
    let entries = match command {
        "index" => get(api, "/v2/event-types", EVENTS).await?,
        "view-bookings" => {
            let scope = text(state, "scope");
            let early = matches!(scope, "upcoming" | "unconfirmed");
            let take = if early { "100" } else { "50" };
            let skip = (state["page"].as_u64().unwrap_or_default() * 50).to_string();
            let entries = api
                .json(
                    Method::GET,
                    "/v2/bookings",
                    BOOKINGS,
                    &[
                        ("status", scope),
                        ("sortStart", if early { "asc" } else { "desc" }),
                        ("take", take),
                        ("skip", &skip),
                    ],
                    None,
                )
                .await?;
            state["more"] = json!(!early && array(&entries).len() == 50);
            entries
        }
        "view-availability" => get(api, "/v2/schedules", SCHEDULES).await?,
        "out-of-office" => get(api, "/v2/me/ooo", OOO).await?,
        _ => json!([]),
    };
    let mut entries = entries
        .as_array()
        .cloned()
        .ok_or("Cal.com returned an invalid list.")?;
    if command == "view-availability" {
        entries.sort_by_key(|item| item["isDefault"] != true);
    } else if command == "out-of-office" {
        let now = Utc::now();
        entries.retain(|item| {
            DateTime::parse_from_rfc3339(text(item, "end")).is_ok_and(|end| end >= now)
        });
        entries.sort_by(|a, b| text(a, "start").cmp(text(b, "start")));
    }
    state["account"] = user;
    state["entries"] = json!(entries);
    Ok(())
}

fn dashboard(region: Region, path: &str) -> String {
    format!("{}{path}", region.app)
}

fn app_query(region: Region, path: &str, name: &str, value: &str) -> String {
    let mut url = Url::parse(&dashboard(region, path)).expect("fixed Cal.com dashboard path");
    url.query_pairs_mut().append_pair(name, value);
    url.into()
}

fn event(screen: &mut Screen, item: &Value, region: Region) -> Option<Value> {
    let id = numeric_id(&item["id"])?;
    let slug = text(item, "slug");
    let mut actions = Vec::new();
    if let Some(url) = region.booking_url(text(item, "bookingUrl")) {
        actions.push(screen.button("Copy Meeting URL", "copy", json!(url.as_str())));
        actions.push(screen.button("Preview URL", "open", json!(url.as_str())));
    }
    actions.push(screen.button("Generate and Copy Private Link", "private-link", json!(id)));
    actions.push(screen.button(
        "Open Availability Troubleshooter",
        "open",
        json!(app_query(
            region,
            "/availability/troubleshoot",
            "eventType",
            slug
        )),
    ));
    Some(ui::row(
        &id.to_string(),
        text(item, "title"),
        &format!(
            "{} min {}",
            item["lengthInMinutes"].as_u64().unwrap_or_default(),
            if item["hidden"] == true {
                "· Hidden"
            } else {
                ""
            }
        ),
        actions,
        Some(ui::plain(text(item, "description"))),
    ))
}

fn booking(screen: &mut Screen, item: &Value, region: Region, state: &Value) -> Option<Value> {
    let uid = text(item, "uid");
    let mine = hosted(item, &state["account"]);
    if !slug(uid) || (state["all"] != true && !mine) {
        return None;
    }
    let scope = text(state, "scope");
    let mut actions = vec![screen.button(
        "Open Booking in Browser",
        "open",
        json!(app_query(region, "/bookings/upcoming", "uid", uid)),
    )];
    if let Some(url) = ui::safe_url(text(item, "meetingUrl")) {
        actions.push(screen.button("Open Video Call", "open", json!(url.as_str())));
    }
    if mine && matches_status(item, scope) {
        if scope == "unconfirmed" {
            actions.push(screen.button("Accept", "confirm", json!(uid)));
            actions.push(screen.button("Decline", "decline", json!(uid)));
        }
        actions.push(screen.button("Request Reschedule", "request-reschedule", json!(uid)));
        actions.push(screen.button("Cancel Booking", "cancel", json!(uid)));
    }
    let attendees = array(&item["attendees"])
        .iter()
        .take(20)
        .map(|a| text(a, "name"))
        .collect::<Vec<_>>()
        .join(", ");
    let description = format!(
        "{}\n{}\n{} → {}\nAttendees: {}\nLocation: {}",
        text(item, "description"),
        text(item, "status"),
        text(item, "start"),
        text(item, "end"),
        attendees,
        text(item, "location")
    );
    Some(ui::row(
        uid,
        text(item, "title"),
        text(item, "start"),
        actions,
        Some(ui::plain(&description)),
    ))
}

fn schedule(screen: &mut Screen, item: &Value, region: Region) -> Option<Value> {
    let id = numeric_id(&item["id"])?;
    let mut actions = vec![
        screen.button("View Schedule", "schedule", json!(id)),
        screen.button(
            "Open Schedule in Browser",
            "open",
            json!(dashboard(region, &format!("/availability/{id}"))),
        ),
    ];
    if item["isDefault"] != true {
        actions.push(screen.button("Set as Default", "default", json!(id)));
    }
    Some(ui::row(
        &id.to_string(),
        text(item, "name"),
        text(item, "timeZone"),
        actions,
        Some(ui::plain(&edit::schedule_summary(item))),
    ))
}

fn ooo(screen: &mut Screen, item: &Value, state: &Value) -> Option<Value> {
    let id = numeric_id(&item["id"])?;
    let mut actions = vec![];
    if item["userId"] == state["account"]["id"] {
        actions.push(screen.button("Edit Out of Office", "edit-ooo", json!(id)));
        actions.push(screen.button("Delete Out of Office", "delete-ooo", json!(id)));
    }
    let (start, end) = edit::ooo_dates(item);
    Some(ui::row(
        &id.to_string(),
        edit::reason_label(text(item, "reason")),
        &format!("{start} – {end}"),
        actions,
        Some(ui::plain(&format!(
            "{start} through {end}\n{}\nRedirect: {}",
            text(item, "notes"),
            text(&item["toUser"], "email")
        ))),
    ))
}

fn list(state: &mut Value, command: &str, region: Region, message: &str) -> Value {
    let mut screen = Screen::default();
    let query = text(state, "search").to_owned();
    let lower = query.to_lowercase();
    let details = state["details"] != false;
    let mut rows = vec![];
    if !message.is_empty() {
        rows.push(ui::row("notice", message, "", vec![], None));
    }
    for item in array(&state["entries"]).iter().take(300) {
        let matches = [
            "title",
            "name",
            "slug",
            "description",
            "reason",
            "start",
            "notes",
        ]
        .iter()
        .any(|field| text(item, field).to_lowercase().contains(&lower));
        if !matches {
            continue;
        }
        let row = match command {
            "index" => event(&mut screen, item, region),
            "view-bookings" => booking(&mut screen, item, region, state),
            "view-availability" => schedule(&mut screen, item, region),
            _ => ooo(&mut screen, item, state),
        };
        rows.extend(row);
    }
    let section = match command {
        "view-bookings" => "/bookings/upcoming",
        "view-availability" => "/availability",
        "out-of-office" => "/settings/my-account/out-of-office",
        _ => "",
    };
    let mut actions = vec![
        screen.button("Reload", "reload", Value::Null),
        screen.button("Open Dashboard", "open", json!(dashboard(region, section))),
        screen.button(
            if details {
                "Hide Details"
            } else {
                "Show Details"
            },
            "details",
            Value::Null,
        ),
    ];
    let mut dropdown = None;
    match command {
        "index" => actions.push(screen.button(
            "Copy My Link",
            "copy",
            json!(format!(
                "{}/{}",
                region.public,
                text(&state["account"], "username")
            )),
        )),
        "out-of-office" => {
            actions.push(screen.button("Create Out of Office", "edit-ooo", Value::Null))
        }
        "view-bookings" => {
            let filter = screen.button("Booking Status", "scope", Value::Null);
            dropdown = Some(ui::options(
                "List.Dropdown",
                json!({
                    "actionId":filter,"value":state["scope"],"tooltip":"Booking Status"
                }),
                STATUSES,
            ));
            let all = state["all"] == true;
            actions.push(screen.button(
                if all {
                    "Show Only My Bookings"
                } else {
                    "Show All Bookings"
                },
                "all",
                Value::Null,
            ));
            let page = state["page"].as_u64().unwrap_or_default();
            if page > 0 {
                actions.push(screen.button("Previous Page", "page", json!(page - 1)));
            }
            if state["more"] == true && page < 1000 {
                actions.push(screen.button("Next Page", "page", json!(page + 1)));
            }
        }
        _ => {}
    }
    screen.list(
        state,
        title(command),
        &query,
        details,
        rows,
        actions,
        dropdown,
    )
}

fn selected(state: &Value, command: &str, id: &Value) -> Result<Value, String> {
    let field = if command == "view-bookings" {
        "uid"
    } else {
        "id"
    };
    array(&state["entries"])
        .iter()
        .find(|item| &item[field] == id)
        .cloned()
        .ok_or_else(|| "This Cal.com item has expired. Reload the list.".into())
}

async fn teammates(api: &Api<'_>, user: &Value) -> Result<Vec<Value>, String> {
    let teams = get(api, "/v2/teams", TEAMS).await?;
    let mut result: Vec<Value> = vec![];
    for team in array(&teams).iter().take(12) {
        let Some(id) = numeric_id(&team["id"]) else {
            continue;
        };
        let members = get(api, &format!("/v2/teams/{id}/memberships"), TEAMS).await?;
        for member in array(&members).iter().take(200) {
            if numeric_id(&member["userId"]).is_none()
                || member["userId"] == user["id"]
                || result.iter().any(|item| item["id"] == member["userId"])
            {
                continue;
            }
            result.push(
                json!({"id": member["userId"], "team":id, "email":member["user"]["email"],
                "label":format!("{} · {}", text(&member["user"],"email"), text(team,"name"))}),
            );
        }
    }
    Ok(result)
}

// Only provider-verified identifiers and snapshots may reach this plan.
fn review(state: &mut Value, op: &str, item: &Value, data: Value, detail: &str) -> Value {
    review_with_redirect(state, op, item, data, detail, Value::Null)
}

fn review_with_redirect(
    state: &mut Value,
    op: &str,
    item: &Value,
    data: Value,
    detail: &str,
    redirect: Value,
) -> Value {
    let title = match op {
        "private-link" => "Generate Private Link",
        "confirm" => "Accept Booking",
        "decline" => "Decline Booking",
        "cancel" => "Cancel Booking",
        "request-reschedule" => "Request Reschedule",
        "schedule" => "Update Schedule",
        "create-ooo" => "Create Out of Office",
        "update-ooo" => "Update Out of Office",
        "delete-ooo" => "Delete Out of Office",
        _ => unreachable!(),
    };
    let id = if item["uid"].is_string() {
        &item["uid"]
    } else {
        &item["id"]
    };
    let label = ["title", "name", "start"]
        .iter()
        .find_map(|key| item[*key].as_str())
        .unwrap_or("");
    let expected = state["account"].clone();
    let summary = format!(
        "Cal.com account: {} ({})\nTarget: {} {}\n{detail}",
        text(&expected, "username"),
        text(&expected, "origin"),
        label,
        id
    );
    let write =
        json!({"operation":op,"account":expected,"item":item,"data":data,"redirect":redirect});
    ui::review(state, title, &summary, write)
}

fn snapshot(item: &Value, keys: &[&str]) -> Value {
    Value::Array(keys.iter().map(|key| item[*key].clone()).collect())
}

async fn write(api: &Api<'_>, region: Region, plan: &Value) -> Result<Value, String> {
    let user = account(api, region).await?;
    if user != plan["account"] {
        return Err("The Cal.com account or region changed. Review the action again.".into());
    }
    let op = text(plan, "operation");
    let item = &plan["item"];
    let id = || numeric_id(&item["id"]).ok_or("Invalid Cal.com target.");
    let data = &plan["data"];
    let changed = "The Cal.com target changed. Reload and review the action again.";
    let (method, path, version) = match op {
        "private-link" => {
            let events = get(api, "/v2/event-types", EVENTS).await?;
            let keys = ["id", "title", "slug", "ownerId", "teamId", "bookingUrl"];
            if !array(&events)
                .iter()
                .any(|fresh| snapshot(fresh, &keys) == snapshot(item, &keys))
            {
                return Err(changed.into());
            }
            (
                Method::POST,
                format!("/v2/event-types/{}/private-links", id()?),
                "2024-09-04",
            )
        }
        "confirm" | "decline" | "cancel" | "request-reschedule" => {
            let uid = text(item, "uid");
            if !slug(uid) {
                return Err("Invalid booking identifier.".into());
            }
            let path = format!("/v2/bookings/{uid}");
            let fresh = get(api, &path, BOOKINGS).await?;
            let keys = [
                "id",
                "uid",
                "status",
                "title",
                "start",
                "end",
                "attendees",
                "hosts",
            ];
            if !hosted(&fresh, &user) || snapshot(&fresh, &keys) != snapshot(item, &keys) {
                return Err(changed.into());
            }
            (Method::POST, format!("{path}/{op}"), BOOKINGS)
        }
        "schedule" => {
            let path = format!("/v2/schedules/{}", id()?);
            let fresh = get(api, &path, SCHEDULES).await?;
            let keys = [
                "id",
                "name",
                "timeZone",
                "ownerId",
                "availability",
                "overrides",
                "isDefault",
            ];
            if fresh["ownerId"] != user["id"] || snapshot(&fresh, &keys) != snapshot(item, &keys) {
                return Err(changed.into());
            }
            (Method::PATCH, path, SCHEDULES)
        }
        "create-ooo" | "update-ooo" | "delete-ooo" => {
            if let Some(member) = numeric_id(&data["toUserId"]) {
                let team =
                    numeric_id(&plan["redirect"]["team"]).ok_or("Invalid redirect target.")?;
                let members = get(api, &format!("/v2/teams/{team}/memberships"), TEAMS).await?;
                if !array(&members).iter().any(|m| {
                    numeric_id(&m["userId"]) == Some(member)
                        && text(&m["user"], "email") == text(&plan["redirect"], "email")
                }) {
                    return Err("The redirect teammate changed. Reload and review again.".into());
                }
            }
            if op == "create-ooo" {
                (Method::POST, "/v2/me/ooo".into(), OOO)
            } else {
                let entries = get(api, "/v2/me/ooo", OOO).await?;
                let keys = [
                    "id",
                    "uuid",
                    "userId",
                    "start",
                    "end",
                    "reason",
                    "notes",
                    "toUserId",
                    "updatedAt",
                ];
                if !array(&entries).iter().any(|fresh| {
                    fresh["userId"] == user["id"] && snapshot(fresh, &keys) == snapshot(item, &keys)
                }) {
                    return Err(changed.into());
                }
                (
                    if op == "delete-ooo" {
                        Method::DELETE
                    } else {
                        Method::PATCH
                    },
                    format!("/v2/me/ooo/{}", id()?),
                    OOO,
                )
            }
        }
        _ => return Err("Unknown Cal.com write.".into()),
    };
    api.json(
        method,
        &path,
        version,
        &[],
        (!data.is_null()).then_some(data),
    )
    .await
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    let region = Region::new(prefs);
    let token = text(prefs, "token");
    if token.is_empty() {
        return Ok(ui::settings(state, "Cal.com", "Cal.com API key"));
    }
    let api = Api::new(region.api, token)?;
    let op = text(route, "op");
    let target = &route["target"];
    let create = command == "create-out-of-office";
    if operation == RUN {
        state["scope"] = json!("upcoming");
    }
    let mut message = String::new();
    match op {
        "copy" => return ui::copy(ctx, target.as_str().unwrap_or("")).await,
        "open" => return ui::open(ctx, target.as_str().unwrap_or("")).await,
        "details" => {
            state["details"] = json!(state["details"] == false);
            return Ok(list(state, command, region, ""));
        }
        "all" => {
            state["all"] = json!(state["all"] != true);
            return Ok(list(state, command, region, ""));
        }
        "private-link" => {
            let item = selected(state, command, target)?;
            return Ok(review(
                state,
                op,
                &item,
                json!({"maxUsageCount":1}),
                "This creates a single-use booking link.",
            ));
        }
        "confirm" | "decline" | "cancel" | "request-reschedule" => {
            let item = selected(state, command, target)?;
            if !hosted(&item, &state["account"]) || !matches_status(&item, text(state, "scope")) {
                return Err("The booking is no longer eligible for this action.".into());
            }
            if op == "confirm" {
                return Ok(review(
                    state,
                    op,
                    &item,
                    Value::Null,
                    "Accept this booking.",
                ));
            }
            return Ok(edit::booking_form(state, op, &item, "", ""));
        }
        "booking-form" => {
            let reason = text(&payload["formValues"], "reason").trim();
            let op = text(target, "operation");
            let item = selected(state, command, &target["id"])?;
            if (reason.is_empty() && op != "decline")
                || reason.len() > 1000
                || reason.contains('\0')
            {
                return Ok(edit::booking_form(
                    state,
                    op,
                    &item,
                    reason,
                    "Enter a reason of up to 1,000 bytes.",
                ));
            }
            let data = match op {
                "decline" if reason.is_empty() => Value::Null,
                "decline" => json!({"reason":reason}),
                "cancel" => json!({"cancellationReason":reason}),
                "request-reschedule" => json!({"rescheduleReason":reason}),
                _ => return Err("Unknown booking action.".into()),
            };
            let effect = if op == "request-reschedule" {
                "This cancels the original booking and emails the attendee a rescheduling link."
            } else {
                "This changes the booking in Cal.com."
            };
            return Ok(review(
                state,
                op,
                &item,
                data,
                &format!("{effect}\nReason: {reason}"),
            ));
        }
        "schedule" | "schedule-edit" | "schedule-form" | "default" | "device-zone"
        | "remove-override" => {
            let id = if target.is_object() {
                &target["id"]
            } else {
                target
            };
            let item = selected(state, command, id)?;
            if op == "schedule" {
                return Ok(edit::schedule_view(state, &item, region));
            }
            if item["ownerId"] != state["account"]["id"] {
                return Err("This schedule does not belong to your account.".into());
            }
            let kind = text(target, "kind");
            if op == "schedule-edit" {
                return Ok(edit::schedule_form(
                    state,
                    &item,
                    kind,
                    text(target, "key"),
                    &Value::Null,
                    "",
                ));
            }
            let result = edit::schedule_patch(op, target, &item, &payload["formValues"]);
            return Ok(match result {
                Ok((data, summary)) => review(state, "schedule", &item, data, &summary),
                Err(error) => edit::schedule_form(
                    state,
                    &item,
                    kind,
                    text(target, "key"),
                    &payload["formValues"],
                    &error,
                ),
            });
        }
        "edit-ooo" => {
            let item = if target.is_null() {
                Value::Null
            } else {
                selected(state, command, target)?
            };
            state["teammates"] =
                json!(teammates(&api, &state["account"]).await.unwrap_or_default());
            state["ooo-edit"] = item.clone();
            return Ok(edit::ooo_form(state, &item, &Value::Null, false, ""));
        }
        "delete-ooo" => {
            let item = selected(state, command, target)?;
            return Ok(review(
                state,
                op,
                &item,
                Value::Null,
                "Delete this out-of-office entry.",
            ));
        }
        "ooo-form" | "save-draft" => {
            let item = state["ooo-edit"].clone();
            let values = &payload["formValues"];
            if op == "save-draft" && create {
                let result = edit::save_draft(ctx, &state["account"], values);
                return Ok(edit::ooo_form(
                    state,
                    &item,
                    values,
                    create,
                    result
                        .as_ref()
                        .map_or_else(|error| error.as_str(), |_| "Draft saved on this device."),
                ));
            }
            return Ok(match edit::ooo_patch(state, &item, values) {
                Ok((data, summary, redirect)) => {
                    state["ooo-draft"] = values.clone();
                    let kind = if item.is_null() {
                        "create-ooo"
                    } else {
                        "update-ooo"
                    };
                    if create {
                        edit::save_draft(ctx, &state["account"], values)?;
                    }
                    let view = review_with_redirect(state, kind, &item, data, &summary, redirect);
                    // Keep the form draft in session if the review is dismissed.
                    state["resume-ooo"] = json!(true);
                    view
                }
                Err(error) => edit::ooo_form(state, &item, values, create, &error),
            });
        }
        "dispatch" => {
            if !ui::authorize(ctx, payload, route).await? {
                message = "Cancelled.".into();
            } else {
                let plan = &target["write"];
                match write(&api, region, plan).await {
                    Ok(result) if plan["operation"] == "private-link" => {
                        return edit::private_link(ctx, state, region, &plan["item"], &result)
                            .await;
                    }
                    Ok(_) => {
                        if create {
                            edit::clear_draft(ctx, &state["account"])?;
                            state["ooo-draft"] = Value::Null;
                        }
                        state["resume-ooo"] = json!(false);
                        message = "Cal.com updated.".into();
                    }
                    Err(error) => message = error,
                }
            }
        }
        "scope" => {
            let scope = ui::dropdown_value(payload);
            if STATUSES.iter().any(|(value, _)| *value == scope) {
                state["scope"] = json!(scope);
                state["page"] = json!(0);
            }
        }
        "page" => state["page"] = target.clone(),
        "back" if !create && state["resume-ooo"] != true => {
            return Ok(list(state, command, region, ""))
        }
        _ => {}
    }
    if operation == SEARCH {
        state["search"] = json!(clipped(text(payload, "searchText"), 200));
        return Ok(list(state, command, region, ""));
    }
    if (op == "back" || op == "dispatch") && state["resume-ooo"] == true {
        state["resume-ooo"] = json!(false);
        let item = state["ooo-edit"].clone();
        let draft = state["ooo-draft"].clone();
        return Ok(edit::ooo_form(state, &item, &draft, create, &message));
    }
    if create
        && (matches!(operation, RUN | REFRESH) || matches!(op, "reload" | "dispatch" | "back"))
    {
        let user = match account(&api, region).await {
            Ok(user) => user,
            Err(error) => return Ok(ui::message(state, title(command), &error)),
        };
        state["teammates"] = json!(teammates(&api, &user).await.unwrap_or_default());
        let draft = edit::load_draft(ctx, &user);
        state["account"] = user;
        state["ooo-edit"] = Value::Null;
        return Ok(edit::ooo_form(state, &Value::Null, &draft, true, &message));
    }
    match load(&api, region, command, state).await {
        Ok(()) => Ok(list(state, command, region, &message)),
        Err(error) => Ok(ui::message(
            state,
            title(command),
            if message.is_empty() { &error } else { &message },
        )),
    }
}
