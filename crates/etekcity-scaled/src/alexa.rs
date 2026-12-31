//! Spoken answers for an Alexa skill: the last weigh-in, progress and goal,
//! body composition, and tips.
//!
//! The skill (see `packaging/alexa`) relays each question to `GET /alexa`
//! on a separate listener, which is meant to be the only thing exposed to the
//! internet (through Tailscale Funnel, say). It needs a bearer token and
//! answers with one sentence or a few, never the history itself.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Timelike, Utc};
use etekcity_scale::WeightUnit;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::history;

const KG_PER_LB: f64 = 0.453_592_37;

/// What the Alexa endpoint needs.
#[derive(Debug, Clone)]
pub struct AlexaConfig {
    /// Address and port to listen on.
    pub listen: SocketAddr,
    /// Secret the skill sends as `Authorization: Bearer ...`.
    pub token: String,
    /// Unit to speak weights in.
    pub unit: WeightUnit,
    /// Goal weight in kg, from `[dashboard]`.
    pub goal_kg: Option<f64>,
}

struct AppState {
    cfg: AlexaConfig,
    readings_path: PathBuf,
}

/// Bind now, so a bad address fails at startup, and serve in the background.
pub async fn start(cfg: AlexaConfig, readings_path: PathBuf) -> Result<JoinHandle<()>> {
    let listener = TcpListener::bind(cfg.listen)
        .await
        .with_context(|| format!("cannot listen on {} for Alexa", cfg.listen))?;
    tracing::info!("Alexa endpoint at http://{}/alexa", listener.local_addr()?);
    let app = router(Arc::new(AppState { cfg, readings_path }));
    Ok(tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("Alexa server stopped: {e}");
        }
    }))
}

fn router(state: Arc<AppState>) -> Router {
    Router::new().route("/alexa", get(answer)).with_state(state)
}

#[derive(Debug, Deserialize)]
struct Question {
    /// `last`, `progress`, `goal`, `body` or `tip`.
    q: String,
    /// For `body`: `body_fat`, `muscle`, `water`, `bmi` or `all`.
    metric: Option<String>,
    /// The listener's UTC offset in minutes, so "this morning" is right.
    utc_offset: Option<i32>,
}

/// Compare without stopping at the first differing byte.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|given| constant_time_eq(given.trim().as_bytes(), token.as_bytes()))
}

fn reply(status: StatusCode, body: Value) -> Response {
    let mut r = (status, body.to_string()).into_response();
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    r
}

async fn answer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<Question>,
) -> Response {
    if !authorized(&headers, &state.cfg.token) {
        tracing::warn!("Alexa endpoint: request without a valid token");
        return reply(StatusCode::UNAUTHORIZED, json!({ "error": "unauthorized" }));
    }
    let readings = match load_counted(&state.readings_path).await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("Alexa endpoint could not read readings: {e:#}");
            return reply(
                StatusCode::OK,
                json!({ "speech": "Sorry, I couldn't read your readings right now." }),
            );
        }
    };
    let offset_secs = q.utc_offset.unwrap_or(0).clamp(-14 * 60, 14 * 60) * 60;
    let offset = FixedOffset::east_opt(offset_secs).unwrap_or(FixedOffset::east_opt(0).unwrap());
    let now = Utc::now().with_timezone(&offset);
    let speaker = Speaker {
        unit: state.cfg.unit,
        goal_kg: state.cfg.goal_kg,
        now,
    };
    let speech = speaker.respond(&q.q, q.metric.as_deref(), &readings);
    reply(StatusCode::OK, json!({ "speech": speech }))
}

/// A counted reading, as the answers need it.
#[derive(Debug, Clone)]
pub struct Point {
    t: DateTime<FixedOffset>,
    kg: f64,
    fields: Map<String, Value>,
}

async fn load_counted(path: &std::path::Path) -> Result<Vec<Point>> {
    let readings = history::load_readings(path).await?;
    let overrides = history::load_overrides(&history::overrides_path(path)).await?;
    Ok(counted_points(readings, &overrides))
}

fn counted_points(readings: Vec<Map<String, Value>>, overrides: &history::Overrides) -> Vec<Point> {
    let mut points: Vec<Point> = readings
        .into_iter()
        .filter(|r| history::is_counted(r, overrides))
        .filter_map(|r| {
            let t = DateTime::parse_from_rfc3339(r.get("timestamp")?.as_str()?).ok()?;
            let kg = r.get("weight_kg")?.as_f64()?;
            Some(Point { t, kg, fields: r })
        })
        .collect();
    points.sort_by_key(|p| p.t);
    points
}

