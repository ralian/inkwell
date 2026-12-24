//! Dates as people write them, from `date.c`: `yesterday`,
//! `3.days.ago`, `2008-02-14 20:30`.
//!
//! What git's parser makes of odd input depends on its details, so this
//! follows `date.c` closely, with the same function names.

use std::time::{SystemTime, UNIX_EPOCH};

const DAY: i64 = 24 * 60 * 60;
/// 2099-12-31T23:59:59Z.
const TIMESTAMP_MAX: i64 = ((2100 - 1970) * 365 + 32) * DAY - 1;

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
const WEEKDAYS: [&str; 7] = [
    "Sundays",
    "Mondays",
    "Tuesdays",
    "Wednesdays",
    "Thursdays",
    "Fridays",
    "Saturdays",
];
const NUMBERS: [&str; 10] = [
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
];
const LENGTHS: [(&str, i32); 5] = [
    ("seconds", 1),
    ("minutes", 60),
    ("hours", 60 * 60),
    ("days", 24 * 60 * 60),
    ("weeks", 7 * 24 * 60 * 60),
];

/// `timezone_names`: hours from UTC, with an hour added for summer time.
const ZONES: [(&str, i32); 43] = [
    ("IDLW", -12),
    ("NT", -11),
    ("CAT", -10),
    ("HST", -10),
    ("HDT", -9),
    ("YST", -9),
    ("YDT", -8),
    ("PST", -8),
    ("PDT", -7),
    ("MST", -7),
    ("MDT", -6),
    ("CST", -6),
    ("CDT", -5),
    ("EST", -5),
    ("EDT", -4),
    ("AST", -3),
    ("ADT", -2),
    ("WAT", -1),
    ("GMT", 0),
    ("UTC", 0),
    ("Z", 0),
    ("WET", 0),
    ("BST", 1),
    ("CET", 1),
    ("MET", 1),
    ("MEWT", 1),
    ("MEST", 2),
    ("CEST", 2),
    ("MESZ", 2),
    ("FWT", 1),
    ("FST", 2),
    ("EET", 2),
    ("EEST", 3),
    ("WAST", 7),
    ("WADT", 8),
    ("CCT", 8),
    ("JST", 9),
    ("EAST", 10),
    ("EADT", 11),
    ("GST", 10),
    ("NZT", 12),
    ("NZST", 12),
    ("NZDT", 13),
];
/// `IDLE`, which has the same offset as `NZST`.
const IDLE: (&str, i32) = ("IDLE", 12);

/// `struct tm`. Fields that are not known yet are negative.
#[derive(Clone, Copy, Debug)]
struct Tm {
    sec: i32,
    min: i32,
    hour: i32,
    mday: i32,
    mon: i32,
    year: i32,
    wday: i32,
    /// `tm_isdst`: whether it is summer time, or -1 if that is not known.
    #[cfg_attr(not(unix), allow(dead_code))]
    dst: i32,
}

impl Tm {
    const UNKNOWN: Self = Self {
        sec: -1,
        min: -1,
        hour: -1,
        mday: -1,
        mon: -1,
        year: -1,
        wday: 0,
        dst: -1,
    };

    /// `nodate`: whether some field is still unknown in all of them.
    fn is_empty(&self) -> bool {
        (self.year & self.mon & self.mday & self.hour & self.min & self.sec) < 0
    }

    /// `is_date_known`.
    fn has_date(&self) -> bool {
        self.year != -1 && self.mon != -1 && self.mday != -1
    }

    /// `maybeiso8601`: a `T` came after the date.
    fn is_after_t(&self) -> bool {
        self.hour == -1 && self.min == 0 && self.sec == 0
    }
}

