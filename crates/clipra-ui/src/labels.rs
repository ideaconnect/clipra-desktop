//! How numbers read in the interface, as the design shows them: durations ("0:42"), timecodes
//! ("00:07.12"), format badges ("16:9 · 4K", "Mosaic 2×2 · 2K") and "Edited 2 h ago" (mobile
//! `HomeFormat.kt` and `HomeScreen.kt`).

use clipra_model::{Format, Layout};
use clipra_platform::FileType;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::tr::{fill_named, tr, tr_n, trf};

/// "0:42", "1:18", "1:02:05": minutes and seconds (hours when needed), rounded down (mobile
/// `formatDuration`).
pub fn duration(us: i64) -> String {
    let total = (us.max(0) / 1_000_000) as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// "00:07.12": minutes, seconds and hundredths, as the transport shows the playhead. Timecodes
/// keep the point in every language.
pub fn timecode(us: i64) -> String {
    let us = us.max(0);
    let hundredths = us / 10_000;
    let (m, s, c) = (hundredths / 6000, hundredths / 100 % 60, hundredths % 100);
    format!("{m:02}:{s:02}.{c:02}")
}

/// "9.2 s": a clip's length in the inspector (Polish "9,2 s").
pub fn seconds(us: i64) -> String {
    trf("{} s", &[&crate::tr::decimal(us as f64 / 1e6, 1)])
}

/// "9.2 seconds", for screen readers.
pub fn seconds_spoken(us: i64) -> String {
    let tenths = (us.max(0) + 50_000) / 100_000;
    if tenths % 10 == 0 {
        tr_n("{n} second", "{n} seconds", tenths / 10)
    } else {
        trf(
            "{} seconds",
            &[&crate::tr::decimal(tenths as f64 / 10.0, 1)],
        )
    }
}

/// The name of a mosaic layout ("Split 2", "2×2").
pub fn layout_name(layout: Layout) -> String {
    match layout {
        Layout::Single => tr("Single"),
        Layout::Split2 => tr("Split 2"),
        Layout::Split3 => tr("Split 3"),
        Layout::Grid2x2 => "2×2".into(),
        Layout::Grid3x3 => "3×3".into(),
    }
}

/// The name of a file type in a file dialog's list ("Videos", Polish "Filmy"); the dialogs take
/// it with their title (`clipra_platform::pick_files`).
pub fn file_type(file_type: FileType) -> String {
    match file_type {
        FileType::Media => tr("Media"),
        FileType::Videos => tr("Videos"),
        FileType::Photos => tr("Photos"),
        FileType::Sounds => tr("Sounds"),
        FileType::Project => tr("Clipra project"),
        FileType::Lut => tr("LUT"),
        FileType::Subtitles => tr("Subtitles"),
    }
}

/// The format badge of a project: "16:9 · 4K", or "Mosaic 2×2 · 2K" for split screens.
pub fn format_badge(format: &Format) -> String {
    let resolution = format.resolution.label();
    match format.layout {
        Layout::Single => format!("{} · {resolution}", format.ratio.label()),
        layout => trf("Mosaic {} · {}", &[&layout_name(layout), &resolution]),
    }
}

/// Whether the preview plays proxies (ADR 0004, point 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proxies {
    /// None in use: the preview plays the originals.
    None,
    /// Some are being made.
    Making,
    /// Some play in the preview.
    InUse,
}

/// The editor header's format line (mobile `formatLine`): "16:9 · 3840×2160 · 30 fps ·
/// auto-saved", with "proxies" or "making proxies" before "auto-saved" while proxies are in use.
pub fn format_line(format: &Format, proxies: Proxies) -> String {
    let size = format.output_size();
    let (ratio, fps) = (format.ratio.label(), format.frame_rate.fps());
    let state = match proxies {
        Proxies::None => {
            return trf(
                "{} · {}×{} · {} fps · auto-saved",
                &[&ratio, &size.width, &size.height, &fps],
            );
        }
        Proxies::Making => tr("making proxies"),
        Proxies::InUse => tr("proxies"),
    };
    trf(
        "{} · {}×{} · {} fps · {} · auto-saved",
        &[&ratio, &size.width, &size.height, &fps, &state],
    )
}

