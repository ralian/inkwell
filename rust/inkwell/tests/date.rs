//! `inkwell::date` against `git rev-parse --since`, in several time zones.
#![cfg(unix)]

mod common;

use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use common::Rng;
use inkwell::date::approxidate;

/// 2009-08-30T19:20:00Z, as in `t/t0006-date.sh`, and a leap day.
const TIMES: [u64; 3] = [1_251_660_000, 1_709_166_600, 1_800_000_000];

/// From `t/t0006-date.sh`, and a few more.
const DATES: &str = "\
now|5 seconds ago|10.minutes.ago|yesterday|3.days.ago|12:34:56.3.days.ago|3.weeks.ago|\
3.months.ago|2.years.3.months.ago|14.months.ago|6am yesterday|6pm yesterday|3:00|15:00|\
last tuesday|July 5th|\
06/05/2009|06.05.2009|Jun 6, 5AM|5AM Jun 6|6AM, June 7, 2009|2008-12-01|2009-12-01|\
2000 +0000|@2000 +0000|2008-02-14 20:30:45|2008-02-14 20:30:45 -0500|2008.02.14 20:30:45 -0500|\
20080214T20:30:45|20080214T20:30|20080214T20|20080214T203045|20080214T2030|20080214T000000.20|\
20080214T00:00:00.20|20080214T203045-04:00|20080214T203045 -04:00|20080214T203045.019-04:00|\
2008-02-14 20:30:45.019-04:00|2008-02-14 20:30:45 -0015|2008-02-14 20:30:45 -5|\
2008-02-14 20:30:45 -5:|2008-02-14 20:30:45 -05|2008-02-14 20:30:45 -:30|\
Thu, 7 Apr 2005 15:14:13 -0700|1970-01-01 00:00:00 Z|1970-01-01 00:00:00 +01|\
1969-12-31 23:59:59 Z|2099-12-31 23:59:59 -01|2099-12-31 23:59:59 +01|2100-00-00 00:00:00|\
@99999999 +0000|99999999 +0000|100000000 +0000|1251660000|never|one week ago|\
Thu Feb 14 20:30:45 2008 EST|2008-02-14 20:30:45 CEST|2008-07-14 02:30|31 Feb|29 Feb 2023|\
2024-03-31 02:30:00|last month|two years ago|ten.hours.ago|Feb 30 2011 12:00";

/// Without `today`, `yesterday`, `noon`, `midnight` and `tea`, for which
/// versions of git differ.
const WORDS: &str = "\
PM AM pm never now last one two ten seconds second minutes hour \
days day weeks week month months years year Monday tue sunday January feb Dec june at ago T Z EST \
CEST jst UTC 0 1 2 3 7 12 13 28 30 31 45 99 05 007 1999 2008 2024 20080214 203045 100000000 1700000000 \
12:30 1:2:3 25:00 3pm 2008-02-14 14/02/2008 02/14/08 14.02.2008 2008/30/01 +0100 -0330 +05:30 -5 \
20080214T2030 12:34:56.789 @ , . - / :";

fn random_date(rng: &mut Rng) -> String {
    let words: Vec<_> = WORDS.split_whitespace().collect();
    let count = 1 + rng.below(6);
    (0..count).fold(String::new(), |mut text, n| {
        if n > 0 {
            text.push_str([" ", " ", "."][rng.below(3)]);
        }
        text + words[rng.below(words.len())]
    })
}

/// Newer versions of git read these differently. The results are from
/// `t/t0006-date.sh`, as a time on 2009-08-30 or a number of days before it.
#[test]
#[ignore = "run by dates_match_git"]
fn newer_dates() {
    for (date, days, hour) in [
        ("today", 0, 0),
        ("noon today", 0, 12),
        ("today at noon", 0, 12),
        ("January 5th today pm", 212, 12),
        ("Jan 5 today", 212, 0),
        ("noon yesterday", 1, 12),
        ("last Friday at noon", 2, 12),
        ("tea last saturday", 1, 17),
        ("10am noon", 1, 12),
        ("January 5th noon pm", 237, 12),
    ] {
        let midnight = 1_251_590_400;
        let expected = midnight - days * 86_400 + hour * 3600;
        assert_eq!(
            approxidate(date.as_bytes(), Some(TIMES[0])),
            Some(expected),
            "{date}"
        );
    }
}

/// What git makes of each date, in one process.
fn ask_git(dates: &[String], now: u64) -> Vec<u64> {
    let output = Command::new("git")
        .args(["-C", env!("CARGO_MANIFEST_DIR"), "rev-parse"])
        .args(dates.iter().map(|date| format!("--since={date}")))
        .env("GIT_TEST_DATE_NOW", now.to_string())
        .output()
        .expect("git must be installed");
    assert!(output.status.success(), "{output:?}");
    let ages = String::from_utf8(output.stdout).unwrap();
    let ages = ages.lines().map(|line| line.strip_prefix("--max-age="));
    let ages = ages.map(|age| age.unwrap().parse().unwrap());
    // Times before 1970 are negative numbers without their sign.
    ages.map(|age| if age > u64::MAX / 2 { 0 } else { age })
        .collect()
}

/// The time zone belongs to the process, so each one gets its own.
#[test]
fn dates_match_git() {
    let test = std::env::current_exe().unwrap();
    for (zone, test_name) in [
        ("UTC", "newer_dates"),
        ("UTC", "dates_match_git_in_this_zone"),
        ("Europe/Berlin", "dates_match_git_in_this_zone"),
        ("America/New_York", "dates_match_git_in_this_zone"),
        ("Asia/Kolkata", "dates_match_git_in_this_zone"),
    ] {
        let output = Command::new(&test)
            .args(["--exact", "--ignored", test_name])
            .env("TZ", zone)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{zone}: {text}");
    }
}

#[test]
#[ignore = "run by dates_match_git"]
fn dates_match_git_in_this_zone() {
    let mut rng = Rng::new(7);
    let table: Vec<_> = DATES.split('|').map(str::to_owned).collect();
    let random: Vec<_> = (0..4000).map(|_| random_date(&mut rng)).collect();
    // `GIT_TEST_DATE_NOW` does not change all of git's clock: whether a date
    // is in the future depends on the real time.
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let fixed = TIMES.map(|now| (now, &table));
    for (now, dates) in fixed.into_iter().chain([(now.as_secs(), &random)]) {
        let mut understood = 0;
        for (date, theirs) in dates.iter().zip(ask_git(dates, now)) {
            // Git uses the current time if it understands nothing.
            let ours = approxidate(date.as_bytes(), Some(now));
            assert_eq!(ours.unwrap_or(now), theirs, "{date:?} at {now}");
            understood += usize::from(ours.is_some());
        }
        assert!(understood > dates.len() / 2);
    }
    for nonsense in ["", "foo", "...", "@", "+", "ago"] {
        assert_eq!(approxidate(nonsense.as_bytes(), Some(1)), None);
    }
}