/// `tm_to_time_t`: the time in UTC, for the years 1970 to 2099.
fn tm_to_time(tm: &Tm) -> Option<i64> {
    const DAYS_BEFORE: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let year = i64::from(tm.year) - 70;
    let month = usize::try_from(tm.mon).ok()?;
    let before = *DAYS_BEFORE.get(month)?;
    if !(0..=129).contains(&year) || tm.hour < 0 || tm.min < 0 || tm.sec < 0 {
        return None;
    }
    let leap_day_ahead = month < 2 || (year + 2) % 4 != 0;
    let day = i64::from(tm.mday) - i64::from(leap_day_ahead);
    let days = year * 365 + (year + 1) / 4 + before + day;
    let seconds = i64::from(tm.hour) * 3600 + i64::from(tm.min) * 60 + i64::from(tm.sec);
    Some(days * DAY + seconds)
}

/// `gmtime_r`. `None` if the year is too large.
fn utc(time: i64) -> Option<Tm> {
    // Days since 0000-03-01, so that leap days come last.
    let days = time.div_euclid(DAY) + 719_468;
    let seconds = i32::try_from(time.rem_euclid(DAY)).ok()?;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year_of_era = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day_of_year = day - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let mday = day_of_year - (153 * month + 2) / 5 + 1;
    let year = year_of_era + era * 400 + i64::from(month >= 10);
    Some(Tm {
        sec: seconds % 60,
        min: seconds / 60 % 60,
        hour: seconds / 3600,
        mday: i32::try_from(mday).ok()?,
        mon: i32::try_from((month + 2) % 12).ok()?,
        year: i32::try_from(year - 1900).ok()?,
        wday: i32::try_from((time.div_euclid(DAY) + 4).rem_euclid(7)).ok()?,
        dst: 0,
    })
}

/// The time zone of the process, from `TZ` or the system.
#[cfg(unix)]
mod zone {
    use super::Tm;

    /// `localtime_r`.
    pub fn local(time: i64) -> Option<Tm> {
        // SAFETY: `tm` is plain data, for which zeros are valid, and both
        // pointers are valid for the call.
        let tm = unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            let time = libc::time_t::try_from(time).ok()?;
            libc::localtime_r(&raw const time, &raw mut tm).as_ref()?;
            tm
        };
        Some(Tm {
            sec: tm.tm_sec,
            min: tm.tm_min,
            hour: tm.tm_hour,
            mday: tm.tm_mday,
            mon: tm.tm_mon,
            year: tm.tm_year,
            wday: tm.tm_wday,
            dst: tm.tm_isdst,
        })
    }

    /// `mktime`.
    #[allow(clippy::useless_conversion)] // `time_t` has 32 bits on some systems.
    pub fn to_time(tm: &Tm) -> i64 {
        // SAFETY: as in `local`.
        unsafe {
            let mut c: libc::tm = std::mem::zeroed();
            c.tm_sec = tm.sec;
            c.tm_min = tm.min;
            c.tm_hour = tm.hour;
            c.tm_mday = tm.mday;
            c.tm_mon = tm.mon;
            c.tm_year = tm.year;
            c.tm_isdst = tm.dst;
            libc::mktime(&raw mut c).into()
        }
    }
}

/// Other systems: everything is in UTC.
#[cfg(not(unix))]
mod zone {
    use super::{DAY, Tm};

    pub fn local(time: i64) -> Option<Tm> {
        super::utc(time)
    }

    pub fn to_time(tm: &Tm) -> i64 {
        let months = i64::from(tm.year) * 12 + i64::from(tm.mon);
        let first = Tm {
            mday: 1,
            mon: months.rem_euclid(12) as i32,
            year: months.div_euclid(12) as i32,
            hour: 0,
            min: 0,
            sec: 0,
            wday: 0,
            dst: 0,
        };
        let seconds = i64::from(tm.hour) * 3600 + i64::from(tm.min) * 60 + i64::from(tm.sec);
        super::tm_to_time(&first).map_or(-1, |t| t + (i64::from(tm.mday) - 1) * DAY + seconds)
    }
}

/// Text as a C string: reading past the end gives 0.
#[derive(Clone, Copy)]
struct Text<'a>(&'a [u8]);