/// How long ago a project was edited (mobile `EditedAgo`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditedAgo {
    JustNow,
    Minutes(i64),
    Hours(i64),
    Yesterday,
    Days(i64),
    LastWeek,
    On(Date),
}

impl EditedAgo {
    /// Under a minute: just now. Under an hour: minutes. Earlier today: hours. The calendar day
    /// before: yesterday. Then days up to a week, "last week" up to two, and the date.
    pub fn of(now_millis: i64, then_millis: i64, zone: &TimeZone) -> Self {
        let minutes = (now_millis - then_millis).max(0) / 60_000;
        let date = |ms: i64| {
            Timestamp::from_millisecond(ms)
                .unwrap_or(Timestamp::UNIX_EPOCH)
                .to_zoned_datetime(zone.clone())
                .date()
        };
        let (today, day) = (date(now_millis), date(then_millis));
        let days = day.until(today).map_or(0, |s| s.get_days() as i64);
        match () {
            _ if minutes < 1 => Self::JustNow,
            _ if minutes < 60 => Self::Minutes(minutes),
            _ if days <= 0 => Self::Hours(minutes / 60),
            _ if days == 1 => Self::Yesterday,
            _ if days < 7 => Self::Days(days),
            _ if days < 14 => Self::LastWeek,
            _ => Self::On(day),
        }
    }

    /// "Edited 2 h ago".
    pub fn text(self) -> String {
        match self {
            Self::JustNow => tr("Edited just now"),
            Self::Minutes(n) => trf("Edited {} min ago", &[&n]),
            Self::Hours(n) => trf("Edited {} h ago", &[&n]),
            Self::Yesterday => tr("Edited yesterday"),
            Self::Days(n) => tr_n("Edited {n} day ago", "Edited {n} days ago", n),
            Self::LastWeek => tr("Edited last week"),
            Self::On(date) => trf("Edited {}", &[&medium_date(date)]),
        }
    }
}

/// "Edited 2 h ago", in the system's time zone.
pub fn edited(when: std::time::SystemTime, now: std::time::SystemTime) -> String {
    let millis = |t: std::time::SystemTime| {
        t.duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64)
    };
    EditedAgo::of(millis(now), millis(when), &TimeZone::system()).text()
}

