//! `W#N` in the day-of-month field: the Nth business day of the month, where a
//! business day is Monday to Friday. Public holidays are not known.
//!
//! The form follows `day#N` of Quartz (`6#3`, the third Friday) and stays
//! clear of its `15W` (the business day nearest to the 15th), which is another
//! question and is not supported.

/// Most business days a month can have: 31 days that start on a Monday, Tuesday or Wednesday.
pub(super) const MAX_ORDINAL: u32 = 23;

/// One item of the day-of-month list: `Some(n)` for `W#n`, `None` for an item
/// without a `W`, which the caller parses as plain days.
///
/// # Errors
/// Any other use of `W` (`W2`, `2W`, `LW`, `W#0`, `W#24`, a range or a step).
pub(super) fn parse_item(part: &str) -> Result<Option<u32>, String> {
    if !part.contains(['W', 'w']) {
        return Ok(None);
    }
    part.strip_prefix("W#")
        .or_else(|| part.strip_prefix("w#"))
        .and_then(|ordinal| ordinal.parse().ok())
        .filter(|ordinal| (1..=MAX_ORDINAL).contains(ordinal))
        .map(Some)
        .ok_or_else(|| format!("`{part}`: the Nth business day of a month is `W#N` with N from 1 to 23"))
}

/// Which business day of its month a date is, given its day of month and its
/// day of week (0 = Sunday). `None` on a Saturday or Sunday.
pub(super) fn ordinal(day: u32, weekday: u32) -> Option<u32> {
    let is_business_day = |weekday: u32| !matches!(weekday % 7, 0 | 6);
    if !is_business_day(weekday) {
        return None;
    }
    // Walk back from the date to the 1st: 35 keeps the subtraction above zero.
    let count = (0..day).filter(|back| is_business_day(weekday + 35 - back)).count();
    u32::try_from(count).ok()
}

#[cfg(test)]
mod tests {
    use super::super::CronExpr;
    use super::super::tz::{Zone, days_from_civil};
    use super::*;

    fn utc(year: i64, month: u32, day: u32, hour: u32, minute: u32) -> i64 {
        days_from_civil(year, month, day) * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60
    }

    /// Fires of `expression` in UTC after `after`, as `(year, month, day)`.
    fn fire_days(expression: &str, mut after: i64, count: usize) -> Vec<(i64, u32, u32)> {
        let expr = CronExpr::parse(expression).unwrap();
        let mut days = Vec::new();
        for _ in 0..count {
            after = expr.next_after(after, &Zone::utc()).unwrap();
            days.push(super::super::tz::civil_from_days(after.div_euclid(86_400)));
        }
        days
    }

    #[test]
    fn parses_the_ordinal() {
        assert_eq!(parse_item("W#2"), Ok(Some(2)));
        assert_eq!(parse_item("w#23"), Ok(Some(23)));
        assert_eq!(parse_item("15"), Ok(None));
        assert_eq!(parse_item("*/2"), Ok(None));
    }

    #[test]
    fn rejects_other_uses_of_w() {
        for bad in ["W2", "2W", "15W", "LW", "W", "W#", "W#0", "W#24", "W#-1", "W#1-W#3", "W#2/2", "W#x", "1-W#2"] {
            let error = CronExpr::parse(&format!("0 8 {bad} * *")).unwrap_err();
            assert!(error.contains("`W#N`") && error.contains(bad), "{bad}: {error}");
            assert!(error.ends_with(&format!("from 1 to {MAX_ORDINAL}")), "{error}");
        }
        // `W` belongs to the day-of-month field only.
        assert!(CronExpr::parse("0 8 * * W#2").is_err());
        assert!(CronExpr::parse("0 8 * W#2 *").is_err());
    }

