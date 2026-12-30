//! 天气：灵动岛已填城市且正在显示天气摘要或预报时才联网。数据来自 Open-Meteo，只发送城市名和它的经纬度。
use crate::gfx::{rgba, Gfx, C, R};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Now { pub temp: i32, pub code: u32, pub day: bool }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error { City, Offline }
#[derive(Debug, PartialEq)]
struct Day { today: bool, date: String, weekday: usize, code: u32, low: i32, high: i32 }
#[derive(Debug, PartialEq)]
struct Forecast { now: Now, feels: Option<i32>, days: Vec<Day> }
type Report = Result<Option<Arc<Forecast>>, Error>;
struct State { city: String, spot: Option<(f64, f64)>, now: Report, next: Instant }
static S: Mutex<Option<State>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

/// 取当前天气；到时间了就在后台更新：成功后半小时一次，失败两分钟后再试
fn get(city: &str) -> Report {
    let city = city.trim();
    if city.is_empty() { return Ok(None); }
    let mut s = S.lock().unwrap();
    if s.as_ref().is_none_or(|s| s.city != city) { *s = Some(State { city: city.into(), spot: None, now: Ok(None), next: Instant::now() }); }
    let st = s.as_mut().unwrap();
    if Instant::now() >= st.next && !BUSY.swap(true, SeqCst) {
        st.next = Instant::now() + Duration::from_secs(120);
        let (city, spot) = (st.city.clone(), st.spot);
        let ok = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
            let r = fetch(&city, spot);
            if let Some(st) = S.lock().unwrap().as_mut().filter(|s| s.city == city) {
                match r {
                    Ok((spot, now)) => (st.spot, st.now, st.next) = (Some(spot), Ok(Some(Arc::new(now))), Instant::now() + Duration::from_secs(1800)),
                    Err(e) if !matches!(st.now, Ok(Some(_))) => st.now = Err(e),
                    Err(_) => {} // 网络短暂不可用时保留上次天气
                }
            }
            BUSY.store(false, SeqCst);
        }).is_ok();
        if !ok {
            BUSY.store(false, SeqCst);
            if !matches!(st.now, Ok(Some(_))) { st.now = Err(Error::Offline); }
        }
    }
    st.now.clone()
}

fn locate(city: &str, mut search: impl FnMut(&str) -> Option<String>) -> Result<(f64, f64), Error> {
    // 先尊重原名。Open-Meteo 的城市名常不含「市」，没有匹配时才试简称。
    let short = city.strip_suffix('市').map(str::trim_end).filter(|s| s.chars().count() >= 2);
    for name in std::iter::once(city).chain(short) {
        let j: serde_json::Value = serde_json::from_str(&search(name).ok_or(Error::Offline)?).map_err(|_| Error::Offline)?;
        if !j.is_object() || j.get("error").is_some() { return Err(Error::Offline); }
        if let Some(r) = j["results"].get(0) {
            return Ok((r["latitude"].as_f64().ok_or(Error::Offline)?, r["longitude"].as_f64().ok_or(Error::Offline)?));
        }
    }
    Err(Error::City)
}

fn fetch(city: &str, spot: Option<(f64, f64)>) -> Result<((f64, f64), Forecast), Error> {
    let spot = match spot {
        Some(s) => s,
        None => locate(city, |name| crate::net::text(&format!("https://geocoding-api.open-meteo.com/v1/search?count=1&language=zh&name={}", crate::media::enc(name)), 1 << 20, 10, &[]))?,
    };
    let j = crate::net::text(&format!("https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&current=temperature_2m,apparent_temperature,weather_code,is_day&daily=weather_code,temperature_2m_min,temperature_2m_max&timezone=auto&forecast_days=4", spot.0, spot.1), 1 << 20, 10, &[]).ok_or(Error::Offline)?;
    Ok((spot, parse(&j).ok_or(Error::Offline)?))
}
fn parse(j: &str) -> Option<Forecast> {
    let doc: Value = serde_json::from_str(j).ok()?;
    let (c, d) = (&doc["current"], &doc["daily"]);
    let degrees = |v: &Value| v.as_f64().map(|t| t.round() as i32);
    let code = |v: &Value| v.as_u64().filter(|&n| n <= 99).map(|n| n as u32);
    let now = Now { temp: degrees(&c["temperature_2m"])?, code: code(&c["weather_code"])?,
        day: c["is_day"].as_u64()? == 1 };
    // 用城市当地日期计算星期。逐日按相同下标取值，某天缺数不影响其余天或实况。
    let days = (0..4).filter_map(|i: usize| {
        let date = d["time"][i].as_str()?;
        let mut parts = date.split('-');
        let (y,m,day) = (parts.next()?.parse::<i32>().ok()?, parts.next()?.parse::<i32>().ok()?, parts.next()?.parse::<i32>().ok()?);
        if !(1900..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=crate::popup::days(y,m)).contains(&day) || parts.next().is_some() { return None; }
        Some(Day { today: i == 0, date: date.into(), weekday: crate::popup::weekday(y,m,day) as usize,
            code: code(&d["weather_code"][i])?, low: degrees(&d["temperature_2m_min"][i])?, high: degrees(&d["temperature_2m_max"][i])? })
    }).collect();
    Some(Forecast { now, feels: degrees(&c["apparent_temperature"]), days })
}