impl<'a> Text<'a> {
    /// The text up to the first NUL byte.
    fn new(text: &'a [u8]) -> Self {
        let end = text.iter().position(|&byte| byte == 0);
        Self(&text[..end.unwrap_or(text.len())])
    }

    fn at(self, index: usize) -> u8 {
        self.0.get(index).copied().unwrap_or(0)
    }

    fn skip(self, count: usize) -> Self {
        Self(self.0.get(count..).unwrap_or_default())
    }

    fn count(self, test: impl Fn(u8) -> bool) -> usize {
        self.0.iter().take_while(|&&byte| test(byte)).count()
    }

    /// `strtol` and `strtoumax`: the number and the length of its text,
    /// which is 0 if there is none. Large numbers give the maximum.
    fn number(self) -> (u64, usize) {
        let space = self.count(|byte| byte.is_ascii_whitespace() || byte == 0x0b);
        let sign = usize::from(matches!(self.at(space), b'+' | b'-'));
        let digits = self.skip(space + sign);
        let len = digits.count(|byte| byte.is_ascii_digit());
        let value = digits.0[..len].iter().fold(0_u64, |value, digit| {
            let shifted = value.saturating_mul(10);
            shifted.saturating_add(u64::from(digit - b'0'))
        });
        match len {
            0 => (0, 0),
            _ => (value, space + sign + len),
        }
    }

    /// `match_string`: how many letters agree with `name`, whatever their
    /// case, or 0 if a word goes on differently.
    fn matching(self, name: &str) -> usize {
        let name = Text(name.as_bytes());
        for (n, &byte) in self.0.iter().enumerate() {
            if !byte.eq_ignore_ascii_case(&name.at(n)) {
                return if byte.is_ascii_alphanumeric() { 0 } else { n };
            }
        }
        self.0.len()
    }

    /// Whether this is the whole of `name`, and the word ends there.
    fn is(self, name: &str) -> bool {
        self.matching(name) == name.len()
    }

    /// The first name of which at least three letters match.
    fn one_of(self, names: &[&str]) -> Option<(i32, usize)> {
        let matches = (0..).zip(names.iter().map(|name| self.matching(name)));
        matches.into_iter().find(|&(_, len)| len >= 3)
    }
}

/// `match_alpha`: a month, a weekday, a time zone, or `AM` and `PM`.
fn match_alpha(date: Text<'_>, tm: &mut Tm, offset: &mut Option<i32>) -> usize {
    if let Some((month, len)) = date.one_of(&MONTHS) {
        tm.mon = month;
        return len;
    }
    if let Some((day, len)) = date.one_of(&WEEKDAYS) {
        tm.wday = day;
        return len;
    }
    let zones = ZONES.iter().chain([&IDLE]);
    let zones = zones.map(|&(name, hours)| (name, hours, date.matching(name)));
    let mut zones = zones.filter(|&(name, _, len)| len >= 3 || len == name.len());
    if let Some((_, hours, len)) = zones.next() {
        // Only if there is nothing better.
        offset.get_or_insert(60 * hours);
        return len;
    }
    if date.is("PM") {
        tm.hour = tm.hour % 12 + 12;
        return 2;
    }
    if date.is("AM") {
        tm.hour %= 12;
        return 2;
    }
    if date.at(0) == b'T' && date.at(1).is_ascii_digit() && tm.hour == -1 {
        tm.min = 0;
        tm.sec = 0;
        return 1;
    }
    1 + date.skip(1).count(|byte| byte.is_ascii_alphabetic())
}

