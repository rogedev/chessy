use std::{cell::RefCell, collections::HashMap, sync::Arc};

use gpui_kit::RenderImage;
use resvg::{tiny_skia, usvg};
use shakmaty::{Color, Piece, Role};

pub struct Pieces {
    trees: HashMap<Piece, usvg::Tree>,
    cache: RefCell<HashMap<(Piece, u32), Arc<RenderImage>>>,
}

impl Pieces {
    pub fn load(set: &str) -> Self {
        let mut trees = HashMap::new();
        for (c, color) in [('w', Color::White), ('b', Color::Black)] {
            for role in Role::ALL {
                let name = format!("pieces/{set}/{c}{}.svg", role.upper_char());
                if let Ok(svg) = std::fs::read(crate::paths::asset_path(&name))
                    && let Ok(tree) = usvg::Tree::from_data(&svg, &usvg::Options::default())
                {
                    trees.insert(Piece { color, role }, tree);
                }
            }
        }
        Self {
            trees,
            cache: RefCell::default(),
        }
    }

    pub fn get(&self, piece: Piece, size_px: f32) -> Option<Arc<RenderImage>> {
        let size = (size_px.ceil() as u32).div_ceil(16).clamp(1, 64) * 16;
        if let Some(image) = self.cache.borrow().get(&(piece, size)) {
            return Some(image.clone());
        }
        let image = Arc::new(rasterize(self.trees.get(&piece)?, size)?);
        self.cache.borrow_mut().insert((piece, size), image.clone());
        Some(image)
    }
}

fn rasterize(tree: &usvg::Tree, size: u32) -> Option<RenderImage> {
    let scale = size as f32 / tree.size().width().max(tree.size().height());
    let mut pixmap = tiny_skia::Pixmap::new(size, size)?;
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    // GPUI wants BGRA with straight alpha, resvg draws premultiplied RGBA.
    let bgra = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.blue(), c.green(), c.red(), c.alpha()]
        })
        .collect();
    let buffer = image::RgbaImage::from_raw(size, size, bgra)?;
    Some(RenderImage::new([image::Frame::new(buffer)]))
}