fn report(city: &str) -> Result<Arc<Forecast>, &'static str> {
    match get(city) {
        Ok(Some(w)) => Ok(w),
        Ok(None) if city.trim().is_empty() => Err(t!("island.city")),
        Ok(None) => Err(t!("island.weather.wait")),
        Err(Error::City) => Err(t!("island.weather.city")),
        Err(Error::Offline) => Err(t!("island.weather.offline")),
    }
}

pub fn summary(city: &str) -> String {
    match report(city) {
        Ok(w) => format!("{}° {}", w.now.temp, name(w.now.code)),
        Err(msg) => msg.into(),
    }
}

pub fn details(city: &str) -> Value {
    let city = city.trim();
    match report(city) {
        Ok(w) => project(city, &w),
        Err(msg) => json!({"city":city,"message":msg}),
    }
}

fn project(city: &str, w: &Forecast) -> Value {
    let days = w.days.iter().map(|d| json!({
        "date":d.date,"today":d.today,"weekday":crate::lang::tr(crate::bar::WEEK[d.weekday]),
        "code":d.code,"name":name(d.code),"low":d.low,"high":d.high
    })).collect::<Vec<_>>();
    json!({"city":city,"temp":w.now.temp,"code":w.now.code,"name":name(w.now.code),
        "day":w.now.day,"feels":w.feels,"days":days})
}

/// 用固定数据验证天气页，不向天气服务发请求。
#[cfg(feature = "shot")]
pub fn sample(city: &str) {
    let forecast = parse(r#"{"current":{"temperature_2m":7,"apparent_temperature":6,"weather_code":3,"is_day":1},
        "daily":{"time":["2026-12-30","2026-12-31","2027-01-01","2027-01-02"],
        "temperature_2m_min":[3,2,-4,-2],"temperature_2m_max":[11,12,4,7],"weather_code":[3,2,71,0]}}"#).unwrap();
    *S.lock().unwrap() = Some(State { city: city.trim().into(), spot: None, now: Ok(Some(Arc::new(forecast))), next: Instant::now() + Duration::from_secs(1800) });
}