/// `set_date`.
///
/// * `year`: with two or four digits, or -1 if there is none.
/// * `today`: refuse dates far after `now`, and use this year if there is
///   none.
fn set_date(
    year: i64,
    month: i64,
    day: i64,
    today: Option<&Tm>,
    now: i64,
    tm: &mut Tm,
) -> Option<()> {
    if !(1..13).contains(&month) || !(1..32).contains(&day) {
        return None;
    }
    let mut new = *tm;
    new.mon = month as i32 - 1;
    new.mday = day as i32;
    new.year = match (year, today) {
        (-1, None) => {
            // As in git, the month and day are set although this fails.
            *tm = new;
            return None;
        }
        (-1, Some(today)) => today.year,
        (1970..2100, _) => year as i32 - 1900,
        (71..100, _) => year as i32,
        (..38, _) => year as i32 + 100,
        _ => {
            if today.is_none() {
                *tm = new;
            }
            return None;
        }
    };
    if today.is_some() {
        if tm_to_time(&new).is_some_and(|time| now + 10 * DAY < time) {
            return None;
        }
        if year == -1 {
            new.year = tm.year;
        }
    }
    *tm = new;
    Some(())
}

/// `set_time`.
fn set_time(hour: u64, minute: u64, second: u64, tm: &mut Tm) -> Option<()> {
    if hour > 24 || minute > 59 || second > 60 {
        return None;
    }
    (tm.hour, tm.min, tm.sec) = (hour as i32, minute as i32, second as i32);
    Some(())
}

/// `match_multi_number`: numbers with `:`, `-`, `/` or `.` between them.
/// Returns the length of all of it.
///
/// * `first`: the first number.
/// * `end`: where the separator is.
fn match_multi_number(
    first: u64,
    date: Text<'_>,
    end: usize,
    tm: &mut Tm,
    now: i64,
) -> Option<usize> {
    let separator = date.at(end);
    let (second, len) = date.skip(end + 1).number();
    let mut end = end + 1 + len;
    let mut third = None;
    if date.at(end) == separator && date.at(end + 1).is_ascii_digit() {
        let (number, len) = date.skip(end + 1).number();
        third = Some(number);
        end += 1 + len;
    }
    if separator == b':' {
        set_time(first, second, third.unwrap_or(0), tm)?;
        if date.at(end) == b'.' && date.at(end + 1).is_ascii_digit() && tm.has_date() {
            end += 1 + date.skip(end + 1).number().1;
        }
        return Some(end);
    }
    // Conversions to `int`, as in git.
    let first_int = i64::from(first as i32);
    let second = i64::from(second as i32);
    let third = third.map_or(-1, |number| i64::from(number as i32));
    if first > 70 {
        // yyyy-mm-dd, yyyy-dd-mm
        let set = set_date(first_int, second, third, None, now, tm);
        let set = set.or_else(|| set_date(first_int, third, second, None, now, tm));
        if set.is_some() {
            return Some(end);
        }
    }
    let today = utc(now);
    let today = today.as_ref();
    let american = |tm: &mut Tm| set_date(third, first_int, second, today, now, tm);
    let european = |tm: &mut Tm| set_date(third, second, first_int, today, now, tm);
    let set = if separator == b'.' {
        european(tm).or_else(|| american(tm))
    } else {
        american(tm).or_else(|| european(tm))
    };
    set.map(|()| end)
}

