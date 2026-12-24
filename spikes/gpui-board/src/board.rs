//! The board, painted directly like the egui version.

use std::rc::Rc;

use gpui_kit::{
    App, Bounds, BoxShadow, Corners, DispatchPhase, Entity, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, Rgba, Styled as _,
    TextAlign, TextRun, Window, canvas, fill, point, px, rgb, rgba, size,
};
use shakmaty::{Board, File, Piece, Position as _, Rank, Square};

use crate::{
    ChessyView,
    animation::Slide,
    chess::input::{king_destination, uci_squares},
    pieces::Pieces,
    session::AppMode,
};

const LIGHT: u32 = 0xeeeed2;
const DARK: u32 = 0x769656;
const LAST_MOVE: u32 = 0xffd6405f;
const SELECTED: u32 = 0xffd64096;
const LEGAL: u32 = 0x14550069;
const CHECK: u32 = 0xe61e1e90;
const ENGINE_ARROW: u32 = 0x145abed7;

/// Everything the paint closure needs, copied out of the view.
struct Scene {
    board: Board,
    flipped: bool,
    pieces: Rc<Pieces>,
    last_move: Vec<Square>,
    check: Option<Square>,
    selected: Option<Square>,
    targets: Vec<Square>,
    drag: Option<(Square, Point<Pixels>)>,
    slides: Vec<(Slide, f32)>,
    arrow: Option<(Square, Square)>,
}

impl Scene {
    fn new(view: &ChessyView, now: f64) -> Self {
        let game = &view.session.game;
        let pos = game.current_position();
        let from = view.input.drag.map(|(sq, _)| sq).or(view.input.selected);
        let targets = from.map_or(vec![], |from| {
            pos.legal_moves()
                .iter()
                .filter(|m| m.from() == Some(from))
                .map(king_destination)
                .collect()
        });
        let last_move = game
            .cursor
            .checked_sub(1)
            .and_then(|i| game.moves.get(i))
            .map_or(vec![], |m| m.from().into_iter().chain([m.to()]).collect());
        let arrow = (view.session.mode == AppMode::Analyze && view.session.settings.engine_arrow)
            .then(|| view.session.engine_lines.first()?.pv.first())
            .flatten()
            .and_then(|uci| uci_squares(uci));
        Self {
            board: pos.board().clone(),
            flipped: view.flipped,
            pieces: view.pieces.clone(),
            last_move,
            check: pos
                .is_check()
                .then(|| pos.board().king_of(pos.turn()))
                .flatten(),
            selected: view.input.selected,
            targets,
            drag: view.input.drag,
            slides: view.animator.slides(now).collect(),
            arrow,
        }
    }
}

#[derive(Clone, Copy)]
struct Grid {
    origin: Point<Pixels>,
    cell: Pixels,
    flipped: bool,
}

impl Grid {
    fn new(area: Bounds<Pixels>, flipped: bool) -> Self {
        let cell = area.size.width.min(area.size.height) / 8.0;
        let side = size(cell * 8.0, cell * 8.0);
        let origin = area.center() - point(side.width / 2.0, side.height / 2.0);
        Self {
            origin,
            cell,
            flipped,
        }
    }

    fn bounds(&self) -> Bounds<Pixels> {
        Bounds::new(self.origin, size(self.cell * 8.0, self.cell * 8.0))
    }

    fn cell(&self, sq: Square) -> Bounds<Pixels> {
        let (file, rank) = (sq.file().to_u32() as f32, sq.rank().to_u32() as f32);
        let (x, y) = if self.flipped {
            (7.0 - file, rank)
        } else {
            (file, 7.0 - rank)
        };
        Bounds::new(
            self.origin + point(self.cell * x, self.cell * y),
            size(self.cell, self.cell),
        )
    }

    fn square_at(&self, at: Point<Pixels>) -> Option<Square> {
        if !self.bounds().contains(&at) {
            return None;
        }
        let x = (((at.x - self.origin.x) / self.cell) as u32).min(7);
        let y = (((at.y - self.origin.y) / self.cell) as u32).min(7);
        let (file, rank) = if self.flipped { (7 - x, y) } else { (x, 7 - y) };
        Some(Square::from_coords(File::new(file), Rank::new(rank)))
    }
}

