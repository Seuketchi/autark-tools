//! Spending trends and tips: how your days compare with what the payday leaves, how this payday compares with the
//! ones before, where the money goes and which weekdays cost most. Each tip speaks up only when a number crosses a
//! threshold, every threshold can be changed under `[finance.thresholds]` in `budget.toml`, and a tip quotes the
//! numbers that triggered it.

use chrono::{Datelike, Duration, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};

use crate::money::Money;
use crate::payday::{Past, Period};
use crate::recommend::{Level, Tip};
use crate::spending::Spend;

/// Days of the weekday pattern: it looks back this far.
const PATTERN_DAYS: i64 = 56;
/// A weekday needs this many days behind it before its average means anything.
const PATTERN_SAMPLES: usize = 2;
/// A tip about the pace needs this many days to have passed.
const MIN_DAYS: i64 = 3;

/// The lines a tip is drawn at. Shares are fractions (0.8 is 80%) unless it says otherwise.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thresholds {
    /// This share of the payday's spending money is gone: little room left.
    pub near_limit: f64,
    /// At this pace you would end the payday this far over what it leaves (0.1 is 10%).
    pub pace_over: f64,
    /// You are this far under the even pace (0.2 is 20% of what the days so far would have allowed).
    pub under_pace: f64,
    /// Spending a day up by this much on the paydays before...
    pub payday_rise: f64,
    /// ...or down by this much.
    pub payday_drop: f64,
    /// One category takes this share of what you spent...
    pub category_share: f64,
    /// ...once you have spent at least this many pesos.
    pub category_min_pesos: f64,
    /// This share of the days so far went over the day's share.
    pub days_over_share: f64,
    /// The latest day cost this many times the days before it (a multiple, not a fraction)...
    pub spike_factor: f64,
    /// ...and at least this many pesos more.
    pub spike_min_pesos: f64,
    /// The dearest weekday costs this much more than the cheapest.
    pub weekday_gap: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            near_limit: 0.80,
            pace_over: 0.10,
            under_pace: 0.20,
            payday_rise: 0.15,
            payday_drop: 0.15,
            category_share: 0.40,
            category_min_pesos: 500.0,
            days_over_share: 0.40,
            spike_factor: 2.0,
            spike_min_pesos: 300.0,
            weekday_gap: 0.50,
        }
    }
}

/// What one day cost.
#[derive(Clone, Debug, PartialEq)]
pub struct Day {
    pub date: NaiveDate,
    pub spent: Money,
}

/// How a finished payday went, per day.
#[derive(Clone, Debug, PartialEq)]
pub struct Before {
    pub start: NaiveDate,
    pub per_day: Money,
    /// What it left of the spending money (negative if you went over).
    pub kept: Money,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Insights {
    pub start: NaiveDate,
    pub period_days: i64,
    /// Days of the payday from its start through today (a payday not yet begun has none).
    pub elapsed: i64,
    pub to_spend: Money,
    pub spent: Money,
    /// Every day from the start through today, those with nothing spent included, oldest first.
    pub days: Vec<Day>,
    /// What each day gets if the spending money were shared evenly.
    pub share: Money,
    /// What you spend a day so far.
    pub pace: Money,
    /// What the whole payday would cost at that pace.
    pub projected: Money,
    /// Paydays that are over and had spending logged, oldest first.
    pub before: Vec<Before>,
    /// Biggest first, with its share of what was spent. No category counts as "Other".
    pub categories: Vec<(String, Money, f64)>,
    /// Average spent on each weekday (Monday first), over the last weeks of logged days.
    pub weekday: [Option<f64>; 7],
}

impl Insights {
    /// Share of the spending money that is gone (0.5 is half). Zero when the payday leaves nothing.
    pub fn used_share(&self) -> f64 {
        if self.to_spend.centavos() <= 0 {
            0.0
        } else {
            self.spent.pesos_f64() / self.to_spend.pesos_f64()
        }
    }

    /// The days that went over the day's share.
    pub fn days_over(&self) -> usize {
        self.days.iter().filter(|d| d.spent > self.share).count()
    }

    /// Dearest and cheapest weekday, when five weekdays have an average.
    pub fn extremes(&self) -> Option<((Weekday, f64), (Weekday, f64))> {
        let known: Vec<(Weekday, f64)> = self
            .weekday
            .iter()
            .enumerate()
            .filter_map(|(i, v)| v.map(|v| (weekday(i), v)))
            .collect();
        if known.len() < 5 {
            return None;
        }
        let high = known.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1))?;
        let low = known.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1))?;
        (high.0 != low.0).then_some((high, low))
    }
}