/// Turns readings into sentences.
pub struct Speaker {
    unit: WeightUnit,
    goal_kg: Option<f64>,
    now: DateTime<FixedOffset>,
}

impl Speaker {
    fn respond(&self, q: &str, metric: Option<&str>, p: &[Point]) -> String {
        if p.is_empty() {
            return "I don't have any weigh-ins for you yet. Step on the scale, and ask me again in a minute."
                .into();
        }
        match q {
            "last" => self.last(p),
            "progress" => self.progress(p),
            "goal" => self.goal(p),
            "body" => self.body(p, metric.unwrap_or("all")),
            "tip" => self.tip(p),
            _ => "Sorry, I don't know that one. You can ask about your last weigh-in, your progress, \
                  your goal, your body fat, or ask for a tip."
                .into(),
        }
    }

    fn amount(&self, kg: f64) -> f64 {
        match self.unit {
            WeightUnit::Kg => kg,
            _ => kg / KG_PER_LB,
        }
    }

    /// "178.3 pounds", "11 pounds", "1 pound".
    fn weight(&self, kg: f64) -> String {
        let v = self.amount(kg);
        let n = trim(v.abs());
        let unit = match (self.unit, n.as_str()) {
            (WeightUnit::Kg, "1") => "kilogram",
            (WeightUnit::Kg, _) => "kilograms",
            (_, "1") => "pound",
            _ => "pounds",
        };
        format!("{n} {unit}")
    }

    /// "down 0.8 pounds", "up 2 pounds", "about the same".
    fn change(&self, diff_kg: f64) -> String {
        if self.amount(diff_kg).abs() < 0.05 {
            "about the same".into()
        } else if diff_kg < 0.0 {
            format!("down {}", self.weight(diff_kg))
        } else {
            format!("up {}", self.weight(diff_kg))
        }
    }

    /// "this morning at 8:08 AM", "yesterday at 7:20 AM", "on Sunday", "on December 3rd".
    fn when(&self, t: DateTime<FixedOffset>) -> String {
        let local = t.with_timezone(self.now.offset());
        let days = (self.now.date_naive() - local.date_naive()).num_days();
        let time = clock(local);
        match days {
            0 => {
                let part = match local.hour() {
                    0..=11 => "this morning",
                    12..=16 => "this afternoon",
                    _ => "this evening",
                };
                format!("{part} at {time}")
            }
            1 => format!("yesterday at {time}"),
            2..=6 => format!("on {}", weekday(local.date_naive())),
            _ => format!("on {}", date(local.date_naive(), self.now.year())),
        }
    }

    fn last(&self, p: &[Point]) -> String {
        let last = p.last().unwrap();
        let mut s = format!(
            "Your last weigh-in was {}, {}.",
            self.weight(last.kg),
            self.when(last.t)
        );
        if let Some(prev) = p.len().checked_sub(2).map(|i| &p[i]) {
            let c = self.change(last.kg - prev.kg);
            if c == "about the same" {
                s.push_str(" That's about the same as the one before.");
            } else {
                s.push_str(&format!(" That's {c} from the one before."));
            }
        }
        s
    }

    fn progress(&self, p: &[Point]) -> String {
        let last = p.last().unwrap();
        let avg = average_ending(p, last.t);
        let mut s = format!("Your 7-day average is {}", self.weight(avg));
        match average_ending(p, last.t - Duration::days(7)) {
            a if a.is_finite() && p.first().unwrap().t <= last.t - Duration::days(7) => {
                s.push_str(&format!(", {} from a week ago.", self.change(avg - a)));
            }
            _ => s.push('.'),
        }
        let first = p.first().unwrap();
        if p.len() > 1 {
            s.push_str(&format!(
                " Since your first weigh-in {}, you're {}.",
                self.when(first.t),
                self.change(last.kg - first.kg)
            ));
        }
        if self.goal_kg.is_some() {
            s.push(' ');
            s.push_str(&self.goal(p));
        }
        s
    }