/// `match_digit`: a number in a date whose parts are all given. Returns its
/// length, and whether it was a whole time in seconds.
fn match_digit(date: Text<'_>, tm: &mut Tm, offset: &mut Option<i32>, now: i64) -> (usize, bool) {
    let (num, end) = date.number();
    if num >= 100_000_000
        && tm.is_empty()
        && let Some(time) = i64::try_from(num).ok().and_then(utc)
    {
        *tm = time;
        return (end, true);
    }
    if matches!(date.at(end), b':' | b'.' | b'/' | b'-')
        && date.at(end + 1).is_ascii_digit()
        && let Some(len) = match_multi_number(num, date, end, tm, now)
    {
        return (len, false);
    }
    let n = end;
    if n == 8 {
        let (year, month) = (num / 10_000, num % 10_000 / 100);
        let day = num % 100;
        let _ = set_date(year as i64, month as i64, day as i64, None, now, tm);
        return (end, false);
    }
    if n == 6 {
        let set = set_time(num / 10_000, num % 10_000 / 100, num % 100, tm);
        let fraction = date.at(end) == b'.' && date.at(end + 1).is_ascii_digit();
        if set.is_some() && fraction {
            return (end + 1 + date.skip(end + 1).number().1, false);
        }
        return (end, false);
    }
    if tm.is_after_t() {
        let (hour, minute) = if n == 4 {
            (num / 100, num % 100)
        } else {
            (num, 0)
        };
        if (n == 4 || n == 2) && !tm.is_empty() && set_time(hour, minute, 0, tm).is_some() {
            return (n, false);
        }
        tm.min = -1;
        tm.sec = -1;
    }
    let small = i32::try_from(num).unwrap_or(i32::MAX);
    if n == 4 {
        if small <= 1400 && offset.is_none() {
            *offset = Some(small / 100 * 60 + small % 100);
        } else if (1901..2100).contains(&small) {
            tm.year = small - 1900;
        }
        return (n, false);
    }
    if n > 2 {
        return (n, false);
    }
    if (1..32).contains(&small) && tm.mday < 0 {
        tm.mday = small;
        return (n, false);
    }
    if n == 2 && tm.year < 0 {
        if small < 10 && tm.mday >= 0 {
            tm.year = small + 100;
            return (n, false);
        }
        if small >= 70 {
            tm.year = small;
            return (n, false);
        }
    }
    if (1..13).contains(&small) && tm.mon < 0 {
        tm.mon = small - 1;
    }
    (n, false)
}

/// `match_tz`: `+hhmm`, `+hh:mm` or `+hh`, in minutes. Others are skipped.
fn match_tz(date: Text<'_>, offset: &mut Option<i32>) -> usize {
    let (number, n) = date.skip(1).number();
    let mut end = 1 + n;
    let (hours, minutes) = match n {
        4 => (number / 100, number % 100),
        2 if date.at(end) == b':' => {
            let (minutes, len) = date.skip(end + 1).number();
            end += 1 + len;
            (number, if end == 6 { minutes } else { 99 })
        }
        2 => (number, 0),
        _ => (number, 99),
    };
    if minutes < 60 && hours < 24 {
        let total = (hours * 60 + minutes) as i32;
        let west = date.at(0) == b'-';
        *offset = Some(if west { -total } else { total });
    }
    end
}

/// `match_object_header_date`: a time as in objects, such as `0 +0000`.
fn match_object_header_date(date: Text<'_>) -> Option<(u64, i32)> {
    if !date.at(0).is_ascii_digit() {
        return None;
    }
    let (time, end) = date.number();
    let sign = matches!(date.at(end + 1), b'+' | b'-');
    if date.at(end) != b' ' || time == u64::MAX || !sign {
        return None;
    }
    let (zone, len) = date.skip(end + 2).number();
    let ends = matches!(date.at(end + 2 + len), 0 | b'\n');
    let offset = (zone / 100 * 60 + zone % 100) as i32;
    let west = date.at(end + 1) == b'-';
    (len == 4 && ends).then_some((time, if west { -offset } else { offset }))
}

