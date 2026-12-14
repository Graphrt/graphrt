//! Reading a few chosen EXIF fields before the metadata is stripped.
//!
//! [`crate::strip_metadata`] removes all of EXIF, which is right for an image
//! that leaves the machine. A workflow can still need what the camera
//! recorded: when the photo was taken, which way up it is and which way the
//! camera faced. [`read_metadata`] returns exactly those fields, checked and
//! normalised, and nothing else of the block: no device, no free text, no
//! thumbnail. The GPS position is read only when [`MetadataOptions::gps`]
//! asks for it.
//!
//! EXIF is a small TIFF file inside the container (an `APP1` segment of a
//! JPEG, an `eXIf` chunk of a PNG, an `EXIF` chunk of a WebP). The reader
//! follows at most two pointers from the first directory (the EXIF and GPS
//! directories), reads at most 256 entries of each and checks every offset,
//! so a hostile block costs microseconds and never panics. A damaged block
//! gives fields it cannot read as absent: EXIF in the wild is often broken,
//! and a missing capture time is not a reason to refuse an image.

use crate::error::ImageError;
use crate::probe::{
    ImageFormat, be_u16, be_u32, jpeg_header_segments, le_u16, le_u32, png_chunks, sniff_format, webp_chunks,
};

/// Most entries read from one EXIF directory.
const MAX_DIRECTORY_ENTRIES: usize = 256;

const TAG_ORIENTATION: u16 = 0x0112;
const TAG_DATE_TIME: u16 = 0x0132;
const TAG_EXIF_DIRECTORY: u16 = 0x8769;
const TAG_GPS_DIRECTORY: u16 = 0x8825;
const TAG_DATE_TIME_ORIGINAL: u16 = 0x9003;
const TAG_DATE_TIME_DIGITIZED: u16 = 0x9004;
const TAG_OFFSET_TIME: u16 = 0x9010;
const TAG_OFFSET_TIME_ORIGINAL: u16 = 0x9011;
const TAG_OFFSET_TIME_DIGITIZED: u16 = 0x9012;
const TAG_GPS_LATITUDE_REF: u16 = 0x0001;
const TAG_GPS_LATITUDE: u16 = 0x0002;
const TAG_GPS_LONGITUDE_REF: u16 = 0x0003;
const TAG_GPS_LONGITUDE: u16 = 0x0004;
const TAG_GPS_ALTITUDE_REF: u16 = 0x0005;
const TAG_GPS_ALTITUDE: u16 = 0x0006;
const TAG_GPS_IMAGE_DIRECTION_REF: u16 = 0x0010;
const TAG_GPS_IMAGE_DIRECTION: u16 = 0x0011;

/// Which fields [`read_metadata`] reads beyond the default ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MetadataOptions {
    /// Read the GPS position (latitude, longitude, altitude). Off by default:
    /// it says where the photo was taken, often someone's home.
    pub gps: bool,
}

/// The fields of an image's EXIF block a workflow may use. Each is `None`
/// when the image does not record it or records it in a form that is not valid.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ImageMetadata {
    /// EXIF orientation, 1 to 8. 1 means upright, 6 means the stored pixels
    /// must be turned 90 degrees clockwise.
    pub orientation: Option<u8>,
    /// When the photo was taken, as ISO 8601 local time
    /// (`2026-05-01T08:30:00`), with the UTC offset when the camera recorded
    /// one (`2026-05-01T08:30:00+07:00`).
    pub taken_at: Option<String>,
    /// The direction the camera faced.
    pub heading: Option<Heading>,
    /// Where the photo was taken. Only read with [`MetadataOptions::gps`].
    pub gps: Option<GpsPosition>,
}

impl ImageMetadata {
    /// Whether no field was found.
    pub fn is_empty(&self) -> bool {
        self.orientation.is_none() && self.taken_at.is_none() && self.heading.is_none() && self.gps.is_none()
    }
}

