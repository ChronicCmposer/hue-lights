use crate::SchedulerError;

fn invalid_timestamp(message: impl Into<String>) -> SchedulerError {
    SchedulerError::Validation(message.into())
}

fn is_leap_year(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month_offset = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * month_offset + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year_base = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { year_base + 1 } else { year_base };
    (year, month, day)
}

fn parse_component(
    bytes: &[u8],
    start: usize,
    len: usize,
    name: &str,
) -> Result<u32, SchedulerError> {
    let end = start
        .checked_add(len)
        .ok_or_else(|| invalid_timestamp("timestamp is out of range"))?;
    let slice = bytes
        .get(start..end)
        .ok_or_else(|| invalid_timestamp("timestamp is truncated"))?;
    let mut value = 0u32;
    for byte in slice {
        if !byte.is_ascii_digit() {
            return Err(invalid_timestamp(format!(
                "timestamp {name} must contain only digits"
            )));
        }
        value = value * 10 + u32::from(byte - b'0');
    }
    Ok(value)
}

pub fn format_utc_ms(epoch_ms: u64) -> String {
    let millis = epoch_ms % 1000;
    let total_seconds = (epoch_ms / 1000) as i64;
    let days = total_seconds.div_euclid(86_400);
    let seconds_of_day = total_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    let second = seconds_of_day % 60;
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"
    )
}

pub fn parse_utc_timestamp(value: &str) -> Result<u64, SchedulerError> {
    let bytes = value.as_bytes();
    if bytes.len() < 20 {
        return Err(invalid_timestamp(
            "timestamp must use YYYY-MM-DDTHH:MM:SS[.mmm] followed by Z or a +/-HH:MM offset",
        ));
    }
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' || bytes[13] != b':' || bytes[16] != b':' {
        return Err(invalid_timestamp(
            "timestamp must use YYYY-MM-DDTHH:MM:SS[.mmm] followed by Z or a +/-HH:MM offset",
        ));
    }
    let year = parse_component(bytes, 0, 4, "year")?;
    let month = parse_component(bytes, 5, 2, "month")?;
    let day = parse_component(bytes, 8, 2, "day")?;
    let hour = parse_component(bytes, 11, 2, "hour")?;
    let minute = parse_component(bytes, 14, 2, "minute")?;
    let second = parse_component(bytes, 17, 2, "second")?;
    if year < 1970 {
        return Err(invalid_timestamp(
            "timestamp must not precede 1970-01-01T00:00:00Z",
        ));
    }
    if !(1..=12).contains(&month) {
        return Err(invalid_timestamp("timestamp month must be 01 through 12"));
    }
    let max_day = days_in_month(year, month);
    if day == 0 || day > max_day {
        return Err(invalid_timestamp(format!(
            "timestamp day must be 01 through {max_day:02} for that month"
        )));
    }
    if hour > 23 {
        return Err(invalid_timestamp("timestamp hour must be 00 through 23"));
    }
    if minute > 59 {
        return Err(invalid_timestamp("timestamp minute must be 00 through 59"));
    }
    if second > 59 {
        return Err(invalid_timestamp("timestamp second must be 00 through 59"));
    }
    let mut cursor = 19;
    let mut fraction_ms = 0i128;
    if bytes.get(cursor) == Some(&b'.') {
        cursor += 1;
        let fraction_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        let fraction_len = cursor - fraction_start;
        if fraction_len == 0 || fraction_len > 3 {
            return Err(invalid_timestamp(
                "timestamp fractional seconds must contain one to three digits",
            ));
        }
        let fraction = parse_component(bytes, fraction_start, fraction_len, "fraction")?;
        let scale = match fraction_len {
            1 => 100,
            2 => 10,
            _ => 1,
        };
        fraction_ms = i128::from(fraction * scale);
    }
    let suffix = &bytes[cursor..];
    let offset_seconds: i128 = if suffix == b"Z" {
        0
    } else if suffix.len() == 6
        && (suffix[0] == b'+' || suffix[0] == b'-')
        && suffix[3] == b':'
    {
        let offset_hour = parse_component(suffix, 1, 2, "offset hour")?;
        let offset_minute = parse_component(suffix, 4, 2, "offset minute")?;
        if offset_hour > 23 {
            return Err(invalid_timestamp("timestamp offset hour must be 00 through 23"));
        }
        if offset_minute > 59 {
            return Err(invalid_timestamp(
                "timestamp offset minute must be 00 through 59",
            ));
        }
        let offset = i128::from(offset_hour) * 3600 + i128::from(offset_minute) * 60;
        if suffix[0] == b'+' {
            offset
        } else {
            -offset
        }
    } else {
        return Err(invalid_timestamp(
            "timestamp must end with Z or a +/-HH:MM offset",
        ));
    };
    let days = days_from_civil(i64::from(year), month, day);
    let local_seconds = i128::from(days) * 86_400
        + i128::from(hour) * 3600
        + i128::from(minute) * 60
        + i128::from(second);
    let utc_seconds = local_seconds - offset_seconds;
    if utc_seconds < 0 {
        return Err(invalid_timestamp(
            "timestamp must not precede 1970-01-01T00:00:00Z",
        ));
    }
    let total_ms = utc_seconds
        .checked_mul(1000)
        .and_then(|seconds| seconds.checked_add(fraction_ms))
        .ok_or_else(|| invalid_timestamp("timestamp is out of range"))?;
    u64::try_from(total_ms).map_err(|_| invalid_timestamp("timestamp is out of range"))
}