    fn goal(&self, p: &[Point]) -> String {
        let Some(goal) = self.goal_kg else {
            return "You haven't set a goal weight. You can add one in the dashboard settings.".into();
        };
        let last = p.last().unwrap();
        let avg = average_ending(p, last.t);
        let left = avg - goal;
        if self.amount(left).abs() < 0.5 {
            return format!(
                "You're at your goal of {}. Nice work. Keep weighing in to hold it there.",
                self.weight(goal)
            );
        }
        let losing_toward = left > 0.0;
        let mut s = format!(
            "You have {} to go to your goal of {}.",
            self.weight(left.abs()),
            self.weight(goal)
        );
        match pace_kg_per_day(p) {
            Some(rate) if (losing_toward && rate < 0.0) || (!losing_toward && rate > 0.0) => {
                let days = (left / -rate).abs();
                let per_week = self.weight((rate * 7.0).abs());
                if days <= 730.0 {
                    let eta = (self.now + Duration::days(days.round() as i64)).date_naive();
                    s.push_str(&format!(
                        " At your recent pace of about {per_week} a week, you'd get there around {}.",
                        month_part(eta, self.now.year())
                    ));
                } else {
                    s.push_str(&format!(" Your recent pace is about {per_week} a week."));
                }
            }
            Some(rate) if self.amount(rate * 7.0).abs() >= 0.2 => {
                s.push_str(&format!(
                    " Over the last few weeks you've been heading the other way, about {} a week.",
                    self.weight((rate * 7.0).abs())
                ));
            }
            Some(_) => s.push_str(" Your weight has been steady over the last few weeks."),
            None => s.push_str(" After a couple of weeks of weigh-ins I can estimate when you'll get there."),
        }
        s
    }

    fn body(&self, p: &[Point], metric: &str) -> String {
        let last = p.last().unwrap();
        let get = |k: &str| last.fields.get(k).and_then(Value::as_f64);
        let parts: Vec<String> = [
            (
                "body_fat",
                "body fat",
                get("body_fat_percentage").map(|v| format!("{} percent", trim(v))),
            ),
            (
                "muscle",
                "muscle mass",
                get("muscle_mass").map(|v| self.weight(v)),
            ),
            (
                "water",
                "body water",
                get("body_water_percentage").map(|v| format!("{} percent", trim(v))),
            ),
            ("bmi", "BMI", get("body_mass_index").map(trim)),
        ]
        .into_iter()
        .filter(|(key, _, _)| metric == "all" || metric == *key)
        .filter_map(|(_, name, value)| value.map(|v| format!("{name} {v}")))
        .collect();
        if parts.is_empty() {
            return "Your last weigh-in didn't include body composition. Step on the scale barefoot, so it \
                    can measure through your feet."
                .into();
        }
        let list = join_and(&parts);
        let mut s = format!("From your weigh-in {}: {list}.", self.when(last.t));
        let wants_fat = metric == "all" || metric == "body_fat";
        if let (true, Some(now), Some(then)) = (
            wants_fat,
            get("body_fat_percentage"),
            first_metric(p, "body_fat_percentage"),
        ) {
            if (now - then).abs() >= 0.1 {
                let dir = if now < then { "down" } else { "up" };
                s.push_str(&format!(
                    " Body fat is {dir} {} points since you started.",
                    trim((now - then).abs())
                ));
            }
        }
        s
    }

    fn tip(&self, p: &[Point]) -> String {
        let mut personal = Vec::new();
        let last = p.last().unwrap();
        let gap = (self.now.date_naive() - last.t.with_timezone(self.now.offset()).date_naive()).num_days();
        if gap >= 3 {
            personal.push(format!(
                "It's been {gap} days since your last weigh-in. Weighing in at the same time most mornings, \
                 after using the bathroom and before eating, makes your trend much easier to read."
            ));
        }
        if let Some(rate) = pace_kg_per_day(p) {
            let week_lb = rate * 7.0 / KG_PER_LB;
            if week_lb < -2.0 {
                personal.push(format!(
                    "You're losing about {} a week, which is on the fast side. Losing about one to two \
                     pounds a week is generally easier to keep up. Make sure you're eating enough, with \
                     protein at each meal.",
                    self.weight((rate * 7.0).abs())
                ));
            } else if week_lb.abs() < 0.2 && self.goal_kg.is_some_and(|g| last.kg > g + 1.0) {
                personal.push(
                    "Your weight has held steady for a few weeks. Plateaus are normal. Tracking what you eat \
                     for a few days, or adding a daily walk, is often enough to get things moving again."
                        .into(),
                );
            } else if week_lb > 0.3 && self.goal_kg.is_some_and(|g| last.kg > g) {
                personal.push(
                    "Your trend has crept up a little lately. Day-to-day jumps are mostly water, so look \
                     at the weekly average, and check whether extra bites or drinks have slipped back in."
                        .into(),
                );
            } else if week_lb < -0.2 {
                personal.push(format!(
                    "You're down about {} a week lately. That's a steady, sustainable pace. Keep doing what \
                     you're doing.",
                    self.weight((rate * 7.0).abs())
                ));
            }
        }
        let streak = streak_days(p, self.now);
        if streak >= 7 {
            personal.push(format!(
                "You've weighed in {streak} days in a row. People who weigh in regularly tend to keep the \
                 weight off. Nice streak."
            ));
        }
        // Alternate between something about your data and a general tip.
        let slot = (self.now.timestamp() / 60) as usize;
        if !personal.is_empty() && slot % 2 == 0 {
            return personal[(slot / 2) % personal.len()].clone();
        }
        GENERAL_TIPS[(slot / 2) % GENERAL_TIPS.len()].into()
    }
}