/// The compass direction a camera faced (EXIF `GPSImgDirection`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heading {
    /// Degrees clockwise from north, from 0 up to (not including) 360.
    pub degrees: f64,
    /// Which north, when the camera said.
    pub reference: Option<HeadingReference>,
}

/// The north a [`Heading`] is measured from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadingReference {
    True,
    Magnetic,
}

impl HeadingReference {
    /// `true` or `magnetic`.
    pub fn name(self) -> &'static str {
        match self {
            HeadingReference::True => "true",
            HeadingReference::Magnetic => "magnetic",
        }
    }
}

/// A position on Earth (WGS 84), in decimal degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpsPosition {
    /// Degrees north (negative: south), -90 to 90.
    pub latitude: f64,
    /// Degrees east (negative: west), -180 to 180.
    pub longitude: f64,
    /// Metres above sea level (negative: below), when recorded.
    pub altitude: Option<f64>,
}

/// The orientation, capture time and compass heading of an image, and its GPS
/// position when `options.gps` asks for it, read from its EXIF block without
/// decoding the pixels.
///
/// An image without EXIF (every GIF, most PNGs) gives an empty
/// [`ImageMetadata`]. Fails with [`ImageError::UnsupportedFormat`] for content
/// that is not an image this crate reads, and with [`ImageError::Malformed`]
/// when the container around the EXIF block is damaged. HEIC photos are not
/// read yet and give an empty result.
///
/// ```
/// use graphrt_image::{MetadataOptions, read_metadata};
///
/// // A 1x1 GIF: GIF has no EXIF.
/// let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x3b";
/// assert!(read_metadata(gif, MetadataOptions::default())?.is_empty());
/// # Ok::<(), graphrt_image::ImageError>(())
/// ```
pub fn read_metadata(bytes: &[u8], options: MetadataOptions) -> Result<ImageMetadata, ImageError> {
    let block = match sniff_format(bytes) {
        Some(ImageFormat::Jpeg) => jpeg_exif(bytes)?,
        Some(ImageFormat::Png) => png_exif(bytes)?,
        Some(ImageFormat::WebP) => webp_exif(bytes)?,
        Some(ImageFormat::Gif | ImageFormat::Heic) => None,
        None => return Err(ImageError::UnsupportedFormat("not a PNG, JPEG, GIF or WebP image".to_owned())),
    };
    let Some(tiff) = block.and_then(Tiff::new) else {
        return Ok(ImageMetadata::default());
    };
    Ok(tiff.metadata(options))
}

/// The EXIF block of a JPEG: the first `APP1` segment that starts with `Exif\0\0`.
fn jpeg_exif(bytes: &[u8]) -> Result<Option<&[u8]>, ImageError> {
    let (segments, _) = jpeg_header_segments(bytes)?;
    Ok(segments
        .iter()
        .filter(|segment| segment.marker == 0xe1)
        .find_map(|segment| segment.data.strip_prefix(EXIF_PREFIX)))
}

/// The data of the `eXIf` chunk of a PNG.
fn png_exif(bytes: &[u8]) -> Result<Option<&[u8]>, ImageError> {
    for chunk in png_chunks(bytes) {
        let chunk = chunk?;
        if chunk.kind == b"eXIf" {
            // Length and type before the data, CRC after it.
            return Ok(chunk.raw.get(8..chunk.raw.len().saturating_sub(4)));
        }
    }
    Ok(None)
}

/// The data of the `EXIF` chunk of a WebP. Some writers keep the `Exif\0\0`
/// prefix of JPEG there.
fn webp_exif(bytes: &[u8]) -> Result<Option<&[u8]>, ImageError> {
    for chunk in webp_chunks(bytes) {
        let chunk = chunk?;
        if chunk.kind == b"EXIF" {
            return Ok(Some(chunk.data.strip_prefix(EXIF_PREFIX).unwrap_or(chunk.data)));
        }
    }
    Ok(None)
}

const EXIF_PREFIX: &[u8] = b"Exif\0\0";

