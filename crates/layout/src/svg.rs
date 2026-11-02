use agent_browser_dom::{DocumentTree, NodeId};
pub use agent_browser_svg::{
    SvgGradientStop, SvgLinearGradient, SvgPathCommand, SvgRect, SvgSpreadMethod, SvgSurface,
    flatten_svg_path, parse_svg_color, parse_svg_path, rasterize_svg_tree,
    svg_path_bounds as raw_svg_path_bounds,
};

use crate::box_model::Rect;
use crate::raster::Framebuffer;

impl SvgSurface for Framebuffer {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        Framebuffer::set_pixel(self, x, y, rgba);
    }
}

pub fn svg_path_bounds(commands: &[SvgPathCommand]) -> Option<Rect> {
    raw_svg_path_bounds(commands).map(|b| Rect {
        x: b.x,
        y: b.y,
        width: b.width,
        height: b.height,
    })
}

pub fn rasterize_svg_subtree(
    tree: &DocumentTree,
    svg_node: NodeId,
    svg_rect: Rect,
    fb: &mut impl SvgSurface,
) {
    rasterize_svg_tree(
        tree,
        svg_node,
        SvgRect {
            x: svg_rect.x,
            y: svg_rect.y,
            width: svg_rect.width,
            height: svg_rect.height,
        },
        fb,
    );
}