/// `parse_date_basic`: a date and time that is given in full, and its zone in
/// minutes east of UTC.
fn parse_date_basic(text: Text<'_>, now: i64) -> Option<(u64, i32)> {
    if text.at(0) == b'@'
        && let Some(date) = match_object_header_date(text.skip(1))
    {
        return Some(date);
    }
    let mut tm = Tm::UNKNOWN;
    let mut offset = None;
    let mut in_seconds = false;
    let mut rest = text;
    while !matches!(rest.at(0), 0 | b'\n') {
        let byte = rest.at(0);
        let len = if byte.is_ascii_alphabetic() {
            match_alpha(rest, &mut tm, &mut offset)
        } else if byte.is_ascii_digit() {
            let (len, seconds) = match_digit(rest, &mut tm, &mut offset, now);
            in_seconds |= seconds;
            len
        } else if matches!(byte, b'-' | b'+') && rest.at(1).is_ascii_digit() {
            match_tz(rest, &mut offset)
        } else {
            1
        };
        rest = rest.skip(len.max(1));
    }
    let time = tm_to_time(&tm)?;
    // -1 stands for an unknown offset in git, too.
    let offset = offset.filter(|&offset| offset != -1).map_or(
        (time - zone::to_time(&Tm { dst: -1, ..tm })) / 60,
        i64::from,
    );
    let zone = i32::try_from(offset).ok()?;
    if in_seconds {
        return Some((u64::try_from(time).ok()?, zone));
    }
    let time = time - offset * 60;
    if time < 0 && offset > 0 || time > TIMESTAMP_MAX && offset < 0 {
        return None;
    }
    Some((time as u64, zone))
}

/// The state of `approxidate_str`.
struct Approximate {
    tm: Tm,
    now: Tm,
    /// The current time in seconds.
    time: i64,
    /// A number whose meaning is not clear yet, or 0.
    number: i32,
    /// Whether anything was understood.
    touched: bool,
}

impl Approximate {
    /// `update_tm`: fill in what is missing and go back `seconds`.
    ///
    /// A negative day is a number of days to go back, less one, unless a
    /// day is given later.
    fn update(&mut self, mut seconds: i64) -> i64 {
        let Self { tm, now, .. } = self;
        if tm.mday < 0 {
            let days = i64::from(tm.mday) + 1;
            if seconds == 0 && days < 0 {
                seconds = -days * DAY;
            }
            tm.mday = now.mday;
        }
        if tm.mon < 0 {
            tm.mon = now.mon;
        }
        if tm.year < 0 {
            tm.year = now.year - i32::from(tm.mon > now.mon);
        }
        let time = zone::to_time(tm).wrapping_sub(seconds);
        if let Some(local) = zone::local(time) {
            *tm = local;
        }
        time
    }

    /// `pending_number`: take a number that nothing followed for a day, a
    /// month or a year.
    fn use_number(&mut self) {
        let number = std::mem::take(&mut self.number);
        let tm = &mut self.tm;
        if number == 0 {
            return;
        }
        if tm.mday < 0 && number < 32 {
            tm.mday = number;
        } else if tm.mon < 0 && number < 13 {
            tm.mon = number - 1;
        } else if tm.year < 0 {
            tm.year = match number {
                1970..2100 => number - 1900,
                70..100 => number,
                ..38 => 100_i32.wrapping_add(number),
                _ => return,
            };
        }
    }

    /// `date_time`: the last time it was `hour`, unless a day is given.
    fn at_hour(&mut self, hour: i32) {
        let tm = &mut self.tm;
        if tm.mday < 0 && tm.hour < hour {
            tm.mday = -2;
        }
        (tm.hour, tm.min, tm.sec) = (hour, 0, 0);
    }

    /// `date_am` and `date_pm`.
    fn half_day(&mut self, first_hour: i32) {
        let number = std::mem::take(&mut self.number);
        if number != 0 {
            (self.tm.hour, self.tm.min, self.tm.sec) = (number, 0, 0);
        }
        self.tm.hour = self.tm.hour % 12 + first_hour;
    }