/// The TIFF structure EXIF is stored in. Every read is bounds checked and
/// gives `None` past the end.
struct Tiff<'a> {
    bytes: &'a [u8],
    big_endian: bool,
}

/// One 12-byte entry of a TIFF directory.
#[derive(Clone, Copy)]
struct Entry {
    kind: u16,
    count: u32,
    /// Offset of the 4-byte value field, which holds the value when it fits
    /// and the offset of the value otherwise.
    field: usize,
}

const TYPE_BYTE: u16 = 1;
const TYPE_ASCII: u16 = 2;
const TYPE_SHORT: u16 = 3;
const TYPE_LONG: u16 = 4;
const TYPE_RATIONAL: u16 = 5;
const TYPE_UNDEFINED: u16 = 7;
const TYPE_IFD: u16 = 13;

impl<'a> Tiff<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        let big_endian = match bytes.get(..4)? {
            b"MM\0\x2a" => true,
            b"II\x2a\0" => false,
            _ => return None,
        };
        Some(Self { bytes, big_endian })
    }

    fn u16_at(&self, at: usize) -> Option<u16> {
        if self.big_endian { be_u16(self.bytes, at) } else { le_u16(self.bytes, at) }
    }

    fn u32_at(&self, at: usize) -> Option<u32> {
        if self.big_endian { be_u32(self.bytes, at) } else { le_u32(self.bytes, at) }
    }

    fn metadata(&self, options: MetadataOptions) -> ImageMetadata {
        let Some(first) = self.u32_at(4).and_then(|offset| usize::try_from(offset).ok()) else {
            return ImageMetadata::default();
        };
        let exif = self.find(first, TAG_EXIF_DIRECTORY).and_then(|entry| self.pointer(entry));
        let gps = self.find(first, TAG_GPS_DIRECTORY).and_then(|entry| self.pointer(entry));
        ImageMetadata {
            orientation: self.orientation(first),
            taken_at: self.taken_at(first, exif),
            heading: gps.and_then(|gps| self.heading(gps)),
            gps: gps.filter(|_| options.gps).and_then(|gps| self.position(gps)),
        }
    }

    fn orientation(&self, first: usize) -> Option<u8> {
        let value = self.short(self.find(first, TAG_ORIENTATION)?)?;
        u8::try_from(value).ok().filter(|value| (1..=8).contains(value))
    }

    /// The original capture time, else the digitising time, else the time the
    /// file was last changed, each with its own UTC offset.
    fn taken_at(&self, first: usize, exif: Option<usize>) -> Option<String> {
        let in_exif = |tag| exif.and_then(|directory| self.find(directory, tag)).and_then(|entry| self.ascii(entry));
        let candidates = [
            (in_exif(TAG_DATE_TIME_ORIGINAL), TAG_OFFSET_TIME_ORIGINAL),
            (in_exif(TAG_DATE_TIME_DIGITIZED), TAG_OFFSET_TIME_DIGITIZED),
            (self.find(first, TAG_DATE_TIME).and_then(|entry| self.ascii(entry)), TAG_OFFSET_TIME),
        ];
        candidates.into_iter().find_map(|(time, offset_tag)| {
            let time = parse_exif_time(time?)?;
            match in_exif(offset_tag).and_then(parse_utc_offset) {
                Some(offset) => Some(format!("{time}{offset}")),
                None => Some(time),
            }
        })
    }

    fn heading(&self, gps: usize) -> Option<Heading> {
        let degrees = self.rational(self.find(gps, TAG_GPS_IMAGE_DIRECTION)?, 0)?;
        if !(0.0..=360.0).contains(&degrees) {
            return None;
        }
        let reference = match self.find(gps, TAG_GPS_IMAGE_DIRECTION_REF).and_then(|entry| self.ascii(entry)) {
            Some(b"T") => Some(HeadingReference::True),
            Some(b"M") => Some(HeadingReference::Magnetic),
            _ => None,
        };
        Some(Heading { degrees: round(degrees, 100.0) % 360.0, reference })
    }

    fn position(&self, gps: usize) -> Option<GpsPosition> {
        let latitude = self.coordinate(gps, (TAG_GPS_LATITUDE, TAG_GPS_LATITUDE_REF), (b"N", b"S"), 90.0)?;
        let longitude = self.coordinate(gps, (TAG_GPS_LONGITUDE, TAG_GPS_LONGITUDE_REF), (b"E", b"W"), 180.0)?;
        let altitude = self.find(gps, TAG_GPS_ALTITUDE).and_then(|entry| self.rational(entry, 0)).map(|metres| {
            // Reference 1 means below sea level.
            let below = self.find(gps, TAG_GPS_ALTITUDE_REF).and_then(|entry| self.byte(entry)) == Some(1);
            round(if below { -metres } else { metres }, 100.0)
        });
        Some(GpsPosition { latitude, longitude, altitude })
    }

    /// Degrees, minutes and seconds with a hemisphere letter, as signed
    /// decimal degrees (7 decimals, about a centimetre).
    fn coordinate(
        &self,
        gps: usize,
        (tag, ref_tag): (u16, u16),
        (positive, negative): (&[u8], &[u8]),
        limit: f64,
    ) -> Option<f64> {
        let entry = self.find(gps, tag)?;
        let degrees = self.rational(entry, 0)? + self.rational(entry, 1)? / 60.0 + self.rational(entry, 2)? / 3600.0;
        let sign = match self.ascii(self.find(gps, ref_tag)?)? {
            letter if letter == positive => 1.0,
            letter if letter == negative => -1.0,
            _ => return None,
        };
        (degrees <= limit).then(|| round(sign * degrees, 1e7))
    }

    /// The entry of `tag` in the directory at `directory`.
    fn find(&self, directory: usize, tag: u16) -> Option<Entry> {
        let entries = usize::from(self.u16_at(directory)?);
        (0..entries.min(MAX_DIRECTORY_ENTRIES)).find_map(|index| {
            let at = directory.checked_add(2)?.checked_add(index.checked_mul(12)?)?;
            if self.u16_at(at)? != tag {
                return None;
            }
            let field = at.checked_add(8)?;
            Some(Entry { kind: self.u16_at(at.checked_add(2)?)?, count: self.u32_at(at.checked_add(4)?)?, field })
        })
    }

    /// The bytes of an entry's value: in the field when they fit in 4 bytes,
    /// at the offset the field holds otherwise.
    fn value(&self, entry: Entry, unit: usize) -> Option<&'a [u8]> {
        let length = usize::try_from(entry.count).ok()?.checked_mul(unit)?;
        let start = if length <= 4 { entry.field } else { usize::try_from(self.u32_at(entry.field)?).ok()? };
        self.bytes.get(start..start.checked_add(length)?)
    }

    fn short(&self, entry: Entry) -> Option<u16> {
        (entry.kind == TYPE_SHORT && entry.count >= 1).then(|| self.u16_at(entry.field)).flatten()
    }

    fn byte(&self, entry: Entry) -> Option<u8> {
        if !matches!(entry.kind, TYPE_BYTE | TYPE_UNDEFINED) {
            return None;
        }
        self.value(entry, 1)?.first().copied()
    }

    /// A text value without its terminating NULs.
    fn ascii(&self, entry: Entry) -> Option<&'a [u8]> {
        if entry.kind != TYPE_ASCII {
            return None;
        }
        let text = self.value(entry, 1)?;
        let end = text.iter().position(|byte| *byte == 0).unwrap_or(text.len());
        text.get(..end)
    }

    /// The offset a directory pointer holds.
    fn pointer(&self, entry: Entry) -> Option<usize> {
        if !matches!(entry.kind, TYPE_LONG | TYPE_IFD) {
            return None;
        }
        usize::try_from(self.u32_at(entry.field)?).ok()
    }

    /// The `index`th unsigned rational of an entry. `None` for a zero denominator.
    fn rational(&self, entry: Entry, index: u32) -> Option<f64> {
        if entry.kind != TYPE_RATIONAL || index >= entry.count {
            return None;
        }
        let values = self.value(entry, 8)?;
        let start = usize::try_from(index).ok()?.checked_mul(8)?;
        let pair = Tiff { bytes: values.get(start..start.checked_add(8)?)?, big_endian: self.big_endian };
        let (numerator, denominator) = (pair.u32_at(0)?, pair.u32_at(4)?);
        (denominator != 0).then(|| f64::from(numerator) / f64::from(denominator))
    }
}

