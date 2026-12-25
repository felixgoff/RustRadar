//! The interface plans' own flight and list, in the place of the live ones: `RUSTRADAR_POSE=1` in a
//! debug build, to hold a theme beside its drawing. `RUSTRADAR_POSE=none`: the list, nothing picked.
//! `RUSTRADAR_POSE_PHOTO`: the address of the picture that stands in for the aircraft's photo.

use std::sync::OnceLock;

use serde_json::{Value, json};

pub fn on() -> Option<&'static str> {
    static ON: OnceLock<Option<String>> = OnceLock::new();
    ON.get_or_init(|| std::env::var("RUSTRADAR_POSE").ok()).as_deref()
}

/// Puts the drawings' content into `document`.
pub fn strike(document: &mut Value) {
    let Some(pose) = on() else { return };
    if document["mode"] != "aircraft" {
        return;
    }
    let flights = [
        ("KL", "KLM794", "GRU", "AMS", "Boeing 777-206(ER)", "2,805"),
        ("TP", "TAP65PD", "LIS", "PDL", "Airbus A320-251N", "1,760"),
        ("U6", "USY11", "CPT", "WFR", "Airbus A340-642", "1,135"),
        ("UX", "AEA176", "LIM", "MAD", "Boeing 787-9", "957"),
        ("BY", "TOM159", "BGI", "MAN", "Boeing 787-9", "896"),
        ("LA", "LAN705", "MAD", "SCL", "Boeing 787-9", "658"),
        ("XY", "KNE124", "TUU", "RUH", "Airbus A320-251N", "461"),
        ("UX", "AEA024", "ASU", "MAD", "Boeing 787-9", "439"),
    ];
    document["modes"] = json!([{ "id": "aircraft", "title": "Flights", "shown": true }, { "id": "trains", "title": "Trains", "shown": false }, { "id": "ships", "title": "Ships", "shown": false }]);
    let picked = !document["detail"].is_null();
    let list = &mut document["list"];
    // the live rows' own ids: picking one still works
    let ids: Vec<Value> = list["rows"].as_array().map(|rows| rows.iter().map(|r| r["id"].clone()).collect()).unwrap_or_default();
    // a picture that picks the first of them waits for the live ones
    if ids.is_empty() && std::env::var_os("RUSTRADAR_SHOW").is_some() {
        return;
    }
    list["phase"] = "rows".into();
    list["message"] = "".into();
    list["rows"] = flights
        .iter()
        .enumerate()
        .map(|(n, (letters, title, from, to, kind, value))| {
            json!({ "id": ids.get(n).cloned().unwrap_or_else(|| n.to_string().into()), "title": title, "subtitle": format!("{from} → {to} · {kind}"), "value": value, "letters": letters, "cells": [from, to, kind], "selected": n == 0 && picked && pose != "none" })
        })
        .collect();
    document["credits"] = "Flightradar24 · adsb.lol · Mapterhorn".into();
    document["error"] = Value::Null;
    document["notices"] = json!([]);
    if pose == "none" || !picked {
        return;
    }
    let number = |title: &str, text: &str, value: &str, unit: &str, share: f64, turn: Option<f64>| json!({ "title": title, "text": text, "value": value, "unit": unit, "share": share, "turn": turn });
    let end = |code: &str, city: &str, time: &str, note: &str, tone: &str| json!({ "code": code, "city": city, "label": "", "time": time, "note": note, "tone": tone });
    let points = [(0, 0), (8, 0), (20, 35_000), (42, 36_200), (92, 36_200), (106, 38_600), (280, 38_600)];
    let facts = [("Registration", "PH-BQN"), ("Mode S", "4841AD"), ("Owner", "KLM Asia")];
    let earlier = [("KL793", "AMS → GRU", "Landed 04:45"), ("KL896", "PVG → AMS", "Landed 18:13"), ("KL895", "AMS → PVG", "Landed 08:57")];
    for (key, value) in json!({
        "kind": "flight", "title": "KLM794", "subtitle": "KLM · Boeing 777-206(ER)", "short": "KLM · 777-206(ER)", "registration": "PH-BQN", "letters": "KL", "logo": null, "photo": std::env::var("RUSTRADAR_POSE_PHOTO").ok(),
        "loading": false, "following": false, "left": "3 h 19 min", "photoCredit": null, "photos": 1, "badges": [], "back": null,
        "origin": end("GRU", "São Paulo", "14:15", "20 min late", "warn"), "destination": end("AMS", "Amsterdam", "05:06", "18 min early", "good"),
        "progress": { "value": 0.7, "text": "" },
        "numbers": [
            number("Altitude", "37,000 ft", "37,000", "ft", 0.82, None), number("Speed", "522 kt", "522", "kt", 0.8, None),
            number("Heading", "032°", "032°", "", 0.0, Some(32.0)), number("Climb", "Level", "0", "ft/min", 0.5, None),
        ],
        "facts": facts.map(|(title, text)| number(title, text, "", "", 0.0, None)),
        "timeline": [
            { "title": "Left São Paulo", "value": "14:15", "note": "20 min late", "tone": "warn", "rest": "", "state": "done" },
            { "title": "6,931 km flown", "value": "37,000 ft", "note": "", "tone": null, "rest": "522 kt, heading 032°, level", "state": "now" },
            { "title": "Lands in Amsterdam", "value": "05:06", "note": "18 min early", "tone": "good", "rest": "2,964 km to go", "state": "ahead" },
        ],
        "earlier": earlier.map(|(title, note, value)| json!({ "title": title, "note": note, "value": value, "tone": "good" })),
        "chart": {
            "empty": null, "points": points.map(|(t, altitude)| json!({ "t": t, "altitude": altitude, "text": "" })), "rows": [], "columns": [], "top": 45_000,
            "yTicks": [], "xTicks": [{ "at": 0, "text": "14:00" }, { "at": 93, "text": "16:00" }, { "at": 186, "text": "18:00" }, { "at": 280, "text": "20:00" }],
            "zone": "São Paulo time", "summary": "", "export": null,
        },
    })
    .as_object()
    .into_iter()
    .flatten()
    {
        document["detail"][key] = value.clone();
    }
}
