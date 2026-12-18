//! Shared pieces of routines (routines.rs): 5-field cron expressions evaluated in a
//! timezone, plain-words descriptions of them, HMAC-SHA256 webhook signatures, and the
//! reader for the pre-routine `automation.json` (schedules and webhooks), which is migrated
//! into routines on first start.
//!
//! Cron: minute hour day-of-month month day-of-week; `*`, lists, ranges and `/steps`;
//! day-of-week 0-7 with 0 and 7 = Sunday. When both day fields are restricted, either one
//! matching is enough (standard cron).
use std::path::Path;

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// The timezone routines use unless they name one.
pub const DEFAULT_TZ: &str = "America/Chicago";

#[derive(Debug, Clone, PartialEq)]
pub struct Cron {
    minute: [bool; 60],
    hour: [bool; 24],
    dom: [bool; 32],
    month: [bool; 13],
    dow: [bool; 7],
    dom_any: bool,
    dow_any: bool,
}

fn field(spec: &str, lo: u32, hi: u32, out: &mut [bool]) -> Result<bool, String> {
    let any = spec == "*";
    for part in spec.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().map_err(|_| format!("bad step in {part:?}"))?),
            None => (part, 1),
        };
        if step == 0 {
            return Err(format!("step 0 in {part:?}"));
        }
        let (a, b) = if range == "*" {
            (lo, hi)
        } else if let Some((a, b)) = range.split_once('-') {
            (a.parse().map_err(|_| format!("bad number in {part:?}"))?, b.parse().map_err(|_| format!("bad number in {part:?}"))?)
        } else {
            let v: u32 = range.parse().map_err(|_| format!("bad number in {part:?}"))?;
            (v, if part.contains('/') { hi } else { v })
        };
        if a < lo || b > hi || a > b {
            return Err(format!("{part:?} is outside {lo}-{hi}"));
        }
        let mut v = a;
        while v <= b {
            out[v as usize] = true;
            v += step;
        }
    }
    Ok(any)
}

/// A routine's timezone: an IANA name, or the console machine's local time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Zone {
    Local,
    Tz(chrono_tz::Tz),
}

impl Zone {
    /// "" means the default (America/Chicago); "local" means the machine's own zone.
    pub fn parse(s: &str) -> Result<Zone, String> {
        let s = s.trim();
        if s.is_empty() {
            return Ok(Zone::Tz(DEFAULT_TZ.parse().unwrap()));
        }
        if s.eq_ignore_ascii_case("local") {
            return Ok(Zone::Local);
        }
        s.parse::<chrono_tz::Tz>().map(Zone::Tz).map_err(|_| format!("unknown timezone {s:?} (use an IANA name like America/Chicago, or \"local\")"))
    }

    /// (month, day, weekday from Sunday, hour, minute) of a UTC instant in this zone.
    fn parts(&self, t: DateTime<Utc>) -> (u32, u32, u32, u32, u32) {
        fn p<T: Datelike + Timelike>(d: T) -> (u32, u32, u32, u32, u32) {
            (d.month(), d.day(), d.weekday().num_days_from_sunday(), d.hour(), d.minute())
        }
        match self {
            Zone::Local => p(t.with_timezone(&Local)),
            Zone::Tz(z) => p(t.with_timezone(z)),
        }
    }

    /// A wall-clock time in this zone (the earliest instant, at a DST change).
    pub fn at(&self, y: i32, mo: u32, d: u32, h: u32, mi: u32) -> Option<u64> {
        let naive = chrono::NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(h, mi, 0)?;
        let ms = match self {
            Zone::Local => Local.from_local_datetime(&naive).earliest()?.timestamp_millis(),
            Zone::Tz(z) => z.from_local_datetime(&naive).earliest()?.timestamp_millis(),
        };
        Some(ms.max(0) as u64)
    }

    /// "8:00 AM" for an instant in this zone.
    pub fn clock(&self, ms: u64) -> String {
        let t = Utc.timestamp_millis_opt(ms as i64).single().unwrap_or_default();
        let f = "%-I:%M %p";
        match self {
            Zone::Local => t.with_timezone(&Local).format(f).to_string(),
            Zone::Tz(z) => t.with_timezone(z).format(f).to_string(),
        }
    }

