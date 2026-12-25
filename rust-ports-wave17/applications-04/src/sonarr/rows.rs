//! Turns answers of Sonarr into rows: only what is shown, ready to be drawn.
//!
//! A row is `{id, title, subtitle, poster, glyph: [name, color], extras, words, groups, page, facts,
//! links, copy, acts}`. `words` is searched, `groups` is compared with the chosen filter, `facts` are
//! pairs (`null` is a line between them), `acts` are `[title, verb, data, modifiers, key, dangerous]`.
use crate::kit::{self, array, icon, line, note, tag, text};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web::safe_link};

type Moment = Option<DateTime<Utc>>;

fn when(value: &Value, key: &str) -> Moment {
    kit::moment(text(value, key))
}

fn day(moment: Moment) -> String {
    moment.map_or_else(|| "Unknown".into(), |moment| moment.with_timezone(&Local).format("%a, %b %-d, %Y").to_string())
}

/// "in 3 days", "2 months ago"
fn relative(moment: Moment, now: DateTime<Utc>) -> String {
    let Some(moment) = moment else { return "Unknown".into() };
    let minutes = (moment - now).num_minutes();
    let (count, unit) = match minutes.unsigned_abs() {
        0 => return "less than a minute ago".into(),
        m if m < 60 => (m, "minute"),
        m if m < 1440 => (m / 60, "hour"),
        m if m < 43_200 => (m / 1440, "day"),
        m if m < 525_600 => (m / 43_200, "month"),
        m => (m / 525_600, "year"),
    };
    let time = format!("{count} {unit}{}", if count == 1 { "" } else { "s" });
    if minutes > 0 { format!("in {time}") } else { format!("{time} ago") }
}

pub fn size(value: &Value) -> String {
    let mut size = value.as_f64().unwrap_or(0.0).max(0.0);
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB"] {
        if size < 1024.0 {
            break;
        }
        (size, unit) = (size / 1024.0, next);
    }
    let number = format!("{size:.2}");
    format!("{} {unit}", number.trim_end_matches('0').trim_end_matches('.'))
}

/// `1.02:03:04` as "1d 2h 3m". Other forms stay as they are.
fn time_left(raw: &str) -> String {
    let read = || {
        let (days, rest) = raw.split_once('.')?;
        let mut parts = rest.split(':').map(|part| part.get(..2)?.parse::<u32>().ok());
        Some([(days.parse().ok()?, 'd'), (parts.next()??, 'h'), (parts.next()??, 'm')])
    };
    let Some(parts) = read() else { return ui::clean_line(raw, 40) };
    let shown: Vec<String> = parts.iter().filter(|(count, _)| *count > 0).map(|(count, unit)| format!("{count}{unit}")).collect();
    if shown.is_empty() { "< 1m".into() } else { shown.join(" ") }
}

fn number(episode: &Value) -> String {
    let part = |key: &str| episode[key].as_u64().unwrap_or(0);
    format!("S{:02}E{:02}", part("seasonNumber"), part("episodeNumber"))
}

fn rating(series: &Value) -> String {
    let ratings = &series["ratings"];
    match ratings["value"].as_f64().filter(|value| *value > 0.0) {
        Some(value) => format!("⭐ {value:.1}/10 ({} votes)", ratings["votes"].as_u64().unwrap_or(0)),
        None => String::new(),
    }
}

fn quality(value: &Value) -> String {
    let quality = &value["quality"]["quality"];
    let name = line(quality, "name");
    match quality["resolution"].as_u64().filter(|lines| *lines > 0) {
        Some(lines) if !name.is_empty() => format!("{name} ({lines}p)"),
        _ => name,
    }
}