pub fn board(view: &ChessyView, now: f64, entity: Entity<ChessyView>) -> impl IntoElement + use<> {
    let scene = Scene::new(view, now);
    canvas(
        |_, _, _| (),
        move |area, (), window, cx| {
            let grid = Grid::new(area, scene.flipped);
            paint(&scene, grid, window, cx);
            listen(entity, grid, window);
        },
    )
    .size_full()
}

fn listen(entity: Entity<ChessyView>, grid: Grid, window: &mut Window) {
    let view = entity.clone();
    window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble
            && e.button == MouseButton::Left
            && let Some(sq) = grid.square_at(e.position)
        {
            view.update(cx, |view, cx| view.press(sq, e.position, cx));
        }
    });
    let view = entity.clone();
    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && view.read(cx).input.drag.is_some() {
            view.update(cx, |view, cx| {
                if let Some((_, at)) = &mut view.input.drag {
                    *at = e.position;
                }
                cx.notify();
            });
        }
    });
    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
            entity.update(cx, |view, cx| view.release(grid.square_at(e.position), cx));
        }
    });
}

fn paint(scene: &Scene, grid: Grid, window: &mut Window, cx: &mut App) {
    window.paint_drop_shadows(
        grid.bounds(),
        Corners::all(px(6.)),
        &[BoxShadow {
            color: rgba(0x00000046).into(),
            offset: point(px(0.), px(3.)),
            blur_radius: px(18.),
            spread_radius: px(0.),
            inset: false,
        }],
    );

    for sq in Square::ALL {
        let cell = grid.cell(sq);
        let light = (sq.file().to_u32() + sq.rank().to_u32()) % 2 == 1;
        let corners = outer_corners(grid, cell);
        let mut square = |color: Rgba| {
            window.paint_quad(fill(cell, color).corner_radii(corners));
        };
        square(rgb(if light { LIGHT } else { DARK }));
        if scene.last_move.contains(&sq) {
            square(rgba(LAST_MOVE));
        }
        if scene.check == Some(sq) {
            square(rgba(CHECK));
        }
        if scene.selected == Some(sq) {
            square(rgba(SELECTED));
        }
        if scene.targets.contains(&sq) {
            paint_target(cell, scene.board.piece_at(sq).is_some(), window);
        }
        let hidden = scene.drag.is_some_and(|(from, _)| from == sq)
            || scene.slides.iter().any(|(s, _)| s.end == sq);
        if !hidden && let Some(piece) = scene.board.piece_at(sq) {
            paint_piece(scene, piece, cell, window);
        }
    }
    paint_labels(grid, window, cx);

    for (slide, t) in &scene.slides {
        if let Some(piece) = scene.board.piece_at(slide.end) {
            let (start, end) = (grid.cell(slide.start), grid.cell(slide.end));
            let origin = start.origin + (end.origin - start.origin) * *t;
            paint_piece(scene, piece, Bounds::new(origin, start.size), window);
        }
    }
    if let Some((from, to)) = scene.arrow
        && scene.board.piece_at(from).is_some()
    {
        paint_arrow(grid, from, to, rgba(ENGINE_ARROW), window);
    }
    if let Some((from, at)) = scene.drag
        && let Some(piece) = scene.board.piece_at(from)
    {
        let side = grid.cell * 1.12;
        let origin = at - point(side / 2.0, side / 2.0);
        paint_piece(scene, piece, Bounds::new(origin, size(side, side)), window);
    }
}

fn outer_corners(grid: Grid, cell: Bounds<Pixels>) -> Corners<Pixels> {
    let col = ((cell.origin.x - grid.origin.x) / grid.cell).round() as u32;
    let row = ((cell.origin.y - grid.origin.y) / grid.cell).round() as u32;
    let at = |c, r| if (col, row) == (c, r) { px(6.) } else { px(0.) };
    Corners {
        top_left: at(0, 0),
        top_right: at(7, 0),
        bottom_right: at(7, 7),
        bottom_left: at(0, 7),
    }
}

