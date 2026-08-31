//! A bounded BMP reader, written here rather than linked.
//!
//! Every other raster format this shell reads goes through a system library, because writing a
//! JPEG or a WebP decoder is writing a decompressor and nobody should. BMP is the one that is not:
//! uncompressed BMP is a header, an optional palette, and rows of bytes. There is nothing to
//! decompress and therefore nothing an attacker can make expand — which is exactly what makes it
//! the only one worth having without a dependency.
//!
//! What is refused is as deliberate as what is read. This handles uncompressed 8, 24 and 32-bit
//! images with the modern header — including the V4 and V5 headers, which are supersets of it and
//! what several common writers actually emit — and refuses everything else by name: the run-length
//! encodings, the bitfield masks, the sub-byte palettes, and the OS/2 header. A half-supported case
//! in a parser is worse than an unsupported one, because the caller cannot tell which it got.
//!
//! The formats past this one — JPEG XL, AVIF, HEIF, OpenEXR — are not here and are not omissions.
//! Each needs a library outside the set this shell links, and each is a decompressor: the thing
//! BMP's absence of one is what made it safe to write by hand.

use super::IconPixels;
use super::decode::{allocate_zeroed, icon_from_straight_rgba, validate_source_size};

/// The two bytes every BMP starts with.
const SIGNATURE: [u8; 2] = *b"BM";
/// The file header, which carries only the signature and where the pixels begin.
const FILE_HEADER_BYTES: usize = 14;
/// `BITMAPINFOHEADER`, and the prefix every later header is a superset of. The V4 and V5 headers
/// add colour management this reader has no use for, so they are read as this and skipped past.
const INFO_HEADER_BYTES: u32 = 40;
/// `BITMAPCOREHEADER`, refused by name below rather than by falling off the end of a bounds check.
const CORE_HEADER_BYTES: u32 = 12;
/// The only compression this reads: none at all.
const COMPRESSION_NONE: u32 = 0;
/// More entries than any palette a byte can index. A header naming more is describing a file that
/// cannot exist.
const MAX_PALETTE_ENTRIES: u32 = 256;
/// Every row is padded out to a multiple of this.
const ROW_ALIGNMENT: usize = 4;

/// Reads one BMP into straight RGBA at its own size.
pub(super) fn decode_bmp_source(bytes: &[u8]) -> Result<IconPixels, String> {
    let header = Header::parse(bytes)?;
    validate_source_size(header.width, header.height)?;

    let stride = row_stride(header.width, header.depth)?;
    let rows = header.height as usize;
    let needed = stride
        .checked_mul(rows)
        .ok_or("BMP pixel data overflows memory size")?;
    let start = header.pixel_offset;
    let pixels = bytes
        .get(start..)
        .and_then(|rest| rest.get(..needed))
        .ok_or("BMP pixel data is shorter than its header claims")?;

    let palette = header.palette(bytes)?;
    let mut out = allocate_zeroed(
        (header.width as usize)
            .checked_mul(rows)
            .and_then(|count| count.checked_mul(4))
            .ok_or("BMP pixel data overflows memory size")?,
    )?;
    // A 32-bit BMP's fourth byte is reserved by the specification, and writers disagree about it:
    // some store alpha there and some leave it zero. Taking it literally turns every image from
    // the second kind fully transparent, so it counts only when at least one pixel disagrees with
    // the rest — which is the difference between a file that carries alpha and one that does not.
    let alpha_carries_meaning =
        header.depth == 32 && pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0);

    for row in 0..rows {
        // A negative height means the rows are stored top down. Both orders are ordinary files;
        // neither is a special case worth refusing.
        let source = if header.top_down { row } else { rows - 1 - row };
        let line = &pixels[source * stride..source * stride + stride];
        let target =
            &mut out[row * header.width as usize * 4..(row + 1) * header.width as usize * 4];
        write_row(line, target, header.depth, &palette, alpha_carries_meaning)?;
    }
    icon_from_straight_rgba(header.width, header.height, out)
}

/// Expands one stored row into straight RGBA.
fn write_row(
    line: &[u8],
    target: &mut [u8],
    depth: u16,
    palette: &[[u8; 4]],
    alpha_carries_meaning: bool,
) -> Result<(), String> {
    for (index, pixel) in target.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let rgba = match depth {
            // Paletted. An index past the palette is a file describing a colour it did not
            // supply, which is a defect rather than a colour worth guessing.
            8 => *palette
                .get(usize::from(line[index]))
                .ok_or("BMP names a palette entry it does not carry")?,
            // Stored blue first, which is the one thing every BMP agrees on.
            24 => {
                let at = index * 3;
                [line[at + 2], line[at + 1], line[at], 0xff]
            }
            32 => {
                let at = index * 4;
                let alpha = if alpha_carries_meaning {
                    line[at + 3]
                } else {
                    0xff
                };
                [line[at + 2], line[at + 1], line[at], alpha]
            }
            _ => return Err("BMP uses a colour depth this reader does not support".into()),
        };
        pixel.copy_from_slice(&rgba);
    }
    Ok(())
}