    /// "Tue Dec 8, 8:00 AM" for an instant in this zone.
    pub fn show(&self, ms: u64) -> String {
        let t = Utc.timestamp_millis_opt(ms as i64).single().unwrap_or_default();
        let f = "%a %b %-d, %-I:%M %p";
        match self {
            Zone::Local => t.with_timezone(&Local).format(f).to_string(),
            Zone::Tz(z) => t.with_timezone(z).format(f).to_string(),
        }
    }
}

impl Cron {
    pub fn parse(s: &str) -> Result<Cron, String> {
        let f: Vec<&str> = s.split_whitespace().collect();
        if f.len() != 5 {
            return Err("a schedule needs 5 fields: minute hour day-of-month month day-of-week".into());
        }
        let mut c = Cron { minute: [false; 60], hour: [false; 24], dom: [false; 32], month: [false; 13], dow: [false; 7], dom_any: false, dow_any: false };
        field(f[0], 0, 59, &mut c.minute)?;
        field(f[1], 0, 23, &mut c.hour)?;
        c.dom_any = field(f[2], 1, 31, &mut c.dom)?;
        field(f[3], 1, 12, &mut c.month)?;
        let mut dow = [false; 8];
        c.dow_any = field(f[4], 0, 7, &mut dow)?;
        for (i, on) in dow.iter().enumerate() {
            if *on {
                c.dow[i % 7] = true;
            }
        }
        Ok(c)
    }

    fn day_matches(&self, month: u32, day: u32, dow: u32) -> bool {
        if !self.month[month as usize] {
            return false;
        }
        let dom = self.dom[day as usize];
        let dow = self.dow[dow as usize];
        match (self.dom_any, self.dow_any) {
            (true, true) => true,
            (true, false) => dow,
            (false, true) => dom,
            (false, false) => dom || dow,
        }
    }

    /// The first matching minute strictly after `after_ms`, read on the clock of `zone`
    /// (within the next ~4 years). Steps through UTC instants, so DST changes neither stall
    /// it nor fire a minute twice.
    pub fn next_in(&self, zone: &Zone, after_ms: u64) -> Option<u64> {
        let start = Utc.timestamp_millis_opt(after_ms as i64).single()?;
        let mut c = start.with_second(0)?.with_nanosecond(0)? + chrono::Duration::minutes(1);
        let limit = start + chrono::Duration::days(366 * 4);
        while c < limit {
            let (mo, d, w, h, mi) = zone.parts(c);
            if !self.day_matches(mo, d, w) {
                c += chrono::Duration::minutes((24 * 60 - (h * 60 + mi)) as i64);
                continue;
            }
            if !self.hour[h as usize] {
                c += chrono::Duration::minutes((60 - mi) as i64);
                continue;
            }
            if self.minute[mi as usize] {
                return Some(c.timestamp_millis() as u64);
            }
            c += chrono::Duration::minutes(1);
        }
        None
    }
}

