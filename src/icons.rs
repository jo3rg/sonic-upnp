use image::{ImageFormat, Rgba, RgbaImage};
use std::io::Cursor;
use std::path::Path;

/// Map a container title (e.g. "Album Artist", "A", "0-9", "Genre") to a safe icon slug.
pub fn category_slug(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if cleaned.is_empty() {
        "Folder".to_string()
    } else {
        cleaned
    }
}

/// Look up a user-uploaded custom image matching a container title (case-insensitive stem match).
pub fn find_user_image(user_images_dir: &Path, title: &str) -> Option<String> {
    let slug = category_slug(title).to_ascii_lowercase();
    let raw_low = title.trim().to_ascii_lowercase();
    let rd = std::fs::read_dir(user_images_dir).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let stem_slug = category_slug(&stem).to_ascii_lowercase();
        if stem == raw_low || stem_slug == slug {
            return p.file_name().and_then(|s| s.to_str()).map(String::from);
        }
    }
    None
}

/// Render a clean, crisp original 120x120 PNG badge icon for any UPnP browse category or A-Z bucket.
pub fn render_category_icon_png(slug: &str) -> Vec<u8> {
    let size = 120u32;
    let mut img = RgbaImage::new(size, size);

    // Deterministic cohesive palette per category family (aligned with Sonic UPnP obsidian/cobalt identity)
    let low = slug.to_ascii_lowercase();
    let (bg, accent) = if low.len() <= 5 && low.chars().all(|c| c.is_ascii_alphanumeric()) {
        (Rgba([15, 23, 42, 255]), Rgba([56, 189, 248, 255])) // A-Z / 0-9 obsidian + cyan-cobalt
    } else if low.contains("radio") || low.contains("tunein") {
        (Rgba([14, 116, 144, 255]), Rgba([165, 243, 252, 255])) // Radio teal
    } else if low.contains("dynamic") || low.contains("jukebox") || low.contains("shuffle") || low.contains("mix") || low.contains("decade") {
        (Rgba([91, 33, 182, 255]), Rgba([196, 181, 253, 255])) // Smart / mixes violet
    } else if low.contains("new") || low.contains("recent") || low.contains("top") {
        (Rgba([21, 128, 61, 255]), Rgba([134, 239, 172, 255])) // Discovery green
    } else if low.contains("folder") || low.contains("playlist") {
        (Rgba([51, 65, 85, 255]), Rgba([148, 163, 184, 255])) // Slate
    } else if low.contains("stream") || low.contains("bits") || low.contains("freq") || low.contains("type") {
        (Rgba([180, 83, 9, 255]), Rgba([253, 230, 138, 255])) // Technical amber
    } else {
        (Rgba([29, 78, 216, 255]), Rgba([147, 197, 253, 255])) // Primary Sonic UPnP cobalt
    };
    let fg = Rgba([248, 250, 252, 255]);

    // Anti-aliased rounded-square tile (pad=4, radius=26) matching the Acoustic Dial app icon
    let cx = size as f32 / 2.0;
    let cy = size as f32 / 2.0;
    let half = (size as f32 / 2.0) - 4.0;
    let radius = 26.0_f32;
    let inner_half = half - radius;

    let blend = |dst: Rgba<u8>, src: Rgba<u8>, a: f32| -> Rgba<u8> {
        let a = a.clamp(0.0, 1.0);
        let inv = 1.0 - a;
        Rgba([
            (dst[0] as f32 * inv + src[0] as f32 * a).round() as u8,
            (dst[1] as f32 * inv + src[1] as f32 * a).round() as u8,
            (dst[2] as f32 * inv + src[2] as f32 * a).round() as u8,
            255,
        ])
    };

    // Acoustic Dial motif: open 60° upper-right aperture (-75°..-15°) with a crisp 45° signal dot
    let dot_x = cx + 44.0 * (-45.0_f32).to_radians().cos();
    let dot_y = cy + 44.0 * (-45.0_f32).to_radians().sin();

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let qx = (px - cx).abs() - inner_half;
            let qy = (py - cy).abs() - inner_half;
            let sdf = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - radius;
            let tile_alpha = (0.5 - sdf).clamp(0.0, 1.0);
            if tile_alpha <= 0.0 {
                img.put_pixel(x, y, Rgba([0, 0, 0, 0]));
                continue;
            }
            let mut col = bg;

            // Open acoustic dial ring (radius 44, thickness 3.2)
            let dx = px - cx;
            let dy = py - cy;
            let d = dx.hypot(dy);
            let angle = dy.atan2(dx).to_degrees(); // -180..180, -45 is upper-right
            let in_aperture = (-75.0..=-15.0).contains(&angle);
            if !in_aperture {
                let ring_alpha = (1.8 - (d - 44.0).abs()).clamp(0.0, 1.0) * 0.45;
                if ring_alpha > 0.0 {
                    col = blend(col, accent, ring_alpha);
                }
            }

            // 45° signal pulse dot inside the aperture
            let dd = (px - dot_x).hypot(py - dot_y);
            let dot_alpha = (4.2 - dd).clamp(0.0, 1.0);
            if dot_alpha > 0.0 {
                col = blend(col, accent, dot_alpha);
            }

            col[3] = (tile_alpha * 255.0).round() as u8;
            img.put_pixel(x, y, col);
        }
    }

    // Draw bold 1–3 char monogram in center using clean 5x7 bitmap font
    let label = monograph_for(slug);
    draw_text_centered(&mut img, &label, fg);

    let mut out = Cursor::new(Vec::new());
    let _ = img.write_to(&mut out, ImageFormat::Png);
    out.into_inner()
}