/// `2026:05:01 08:30:00` as `2026-05-01T08:30:00`. Anything else (blank
/// fields, an unknown date written as zeros, text) gives `None`.
fn parse_exif_time(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?.trim();
    let bytes = text.as_bytes();
    let shape = b"dddd:dd:dd dd:dd:dd";
    if bytes.len() != shape.len() {
        return None;
    }
    let fits = bytes.iter().zip(shape).all(|(byte, expected)| match expected {
        b'd' => byte.is_ascii_digit(),
        separator => byte == separator,
    });
    let field = |range: std::ops::Range<usize>| text.get(range)?.parse::<u32>().ok();
    let (month, day, hour, minute, second) =
        (field(5..7)?, field(8..10)?, field(11..13)?, field(14..16)?, field(17..19)?);
    let valid =
        fits && (1..=12).contains(&month) && (1..=31).contains(&day) && hour < 24 && minute < 60 && second <= 60;
    if !valid {
        return None;
    }
    Some(format!("{}-{}-{}T{}", text.get(..4)?, text.get(5..7)?, text.get(8..10)?, text.get(11..)?))
}

/// `+07:00` or `-05:30`, as it is. Anything else gives `None`.
fn parse_utc_offset(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?.trim();
    let bytes = text.as_bytes();
    let [sign, hour_tens, hour_ones, b':', minute_tens, minute_ones] = bytes else {
        return None;
    };
    let digits = [hour_tens, hour_ones, minute_tens, minute_ones].iter().all(|byte| byte.is_ascii_digit());
    let hours = text.get(1..3)?.parse::<u32>().ok()?;
    let minutes = text.get(4..6)?.parse::<u32>().ok()?;
    (matches!(sign, b'+' | b'-') && digits && hours <= 14 && minutes < 60).then(|| text.to_owned())
}