/// "Nov 30, 2026" in English, "30 lis 2026" in Polish (Java's medium localized date).
pub fn medium_date(date: Date) -> String {
    let month = match date.month() {
        1 => tr("Jan"),
        2 => tr("Feb"),
        3 => tr("Mar"),
        4 => tr("Apr"),
        5 => tr("May"),
        6 => tr("Jun"),
        7 => tr("Jul"),
        8 => tr("Aug"),
        9 => tr("Sep"),
        10 => tr("Oct"),
        11 => tr("Nov"),
        _ => tr("Dec"),
    };
    fill_named(
        &tr("{month} {day}, {year}"),
        &[
            ("month", month),
            ("day", date.day().to_string()),
            ("year", date.year().to_string()),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{AspectRatio, Resolution};

    /// Every file dialog lists its file types in the interface language: the names Clipra
    /// passes for each kind, in English and in Polish.
    #[test]
    fn file_dialogs_name_their_types() {
        use clipra_platform::FileKind;
        let names = [
            (FileType::Media, "Media", "Multimedia"),
            (FileType::Videos, "Videos", "Filmy"),
            (FileType::Photos, "Photos", "Zdjęcia"),
            (FileType::Sounds, "Sounds", "Dźwięki"),
            (FileType::Project, "Clipra project", "Projekt Clipry"),
            (FileType::Lut, "LUT", "LUT"),
            (FileType::Subtitles, "Subtitles", "Napisy"),
        ];
        for kind in FileKind::ALL {
            for &t in kind.types() {
                let (_, english, polish) = names
                    .iter()
                    .find(|(n, ..)| *n == t)
                    .unwrap_or_else(|| panic!("{kind:?} lists {t:?}, which has no name here"));
                assert_eq!(file_type(t), *english, "{kind:?}");
                assert_eq!(crate::tr::in_polish(|| file_type(t)), *polish, "{kind:?}");
            }
        }
    }

    #[test]
    fn durations_and_timecodes() {
        assert_eq!(duration(42_000_000), "0:42");
        assert_eq!(duration(78_900_000), "1:18");
        assert_eq!(duration(3_725_000_000), "1:02:05");
        assert_eq!(timecode(7_120_000), "00:07.12");
        assert_eq!(timecode(42_000_000), "00:42.00");
        assert_eq!(seconds(9_240_000), "9.2 s");
        assert_eq!(seconds_spoken(9_240_000), "9.2 seconds");
        assert_eq!(seconds_spoken(1_000_000), "1 second");
    }

    #[test]
    fn badges_and_lines() {
        let f = Format {
            ratio: AspectRatio::Landscape16x9,
            resolution: Resolution::Uhd,
            ..Format::default()
        };
        assert_eq!(format_badge(&f), "16:9 · 4K");
        assert_eq!(
            format_line(&f, Proxies::InUse),
            "16:9 · 3840×2160 · 30 fps · proxies · auto-saved"
        );
        assert_eq!(
            format_line(&f, Proxies::Making),
            "16:9 · 3840×2160 · 30 fps · making proxies · auto-saved"
        );
        assert_eq!(
            format_line(&f, Proxies::None),
            "16:9 · 3840×2160 · 30 fps · auto-saved"
        );
        let m = Format {
            layout: Layout::Grid2x2,
            resolution: Resolution::Qhd,
            ..f
        };
        assert_eq!(format_badge(&m), "Mosaic 2×2 · 2K");
        let s = Format {
            layout: Layout::Split2,
            ..f
        };
        assert_eq!(format_badge(&s), "Mosaic Split 2 · 4K");
    }

    /// Mobile `HomeFormatTest.editedAgoBuckets` and `aClockSetBackwardsCountsAsJustNow`.
    #[test]
    fn edited_ago_buckets() {
        let zone = TimeZone::UTC;
        let millis = |y, mo, d, h, mi| {
            jiff::civil::date(y, mo, d)
                .at(h, mi, 0, 0)
                .to_zoned_datetime(zone.clone())
                .unwrap()
                .timestamp()
                .as_millisecond()
        };
        let now = millis(2026, 10, 28, 18, 30);
        let ago = |then: i64| EditedAgo::of(now, then, &zone);
        let (minute, hour, day) = (60_000, 3_600_000, 86_400_000);
        assert_eq!(ago(now - 30_000), EditedAgo::JustNow);
        assert_eq!(ago(now - 5 * minute), EditedAgo::Minutes(5));
        assert_eq!(ago(now - 2 * hour), EditedAgo::Hours(2));
        // Still today: hours, even if many.
        assert_eq!(ago(now - 18 * hour - 20 * minute), EditedAgo::Hours(18));
        // The calendar day before, even if under 24 hours ago.
        assert_eq!(ago(millis(2026, 10, 27, 23, 0)), EditedAgo::Yesterday);
        assert_eq!(ago(now - 3 * day), EditedAgo::Days(3));
        assert_eq!(ago(now - 8 * day), EditedAgo::LastWeek);
        assert_eq!(
            ago(now - 27 * day),
            EditedAgo::On(jiff::civil::date(2026, 10, 1))
        );
        assert_eq!(ago(now + 3 * minute), EditedAgo::JustNow);
    }

    /// Mobile `HomeFormatTest.durationsAsTheDesignShowsThem`, and the English texts.
    #[test]
    fn durations_and_texts() {
        assert_eq!(duration(0), "0:00");
        assert_eq!(duration(78_400_000), "1:18");
        assert_eq!(duration(125_000_000), "2:05");
        assert_eq!(duration(3_723_000_000), "1:02:03");
        assert_eq!(EditedAgo::Minutes(5).text(), "Edited 5 min ago");
        assert_eq!(EditedAgo::Days(1).text(), "Edited 1 day ago");
        assert_eq!(EditedAgo::Days(3).text(), "Edited 3 days ago");
        assert_eq!(
            EditedAgo::On(jiff::civil::date(2026, 10, 1)).text(),
            "Edited Oct 1, 2026"
        );
    }
}