const GENERAL_TIPS: &[&str] = &[
    "Your weight can swing two to four pounds from one day to the next, mostly from water and salt. The \
     weekly average is the number to watch.",
    "Protein keeps you full longer and protects your muscle. Build each meal around it, like tofu, tempeh, \
     seitan, lentils, beans or edamame.",
    "Short on sleep? It raises hunger hormones. Aiming for seven or more hours makes cravings easier to \
     manage.",
    "A glass of water before meals can help you feel full sooner, and thirst is easy to mistake for hunger.",
    "A 20 to 30 minute walk most days adds up, and it's easy to keep up for the long run.",
    "Fill half your plate with vegetables. They add volume and fiber for very few calories.",
    "Liquid calories add up fast. Swapping soda, juice or sweet coffee drinks for water or unsweetened \
     drinks is one of the easiest changes.",
    "Eating slowly gives your body time to notice it's full. Try putting your fork down between bites.",
    "Plan for the hard moments. Black coffee, tea or sparkling water can carry you through a hunger wave \
     until your next meal.",
    "Strength training two or three times a week helps you keep muscle while you lose fat.",
];

/// Mean of readings in the 7 days up to and including `end`; NaN if none.
fn average_ending(p: &[Point], end: DateTime<FixedOffset>) -> f64 {
    let from = end - Duration::days(history::WINDOW_DAYS);
    let w: Vec<f64> = p
        .iter()
        .filter(|x| x.t > from && x.t <= end)
        .map(|x| x.kg)
        .collect();
    if w.is_empty() {
        f64::NAN
    } else {
        w.iter().sum::<f64>() / w.len() as f64
    }
}

/// Least-squares slope (kg per day) over the last 28 days of readings, if
/// they span at least 10 days with 5 or more readings.
fn pace_kg_per_day(p: &[Point]) -> Option<f64> {
    let last = p.last()?.t;
    let w: Vec<&Point> = p.iter().filter(|x| x.t >= last - Duration::days(28)).collect();
    if w.len() < 5 || (last - w[0].t) < Duration::days(10) {
        return None;
    }
    let xs: Vec<f64> = w
        .iter()
        .map(|x| (x.t - w[0].t).num_seconds() as f64 / 86_400.0)
        .collect();
    let ys: Vec<f64> = w.iter().map(|x| x.kg).collect();
    let n = xs.len() as f64;
    let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
    let sxx: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
    let sxy: f64 = xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum();
    (sxx > 0.0).then_some(sxy / sxx)
}

/// Consecutive days with a weigh-in, ending today or yesterday.
fn streak_days(p: &[Point], now: DateTime<FixedOffset>) -> i64 {
    let days: std::collections::BTreeSet<NaiveDate> = p
        .iter()
        .map(|x| x.t.with_timezone(now.offset()).date_naive())
        .collect();
    let mut day = now.date_naive();
    if !days.contains(&day) {
        day -= Duration::days(1);
    }
    let mut n = 0;
    while days.contains(&day) {
        n += 1;
        day -= Duration::days(1);
    }
    n
}

fn first_metric(p: &[Point], key: &str) -> Option<f64> {
    p.iter().find_map(|x| x.fields.get(key).and_then(Value::as_f64))
}

/// One decimal, without a trailing ".0".
fn trim(v: f64) -> String {
    let s = format!("{v:.1}");
    s.strip_suffix(".0").map_or(s.clone(), str::to_owned)
}

