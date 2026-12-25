//! Optional loose PNG textures. Resolve only on a GPU cache miss.
use crate::scene::TextureData;
use std::{
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
};

pub struct Pack {
    root: Option<PathBuf>,
    dump: Option<PathBuf>,
}

fn swap_rb(data: &mut [u8]) {
    for p in data.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
}

fn read(path: &Path, original: &TextureData) -> Result<TextureData, Box<dyn std::error::Error>> {
    let decoder = png::Decoder::new(BufReader::new(File::open(path)?));
    let mut reader = decoder.read_info()?;
    let (w, h) = reader.info().size();
    if w > 2048
        || h > 2048
        || w * original.h != h * original.w
        || reader.info().color_type != png::ColorType::Rgba
        || reader.info().bit_depth != png::BitDepth::Eight
        || reader.info().animation_control.is_some()
    {
        return Err("expected static RGBA8 PNG with matching aspect ratio, up to 2048px".into());
    }
    let mut pixels = vec![0; (4 * w * h) as usize];
    reader.next_frame(&mut pixels)?;
    swap_rb(&mut pixels);
    Ok(TextureData { w, h, pixels })
}

fn dump(path: &Path, t: &TextureData) -> Result<(), Box<dyn std::error::Error>> {
    if path.exists() {
        return Ok(());
    }
    let mut encoder = png::Encoder::new(File::create_new(path)?, t.w, t.h);
    encoder.set_color(png::ColorType::Rgba);
    let mut pixels = t.pixels.clone();
    swap_rb(&mut pixels);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}

impl Pack {
    pub fn new() -> Self {
        let dump = std::env::var_os("WINGBIT_DUMP").map(PathBuf::from);
        if let Some(dir) = &dump {
            if let Err(e) = std::fs::create_dir_all(dir) {
                eprintln!("Texture export: {e}");
            }
        }
        Self {
            root: std::env::var_os("WINGBIT_PACK").map(PathBuf::from),
            dump,
        }
    }
    pub fn resolve(&self, key: u64, t: &TextureData) -> Option<TextureData> {
        if let Some(dir) = &self.dump {
            if let Err(e) = dump(&dir.join(format!("{key:016x}.png")), t) {
                eprintln!("Texture export: {e}");
            }
        }
        let path = self.root.as_ref()?.join(format!("{key:016x}.png"));
        if !path.is_file() {
            return None;
        }
        read(&path, t)
            .map_err(|e| eprintln!("{}: {e}", path.display()))
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn png_roundtrip_preserves_alpha_and_rejects_wrong_aspect() {
        let path = std::env::temp_dir().join(format!("wingbit-pack-{}.png", std::process::id()));
        let t = TextureData {
            w: 2,
            h: 1,
            pixels: vec![0, 20, 255, 0, 85, 11, 45, 230],
        };
        dump(&path, &t).unwrap();
        let data = read(&path, &t).unwrap();
        assert_eq!(t.pixels, data.pixels);
        assert!(
            read(
                &path,
                &TextureData {
                    w: 1,
                    h: 1,
                    ..Default::default()
                }
            )
            .is_err()
        );
        std::fs::remove_file(path).unwrap();
    }
}