pub fn status(series: &Value) -> String {
    let raw = line(series, "status");
    let mut letters = raw.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

fn poster(series: &Value) -> String {
    let own = array(&series["images"]).iter().find(|image| image["coverType"] == "poster").map(|image| text(image, "remoteUrl"));
    // Only public addresses can be shown: a picture on the server itself would need the key.
    [own.unwrap_or_default(), text(series, "remotePoster")].into_iter().find_map(|link| safe_link(link).filter(|link| link.starts_with("https:"))).unwrap_or_default()
}

fn links(series: &Value, site: &str) -> Vec<Value> {
    let mut found = vec![];
    let slug = text(series, "titleSlug");
    if !slug.is_empty() && !site.is_empty() {
        found.push(json!(["Open Series in Sonarr", format!("{site}/series/{}", tezbar_extension_sdk::encode_component(slug))]));
    }
    if let Some(id) = series["tvdbId"].as_u64().filter(|id| *id > 0) {
        found.push(json!(["Open in TheTVDB", format!("https://thetvdb.com/?tab=series&id={id}")]));
    }
    let imdb = text(series, "imdbId");
    if !imdb.is_empty() && imdb.bytes().all(|b| b.is_ascii_alphanumeric()) {
        found.push(json!(["Open in IMDb", format!("https://www.imdb.com/title/{imdb}")]));
    }
    found
}

fn page(series: &Value, heading: &str, under: &str) -> String {
    let picture = poster(series);
    let mut page = if picture.is_empty() { String::new() } else { format!("![Poster]({picture})\n\n") };
    page += &format!("# {}\n\n", ui::escape_markdown(heading));
    if !under.is_empty() {
        page += &format!("## {}\n\n", ui::escape_markdown(under));
    }
    page
}

fn chapter(title: &str, body: &str, most: usize) -> String {
    let body = body.trim();
    if body.is_empty() {
        return String::new();
    }
    let short: String = body.chars().take(most).collect();
    let dots = if short.len() < body.len() { "..." } else { "" };
    format!("### {title}\n\n{}{dots}\n\n", ui::escape_markdown(short.trim_end()))
}

fn yes(value: &Value) -> &'static str {
    if *value == true { "Yes" } else { "No" }
}

fn words(parts: &[&str]) -> String {
    parts.join("\n").to_lowercase()
}

/// `date` is used to sort only.
fn newest_first(mut rows: Vec<(Moment, Value)>) -> Value {
    rows.sort_by_key(|(moment, _)| std::cmp::Reverse(*moment));
    rows.into_iter().map(|(_, row)| row).collect()
}

pub fn calendar(raw: &Value, site: &str, now: DateTime<Utc>) -> Value {
    let row = |episode: &Value| {
        let (series, aired) = (&episode["series"], when(episode, "airDateUtc"));
        let (has, watched) = (episode["hasFile"] == true, episode["monitored"] == true);
        let (mark, label, color) = match aired {
            _ if has => ("✅", "Available", "green"),
            Some(aired) if aired > now => ("⏳", "Not Aired", "orange"),
            Some(_) if watched => ("🔴", "Missing", "red"),
            _ => ("⚪", "Unmonitored", "secondary-text"),
        };
        let (name, show) = (line(episode, "title"), line(series, "title"));
        let file = &episode["episodeFile"];
        let media = &file["mediaInfo"];
        let mut facts = vec![
            json!(["Air Date", day(aired)]), json!(["Status", format!("{mark} {label}")]), json!(["Monitored", yes(&episode["monitored"])]),
            json!(["Network", line(series, "network")]), json!(["Series Rating", rating(series)]),
        ];
        if has && file.is_object() {
            let codec = [line(media, "videoCodec"), line(media, "audioCodec")].into_iter().filter(|codec| !codec.is_empty()).collect::<Vec<_>>().join(" / ");
            facts.extend([Value::Null, json!(["Quality", quality(file)]), json!(["Size", size(&file["size"])]), json!(["Codec", codec])]);
        }
        let mut acts = vec![];
        if !has && watched {
            acts.push(json!(["Search Episode", "search-episode", {"id": episode["id"]}, ["cmd"], "s"]));
        }
        acts.push(json!(["Search Season", "search-season", {"series": episode["seriesId"], "season": episode["seasonNumber"]}, ["cmd", "shift"], "s"]));
        acts.push(json!([if watched { "Disable Monitoring" } else { "Enable Monitoring" }, "monitor", {"id": episode["id"], "on": !watched, "name": format!("{show} {}: {name}", number(episode))}, ["cmd"], "m"]));
        (aired, json!({
            "id": kit::id(&episode["id"]), "title": name, "subtitle": format!("{show} • {}", number(episode)), "poster": poster(series), "glyph": ["video", color],
            "extras": [note(day(aired)), note(if watched { "Monitored" } else { "Not Monitored" }), tag(label, color)], "words": words(&[&name, &show]),
            "page": page(series, &show, &format!("{}: {name}", number(episode))) + &chapter("Overview", text(episode, "overview"), 3000) + &chapter("Series Overview", text(series, "overview"), 300),
            "facts": facts, "links": links(series, site), "acts": acts,
        }))
    };
    let mut rows: Vec<(Moment, Value)> = array(raw).iter().map(row).collect();
    rows.sort_by_key(|(aired, _)| (aired.is_none(), *aired));
    rows.into_iter().map(|(_, row)| row).collect()
}