    #[test]
    fn ordinal_of_a_date() {
        // A month that starts on a Monday (weekday 1).
        assert_eq!(ordinal(1, 1), Some(1));
        assert_eq!(ordinal(5, 5), Some(5));
        assert_eq!(ordinal(6, 6), None);
        assert_eq!(ordinal(7, 0), None);
        assert_eq!(ordinal(8, 1), Some(6));
        assert_eq!(ordinal(31, 3), Some(MAX_ORDINAL));
        // A month that starts on a Saturday: the 3rd is its first business day.
        assert_eq!(ordinal(1, 6), None);
        assert_eq!(ordinal(3, 1), Some(1));
        assert_eq!(ordinal(31, 1), Some(21));
    }

    #[test]
    fn second_business_day_by_how_the_month_starts() {
        // 2026-08-01 is a Saturday, 2026-11-01 a Sunday, 2026-12-01 a Tuesday.
        assert_eq!(fire_days("0 8 W#2 8 *", utc(2026, 1, 1, 0, 0), 1), [(2026, 8, 4)]);
        assert_eq!(fire_days("0 8 W#2 11 *", utc(2026, 1, 1, 0, 0), 1), [(2026, 11, 3)]);
        assert_eq!(fire_days("0 8 W#2 12 *", utc(2026, 1, 1, 0, 0), 1), [(2026, 12, 2)]);
        // 2027-01-01 is a Friday: the second business day is the Monday after.
        assert_eq!(fire_days("0 8 W#1,W#2 1 *", utc(2026, 12, 31, 0, 0), 2), [(2027, 1, 1), (2027, 1, 4)]);
    }

    #[test]
    fn crosses_the_year() {
        let expr = CronExpr::parse("0 8 W#2 * *").unwrap();
        let december = utc(2026, 12, 2, 8, 0);
        assert_eq!(expr.next_after(utc(2026, 12, 2, 7, 59), &Zone::utc()), Some(december));
        assert_eq!(expr.next_after(december, &Zone::utc()), Some(utc(2027, 1, 4, 8, 0)));
        assert_eq!(
            fire_days("0 8 W#2 * *", december, 4),
            [(2027, 1, 4), (2027, 2, 2), (2027, 3, 2), (2027, 4, 2)],
            "the 2nd, 3rd or 4th of the month"
        );
    }

    #[test]
    fn a_month_with_fewer_business_days_is_skipped() {
        // December 2026 and March 2027 have 23 business days, the months between have 21 and 20.
        assert_eq!(fire_days("0 8 W#23 * *", utc(2026, 12, 1, 0, 0), 2), [(2026, 12, 31), (2027, 3, 31)]);
        // February never has more than 21.
        let never = CronExpr::parse("0 8 W#22 2 *").unwrap();
        assert_eq!(never.next_after(utc(2026, 1, 1, 0, 0), &Zone::utc()), None);
    }

    #[test]
    fn counts_days_of_the_schedule_zone() {
        // 2027-02-01 is a Monday: 05:00 in +07:00 is 22:00 UTC on January 31, a Sunday in UTC.
        let jakarta = Zone::load("+07:00").unwrap();
        let expr = CronExpr::parse("0 5 W#1 * *").unwrap();
        assert_eq!(expr.next_after(utc(2027, 1, 20, 0, 0), &jakarta), Some(utc(2027, 1, 31, 22, 0)));
        // 23:30 in -08:00 on Friday 2027-01-01 is 07:30 UTC on Saturday.
        let pacific = Zone::load("-08:00").unwrap();
        let expr = CronExpr::parse("30 23 W#1 * *").unwrap();
        assert_eq!(expr.next_after(utc(2026, 12, 25, 0, 0), &pacific), Some(utc(2027, 1, 2, 7, 30)));
    }

    #[test]
    fn combines_with_days_and_the_day_of_week() {
        // In a list with plain days: the 1st and the second business day.
        assert_eq!(fire_days("0 8 1,W#2 11 *", utc(2026, 1, 1, 0, 0), 2), [(2026, 11, 1), (2026, 11, 3)]);
        // With a day of week either may match, as for plain days (2026-11-01 is a Sunday).
        assert_eq!(
            fire_days("0 8 W#2 11 sun", utc(2026, 1, 1, 0, 0), 3),
            [(2026, 11, 1), (2026, 11, 3), (2026, 11, 8)]
        );
    }
}