fn weekday(index: usize) -> Weekday {
    [
        Weekday::Mon,
        Weekday::Tue,
        Weekday::Wed,
        Weekday::Thu,
        Weekday::Fri,
        Weekday::Sat,
        Weekday::Sun,
    ][index % 7]
}

/// The trends of the payday `today` is in. `past` is `payday::history`, newest first.
pub fn insights(period: &Period, spends: &[Spend], past: &[Past], today: NaiveDate) -> Insights {
    let period_days = period.days().max(1);
    let last = (today.min(period.end - Duration::days(1))).max(period.start - Duration::days(1));
    let elapsed = (last - period.start).num_days() + 1;
    let within: Vec<&Spend> = spends
        .iter()
        .filter(|s| s.date >= period.start && s.date < period.end)
        .collect();
    let spent: Money = within.iter().map(|s| s.amount).sum();

    let days: Vec<Day> = (0..elapsed.max(0))
        .map(|offset| {
            let date = period.start + Duration::days(offset);
            Day {
                date,
                spent: within
                    .iter()
                    .filter(|s| s.date == date)
                    .map(|s| s.amount)
                    .sum(),
            }
        })
        .collect();

    let pace = if elapsed > 0 {
        spent.split(elapsed)
    } else {
        Money::ZERO
    };
    let projected = Money::from_pesos_f64(pace.pesos_f64() * period_days as f64);

    let mut totals: Vec<(String, Money)> = Vec::new();
    for spend in &within {
        let name = if spend.category.trim().is_empty() {
            "Other"
        } else {
            spend.category.trim()
        };
        match totals
            .iter_mut()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
        {
            Some((_, total)) => *total += spend.amount,
            None => totals.push((name.to_string(), spend.amount)),
        }
    }
    totals.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let categories = totals
        .into_iter()
        .map(|(name, total)| {
            let share = if spent.centavos() > 0 {
                total.pesos_f64() / spent.pesos_f64()
            } else {
                0.0
            };
            (name, total, share)
        })
        .collect();

    let mut before: Vec<Before> = past
        .iter()
        .filter(|p| p.logged)
        .map(|p| Before {
            start: p.period.start,
            per_day: p.spent.split(p.period.days().max(1)),
            kept: p.kept(),
        })
        .collect();
    before.reverse();

    // Days count only inside paydays where something was logged, so a stretch of not logging is not "cheap".
    let logged_from = past
        .iter()
        .filter(|p| p.logged)
        .map(|p| p.period.start)
        .min()
        .unwrap_or(period.start)
        .min(period.start);
    let from = (today - Duration::days(PATTERN_DAYS)).max(logged_from);
    let mut sums = [(0.0_f64, 0_usize); 7];
    let mut date = from;
    while date <= last {
        let total: Money = spends
            .iter()
            .filter(|s| s.date == date)
            .map(|s| s.amount)
            .sum();
        let slot = &mut sums[date.weekday().num_days_from_monday() as usize];
        slot.0 += total.pesos_f64();
        slot.1 += 1;
        date += Duration::days(1);
    }
    let mut weekday = [None; 7];
    for (index, (sum, count)) in sums.iter().enumerate() {
        if *count >= PATTERN_SAMPLES {
            weekday[index] = Some(sum / *count as f64);
        }
    }

    Insights {
        start: period.start,
        period_days,
        elapsed,
        to_spend: period.left,
        spent,
        days,
        share: period.left.split(period_days),
        pace,
        projected,
        before,
        categories,
        weekday,
    }
}

fn tip(level: Level, title: impl Into<String>, detail: impl Into<String>) -> Tip {
    Tip {
        level,
        title: title.into(),
        detail: detail.into(),
    }
}

fn percent(fraction: f64) -> String {
    format!("{}", (fraction * 1000.0).round() / 10.0)
}

fn day(date: NaiveDate) -> String {
    date.format("%-d %b").to_string()
}

