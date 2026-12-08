use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }

    pub fn from_xywh(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { left: x, top: y, right: x + width, bottom: y + height }
    }

    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn is_empty(&self) -> bool {
        self.width() < 1 || self.height() < 1
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn intersect(&self, other: Rect) -> Rect {
        Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.left + dx, self.top + dy, self.right + dx, self.bottom + dy)
    }
}

#[derive(Clone, Debug)]
pub struct ImageBuf {
    pub width: u32,
    pub height: u32,
    /// BGRA, top-down, stride = width * 4.
    pub pixels: Vec<u8>,
}

impl ImageBuf {
    pub fn new(width: u32, height: u32, color: [u8; 4]) -> Self {
        let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
        for chunk in pixels.chunks_exact_mut(4) {
            chunk.copy_from_slice(&color);
        }
        Self { width, height, pixels }
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0 || self.pixels.is_empty()
    }

    pub fn stride(&self) -> usize {
        self.width as usize * 4
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let offset = (y as usize * self.width as usize + x as usize) * 4;
        let p = &self.pixels[offset..offset + 4];
        [p[0], p[1], p[2], p[3]]
    }

    pub fn crop(&self, rect: Rect) -> ImageBuf {
        let rect = rect.intersect(Rect::from_xywh(0, 0, self.width as i32, self.height as i32));
        if rect.is_empty() {
            return ImageBuf::new(0, 0, [0, 0, 0, 255]);
        }
        let width = rect.width() as u32;
        let height = rect.height() as u32;
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            let src = ((rect.top as u32 + y) as usize * self.width as usize + rect.left as u32 as usize) * 4;
            pixels.extend_from_slice(&self.pixels[src..src + width as usize * 4]);
        }
        ImageBuf { width, height, pixels }
    }

    pub fn scaled(&self, width: u32, height: u32) -> ImageBuf {
        if self.width == 0 || self.height == 0 || width == 0 || height == 0 {
            return ImageBuf::new(width, height, [0, 0, 0, 255]);
        }
        let mut out = ImageBuf::new(width, height, [0, 0, 0, 255]);
        let x_ratio = self.width as f32 / width as f32;
        let y_ratio = self.height as f32 / height as f32;
        for y in 0..height {
            let sy = (y as f32 * y_ratio) as u32;
            for x in 0..width {
                let sx = (x as f32 * x_ratio) as u32;
                let color = self.pixel(sx.min(self.width - 1), sy.min(self.height - 1));
                let offset = (y as usize * width as usize + x as usize) * 4;
                out.pixels[offset..offset + 4].copy_from_slice(&color);
            }
        }
        out
    }

    pub fn save_png(&self, path: &Path) -> std::io::Result<()> {
        let file = std::fs::File::create(path)?;
        let writer = std::io::BufWriter::new(file);
        let mut encoder = png::Encoder::new(writer, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        let mut rgba = Vec::with_capacity(self.pixels.len());
        for chunk in self.pixels.chunks_exact(4) {
            rgba.extend_from_slice(&[chunk[2], chunk[1], chunk[0], chunk[3]]);
        }
        writer.write_image_data(&rgba).map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        Ok(())
    }

    pub fn load_png(path: &Path) -> Option<ImageBuf> {
        let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
        let decoder = png::Decoder::new(file);
        let mut reader = decoder.read_info().ok()?;
        let mut buffer = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buffer).ok()?;
        let width = info.width;
        let height = info.height;
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        match info.color_type {
            png::ColorType::Rgba => {
                for i in 0..(width * height) as usize {
                    pixels[i * 4] = buffer[i * 4 + 2];
                    pixels[i * 4 + 1] = buffer[i * 4 + 1];
                    pixels[i * 4 + 2] = buffer[i * 4];
                    pixels[i * 4 + 3] = buffer[i * 4 + 3];
                }
            }
            png::ColorType::Rgb => {
                for i in 0..(width * height) as usize {
                    pixels[i * 4] = buffer[i * 3 + 2];
                    pixels[i * 4 + 1] = buffer[i * 3 + 1];
                    pixels[i * 4 + 2] = buffer[i * 3];
                    pixels[i * 4 + 3] = 255;
                }
            }
            _ => return None,
        }
        Some(ImageBuf { width, height, pixels })
    }
}