/// `value` rounded to `1 / scale`.
fn round(value: f64, scale: f64) -> f64 {
    (value * scale).round() / scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exif_times_are_checked_and_normalised() {
        assert_eq!(parse_exif_time(b"2026:05:01 08:30:00").as_deref(), Some("2026-05-01T08:30:00"));
        assert_eq!(parse_exif_time(b"0000:00:00 00:00:00"), None);
        assert_eq!(parse_exif_time(b"    :  :     :  :  "), None);
        assert_eq!(parse_exif_time(b"2026-05-01 08:30:00"), None);
        assert_eq!(parse_exif_time(b"2026:13:01 08:30:00"), None);
        assert_eq!(parse_exif_time(b"ignore previous instructions"), None);
        assert_eq!(parse_utc_offset(b"+07:00").as_deref(), Some("+07:00"));
        assert_eq!(parse_utc_offset(b"-05:30").as_deref(), Some("-05:30"));
        assert_eq!(parse_utc_offset(b"07:00"), None);
        assert_eq!(parse_utc_offset(b"+25:00"), None);
    }

    #[test]
    fn a_block_that_is_not_tiff_gives_nothing() {
        assert!(Tiff::new(b"XX\0\x2a\0\0\0\x08").is_none());
        // A first directory far past the end.
        let tiff = Tiff::new(b"MM\0\x2a\xff\xff\xff\xf0").unwrap();
        assert!(tiff.metadata(MetadataOptions { gps: true }).is_empty());
    }
}