/// "8:00 AM", "5:30 PM".
fn clock(h: u32, m: u32) -> String {
    let h12 = if h % 12 == 0 { 12 } else { h % 12 };
    format!("{h12}:{m:02} {}", if h < 12 { "AM" } else { "PM" })
}

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// A cron expression in plain words: "every weekday at 8:00 AM", "every 10 minutes".
/// Unusual expressions come back as "cron <expr>".
pub fn describe_cron(expr: &str) -> String {
    let f: Vec<&str> = expr.split_whitespace().collect();
    let raw = format!("cron {expr}");
    if f.len() != 5 || Cron::parse(expr).is_err() {
        return raw;
    }
    let (mi, h, dom, mo, dow) = (f[0], f[1], f[2], f[3], f[4]);
    let num = |s: &str| s.parse::<u32>().ok();
    let nums = |s: &str| s.split(',').map(|x| x.parse::<u32>().ok()).collect::<Option<Vec<u32>>>();
    if mo != "*" {
        return raw;
    }
    // sub-daily
    if dom == "*" && dow == "*" {
        if h == "*" {
            if mi == "*" {
                return "every minute".into();
            }
            if let Some(n) = mi.strip_prefix("*/").and_then(num) {
                return if n == 1 { "every minute".into() } else { format!("every {n} minutes") };
            }
            if let Some(m) = num(mi) {
                return format!("every hour at :{m:02}");
            }
            return raw;
        }
        if let (Some(n), Some(m)) = (h.strip_prefix("*/").and_then(num), num(mi)) {
            return if n == 1 { format!("every hour at :{m:02}") } else { format!("every {n} hours at :{m:02}") };
        }
    }
    let (Some(m), Some(hours)) = (num(mi), nums(h)) else { return raw };
    let times = hours.iter().map(|x| clock(*x, m)).collect::<Vec<_>>().join(" and ");
    if dom == "*" {
        let days = match dow {
            "*" => "every day".to_string(),
            "1-5" | "MON-FRI" => "every weekday".to_string(),
            "0,6" | "6,0" | "6-7" | "6,7" => "every weekend day".to_string(),
            d => match d.split(',').map(|x| x.parse::<usize>().ok().map(|i| DAYS[i % 7])).collect::<Option<Vec<_>>>() {
                Some(names) if names.len() == 1 => format!("every {}", names[0]),
                Some(names) => format!("every {}", names.iter().map(|n| &n[..3]).collect::<Vec<_>>().join(", ")),
                None => return raw,
            },
        };
        return format!("{days} at {times}");
    }
    if dow == "*" {
        if let Some(d) = num(dom) {
            let suffix = match d {
                1 | 21 | 31 => "st",
                2 | 22 => "nd",
                3 | 23 => "rd",
                _ => "th",
            };
            return format!("on the {d}{suffix} of every month at {times}");
        }
    }
    raw
}

pub fn now_ms() -> u64 {
    Utc::now().timestamp_millis().max(0) as u64
}

