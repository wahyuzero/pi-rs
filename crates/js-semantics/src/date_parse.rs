fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = (m + 9) % 12; // Mar=0 .. Feb=11
    let doy = (153 * mp + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

struct Cursor<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Cursor<'a> {
    fn new(s: &'a str) -> Self {
        Cursor {
            b: s.as_bytes(),
            i: 0,
        }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }
    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn digits(&mut self, n: usize) -> Option<i64> {
        if self.i + n > self.b.len() {
            return None;
        }
        let mut v: i64 = 0;
        for k in 0..n {
            let c = self.b[self.i + k];
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (c - b'0') as i64;
        }
        self.i += n;
        Some(v)
    }
    fn at_end(&self) -> bool {
        self.i >= self.b.len()
    }
}

pub fn js_date_parse(s: &str) -> f64 {
    let bytes = s.as_bytes();
    let mut c = Cursor::new(s);

    // ── Date part: YYYY[-MM[-DD]] ────────────────────────────────────────
    let Some(year) = c.digits(4) else {
        return f64::NAN;
    };
    let mut month = 1i64;
    let mut day = 1i64;
    let mut day_overflow = 0i64;
    if c.eat(b'-') {
        let Some(m) = c.digits(2) else {
            return f64::NAN;
        };
        if !(1..=12).contains(&m) {
            return f64::NAN;
        }
        month = m;
        if c.eat(b'-') {
            let Some(d) = c.digits(2) else {
                return f64::NAN;
            };
            if d < 1 || d > 31 {
                return f64::NAN;
            }
            let dim = days_in_month(year, month);
            if d > dim {
                day_overflow = d - 1;
                day = 1;
            } else {
                day = d;
            }
        }
    }

    let mut hour = 0i64;
    let mut minute = 0i64;
    let mut second = 0i64;
    let mut millis = 0i64;

    if c.peek() == Some(b'T') || c.peek() == Some(b't') || c.peek() == Some(b' ') {
        c.i += 1;
        let Some(h) = c.digits(2) else {
            return f64::NAN;
        };
        if !c.eat(b':') {
            return f64::NAN;
        }
        let Some(m) = c.digits(2) else {
            return f64::NAN;
        };
        if m > 59 {
            return f64::NAN;
        }
        minute = m;
        if h > 23 {
            if h != 24 || minute != 0 {
                return f64::NAN;
            }
        }
        hour = h;

        if c.eat(b':') {
            let Some(sec) = c.digits(2) else {
                return f64::NAN;
            };
            if sec > 59 {
                return f64::NAN;
            }
            if hour == 24 && sec != 0 {
                return f64::NAN;
            }
            second = sec;

            if c.eat(b'.') {
                if hour == 24 {
                    return f64::NAN;
                }
                let start = c.i;
                while c.peek().is_some_and(|x| x.is_ascii_digit()) {
                    c.i += 1;
                }
                if c.i == start {
                    return f64::NAN;
                }
                let frac = &bytes[start..c.i];
                let take = frac.len().min(3);
                let mut value = 0i64;
                for (k, &d) in frac.iter().take(take).enumerate() {
                    value += (d - b'0') as i64 * [100, 10, 1][k];
                }
                millis = value;
            }
        }
    }

    // ── Time zone ────────────────────────────────────────────────────────
    let mut offset_minutes = 0i64;
    if c.peek() == Some(b'Z') || c.peek() == Some(b'z') {
        c.i += 1;
    } else if c.peek() == Some(b'+') || c.peek() == Some(b'-') {
        let sign: i64 = if c.peek() == Some(b'-') { -1 } else { 1 };
        c.i += 1;
        let Some(oh) = c.digits(2) else {
            return f64::NAN;
        };
        if oh > 23 {
            return f64::NAN;
        }
        c.eat(b':');
        let Some(om) = c.digits(2) else {
            return f64::NAN;
        };
        if om > 59 {
            return f64::NAN;
        }
        offset_minutes = sign * (oh * 60 + om);
    }

    if !c.at_end() {
        return f64::NAN;
    }

    let days = days_from_civil(year, month, day) + day_overflow;
    let total_ms = days * 86_400_000
        + hour * 3_600_000
        + minute * 60_000
        + second * 1_000
        + millis
        - offset_minutes * 60_000;
    total_ms as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_date_formats() {
        assert_eq!(js_date_parse("2026-10-27"), 1_793_059_200_000.0);
        assert_eq!(js_date_parse("2026"), 1_767_225_600_000.0);
        assert_eq!(js_date_parse("2026-10"), 1_790_812_800_000.0);
        assert_eq!(js_date_parse("2026-10-27T00:00:00Z"), 1_793_059_200_000.0);
        assert_eq!(js_date_parse("2026-10-27T01:30Z"), 1_793_064_600_000.0);
        assert_eq!(js_date_parse("2026-10-27T11:20:00Z"), 1_793_100_000_000.0);
        assert_eq!(js_date_parse("2026-10-27T11:20:00.5Z"), 1_793_100_000_500.0);
        assert_eq!(
            js_date_parse("2026-10-27T11:20:00.9999Z"),
            1_793_100_000_999.0
        );
        assert_eq!(
            js_date_parse("2026-10-27T11:20:00.999999999Z"),
            1_793_100_000_999.0
        );
        assert_eq!(
            js_date_parse("2026-10-27T11:20:00+01:30"),
            1_793_094_600_000.0
        );
        assert_eq!(
            js_date_parse("2026-10-27T11:20:00-0130"),
            1_793_105_400_000.0
        );
        assert_eq!(js_date_parse("2026-10-27T11:20:00-00:00"), 1_793_100_000_000.0);
        assert_eq!(js_date_parse("2026-10-27t11:20:00z"), 1_793_100_000_000.0);
        assert_eq!(js_date_parse("2026-10-27 11:20:00Z"), 1_793_100_000_000.0);
        assert_eq!(js_date_parse("0000-01-01"), -62_167_219_200_000.0);
    }

    #[test]
    fn date_day_rollover() {
        assert_eq!(js_date_parse("2026-02-30"), 1_772_409_600_000.0); // Mar 2
        assert_eq!(js_date_parse("2026-04-31"), 1_777_593_600_000.0); // May 1
        assert_eq!(js_date_parse("2027-02-29"), 1_803_859_200_000.0); // Mar 1
        assert_eq!(js_date_parse("2100-02-29"), 4_107_542_400_000.0);
        assert_eq!(js_date_parse("2000-02-29"), 951_782_400_000.0);
        assert_eq!(js_date_parse("2026-02-30T00:00:00Z"), 1_772_409_600_000.0);
        assert_eq!(
            js_date_parse("2026-11-31T23:59:59.999Z"),
            1_796_169_599_999.0
        );
    }

    #[test]
    fn date_hour_24() {
        assert_eq!(js_date_parse("2026-10-27T24:00Z"), 1_793_145_600_000.0);
        assert_eq!(js_date_parse("2026-10-27T24:00:00Z"), 1_793_145_600_000.0);
        assert!(js_date_parse("2026-12-01T24:30:00Z").is_nan());
        assert!(js_date_parse("2026-10-27T24:01Z").is_nan());
        assert!(js_date_parse("2026-10-27T24:00:00.5Z").is_nan());
    }

    #[test]
    fn invalid_nan() {
        assert!(js_date_parse("").is_nan());
        assert!(js_date_parse("2026-13-01").is_nan());
        assert!(js_date_parse("2026-00-10").is_nan());
        assert!(js_date_parse("2026-01-00").is_nan());
        assert!(js_date_parse("2026-01-32").is_nan());
        assert!(js_date_parse("2026-10-27T11:20:60Z").is_nan());
        assert!(js_date_parse("2026-10-27T11:60:00Z").is_nan());
        assert!(js_date_parse("2026-10-27T11:20:00+24:00").is_nan());
        assert!(js_date_parse("2026-10-27T11:20:00+01:60").is_nan());
        assert!(js_date_parse("2026-10-27T11:20:00+01").is_nan());
        assert!(js_date_parse("2026-10-27T11:20:00.Z").is_nan());
        assert!(js_date_parse("2026-10-27T11:20:00ZZ").is_nan());
        assert!(js_date_parse("2026-10-27T11:20:00Zx").is_nan());
        assert!(js_date_parse("2026-10-27T11:20:00Z ").is_nan());
        assert!(js_date_parse("2026-1-1").is_nan());
        assert!(js_date_parse("not a date").is_nan());
    }
}