/// Everything the headers say that this reader acts on.
struct Header {
    width: u32,
    height: u32,
    depth: u16,
    top_down: bool,
    pixel_offset: usize,
    palette_entries: u32,
    palette_offset: usize,
}

impl Header {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let info_start = FILE_HEADER_BYTES;
        let info = bytes
            .get(..info_start + INFO_HEADER_BYTES as usize)
            .ok_or("BMP is shorter than its headers")?;
        if info[..2] != SIGNATURE {
            return Err("file is not a BMP".into());
        }
        let pixel_offset = u32_at(info, 10) as usize;
        let header_bytes = u32_at(info, info_start);
        if header_bytes == CORE_HEADER_BYTES {
            return Err("BMP uses the OS/2 header, which this reader does not support".into());
        }
        if header_bytes < INFO_HEADER_BYTES {
            return Err("BMP declares a header smaller than any it could have".into());
        }
        // Signed, and the sign is the row order rather than a size. A width may not be negative
        // at all, and the most negative height has no positive counterpart to become.
        let width = i32_at(info, info_start + 4);
        let height = i32_at(info, info_start + 8);
        if width <= 0 {
            return Err("BMP declares a width that is not a size".into());
        }
        let top_down = height < 0;
        let height = height
            .checked_abs()
            .ok_or("BMP declares a height that has no magnitude")?;
        let depth = u16_at(info, info_start + 14);
        let compression = u32_at(info, info_start + 16);
        if compression != COMPRESSION_NONE {
            return Err("BMP is compressed, which this reader does not support".into());
        }
        if !matches!(depth, 8 | 24 | 32) {
            return Err("BMP uses a colour depth this reader does not support".into());
        }
        let declared = u32_at(info, info_start + 32);
        let palette_entries = match depth {
            8 if declared == 0 => MAX_PALETTE_ENTRIES,
            8 => declared,
            _ => 0,
        };
        if palette_entries > MAX_PALETTE_ENTRIES {
            return Err("BMP declares a palette larger than one a byte can index".into());
        }
        let palette_offset = info_start
            .checked_add(header_bytes as usize)
            .ok_or("BMP declares a header that overflows the file")?;
        // The pixels have to begin inside the file and after the headers, or the offsets describe
        // a file that overlaps itself.
        if pixel_offset < palette_offset || pixel_offset > bytes.len() {
            return Err("BMP points its pixel data outside the file".into());
        }
        Ok(Self {
            width: width as u32,
            height: height as u32,
            depth,
            top_down,
            pixel_offset,
            palette_entries,
            palette_offset,
        })
    }

    /// The palette as straight RGBA, empty where the depth carries its own colours.
    fn palette(&self, bytes: &[u8]) -> Result<Vec<[u8; 4]>, String> {
        if self.palette_entries == 0 {
            return Ok(Vec::new());
        }
        let needed = (self.palette_entries as usize)
            .checked_mul(4)
            .ok_or("BMP palette overflows memory size")?;
        let table = bytes
            .get(self.palette_offset..)
            .and_then(|rest| rest.get(..needed))
            .ok_or("BMP palette is shorter than its header claims")?;
        // Stored blue first with a fourth byte the specification reserves, so it is dropped
        // rather than read as alpha: a palette entry that came back transparent would be one this
        // reader invented.
        Ok(table
            .as_chunks::<4>()
            .0
            .iter()
            .map(|entry| [entry[2], entry[1], entry[0], 0xff])
            .collect())
    }
}