/// The library as tiles. `watched` is `false` for the series that are not monitored.
pub fn library(raw: &Value, site: &str, unwatched: bool) -> Value {
    let row = |series: &Value| {
        let (name, numbers) = (line(series, "title"), &series["statistics"]);
        let count = |key: &str| numbers[key].as_u64().unwrap_or(0);
        let (files, episodes) = (count("episodeFileCount"), count("episodeCount"));
        let year = series["year"].as_u64().filter(|year| *year > 0).map(|year| year.to_string()).unwrap_or_default();
        let mut groups = vec![];
        if numbers.is_object() && files > 0 {
            groups.push("available");
        }
        if if unwatched { files == 0 } else { numbers.is_object() && files < episodes } {
            groups.push("missing");
        }
        let mut facts = vec![json!(["Status", status(series)]), json!(["Monitored", yes(&series["monitored"])]), json!(["Network", line(series, "network")])];
        if numbers.is_object() {
            facts.extend([
                json!(["Episodes", format!("{files}/{episodes} ({:.0}%)", numbers["percentOfEpisodes"].as_f64().unwrap_or(0.0))]), json!(["Seasons", count("seasonCount").to_string()]),
                json!(["Size on Disk", if unwatched && count("sizeOnDisk") == 0 { String::new() } else { size(&numbers["sizeOnDisk"]) }]),
            ]);
        }
        let genres = array(&series["genres"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
        facts.extend([json!(["Genres", genres]), json!(["Rating", rating(series)]), json!(["Path", text(series, "path")])]);
        let heading = if year.is_empty() { name.clone() } else { format!("{name} ({year})") };
        let sort = Some(text(series, "sortTitle").to_lowercase()).filter(|sort| !sort.is_empty()).unwrap_or_else(|| name.to_lowercase());
        (sort, json!({
            "id": kit::id(&series["id"]), "title": name, "subtitle": year, "poster": poster(series), "tip": format!("{files}/{episodes} episodes"), "words": words(&[&name]), "groups": groups,
            "page": page(series, &heading, "") + &chapter("Overview", text(series, "overview"), 5000), "facts": facts, "links": links(series, site),
            "copy": if unwatched { Value::Null } else { json!(["Copy Path", text(series, "path")]) },
        }))
    };
    let mut rows: Vec<(String, Value)> = array(raw).iter().filter(|series| !unwatched || series["monitored"] != true).map(row).collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.into_iter().map(|(_, row)| row).collect()
}

/// Series the server called `from` found. `library` holds the TVDB numbers that are already there.
pub fn found(raw: &Value, library: &[Value], from: &str) -> Value {
    let row = |(index, series): (usize, &Value)| {
        let known = library.contains(&series["tvdbId"]);
        let status = status(series);
        let color = match status.as_str() {
            "Continuing" => "green",
            "Upcoming" => "orange",
            "Ended" => "secondary-text",
            _ => "red",
        };
        let mut extras: Vec<Value> = array(&series["genres"]).iter().take(2).filter_map(Value::as_str).map(|genre| tag(ui::clean_line(genre, 40), "secondary-text")).collect();
        extras.push(tag(status, color));
        extras.push(json!({"icon": if known { icon("check-circle", "green") } else { icon("circle", "secondary-text") }, "tooltip": if known { "In Library" } else { "Not in Library" }}));
        // Sonarr wants back what it said about the series.
        let mut kept = json!({});
        for key in ["title", "titleSlug", "images", "seasons", "tvdbId", "tvRageId", "tvMazeId", "imdbId", "year"] {
            if !series[key].is_null() {
                kept[key] = series[key].clone();
            }
        }
        let acts = if known { json!([]) } else { json!([["Configure & Add", "push", {"kind": "add", "from": from, "series": kept}, ["cmd", "shift"], "a"]]) };
        json!({
            "id": format!("{index}-{}", kit::id(&series["tvdbId"])), "title": line(series, "title"), "subtitle": series["year"].as_u64().filter(|year| *year > 0).map(|year| year.to_string()),
            "poster": poster(series), "glyph": ["video", "secondary-text"], "extras": extras, "links": links(series, ""), "acts": acts,
        })
    };
    array(raw).iter().take(100).enumerate().map(row).collect()
}

pub fn queue(raw: &Value, site: &str) -> Value {
    let row = |item: &Value| {
        let (series, episode, state) = (&item["series"], &item["episode"], line(item, "status"));
        let (all, left) = (item["size"].as_f64().unwrap_or(0.0), item["sizeleft"].as_f64().unwrap_or(0.0));
        let progress = if all > 0.0 { ((all - left) / all * 100.0).clamp(0.0, 100.0) } else { 0.0 };
        let (glyph, color) = match state.as_str() {
            "downloading" => ("download", "blue"),
            "completed" => ("checkmark", "green"),
            _ if item["trackedDownloadStatus"] == "warning" => ("warning", "orange"),
            _ => ("xmark", "red"),
        };
        let (name, show, left_time) = (line(item, "title"), line(series, "title"), time_left(text(item, "timeleft")));
        let under = if episode.is_object() { format!("{}: {}", number(episode), line(episode, "title")) } else { String::new() };
        let mut page = page(series, if show.is_empty() { &name } else { &show }, &under);
        for message in array(&item["statusMessages"]).iter().take(20) {
            page += &format!("**{}**\n\n", ui::escape_markdown(&line(message, "title")));
            for reason in array(&message["messages"]).iter().take(20).filter_map(Value::as_str) {
                page += &format!("- {}\n", ui::escape_markdown(&ui::clean_line(reason, 500)));
            }
            page += "\n";
        }
        page += &chapter("Error", text(item, "errorMessage"), 2000);
        let about = |block: bool| json!({"id": item["id"], "block": block, "name": name});
        json!({
            "id": kit::id(&item["id"]), "title": name, "subtitle": show, "poster": poster(series), "glyph": [glyph, color],
            "extras": [note(size(&item["size"])), tag(format!("{progress:.0}%"), color), note(left_time.clone()), {"icon": icon(glyph, color), "tooltip": state}], "words": words(&[&name, &show]),
            "page": page, "links": links(series, site),
            "facts": [
                ["Air Date", if when(episode, "airDateUtc").is_some() { day(when(episode, "airDateUtc")) } else { String::new() }], ["Status", state], ["Progress", format!("{progress:.0}%")],
                ["Size", size(&item["size"])], ["Remaining", size(&item["sizeleft"])], ["Time Left", left_time], ["Protocol", text(item, "protocol").to_uppercase()],
                ["Download Client", line(item, "downloadClient")], ["Indexer", line(item, "indexer")], ["Quality", quality(item)],
            ],
            "acts": [["Remove from Queue", "remove", about(false), ["ctrl"], "d", true], ["Remove and Blocklist", "remove", about(true), ["ctrl", "shift"], "d", true]],
        })
    };
    array(&raw["records"]).iter().map(row).collect()
}

/// `downloadFolderImported` as "Download Folder Imported".
pub fn event(raw: &str) -> String {
    let mut out = String::new();
    let mut before = ' ';
    for c in raw.chars().map(|c| if c == '_' || c == '-' { ' ' } else { c }) {
        if c.is_uppercase() && before.is_lowercase() {
            out.push(' ');
        }
        if before == ' ' { out.extend(c.to_uppercase()) } else { out.push(c) }
        before = c;
    }
    ui::clean_line(&out, 80)
}

pub fn history(raw: &Value, site: &str) -> Value {
    let row = |record: &Value| {
        let (series, episode, kind) = (&record["series"], &record["episode"], line(record, "eventType"));
        let low = kind.to_lowercase();
        let has = |parts: &[&str]| parts.iter().any(|part| low.contains(part));
        let (glyph, color) = match () {
            () if has(&["import"]) => ("check-circle", "green"),
            () if has(&["grab"]) => ("download", "blue"),
            () if has(&["fail", "error"]) => ("xmark", "red"),
            () if has(&["delete", "remove"]) => ("trash", "orange"),
            () => ("clock", "secondary-text"),
        };
        let show = Some(line(series, "title")).filter(|name| !name.is_empty()).unwrap_or_else(|| "Unknown Series".into());
        let name = line(episode, "title");
        let what = match (episode["episodeNumber"].is_u64(), name.is_empty()) {
            (true, true) => number(episode),
            (true, false) => format!("{} • {name}", number(episode)),
            (false, true) => "Unknown Episode".into(),
            (false, false) => name.clone(),
        };
        let (release, date) = (line(record, "sourceTitle"), when(record, "date"));
        let mut links = links(series, site);
        links.push(json!(["Open History in Sonarr", format!("{site}/activity/history")]));
        (date, json!({
            "id": kit::id(&record["id"]), "title": show, "subtitle": what, "poster": poster(series), "glyph": [glyph, color], "extras": [note(day(date)), tag(event(&kind), color)],
            "words": words(&[&show, &name, &release, &kind]), "groups": [kind], "page": page(series, &show, &event(&kind)), "links": links,
            "facts": [
                ["Date", day(date)], ["Event Type", kind], ["Episode", if episode.is_object() { what.clone() } else { String::new() }], ["Source", release], ["Quality", quality(record)],
                ["Indexer", line(&record["data"], "indexer")], ["Download Client", line(&record["data"], "downloadClientName")], ["Download ID", line(record, "downloadId")],
            ],
            "copy": if release.is_empty() { Value::Null } else { json!(["Copy Source Title", release]) },
        }))
    };
    newest_first(array(&raw["records"]).iter().map(row).collect())
}

fn protocol(record: &Value) -> String {
    match kit::id(&record["protocol"]).to_lowercase().as_str() {
        "1" | "usenet" => "Usenet".into(),
        "2" | "torrent" => "Torrent".into(),
        "" => "Unknown".into(),
        other => event(other),
    }
}

pub fn blocklist(raw: &Value, site: &str) -> Value {
    let row = |record: &Value| {
        let (series, protocol, date) = (&record["series"], protocol(record), when(record, "date"));
        let or = |value: String, otherwise: &str| if value.is_empty() { otherwise.to_owned() } else { value };
        let (show, release) = (or(line(series, "title"), "Unknown Series"), or(line(record, "sourceTitle"), "Unknown Release"));
        let color = match protocol.as_str() {
            "Torrent" => "blue",
            "Usenet" => "purple",
            _ => "secondary-text",
        };
        let list = |key: &str| array(&record[key]).iter().map(|item| if item.is_object() { line(item, "name") } else { kit::id(item) }).collect::<Vec<_>>().join(", ");
        let mut links = links(series, site);
        links.push(json!(["Open Blocklist in Sonarr", format!("{site}/activity/blocklist")]));
        (date, json!({
            "id": kit::id(&record["id"]), "title": release, "subtitle": show, "poster": poster(series), "glyph": ["shield", color], "extras": [note(day(date)), tag(protocol.clone(), color)],
            "words": words(&[&release, &show, &line(record, "indexer"), &protocol]), "groups": [protocol],
            "page": page(series, &show, &release) + &chapter("Reason", text(record, "message"), 3000), "links": links,
            "facts": [
                ["Blocked At", day(date)], ["Protocol", protocol], ["Quality", quality(record)], ["Indexer", line(record, "indexer")], ["Download Client", line(record, "downloadClient")],
                ["Languages", list("languages")], ["Episode IDs", list("episodeIds")],
            ],
            "copy": ["Copy Release Title", release],
        }))
    };
    newest_first(array(&raw["records"]).iter().map(row).collect())
}

pub fn missing(raw: &Value, site: &str, now: DateTime<Utc>) -> Value {
    let row = |episode: &Value| {
        let (series, airs) = (&episode["series"], when(episode, "airDateUtc"));
        let (group, mark, label, color) = match airs {
            Some(airs) if airs <= now => ("missing", "🔴", "Missing", "red"),
            Some(_) => ("upcoming", "🟡", "Upcoming", "yellow"),
            None => ("unreleased", "⚪", "Not Released", "secondary-text"),
        };
        let (name, show) = (line(episode, "title"), line(series, "title"));
        let last = when(episode, "lastSearchTime");
        json!({
            "id": kit::id(&episode["id"]), "title": name, "subtitle": if show.is_empty() { number(episode) } else { format!("{show} • {}", number(episode)) }, "poster": poster(series),
            "glyph": ["video", color], "extras": [note(day(airs)), tag(label, color)], "words": words(&[&name, &show]), "groups": [group],
            "page": page(series, if show.is_empty() { &name } else { &show }, &format!("{}: {name}", number(episode))) + &chapter("Episode Overview", text(episode, "overview"), 3000) + &chapter("Series Overview", text(series, "overview"), 300),
            "facts": [
                ["Status", format!("{mark} {label}")], ["Air Date", day(airs)], ["Relative", relative(airs, now)], ["Monitored", yes(&episode["monitored"])],
                ["Network", line(series, "network")], ["Series Rating", rating(series)], ["Last Search", if last.is_some() { relative(last, now) } else { String::new() }],
            ],
            "links": links(series, site), "acts": if group == "missing" { json!([["Search Episode", "search-episode", {"id": episode["id"]}, ["cmd"], "s"]]) } else { json!([]) },
        })
    };
    array(&raw["records"]).iter().map(row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> DateTime<Utc> {
        kit::moment(raw).unwrap()
    }

    #[test]
    fn sizes_and_times_read_well() {
        assert_eq!([0, 1023, 1536, 1_073_741_824u64].map(|n| size(&json!(n))), ["0 B", "1023 B", "1.5 KB", "1 GB"]);
        assert_eq!((size(&json!(-5)), size(&json!(1e18))), ("0 B".into(), "909494.7 TB".into()));
        assert_eq!(["1.02:03:04", "0.00:00:10", "00:12:00", "2.x", "", "1.é:00"].map(time_left), ["1d 2h 3m", "< 1m", "00:12:00", "2.x", "", "1.é:00"]);
        let now = at("2026-01-10T00:00:00Z");
        for (moment, said) in [("2026-01-13T00:00:00Z", "in 3 days"), ("2026-01-09T23:00:00Z", "1 hour ago"), ("2025-10-10T00:00:00Z", "3 months ago"), ("2026-01-10T00:00:10Z", "less than a minute ago")] {
            assert_eq!(relative(Some(at(moment)), now), said);
        }
        assert_eq!(event("downloadFolderImported"), "Download Folder Imported");
    }

    #[test]
    fn episodes_have_the_right_state_and_actions() {
        let now = at("2026-01-10T00:00:00Z");
        let episode = |date: &str, has: bool, watched: bool| json!({"id": 1, "title": "One", "airDateUtc": date, "hasFile": has, "monitored": watched, "seasonNumber": 1, "episodeNumber": 2, "series": {"title": "Show"}});
        let raw = json!([episode("2026-01-12T00:00:00Z", false, true), episode("2026-01-01T00:00:00Z", false, true), episode("2026-01-02T00:00:00Z", true, true), episode("2026-01-03T00:00:00Z", false, false)]);
        let rows = calendar(&raw, "http://tv", now);
        let seen: Vec<(&str, usize)> = array(&rows).iter().map(|row| (row["extras"][2]["tag"]["value"].as_str().unwrap(), array(&row["acts"]).len())).collect();
        assert_eq!(seen, [("Missing", 3), ("Available", 2), ("Unmonitored", 2), ("Not Aired", 3)]);
        assert_eq!(rows[0]["subtitle"], "Show • S01E02");
    }

    #[test]
    fn odd_answers_do_no_harm() {
        let now = at("2026-01-10T00:00:00Z");
        let odd = json!([null, 5, {"id": {}, "series": 5, "images": "x", "statistics": [], "seasonNumber": -1, "size": "y", "genres": [1], "titleSlug": "../a b", "imdbId": "tt1/../x"}]);
        let wrapped = json!({"records": odd});
        for rows in [calendar(&odd, "", now), library(&odd, "", false), library(&odd, "", true), found(&odd, &[], ""), queue(&wrapped, ""), history(&wrapped, ""), blocklist(&wrapped, ""), missing(&wrapped, "", now)] {
            assert_eq!(array(&rows).len(), 3);
        }
        assert_eq!(links(&odd[2], "http://tv"), [json!(["Open Series in Sonarr", "http://tv/series/..%2Fa%20b"])]);
        assert_eq!(poster(&json!({"images": [{"coverType": "poster", "remoteUrl": "http://tv/a.jpg", "url": "/x.jpg"}]})), "");
    }
}