    /// The table `special`. `None` if `word` is not in it.
    fn special(&mut self, word: Text<'_>) -> Option<()> {
        const NAMES: [&str; 9] = [
            "yesterday",
            "noon",
            "midnight",
            "tea",
            "PM",
            "AM",
            "never",
            "now",
            "today",
        ];
        match *NAMES.iter().find(|name| word.is(name))? {
            "yesterday" => {
                self.number = 0;
                self.tm.mday = -1;
                self.update(DAY);
            }
            name @ ("noon" | "midnight" | "tea") => {
                self.use_number();
                self.at_hour(match name {
                    "noon" => 12,
                    "tea" => 17,
                    _ => 0,
                });
            }
            "PM" => self.half_day(12),
            "AM" => self.half_day(0),
            "never" => {
                self.number = 0;
                self.tm = zone::local(0).unwrap_or(self.tm);
            }
            "now" => {
                self.number = 0;
                self.update(0);
            }
            _ => {
                let time = |tm: &Tm| (tm.hour, tm.min, tm.sec);
                if time(&self.tm) == time(&self.now) {
                    self.at_hour(0);
                }
                self.number = 0;
                self.tm.mday = -1;
                self.update(0);
            }
        }
        Some(())
    }

    /// `approxidate_alpha`: use one word. `None` if it means nothing.
    fn word(&mut self, word: Text<'_>) -> Option<()> {
        if let Some((month, _)) = word.one_of(&MONTHS) {
            self.tm.mon = month;
            return Some(());
        }
        if self.special(word).is_some() {
            return Some(());
        }
        if self.number == 0 {
            let mut numbers = (1..).zip(NUMBERS);
            let number = numbers.find(|(_, name)| word.is(name));
            let last = word.is("last").then_some((1, "last"));
            self.number = number.or(last)?.0;
            return Some(());
        }
        // The plural is optional.
        let mut lengths = LENGTHS.iter();
        if let Some(&(_, length)) = lengths.find(|(name, _)| word.matching(name) >= name.len() - 1)
        {
            let seconds = length.wrapping_mul(std::mem::take(&mut self.number));
            self.update(seconds.into());
            return Some(());
        }
        if let Some((day, _)) = word.one_of(&WEEKDAYS) {
            let back = self.tm.wday - day;
            let mut weeks = std::mem::take(&mut self.number).wrapping_sub(1);
            if back <= 0 {
                weeks = weeks.wrapping_add(1);
            }
            let days = weeks.wrapping_mul(7).wrapping_add(back);
            self.update(days.wrapping_mul(24 * 60 * 60).into());
            return Some(());
        }
        if word.matching("months") >= 5 {
            self.update(0);
            let month = self.tm.mon.wrapping_sub(std::mem::take(&mut self.number));
            self.tm.year = self.tm.year.wrapping_add(month.min(0).div_euclid(12));
            self.tm.mon = if month < 0 {
                month.rem_euclid(12)
            } else {
                month
            };
            return Some(());
        }
        if word.matching("years") >= 4 {
            self.update(0);
            self.tm.year = self.tm.year.wrapping_sub(std::mem::take(&mut self.number));
            return Some(());
        }
        None
    }

    /// `approxidate_digit`: use a number. Returns its length.
    fn digits(&mut self, date: Text<'_>) -> usize {
        let (number, end) = date.number();
        if matches!(date.at(end), b':' | b'.' | b'/' | b'-')
            && date.at(end + 1).is_ascii_digit()
            && let Some(len) = match_multi_number(number, date, end, &mut self.tm, self.time)
        {
            return len;
        }
        if date.at(0) != b'0' || end <= 2 {
            self.number = number as i32;
        }
        end
    }
}

/// `time`: the current time in seconds since the epoch.
pub fn current_time() -> u64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.map_or(0, |elapsed| elapsed.as_secs())
}

/// `parse_date`: a date and time in full, as in `GIT_AUTHOR_DATE`, in seconds
/// since the epoch, and its time zone in minutes east of UTC. `None` if it is
/// not understood.
///
/// * `text`: the date, such as `2008-02-14 20:30:45 -0500` or
///   `@1700000000 +0100`.
/// * `now`: the current time in seconds since the epoch, or `None` to ask
///   the system.
pub fn parse_date(text: &[u8], now: Option<u64>) -> Option<(u64, i32)> {
    let now = i64::try_from(now.unwrap_or_else(current_time)).ok()?;
    parse_date_basic(Text::new(text), now)
}

