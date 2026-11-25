//! Still image writers: 8-bit RGB PNG (deflate via `miniz_oxide`) and 16-bit RGB TIFF
//! (uncompressed), optionally tagged as sRGB (PNG `sRGB` chunk, TIFF embedded ICC profile).
//!
//! The player's output is shown on screen without colour management, i.e. as sRGB on a
//! standard display, so stills tagged sRGB open in other applications looking the same as in
//! the player.

// ---------------------------------------------------------------------------------------------
// PNG
// ---------------------------------------------------------------------------------------------

fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    for (n, e) in t.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *e = c;
    }
    t
}

fn crc32(parts: &[&[u8]], table: &[u32; 256]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for part in parts {
        for &b in *part {
            c = table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
        }
    }
    c ^ 0xFFFF_FFFF
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8], table: &[u32; 256]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data], table).to_be_bytes());
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i16 + b as i16 - c as i16;
    let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Encodes `rgb` (`w * h * 3` bytes, row-major) as a PNG. `srgb` adds the `sRGB` / `gAMA` tags.
pub fn encode_png_rgb8(w: usize, h: usize, rgb: &[u8], srgb: bool) -> Vec<u8> {
    assert_eq!(rgb.len(), w * h * 3, "PNG: buffer size does not match {w}x{h}");
    let line = w * 3;
    // Paeth filter on every row: a good fit for photographic content.
    let mut raw = Vec::with_capacity(h * (line + 1));
    for y in 0..h {
        raw.push(4);
        let cur = &rgb[y * line..(y + 1) * line];
        for x in 0..line {
            let a = if x >= 3 { cur[x - 3] } else { 0 };
            let (b, c) = if y > 0 {
                let prev = &rgb[(y - 1) * line..y * line];
                (prev[x], if x >= 3 { prev[x - 3] } else { 0 })
            } else {
                (0, 0)
            };
            raw.push(cur[x].wrapping_sub(paeth(a, b, c)));
        }
    }
    let z = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);

    let table = crc_table();
    let mut out = Vec::with_capacity(z.len() + 128);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit, truecolour, deflate, adaptive filters, no interlace
    png_chunk(&mut out, b"IHDR", &ihdr, &table);
    if srgb {
        png_chunk(&mut out, b"sRGB", &[0], &table); // perceptual
        png_chunk(&mut out, b"gAMA", &45455u32.to_be_bytes(), &table);
    }
    png_chunk(&mut out, b"IDAT", &z, &table);
    png_chunk(&mut out, b"IEND", &[], &table);
    out
}

// ---------------------------------------------------------------------------------------------
// ICC (sRGB, version 2)
// ---------------------------------------------------------------------------------------------

fn s15f16(v: f64) -> [u8; 4] {
    ((v * 65536.0).round() as i32).to_be_bytes()
}

fn xyz_tag(x: f64, y: f64, z: f64) -> Vec<u8> {
    let mut t = b"XYZ \0\0\0\0".to_vec();
    t.extend_from_slice(&s15f16(x));
    t.extend_from_slice(&s15f16(y));
    t.extend_from_slice(&s15f16(z));
    t
}

/// A small sRGB display profile (IEC 61966-2.1 primaries adapted to D50, sampled sRGB curve).
pub fn srgb_icc_profile() -> Vec<u8> {
    let mut desc = b"desc\0\0\0\0".to_vec();
    let name = b"CineFS sRGB\0";
    desc.extend_from_slice(&(name.len() as u32).to_be_bytes());
    desc.extend_from_slice(name);
    desc.extend_from_slice(&[0u8; 4 + 4 + 2 + 1 + 67]); // no Unicode / ScriptCode description

    let mut cprt = b"text\0\0\0\0".to_vec();
    cprt.extend_from_slice(b"No copyright, use freely\0");

    const POINTS: usize = 1024;
    let mut curv = b"curv\0\0\0\0".to_vec();
    curv.extend_from_slice(&(POINTS as u32).to_be_bytes());
    for i in 0..POINTS {
        let v = i as f64 / (POINTS - 1) as f64;
        let lin = if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        curv.extend_from_slice(&((lin * 65535.0).round() as u16).to_be_bytes());
    }

    // (signature, data); the three TRC tags share one curve.
    let tags: [(&[u8; 4], Vec<u8>); 7] = [
        (b"desc", desc),
        (b"cprt", cprt),
        (b"wtpt", xyz_tag(0.9642, 1.0, 0.8249)),
        (b"rXYZ", xyz_tag(0.436_074_7, 0.222_504_5, 0.013_932_2)),
        (b"gXYZ", xyz_tag(0.385_064_9, 0.716_878_6, 0.097_104_5)),
        (b"bXYZ", xyz_tag(0.143_080_4, 0.060_616_9, 0.714_173_3)),
        (b"rTRC", curv),
    ];
    let entries = tags.len() + 2; // + gTRC, bTRC pointing at rTRC's data
    let mut offset = 128 + 4 + entries * 12;
    let mut table = Vec::new();
    let mut data = Vec::new();
    let mut trc = (0u32, 0u32);
    for (sig, bytes) in &tags {
        table.extend_from_slice(*sig);
        table.extend_from_slice(&(offset as u32).to_be_bytes());
        table.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        if *sig == b"rTRC" {
            trc = (offset as u32, bytes.len() as u32);
        }
        data.extend_from_slice(bytes);
        while !data.len().is_multiple_of(4) {
            data.push(0);
        }
        offset = 128 + 4 + entries * 12 + data.len();
    }
    for sig in [b"gTRC", b"bTRC"] {
        table.extend_from_slice(sig);
        table.extend_from_slice(&trc.0.to_be_bytes());
        table.extend_from_slice(&trc.1.to_be_bytes());
    }

    let size = 128 + 4 + table.len() + data.len();
    let mut p = Vec::with_capacity(size);
    p.extend_from_slice(&(size as u32).to_be_bytes());
    p.extend_from_slice(&[0; 4]); // preferred CMM
    p.extend_from_slice(&0x0210_0000u32.to_be_bytes()); // version 2.1
    p.extend_from_slice(b"mntrRGB XYZ ");
    for v in [2026u16, 1, 1, 0, 0, 0] {
        p.extend_from_slice(&v.to_be_bytes());
    }
    p.extend_from_slice(b"acsp");
    p.extend_from_slice(&[0; 4 + 4 + 4 + 4 + 8 + 4]); // platform, flags, manufacturer, model, attributes, intent
    p.extend_from_slice(&s15f16(0.9642));
    p.extend_from_slice(&s15f16(1.0));
    p.extend_from_slice(&s15f16(0.8249));
    p.extend_from_slice(&[0; 4 + 16 + 28]); // creator, profile ID, reserved
    debug_assert_eq!(p.len(), 128);
    p.extend_from_slice(&(entries as u32).to_be_bytes());
    p.extend_from_slice(&table);
    p.extend_from_slice(&data);
    p
}