fn join_and(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

fn clock(t: DateTime<FixedOffset>) -> String {
    let (pm, h) = t.hour12();
    if t.minute() == 0 {
        format!("{h} {}", if pm { "PM" } else { "AM" })
    } else {
        format!("{h}:{:02} {}", t.minute(), if pm { "PM" } else { "AM" })
    }
}

fn weekday(d: NaiveDate) -> &'static str {
    [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ][d.weekday().num_days_from_monday() as usize]
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// "December 3rd", or "December 3rd, 2025" in another year.
fn date(d: NaiveDate, this_year: i32) -> String {
    let base = format!("{} {}", MONTHS[d.month0() as usize], ordinal(d.day()));
    if d.year() == this_year {
        base
    } else {
        format!("{base}, {}", d.year())
    }
}

/// "early April", "mid April", "late April" (with the year if not this one).
fn month_part(d: NaiveDate, this_year: i32) -> String {
    let part = match d.day() {
        1..=10 => "early",
        11..=20 => "mid",
        _ => "late",
    };
    let month = MONTHS[d.month0() as usize];
    if d.year() == this_year {
        format!("{part} {month}")
    } else {
        format!("{part} {month} {}", d.year())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(ts: &str, lb: f64, extra: Value) -> Point {
        let mut fields = extra.as_object().cloned().unwrap_or_default();
        fields.insert("timestamp".into(), json!(ts));
        Point {
            t: DateTime::parse_from_rfc3339(ts).unwrap(),
            kg: lb * KG_PER_LB,
            fields,
        }
    }

    fn speaker(now: &str, goal_lb: Option<f64>) -> Speaker {
        Speaker {
            unit: WeightUnit::Lb,
            goal_kg: goal_lb.map(|g| g * KG_PER_LB),
            now: DateTime::parse_from_rfc3339(now).unwrap(),
        }
    }

    /// Daily readings losing 1 lb a week, ending on `last`.
    fn steady(days: i64, start_lb: f64) -> Vec<Point> {
        let start = DateTime::parse_from_rfc3339("2027-01-01T08:00:00-05:00").unwrap();
        (0..days)
            .map(|d| {
                let t = start + Duration::days(d);
                pt(&t.to_rfc3339(), start_lb - d as f64 / 7.0, json!({}))
            })
            .collect()
    }

    #[test]
    fn last_weigh_in() {
        let p = [
            pt("2027-01-04T07:20:00-05:00", 179.1, json!({})),
            pt("2027-01-05T08:08:00-05:00", 178.3, json!({})),
        ];
        let s = speaker("2027-01-05T09:00:00-05:00", None);
        assert_eq!(
            s.respond("last", None, &p),
            "Your last weigh-in was 178.3 pounds, this morning at 8:08 AM. That's down 0.8 pounds from the one before."
        );
        let s = speaker("2027-01-06T09:00:00-05:00", None);
        assert!(s.respond("last", None, &p).contains("yesterday at 8:08 AM"));
        let s = speaker("2027-01-09T09:00:00-05:00", None);
        assert!(s.respond("last", None, &p).contains("on Tuesday"));
        let s = speaker("2027-02-09T09:00:00-05:00", None);
        assert!(s.respond("last", None, &p).contains("on January 5th"));
    }

    #[test]
    fn time_of_day_uses_the_listeners_offset() {
        // 02:30 UTC is the previous evening in New York.
        let p = [pt("2027-01-05T02:30:00+00:00", 180.0, json!({}))];
        let s = speaker("2027-01-04T23:00:00-05:00", None);
        assert!(
            s.respond("last", None, &p).contains("this evening at 9:30 PM"),
            "{}",
            s.respond("last", None, &p)
        );
    }

    #[test]
    fn no_readings() {
        let s = speaker("2027-01-05T09:00:00-05:00", Some(160.0));
        assert!(
            s.respond("progress", None, &[])
                .starts_with("I don't have any weigh-ins")
        );
    }

    #[test]
    fn goal_with_pace_and_date() {
        let p = steady(28, 180.0);
        let s = speaker("2027-01-28T09:00:00-05:00", Some(160.0));
        let g = s.respond("goal", None, &p);
        assert!(
            g.starts_with("You have 16.6 pounds to go to your goal of 160 pounds."),
            "{g}"
        );
        assert!(g.contains("about 1 pound a week"), "{g}");
        // 16.6 weeks after Jan 28 is about May 23.
        assert!(g.contains("around late May"), "{g}");
    }

    #[test]
    fn goal_without_enough_history() {
        let p = steady(4, 180.0);
        let s = speaker("2027-01-04T09:00:00-05:00", Some(160.0));
        assert!(s.respond("goal", None, &p).contains("After a couple of weeks"));
        let s = speaker("2027-01-04T09:00:00-05:00", None);
        assert!(s.respond("goal", None, &p).starts_with("You haven't set a goal"));
    }

    #[test]
    fn progress() {
        let p = steady(28, 180.0);
        let s = speaker("2027-01-28T09:00:00-05:00", Some(160.0));
        let g = s.respond("progress", None, &p);
        assert!(
            g.starts_with("Your 7-day average is 176.6 pounds, down 1 pound from a week ago."),
            "{g}"
        );
        assert!(
            g.contains("Since your first weigh-in on January 1st, you're down 3.9 pounds."),
            "{g}"
        );
        assert!(g.contains("to go to your goal"), "{g}");
    }

    #[test]
    fn body_composition() {
        let p = [
            pt(
                "2027-01-01T08:00:00-05:00",
                180.0,
                json!({"body_fat_percentage": 24.0}),
            ),
            pt(
                "2027-01-05T08:00:00-05:00",
                178.0,
                json!({"body_fat_percentage": 23.4, "muscle_mass": 59.0, "body_water_percentage": 55.5, "body_mass_index": 24.9}),
            ),
        ];
        let s = speaker("2027-01-05T09:00:00-05:00", None);
        assert_eq!(
            s.respond("body", Some("all"), &p),
            "From your weigh-in this morning at 8 AM: body fat 23.4 percent, muscle mass 130.1 pounds, \
             body water 55.5 percent, and BMI 24.9. Body fat is down 0.6 points since you started."
        );
        assert_eq!(
            s.respond("body", Some("bmi"), &p),
            "From your weigh-in this morning at 8 AM: BMI 24.9."
        );
        let bare = [pt("2027-01-05T08:00:00-05:00", 178.0, json!({}))];
        assert!(s.respond("body", None, &bare).contains("barefoot"));
    }

    #[test]
    fn tips() {
        // Weighed in yesterday and 27 days before: a 28-day streak.
        let p = steady(28, 180.0);
        let mut seen = std::collections::BTreeSet::new();
        for minute in 0..40 {
            let now = DateTime::parse_from_rfc3339("2027-01-29T09:00:00-05:00").unwrap()
                + Duration::minutes(minute);
            let s = Speaker {
                unit: WeightUnit::Lb,
                goal_kg: Some(160.0 * KG_PER_LB),
                now,
            };
            seen.insert(s.respond("tip", None, &p));
        }
        assert!(
            seen.iter().any(|t| t.contains("steady, sustainable pace")),
            "{seen:?}"
        );
        assert!(seen.iter().any(|t| t.contains("days in a row")), "{seen:?}");
        assert!(seen.iter().any(|t| GENERAL_TIPS.contains(&t.as_str())));
        // A long gap gets mentioned.
        let s = speaker("2027-02-10T09:00:00-05:00", Some(160.0));
        let tips: Vec<String> = (0..4)
            .map(|m| {
                Speaker {
                    now: s.now + Duration::minutes(m * 2),
                    ..speaker("2027-02-10T09:00:00-05:00", Some(160.0))
                }
                .respond("tip", None, &p)
            })
            .collect();
        assert!(
            tips.iter().any(|t| t.contains("days since your last weigh-in")),
            "{tips:?}"
        );
    }

    #[test]
    fn auth() {
        let mut h = HeaderMap::new();
        assert!(!authorized(&h, "secret"));
        h.insert(header::AUTHORIZATION, "Bearer nope".parse().unwrap());
        assert!(!authorized(&h, "secret"));
        h.insert(header::AUTHORIZATION, "Bearer secret".parse().unwrap());
        assert!(authorized(&h, "secret"));
        h.insert(header::AUTHORIZATION, "secret".parse().unwrap());
        assert!(!authorized(&h, "secret"));
    }

    #[test]
    fn small_words() {
        assert_eq!(ordinal(1), "1st");
        assert_eq!(ordinal(12), "12th");
        assert_eq!(ordinal(22), "22nd");
        assert_eq!(ordinal(23), "23rd");
        assert_eq!(trim(11.04), "11");
        assert_eq!(join_and(&["a".into(), "b".into()]), "a, and b");
        assert_eq!(
            clock(DateTime::parse_from_rfc3339("2027-01-01T00:05:00+00:00").unwrap()),
            "12:05 AM"
        );
    }
}