fn monograph_for(slug: &str) -> String {
    let low = slug.to_ascii_lowercase();
    match low.as_str() {
        "09" => "0-9".to_string(),
        "albumartist" => "AA".to_string(),
        "albumartistalbum" => "AA".to_string(),
        "artist" => "AR".to_string(),
        "album" => "AL".to_string(),
        "title" => "TI".to_string(),
        "genre" => "GN".to_string(),
        "composer" | "composerwork" => "CP".to_string(),
        "conductor" => "CD".to_string(),
        "orchestra" => "OR".to_string(),
        "soloists" => "SO".to_string(),
        "chorus" => "CH".to_string(),
        "period" => "PR".to_string(),
        "playlists" => "PL".to_string(),
        "dynamicbrowsing" => "DY".to_string(),
        "internetradio" | "radiobrowser" | "userradiostations" | "tuneininternetradio" => "FM".to_string(),
        "foldersfilenamebrowsing" => "FS".to_string(),
        "streamas" => "ST".to_string(),
        "newalbums" | "newtracks" => "NW".to_string(),
        "recentalbums" | "recenttracks" => "RC".to_string(),
        "topartists" | "topalbums" | "toptracks" => "TP".to_string(),
        "additional" => "+".to_string(),
        "bits" => "24".to_string(),
        "frequency" => "HZ".to_string(),
        "channels" => "2C".to_string(),
        "year" => "YR".to_string(),
        "decade" => "DC".to_string(),
        "mixes" => "MX".to_string(),
        "trackmix" => "TM".to_string(),
        "albummix" => "AM".to_string(),
        "decademix" => "DM".to_string(),
        "randomdecade" => "RD".to_string(),
        s if s.len() == 5 && s.ends_with('s') && s[..4].chars().all(|c| c.is_ascii_digit()) => {
            format!("{}S", &s[2..4])
        }
        _ => {
            let up: String = slug
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .take(3)
                .collect::<String>()
                .to_ascii_uppercase();
            if up.is_empty() { "SA".to_string() } else { up }
        }
    }
}

fn draw_text_centered(img: &mut RgbaImage, text: &str, color: Rgba<u8>) {
    let scale = if text.len() == 1 { 6 } else if text.len() == 2 { 5 } else { 4 };
    let char_w = 5 * scale;
    let char_h = 7 * scale;
    let gap = scale;
    let total_w = text.len() * char_w + text.len().saturating_sub(1) * gap;
    let start_x = (img.width() as usize).saturating_sub(total_w) / 2;
    let start_y = (img.height() as usize).saturating_sub(char_h) / 2;

    for (idx, ch) in text.chars().enumerate() {
        let rows = glyph_5x7(ch);
        let ox = start_x + idx * (char_w + gap);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = (ox + rx * scale + sx) as u32;
                            let py = (start_y + ry * scale + sy) as u32;
                            if px < img.width() && py < img.height() {
                                img.put_pixel(px, py, color);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10011, 0b10101, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b10001, 0b01110],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        _ => [0b00000, 0b01110, 0b01110, 0b01110, 0b01110, 0b01110, 0b00000],
    }
}
