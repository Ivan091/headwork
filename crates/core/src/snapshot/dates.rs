//! The calendar arithmetic of the snapshot.

use crate::backlog::BacklogDate;

const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn parts(text: &str) -> (i64, i64, i64) {
    let mut numbers = text.split('-').map(|part| part.parse().unwrap_or(0));
    let mut next = || numbers.next().unwrap_or(0);
    (next(), next(), next())
}

/// Days since 1970-01-01.
pub(super) fn day_number(date: &BacklogDate) -> i64 {
    let (year, month, day) = parts(date.as_str());
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn month_name(month: i64) -> &'static str {
    usize::try_from(month - 1)
        .ok()
        .and_then(|at| MONTHS.get(at))
        .copied()
        .unwrap_or("?")
}

/// `Sat 2 Jan`.
pub(super) fn short(date: &BacklogDate) -> String {
    let (_, month, day) = parts(date.as_str());
    let weekday = usize::try_from(day_number(date).rem_euclid(7))
        .ok()
        .and_then(|at| WEEKDAYS.get(at))
        .copied()
        .unwrap_or("?");
    format!("{weekday} {day} {}", month_name(month))
}

/// How far `date` is from `today`, in words.
pub(super) fn distance(date: &BacklogDate, today: i64) -> String {
    match day_number(date) - today {
        0 => "today".to_owned(),
        1 => "tomorrow".to_owned(),
        days if days > 1 => format!("in {days} d"),
        days => format!("overdue {} d", -days),
    }
}

/// `1 Jan 2027, 04:29` from `2027-01-01 04:29:00`; the text itself when it does not read as one.
pub(super) fn title(generated_at: &str) -> String {
    let (date, time) = generated_at.split_once(' ').unwrap_or((generated_at, ""));
    let Ok(date) = BacklogDate::parse(date) else {
        return generated_at.to_owned();
    };
    let (year, month, day) = parts(date.as_str());
    let time: String = time.chars().take(5).collect();
    format!("{day} {} {year}, {time}", month_name(month))
}