/// 国际通用的天气代码 → 名称
pub fn name(code: u32) -> &'static str {
    match code { 0 => t!("weather.clear"), 1 | 2 => t!("weather.cloudy"), 3 => t!("weather.overcast"), 45 | 48 => t!("weather.fog"), 51..=57 => t!("weather.drizzle"), 61 | 80 => t!("weather.rain.light"), 63 | 66 | 81 => t!("weather.rain"), 65 | 67 | 82 => t!("weather.rain.heavy"), 71 | 85 => t!("weather.snow.light"), 73 | 77 => t!("weather.snow"), 75 | 86 => t!("weather.snow.heavy"), 95.. => t!("weather.storm"), _ => t!("weather.cloudy") }
}
/// 小图标，画在边长约 16 的方框里；ink 是云的颜色
pub fn icon(g: &Gfx, q: R, n: &Now, ink: C) {
    let k = q.w / 16.0;
    let p = |x: f32, y: f32| (q.x + x * k, q.y + y * k);
    let dot = |x: f32, y: f32, r: f32, c: C| { let (x, y) = p(x, y); g.circle(x, y, r * k, c); };
    let light = if n.day { rgba(0xFFC93C, 1.0) } else { if ink.r < 0.5 { rgba(0x5B6BD6, 1.0) } else { rgba(0xC9D0FF, 1.0) } };
    if n.code == 0 {
        dot(8.0, 8.0, if n.day { 3.6 } else { 5.0 }, light);
        if n.day { for i in 0..8 { let a = i as f32 * std::f32::consts::FRAC_PI_4; dot(8.0 + 6.2 * a.cos(), 8.0 + 6.2 * a.sin(), 0.95, light); } } else { dot(9.6, 6.4, 1.1, C { a: 0.45, ..ink }); dot(6.2, 9.6, 0.8, C { a: 0.45, ..ink }); }
        return;
    }
    if matches!(n.code, 1 | 2) { dot(11.0, 5.0, 3.2, light); }
    let up = if n.code <= 3 { 0.0 } else { -2.0 };
    for (x, y, r) in [(5.0, 10.0, 3.0), (8.4, 8.0, 3.8), (11.6, 10.2, 2.8)] { dot(x, y + up, r, ink); }
    let (x, y) = p(4.6, 9.6 + up);
    g.fill(R::new(x, y, 7.4 * k, 3.4 * k), 1.6 * k, ink);
    let bar = |x: f32, h: f32, c: C| { let (x, y) = p(x, 12.4); g.fill(R::new(x, y, 1.3 * k, h * k), 0.6 * k, c); };
    match n.code {
        45 | 48 => for (i, y) in [12.6, 14.8].into_iter().enumerate() { let (x, y) = p(3.0 + i as f32, y); g.fill(R::new(x, y, 9.0 * k, 1.1 * k), 0.5 * k, ink); },
        71..=77 | 85 | 86 => for x in [5.0, 8.2, 11.4] { dot(x, 13.8, 0.95, rgba(0x9FD8FF, 1.0)); },
        95.. => { bar(7.6, 3.4, rgba(0xFFC93C, 1.0)); bar(4.6, 2.4, rgba(0x5AB8FF, 1.0)); bar(10.8, 2.4, rgba(0x5AB8FF, 1.0)); }
        51.. => for x in [4.6, 7.7, 10.8] { bar(x, 2.8, rgba(0x5AB8FF, 1.0)); },
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn city_suffix_is_only_a_fallback() {
        let hit = r#"{"results":[{"latitude":30.58,"longitude":114.27}]}"#;
        let mut names = vec![];
        assert_eq!(locate("武汉市", |name| {
            names.push(name.to_owned());
            Some(if name == "武汉" { hit } else { "{}" }.into())
        }), Ok((30.58, 114.27)));
        assert_eq!(names, ["武汉市", "武汉"]);
        assert!(locate("武汉市", |name| { assert_eq!(name, "武汉市"); Some(hit.into()) }).is_ok());
        assert_eq!(locate("沙市", |name| { assert_eq!(name, "沙市"); Some("{}".into()) }), Err(Error::City));
        assert_eq!(locate("武汉市", |name| { assert_eq!(name, "武汉市"); None }), Err(Error::Offline));
    }
    #[test]
    fn reply() {
        // 取自真实返回
        let j = r#"{"latitude":39.89455,"longitude":116.35983,"current_units":{"time":"iso8601","temperature_2m":"°C","weather_code":"wmo code","is_day":""},"current":{"time":"2026-12-24T10:00","interval":900,"temperature_2m":-1.6,"weather_code":3,"is_day":0}}"#;
        assert_eq!(parse(j).unwrap().now, Now { temp: -2, code: 3, day: false });
        assert_eq!(details("  ")["message"], t!("island.city"));
        let j = r#"{"current":{"temperature_2m":-1.6,"apparent_temperature":-3.9,"weather_code":3,"is_day":0},
            "daily":{"time":["2026-12-31","2027-01-01","2027-01-02","2027-02-30"],
            "temperature_2m_min":[-5.7,null,-4,2],"temperature_2m_max":[0,1,3.8,8],"weather_code":[0,63,71,3]}}"#;
        let v = project("武汉", &parse(j).unwrap());
        assert_eq!(v["feels"], -4);
        assert_eq!(v["days"].as_array().unwrap().len(), 2);
        assert_eq!(v["days"][0]["low"], -6);
        assert_eq!(v["days"][1]["high"], 4);
        assert_eq!(v["days"][1]["weekday"], "周六");
        assert_eq!(parse("{}"), None);
        assert_eq!((name(0), name(63), name(75), name(99)), ("晴", "中雨", "大雪", "雷雨"));
    }
}
