use std::env;
use std::error::Error;
use std::fs;
use std::ops::RangeInclusive;
use std::path::PathBuf;

// Icon width and height in pixels.
const ICON_DIM: u8 = 32;
// Bits per pixel of the BGRA image.
const BIT_COUNT: u16 = 32;
const ICONDIR_LEN: u32 = 6;
const ICONDIRENTRY_LEN: u32 = 16;
const BITMAPINFOHEADER_LEN: u32 = 40;
// Id of the icon resource in the executable. `src/tray/mod.rs` includes it from the
// generated `icon_id.rs`, so the resource and the code that loads it cannot disagree.
const ICON_RESOURCE_ID: &str = "1";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR not set")?);
    let ico_path = out_dir.join("ortho.ico");
    fs::write(&ico_path, build_ortho_ico())?;
    let id_source = format!("const APP_ICON_RESOURCE_ID: usize = {ICON_RESOURCE_ID};\n");
    fs::write(out_dir.join("icon_id.rs"), id_source)?;
    let ico_str = ico_path.to_str().ok_or("non-UTF8 OUT_DIR path")?;
    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id(ico_str, ICON_RESOURCE_ID);
    res.set("ProductName", "Ortho");
    res.set("FileDescription", "Ortho - Fast Rectangle-style Window Manager");
    res.set("LegalCopyright", "MIT License");
    res.compile()?;
    Ok(())
}

// Generates a 32x32 32-bit BGRA `.ico` depicting a 3-pane tiled desktop layout.
fn build_ortho_ico() -> Vec<u8> {
    let dim = u32::from(ICON_DIM);
    let xor_bytes = dim * dim * 4;
    // 1 bit per pixel, every row padded to 4 bytes.
    let and_row = [0_u8; 4];
    let and_bytes = dim * 4;
    let dib_size = BITMAPINFOHEADER_LEN + xor_bytes + and_bytes;
    let image_offset = ICONDIR_LEN + ICONDIRENTRY_LEN;
    // The capacity is only a hint, so a failed conversion may fall back to zero.
    let total = image_offset + dib_size;
    let mut buf = Vec::with_capacity(usize::try_from(total).unwrap_or_default());
    // ICONDIR header (6 bytes): reserved = 0, type = 1 (ICO), count = 1
    buf.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
    // ICONDIRENTRY (16 bytes): width, height, colors = 0, reserved = 0,
    // planes = 1, bit count, image size, image offset
    buf.extend_from_slice(&[ICON_DIM, ICON_DIM, 0, 0]);
    buf.extend_from_slice(&1_u16.to_le_bytes());
    buf.extend_from_slice(&BIT_COUNT.to_le_bytes());
    buf.extend_from_slice(&dib_size.to_le_bytes());
    buf.extend_from_slice(&image_offset.to_le_bytes());
    // BITMAPINFOHEADER (40 bytes)
    buf.extend_from_slice(&BITMAPINFOHEADER_LEN.to_le_bytes());
    buf.extend_from_slice(&dim.to_le_bytes());
    buf.extend_from_slice(&(dim * 2).to_le_bytes()); // Combined height of XOR + AND masks
    buf.extend_from_slice(&1_u16.to_le_bytes());
    buf.extend_from_slice(&BIT_COUNT.to_le_bytes());
    buf.extend_from_slice(&0_u32.to_le_bytes());
    buf.extend_from_slice(&xor_bytes.to_le_bytes());
    buf.extend_from_slice(&[0_u8; 16]);
    // Bottom-up 32x32 BGRA pixel grid
    for row_bottom in 0..ICON_DIM {
        let y = (ICON_DIM - 1) - row_bottom;
        for x in 0..ICON_DIM {
            buf.extend_from_slice(&pixel_bgra(x, y));
        }
    }
    // 1-bit AND mask (all 0 = alpha channel controls transparency)
    for _ in 0..ICON_DIM {
        buf.extend_from_slice(&and_row);
    }
    buf
}

fn in_rect(x: u8, y: u8, x_range: RangeInclusive<u8>, y_range: RangeInclusive<u8>) -> bool {
    x_range.contains(&x) && y_range.contains(&y)
}

// Computes the BGRA color for pixel `(x, y)` (top-down coordinates `0..32`).
fn pixel_bgra(x: u8, y: u8) -> [u8; 4] {
    if !in_rect(x, y, 2..=29, 2..=29) {
        return [0, 0, 0, 0];
    }
    let on_x_edge = x == 2 || x == 29;
    let on_y_edge = y == 2 || y == 29;
    if on_x_edge && on_y_edge {
        return [0, 0, 0, 0];
    }
    if on_x_edge || on_y_edge {
        let v = 220_u8.saturating_sub(y * 6);
        return [v, v, v, 255];
    }
    let in_frame = in_rect(x, y, 6..=25, 6..=25);
    let on_frame_edge = x == 6 || x == 25 || y == 6 || y == 25 || x == 15 || (x > 15 && y == 15);
    if in_frame && on_frame_edge {
        return [235, 235, 240, 255];
    }
    let left_pane = in_rect(x, y, 8..=13, 8..=23);
    let tr_pane = in_rect(x, y, 17..=23, 8..=13);
    let br_pane = in_rect(x, y, 17..=23, 17..=23);
    if left_pane || tr_pane || br_pane {
        let shade = 250 - (y * 2) - (x % 3) * 4;
        return [shade, shade, shade, 255];
    }
    [14, 12, 12, 255]
}