/// Hex of `bytes` random bytes from the operating system's secure source.
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::getrandom(&mut buf).expect("OS random source");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- the pre-routine automation.json, read once for the migration ----

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LegacySchedule {
    pub id: String,
    pub node: String,
    pub cron: String,
    pub prompt: String,
    pub enabled: bool,
    #[serde(default)]
    pub last_run: Option<u64>,
    #[serde(default)]
    pub created: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LegacyHook {
    pub id: String,
    pub node: String,
    pub name: String,
    #[serde(default)]
    pub prompt: String,
    pub enabled: bool,
    #[serde(default)]
    pub last_fired: Option<u64>,
    #[serde(default)]
    pub created: u64,
}

#[derive(Deserialize, Default)]
pub struct Legacy {
    #[serde(default)]
    pub schedules: Vec<LegacySchedule>,
    #[serde(default)]
    pub hooks: Vec<LegacyHook>,
}

/// The old schedules and webhooks, if `automation.json` is still there.
pub fn load_legacy(state_dir: &Path) -> Option<Legacy> {
    let text = std::fs::read_to_string(state_dir.join("automation.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// HMAC-SHA256 signature check, `sha256=<hex>` (the prefix is optional), constant time.
pub fn verify(secret: &[u8], body: &[u8], signature: &str) -> bool {
    let hex = signature.trim().strip_prefix("sha256=").unwrap_or(signature.trim());
    let Some(want) = decode_hex(hex) else { return false };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret) else { return false };
    mac.update(body);
    mac.verify_slice(&want).is_ok()
}

pub fn sign(secret: &[u8], body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac key");
    mac.update(body);
    let bytes = mac.finalize().into_bytes();
    format!("sha256={}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// Constant-time equality, for a secret sent as a header.
pub fn same_secret(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> u64 {
        Zone::Tz(chrono_tz::UTC).at(y, mo, d, h, mi).unwrap()
    }

    #[test]
    fn cron_next_runs() {
        let z = Zone::Tz(chrono_tz::UTC);
        let t = utc(2026, 11, 30, 15, 7) + 30_000; // a Monday, 15:07:30
        let n = |c: &str| Cron::parse(c).unwrap().next_in(&z, t).unwrap();
        assert_eq!(n("* * * * *"), utc(2026, 11, 30, 15, 8));
        assert_eq!(n("*/15 * * * *"), utc(2026, 11, 30, 15, 15));
        assert_eq!(n("0 9 * * *"), utc(2026, 12, 1, 9, 0));
        assert_eq!(n("30 8 * * 1-5"), utc(2026, 12, 1, 8, 30));
        assert_eq!(n("0 10 * * 0"), utc(2026, 12, 6, 10, 0)); // Sunday
        assert_eq!(n("0 10 * * 7"), utc(2026, 12, 6, 10, 0)); // 7 = Sunday
        assert_eq!(n("0 0 1 1 *"), utc(2027, 1, 1, 0, 0));
        assert_eq!(n("0 12 15 * 6"), utc(2026, 12, 5, 12, 0)); // dom or dow: Sat 5th first
        assert_eq!(n("5,10 16 * * *"), utc(2026, 11, 30, 16, 5));
        for bad in ["* * * *", "60 * * * *", "* 24 * * *", "*/0 * * * *", "a * * * *", "5-1 * * * *"] {
            assert!(Cron::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn cron_in_a_timezone_and_across_dst() {
        let chicago = Zone::parse("").unwrap();
        assert_eq!(chicago, Zone::Tz(chrono_tz::America::Chicago));
        assert!(Zone::parse("Mars/Olympus").is_err());
        // 8 AM in Chicago is 14:00 UTC in winter (CST) and 13:00 UTC in summer (CDT)
        let c = Cron::parse("0 8 * * 1-5").unwrap();
        assert_eq!(c.next_in(&chicago, utc(2026, 12, 7, 0, 0)), Some(utc(2026, 12, 7, 14, 0)));
        assert_eq!(c.next_in(&chicago, utc(2026, 7, 6, 0, 0)), Some(utc(2026, 7, 6, 13, 0)));
        // spring forward (Mar 8 2026, 2:00 -> 3:00 local): 2:30 does not exist that day
        let c = Cron::parse("30 2 * * *").unwrap();
        let after = utc(2026, 3, 8, 6, 0); // 0:00 CST
        assert_eq!(c.next_in(&chicago, after), Some(utc(2026, 3, 9, 7, 30)), "skips the missing time");
        // fall back (Nov 1 2026): every-10-minutes keeps stepping through the repeated hour
        let c = Cron::parse("*/10 * * * *").unwrap();
        let t0 = utc(2026, 11, 1, 6, 55);
        let a = c.next_in(&chicago, t0).unwrap();
        let b = c.next_in(&chicago, a).unwrap();
        assert_eq!((a, b), (utc(2026, 11, 1, 7, 0), utc(2026, 11, 1, 7, 10)));
        assert_eq!(chicago.show(utc(2026, 12, 8, 14, 0)), "Tue Dec 8, 8:00 AM");
    }

    #[test]
    fn plain_words() {
        for (c, want) in [
            ("* * * * *", "every minute"),
            ("*/10 * * * *", "every 10 minutes"),
            ("15 * * * *", "every hour at :15"),
            ("0 */2 * * *", "every 2 hours at :00"),
            ("0 8 * * *", "every day at 8:00 AM"),
            ("0 8 * * 1-5", "every weekday at 8:00 AM"),
            ("30 17 * * 5", "every Friday at 5:30 PM"),
            ("0 9 * * 1,3", "every Mon, Wed at 9:00 AM"),
            ("0 9,17 * * *", "every day at 9:00 AM and 5:00 PM"),
            ("0 0 1 * *", "on the 1st of every month at 12:00 AM"),
            ("0 0 1 1 *", "cron 0 0 1 1 *"),
            ("bogus", "cron bogus"),
        ] {
            assert_eq!(describe_cron(c), want, "{c}");
        }
    }

    #[test]
    fn signatures() {
        // RFC 4231 test case 2
        let sig = sign(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(sig, "sha256=5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        assert!(verify(b"Jefe", b"what do ya want for nothing?", &sig));
        assert!(verify(b"Jefe", b"what do ya want for nothing?", sig.trim_start_matches("sha256=")));
        assert!(!verify(b"Jefe", b"what do ya want for nothing!", &sig));
        assert!(!verify(b"other", b"what do ya want for nothing?", &sig));
        assert!(!verify(b"Jefe", b"x", "sha256=zz"));
        assert!(same_secret("abc", "abc") && !same_secret("abc", "abd") && !same_secret("abc", "ab"));
    }
}