fn paint_target(cell: Bounds<Pixels>, capture: bool, window: &mut Window) {
    let radius = cell.size.width * if capture { 0.48 } else { 0.16 };
    let circle = Bounds::centered_at(cell.center(), size(radius * 2.0, radius * 2.0));
    let quad = if capture {
        fill(circle, rgba(0))
            .border_widths(cell.size.width * 0.09)
            .border_color(rgba(LEGAL))
    } else {
        fill(circle, rgba(LEGAL))
    };
    window.paint_quad(quad.corner_radii(radius));
}

fn paint_piece(scene: &Scene, piece: Piece, cell: Bounds<Pixels>, window: &mut Window) {
    let size_px = f32::from(cell.size.width) * window.scale_factor();
    if let Some(image) = scene.pieces.get(piece, size_px) {
        let _ = window.paint_image(cell, cell, Corners::default(), image, 0, false);
    }
}

fn paint_labels(grid: Grid, window: &mut Window, cx: &mut App) {
    let font_size = grid.cell * 0.2;
    for i in 0..8u32 {
        let (file, rank) = if grid.flipped { (7 - i, i) } else { (i, 7 - i) };
        // Labels take the opposite square's colour so they stay legible.
        let color = rgb(if i % 2 == 0 { LIGHT } else { DARK });
        let mut text = |label: char, at: Point<Pixels>| {
            let run = TextRun {
                len: label.len_utf8(),
                font: window.text_style().font(),
                color: color.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line =
                window
                    .text_system()
                    .shape_line(label.to_string().into(), font_size, &[run], None);
            let _ = line.paint(at, font_size * 1.2, TextAlign::Left, None, window, cx);
        };
        let along = grid.cell * i as f32;
        let far = grid.cell * 8.0;
        text(
            File::new(file).char(),
            grid.origin + point(along + grid.cell * 0.05, far - font_size * 1.25),
        );
        text(
            Rank::new(rank).char(),
            grid.origin + point(far - font_size * 0.8, along + grid.cell * 0.05),
        );
    }
}

/// One outline for the whole arrow, so a translucent colour stays even. A
/// knight move is an L: the long leg first, then the short one.
fn paint_arrow(grid: Grid, from: Square, to: Square, color: Rgba, window: &mut Window) {
    let cell = f32::from(grid.cell);
    let xy = |sq| {
        let c = grid.cell(sq).center();
        (f32::from(c.x), f32::from(c.y))
    };
    let (a, b) = (xy(from), xy(to));
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let steps = ((dx / cell).abs().round(), (dy / cell).abs().round());
    let corner = match steps {
        (1.0, 2.0) => Some((a.0, b.1)),
        (2.0, 1.0) => Some((b.0, a.1)),
        _ => None,
    };

    let half = cell * 0.075;
    let dir = |p: (f32, f32), q: (f32, f32)| {
        let len = (q.0 - p.0).hypot(q.1 - p.1);
        ((q.0 - p.0) / len, (q.1 - p.1) / len)
    };
    let first = dir(a, corner.unwrap_or(b));
    let last = dir(corner.unwrap_or(a), b);
    // `along` the direction from `p`, then `side` to its left.
    let offset = |p: (f32, f32), d: (f32, f32), along: f32, side: f32| {
        (
            p.0 + d.0 * along - d.1 * side,
            p.1 + d.1 * along + d.0 * side,
        )
    };
    let head = -cell * 0.42;
    // Where the two legs' edges meet, on one side of the corner.
    let bend = |c: (f32, f32), side: f32| {
        let p = offset(c, first, 0.0, side);
        offset(p, last, 0.0, side)
    };

    let mut outline = vec![offset(a, first, cell * 0.3, half)];
    outline.extend(corner.map(|c| bend(c, half)));
    outline.extend([
        offset(b, last, head, half),
        offset(b, last, head, cell * 0.22),
        b,
        offset(b, last, head, -cell * 0.22),
        offset(b, last, head, -half),
    ]);
    outline.extend(corner.map(|c| bend(c, -half)));
    outline.push(offset(a, first, cell * 0.3, -half));

    let points: Vec<_> = outline.iter().map(|p| point(px(p.0), px(p.1))).collect();
    let mut path = PathBuilder::fill();
    path.add_polygon(&points, true);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}
