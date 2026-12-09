//! What Spotlight knows of a file beyond its name and dates, as Finder's
//! "More Info" shows it: a picture's camera, a song's album, a video's codecs.

use crate::details::Property;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_foundation::{
    NSArray, NSDate, NSDateFormatter, NSDateFormatterStyle, NSMetadataItem, NSNumber, NSNumberFormatter,
    NSNumberFormatterStyle, NSString, NSURL,
};
use std::path::Path;

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    /// The attribute's name in the user's language, or null. Toll-free
    /// bridged: a CFStringRef is an NSString.
    fn MDSchemaCopyDisplayNameForAttribute(name: *const NSString) -> *mut NSString;
}

#[derive(Clone, Copy)]
enum Shown {
    Text,
    Number,
    /// A year, or a track number: without separators.
    Whole,
    Seconds,
    BitRate,
    Hertz,
    Millimetres,
    FNumber,
    Exposure,
    Iso,
}

/// In Finder's order. Those the details pane shows anyway are left out.
const DETAILS: [(&str, Shown); 31] = [
    ("kMDItemTitle", Shown::Text),
    ("kMDItemAuthors", Shown::Text),
    ("kMDItemAlbum", Shown::Text),
    ("kMDItemComposer", Shown::Text),
    ("kMDItemMusicalGenre", Shown::Text),
    ("kMDItemRecordingYear", Shown::Whole),
    ("kMDItemAudioTrackNumber", Shown::Whole),
    ("kMDItemPixelWidth", Shown::Number),
    ("kMDItemPixelHeight", Shown::Number),
    ("kMDItemDurationSeconds", Shown::Seconds),
    ("kMDItemCodecs", Shown::Text),
    ("kMDItemVideoBitRate", Shown::BitRate),
    ("kMDItemAudioBitRate", Shown::BitRate),
    ("kMDItemAudioSampleRate", Shown::Hertz),
    ("kMDItemAudioChannelCount", Shown::Number),
    ("kMDItemBitsPerSample", Shown::Number),
    ("kMDItemColorSpace", Shown::Text),
    ("kMDItemProfileName", Shown::Text),
    ("kMDItemAcquisitionMake", Shown::Text),
    ("kMDItemAcquisitionModel", Shown::Text),
    ("kMDItemLensModel", Shown::Text),
    ("kMDItemFocalLength", Shown::Millimetres),
    ("kMDItemFNumber", Shown::FNumber),
    ("kMDItemExposureTimeSeconds", Shown::Exposure),
    ("kMDItemISOSpeed", Shown::Iso),
    ("kMDItemNumberOfPages", Shown::Number),
    ("kMDItemCreator", Shown::Text),
    ("kMDItemEncodingApplications", Shown::Text),
    ("kMDItemContentCreationDate", Shown::Text),
    ("kMDItemWhereFroms", Shown::Text),
    ("kMDItemCopyright", Shown::Text),
];

pub fn details(path: &Path) -> Vec<Property> {
    let Some(name) = path.to_str() else { return vec![] };
    let url = NSURL::fileURLWithPath(&NSString::from_str(name));
    let Some(item) = NSMetadataItem::initWithURL(NSMetadataItem::alloc(), &url) else { return vec![] };
    DETAILS
        .iter()
        .filter_map(|&(name, shown)| {
            let key = NSString::from_str(name);
            let value = item.valueForAttribute(&key).and_then(|value| text(&value, shown))?;
            // Many files are only titled with their own name.
            let named = |n: Option<&std::ffi::OsStr>| n.is_some_and(|n| n.to_str() == Some(value.as_str()));
            if name == "kMDItemTitle" && (named(path.file_name()) || named(path.file_stem())) {
                return None;
            }
            // SAFETY: a CFString in, and a new one or null out.
            let label = unsafe { MDSchemaCopyDisplayNameForAttribute(&*key) };
            // SAFETY: what a Copy function returns is ours to release.
            let label = unsafe { Retained::from_raw(label) }.map_or_else(|| name.to_owned(), |l| l.to_string());
            Some(Property { name: name.to_owned(), label, value })
        })
        .collect()
}

fn text(value: &AnyObject, shown: Shown) -> Option<String> {
    let text = if let Some(text) = value.downcast_ref::<NSString>() {
        text.to_string()
    } else if let Some(number) = value.downcast_ref::<NSNumber>() {
        number_text(number, shown)
    } else if let Some(date) = value.downcast_ref::<NSDate>() {
        NSDateFormatter::localizedStringFromDate_dateStyle_timeStyle(date, NSDateFormatterStyle::MediumStyle, NSDateFormatterStyle::ShortStyle)
            .to_string()
    } else {
        let list = value.downcast_ref::<NSArray>()?;
        let parts: Vec<String> = list.iter().filter_map(|part| text(&part, shown)).collect();
        parts.join(", ")
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn number_text(number: &NSNumber, shown: Shown) -> String {
    let n = number.doubleValue();
    let local = |n: f64| {
        NSNumberFormatter::localizedStringFromNumber_numberStyle(&NSNumber::new_f64(n), NSNumberFormatterStyle::DecimalStyle)
            .to_string()
    };
    match shown {
        Shown::Text | Shown::Number => local(n),
        Shown::Whole => format!("{}", n.round()),
        Shown::Seconds => playback_time(n),
        Shown::BitRate => format!("{} kbps", local((n / 1000.0).round())),
        Shown::Hertz => format!("{} Hz", local(n.round())),
        Shown::Millimetres => format!("{} mm", local(n)),
        Shown::FNumber => format!("ƒ/{}", local(n)),
        Shown::Exposure if n > 0.0 && n < 1.0 => format!("1/{} s", (1.0 / n).round()),
        Shown::Exposure => format!("{} s", local(n)),
        Shown::Iso => format!("ISO {}", n.round()),
    }
}

/// As a player shows it: 3:07, or 1:02:03.
fn playback_time(seconds: f64) -> String {
    let all = seconds.max(0.0).round() as u64;
    let (h, m, s) = (all / 3600, all / 60 % 60, all % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_a_player_shows_them() {
        assert_eq!(playback_time(0.77), "0:01");
        assert_eq!(playback_time(187.0), "3:07");
        assert_eq!(playback_time(3723.4), "1:02:03");
    }

    #[test]
    fn a_sound_has_its_details_in_the_users_language() {
        assert!(details(Path::new("/no/such/file")).is_empty());
        let sound = "/System/Library/Sounds/Basso.aiff";
        // Build machines may have Spotlight's index turned off.
        let indexed = std::process::Command::new("mdls")
            .args(["-raw", "-name", "kMDItemDurationSeconds", sound])
            .output()
            .is_ok_and(|out| out.status.success() && out.stdout != b"(null)");
        if !indexed {
            return;
        }
        let found = details(Path::new(sound));
        let names: Vec<&str> = found.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"kMDItemDurationSeconds") && names.contains(&"kMDItemAudioSampleRate"), "{found:?}");
        assert!(found.iter().all(|p| !p.label.starts_with("kMDItem") && !p.value.is_empty()), "{found:?}");
    }
}
