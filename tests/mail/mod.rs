//! Mail as meolli writes it when the human answers on Discord.

use serde_json::{Value, json};

/// Now as pager writes it.
pub fn utc_now() -> String {
    let now = gaebu::model::now_ms();
    let (days, ms) = (now / 86_400_000, now % 86_400_000);
    // Days since 1970 to a date, one year and then one month at a time.
    let leap = |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let (mut year, mut left) = (1970, days);
    while left >= 365 + u64::from(leap(year)) {
        left -= 365 + u64::from(leap(year));
        year += 1;
    }
    let february = 28 + u64::from(leap(year));
    let mut month = 1;
    for days in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if left < days {
            break;
        }
        left -= days;
        month += 1;
    }
    let (s, ms) = (ms / 1000, ms % 1000);
    format!(
        "{year}-{month:02}-{:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        left + 1,
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// The line in which meolli names the human as the writer.
pub const WROTE: &str = "meolli user: your user wrote this.";
const PRESSED: &str = "meolli room: your user pressed this in your room.";

/// The body of a mail with what the human typed.
pub fn wrote(text: &str) -> String {
    let quoted = text.replace('\n', "\n> ");
    format!(
        "meolli message from Owner (Discord) in c1@discord\n{WROTE}\n> {quoted}\nAttachment: https://example.com/a.png"
    )
}

/// The body of a mail with what the human pressed on a card.
pub fn pressed(name: &str, context: Value) -> String {
    let event = json!({"version":"1.0","action":
        {"name":name,"surfaceId":"s","context":context,"timestamp":utc_now()}});
    format!(
        "meolli action {name:?} on surface s from Owner (Discord)\n{PRESSED}\n<a2ui-event>\n{event}\n</a2ui-event>"
    )
}