/// How many bytes one stored row occupies, padding included.
fn row_stride(width: u32, depth: u16) -> Result<usize, String> {
    let bits = (width as usize)
        .checked_mul(usize::from(depth))
        .ok_or("BMP row length overflows memory size")?;
    let bytes = bits.div_ceil(8);
    // Every row is padded out to a four-byte boundary, and the padding is part of what a reader
    // has to have before it can trust the row after it.
    Ok(bytes.next_multiple_of(ROW_ALIGNMENT))
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn i32_at(bytes: &[u8], at: usize) -> i32 {
    u32_at(bytes, at) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A whole file, built the way a writer would.
    fn bmp(width: i32, height: i32, depth: u16, palette: &[[u8; 4]], rows: &[u8]) -> Vec<u8> {
        let palette_bytes = palette.len() * 4;
        let offset = FILE_HEADER_BYTES + INFO_HEADER_BYTES as usize + palette_bytes;
        let mut out = Vec::new();
        out.extend_from_slice(&SIGNATURE);
        out.extend_from_slice(&((offset + rows.len()) as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        out.extend_from_slice(&INFO_HEADER_BYTES.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&depth.to_le_bytes());
        out.extend_from_slice(&COMPRESSION_NONE.to_le_bytes());
        out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(palette.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for entry in palette {
            out.extend_from_slice(entry);
        }
        out.extend_from_slice(rows);
        out
    }

    /// One 2x2 image of known colours, bottom-up, twenty-four bits.
    fn two_by_two() -> Vec<u8> {
        // Rows are stored bottom first, so this one is the *lower* half of the picture.
        let lower = [0, 0, 0xff, 0, 0xff, 0, 0, 0];
        let upper = [0xff, 0, 0, 0xff, 0xff, 0xff, 0, 0];
        let mut rows = Vec::new();
        rows.extend_from_slice(&lower);
        rows.extend_from_slice(&upper);
        bmp(2, 2, 24, &[], &rows)
    }

    #[test]
    fn a_bottom_up_image_comes_back_the_way_up_it_was_drawn() {
        // The one thing a BMP reader gets wrong first. A flipped picture is still a picture, so
        // nothing errors and nobody notices until they look at a photograph.
        let icon = decode_bmp_source(&two_by_two()).expect("a well-formed BMP reads");

        assert_eq!((icon.width, icon.height), (2, 2));
        // Top-left is the first pixel of the row stored last, and blue comes first on the wire.
        assert_eq!(&icon.pixels[..4], &[0, 0, 0xff, 0xff]);
        assert_eq!(&icon.pixels[4..8], &[0xff, 0xff, 0xff, 0xff]);
        // And the row stored first is the bottom one.
        assert_eq!(&icon.pixels[8..12], &[0xff, 0, 0, 0xff]);
        assert_eq!(&icon.pixels[12..16], &[0, 0xff, 0, 0xff]);
    }

    #[test]
    fn a_top_down_image_is_read_the_other_way_round() {
        let mut rows = Vec::new();
        rows.extend_from_slice(&[0xff, 0, 0, 0xff, 0xff, 0xff, 0, 0]);
        rows.extend_from_slice(&[0, 0, 0xff, 0, 0xff, 0, 0, 0]);
        let icon = decode_bmp_source(&bmp(2, -2, 24, &[], &rows)).expect("a top-down BMP reads");

        // The same picture as above, stored the other way up.
        assert_eq!(&icon.pixels[..4], &[0, 0, 0xff, 0xff]);
        assert_eq!(&icon.pixels[12..16], &[0, 0xff, 0, 0xff]);
    }

    #[test]
    fn a_row_shorter_than_its_padding_is_not_read_past() {
        // Every row is padded to four bytes, and a file that stopped at the last real pixel would
        // have this reader taking the padding of a row that is not there.
        let full = two_by_two();
        for truncated in 1..=8 {
            let short = &full[..full.len() - truncated];
            assert!(
                decode_bmp_source(short).is_err(),
                "read a file {truncated} bytes short"
            );
        }
    }

    #[test]
    fn a_palette_entry_that_was_never_supplied_is_a_defect_rather_than_a_colour() {
        // An index past the palette is a file describing a colour it did not carry. Guessing one
        // is how a decoder starts inventing pictures.
        let palette = [[0, 0, 0xff, 0], [0, 0xff, 0, 0]];
        // Four pixels padded to four bytes: the last names entry three, which does not exist.
        let rows = [0, 1, 0, 3];
        assert!(decode_bmp_source(&bmp(4, 1, 8, &palette, &rows)).is_err());

        // And one that does exist reads as the colour it names.
        let rows = [0, 1, 0, 0];
        let icon = decode_bmp_source(&bmp(4, 1, 8, &palette, &rows)).expect("a paletted BMP reads");
        assert_eq!(&icon.pixels[..4], &[0xff, 0, 0, 0xff]);
        assert_eq!(&icon.pixels[4..8], &[0, 0xff, 0, 0xff]);
    }

    #[test]
    fn an_all_zero_alpha_channel_is_read_as_a_file_that_carries_none() {
        // Writers disagree about the fourth byte, and the specification reserves it. Taking it
        // literally turns every image from the commonest kind of writer fully transparent.
        let opaque = [0, 0, 0xff, 0, 0, 0xff, 0, 0];
        let icon = decode_bmp_source(&bmp(2, 1, 32, &[], &opaque)).expect("a 32-bit BMP reads");
        assert_eq!(icon.pixels[3], 0xff);
        assert_eq!(icon.pixels[7], 0xff);

        // One that does carry alpha keeps it, including the transparent pixels beside it.
        let mixed = [0, 0, 0xff, 0x80, 0, 0xff, 0, 0];
        let icon = decode_bmp_source(&bmp(2, 1, 32, &[], &mixed)).expect("a 32-bit BMP reads");
        assert_eq!(icon.pixels[3], 0x80);
        assert_eq!(icon.pixels[7], 0);
    }

    #[test]
    fn every_shape_this_reader_does_not_handle_is_refused_by_name() {
        // A half-supported case in a parser is worse than an unsupported one: the caller cannot
        // tell which it got.
        let refuse = |mutate: &dyn Fn(&mut Vec<u8>)| {
            let mut file = two_by_two();
            mutate(&mut file);
            assert!(decode_bmp_source(&file).is_err());
        };

        // Not a BMP at all.
        refuse(&|file| file[0] = b'X');
        // The OS/2 header, whose fields sit in different places entirely.
        refuse(&|file| file[14..18].copy_from_slice(&CORE_HEADER_BYTES.to_le_bytes()));
        // A header smaller than any that exists.
        refuse(&|file| file[14..18].copy_from_slice(&8u32.to_le_bytes()));
        // Run-length encoded, and bitfield-masked.
        refuse(&|file| file[30..34].copy_from_slice(&1u32.to_le_bytes()));
        refuse(&|file| file[30..34].copy_from_slice(&3u32.to_le_bytes()));
        // Sub-byte palettes.
        refuse(&|file| file[28..30].copy_from_slice(&1u16.to_le_bytes()));
        refuse(&|file| file[28..30].copy_from_slice(&4u16.to_le_bytes()));
        // A width that is not a size, and a height with no magnitude.
        refuse(&|file| file[18..22].copy_from_slice(&0i32.to_le_bytes()));
        refuse(&|file| file[18..22].copy_from_slice(&(-2i32).to_le_bytes()));
        refuse(&|file| file[22..26].copy_from_slice(&i32::MIN.to_le_bytes()));
        // Dimensions past what any icon may be, and a product that overflows.
        refuse(&|file| file[18..22].copy_from_slice(&100_000i32.to_le_bytes()));
        refuse(&|file| {
            file[18..22].copy_from_slice(&65_536i32.to_le_bytes());
            file[22..26].copy_from_slice(&65_536i32.to_le_bytes());
        });
        // Pixel data pointed outside the file, and back into the headers.
        refuse(&|file| file[10..14].copy_from_slice(&u32::MAX.to_le_bytes()));
        refuse(&|file| file[10..14].copy_from_slice(&0u32.to_le_bytes()));
        // A palette larger than a byte can index.
        refuse(&|file| {
            file[28..30].copy_from_slice(&8u16.to_le_bytes());
            file[46..50].copy_from_slice(&1_000u32.to_le_bytes());
        });
    }

    /// Files written by an outside tool rather than by the fixture above.
    ///
    /// Ignored when they are not there, because generating them needs a tool this repository does
    /// not depend on. What they catch is the thing a hand-built fixture cannot: a header this
    /// reader agrees with itself about but real writers spell differently.
    #[test]
    fn real_files_from_a_real_writer_read_back_at_their_own_size() {
        let directory = std::path::Path::new(
            &std::env::var("WAYFACE_BMP_CORPUS")
                .unwrap_or_default()
                .to_owned(),
        )
        .to_path_buf();
        if !directory.is_dir() {
            return;
        }
        let mut seen = 0;
        for entry in std::fs::read_dir(&directory).expect("the corpus directory reads") {
            let path = entry.expect("an entry").path();
            if path.extension().is_none_or(|ext| ext != "bmp") {
                continue;
            }
            let bytes = std::fs::read(&path).expect("the file reads");
            let icon = decode_bmp_source(&bytes)
                .unwrap_or_else(|error| panic!("{} was refused: {error}", path.display()));
            assert_eq!((icon.width, icon.height), (64, 48), "{}", path.display());
            assert_eq!(icon.pixels.len(), 64 * 48 * 4);
            // A gradient is opaque everywhere and never one flat colour.
            assert!(
                icon.pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|px| px[3] == 0xff)
            );
            assert!(
                icon.pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|px| px[0] != icon.pixels[0])
            );
            seen += 1;
        }
        assert!(seen > 0, "the corpus directory held no BMP");
    }

    #[test]
    fn nothing_shorter_than_a_header_is_read_as_one() {
        // The first thing any of this touches is a fixed offset, so the length check has to come
        // before every one of them.
        let full = two_by_two();
        for length in 0..FILE_HEADER_BYTES + INFO_HEADER_BYTES as usize {
            assert!(decode_bmp_source(&full[..length]).is_err(), "read {length}");
        }
        assert!(decode_bmp_source(&[]).is_err());
    }
}
