//! Time zone operations of Temporal over `builtins::timezone` (ICU): the
//! offset at an instant, the instants of a wall-clock time, and offset
//! transitions. A zone is its identifier: an offset (`+05:30`) or an
//! IANA name as the database spells it. `Err(())` is a `RangeError`.

use super::iso::{self, IsoDate, IsoDateTime, NS_PER_DAY};
use crate::builtins::timezone;

/// Disambiguation of a wall-clock time that is skipped or repeated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Disambiguation {
    Compatible,
    Earlier,
    Later,
    Reject,
}

/// The offset in nanoseconds of an offset zone identifier.
pub(crate) fn fixed_offset_ns(id: &str) -> Option<i128> {
    let b = id.as_bytes();
    if b.len() != 6 || !(b[0] == b'+' || b[0] == b'-') || b[3] != b':' {
        return None;
    }
    let h: i128 = id.get(1..3)?.parse().ok()?;
    let m: i128 = id.get(4..6)?.parse().ok()?;
    let ns = (h * 60 + m) * 60_000_000_000;
    Some(if b[0] == b'-' { -ns } else { ns })
}

pub(crate) fn is_offset_zone(id: &str) -> bool {
    id.starts_with('+') || id.starts_with('-')
}

/// FormatOffsetTimeZoneIdentifier.
pub(crate) fn format_offset_minutes(minutes: i64) -> String {
    let sign = if minutes < 0 { '-' } else { '+' };
    let a = minutes.abs();
    format!("{sign}{:02}:{:02}", a / 60, a % 60)
}

/// GetOffsetNanosecondsFor.
pub(crate) fn offset_ns(id: &str, epoch_ns: i128) -> i128 {
    if let Some(fixed) = fixed_offset_ns(id) {
        return fixed;
    }
    let ms = epoch_ns.div_euclid(1_000_000) as f64;
    match timezone::offset_ms(id, ms) {
        Some(offset) => (offset as i128) * 1_000_000,
        None => 0,
    }
}

/// GetISODateTimeFor.
pub(crate) fn date_time_for(id: &str, epoch_ns: i128) -> IsoDateTime {
    iso::date_time_from_epoch_ns(epoch_ns + offset_ns(id, epoch_ns))
}

/// GetPossibleEpochNanoseconds.
pub(crate) fn possible_epoch_ns(id: &str, dt: IsoDateTime) -> Result<Vec<i128>, ()> {
    // Far outside the range of instants; the exact check is on the result.
    if dt.date.year.abs() > 300_000 {
        return Err(());
    }
    let local = iso::utc_epoch_ns(dt);
    let mut out: Vec<i128> = Vec::with_capacity(2);
    if let Some(fixed) = fixed_offset_ns(id) {
        out.push(local - fixed);
    } else {
        let mut offsets = [
            offset_ns(id, local - NS_PER_DAY),
            offset_ns(id, local),
            offset_ns(id, local + NS_PER_DAY),
        ];
        offsets.sort_unstable();
        for (k, &o) in offsets.iter().enumerate() {
            if k > 0 && offsets[k - 1] == o {
                continue;
            }
            let candidate = local - o;
            if offset_ns(id, candidate) == o {
                out.push(candidate);
            }
        }
        out.sort_unstable();
        out.dedup();
    }
    if out.iter().any(|&ns| !iso::is_valid_epoch_ns(ns)) {
        return Err(());
    }
    Ok(out)
}

/// DisambiguatePossibleEpochNanoseconds.
pub(crate) fn disambiguate(
    possible: &[i128],
    id: &str,
    dt: IsoDateTime,
    disambiguation: Disambiguation,
) -> Result<i128, ()> {
    match possible.len() {
        1 => return Ok(possible[0]),
        0 => {}
        n => {
            return match disambiguation {
                Disambiguation::Earlier | Disambiguation::Compatible => Ok(possible[0]),
                Disambiguation::Later => Ok(possible[n - 1]),
                Disambiguation::Reject => Err(()),
            };
        }
    }
    if disambiguation == Disambiguation::Reject {
        return Err(());
    }
    let epoch = iso::utc_epoch_ns(dt);
    let day_before = epoch - NS_PER_DAY;
    let day_after = epoch + NS_PER_DAY;
    if !iso::is_valid_epoch_ns(day_before) || !iso::is_valid_epoch_ns(day_after) {
        return Err(());
    }
    let offset_before = offset_ns(id, day_before);
    let offset_after = offset_ns(id, day_after);
    let ns = offset_after - offset_before;
    if disambiguation == Disambiguation::Earlier {
        let earlier = iso::add_ns_to_date_time(dt, -ns).ok_or(())?;
        let p = possible_epoch_ns(id, earlier)?;
        return p.first().copied().ok_or(());
    }
    let later = iso::add_ns_to_date_time(dt, ns).ok_or(())?;
    let p = possible_epoch_ns(id, later)?;
    p.last().copied().ok_or(())
}

/// GetEpochNanosecondsFor.
pub(crate) fn epoch_ns_for(id: &str, dt: IsoDateTime, d: Disambiguation) -> Result<i128, ()> {
    let possible = possible_epoch_ns(id, dt)?;
    disambiguate(&possible, id, dt, d)
}

/// GetStartOfDay.
pub(crate) fn start_of_day(id: &str, date: IsoDate) -> Result<i128, ()> {
    let dt = IsoDateTime {
        date,
        time: iso::MIDNIGHT,
    };
    let possible = possible_epoch_ns(id, dt)?;
    if let Some(&first) = possible.first() {
        return Ok(first);
    }
    let day_before = iso::utc_epoch_ns(dt) - NS_PER_DAY;
    match transition(id, day_before, true) {
        Some(t) => Ok(t),
        None => Err(()),
    }
}

/// GetNamedTimeZoneNextTransition / PreviousTransition (`None` for an
/// offset zone or when there is none within the limits).
pub(crate) fn transition(id: &str, epoch_ns: i128, next: bool) -> Option<i128> {
    if is_offset_zone(id) {
        return None;
    }
    let zone = timezone::zone(id)?;
    let ms = if next {
        epoch_ns.div_euclid(1_000_000)
    } else {
        // Strictly before `epoch_ns`: from the next whole millisecond.
        -((-epoch_ns).div_euclid(1_000_000))
    };
    let found = zone.offset_transition_ms(ms as f64, next)?;
    let ns = (found as i128) * 1_000_000;
    if next && ns <= epoch_ns || !next && ns >= epoch_ns {
        return None;
    }
    iso::is_valid_epoch_ns(ns).then_some(ns)
}