/// The tips for now, most urgent first.
pub fn tips(now: &Insights, at: &Thresholds) -> Vec<Tip> {
    let mut tips = Vec::new();
    if now.to_spend.centavos() <= 0 {
        return vec![tip(
            Level::Alert,
            "Nothing left to spend this payday",
            format!(
                "This payday leaves {} after what is due. Look at Plan before you spend anything.",
                now.to_spend
            ),
        )];
    }
    if now.spent.centavos() == 0 {
        let detail = if now.elapsed > 0 {
            "Log what you spend and the trends and tips start from it."
        } else {
            "This payday has not started yet."
        };
        return vec![tip(Level::Info, "Nothing spent yet", detail)];
    }

    let left = now.to_spend - now.spent;
    let share = now.used_share();
    if left.is_negative() {
        tips.push(tip(Level::Alert, "Over this payday's spending money", format!("You have spent {} of {}, {} over. Spend nothing more you can avoid until the next payday.", now.spent, now.to_spend, left.abs())));
    } else if share >= at.near_limit {
        tips.push(tip(
            Level::Warn,
            "Little room left",
            format!(
                "{}% of the {} is gone. {} is left for the {} days still to go.",
                percent(share),
                now.to_spend,
                left,
                (now.period_days - now.elapsed).max(0)
            ),
        ));
    }

    if !left.is_negative() && now.elapsed >= MIN_DAYS && now.pace.pesos_f64() > 0.0 {
        let over = now.projected.pesos_f64() / now.to_spend.pesos_f64() - 1.0;
        if over > at.pace_over {
            let lasts = (now.to_spend.pesos_f64() / now.pace.pesos_f64()).floor() as i64;
            let runs_out = now.start + Duration::days(lasts.max(0));
            tips.push(tip(
                Level::Warn,
                "At this pace the money runs out early",
                format!("You spend {} a day; the payday allows {}. At that pace you would run out around {}, {}% over.", now.pace, now.share, day(runs_out), percent(over)),
            ));
        } else {
            // What the days so far would have allowed, against what you spent.
            let allowed = now.share.pesos_f64() * now.elapsed as f64;
            if allowed > 0.0 && 1.0 - now.spent.pesos_f64() / allowed >= at.under_pace {
                tips.push(tip(Level::Good, "Under pace", format!("You have spent {} against {} the days so far allowed. Whatever you keep rolls to the days after.", now.spent, Money::from_pesos_f64(allowed))));
            }
        }
    }

    if now.elapsed >= 5 {
        let over = now.days_over();
        let fraction = over as f64 / now.elapsed as f64;
        if fraction >= at.days_over_share {
            tips.push(tip(
                Level::Warn,
                "Many days over the day's share",
                format!(
                    "{over} of the last {} days cost more than the {} a day this payday allows.",
                    now.elapsed, now.share
                ),
            ));
        }
    }

    if let Some(spike) = spike(now, at) {
        tips.push(spike);
    }

    if let Some((name, total, fraction)) = now.categories.first()
        && now.categories.len() > 1
        && *fraction >= at.category_share
        && now.spent.pesos_f64() >= at.category_min_pesos
    {
        tips.push(tip(
            Level::Info,
            format!("{name} takes most of it"),
            format!(
                "{name} is {total}, {}% of the {} you spent. A cut there matters most.",
                percent(*fraction),
                now.spent
            ),
        ));
    }

    if now.elapsed >= MIN_DAYS && !now.before.is_empty() {
        let average = now
            .before
            .iter()
            .map(|b| b.per_day.pesos_f64())
            .sum::<f64>()
            / now.before.len() as f64;
        if average > 0.0 {
            let change = now.pace.pesos_f64() / average - 1.0;
            if change >= at.payday_rise {
                tips.push(tip(
                    Level::Warn,
                    "Spending faster than your paydays before",
                    format!(
                        "{} a day, {}% more than the {} a day of your last {} paydays.",
                        now.pace,
                        percent(change),
                        Money::from_pesos_f64(average),
                        now.before.len()
                    ),
                ));
            } else if -change >= at.payday_drop {
                tips.push(tip(
                    Level::Good,
                    "Spending less than your paydays before",
                    format!(
                        "{} a day, {}% less than the {} a day of your last {} paydays.",
                        now.pace,
                        percent(-change),
                        Money::from_pesos_f64(average),
                        now.before.len()
                    ),
                ));
            }
        }
    }

    if let Some(((high, most), (low, least))) = now.extremes()
        && least > 0.0
        && most / least - 1.0 >= at.weekday_gap
    {
        tips.push(tip(
            Level::Info,
            format!("{high} costs the most"),
            format!(
                "{high} averages {}, {low} only {}.",
                Money::from_pesos_f64(most),
                Money::from_pesos_f64(least)
            ),
        ));
    }

    tips.sort_by_key(|t| t.level);
    tips
}