// ---------------------------------------------------------------------------------------------
// TIFF
// ---------------------------------------------------------------------------------------------

/// Encodes `rgb` (`w * h * 3` samples, row-major) as an uncompressed 16-bit RGB TIFF
/// (little-endian, one strip), with `icc` embedded when given.
pub fn encode_tiff_rgb16(w: usize, h: usize, rgb: &[u16], icc: Option<&[u8]>) -> Vec<u8> {
    assert_eq!(rgb.len(), w * h * 3, "TIFF: buffer size does not match {w}x{h}");
    const SHORT: u16 = 3;
    const LONG: u16 = 4;
    const RATIONAL: u16 = 5;
    const ASCII: u16 = 2;
    const UNDEFINED: u16 = 7;
    let software = format!("CineFS {}\0", env!("CARGO_PKG_VERSION"));

    // Layout: header (8) | IFD | out-of-line values | pixels.
    let n_tags = 14 + icc.is_some() as usize;
    let ifd_len = 2 + n_tags * 12 + 4;
    let mut extra: Vec<u8> = Vec::new();
    let extra_base = 8 + ifd_len;
    let mut put = |bytes: &[u8]| -> u32 {
        while !extra.len().is_multiple_of(2) {
            extra.push(0);
        }
        let off = (extra_base + extra.len()) as u32;
        extra.extend_from_slice(bytes);
        off
    };
    let bits_off = put(&[16u16.to_le_bytes(), 16u16.to_le_bytes(), 16u16.to_le_bytes()].concat());
    let res_off = put(&[72u32.to_le_bytes(), 1u32.to_le_bytes()].concat());
    let sw_off = put(software.as_bytes());
    let icc_off = icc.map(&mut put);
    let mut pixel_off = extra_base + extra.len();
    pixel_off = pixel_off.div_ceil(2) * 2;
    let pixel_len = w * h * 3 * 2;

    let mut ifd: Vec<(u16, u16, u32, [u8; 4])> = vec![
        (256, LONG, 1, (w as u32).to_le_bytes()),
        (257, LONG, 1, (h as u32).to_le_bytes()),
        (258, SHORT, 3, bits_off.to_le_bytes()),
        (259, SHORT, 1, [1, 0, 0, 0]),  // no compression
        (262, SHORT, 1, [2, 0, 0, 0]),  // RGB
        (273, LONG, 1, (pixel_off as u32).to_le_bytes()),
        (277, SHORT, 1, [3, 0, 0, 0]),
        (278, LONG, 1, (h as u32).to_le_bytes()),
        (279, LONG, 1, (pixel_len as u32).to_le_bytes()),
        (282, RATIONAL, 1, res_off.to_le_bytes()),
        (283, RATIONAL, 1, res_off.to_le_bytes()),
        (284, SHORT, 1, [1, 0, 0, 0]), // chunky
        (296, SHORT, 1, [2, 0, 0, 0]), // inches
        (305, ASCII, software.len() as u32, sw_off.to_le_bytes()),
    ];
    if let (Some(p), Some(off)) = (icc, icc_off) {
        ifd.push((34675, UNDEFINED, p.len() as u32, off.to_le_bytes()));
    }
    debug_assert_eq!(ifd.len(), n_tags);

    let mut out = Vec::with_capacity(pixel_off + pixel_len);
    out.extend_from_slice(b"II*\0");
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&(n_tags as u16).to_le_bytes());
    for (tag, typ, count, value) in &ifd {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&typ.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(value);
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // no next IFD
    out.extend_from_slice(&extra);
    out.resize(pixel_off, 0);
    for v in rgb {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}