/// `datestamp`: the process's time zone at some time, in minutes east of UTC.
///
/// * `time`: seconds since the epoch.
pub fn local_offset(time: u64) -> i32 {
    let offset = i64::try_from(time).ok().and_then(|time| {
        let local = tm_to_time(&zone::local(time)?)?;
        i32::try_from((local - time) / 60).ok()
    });
    offset.unwrap_or(0)
}

/// `approxidate_careful`: a time in seconds since the epoch, or `None` if
/// nothing in the text could be understood.
///
/// * `text`: a date in full, or in words. Unknown words are ignored.
/// * `now`: the current time in seconds since the epoch, or `None` to ask
///   the system.
///
/// Times without a zone are in the process's time zone on Unix, and in UTC
/// elsewhere. Times before 1970 give 0.
pub fn approxidate(text: &[u8], now: Option<u64>) -> Option<u64> {
    let text = Text::new(text);
    let now = i64::try_from(now.unwrap_or_else(current_time)).ok()?;
    if let Some((time, _)) = parse_date_basic(text, now) {
        return Some(time);
    }
    let local = zone::local(now)?;
    let mut state = Approximate {
        tm: Tm {
            year: -1,
            mon: -1,
            mday: -1,
            ..local
        },
        now: local,
        time: now,
        number: 0,
        touched: false,
    };
    let mut rest = text;
    while !rest.0.is_empty() {
        let byte = rest.at(0);
        let len = if byte.is_ascii_digit() {
            state.use_number();
            state.touched = true;
            state.digits(rest)
        } else if byte.is_ascii_alphabetic() {
            state.touched |= state.word(rest).is_some();
            rest.count(|byte| byte.is_ascii_alphabetic())
        } else {
            1
        };
        rest = rest.skip(len);
    }
    state.use_number();
    // Git makes times before 1970 very large instead.
    let time = state.touched.then(|| state.update(0))?;
    Some(u64::try_from(time).unwrap_or(0))
}

/// `enum date_mode_type`, as far as it is needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateFormat {
    /// `DATE_NORMAL`: `Thu Feb 14 20:30:45 2008 -0500`.
    Normal,
    /// `DATE_SHORT`: `2008-02-14`.
    Short,
    /// `DATE_RFC2822`: `Thu, 14 Feb 2008 20:30:45 -0500`.
    Rfc2822,
}

/// `show_date`.
///
/// * `time`: seconds since the epoch.
/// * `time_zone`: the zone to show it in, as git writes it: `-130` for
///   `-0130`.
/// * `format`: how to write it.
///
/// Times that are out of range are shown as the epoch.
pub fn show_date(time: u64, time_zone: i32, format: DateFormat) -> String {
    let minutes = i64::from(time_zone / 100 * 60 + time_zone % 100);
    let local = i64::try_from(time).ok();
    let local = local.and_then(|time| time.checked_add(minutes * 60));
    let known = local.and_then(utc).map(|tm| (tm, time_zone));
    let epoch = || utc(0).map(|tm| (tm, 0));
    let Some((tm, zone)) = known.or_else(epoch) else {
        return String::new();
    };
    let year = i64::from(tm.year) + 1900;
    match format {
        DateFormat::Normal => format!(
            "{} {} {} {:02}:{:02}:{:02} {year} {zone:+05}",
            &WEEKDAYS[tm.wday as usize][..3],
            &MONTHS[tm.mon as usize][..3],
            tm.mday,
            tm.hour,
            tm.min,
            tm.sec
        ),
        DateFormat::Short => format!("{year:04}-{:02}-{:02}", tm.mon + 1, tm.mday),
        DateFormat::Rfc2822 => format!(
            "{}, {} {} {year} {:02}:{:02}:{:02} {zone:+05}",
            &WEEKDAYS[tm.wday as usize][..3],
            tm.mday,
            &MONTHS[tm.mon as usize][..3],
            tm.hour,
            tm.min,
            tm.sec
        ),
    }
}