/// The latest day that cost far more than the days before it.
fn spike(now: &Insights, at: &Thresholds) -> Option<Tip> {
    let (latest, earlier) = now.days.split_last()?;
    if earlier.len() < 2 || latest.spent.centavos() <= 0 {
        return None;
    }
    let average = earlier.iter().map(|d| d.spent.pesos_f64()).sum::<f64>() / earlier.len() as f64;
    let gap = latest.spent.pesos_f64() - average;
    (latest.spent.pesos_f64() >= average * at.spike_factor && gap >= at.spike_min_pesos).then(
        || {
            tip(
                Level::Info,
                "A big day",
                format!(
                    "{} cost {}, against {} a day before it.",
                    day(latest.date),
                    latest.spent,
                    Money::from_pesos_f64(average)
                ),
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, day).unwrap()
    }

    /// 1 Nov to 10 Nov, ₱3,000 to spend over its 10 days: ₱300 a day.
    fn period() -> Period {
        Period {
            start: date(1),
            end: date(11),
            income: Money::from_pesos(10_000),
            lines: vec![],
            due: Money::from_pesos(7000),
            left: Money::from_pesos(3000),
            current: true,
        }
    }

    fn spend(day: u32, pesos: i64, category: &str) -> Spend {
        Spend {
            date: date(day),
            amount: Money::from_pesos(pesos),
            category: category.into(),
            note: String::new(),
        }
    }

    fn titles(spends: &[Spend], today: u32) -> Vec<String> {
        let now = insights(&period(), spends, &[], date(today));
        tips(&now, &Thresholds::default())
            .into_iter()
            .map(|t| t.title)
            .collect()
    }

    #[test]
    fn every_day_so_far_is_listed_with_zeros_and_the_pace_follows() {
        let now = insights(
            &period(),
            &[spend(1, 300, "Food"), spend(3, 600, "")],
            &[],
            date(3),
        );
        assert_eq!(now.days.len(), 3);
        assert_eq!(now.days[1].spent, Money::ZERO);
        assert_eq!(
            (now.spent, now.share, now.pace),
            (
                Money::from_pesos(900),
                Money::from_pesos(300),
                Money::from_pesos(300)
            )
        );
        assert_eq!(now.projected, Money::from_pesos(3000));
        assert_eq!(now.categories[0].0, "Other");
    }

    #[test]
    fn a_payday_that_has_not_started_has_no_days() {
        let now = insights(&period(), &[], &[], date(1) - Duration::days(2));
        assert_eq!((now.elapsed, now.days.len()), (0, 0));
        assert_eq!(titles(&[], 1)[0], "Nothing spent yet");
    }

    #[test]
    fn going_over_is_an_alert() {
        let t = tips(
            &insights(&period(), &[spend(1, 3200, "Food")], &[], date(2)),
            &Thresholds::default(),
        );
        assert_eq!(
            (t[0].level, t[0].title.as_str()),
            (Level::Alert, "Over this payday's spending money")
        );
        assert!(t[0].detail.contains("₱200 over"), "{}", t[0].detail);
    }

    #[test]
    fn most_of_it_gone_warns_with_the_numbers() {
        let t = tips(
            &insights(&period(), &[spend(1, 2500, "Food")], &[], date(2)),
            &Thresholds::default(),
        );
        assert_eq!(t[0].title, "Little room left");
        assert!(
            t[0].detail.contains("83.3% of the ₱3,000"),
            "{}",
            t[0].detail
        );
    }

    #[test]
    fn a_fast_pace_says_when_the_money_runs_out() {
        // ₱500 a day against ₱300: out after 6 days, on the 7th.
        let spends: Vec<Spend> = (1..=4).map(|d| spend(d, 500, "Food")).collect();
        let t = tips(
            &insights(&period(), &spends, &[], date(4)),
            &Thresholds::default(),
        );
        let early = t
            .iter()
            .find(|t| t.title.starts_with("At this pace"))
            .expect("runs out early");
        assert!(early.detail.contains("7 Nov"), "{}", early.detail);
    }

    #[test]
    fn being_well_under_the_even_pace_is_good_news() {
        let spends = [
            spend(1, 100, "Food"),
            spend(2, 100, "Food"),
            spend(3, 100, "Food"),
        ];
        assert!(titles(&spends, 3).contains(&"Under pace".to_string()));
        // Not before three days have passed.
        assert!(!titles(&spends[..2], 2).contains(&"Under pace".to_string()));
    }

    #[test]
    fn one_category_taking_most_of_it_is_named_only_when_there_is_enough_to_say() {
        assert!(
            titles(&[spend(1, 400, "Food"), spend(2, 50, "Load")], 2)
                .iter()
                .all(|t| !t.ends_with("takes most of it"))
        );
        assert!(
            titles(&[spend(1, 900, "Food"), spend(2, 100, "Load")], 2)
                .contains(&"Food takes most of it".to_string())
        );
        // A single category is not a finding.
        assert!(
            titles(&[spend(1, 900, "Food")], 2)
                .iter()
                .all(|t| !t.ends_with("takes most of it"))
        );
    }

    #[test]
    fn a_day_far_above_the_others_is_a_big_day() {
        let spends = [
            spend(1, 100, "Food"),
            spend(2, 100, "Food"),
            spend(3, 900, "Other"),
        ];
        assert!(titles(&spends, 3).contains(&"A big day".to_string()));
        let small = [
            spend(1, 10, "Food"),
            spend(2, 10, "Food"),
            spend(3, 90, "Other"),
        ];
        assert!(
            !titles(&small, 3).contains(&"A big day".to_string()),
            "a few pesos more is not a spike"
        );
    }

    #[test]
    fn many_days_over_the_share_warn_after_five_days() {
        let spends: Vec<Spend> = (1..=5).map(|d| spend(d, 400, "Food")).collect();
        assert!(titles(&spends, 5).contains(&"Many days over the day's share".to_string()));
        assert!(!titles(&spends[..4], 4).contains(&"Many days over the day's share".to_string()));
    }

    #[test]
    fn this_payday_is_compared_with_the_ones_before() {
        let earlier = Period {
            start: date(1) - Duration::days(15),
            end: date(1),
            ..period()
        };
        let past = [Past {
            period: earlier,
            spent: Money::from_pesos(1500),
            logged: true,
        }];
        let spends: Vec<Spend> = (1..=4).map(|d| spend(d, 200, "Food")).collect();
        // ₱100 a day before, ₱200 a day now.
        let now = insights(&period(), &spends, &past, date(4));
        assert_eq!(now.before[0].per_day, Money::from_pesos(100));
        assert!(
            tips(&now, &Thresholds::default())
                .iter()
                .any(|t| t.title == "Spending faster than your paydays before")
        );
        let calm: Vec<Spend> = (1..=4).map(|d| spend(d, 50, "Food")).collect();
        assert!(
            tips(
                &insights(&period(), &calm, &past, date(4)),
                &Thresholds::default()
            )
            .iter()
            .any(|t| t.title == "Spending less than your paydays before")
        );
    }

    #[test]
    fn a_payday_with_nothing_logged_is_not_a_cheap_one() {
        let earlier = Period {
            start: date(1) - Duration::days(15),
            end: date(1),
            ..period()
        };
        let past = [Past {
            period: earlier,
            spent: Money::ZERO,
            logged: false,
        }];
        assert!(
            insights(&period(), &[spend(1, 100, "Food")], &past, date(2))
                .before
                .is_empty()
        );
    }

    #[test]
    fn weekday_averages_need_enough_days_and_name_the_dearest() {
        // 2 Nov 2026 is a Monday. Spend ₱600 on every Saturday and ₱100 on the other days, over three weeks.
        let big = Period {
            start: date(1) - Duration::days(14),
            end: date(30),
            left: Money::from_pesos(9000),
            ..period()
        };
        let spends: Vec<Spend> = (-14..=21)
            .map(|offset| date(1) + Duration::days(offset))
            .map(|d| Spend {
                date: d,
                amount: Money::from_pesos(if d.weekday() == Weekday::Sat {
                    600
                } else {
                    100
                }),
                category: "Food".into(),
                note: String::new(),
            })
            .collect();
        let now = insights(&big, &spends, &[], date(22));
        let ((high, most), (_, least)) = now.extremes().expect("five weekdays have an average");
        assert_eq!((high, most, least), (Weekday::Sat, 600.0, 100.0));
        assert!(
            tips(&now, &Thresholds::default())
                .iter()
                .any(|t| t.title == "Sat costs the most")
        );
    }

    #[test]
    fn thresholds_come_from_the_file_and_default_when_missing() {
        let at: Thresholds = toml::from_str("near_limit = 0.5").unwrap();
        assert_eq!(
            (at.near_limit, at.pace_over),
            (0.5, Thresholds::default().pace_over)
        );
        let t = tips(
            &insights(&period(), &[spend(1, 1600, "Food")], &[], date(2)),
            &at,
        );
        assert_eq!(t[0].title, "Little room left");
    }
}
