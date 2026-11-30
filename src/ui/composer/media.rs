use std::process::Command;

use image::{codecs::png::PngEncoder, ExtendedColorType, ImageBuffer, ImageEncoder, Rgba};

/// Encodes raw RGBA8 pixel buffer into PNG bytes.
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: Vec<u8>) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("Clipboard has 0x0 image data".to_string());
    }
    let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(width, height, rgba)
        .ok_or_else(|| "Clipboard image RGBA buffer size mismatch".to_string())?;
    let mut out = Vec::new();
    let encoder = PngEncoder::new(&mut out);
    encoder
        .write_image(img.as_raw(), width, height, ExtendedColorType::Rgba8)
        .map_err(|err| format!("Failed to encode clipboard image as PNG: {err}"))?;
    Ok(out)
}

/// Reads an image from the OS clipboard and encodes it as PNG bytes with a timestamped filename.
pub fn read_clipboard_image_png() -> anyhow::Result<Option<(String, Vec<u8>)>> {
    let mut clipboard = arboard::Clipboard::new()?;
    let Ok(img) = clipboard.get_image() else {
        return Ok(None);
    };
    let png = encode_rgba_to_png(img.width as u32, img.height as u32, img.bytes.into_owned())
        .map_err(|e| anyhow::anyhow!(e))?;
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
    Ok(Some((format!("pasted-{ts}.png"), png)))
}

/// Encodes raw clipboard RGBA8 pixels to PNG and writes them to `<temp_dir>/obsidian-pasted-<unix_ms>.png`.
pub fn save_clipboard_rgba_to_temp_png(
    temp_dir: &std::path::Path,
    unix_ms: u128,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
) -> Result<(std::path::PathBuf, Vec<u8>), String> {
    let png_bytes = encode_rgba_to_png(width, height, rgba)?;
    let path = temp_dir.join(format!("obsidian-pasted-{unix_ms}.png"));
    std::fs::write(&path, &png_bytes).map_err(|err| {
        format!(
            "Failed to save clipboard image to {}: {err}",
            path.display()
        )
    })?;
    Ok((path, png_bytes))
}

pub(crate) fn run_editor_command(editor: &str, path: &std::path::Path) -> std::io::Result<()> {
    let parts = parse_editor_command(editor)?;
    let (program, args) = parts
        .split_first()
        .filter(|(program, _)| !program.is_empty())
        .ok_or_else(|| std::io::Error::other("Editor command is empty"))?;
    let resolved_program = resolve_editor_program(program);
    let status = Command::new(&resolved_program)
        .args(args)
        .arg(path)
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "Editor exited with status {status}"
        )));
    }
    Ok(())
}

pub(super) fn resolve_editor_program(program: &str) -> std::path::PathBuf {
    crate::config::expand_tilde(program)
}

pub(super) fn parse_editor_command(raw: &str) -> std::io::Result<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;

    for ch in raw.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    in_token = true;
                } else if ch.is_whitespace() {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else {
                    current.push(ch);
                    in_token = true;
                }
            }
        }
    }
    if quote.is_some() {
        return Err(std::io::Error::other("Unclosed quote in editor command"));
    }
    if in_token {
        args.push(current);
    }
    Ok(args)
}
