//! How a navigator row lays out the detail: its home tile, the page the row picks, divided
//! with the tiles pinned beside it.

use std::collections::{HashMap, HashSet};

use but_tty::Status;
use gpui::{Context, Entity};

use super::{Pane, ProjectId, ProjectTab, Selection, Store, StoreEvent};
use crate::backend::{Checkout, FullName};
use crate::terminal::{Terminal, TerminalId};

/// A navigator row, by what stays the same while agents rewrite it: a commit by its change ID,
/// anything else by its selection.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RowKey {
    Commit(ProjectId, String),
    Row(Selection),
    /// A project's page pinned on a tab, so it can sit beside its own row. It's what the tile
    /// opened on: its tabs go on working there.
    Tab(ProjectId, ProjectTab),
    /// A row's changes on their own, so they can sit beside its brief.
    Changes(Selection),
}

impl RowKey {
    /// The project it's in.
    pub fn project(&self) -> &ProjectId {
        match self {
            RowKey::Commit(project, _) | RowKey::Tab(project, _) => project,
            RowKey::Row(selection) | RowKey::Changes(selection) => selection.project(),
        }
    }

    /// Whether it's a commit being made, whose page lasts only till it's made, so it neither
    /// tiles nor is pinned.
    fn pending(&self) -> bool {
        matches!(self, RowKey::Row(Selection::Pending(..)))
    }
}

/// Which way a division lays out its parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Axis {
    /// Side by side, left to right.
    Across,
    /// One above the other, top to bottom.
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Tile {
    /// The page of the row the tiling is for, which follows the navigator. It closes only as a
    /// terminal, whose place a terminal pinned beside it takes: see [`Tiling::promote`].
    Home,
    /// Another row's page, whatever the navigator selects: a terminal's is the terminal.
    Pinned(RowKey),
}

impl Tile {
    /// The row it shows in `row`'s tiling: the row itself for the home tile.
    pub fn shows<'a>(&'a self, row: &'a RowKey) -> &'a RowKey {
        match self {
            Tile::Home => row,
            Tile::Pinned(pinned) => pinned,
        }
    }
}

/// The tiles a row lays out, in a tree of divisions.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Tiling {
    Tile(Tile),
    /// Two or more parts along `axis`, each with its share of the room, the shares adding to 1.
    Divided {
        axis: Axis,
        parts: Vec<(f32, Tiling)>,
    },
}

/// Where a tile goes, in shares of the room the tiling has, from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// How far apart, in shares of the room, two edges can be and still count as the same edge, as
/// shares added up differently rarely land on quite the same place.
const SAME_EDGE: f32 = 1e-4;

/// Those of `places` nearest `from` on `side`, each with how much of `from` it's level with, in
/// their order. None past the edge of the room, nor beside something with nothing level with it
/// there. Tiles and a page's panes both go by this.
pub fn nearest_beside<'a, T: PartialEq>(
    places: &'a [(T, Area)],
    from: &T,
    side: Side,
) -> Vec<(&'a T, f32)> {
    let Some((_, at)) = places.iter().find(|(place, _)| place == from) else {
        return Vec::new();
    };
    let beside: Vec<(&T, f32, f32)> = (places.iter())
        .filter_map(|(place, area)| {
            let gap = match side {
                Side::Left => at.left - (area.left + area.width),
                Side::Right => area.left - (at.left + at.width),
                Side::Top => at.top - (area.top + area.height),
                Side::Bottom => area.top - (at.top + at.height),
            };
            let level = match side.axis() {
                Axis::Across => {
                    (at.top + at.height).min(area.top + area.height) - at.top.max(area.top)
                }
                Axis::Down => {
                    (at.left + at.width).min(area.left + area.width) - at.left.max(area.left)
                }
            };
            (gap > -SAME_EDGE && level > SAME_EDGE).then_some((place, gap, level))
        })
        .collect();
    let nearest = (beside.iter()).fold(f32::INFINITY, |nearest, (_, gap, _)| nearest.min(*gap));
    (beside.into_iter())
        .filter(|(_, gap, _)| *gap < nearest + SAME_EDGE)
        .map(|(place, _, level)| (place, level))
        .collect()
}

/// Those of `places` along their edge on `side`, in their order.
pub fn along_edge<T>(places: &[(T, Area)], side: Side) -> Vec<&T> {
    let inset = |area: &Area| match side {
        Side::Left => area.left,
        Side::Right => -(area.left + area.width),
        Side::Top => area.top,
        Side::Bottom => -(area.top + area.height),
    };
    let edge = (places.iter()).fold(f32::INFINITY, |edge, (_, area)| edge.min(inset(area)));
    (places.iter())
        .filter(|(_, area)| inset(area) < edge + SAME_EDGE)
        .map(|(place, _)| place)
        .collect()
}

/// The tile on `side` of `from`, of `tiles`, as [`Tiling::areas`] lists them: of those nearest,
/// `came_from`, so that going back goes back, else the one most level with it, the first listed
/// if two are.
pub fn tile_beside(
    tiles: &[(Tile, Area)],
    from: &Tile,
    side: Side,
    came_from: Option<&Tile>,
) -> Option<Tile> {
    let nearest = nearest_beside(tiles, from, side);
    let back = (nearest.iter()).find(|(tile, _)| Some(*tile) == came_from);
    (back.or(nearest.iter().min_by(|(_, a), (_, b)| b.total_cmp(a))))
        .map(|(tile, _)| (*tile).clone())
}

/// What's dragged to resize: the gap between two tiles, by their division's path and the part
/// it's after, or a pane's edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DividerDrag {
    Tiles(Vec<usize>, usize),
    /// Where the lines between tiles meet, by each line's division and the part it's after.
    Junction(Vec<(Vec<usize>, usize)>),
    Pane(Pane),
}

impl DividerDrag {
    /// Whether dragging it moves `line`: itself, or one of those that meet at it.
    pub fn moves(&self, line: &DividerDrag) -> bool {
        match (self, line) {
            (DividerDrag::Junction(lines), DividerDrag::Tiles(path, after)) => {
                (lines.iter()).any(|(of, at)| of == path && at == after)
            }
            _ => self == line,
        }
    }
}

/// The line between two parts of a division, which dragging moves.
#[derive(Debug, Clone, PartialEq)]
pub struct Divider {
    /// The division, by the part each division above it is in, from the top.
    pub path: Vec<usize>,
    /// It's after this part, before the next.
    pub after: usize,
    pub axis: Axis,
    /// The room the division has.
    pub room: Area,
    /// How far along `axis` of all the room the line is: from the left across, from the top
    /// down.
    pub at: f32,
}

/// A side of a tile, or of the room all the tiles share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// Where a tile dragged by its bar goes as it's let go.
#[derive(Debug, Clone, PartialEq)]
pub enum Landing {
    /// Back where it was.
    Stay,
    /// On a side of another tile, taking its room from that tile alone.
    Beside(Tile, Side),
    /// Along a side of the whole room, as long as it is.
    Edge(Side),
    /// Out of the row it's in, below all of it.
    BelowRow,
}

/// Which way `area` is from `own`, where it's right beside it: past it, the side of `area` away
/// from `own`.
fn beyond(own: Area, area: Area) -> Option<Side> {
    let ends = |area: Area| (area.left + area.width, area.top + area.height);
    let ((own_right, own_bottom), (right, bottom)) = (ends(own), ends(area));
    let across = area.top < own_bottom && bottom > own.top;
    let down = area.left < own_right && right > own.left;
    match () {
        () if across && area.left >= own_right - 1e-4 => Some(Side::Right),
        () if across && right <= own.left + 1e-4 => Some(Side::Left),
        () if down && area.top >= own_bottom - 1e-4 => Some(Side::Bottom),
        () if down && bottom <= own.top + 1e-4 => Some(Side::Top),
        () => None,
    }
}

/// Where over the tiles a dragged tile lands where, in shares of the room: see
/// [`Tiling::landing_at`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zones {
    /// How far in from the room's left, and from its bottom, the pointer lands a tile along
    /// that side.
    pub edge: (f32, f32),
    /// How far in from the room's right the pointer lands a tile along it: further than the
    /// others, as past its left are the navigator and past its bottom the status bar, and past
    /// its right only the window's edge.
    pub right: f32,
    /// How far down a tile its bar's row reaches, which lands one dragged beside it or in its
    /// place, rather than above or below it.
    pub bar: f32,
}

/// How dragging a tile by its bar feels, tried out on Settings' Developer page until it's
/// settled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileDragFeel {
    /// How far the pointer moves before the tile comes off, in design pixels.
    pub lift: f32,
    /// How long the pointer rests over a landing before the tiles make room there, in
    /// milliseconds.
    pub wait: f32,
    /// [`Zones::edge`], in design pixels.
    pub edge: f32,
    /// [`Zones::right`], in design pixels.
    pub right_edge: f32,
    /// [`Zones::bar`], in design pixels.
    pub bar: f32,
    /// How long the other tiles take to move, in milliseconds.
    pub reflow: f32,
    /// How long the dragged tile takes to grow or shrink to the room it'd land in, in
    /// milliseconds.
    pub resize: f32,
    /// How far in from the left and right of all the tiles a row dragged from the navigator
    /// lands as a tile, in design pixels.
    pub row_zone: f32,
    /// How long the pointer rests in one of those zones before the row's tile starts to slide
    /// in, in milliseconds, so a drag on its way to a terminal passes through.
    pub row_wait: f32,
    /// How far in the row's tile slides while it's held there, in design pixels.
    pub row_peek: f32,
}

impl Default for TileDragFeel {
    fn default() -> Self {
        Self {
            lift: 4.,
            wait: 100.,
            edge: 32.,
            right_edge: 96.,
            bar: 48.,
            reflow: 150.,
            resize: 110.,
            row_zone: 96.,
            row_wait: 150.,
            row_peek: 64.,
        }
    }
}

/// The selected row's tiling as it's drawn in a frame while its tiles move.
#[derive(Debug, Clone, PartialEq)]
pub struct Drawn {
    pub areas: Vec<(Tile, Area)>,
    /// The lines between them, as they're drawn.
    pub dividers: Vec<Divider>,
    /// The tiling at rest, or as a tile dragged shows it would land, where each tile's page
    /// lays out.
    pub rest: Tiling,
    /// The tile dragged by its bar or zoomed, drawn over the others.
    pub lifted: Option<Tile>,
    /// Whether that tile is zoomed, whose page lays out as it's drawn.
    pub zoomed: bool,
}

/// Where lines between tiles of both ways meet, which dragging moves together.
#[derive(Debug, Clone, PartialEq)]
pub struct Junction {
    /// How far across and down all the room it is.
    pub at: (f32, f32),
    pub dividers: Vec<Divider>,
}

impl Junction {
    /// Whether a line runs from it toward `side`.
    pub fn reaches(&self, side: Side) -> bool {
        let (x, y) = self.at;
        self.dividers.iter().any(|divider| {
            let room = divider.room;
            let past = JUNCTION_NEAR;
            match (divider.axis, side) {
                (Axis::Across, Side::Top) => room.top < y - past,
                (Axis::Across, Side::Bottom) => room.top + room.height > y + past,
                (Axis::Down, Side::Left) => room.left < x - past,
                (Axis::Down, Side::Right) => room.left + room.width > x + past,
                (Axis::Across, Side::Left | Side::Right)
                | (Axis::Down, Side::Top | Side::Bottom) => false,
            }
        })
    }
}

/// How near lines are, of all the room, to meet at one junction, as the gaps between tiles make
/// them look one.
const JUNCTION_NEAR: f32 = 0.004;

/// Where `dividers` meet: each line across that touches one down, and those lined up with them.
pub fn junctions(dividers: &[Divider]) -> Vec<Junction> {
    let along = |axis| dividers.iter().filter(move |divider| divider.axis == axis);
    let mut junctions: Vec<Junction> = Vec::new();
    for across in along(Axis::Across) {
        for down in along(Axis::Down) {
            let (x, y) = (across.at, down.at);
            let within = |at: f32, start: f32, length: f32| {
                at >= start - JUNCTION_NEAR && at <= start + length + JUNCTION_NEAR
            };
            if !within(x, down.room.left, down.room.width)
                || !within(y, across.room.top, across.room.height)
            {
                continue;
            }
            let near = junctions.iter_mut().find(|junction| {
                (junction.at.0 - x).abs() < JUNCTION_NEAR
                    && (junction.at.1 - y).abs() < JUNCTION_NEAR
            });
            match near {
                Some(junction) => {
                    for divider in [across, down] {
                        if !junction.dividers.contains(divider) {
                            junction.dividers.push(divider.clone());
                        }
                    }
                }
                None => junctions.push(Junction {
                    at: (x, y),
                    dividers: vec![across.clone(), down.clone()],
                }),
            }
        }
    }
    junctions
}

/// An axis, as the side a split along it puts the new tile on: after the one it divides.
impl From<Axis> for Side {
    fn from(axis: Axis) -> Side {
        match axis {
            Axis::Across => Side::Right,
            Axis::Down => Side::Bottom,
        }
    }
}

impl Side {
    pub fn axis(self) -> Axis {
        match self {
            Side::Left | Side::Right => Axis::Across,
            Side::Top | Side::Bottom => Axis::Down,
        }
    }

    /// Whether a tile on this side comes after what it's beside, in its division.
    fn after(self) -> bool {
        matches!(self, Side::Right | Side::Bottom)
    }

    pub fn opposite(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
            Side::Top => Side::Bottom,
            Side::Bottom => Side::Top,
        }
    }

    /// The side a tile going this way takes of what it goes into, laid out the other way.
    fn entered(self) -> Side {
        match self.axis() {
            Axis::Across => Side::Top,
            Axis::Down => Side::Left,
        }
    }
}

impl Area {
    pub const WHOLE: Area = Area {
        left: 0.,
        top: 0.,
        width: 1.,
        height: 1.,
    };

    /// `at` of the way from it to `to`.
    pub fn toward(self, to: Area, at: f32) -> Area {
        let mix = |from: f32, to: f32| from + (to - from) * at;
        Area {
            left: mix(self.left, to.left),
            top: mix(self.top, to.top),
            width: mix(self.width, to.width),
            height: mix(self.height, to.height),
        }
    }

    fn holds(&self, (x, y): (f32, f32)) -> bool {
        x >= self.left && x < self.left + self.width && y >= self.top && y < self.top + self.height
    }

    fn along(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Across => self.width,
            Axis::Down => self.height,
        }
    }

    fn same_size(&self, other: &Area) -> bool {
        (self.width - other.width).abs() < 1e-4 && (self.height - other.height).abs() < 1e-4
    }

    /// Whether it reaches all of `other`.
    fn covers(&self, other: &Area) -> bool {
        self.left <= other.left + 1e-4
            && self.top <= other.top + 1e-4
            && self.left + self.width >= other.left + other.width - 1e-4
            && self.top + self.height >= other.top + other.height - 1e-4
    }
}

/// How many rows divide the detail into tiles, the most tiles one shows, how many of their
/// tiles are terminals, and whether any row divides it side by side or one above the other. A
/// row whose page is its only tile isn't divided.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TileCounts {
    pub divided_rows: usize,
    pub most_tiles: usize,
    pub terminals: usize,
    pub across: bool,
    pub down: bool,
}

impl TileCounts {
    fn of<'a>(tilings: impl IntoIterator<Item = &'a Tiling>) -> Self {
        let mut counts = TileCounts {
            most_tiles: 1,
            ..TileCounts::default()
        };
        for tiling in tilings {
            let tiles = tiling.areas().len();
            if tiles < 2 {
                continue;
            }
            counts.divided_rows += 1;
            counts.most_tiles = counts.most_tiles.max(tiles);
            counts.terminals += tiling.pinned_terminals().count();
            counts.across |= tiling.divides(Axis::Across);
            counts.down |= tiling.divides(Axis::Down);
        }
        counts
    }
}

impl Default for Tiling {
    fn default() -> Self {
        Tiling::Tile(Tile::Home)
    }
}

impl Tiling {
    fn divides(&self, axis: Axis) -> bool {
        match self {
            Tiling::Tile(_) => false,
            Tiling::Divided { axis: own, parts } => {
                *own == axis || parts.iter().any(|(_, part)| part.divides(axis))
            }
        }
    }

    /// Whether it's the home tile alone, as a row is until something is pinned beside it.
    pub fn is_home_only(&self) -> bool {
        *self == Tiling::Tile(Tile::Home)
    }

    /// Divide `at`'s room with `pinned`, which takes the half on `side` of it: an axis, the half
    /// after it. Beside another part of a division along the same axis, it's a part of that
    /// one, so three across take a third each once divided again, as tmux's panes do.
    pub fn pin(&mut self, at: &Tile, side: impl Into<Side>, pinned: RowKey) {
        self.pin_on(at, side.into(), pinned);
    }

    fn pin_on(&mut self, at: &Tile, side: Side, pinned: RowKey) {
        let (axis, after) = (side.axis(), side.after());
        let new = Tiling::Tile(Tile::Pinned(pinned.clone()));
        match self {
            Tiling::Tile(tile) if tile == at => {
                let old = std::mem::take(self);
                let parts = match after {
                    true => vec![(0.5, old), (0.5, new)],
                    false => vec![(0.5, new), (0.5, old)],
                };
                *self = Tiling::Divided { axis, parts };
            }
            Tiling::Tile(_) => {}
            Tiling::Divided { axis: along, parts } => {
                let here =
                    (parts.iter()).position(|(_, part)| matches!(part, Tiling::Tile(t) if t == at));
                match here {
                    Some(ix) if *along == axis => {
                        let n = parts.len() as f32;
                        for (share, _) in parts.iter_mut() {
                            *share *= n / (n + 1.);
                        }
                        parts.insert(ix + usize::from(after), (1. / (n + 1.), new));
                    }
                    _ => {
                        for (_, part) in parts.iter_mut() {
                            part.pin_on(at, side, pinned.clone());
                        }
                    }
                }
            }
        }
    }

    /// Take away the tiles `keep` refuses, the parts beside each growing into its room. The
    /// home tile always stays.
    pub fn retain(&mut self, keep: &impl Fn(&RowKey) -> bool) {
        self.retain_tiles(&|tile| match tile {
            Tile::Home => true,
            Tile::Pinned(pinned) => keep(pinned),
        });
    }

    /// Take the home tile away, its room going to the parts beside it, and make `pinned`'s
    /// tile the home one where it is: the tiling of `pinned`'s row now.
    pub fn promote(&mut self, pinned: &RowKey) {
        self.retain_tiles(&|tile| *tile != Tile::Home);
        self.replace(&Tile::Pinned(pinned.clone()), Tile::Home);
    }

    /// As it was with `row` in the home tile's place, the home tile being in `heir`'s: what
    /// [`Self::promote`] took away, as a tile that can slide shut in the tiling of `heir`'s row.
    pub fn before_promoting(&self, row: &RowKey, heir: &RowKey) -> Tiling {
        let mut before = self.clone();
        before.replace(&Tile::Home, Tile::Pinned(row.clone()));
        before.replace(&Tile::Pinned(heir.clone()), Tile::Home);
        before
    }

    /// With `pinned` along `side` of all the room, as tall or wide as it is, in half the room of
    /// what's there: the part at that end of a division along `side`, else everything. Not
    /// where it has a tile already, which stays where it is.
    fn pinned_along(&self, side: Side, pinned: RowKey) -> Option<Tiling> {
        let tile = Tile::Pinned(pinned);
        if self.has(&tile) {
            return None;
        }
        let mut tiling = self.clone();
        tiling.put_along(side, Tiling::Tile(tile), 0.5);
        Some(tiling)
    }

    /// Where each tile is drawn with `tile` growing over the others to take all the room, `at`
    /// of the way there, last, to go on top. The others stay as they are, and once it's there
    /// only the home tile is left under it, for the page and terminal it lays out to stay put.
    pub fn zoomed(&self, tile: &Tile, at: f32) -> Vec<(Tile, Area)> {
        let (grown, others): (Vec<_>, Vec<_>) = self
            .areas()
            .into_iter()
            .partition(|(other, _)| other == tile);
        let others = others
            .into_iter()
            .filter(|(other, _)| at < 1. || *other == Tile::Home);
        let grown = (grown.into_iter()).map(|(tile, area)| (tile, area.toward(Area::WHOLE, at)));
        others.chain(grown).collect()
    }

    /// Whether `tile`, zoomed in the tiling `before`, stays zoomed now it's this one: only
    /// another tile going leaves it so.
    pub fn keeps_zoom(&self, tile: &Tile, before: &Tiling) -> bool {
        self.has(tile) && self.areas().len() < before.areas().len()
    }

    /// `at` of the way to `to`, which has the same divisions with other shares.
    pub fn toward(&self, to: &Tiling, at: f32) -> Tiling {
        let mut drawn = self.clone();
        drawn.move_toward(to, at);
        drawn
    }

    fn move_toward(&mut self, to: &Tiling, at: f32) {
        if let (Tiling::Divided { parts, .. }, Tiling::Divided { parts: to, .. }) = (self, to) {
            for ((share, part), (to_share, to_part)) in parts.iter_mut().zip(to) {
                *share += (to_share - *share) * at;
                part.move_toward(to_part, at);
            }
        }
    }

    /// As it's drawn while `pinned`'s tile, just pinned, opens out of the split: `open` of its
    /// share, from 0 to 1, the parts beside it keeping the rest in theirs' proportions.
    pub fn opening(&self, pinned: &RowKey, open: f32) -> Tiling {
        let mut drawn = self.clone();
        drawn.open_part(&Tile::Pinned(pinned.clone()), open);
        drawn
    }

    fn open_part(&mut self, tile: &Tile, open: f32) {
        let Tiling::Divided { parts, .. } = self else {
            return;
        };
        let here =
            (parts.iter()).position(|(_, part)| matches!(part, Tiling::Tile(t) if t == tile));
        let Some((share, _)) = here.and_then(|ix| parts.get(ix)) else {
            for (_, part) in parts.iter_mut() {
                part.open_part(tile, open);
            }
            return;
        };
        let (opened, rest) = (*share * open, 1. - *share);
        for (ix, (share, _)) in parts.iter_mut().enumerate() {
            *share = match Some(ix) == here {
                true => opened,
                false if rest > 0. => *share / rest * (1. - opened),
                false => *share,
            };
        }
    }

    fn retain_tiles(&mut self, keep: &impl Fn(&Tile) -> bool) {
        let Tiling::Divided { parts, .. } = self else {
            return;
        };
        for (_, part) in parts.iter_mut() {
            part.retain_tiles(keep);
        }
        parts.retain(|(_, part)| match part {
            Tiling::Tile(tile) => keep(tile),
            Tiling::Divided { .. } => true,
        });
        let total: f32 = parts.iter().map(|(share, _)| share).sum();
        for (share, _) in parts.iter_mut() {
            *share /= total;
        }
        if parts.len() == 1
            && let Some((_, only)) = parts.pop()
        {
            *self = only;
        }
    }

    fn replace(&mut self, old: &Tile, new: Tile) {
        match self {
            Tiling::Tile(tile) if tile == old => *tile = new,
            Tiling::Tile(_) => {}
            Tiling::Divided { parts, .. } => {
                for (_, part) in parts.iter_mut() {
                    part.replace(old, new.clone());
                }
            }
        }
    }

    /// The terminals pinned in it, in the order they're laid out.
    pub fn pinned_terminals(&self) -> impl Iterator<Item = TerminalId> {
        (self.areas().into_iter()).filter_map(|(tile, _)| match tile {
            Tile::Pinned(RowKey::Row(Selection::Terminal(_, id))) => Some(id),
            Tile::Pinned(_) | Tile::Home => None,
        })
    }

    pub fn areas(&self) -> Vec<(Tile, Area)> {
        let mut areas = Vec::new();
        self.lay_out(Area::WHOLE, &mut areas);
        areas
    }

    fn lay_out(&self, room: Area, areas: &mut Vec<(Tile, Area)>) {
        match self {
            Tiling::Tile(tile) => areas.push((tile.clone(), room)),
            Tiling::Divided { axis, parts } => {
                let mut at = 0.;
                for (share, part) in parts {
                    let area = match axis {
                        Axis::Across => Area {
                            left: room.left + room.width * at,
                            width: room.width * share,
                            ..room
                        },
                        Axis::Down => Area {
                            top: room.top + room.height * at,
                            height: room.height * share,
                            ..room
                        },
                    };
                    part.lay_out(area, areas);
                    at += share;
                }
            }
        }
    }

    /// The lines between the parts of each division, which move as they're dragged.
    pub fn dividers(&self) -> Vec<Divider> {
        let mut dividers = Vec::new();
        self.divide(Area::WHOLE, &mut Vec::new(), &mut dividers);
        dividers
    }

    fn divide(&self, room: Area, path: &mut Vec<usize>, dividers: &mut Vec<Divider>) {
        let Tiling::Divided { axis, parts } = self else {
            return;
        };
        let (start, length) = match axis {
            Axis::Across => (room.left, room.width),
            Axis::Down => (room.top, room.height),
        };
        let mut at = 0.;
        for (ix, (share, part)) in parts.iter().enumerate() {
            let area = match axis {
                Axis::Across => Area {
                    left: start + length * at,
                    width: length * share,
                    ..room
                },
                Axis::Down => Area {
                    top: start + length * at,
                    height: length * share,
                    ..room
                },
            };
            path.push(ix);
            part.divide(area, path, dividers);
            path.pop();
            at += share;
            if ix + 1 < parts.len() {
                dividers.push(Divider {
                    path: path.clone(),
                    after: ix,
                    axis: *axis,
                    room,
                    at: start + length * at,
                });
            }
        }
    }

    /// Move the line after part `after` of the division at `path` to `at` of the division's
    /// room, from its start, keeping both parts beside it at least `min` of it.
    pub fn move_divider(&mut self, path: &[usize], after: usize, at: f32, min: f32) {
        let Some(Tiling::Divided { parts, .. }) = self.division(path) else {
            return;
        };
        let start: f32 = parts.iter().take(after).map(|(share, _)| share).sum();
        let (Some((before, _)), Some((next, _))) = (parts.get(after), parts.get(after + 1)) else {
            return;
        };
        let both = before + next;
        // Where they're too small for `min` already, as a narrow window leaves them, they stay.
        let min = min.min(both / 2.);
        let before = (at - start).clamp(min, both - min);
        if let Some((share, _)) = parts.get_mut(after) {
            *share = before;
        }
        if let Some((share, _)) = parts.get_mut(after + 1) {
            *share = both - before;
        }
    }

    /// Give each part of the division at `path` the same room.
    pub fn even_out(&mut self, path: &[usize]) {
        if let Some(Tiling::Divided { parts, .. }) = self.division(path) {
            let n = parts.len() as f32;
            for (share, _) in parts.iter_mut() {
                *share = 1. / n;
            }
        }
    }

    /// The path of each of its divisions, for [`Self::even_out`].
    pub fn divisions(&self) -> Vec<Vec<usize>> {
        let Tiling::Divided { parts, .. } = self else {
            return Vec::new();
        };
        let inside = parts.iter().enumerate().flat_map(|(ix, (_, part))| {
            (part.divisions().into_iter()).map(move |mut path| {
                path.insert(0, ix);
                path
            })
        });
        std::iter::once(Vec::new()).chain(inside).collect()
    }

    fn division(&mut self, path: &[usize]) -> Option<&mut Tiling> {
        let Some((first, rest)) = path.split_first() else {
            return Some(self);
        };
        match self {
            Tiling::Divided { parts, .. } => parts.get_mut(*first)?.1.division(rest),
            Tiling::Tile(_) => None,
        }
    }

    pub fn has(&self, tile: &Tile) -> bool {
        self.areas().iter().any(|(other, _)| other == tile)
    }

    pub fn home(&self) -> Option<Area> {
        self.area_of(&Tile::Home)
    }

    pub fn area_of(&self, tile: &Tile) -> Option<Area> {
        (self.areas().into_iter())
            .find(|(other, _)| other == tile)
            .map(|(_, area)| area)
    }

    /// Where `tile`, dragged by its bar, lands with the pointer at `pointer`, in shares of the
    /// room from its top left corner, as it was as it came off. With the pointer in
    /// `zones.edge` of the room's left or bottom side, `zones.right` of its right, or past its
    /// top, where the tiles' bars are, along that side, unless it's along it already. Else by
    /// the tile the pointer's over, or nearest, which holds it by its bar, as it would put the bar there: over its own place, it stays,
    /// or in the lower half leaves its row; over another's bar, `zones.bar` tall, on its left or
    /// right, by the half of the bar; lower, above it in its upper half and below it in its
    /// lower, where it would part the tile. Alone beside the tile, the side it's on already
    /// gives way to the other, as does a side that leaves the tiling as it is, and it stays
    /// where both do. With only one other tile, what only lands it along another side of the
    /// room, as dragging to that side does, moves it past that tile instead, but where it's as
    /// the lower half of its own place has it.
    pub fn landing_at(&self, tile: &Tile, pointer: (f32, f32), zones: Zones) -> Option<Landing> {
        let (x, y) = pointer;
        let (across, down) = zones.edge;
        let sides = [
            (across - x, Side::Left),
            (x - 1. + zones.right, Side::Right),
            (-y, Side::Top),
            (y - 1. + down, Side::Bottom),
        ];
        // Not a side it's along already, which goes by the tile under the pointer as anywhere.
        let nearest = (sides.into_iter())
            .filter(|(past, side)| *past > 0. && self.moves(tile, &Landing::Edge(*side)))
            .max_by(|(a, _), (b, _)| a.total_cmp(b));
        if let Some((_, side)) = nearest {
            return Some(Landing::Edge(side));
        }
        let (x, y) = (x.clamp(0., 0.9999), y.clamp(0., 0.9999));
        let pointer = (x, y);
        let (over, area) = (self.areas().into_iter()).find(|(_, area)| area.holds(pointer))?;
        if over == *tile {
            // Dragged straight down, out of its row.
            let down = y >= area.top + area.height / 2.;
            return Some(match down && self.moves(tile, &Landing::BelowRow) {
                true => Landing::BelowRow,
                false => Landing::Stay,
            });
        }
        let own = self.area_of(tile)?;
        let side = match y < area.top + zones.bar {
            true => match x < area.left + area.width / 2. {
                true => Side::Left,
                false => Side::Right,
            },
            false => match y < area.top + area.height / 2. {
                true => Side::Top,
                false => Side::Bottom,
            },
        };
        // Alone beside it, the side it's on already is no place to go.
        let side = match self.alone_beside(tile, own, area) {
            Some(away) => match side.axis() == away.axis() {
                true => away,
                false => side,
            },
            None => side,
        };
        // As where it is, as beside the tile next to its own place, the other side, if that
        // moves it.
        let moves = |side: Side| {
            let landing = Landing::Beside(over.clone(), side);
            self.moves(tile, &landing).then_some(landing)
        };
        let landing = moves(side).or_else(|| moves(side.opposite()));
        let two = self.areas().len() == 2;
        let past = beyond(own, area).filter(|_| two).filter(|away| {
            let Some(landing) = &landing else {
                return false;
            };
            let landed = self.landed(tile, landing, (0., 0.));
            let as_edge = [Side::Left, Side::Right, Side::Top, Side::Bottom]
                .into_iter()
                .filter(|edge| edge != away)
                .any(|edge| self.landed(tile, &Landing::Edge(edge), (0., 0.)) == landed);
            as_edge && self.landed(tile, &Landing::BelowRow, (0., 0.)) != landed
        });
        Some(past.and_then(moves).or(landing).unwrap_or(Landing::Stay))
    }

    /// The side of `area` away from `tile`, at `own`, where it's alone beside that area: beside
    /// it along the way its own division goes, and as long as it the other way, so its own
    /// column or row is only it there. Not so a tile of a column of two beside another column,
    /// which can go into that one's either side.
    fn alone_beside(&self, tile: &Tile, own: Area, area: Area) -> Option<Side> {
        let along = self.axis_holding(tile)?;
        let spans = |start: f32, length: f32, over: f32, over_length: f32| {
            start <= over + 1e-4 && start + length >= over + over_length - 1e-4
        };
        beyond(own, area).filter(|away| {
            away.axis() == along
                && match along {
                    Axis::Across => spans(own.top, own.height, area.top, area.height),
                    Axis::Down => spans(own.left, own.width, area.left, area.width),
                }
        })
    }

    /// The axis of the division with `tile` as one of its parts.
    fn axis_holding(&self, tile: &Tile) -> Option<Axis> {
        let Tiling::Divided { axis, parts } = self else {
            return None;
        };
        match (parts.iter()).any(|(_, part)| matches!(part, Tiling::Tile(t) if t == tile)) {
            true => Some(*axis),
            false => parts.iter().find_map(|(_, part)| part.axis_holding(tile)),
        }
    }

    /// Whether `tile` landing at `landing` changes how the tiles are laid out.
    pub fn moves(&self, tile: &Tile, landing: &Landing) -> bool {
        self.landed(tile, landing, (0., 0.)) != *self
    }

    /// As it is once `tile` lands at `landing`, each tile taking at least `least` of the room's
    /// width and height where it can. Moved along its own division, the tiles keep their room;
    /// moved elsewhere, its room goes to the part next to it that holds the tile it lands
    /// beside, else to the parts beside it, as closing it does, and it keeps what it had along
    /// the way it's laid out with the tile it lands beside, up to half of that tile's.
    pub fn landed(&self, tile: &Tile, landing: &Landing, least: (f32, f32)) -> Tiling {
        let mut landed = self.clone();
        let (beside, side) = match landing {
            Landing::Stay => return landed,
            Landing::Beside(beside, side) => (Some(beside), *side),
            Landing::Edge(side) => (None, *side),
            Landing::BelowRow => return self.below_row(tile, least),
        };
        if landed.reorder(tile, beside, side) {
            return landed;
        }
        let axis = side.axis();
        let Some(had) = self.area_of(tile).map(|area| area.along(axis)) else {
            return landed;
        };
        let least = match axis {
            Axis::Across => least.0,
            Axis::Down => least.1,
        };
        if let Some(beside) = beside {
            landed.give_room(tile, beside);
        }
        landed.retain_tiles(&|other| other != tile);
        let room = match beside {
            Some(beside) => landed.area_of(beside).map(|area| area.along(axis)),
            None => Some(landed.end(side).map_or(1., |area| area.along(axis))),
        };
        let Some(room) = room.filter(|room| *room > 0.) else {
            return self.clone();
        };
        // Of the room it lands in, where it can leave the rest at least the least.
        let share = (had.min(room / 2.)).max(least.min(room / 2.)) / room;
        let new = Tiling::Tile(tile.clone());
        match beside {
            Some(beside) => landed.put_beside(beside, side, new, share),
            None => landed.put_along(side, new, share),
        }
        landed
    }

    /// As it is once `tile` takes a step toward `side`, each tile taking at least `least` of the
    /// room's width and height where it can, as winshift.nvim moves a window. Beside the only
    /// other tile of its division, it changes places with it. Beside anything else, it goes
    /// into that, so it passes a tile in two steps. At the end of its division, or in one laid
    /// out the other way, it comes out along the side of the division around it. What it joins
    /// shares its room evenly, as a tile that took only what it landed beside would leave some
    /// tiles half the size of others. As it is, at the room's edge.
    pub fn stepped(&self, tile: &Tile, side: Side, least: (f32, f32)) -> Tiling {
        let mut flat = self.clone();
        flat.flatten();
        flat.step(tile, side, least).unwrap_or_else(|| self.clone())
    }

    /// As it is with `tile` and `other` in each other's places, so every place keeps its room.
    pub fn swapped(&self, tile: &Tile, other: &Tile) -> Tiling {
        match self {
            Tiling::Tile(here) if here == tile => Tiling::Tile(other.clone()),
            Tiling::Tile(here) if here == other => Tiling::Tile(tile.clone()),
            Tiling::Tile(_) => self.clone(),
            Tiling::Divided { axis, parts } => Tiling::Divided {
                axis: *axis,
                parts: (parts.iter())
                    .map(|(share, part)| (*share, part.swapped(tile, other)))
                    .collect(),
            },
        }
    }

    /// See [`Tiling::stepped`], which has no division inside one laid out the same way, so a
    /// step out of a division is always along the way the division around it goes.
    fn step(&mut self, tile: &Tile, side: Side, least: (f32, f32)) -> Option<Tiling> {
        let path = self.path_holding(tile)?;
        let (axis, parts) = self.holding(tile)?;
        if axis != side.axis() {
            return self.stepped_out(tile, side, &path);
        }
        let ix = (parts.iter())
            .position(|(_, part)| matches!(part, Tiling::Tile(other) if other == tile))?;
        let next = match side.after() {
            true => Some(ix + 1),
            false => ix.checked_sub(1),
        };
        let Some((_, part)) = next.and_then(|next| parts.get(next)) else {
            let (_, around) = path.split_last()?;
            return self.stepped_out(tile, side, around);
        };
        if let (Tiling::Tile(other), 2) = (part, parts.len()) {
            let landing = Landing::Beside(other.clone(), side);
            return Some(self.landed(tile, &landing, least));
        }
        let met = part.met_from(side.opposite())?.clone();
        let landing = Landing::Beside(met, side.entered());
        Some(self.landed(tile, &landing, least).shared_with(tile))
    }

    /// As it is once `tile` leaves the division at `around`, which holds it, for that division's
    /// `side`.
    fn stepped_out(&self, tile: &Tile, side: Side, around: &[usize]) -> Option<Tiling> {
        let mut landed = self.clone();
        landed.retain_tiles(&|other| other != tile);
        let new = Tiling::Tile(tile.clone());
        match around.split_last() {
            Some((ix, outer)) => {
                let Some(Tiling::Divided { parts, .. }) = landed.division(outer) else {
                    return None;
                };
                parts.insert(ix + usize::from(side.after()), (0., new));
            }
            None => landed.wrap(side, new, 0.5),
        }
        Some(landed.shared_with(tile))
    }

    /// As it is with the division `tile` is a part of sharing its room evenly.
    fn shared_with(mut self, tile: &Tile) -> Tiling {
        self.flatten();
        if let Some(path) = self.path_holding(tile) {
            self.even_out(&path);
        }
        self
    }

    /// The tile of this part met first coming from its `side`: the first of a division laid out
    /// the other way.
    fn met_from(&self, side: Side) -> Option<&Tile> {
        match self {
            Tiling::Tile(tile) => Some(tile),
            Tiling::Divided { axis, parts } => {
                let part = match *axis == side.axis() && side.after() {
                    true => parts.last(),
                    false => parts.first(),
                };
                part?.1.met_from(side)
            }
        }
    }

    /// Lay the parts of each division inside one going the same way out in that one, as a
    /// division of two folding when one goes leaves. Every tile stays where it is.
    fn flatten(&mut self) {
        let Tiling::Divided { axis, parts } = self else {
            return;
        };
        let mut flat = Vec::with_capacity(parts.len());
        for (share, mut part) in parts.drain(..) {
            part.flatten();
            match part {
                Tiling::Divided {
                    axis: inside,
                    parts: inner,
                } if inside == *axis => {
                    for (inner_share, inner_part) in inner {
                        flat.push((share * inner_share, inner_part));
                    }
                }
                part => flat.push((share, part)),
            }
        }
        *parts = flat;
    }

    /// As it's drawn while `tile` is dragged to land at `landing`: as it lands, unless that
    /// would move or shrink a tile it doesn't land beside, which would then be off where the
    /// pointer lands it by. Then only what it lands beside gives it room, up to half, and the
    /// room it left stays empty until it's let go.
    pub fn shown_landing(&self, tile: &Tile, landing: &Landing, least: (f32, f32)) -> Tiling {
        let mut landed = self.landed(tile, landing, least);
        let (beside, side) = match landing {
            Landing::Stay => return landed,
            Landing::Beside(beside, side) => (vec![beside.clone()], *side),
            Landing::Edge(side) => (landed.next_to(tile), *side),
            Landing::BelowRow => (landed.next_to(tile), Side::Bottom),
        };
        let left_be = |(other, area): &(Tile, Area)| {
            *other == *tile
                || beside.contains(other)
                || self
                    .area_of(other)
                    .is_some_and(|was| was.same_size(area) || area.covers(&was))
        };
        if landed.areas().iter().all(left_be) {
            return landed;
        }
        let Some(slot) = landed.area_of(tile) else {
            return landed;
        };
        let mut shown = self.clone();
        shown.leave_room(tile);
        let Some(path) = shown.path_around(&beside) else {
            return landed;
        };
        let room = shown.area_at(&path, Area::WHOLE).along(side.axis());
        let share = (slot.along(side.axis()).min(room / 2.)) / room.max(1e-4);
        if let Some(part) = shown.division(&path) {
            part.wrap(side, Tiling::Tile(tile.clone()), share);
        }
        shown
    }

    /// Give the room of `tile`, about to go, to the part next to it that holds `to`, if one
    /// does.
    fn give_room(&mut self, tile: &Tile, to: &Tile) {
        let Some((_, parts)) = self.holding(tile) else {
            return;
        };
        let Some(ix) =
            (parts.iter()).position(|(_, part)| matches!(part, Tiling::Tile(t) if t == tile))
        else {
            return;
        };
        let Some(share) = parts.get(ix).map(|(share, _)| *share) else {
            return;
        };
        let near = [ix.checked_sub(1), Some(ix + 1)]
            .into_iter()
            .flatten()
            .find(|near| parts.get(*near).is_some_and(|(_, part)| part.has(to)));
        if let Some((had, _)) = near.and_then(|near| parts.get_mut(near)) {
            *had += share;
        }
    }

    /// The tiles of the part before `tile` in its division, or after it where it's first.
    fn next_to(&mut self, tile: &Tile) -> Vec<Tile> {
        let Some((_, parts)) = self.holding(tile) else {
            return Vec::new();
        };
        let Some(ix) =
            (parts.iter()).position(|(_, part)| matches!(part, Tiling::Tile(t) if t == tile))
        else {
            return Vec::new();
        };
        let near = ix.checked_sub(1).unwrap_or(ix + 1);
        (parts.get(near).iter())
            .flat_map(|(_, part)| part.areas())
            .map(|(tile, _)| tile)
            .collect()
    }

    /// Leave the room `tile` has in place with nothing in it: a division of no parts.
    fn leave_room(&mut self, tile: &Tile) {
        match self {
            Tiling::Tile(t) if t == tile => {
                *self = Tiling::Divided {
                    axis: Axis::Across,
                    parts: Vec::new(),
                }
            }
            Tiling::Tile(_) => {}
            Tiling::Divided { parts, .. } => {
                for (_, part) in parts.iter_mut() {
                    part.leave_room(tile);
                }
            }
        }
    }

    /// The path to the smallest part that holds all of `tiles`.
    fn path_around(&self, tiles: &[Tile]) -> Option<Vec<usize>> {
        if tiles.is_empty() || !tiles.iter().all(|tile| self.has(tile)) {
            return None;
        }
        if let Tiling::Divided { parts, .. } = self {
            for (ix, (_, part)) in parts.iter().enumerate() {
                if let Some(mut path) = part.path_around(tiles) {
                    path.insert(0, ix);
                    return Some(path);
                }
            }
        }
        Some(Vec::new())
    }

    /// As it is once `tile` leaves the row it's in for below it, keeping its height, up to half
    /// the row's, as [`Self::landed`] keeps a tile's room. Where only a column's left of the
    /// row, under the last tile of that, which gives up the room, as below that tile. As it is,
    /// where it's in no row.
    fn below_row(&self, tile: &Tile, least: (f32, f32)) -> Tiling {
        let mut landed = self.clone();
        let Some(path) = self.path_holding(tile) else {
            return landed;
        };
        let (Some(had), Some(Tiling::Divided { axis, .. })) =
            (self.area_of(tile), landed.division(&path))
        else {
            return landed;
        };
        if *axis != Axis::Across {
            return landed;
        }
        if let Some(row) = landed.division(&path) {
            row.retain_tiles(&|other| other != tile);
        }
        let stacked = (landed.division(&path))
            .and_then(|left| left.end(Side::Bottom))
            .map(|end| end.height);
        let room = landed.area_at(&path, Area::WHOLE).height * stacked.unwrap_or(1.);
        if room <= 0. {
            return self.clone();
        }
        let share = (had.height.min(room / 2.)).max(least.1.min(room / 2.)) / room;
        let new = Tiling::Tile(tile.clone());
        if stacked.is_some()
            && let Some(left) = landed.division(&path)
        {
            left.put_along(Side::Bottom, new, share);
            return landed;
        }
        let Some((ix, column)) = path.split_last() else {
            landed.wrap(Side::Bottom, new, share);
            return landed;
        };
        match landed.division(column) {
            Some(Tiling::Divided {
                axis: Axis::Down,
                parts,
            }) => {
                let Some((had, _)) = parts.get_mut(*ix) else {
                    return self.clone();
                };
                let taken = *had * share;
                *had -= taken;
                parts.insert(ix + 1, (taken, new));
            }
            _ => {
                if let Some(row) = landed.division(&path) {
                    let old = std::mem::take(row);
                    *row = Tiling::Divided {
                        axis: Axis::Down,
                        parts: vec![(1. - share, old), (share, new)],
                    };
                }
            }
        }
        landed
    }

    /// The path to the division with `tile` as one of its parts, by the part each division
    /// above it is in.
    fn path_holding(&self, tile: &Tile) -> Option<Vec<usize>> {
        let Tiling::Divided { parts, .. } = self else {
            return None;
        };
        if (parts.iter()).any(|(_, part)| matches!(part, Tiling::Tile(t) if t == tile)) {
            return Some(Vec::new());
        }
        parts.iter().enumerate().find_map(|(ix, (_, part))| {
            let mut path = part.path_holding(tile)?;
            path.insert(0, ix);
            Some(path)
        })
    }

    /// Where the part at `path` goes in `room`.
    fn area_at(&self, path: &[usize], room: Area) -> Area {
        let (Some((first, rest)), Tiling::Divided { axis, parts }) = (path.split_first(), self)
        else {
            return room;
        };
        let before: f32 = parts.iter().take(*first).map(|(share, _)| share).sum();
        let Some((share, part)) = parts.get(*first) else {
            return room;
        };
        let area = match axis {
            Axis::Across => Area {
                left: room.left + room.width * before,
                width: room.width * share,
                ..room
            },
            Axis::Down => Area {
                top: room.top + room.height * before,
                height: room.height * share,
                ..room
            },
        };
        part.area_at(rest, area)
    }

    /// Move `tile` to `side` of `beside`, or of the whole room without it, in the division
    /// along that side's axis that holds both, keeping each part's share. Whether it did.
    fn reorder(&mut self, tile: &Tile, beside: Option<&Tile>, side: Side) -> bool {
        let is = |part: &Tiling, tile: &Tile| matches!(part, Tiling::Tile(t) if t == tile);
        let holding = match (beside, &mut *self) {
            (Some(_), tiling) => tiling.holding(tile),
            (None, Tiling::Divided { axis, parts }) => Some((*axis, parts)),
            (None, Tiling::Tile(_)) => None,
        };
        let Some((_, parts)) = holding.filter(|(axis, _)| *axis == side.axis()) else {
            return false;
        };
        let Some(from) = parts.iter().position(|(_, part)| is(part, tile)) else {
            return false;
        };
        if beside.is_some_and(|beside| !parts.iter().any(|(_, part)| is(part, beside))) {
            return false;
        }
        let part = parts.remove(from);
        let to = match beside {
            Some(beside) => (parts.iter().position(|(_, part)| is(part, beside)))
                .map(|ix| ix + usize::from(side.after())),
            None if side.after() => Some(parts.len()),
            None => Some(0),
        };
        parts.insert(to.unwrap_or(from), part);
        true
    }

    /// The division with `tile` as one of its parts, and its axis.
    fn holding(&mut self, tile: &Tile) -> Option<(Axis, &mut Vec<(f32, Tiling)>)> {
        let Tiling::Divided { axis, parts } = self else {
            return None;
        };
        if (parts.iter()).any(|(_, part)| matches!(part, Tiling::Tile(t) if t == tile)) {
            return Some((*axis, parts));
        }
        parts.iter_mut().find_map(|(_, part)| part.holding(tile))
    }

    /// Put `new` on `side` of `beside`, with `share` of its room, which `beside` keeps the
    /// rest of.
    fn put_beside(&mut self, beside: &Tile, side: Side, new: Tiling, share: f32) {
        let axis = side.axis();
        if let Some((along, parts)) = self.holding(beside)
            && along == axis
        {
            let Some(ix) =
                (parts.iter()).position(|(_, part)| matches!(part, Tiling::Tile(t) if t == beside))
            else {
                return;
            };
            let Some((had, _)) = parts.get_mut(ix) else {
                return;
            };
            let taken = *had * share;
            *had -= taken;
            parts.insert(ix + usize::from(side.after()), (taken, new));
            return;
        }
        self.divide_tile(beside, side, new, share);
    }

    /// Divide `tile`'s room along `side`'s axis, `new` taking `share` of it on that side.
    fn divide_tile(&mut self, tile: &Tile, side: Side, new: Tiling, share: f32) {
        match self {
            Tiling::Tile(t) if t == tile => {
                let old = std::mem::take(self);
                let parts = match side.after() {
                    true => vec![(1. - share, old), (share, new)],
                    false => vec![(share, new), (1. - share, old)],
                };
                *self = Tiling::Divided {
                    axis: side.axis(),
                    parts,
                };
            }
            Tiling::Tile(_) => {}
            Tiling::Divided { parts, .. } => {
                for (_, part) in parts.iter_mut() {
                    part.divide_tile(tile, side, new.clone(), share);
                }
            }
        }
    }

    /// Put `new` along `side` of the whole room, with `share` of the part at that end of it, as
    /// [`Self::end`] finds it, which keeps the rest, or of all of it.
    fn put_along(&mut self, side: Side, new: Tiling, share: f32) {
        let Tiling::Divided { axis, parts } = self else {
            return self.wrap(side, new, share);
        };
        let at = if side.after() { parts.len() } else { 0 };
        let end = if side.after() {
            parts.len().checked_sub(1)
        } else {
            Some(0)
        };
        match end
            .and_then(|ix| parts.get_mut(ix))
            .filter(|_| *axis == side.axis())
        {
            Some((had, _)) => {
                let taken = *had * share;
                *had -= taken;
                parts.insert(at, (taken, new));
            }
            None => self.wrap(side, new, share),
        }
    }

    /// Where the part at `side` of the whole room goes, the room being divided along it, which
    /// a tile put along that side takes its room from.
    fn end(&self, side: Side) -> Option<Area> {
        let Tiling::Divided { axis, parts } = self else {
            return None;
        };
        let ix = match side.after() {
            true => parts.len().checked_sub(1)?,
            false => 0,
        };
        (*axis == side.axis()).then(|| self.area_at(&[ix], Area::WHOLE))
    }

    /// Divide all the room along `side`'s axis, `new` taking `share` of it on that side.
    fn wrap(&mut self, side: Side, new: Tiling, share: f32) {
        let old = std::mem::take(self);
        let parts = match side.after() {
            true => vec![(1. - share, old), (share, new)],
            false => vec![(share, new), (1. - share, old)],
        };
        *self = Tiling::Divided {
            axis: side.axis(),
            parts,
        };
    }

    /// The tiles drawn in text, `columns` by `rows` characters, each boxed with what `label`
    /// calls it in its middle and its share of the room's width and height under that: to paste
    /// where a picture doesn't go.
    pub fn diagram(&self, label: impl Fn(&Tile) -> String, columns: usize, rows: usize) -> String {
        let mut grid = vec![vec![' '; columns + 1]; rows + 1];
        // Where lines cross, or a box's corner sits on another's side, a corner.
        let mut draw = |x: usize, y: usize, line: char| {
            if let Some(cell) = grid.get_mut(y).and_then(|row| row.get_mut(x)) {
                *cell = match (*cell, line) {
                    (' ', line) => line,
                    (was, line) if was == line => line,
                    _ => '+',
                };
            }
        };
        let at = |share: f32, of: usize| (share * of as f32).round() as usize;
        let boxes: Vec<_> = (self.areas().into_iter())
            .map(|(tile, area)| {
                let (left, top) = (at(area.left, columns), at(area.top, rows));
                let right = at(area.left + area.width, columns);
                let bottom = at(area.top + area.height, rows);
                (tile, area, left, top, right, bottom)
            })
            .collect();
        for (_, _, left, top, right, bottom) in &boxes {
            for x in *left..=*right {
                draw(x, *top, '-');
                draw(x, *bottom, '-');
            }
            for y in *top..=*bottom {
                draw(*left, y, '|');
                draw(*right, y, '|');
            }
            for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
                draw(*x, *y, '+');
            }
        }
        for (tile, area, left, top, right, bottom) in &boxes {
            let room = right.saturating_sub(*left + 1);
            let share = |share: f32| (share * 100.).round();
            let size = format!("{}% x {}%", share(area.width), share(area.height));
            let middle = (top + bottom) / 2;
            for (y, text) in [(middle, label(tile)), (middle + 1, size)] {
                let Some(row) = grid.get_mut(y).filter(|_| y > *top && y < *bottom) else {
                    continue;
                };
                let text: Vec<char> = text.chars().take(room).collect();
                let from = left + 1 + (room - text.len()) / 2;
                for (cell, c) in row.iter_mut().skip(from).zip(text) {
                    *cell = c;
                }
            }
        }
        (grid.into_iter())
            .map(|row| row.into_iter().collect::<String>().trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Store {
    /// `selection`'s row, as its tiling is kept by.
    pub fn row_key(&self, selection: &Selection) -> RowKey {
        if let Selection::Commit(project, id) = selection
            && let Some((_, commit)) = self.workspace(project).and_then(|ws| ws.find_commit(*id))
        {
            return RowKey::Commit(project.clone(), commit.key.clone());
        }
        RowKey::Row(selection.clone())
    }

    /// The page `row` shows: a commit found by its change ID, as an agent may have rewritten
    /// it, while the workspace has it.
    pub fn selection_of(&self, row: &RowKey) -> Option<Selection> {
        match row {
            RowKey::Row(selection) | RowKey::Changes(selection) => Some(selection.clone()),
            RowKey::Tab(project, _) => Some(Selection::Project(project.clone())),
            RowKey::Commit(project, key) => {
                let workspace = self.workspace(project)?;
                let commit = workspace.find_commit_by_key(key)?;
                Some(Selection::Commit(project.clone(), commit.id))
            }
        }
    }

    pub fn has_tile(&self, row: &RowKey, tile: &Tile) -> bool {
        (self.tilings.get(row)).is_some_and(|tiling| tiling.has(tile))
    }

    /// Whether `selection` has tiles pinned beside its page.
    pub(crate) fn has_splits(&self, selection: &Selection) -> bool {
        matches!(
            self.tilings.get(&self.row_key(selection)),
            Some(Tiling::Divided { .. })
        )
    }

    /// The change IDs of `project`'s commits, while its workspace is loaded.
    pub fn commit_keys(&self, project: &ProjectId) -> Option<HashSet<&str>> {
        let branches = self.workspace(project)?.all_branches();
        let commits = branches.flat_map(|branch| &branch.commits);
        Some(commits.map(|commit| commit.key.as_str()).collect())
    }

    /// How the selected row lays out the detail, while it has tiles pinned beside its page.
    pub fn tiling(&self) -> Option<&Tiling> {
        // Before looking a commit's change ID up, as the detail asks for it as it draws.
        if self.tilings.is_empty() {
            return None;
        }
        let selection = self.selection.as_ref()?;
        self.tilings.get(&self.row_key(selection))
    }

    /// Each tile of the selected row's tiling and where it's drawn in this frame: partway while
    /// a tile slides open or shut or is dragged, else where it is.
    pub fn drawn_areas(&self) -> Option<Vec<(Tile, Area)>> {
        match &self.drawn {
            Some(drawn) => Some(drawn.areas.clone()),
            None => self.tiling().map(Tiling::areas),
        }
    }

    /// Where the home tile of the selected row's tiling is drawn in this frame, while it has
    /// one.
    pub fn drawn_home(&self) -> Option<Area> {
        match &self.drawn {
            Some(drawn) => (drawn.areas.iter())
                .find(|(tile, _)| *tile == Tile::Home)
                .map(|(_, area)| *area),
            None => self.tiling().and_then(Tiling::home),
        }
    }

    /// The lines between the selected row's tiles, where they're drawn in this frame: none
    /// while a tile's dragged.
    pub fn drawn_dividers(&self) -> Vec<Divider> {
        match &self.drawn {
            Some(drawn) => drawn.dividers.clone(),
            None => self.tiling().map(Tiling::dividers).unwrap_or_default(),
        }
    }

    /// The tile of the selected row being dragged by its bar, drawn over the others.
    pub fn lifted_tile(&self) -> Option<&Tile> {
        self.drawn.as_ref()?.lifted.as_ref()
    }

    /// The selected row's tiling at rest, with the tile sliding open or shut in it, or as the
    /// tile dragged would land: where each tile's page lays out as it moves.
    pub fn resting_tiling(&self) -> Option<&Tiling> {
        match &self.drawn {
            Some(drawn) => Some(&drawn.rest),
            None => self.tiling(),
        }
    }

    pub fn tile_zoomed(&self) -> bool {
        self.drawn.as_ref().is_some_and(|drawn| drawn.zoomed)
    }

    /// Where `tile`'s page lays out: where it's at rest, which it keeps as it slides, but as
    /// it's drawn while it's zoomed.
    pub fn page_area(&self, tile: &Tile) -> Option<Area> {
        let zoomed = (self.drawn.as_ref())
            .filter(|drawn| drawn.zoomed && drawn.lifted.as_ref() == Some(tile));
        match zoomed {
            Some(drawn) => (drawn.areas.iter())
                .find(|(other, _)| other == tile)
                .map(|(_, area)| *area),
            None => self.resting_tiling()?.area_of(tile),
        }
    }

    /// Draw the selected row's tiling as `drawn` while its tiles move, until it's set back to
    /// `None`. It draws nothing again: the app view sets it as it draws. Whether it changed.
    pub fn set_drawn(&mut self, drawn: Option<Drawn>) -> bool {
        let changed = self.drawn != drawn;
        self.drawn = drawn;
        changed
    }

    /// Open a terminal in a tile pinned beside `at` in the selected row's tiling, along
    /// `axis`, once its shell has started: on the checkout `at` shows, which a pinned tile may
    /// have from another worktree or project, as a split of a pane opens where that pane is, or
    /// the main one when it's in none.
    pub fn pin_terminal(&mut self, at: Tile, side: Side, cx: &mut Context<Self>) {
        let run = self.prefs.terminal_run().map(str::to_owned);
        self.pin_terminal_then(at, side, run, cx);
    }

    /// Pin a terminal beside `at` as [`Store::pin_terminal`] does, that runs `command` through
    /// the login shell.
    pub fn pin_terminal_running(
        &mut self,
        at: Tile,
        side: Side,
        command: String,
        cx: &mut Context<Self>,
    ) {
        self.pin_terminal_then(at, side, Some(command), cx);
    }

    fn pin_terminal_then(
        &mut self,
        at: Tile,
        side: Side,
        run: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(selection) = &self.selection else {
            return;
        };
        let row = self.row_key(selection);
        let Some((project, checkout)) = self.checkout_beside(&row, &at) else {
            return;
        };
        self.open_terminal_then(project, checkout, run, Then::Pin((row, at, side)), cx);
    }

    /// The project and checkout a terminal opened beside `at` of `row`'s tiling goes on: those
    /// of what `at` shows.
    fn checkout_beside(&self, row: &RowKey, at: &Tile) -> Option<(ProjectId, Checkout)> {
        let shown = self.selection_of(at.shows(row))?;
        let checkout = self.checkout_of(&shown).unwrap_or(Checkout::Main);
        Some((shown.project().clone(), checkout))
    }

    /// Open a terminal beside `at` in `row`'s tiling, along `axis`, on the checkout of what `at`
    /// shows, running `run`, as `but _ui open` does: whichever row is selected, and leaving
    /// the keys where they are. `opened` is told where it went once its shell has started.
    /// Whether there was a checkout to open it on.
    pub fn pin_terminal_quietly(
        &mut self,
        (row, at, side): (RowKey, Tile, Side),
        run: Option<String>,
        opened: futures::channel::oneshot::Sender<Opened>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((project, checkout)) = self.checkout_beside(&row, &at) else {
            return false;
        };
        let then = Then::PinQuietly((row, at, side), opened);
        self.open_terminal_then(project, checkout, run, then, cx)
    }

    /// Pin `pinned` beside `at` in the selected row's tiling, along `axis`, unless it's
    /// there already.
    pub fn pin(&mut self, at: Tile, side: Side, pinned: RowKey, cx: &mut Context<Self>) {
        let Some(selection) = &self.selection else {
            return;
        };
        let row = self.row_key(selection);
        self.pin_into((row, at, side), pinned, true, cx);
    }

    /// Pin `pinned` beside `at` in `row`'s tiling, along `axis`, as `but _ui open` does,
    /// whichever row is selected, and leaving the keys where they are. Whether it did.
    pub fn pin_quietly(
        &mut self,
        at: (RowKey, Tile, Side),
        pinned: RowKey,
        cx: &mut Context<Self>,
    ) -> bool {
        self.pin_into(at, pinned, false, cx)
    }

    /// Pin `pinned` beside `at` in `row`'s tiling, along `axis`, giving it the keys with `keys`,
    /// unless `at` is gone meanwhile, as a terminal is once its shell exits, or `pinned` is
    /// there already. Whether it did.
    pub(super) fn pin_into(
        &mut self,
        (row, at, side): (RowKey, Tile, Side),
        pinned: RowKey,
        keys: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if row.pending() || pinned.pending() {
            return false;
        }
        let mut tiling = self.tilings.get(&row).cloned().unwrap_or_default();
        let tiles: Vec<Tile> = tiling.areas().into_iter().map(|(tile, _)| tile).collect();
        let pinned_there = tiles.contains(&Tile::Pinned(pinned.clone()));
        if !tiles.contains(&at) || pinned_there || pinned == row {
            return false;
        }
        tiling.pin(&at, side, pinned.clone());
        self.tilings.insert(row, tiling);
        self.show_terminals(cx);
        self.tiling_changed(cx);
        cx.emit(StoreEvent::TilePinned { tile: pinned, keys });
        cx.notify();
        true
    }

    /// Update the selection and tile numbers after a layout change, then report it.
    pub(super) fn tiling_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(Selection::Uncommitted(project, _)) = &self.selection {
            self.validate_selection(&project.clone(), cx);
        }
        self.number_tiles();
        self.update_status_checkouts();
        self.watch_open(cx);
        cx.emit(StoreEvent::TilingChanged);
    }

    /// Number the tiles made since, the selected row's home tile too, and forget those gone.
    pub(super) fn number_tiles(&mut self) {
        let selected = (self.selection.as_ref()).map(|selection| self.row_key(selection));
        let lists: Vec<RowKey> = self.terminals.listed().map(RowKey::Row).collect();
        self.tile_ids.sync(&self.tilings, selected.as_ref(), &lists);
    }

    /// The number of `tile` of the selected row's tiling.
    pub fn tile_id(&self, tile: &Tile) -> Option<TileId> {
        let row = self.row_key(self.selection.as_ref()?);
        self.tile_ids.of(&row, tile)
    }

    /// Each row's tiles, the selected row's first, then the rest in the order their home tiles
    /// were made. Not rows that are gone, nor tiles showing them.
    pub fn layouts(&self) -> Vec<Layout> {
        let mut layouts: Vec<Layout> = (self.tile_ids.rows())
            .filter(|row| self.row_there(row))
            .filter_map(|row| {
                let areas = match self.tilings.get(row) {
                    Some(tiling) => tiling.areas(),
                    None => Vec::from([(Tile::Home, Area::WHOLE)]),
                };
                let tiles: Vec<(TileId, Tile, RowKey, Area)> = (areas.into_iter())
                    .filter_map(|(tile, area)| {
                        let shown = tile.shows(row).clone();
                        let id = self.tile_ids.of(row, &tile)?;
                        self.row_there(&shown).then_some((id, tile, shown, area))
                    })
                    .collect();
                let home = self.tile_ids.of(row, &Tile::Home)?;
                Some(Layout {
                    row: row.clone(),
                    home,
                    tiles,
                })
            })
            .collect();
        let selected = (self.selection.as_ref()).map(|selection| self.row_key(selection));
        layouts.sort_by_key(|layout| (Some(&layout.row) != selected.as_ref(), layout.home));
        layouts
    }

    /// Whether `row` is still there to show, as [`Store::still_there`] says.
    fn row_there(&self, row: &RowKey) -> bool {
        (self.selection_of(row)).is_some_and(|selection| self.still_there(&selection))
    }

    /// The tile numbered `id` and the row whose tiling it's in, whether or not that's selected,
    /// or even there: a terminal pinned beside a row that's gone for now, as Uncommitted changes
    /// once all is committed, still runs, and is still reached by its number.
    pub fn tile_numbered(&self, id: &str) -> Option<(RowKey, Tile)> {
        self.tile_ids.find(TileId(id.parse().ok()?))
    }

    /// The tile numbered `id`, as [`Self::tile_numbered`], while the row whose tiling it's in is
    /// there to show: one that's gone has a layout nobody can open.
    pub fn tile_numbered_there(&self, id: &str) -> Option<(RowKey, Tile)> {
        let (row, tile) = self.tile_numbered(id)?;
        let there = self.row_there(&row) && self.row_there(tile.shows(&row));
        there.then_some((row, tile))
    }

    /// The number of `tile` of `row`'s tiling.
    pub fn tile_id_in(&self, row: &RowKey, tile: &Tile) -> Option<TileId> {
        self.tile_ids.of(row, tile)
    }

    /// Move a divider of the selected row's tiling, as [`Tiling::move_divider`] does.
    pub fn move_divider(
        &mut self,
        path: &[usize],
        after: usize,
        at: f32,
        min: f32,
        cx: &mut Context<Self>,
    ) {
        self.change_tiling(cx, |tiling| tiling.move_divider(path, after, at, min));
    }

    /// `tiling`, the selected row's, with a new tile for `pinned` along `side`, as a row dragged
    /// there lands. Not where it's on show already: as the selected row's own page, its home
    /// tile, or in a tile of its own, which moves only by its bar.
    pub fn tiling_with(
        &self,
        tiling: Option<&Tiling>,
        pinned: &RowKey,
        side: Side,
    ) -> Option<Tiling> {
        let row = self.row_key(self.selection.as_ref()?);
        if *pinned == row || row.pending() || pinned.pending() {
            return None;
        }
        tiling
            .cloned()
            .unwrap_or_default()
            .pinned_along(side, pinned.clone())
    }

    /// Lay `row`'s tiles out as `tiling`, or with `None` leave it alone again, as a tile tried
    /// out while a row is held over a side of the tiles comes and goes.
    pub fn try_tiling(&mut self, row: RowKey, tiling: Option<Tiling>, cx: &mut Context<Self>) {
        match tiling {
            Some(tiling) => self.tilings.insert(row, tiling),
            None => self.tilings.remove(&row),
        };
        self.show_terminals(cx);
        self.tiling_changed(cx);
        cx.notify();
    }

    /// The tile a row dragged in was let go as is there to stay, to use, a terminal's alone.
    pub fn row_landed(&mut self, pinned: RowKey, cx: &mut Context<Self>) {
        self.tile_terminal(&pinned, cx);
        cx.emit(StoreEvent::TilePinned {
            tile: pinned,
            keys: true,
        });
    }

    /// A row's drag ended, let go anywhere or stopped with Escape.
    pub(crate) fn row_drag_ended(&mut self, cx: &mut Context<Self>) {
        self.dragged_row = None;
        self.tile_zone = None;
        cx.emit(StoreEvent::RowDragEnded);
        cx.notify();
    }

    /// Lay the selected row's tiles out as `tiling`, as a tile dragged by its bar lands.
    pub fn land_tiling(&mut self, tiling: Tiling, cx: &mut Context<Self>) {
        self.change_tiling(cx, |was| *was = tiling);
    }

    /// Give each part of a division of the selected row's tiling the same room.
    pub fn even_out_tiles(&mut self, path: &[usize], cx: &mut Context<Self>) {
        self.change_tiling(cx, |tiling| tiling.even_out(path));
    }

    fn change_tiling(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Tiling)) {
        let Some(selection) = &self.selection else {
            return;
        };
        let row = self.row_key(selection);
        let Some(tiling) = self.tilings.get_mut(&row) else {
            return;
        };
        let before = tiling.clone();
        change(tiling);
        if *tiling != before {
            self.tiling_changed(cx);
            cx.notify();
        }
    }

    /// The tiles of `selection`'s tiling and where they go, in the order they're laid out.
    pub fn tiles_of(&self, selection: &Selection) -> Vec<(Tile, Area)> {
        // Before looking a commit's change ID up, as the navigator asks for each row it draws.
        if self.tilings.is_empty() {
            return Vec::new();
        }
        (self.tilings.get(&self.row_key(selection)).iter())
            .flat_map(|tiling| tiling.areas())
            .collect()
    }

    /// The split another row's page made that `selection`'s page is pinned in: that row's key
    /// and the split's tiles, in the order they're laid out. Its row carries the split's map too.
    pub fn split_holding(&self, selection: &Selection) -> Option<(RowKey, Vec<(Tile, Area)>)> {
        // Before looking a commit's change ID up, as the navigator asks for each row it draws.
        if self.tilings.is_empty() {
            return None;
        }
        let key = self.row_key(selection);
        let mut holding: Vec<_> = (self.tilings.iter())
            .filter(|(_, tiling)| {
                (tiling.areas().into_iter()).any(|(tile, _)| tile == Tile::Pinned(key.clone()))
            })
            .collect();
        // The same one whichever order the map keeps them in, if more than one pins it.
        holding.sort_by_key(|(owner, _)| format!("{owner:?}"));
        let (owner, tiling) = holding.into_iter().next()?;
        Some((owner.clone(), tiling.areas().into_iter().collect()))
    }

    /// The status `selection`'s row shows of the terminals it has, the most urgent: its own, if
    /// it's a terminal, then those pinned in the tilings of its pages.
    pub fn row_status(&self, selection: &Selection) -> Option<&Status> {
        let own = match selection {
            Selection::Terminal(_, id) => self.terminals.status(*id),
            _ => None,
        };
        // Before looking a commit's change ID up, as the navigator asks for each row it draws.
        if self.tilings.is_empty() {
            return own;
        }
        let tiling = self.tilings.get(&self.row_key(selection));
        let pinned = tiling.into_iter().flat_map(Tiling::pinned_terminals);
        let statuses = pinned.filter_map(|id| self.terminals.status(id));
        Status::most_urgent(own.into_iter().chain(statuses))
    }

    /// How the rows divide the detail, for the metrics.
    pub fn tile_counts(&self) -> TileCounts {
        TileCounts::of(self.tilings.values())
    }

    /// What's pinned in the selected row's tiling.
    pub fn pinned(&self) -> Vec<RowKey> {
        (self.tiling().iter().flat_map(|tiling| tiling.areas()))
            .filter_map(|(tile, _)| match tile {
                Tile::Pinned(pinned) => Some(pinned),
                Tile::Home => None,
            })
            .collect()
    }

    /// Note that `tile` of the selected row's tiling has the keys, for
    /// [`Self::last_tile_with_keys`].
    pub fn note_tile_with_keys(&mut self, tile: &Tile) {
        let Some(selection) = &self.selection else {
            return;
        };
        let row = self.row_key(selection);
        let shown = match tile {
            Tile::Home => row.clone(),
            Tile::Pinned(pinned) => pinned.clone(),
        };
        let recent = self.tiles_with_keys.entry(row).or_default();
        if recent.last() != Some(&shown) {
            recent.retain(|other| *other != shown);
            recent.push(shown);
        }
    }

    /// The tile of the selected row's tiling that had the keys last, of those it has.
    pub fn last_tile_with_keys(&self) -> Option<Tile> {
        self.recent_tile(|_| true)
    }

    /// The tile of the selected row's tiling that had the keys last before `tile`, of those it
    /// has: where the keys came to `tile` from.
    pub fn tile_with_keys_before(&self, tile: &Tile) -> Option<Tile> {
        self.recent_tile(|other| other != tile)
    }

    /// The tile of the selected row's tiling that had the keys last, of those it has that `keep`.
    fn recent_tile(&self, keep: impl Fn(&Tile) -> bool) -> Option<Tile> {
        let tiling = self.tiling()?;
        let row = self.row_key(self.selection.as_ref()?);
        let recent = self.tiles_with_keys.get(&row)?;
        (recent.iter().rev())
            .map(|shown| tile_showing(&row, shown))
            .find(|tile| tiling.has(tile) && keep(tile))
    }

    /// Whether the tile of the selected row that had the keys last is gone, which it forgets
    /// then, so keys lost later go where they would without it.
    pub fn forget_gone_tile_with_keys(&mut self) -> bool {
        let Some(selection) = &self.selection else {
            return false;
        };
        let row = self.row_key(selection);
        let last = (self.tiles_with_keys.get(&row)).and_then(|recent| recent.last());
        let gone = (last.map(|last| tile_showing(&row, last))).is_some_and(|tile| {
            tile != Tile::Home && self.tiling().is_none_or(|tiling| !tiling.has(&tile))
        });
        if gone && let Some(recent) = self.tiles_with_keys.get_mut(&row) {
            recent.pop();
        }
        gone
    }

    /// The terminals pinned in the selected row's tiling, in the order its tiles are laid out,
    /// but for `closing`: what could take the home tile's place, while it's a terminal.
    pub(super) fn home_heirs(&self, closing: &[TerminalId]) -> Vec<RowKey> {
        if !matches!(self.selection, Some(Selection::Terminal(..))) {
            return Vec::new();
        }
        (self.pinned().into_iter())
            .filter(|pinned| {
                matches!(pinned, RowKey::Row(Selection::Terminal(_, id)) if !closing.contains(id))
            })
            .collect()
    }

    /// The terminal that closes with the tile showing `pinned`: one living in the tile alone.
    pub fn terminal_closing_with<'a>(
        &self,
        pinned: &'a RowKey,
    ) -> Option<(&'a ProjectId, TerminalId)> {
        match pinned {
            RowKey::Row(Selection::Terminal(project, id)) if self.terminals.tiled(*id) => {
                Some((project, *id))
            }
            _ => None,
        }
    }

    /// Take the tile showing `pinned` away from the selected row's tiling, the tiles beside it
    /// growing into its room. What it showed stays open, as a terminal does in the navigator,
    /// but for a terminal living in the tile alone, which closes with it.
    pub fn close_tile(&mut self, pinned: &RowKey, cx: &mut Context<Self>) {
        let Some(selection) = &self.selection else {
            return;
        };
        let row = self.row_key(selection);
        self.close_tile_in(&row, pinned, cx);
    }

    /// Take the tile showing `pinned` away from `row`'s tiling, as [`Self::close_tile`] does,
    /// whichever row is selected, as `but _ui close` does. It's drawn going only in the selected
    /// row's tiling, the one on screen.
    pub fn close_tile_in(&mut self, row: &RowKey, pinned: &RowKey, cx: &mut Context<Self>) {
        if let Some((_, id)) = self.terminal_closing_with(pinned) {
            return self.close_terminal(id, cx);
        }
        let selected = (self.selection.as_ref()).map(|selection| self.row_key(selection));
        let Some(tiling) = self.tilings.get_mut(row) else {
            return;
        };
        let before = tiling.clone();
        tiling.retain(&|tile| tile != pinned);
        if tiling.is_home_only() {
            self.tilings.remove(row);
        }
        self.show_terminals(cx);
        // Before the tiling changes, so the app view keeps what it drew there to draw it going.
        if selected.as_ref() == Some(row) {
            cx.emit(StoreEvent::TileClosed {
                before,
                tile: pinned.clone(),
                terminal: None,
            });
        }
        self.tiling_changed(cx);
        cx.notify();
    }

    /// Have `project`'s branch `from`, and the stack that goes by it, keep their tiles, and the
    /// tiles showing them, as it's renamed `to`.
    pub fn retile_branch(
        &mut self,
        project: &ProjectId,
        from: Option<&FullName>,
        to: &FullName,
        cx: &mut Context<Self>,
    ) {
        for row in [Selection::Branch, Selection::Stack] {
            let was = RowKey::Row(row(project.clone(), from.cloned()));
            let now = RowKey::Row(row(project.clone(), Some(to.clone())));
            self.rekey_row(&was, &now);
        }
        self.tiling_changed(cx);
    }

    /// Have row `from`'s tiling, its tiles showing it and the keys it had go by `to`.
    pub(super) fn rekey_row(&mut self, from: &RowKey, to: &RowKey) {
        self.tile_ids.rekey_row(from, to);
        if let Some(tiling) = self.tilings.remove(from) {
            self.tilings.insert(to.clone(), tiling);
        }
        if let Some(recent) = self.tiles_with_keys.remove(from) {
            self.tiles_with_keys.insert(to.clone(), recent);
        }
        let (old, new) = (Tile::Pinned(from.clone()), Tile::Pinned(to.clone()));
        for tiling in self.tilings.values_mut() {
            tiling.replace(&old, new.clone());
        }
        for shown in self.tiles_with_keys.values_mut().flatten() {
            if shown == from {
                *shown = to.clone();
            }
        }
    }

    /// Take away the tiles of terminals `closed`, and the tilings of their rows.
    pub(super) fn unpin_terminals(
        &mut self,
        closed: &HashMap<TerminalId, Entity<Terminal>>,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<TerminalId> = closed.keys().copied().collect();
        let ids = ids.as_slice();
        let closed_tile = |pinned: &RowKey| matches!(pinned, RowKey::Row(Selection::Terminal(_, id)) if ids.contains(id));
        let before = self.tilings.clone();
        self.tilings.retain(|row, tiling| {
            if let RowKey::Row(Selection::Terminal(_, id)) = row
                && ids.contains(id)
            {
                return false;
            }
            tiling.retain(&|pinned| !closed_tile(pinned));
            !tiling.is_home_only()
        });
        self.list_unpinned_terminals();
        if self.tilings == before {
            return;
        }
        // One of the selected row's tiles going, drawn going as its tile's closed by hand is.
        let row = (self.selection.as_ref()).map(|selection| self.row_key(selection));
        let shown = row.and_then(|row| before.get(&row));
        let gone = (shown.into_iter().flat_map(Tiling::areas)).find_map(|(tile, _)| match tile {
            Tile::Pinned(pinned @ RowKey::Row(Selection::Terminal(_, id))) => {
                Some((pinned, closed.get(&id)?.clone()))
            }
            _ => None,
        });
        if let (Some(before), Some((tile, terminal))) = (shown, gone) {
            cx.emit(StoreEvent::TileClosed {
                before: before.clone(),
                tile,
                terminal: Some(terminal),
            });
        }
        self.tiling_changed(cx);
    }
}

/// The tile of `row`'s tiling that shows `shown`: its home tile, showing the row itself.
fn tile_showing(row: &RowKey, shown: &RowKey) -> Tile {
    match shown == row {
        true => Tile::Home,
        false => Tile::Pinned(shown.clone()),
    }
}

/// A tile, numbered in the order the session made them. It keeps its number until it closes,
/// wherever it moves to and whatever it shows, and a tile made again gets a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TileId(u64);

/// What happens to a terminal once its shell has started.
pub(super) enum Then {
    /// It's selected, as one opened from the navigator is.
    Select,
    /// It's pinned beside a tile and takes the keys, or is selected if the tile is gone
    /// meanwhile.
    Pin((RowKey, Tile, Side)),
    /// It's pinned beside a tile, leaving the keys and the selection where they are, or is left
    /// in the navigator if the tile is gone meanwhile, and the sender is told which.
    PinQuietly(
        (RowKey, Tile, Side),
        futures::channel::oneshot::Sender<Opened>,
    ),
    /// It's left in the navigator, in a tile of its own, leaving the keys and the selection where
    /// they are, and the sender is told its tile.
    Quietly(futures::channel::oneshot::Sender<Opened>),
}

/// Where a terminal opened quietly went: the tile of `row`'s tiling it's in.
pub struct Opened {
    pub row: RowKey,
    pub tile: Tile,
}

/// How a row lays out its tiles, as [`Store::layouts`] lists them.
pub struct Layout {
    pub row: RowKey,
    pub home: TileId,
    /// Each tile, the row it shows and where it goes, in the order they're laid out.
    pub tiles: Vec<(TileId, Tile, RowKey, Area)>,
}

impl std::fmt::Display for TileId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The number of each tile there is. For each tiling, by its row, by the rows its tiles show,
/// the home tile's as the row itself, as `Store::tiles_with_keys` keeps them, so they keep as a
/// terminal takes the home tile's place.
#[derive(Debug, Default)]
pub struct TileIds {
    ids: HashMap<RowKey, HashMap<RowKey, TileId>>,
    made: u64,
}

impl TileIds {
    /// Number the tiles of `tilings` that have no number yet, the `selected` row's home tile
    /// and those of the terminals the navigator `lists`, which have one with no tiling too, and
    /// forget the numbers of those gone. Any other row's home tile keeps its number while
    /// another row is selected, as its tiling does; a terminal's goes once it's closed, or lives
    /// in a tile alone.
    fn sync(
        &mut self,
        tilings: &HashMap<RowKey, Tiling>,
        selected: Option<&RowKey>,
        lists: &[RowKey],
    ) {
        let mut there: HashMap<&RowKey, Vec<RowKey>> = (tilings.iter())
            .map(|(row, tiling)| {
                let shown = (tiling.areas().iter())
                    .map(|(tile, _)| tile.shows(row).clone())
                    .collect();
                (row, shown)
            })
            .collect();
        for row in selected.into_iter().chain(lists) {
            let shown = there.entry(row).or_default();
            if !shown.contains(row) {
                shown.push(row.clone());
            }
        }
        let TileIds { ids, made } = self;
        ids.retain(|row, ids| {
            match there.get(row) {
                Some(shown) => ids.retain(|pinned, _| shown.contains(pinned)),
                None if matches!(row, RowKey::Row(Selection::Terminal(..))) => return false,
                None => ids.retain(|pinned, _| pinned == row),
            }
            true
        });
        for (row, shown) in there {
            let ids = ids.entry(row.clone()).or_default();
            for pinned in shown {
                ids.entry(pinned).or_insert_with(|| {
                    *made += 1;
                    TileId(*made)
                });
            }
        }
    }

    /// The number of `tile` of `row`'s tiling.
    fn of(&self, row: &RowKey, tile: &Tile) -> Option<TileId> {
        self.ids.get(row)?.get(tile.shows(row)).copied()
    }

    /// The rows that have numbered tiles.
    fn rows(&self) -> impl Iterator<Item = &RowKey> {
        self.ids.keys()
    }

    /// Tile `id` and the row whose tiling it's in.
    fn find(&self, id: TileId) -> Option<(RowKey, Tile)> {
        (self.ids.iter()).find_map(|(row, ids)| {
            let (shown, _) = ids.iter().find(|(_, tile)| **tile == id)?;
            Some((row.clone(), tile_showing(row, shown)))
        })
    }

    /// Have row `from`'s tiling, and the tiles showing it, go by `to`.
    fn rekey_row(&mut self, from: &RowKey, to: &RowKey) {
        if let Some(ids) = self.ids.remove(from) {
            self.ids.insert(to.clone(), ids);
        }
        for ids in self.ids.values_mut() {
            if let Some(id) = ids.remove(from) {
                ids.insert(to.clone(), id);
            }
        }
    }

    /// Have `row`'s tiles go to `heir`'s tiling but its home one, `heir`'s tile being the home
    /// one there, as [`Tiling::promote`] has them.
    pub(super) fn promote(&mut self, row: &RowKey, heir: &RowKey) {
        if let Some(mut ids) = self.ids.remove(row) {
            ids.remove(row);
            self.ids.insert(heir.clone(), ids);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal(n: u64) -> RowKey {
        RowKey::Row(Selection::Terminal("project".into(), TerminalId(n)))
    }

    fn area(left: f32, top: f32, width: f32, height: f32) -> Area {
        Area {
            left,
            top,
            width,
            height,
        }
    }

    #[test]
    fn tile_counts_take_only_divided_rows() {
        let page = Tiling::default();
        let mut beside_terminal = Tiling::default();
        beside_terminal.pin(&Tile::Home, Axis::Across, terminal(1));
        let mut three = beside_terminal.clone();
        three.pin(
            &Tile::Home,
            Axis::Down,
            RowKey::Row(Selection::Project("project".into())),
        );
        let promoted = Tiling::Tile(Tile::Pinned(terminal(2)));
        assert_eq!(
            TileCounts::of([&page, &beside_terminal, &three, &promoted]),
            TileCounts {
                divided_rows: 2,
                most_tiles: 3,
                terminals: 2,
                across: true,
                down: true,
            },
            "a row alone in the detail isn't divided, even when a terminal took its page's place"
        );
        assert_eq!(
            TileCounts::of([]),
            TileCounts {
                divided_rows: 0,
                most_tiles: 1,
                terminals: 0,
                across: false,
                down: false,
            },
            "with nothing divided, the detail shows one tile"
        );
        let mut stacked = Tiling::default();
        stacked.pin(&Tile::Home, Axis::Down, terminal(3));
        assert!(
            !TileCounts::of([&stacked]).across,
            "a row divided only one above the other isn't divided side by side"
        );
    }

    #[test]
    fn the_tile_beside_is_on_that_side() {
        let (left, right) = (Tile::Home, Tile::Pinned(terminal(1)));
        let tiles = [
            (left.clone(), area(0., 0., 0.5, 1.)),
            (right.clone(), area(0.5, 0., 0.5, 1.)),
        ];
        assert_eq!(
            tile_beside(&tiles, &left, Side::Right, None),
            Some(right.clone()),
            "the pinned tile is right of the home one"
        );
        assert_eq!(
            tile_beside(&tiles, &right, Side::Left, None),
            Some(left),
            "the home tile is left of the pinned one"
        );
    }

    #[test]
    fn no_tile_is_past_the_edge_of_the_room() {
        let (left, right) = (Tile::Home, Tile::Pinned(terminal(1)));
        let tiles = [
            (left.clone(), area(0., 0., 0.5, 1.)),
            (right.clone(), area(0.5, 0., 0.5, 1.)),
        ];
        assert_eq!(
            tile_beside(&tiles, &left, Side::Left, None),
            None,
            "the navigator is left of the leftmost tile, not another tile"
        );
        assert_eq!(
            tile_beside(&tiles, &right, Side::Right, None),
            None,
            "the keys stop at the window's edge"
        );
    }

    #[test]
    fn a_tile_stacked_over_another_has_none_beside_it() {
        let (top, bottom) = (Tile::Home, Tile::Pinned(terminal(1)));
        let tiles = [
            (top.clone(), area(0., 0., 1., 0.5)),
            (bottom, area(0., 0.5, 1., 0.5)),
        ];
        assert_eq!(
            tile_beside(&tiles, &top, Side::Right, None),
            None,
            "the tile under it isn't to its right"
        );
    }

    #[test]
    fn the_tile_beside_is_the_one_most_level_with_it() {
        let (left, upper, lower) = (
            Tile::Home,
            Tile::Pinned(terminal(1)),
            Tile::Pinned(terminal(2)),
        );
        let tiles = [
            (left.clone(), area(0., 0.25, 0.5, 0.75)),
            (upper, area(0.5, 0., 0.5, 0.5)),
            (lower.clone(), area(0.5, 0.5, 0.5, 0.5)),
        ];
        assert_eq!(
            tile_beside(&tiles, &left, Side::Right, None),
            Some(lower),
            "it shares more of its height with the lower tile on its right"
        );
    }

    #[test]
    fn going_back_goes_to_the_tile_it_came_from() {
        let (left, upper, lower) = (
            Tile::Home,
            Tile::Pinned(terminal(1)),
            Tile::Pinned(terminal(2)),
        );
        let tiles = [
            (left.clone(), area(0., 0., 0.5, 1.)),
            (upper.clone(), area(0.5, 0., 0.5, 0.5)),
            (lower.clone(), area(0.5, 0.5, 0.5, 0.5)),
        ];
        assert_eq!(
            tile_beside(&tiles, &left, Side::Right, Some(&lower)),
            Some(lower.clone()),
            "as level as the upper tile, the lower one is where the keys came from"
        );
        assert_eq!(
            tile_beside(&tiles, &left, Side::Right, Some(&upper)),
            Some(upper),
            "from the upper tile they go back there too"
        );
    }

    #[test]
    fn where_it_came_from_beats_a_tile_more_level_with_it() {
        let (left, upper, lower) = (
            Tile::Home,
            Tile::Pinned(terminal(1)),
            Tile::Pinned(terminal(2)),
        );
        let tiles = [
            (left.clone(), area(0., 0.25, 0.5, 0.75)),
            (upper.clone(), area(0.5, 0., 0.5, 0.5)),
            (lower, area(0.5, 0.5, 0.5, 0.5)),
        ];
        assert_eq!(
            tile_beside(&tiles, &left, Side::Right, Some(&upper)),
            Some(upper),
            "the lower tile shares more of its height, but the keys came from the upper one"
        );
    }

    #[test]
    fn where_it_came_from_doesnt_skip_a_nearer_tile() {
        let (left, middle, right) = (
            Tile::Home,
            Tile::Pinned(terminal(1)),
            Tile::Pinned(terminal(2)),
        );
        let tiles = [
            (left.clone(), area(0., 0., 0.25, 1.)),
            (middle.clone(), area(0.25, 0., 0.25, 1.)),
            (right.clone(), area(0.5, 0., 0.5, 1.)),
        ];
        assert_eq!(
            tile_beside(&tiles, &left, Side::Right, Some(&right)),
            Some(middle),
            "the keys having been further on doesn't make it beside"
        );
    }

    #[test]
    fn the_first_of_two_as_level_is_beside() {
        let (left, upper, lower) = (
            Tile::Home,
            Tile::Pinned(terminal(1)),
            Tile::Pinned(terminal(2)),
        );
        let tiles = [
            (left.clone(), area(0., 0., 0.5, 1.)),
            (upper.clone(), area(0.5, 0., 0.5, 0.5)),
            (lower, area(0.5, 0.5, 0.5, 0.5)),
        ];
        assert_eq!(
            tile_beside(&tiles, &left, Side::Right, None),
            Some(upper),
            "both span half its height, so the one listed first goes"
        );
    }

    #[test]
    fn the_nearest_tile_is_beside_not_one_past_it() {
        let (left, middle, right) = (
            Tile::Home,
            Tile::Pinned(terminal(1)),
            Tile::Pinned(terminal(2)),
        );
        let tiles = [
            (left.clone(), area(0., 0., 0.25, 1.)),
            (middle.clone(), area(0.25, 0., 0.25, 0.5)),
            (right, area(0.5, 0., 0.5, 1.)),
        ];
        assert_eq!(
            tile_beside(&tiles, &left, Side::Right, None),
            Some(middle),
            "the right tile is more level with it, but past the one next to it"
        );
    }

    #[test]
    fn edges_a_rounding_apart_count_as_the_same() {
        let (left, right) = (Tile::Home, Tile::Pinned(terminal(1)));
        let tiles = [
            (left.clone(), area(0., 0., 0.5, 1.)),
            (right.clone(), area(0.499_999, 0., 0.5, 1.)),
        ];
        assert_eq!(
            tile_beside(&tiles, &left, Side::Right, None),
            Some(right),
            "shares that add up differently don't leave the tiles overlapping"
        );
    }

    #[test]
    fn the_tile_under_another_is_beside_it_going_down() {
        let (top, bottom) = (Tile::Home, Tile::Pinned(terminal(1)));
        let tiles = [
            (top.clone(), area(0., 0., 1., 0.5)),
            (bottom.clone(), area(0., 0.5, 1., 0.5)),
        ];
        assert_eq!(
            tile_beside(&tiles, &top, Side::Bottom, None),
            Some(bottom.clone()),
            "the pinned tile is under the home one"
        );
        assert_eq!(
            tile_beside(&tiles, &bottom, Side::Top, None),
            Some(top),
            "the home tile is over the pinned one"
        );
    }

    #[test]
    fn nothing_is_beside_what_the_places_dont_hold() {
        let tiles = [(Tile::Home, area(0., 0., 1., 1.))];
        assert!(
            nearest_beside(&tiles, &Tile::Pinned(terminal(1)), Side::Right).is_empty(),
            "a tile not listed has no place to be beside anything from"
        );
    }

    #[test]
    fn along_an_edge_are_all_that_reach_it() {
        let (left, upper, lower) = (
            Tile::Home,
            Tile::Pinned(terminal(1)),
            Tile::Pinned(terminal(2)),
        );
        let tiles = [
            (left.clone(), area(0., 0., 0.5, 1.)),
            (upper.clone(), area(0.5, 0., 0.5, 0.5)),
            (lower.clone(), area(0.5, 0.5, 0.5, 0.5)),
        ];
        assert_eq!(
            along_edge(&tiles, Side::Left),
            [&left],
            "only the left tile reaches the left edge"
        );
        assert_eq!(
            along_edge(&tiles, Side::Right),
            [&upper, &lower],
            "both stacked tiles reach the right edge, in their order"
        );
        assert_eq!(
            along_edge(&tiles, Side::Bottom),
            [&left, &lower],
            "the left tile is as tall as the room"
        );
    }

    #[test]
    fn pinning_beside_the_home_tile_halves_its_room() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        assert_eq!(
            tiling.areas(),
            vec![
                (Tile::Home, area(0., 0., 0.5, 1.)),
                (Tile::Pinned(terminal(1)), area(0.5, 0., 0.5, 1.)),
            ],
            "the pinned tile takes the half after the home tile"
        );
    }

    #[test]
    fn pinning_on_the_left_or_above_takes_the_half_before() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Side::Left, terminal(1));
        tiling.pin(&Tile::Home, Side::Top, terminal(2));
        assert_eq!(
            tiling.areas(),
            vec![
                (Tile::Pinned(terminal(1)), area(0., 0., 0.5, 1.)),
                (Tile::Pinned(terminal(2)), area(0.5, 0., 0.5, 0.5)),
                (Tile::Home, area(0.5, 0.5, 0.5, 0.5)),
            ],
            "each takes the half of the home tile's room on its side"
        );
        tiling.pin(&Tile::Home, Side::Left, terminal(3));
        let tiles: Vec<Tile> = tiling.areas().into_iter().map(|(tile, _)| tile).collect();
        assert_eq!(
            tiles,
            vec![
                Tile::Pinned(terminal(1)),
                Tile::Pinned(terminal(2)),
                Tile::Pinned(terminal(3)),
                Tile::Home,
            ],
            "beside the home tile in a division across, it divides that tile alone, left of it"
        );
    }

    #[test]
    fn pinning_along_a_division_shares_its_room_evenly() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Home, Axis::Across, terminal(2));
        let widths: Vec<f32> = (tiling.areas().iter())
            .map(|(_, area)| (area.width * 300.).round())
            .collect();
        assert_eq!(
            widths,
            vec![100., 100., 100.],
            "three across take a third each"
        );
        let tiles: Vec<Tile> = tiling.areas().into_iter().map(|(tile, _)| tile).collect();
        assert_eq!(
            tiles,
            vec![
                Tile::Home,
                Tile::Pinned(terminal(2)),
                Tile::Pinned(terminal(1))
            ],
            "the newer one goes right after the tile it was pinned beside"
        );
    }

    #[test]
    fn pinning_across_a_division_divides_that_tile_alone() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        assert_eq!(
            tiling.areas(),
            vec![
                (Tile::Home, area(0., 0., 0.5, 1.)),
                (Tile::Pinned(terminal(1)), area(0.5, 0., 0.5, 0.5)),
                (Tile::Pinned(terminal(2)), area(0.5, 0.5, 0.5, 0.5)),
            ],
            "the terminal's half is divided top and bottom, the home tile's isn't"
        );
    }

    #[test]
    fn closing_a_tile_gives_its_room_back_and_folds_divisions_of_one() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        tiling.retain(&|pinned| *pinned != terminal(2));
        assert_eq!(
            tiling.areas(),
            vec![
                (Tile::Home, area(0., 0., 0.5, 1.)),
                (Tile::Pinned(terminal(1)), area(0.5, 0., 0.5, 1.)),
            ],
            "the terminal above takes the room the closed one had"
        );
        tiling.retain(&|pinned| *pinned != terminal(1));
        assert!(
            tiling.is_home_only(),
            "with nothing pinned, the home tile is all there is"
        );
    }

    #[test]
    fn promoting_a_tile_closes_the_home_one_and_keeps_it_in_place() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        tiling.promote(&terminal(1));
        assert_eq!(
            tiling.areas(),
            vec![
                (Tile::Home, area(0., 0., 1., 0.5)),
                (Tile::Pinned(terminal(2)), area(0., 0.5, 1., 0.5)),
            ],
            "the terminal above is the home tile where it was, the column taking the old one's room"
        );
        tiling.promote(&terminal(2));
        assert_eq!(
            tiling,
            Tiling::default(),
            "the last terminal promoted is the home tile alone"
        );
    }

    #[test]
    fn before_promoting_is_the_tiling_with_the_closing_tile_still_in_it() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let before = tiling.before_promoting(&terminal(9), &terminal(1));
        assert_eq!(
            rounded(&before),
            vec![
                (Tile::Pinned(terminal(9)), [0, 0, 50, 100]),
                (Tile::Home, [50, 0, 50, 50]),
                (Tile::Pinned(terminal(2)), [50, 50, 50, 50]),
            ],
            "the tile closing is where the home tile was, the heir at home where it is"
        );
        let mut promoted = tiling.clone();
        promoted.promote(&terminal(1));
        let mut shut = before;
        shut.retain(&|pinned| *pinned != terminal(9));
        assert_eq!(shut, promoted, "shut, it's the tiling promoted");
    }

    #[test]
    fn a_tiling_moves_toward_another_by_the_shares_of_its_parts() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        let mut to = tiling.clone();
        tiling.move_divider(&[], 0, 0.2, 0.1);
        to.move_divider(&[], 0, 0.6, 0.1);
        assert_eq!(
            rounded(&tiling.toward(&to, 0.5)),
            vec![
                (Tile::Home, [0, 0, 40, 100]),
                (Tile::Pinned(terminal(1)), [40, 0, 60, 100]),
            ],
            "halfway, the line's halfway"
        );
    }

    #[test]
    fn an_opening_tile_takes_its_share_from_the_parts_beside_it() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Across, terminal(2));
        let widths = |tiling: &Tiling| -> Vec<f32> {
            (tiling.areas().iter())
                .map(|(_, area)| (area.width * 1000.).round() / 10.)
                .collect()
        };
        assert_eq!(
            widths(&tiling.opening(&terminal(2), 0.)),
            vec![50., 50., 0.],
            "shut, the others have the room they had before it opened"
        );
        assert_eq!(
            widths(&tiling.opening(&terminal(2), 0.5)),
            vec![41.7, 41.7, 16.7],
            "halfway, half its share, the others shrinking alike"
        );
        assert_eq!(
            tiling.opening(&terminal(2), 1.),
            tiling,
            "open, it's the tiling as it is"
        );
    }

    #[test]
    fn dividers_sit_between_the_parts_of_each_division() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let dividers: Vec<(Vec<usize>, usize, Axis, f32)> = (tiling.dividers().into_iter())
            .map(|divider| (divider.path, divider.after, divider.axis, divider.at))
            .collect();
        assert_eq!(
            dividers,
            vec![
                (vec![], 0, Axis::Across, 0.5),
                (vec![1], 0, Axis::Down, 0.5)
            ],
            "one down the middle, and one across the terminals' half"
        );
    }

    #[test]
    fn moving_a_divider_keeps_both_sides_at_least_the_least_they_take() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.move_divider(&[], 0, 0.7, 0.1);
        let widths = |tiling: &Tiling| -> Vec<f32> {
            (tiling.areas().iter())
                .map(|(_, area)| (area.width * 100.).round())
                .collect()
        };
        assert_eq!(
            widths(&tiling),
            vec![70., 30.],
            "the line goes where it's dragged"
        );
        tiling.move_divider(&[], 0, 0.99, 0.1);
        assert_eq!(
            widths(&tiling),
            vec![90., 10.],
            "the terminal keeps the least it takes"
        );
        tiling.even_out(&[]);
        assert_eq!(
            widths(&tiling),
            vec![50., 50.],
            "evened out, they share the room"
        );
    }

    #[test]
    fn closing_one_of_three_shares_its_room_by_the_others_shares() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Across, terminal(2));
        tiling.retain(&|pinned| *pinned != terminal(1));
        let widths: Vec<f32> = (tiling.areas().iter())
            .map(|(_, area)| (area.width * 100.).round())
            .collect();
        assert_eq!(widths, vec![50., 50.], "the two left take half each");
    }

    /// Each tile's area, in hundredths of the room, to compare without float noise.
    fn rounded(tiling: &Tiling) -> Vec<(Tile, [i32; 4])> {
        let r = |x: f32| (x * 100.).round() as i32;
        (tiling.areas().into_iter())
            .map(|(tile, a)| (tile, [r(a.left), r(a.top), r(a.width), r(a.height)]))
            .collect()
    }

    const LEAST: (f32, f32) = (0.1, 0.1);

    const ZONES: Zones = Zones {
        edge: (0.03, 0.04),
        right: 0.03,
        bar: 0.06,
    };

    #[test]
    fn moving_a_tile_along_its_division_keeps_every_tiles_room() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Across, terminal(2));
        tiling.move_divider(&[], 0, 0.5, 0.1);
        tiling.move_divider(&[], 1, 0.8, 0.1);
        let landing = Landing::Beside(Tile::Home, Side::Right);
        assert_eq!(
            rounded(&tiling.landed(&Tile::Pinned(terminal(2)), &landing, LEAST)),
            vec![
                (Tile::Home, [0, 0, 50, 100]),
                (Tile::Pinned(terminal(2)), [50, 0, 20, 100]),
                (Tile::Pinned(terminal(1)), [70, 0, 30, 100]),
            ],
            "the last one goes between the others, all as wide as they were"
        );
        let landing = Landing::Edge(Side::Left);
        assert_eq!(
            rounded(&tiling.landed(&Tile::Pinned(terminal(2)), &landing, LEAST)),
            vec![
                (Tile::Pinned(terminal(2)), [0, 0, 20, 100]),
                (Tile::Home, [20, 0, 50, 100]),
                (Tile::Pinned(terminal(1)), [70, 0, 30, 100]),
            ],
            "along the room's left edge, it goes first, as wide as it was"
        );
    }

    #[test]
    fn a_row_dragged_in_takes_half_of_what_is_next_to_it_and_no_more() {
        let tile = |n| Tile::Pinned(terminal(n));
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&tile(1), Axis::Across, terminal(2));
        let landed =
            (tiling.pinned_along(Side::Right, terminal(3))).expect("terminal 3 has no tile yet");
        let width = |tiling: &Tiling, tile: &Tile| tiling.area_of(tile).map(|area| area.width);
        assert_eq!(
            (width(&landed, &Tile::Home), width(&landed, &tile(1))),
            (width(&tiling, &Tile::Home), width(&tiling, &tile(1))),
            "tiles not next to the zone keep their size"
        );
        let (was, now) = (width(&tiling, &tile(2)), width(&landed, &tile(2)));
        assert_eq!(
            now.map(|width| width * 2.),
            was,
            "the tile next to the zone gives up half"
        );
        assert_eq!(
            width(&landed, &tile(3)),
            now,
            "the new tile has what it gave up"
        );
    }

    #[test]
    fn a_row_with_a_tile_already_has_nowhere_to_be_dragged_in() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        for side in [Side::Left, Side::Right] {
            assert_eq!(
                tiling.pinned_along(side, terminal(1)),
                None,
                "its tile stays where it is, and moves only by its bar"
            );
        }
    }

    #[test]
    fn evening_out_every_division_reaches_those_inside_others() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        tiling.pin(&Tile::Pinned(terminal(2)), Axis::Across, terminal(3));
        assert_eq!(
            tiling.divisions(),
            vec![vec![], vec![1], vec![1, 1]],
            "the whole room, the column, and the row at its bottom"
        );
        tiling.move_divider(&[], 0, 0.2, 0.);
        tiling.move_divider(&[1], 0, 0.8, 0.);
        tiling.move_divider(&[1, 1], 0, 0.1, 0.);
        let mut evened = tiling.clone();
        for path in evened.divisions() {
            evened.even_out(&path);
        }
        let width = |tile: Tile| evened.area_of(&tile).map(|area| area.width);
        assert_eq!(
            (width(Tile::Home), width(Tile::Pinned(terminal(1)))),
            (Some(0.5), Some(0.5)),
            "each part of the whole room has the same"
        );
        assert_eq!(
            width(Tile::Pinned(terminal(2))),
            width(Tile::Pinned(terminal(3))),
            "and so do the parts of a division inside it"
        );
    }

    #[test]
    fn a_zoomed_tile_grows_over_the_others_which_stay_where_they_are() {
        let tile = Tile::Pinned(terminal(2));
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Across, terminal(2));
        let (areas, zoomed) = (tiling.areas(), tiling.zoomed(&tile, 0.5));
        assert_eq!(
            zoomed.last().map(|(top, _)| top),
            Some(&tile),
            "it's drawn last, over the others"
        );
        for (other, area) in zoomed.iter().filter(|(other, _)| *other != tile) {
            assert!(
                areas.contains(&(other.clone(), *area)),
                "{other:?} neither moves nor shrinks"
            );
        }
        let was = tiling.area_of(&tile).unwrap_or(Area::WHOLE);
        assert_eq!(
            zoomed.last().map(|(_, area)| *area),
            Some(was.toward(Area::WHOLE, 0.5)),
            "halfway, it's halfway to all the room"
        );
        assert_eq!(
            tiling.zoomed(&tile, 1.),
            vec![
                (Tile::Home, tiling.home().unwrap_or(Area::WHOLE)),
                (tile.clone(), Area::WHOLE)
            ],
            "there, only the home tile stays under it, where it was"
        );
    }

    #[test]
    fn another_tile_going_leaves_a_tile_zoomed() {
        let tile = Tile::Pinned(terminal(1));
        let mut before = Tiling::default();
        before.pin(&Tile::Home, Axis::Across, terminal(1));
        before.pin(&tile, Axis::Across, terminal(2));
        let mut after = before.clone();
        after.retain(&|pinned| *pinned != terminal(2));
        assert!(
            after.keeps_zoom(&tile, &before),
            "what went has nothing to do with the tile zoomed"
        );
    }

    #[test]
    fn the_tile_zoomed_going_ends_the_zoom() {
        let tile = Tile::Pinned(terminal(1));
        let mut before = Tiling::default();
        before.pin(&Tile::Home, Axis::Across, terminal(1));
        before.pin(&tile, Axis::Across, terminal(2));
        let mut after = before.clone();
        after.retain(&|pinned| *pinned != terminal(1));
        assert!(
            !after.keeps_zoom(&tile, &before),
            "there's nothing left to zoom, so all the tiles show"
        );
    }

    #[test]
    fn a_tile_added_ends_the_zoom() {
        let tile = Tile::Pinned(terminal(1));
        let mut before = Tiling::default();
        before.pin(&Tile::Home, Axis::Across, terminal(1));
        let mut after = before.clone();
        after.pin(&tile, Axis::Across, terminal(2));
        assert!(
            !after.keeps_zoom(&tile, &before),
            "the zoom would hide the tile just asked for"
        );
    }

    #[test]
    fn a_row_dragged_beside_stacked_tiles_is_as_tall_as_all_of_them() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Down, terminal(1));
        let landed =
            (tiling.pinned_along(Side::Left, terminal(2))).expect("terminal 2 has no tile yet");
        assert_eq!(
            landed.area_of(&Tile::Pinned(terminal(2))),
            Some(area(0., 0., 0.5, 1.)),
            "a whole column down the left, beside both"
        );
    }

    #[test]
    fn dragging_a_tile_below_the_one_beside_it_stacks_them() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        let landing = Landing::Beside(Tile::Home, Side::Bottom);
        assert_eq!(
            rounded(&tiling.landed(&Tile::Pinned(terminal(1)), &landing, LEAST)),
            vec![
                (Tile::Home, [0, 0, 100, 50]),
                (Tile::Pinned(terminal(1)), [0, 50, 100, 50]),
            ],
            "as tall as the room before, it takes half of the home tile's, the most it takes"
        );
        let landing = Landing::Beside(Tile::Pinned(terminal(1)), Side::Left);
        assert_eq!(
            rounded(&tiling.landed(&Tile::Home, &landing, LEAST)),
            vec![
                (Tile::Home, [0, 0, 50, 100]),
                (Tile::Pinned(terminal(1)), [50, 0, 50, 100]),
            ],
            "the home tile dragged back where it is changes nothing"
        );
    }

    #[test]
    fn a_tile_moved_elsewhere_keeps_its_size_from_the_tile_it_lands_beside() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        tiling.move_divider(&[1], 0, 0.7, 0.1);
        let landing = Landing::Beside(Tile::Home, Side::Bottom);
        assert_eq!(
            rounded(&tiling.landed(&Tile::Pinned(terminal(2)), &landing, LEAST)),
            vec![
                (Tile::Home, [0, 0, 50, 70]),
                (Tile::Pinned(terminal(2)), [0, 70, 50, 30]),
                (Tile::Pinned(terminal(1)), [50, 0, 50, 100]),
            ],
            "it keeps its height under the home tile, and the terminal it left grows into its room"
        );
        let landing = Landing::Beside(Tile::Pinned(terminal(1)), Side::Left);
        let landed = tiling.landed(&Tile::Pinned(terminal(2)), &landing, (0.3, 0.1));
        assert_eq!(
            rounded(&landed),
            vec![
                (Tile::Home, [0, 0, 50, 100]),
                (Tile::Pinned(terminal(2)), [50, 0, 25, 100]),
                (Tile::Pinned(terminal(1)), [75, 0, 25, 100]),
            ],
            "half as wide as the room, it takes half the terminal's, as much as it takes, \
             no more than the least"
        );
    }

    #[test]
    fn a_tile_along_the_rooms_edge_runs_all_of_it() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let landing = Landing::Edge(Side::Bottom);
        assert_eq!(
            rounded(&tiling.landed(&Tile::Pinned(terminal(2)), &landing, LEAST)),
            vec![
                (Tile::Home, [0, 0, 50, 50]),
                (Tile::Pinned(terminal(1)), [50, 0, 50, 50]),
                (Tile::Pinned(terminal(2)), [0, 50, 100, 50]),
            ],
            "it's as wide as the room, the two left side by side above it"
        );
    }

    #[test]
    fn along_a_side_takes_room_from_the_part_at_that_end_as_beside_it_does() {
        // The home tile above a terminal, another dragged in below.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Down, terminal(1));
        tiling.pin(&Tile::Home, Axis::Across, terminal(2));
        let dragged = Tile::Pinned(terminal(2));
        let below = Landing::Beside(Tile::Pinned(terminal(1)), Side::Bottom);
        let along = Landing::Edge(Side::Bottom);
        assert_eq!(
            tiling.landed(&dragged, &along, LEAST),
            tiling.landed(&dragged, &below, LEAST),
            "along the bottom is below the terminal at the bottom, as big"
        );
        assert_eq!(
            rounded(&tiling.landed(&dragged, &along, LEAST)),
            vec![
                (Tile::Home, [0, 0, 100, 50]),
                (Tile::Pinned(terminal(1)), [0, 50, 100, 25]),
                (Tile::Pinned(terminal(2)), [0, 75, 100, 25]),
            ],
            "the home tile keeps its room, the terminal gives half of its"
        );
    }

    #[test]
    fn a_dragged_tile_lands_by_where_its_bar_is_over_the_tiles() {
        // Three side by side, the middle one dragged by its bar.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(2));
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        let dragged = Tile::Pinned(terminal(1));
        // Held a tenth of the room in from its left, along its top.
        let at = |x: f32, y: f32| tiling.landing_at(&dragged, (x, y), ZONES);
        assert_eq!(
            at(0.5, 0.3),
            Some(Landing::Stay),
            "over its own place, it stays"
        );
        assert_eq!(
            at(0.5, 0.6),
            Some(Landing::BelowRow),
            "dragged down into the bottom half of it, it leaves the row for below it"
        );
        assert_eq!(
            at(0.1, 0.02),
            Some(Landing::Beside(Tile::Home, Side::Left)),
            "on the left half of the home tile's bar, before it"
        );
        assert_eq!(
            at(0.25, 0.02),
            Some(Landing::Beside(Tile::Home, Side::Left)),
            "all along its bar, as it comes from its right"
        );
        assert_eq!(
            at(0.15, 0.3),
            Some(Landing::Beside(Tile::Home, Side::Top)),
            "its bar in the upper half of the home tile, above it"
        );
        assert_eq!(
            at(0.15, 0.8),
            Some(Landing::Beside(Tile::Home, Side::Bottom)),
            "in the lower half, below it, though it hangs off the bottom"
        );
        assert_eq!(
            at(0.72, 0.9),
            Some(Landing::Beside(Tile::Pinned(terminal(2)), Side::Bottom)),
            "likewise below the tile on the right"
        );
        assert_eq!(
            at(0.5, 0.98),
            Some(Landing::Edge(Side::Bottom)),
            "with the pointer near the room's bottom, along all of it"
        );
        assert_eq!(
            at(0.5, -0.01),
            Some(Landing::Edge(Side::Top)),
            "past its top, where the bars are, along that"
        );
    }

    #[test]
    fn a_diagram_boxes_each_tile_with_its_name_and_size() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let label = |tile: &Tile| match tile {
            Tile::Home => "htop".to_owned(),
            Tile::Pinned(pinned) if *pinned == terminal(1) => "nvim".to_owned(),
            Tile::Pinned(_) => "shell".to_owned(),
        };
        // Side by side, the right one divided top and bottom, each named and sized.
        snapbox::assert_data_eq!(
            tiling.diagram(label, 40, 8),
            snapbox::str![[r#"
+-------------------+-------------------+
|                   |                   |
|                   |       nvim        |
|                   |     50% x 50%     |
|       htop        +-------------------+
|    50% x 100%     |                   |
|                   |       shell       |
|                   |     50% x 50%     |
+-------------------+-------------------+
"#]]
        );
    }

    #[test]
    fn a_tile_dragged_down_its_own_place_leaves_its_row_for_below_it() {
        // The home tile above a row of two terminals.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Down, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Across, terminal(2));
        let dragged = Tile::Pinned(terminal(2));
        let at = |y: f32| tiling.landing_at(&dragged, (0.75, y), ZONES);
        assert_eq!(
            at(0.6),
            Some(Landing::Stay),
            "in the top of its place, it stays"
        );
        assert_eq!(
            at(0.85),
            Some(Landing::BelowRow),
            "in the bottom of it, it leaves its row"
        );
        assert_eq!(
            rounded(&tiling.landed(&dragged, &Landing::BelowRow, LEAST)),
            vec![
                (Tile::Home, [0, 0, 100, 50]),
                (Tile::Pinned(terminal(1)), [0, 50, 100, 25]),
                (Tile::Pinned(terminal(2)), [0, 75, 100, 25]),
            ],
            "below the other terminal, with half the row's room, the home tile as it was"
        );
        let mut column = Tiling::default();
        column.pin(&Tile::Home, Axis::Down, terminal(1));
        assert_eq!(
            column.landing_at(&Tile::Pinned(terminal(1)), (0.5, 0.9), ZONES),
            Some(Landing::Stay),
            "in a column, in no row, it stays"
        );
    }

    #[test]
    fn over_another_tile_its_bar_is_its_left_or_right_and_the_rest_above_or_below_it() {
        // Layouts made by pinning and dragging, from a fixed seed.
        let mut seed: u64 = 7;
        let mut next = move |n: usize| {
            seed = (seed.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n.max(1)
        };
        let least = (0.16, 0.2);
        for layout in 0..150 {
            let mut tiling = Tiling::default();
            for step in 0..(2 + next(5)) {
                let tiles: Vec<Tile> = tiling.areas().into_iter().map(|(t, _)| t).collect();
                let Some(at) = tiles.get(next(tiles.len())).cloned() else {
                    continue;
                };
                if step < 3 || next(2) == 0 {
                    let axis = [Axis::Across, Axis::Down][next(2)];
                    tiling.pin(&at, axis, terminal(step as u64 + 1));
                } else {
                    let pointer = (next(100) as f32 / 100., next(100) as f32 / 100.);
                    if let Some(landing) = tiling.landing_at(&at, pointer, ZONES) {
                        tiling = tiling.landed(&at, &landing, least);
                    }
                }
            }
            let areas = tiling.areas();
            for (dragged, _) in &areas {
                for (x, y) in (1..30).flat_map(|x| (1..30).map(move |y| (x, y))) {
                    let (x, y) = (x as f32 / 30., y as f32 / 30.);
                    let near_side =
                        x < ZONES.edge.0 || x > 1. - ZONES.right || y > 1. - ZONES.edge.1;
                    let over = areas.iter().find(|(_, area)| area.holds((x, y)));
                    let Some((over, area)) = over.filter(|(over, _)| over != dragged && !near_side)
                    else {
                        continue;
                    };
                    let landing = tiling.landing_at(dragged, (x, y), ZONES);
                    let sides = match y < area.top + ZONES.bar {
                        true => [Side::Left, Side::Right],
                        false => [Side::Top, Side::Bottom],
                    };
                    let expected = sides.map(|side| Some(Landing::Beside(over.clone(), side)));
                    // Past the only other tile, where those only land it along the room's sides.
                    let own = tiling.area_of(dragged).unwrap_or(Area::WHOLE);
                    let past = beyond(own, *area)
                        .filter(|_| areas.len() == 2)
                        .map(|away| Some(Landing::Beside(over.clone(), away)))
                        .filter(|past| *past == landing);
                    assert!(
                        expected.contains(&landing) || past.is_some(),
                        "layout {layout}: dragging {dragged:?} at ({x}, {y}) over {over:?} lands \
                         {landing:?}: on its bar beside it, else above or below it\n{tiling:?}"
                    );
                    let moved = landing
                        .is_some_and(|landing| tiling.landed(dragged, &landing, least) != tiling);
                    assert!(
                        moved,
                        "layout {layout}: dragging {dragged:?} at ({x}, {y}) over {over:?} \
                         changes nothing\n{tiling:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn above_and_below_a_tile_part_where_it_would_be_split() {
        // Two stacked beside a tall one, the lower of the two dragged.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Home, Axis::Down, terminal(2));
        let dragged = Tile::Pinned(terminal(2));
        let tall = Tile::Pinned(terminal(1));
        let at = |y: f32| tiling.landing_at(&dragged, (0.75, y), ZONES);
        assert_eq!(
            at(0.45),
            Some(Landing::Beside(tall.clone(), Side::Top)),
            "above the middle of the tall tile, above it"
        );
        assert_eq!(
            at(0.55),
            Some(Landing::Beside(tall, Side::Bottom)),
            "below it, though the tile dragged comes from lower down"
        );
    }

    #[test]
    fn a_side_the_tile_is_along_already_is_no_zone_of_its_own() {
        // Two side by side, the right one dragged.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        let dragged = Tile::Pinned(terminal(1));
        let at = |x: f32, y: f32| tiling.landing_at(&dragged, (x, y), ZONES);
        assert_eq!(
            at(0.99, 0.8),
            Some(Landing::BelowRow),
            "in the right side's zone, it's as in the lower half of its own place"
        );
        assert_eq!(
            at(1.05, 0.8),
            Some(Landing::BelowRow),
            "and past the side, as over the place nearest"
        );
        assert_eq!(
            at(0.99, 0.3),
            Some(Landing::Stay),
            "in the upper half, it stays"
        );
    }

    #[test]
    fn beside_a_column_each_of_its_tiles_keeps_its_above_and_below() {
        // A tall tile dragged, beside two stacked.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let at = |y: f32| tiling.landing_at(&Tile::Home, (0.75, y), ZONES);
        let (top, bottom) = (Tile::Pinned(terminal(1)), Tile::Pinned(terminal(2)));
        assert_eq!(
            [at(0.15), at(0.4), at(0.6), at(0.85)],
            [
                Some(Landing::Beside(top.clone(), Side::Top)),
                Some(Landing::Beside(top, Side::Bottom)),
                Some(Landing::Beside(bottom.clone(), Side::Top)),
                Some(Landing::Beside(bottom, Side::Bottom)),
            ],
            "above the column and below it are places of their own, not past its tiles"
        );
    }

    #[test]
    fn below_its_row_beside_a_column_is_below_that_column() {
        // A tall tile dragged, beside two stacked.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let below = Landing::Beside(Tile::Pinned(terminal(2)), Side::Bottom);
        assert_eq!(
            tiling.landed(&Tile::Home, &Landing::BelowRow, LEAST),
            tiling.landed(&Tile::Home, &below, LEAST),
            "out of its row, it's below the last of the column, as big"
        );
        assert_eq!(
            tiling.landed(&Tile::Home, &Landing::BelowRow, LEAST),
            tiling.landed(&Tile::Home, &Landing::Edge(Side::Bottom), LEAST),
            "which is along the room's bottom"
        );
        assert_eq!(
            rounded(&tiling.landed(&Tile::Home, &Landing::BelowRow, LEAST)),
            vec![
                (Tile::Pinned(terminal(1)), [0, 0, 100, 50]),
                (Tile::Pinned(terminal(2)), [0, 50, 100, 25]),
                (Tile::Home, [0, 75, 100, 25]),
            ],
            "the last of the column gives up half its room, the first keeps its own"
        );
        // The same with a tile over all of it, so its row isn't the whole room.
        let mut nested = Tiling::default();
        nested.pin(&Tile::Home, Axis::Down, terminal(3));
        nested.pin(&Tile::Pinned(terminal(3)), Axis::Across, terminal(1));
        nested.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let dragged = Tile::Pinned(terminal(3));
        assert_eq!(
            nested.landed(&dragged, &Landing::BelowRow, LEAST),
            nested.landed(&dragged, &below, LEAST),
            "below the column in a row of its own, likewise"
        );
    }

    #[test]
    fn alone_beside_a_tile_the_side_it_is_on_is_no_place_to_go() {
        // A tall tile dragged, beside two stacked.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let at = |x: f32, y: f32| tiling.landing_at(&Tile::Home, (x, y), ZONES);
        let (top, bottom) = (Tile::Pinned(terminal(1)), Tile::Pinned(terminal(2)));
        assert_eq!(
            [at(0.55, 0.02), at(0.9, 0.02)],
            [
                Some(Landing::Beside(top.clone(), Side::Right)),
                Some(Landing::Beside(top, Side::Right)),
            ],
            "all of the top one's bar puts it to that one's right, as it's on its left"
        );
        assert_eq!(
            [at(0.55, 0.52), at(0.9, 0.52)],
            [
                Some(Landing::Beside(bottom.clone(), Side::Right)),
                Some(Landing::Beside(bottom, Side::Right)),
            ],
            "likewise the bottom one's"
        );
        // Turned round: a wide tile dragged, above two side by side.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Down, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Across, terminal(2));
        let at = |y: f32| tiling.landing_at(&Tile::Home, (0.25, y), ZONES);
        let left = Tile::Pinned(terminal(1));
        assert_eq!(
            [at(0.6), at(0.9)],
            [
                Some(Landing::Beside(left.clone(), Side::Bottom)),
                Some(Landing::Beside(left, Side::Bottom)),
            ],
            "all of the body of the one under it puts it below that one, as it's above it"
        );
    }

    #[test]
    fn a_tile_moved_beside_its_neighbour_gives_it_its_room() {
        // Three stacked, the last dragged to the left of the middle one.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Down, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let dragged = Tile::Pinned(terminal(2));
        let landing = Landing::Beside(Tile::Pinned(terminal(1)), Side::Left);
        assert_eq!(
            rounded(&tiling.landed(&dragged, &landing, LEAST)),
            vec![
                (Tile::Home, [0, 0, 100, 33]),
                (dragged.clone(), [0, 33, 50, 67]),
                (Tile::Pinned(terminal(1)), [50, 33, 50, 67]),
            ],
            "the two share the room they had, the top one keeping its own"
        );
        assert_eq!(
            tiling.shown_landing(&dragged, &landing, LEAST),
            tiling.landed(&dragged, &landing, LEAST),
            "it shows as it lands, as the top one stays where it is"
        );
    }

    #[test]
    fn with_only_the_tile_it_lands_beside_it_shows_as_it_lands() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        let other = Tile::Pinned(terminal(1));
        for landing in [
            Landing::Beside(other.clone(), Side::Right),
            Landing::Beside(other.clone(), Side::Top),
            Landing::Beside(other, Side::Bottom),
        ] {
            assert_eq!(
                tiling.shown_landing(&Tile::Home, &landing, LEAST),
                tiling.landed(&Tile::Home, &landing, LEAST),
                "side by side, {landing:?} shows what letting go does"
            );
        }
    }

    #[test]
    fn a_tile_that_would_move_stays_put_and_the_room_left_stays_empty() {
        // Three stacked, the last dragged beside the first, not next to it.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Down, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let dragged = Tile::Pinned(terminal(2));
        let landing = Landing::Beside(Tile::Home, Side::Left);
        assert_eq!(
            rounded(&tiling.shown_landing(&dragged, &landing, LEAST)),
            vec![
                (dragged, [0, 0, 50, 33]),
                (Tile::Home, [50, 0, 50, 33]),
                (Tile::Pinned(terminal(1)), [0, 33, 100, 33]),
            ],
            "the middle one, which would move down as it lands, stays until it's let go"
        );
    }

    #[test]
    fn landings_that_lay_the_tiles_out_alike_show_alike() {
        // A tall tile dragged, beside two stacked.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let below = Landing::Beside(Tile::Pinned(terminal(2)), Side::Bottom);
        let shown = tiling.shown_landing(&Tile::Home, &below, LEAST);
        assert_eq!(
            shown,
            tiling.landed(&Tile::Home, &below, LEAST),
            "as it lands, the top of the column only stretching into the room it leaves"
        );
        for landing in [Landing::Edge(Side::Bottom), Landing::BelowRow] {
            assert_eq!(
                tiling.shown_landing(&Tile::Home, &landing, LEAST),
                shown,
                "{landing:?} lands it there too"
            );
        }
    }

    #[test]
    fn lines_of_both_ways_meet_at_junctions() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        assert_eq!(
            junctions(&tiling.dividers()),
            Vec::new(),
            "one line meets nothing"
        );
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let found = junctions(&tiling.dividers());
        assert_eq!(
            found
                .iter()
                .map(|j| (j.at, j.dividers.len()))
                .collect::<Vec<_>>(),
            vec![((0.5, 0.5), 2)],
            "the line down the middle, and the one across the right half"
        );
        let reaches = [Side::Top, Side::Right, Side::Bottom, Side::Left]
            .map(|side| found.iter().all(|junction| junction.reaches(side)));
        assert_eq!(
            reaches,
            [true, true, true, false],
            "a T on its side: up, down and right, with no line to the left"
        );
        tiling.pin(&Tile::Home, Axis::Down, terminal(3));
        let found = junctions(&tiling.dividers());
        assert_eq!(
            found
                .iter()
                .map(|j| (j.at, j.dividers.len()))
                .collect::<Vec<_>>(),
            vec![((0.5, 0.5), 3)],
            "with the left half divided too, in a line with it, all three meet at the middle"
        );
        tiling.move_divider(&[0], 0, 0.3, 0.1);
        let found = junctions(&tiling.dividers());
        assert_eq!(
            found
                .iter()
                .map(|j| (j.at, j.dividers.len()))
                .collect::<Vec<_>>(),
            vec![((0.5, 0.3), 2), ((0.5, 0.5), 2)],
            "out of line, each meets the one down the middle at a junction of its own"
        );
    }

    #[test]
    fn a_bar_parts_in_its_middle_beside_the_tile_dragged() {
        // Two columns of two, the bottom right dragged.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Home, Axis::Down, terminal(2));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(3));
        let dragged = Tile::Pinned(terminal(3));
        let at = |x: f32, y: f32| tiling.landing_at(&dragged, (x, y), ZONES);
        assert_eq!(
            at(0.24, 0.52),
            Some(Landing::Beside(Tile::Pinned(terminal(2)), Side::Left)),
            "the bar of the tile beside it, left of its middle, to its left"
        );
        assert_eq!(
            at(0.26, 0.52),
            Some(Landing::Beside(Tile::Pinned(terminal(2)), Side::Right)),
            "right of its middle, to its right"
        );
    }

    #[test]
    fn a_tile_dragged_into_the_one_beside_it_goes_past_it() {
        // Side by side, the left one dragged right.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        let at = |x: f32, y: f32| tiling.landing_at(&Tile::Home, (x, y), ZONES);
        let past = Some(Landing::Beside(Tile::Pinned(terminal(1)), Side::Right));
        assert_eq!(
            at(0.75, 0.3),
            past,
            "the upper half of it, which would put it along the top, as past the room's top \
             does, puts it past it"
        );
        assert_eq!(
            at(0.75, 0.8),
            Some(Landing::Beside(Tile::Pinned(terminal(1)), Side::Bottom)),
            "the lower half, below it, as the lower half of its own place has it"
        );
        // One above the other, the top one dragged down.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Down, terminal(1));
        let at = |x: f32, y: f32| tiling.landing_at(&Tile::Home, (x, y), ZONES);
        let below = Some(Landing::Beside(Tile::Pinned(terminal(1)), Side::Bottom));
        assert_eq!(
            [at(0.2, 0.52), at(0.8, 0.52), at(0.5, 0.8)],
            [below.clone(), below.clone(), below],
            "its bar, which would put it along the room's left or right, puts it below it too"
        );
    }

    #[test]
    fn a_bar_parts_in_its_middle_wherever_the_tile_dragged_was() {
        // Two side by side above a third.
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Down, terminal(2));
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        let at = |x: f32, y: f32| tiling.landing_at(&Tile::Home, (x, y), ZONES);
        assert_eq!(
            at(0.6, 0.02),
            Some(Landing::Beside(Tile::Pinned(terminal(1)), Side::Right)),
            "all of the bar of the tile beside it moves it to that one's right"
        );
        assert_eq!(
            at(0.45, 0.52),
            Some(Landing::Beside(Tile::Pinned(terminal(2)), Side::Left)),
            "on the bar below, left of its middle, to that one's left, past where it was"
        );
        assert_eq!(
            at(0.55, 0.52),
            Some(Landing::Beside(Tile::Pinned(terminal(2)), Side::Right)),
            "right of its middle, to its right"
        );
    }

    #[test]
    fn a_tile_dragged_to_the_far_side_of_a_column_goes_along_that_side() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        tiling.pin(&Tile::Pinned(terminal(1)), Axis::Down, terminal(2));
        let landing = tiling.landing_at(&Tile::Home, (0.98, 0.02), ZONES);
        assert_eq!(
            landing,
            Some(Landing::Edge(Side::Right)),
            "the home tile's bar near the room's right side lands it along it"
        );
        assert_eq!(
            rounded(&tiling.landed(&Tile::Home, &landing.unwrap_or(Landing::Stay), LEAST)),
            vec![
                (Tile::Pinned(terminal(1)), [0, 0, 50, 50]),
                (Tile::Pinned(terminal(2)), [0, 50, 50, 50]),
                (Tile::Home, [50, 0, 50, 100]),
            ],
            "the column of terminals goes to the left, as wide as the home tile was"
        );
    }

    /// `parts` side by side or stacked, each with its share.
    fn divided(axis: Axis, parts: Vec<(f32, Tiling)>) -> Tiling {
        Tiling::Divided { axis, parts }
    }

    fn pinned(n: u64) -> Tiling {
        Tiling::Tile(Tile::Pinned(terminal(n)))
    }

    #[test]
    fn a_step_toward_the_only_other_tile_changes_places_with_it() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        assert_eq!(
            rounded(&tiling.stepped(&Tile::Pinned(terminal(1)), Side::Left, LEAST)),
            Vec::from([
                (Tile::Pinned(terminal(1)), [0, 0, 50, 100]),
                (Tile::Home, [50, 0, 50, 100]),
            ]),
        );
    }

    #[test]
    fn changing_places_keeps_each_tiles_size() {
        let tiling = divided(
            Axis::Across,
            Vec::from([(0.7, Tiling::Tile(Tile::Home)), (0.3, pinned(1))]),
        );
        assert_eq!(
            rounded(&tiling.stepped(&Tile::Home, Side::Right, LEAST)),
            Vec::from([
                (Tile::Pinned(terminal(1)), [0, 0, 30, 100]),
                (Tile::Home, [30, 0, 70, 100]),
            ]),
        );
    }

    #[test]
    fn a_step_across_the_way_a_tile_is_laid_out_takes_it_out_of_its_division() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        assert_eq!(
            rounded(&tiling.stepped(&Tile::Pinned(terminal(1)), Side::Bottom, LEAST)),
            Vec::from([
                (Tile::Home, [0, 0, 100, 50]),
                (Tile::Pinned(terminal(1)), [0, 50, 100, 50]),
            ]),
        );
    }

    #[test]
    fn a_tile_passes_another_in_two_steps() {
        let tiling = divided(
            Axis::Across,
            Vec::from([
                (0.25, Tiling::Tile(Tile::Home)),
                (0.25, pinned(1)),
                (0.5, pinned(2)),
            ]),
        );
        let moved = Tile::Pinned(terminal(2));
        let stacked = tiling.stepped(&moved, Side::Left, LEAST);
        assert_eq!(
            rounded(&stacked),
            Vec::from([
                (Tile::Home, [0, 0, 25, 100]),
                (moved.clone(), [25, 0, 75, 50]),
                (Tile::Pinned(terminal(1)), [25, 50, 75, 50]),
            ]),
            "the first step stacks it on the tile it goes into, which gets its room"
        );
        let tiles: Vec<Tile> = (stacked
            .stepped(&moved, Side::Left, LEAST)
            .areas()
            .into_iter())
        .map(|(tile, _)| tile)
        .collect();
        assert_eq!(
            tiles,
            Vec::from([Tile::Home, moved, Tile::Pinned(terminal(1))]),
            "the second comes out on the tile's far side"
        );
    }

    #[test]
    fn a_step_into_a_column_goes_to_its_top() {
        let tiling = divided(
            Axis::Across,
            Vec::from([
                (0.5, Tiling::Tile(Tile::Home)),
                (
                    0.5,
                    divided(Axis::Down, Vec::from([(0.5, pinned(1)), (0.5, pinned(2))])),
                ),
            ]),
        );
        assert_eq!(
            rounded(&tiling.stepped(&Tile::Home, Side::Right, LEAST)),
            Vec::from([
                (Tile::Home, [0, 0, 100, 33]),
                (Tile::Pinned(terminal(1)), [0, 33, 100, 33]),
                (Tile::Pinned(terminal(2)), [0, 67, 100, 33]),
            ]),
            "all three share the column, rather than the top two sharing half of it"
        );
    }

    #[test]
    fn a_tile_joining_a_division_evens_it_out_whatever_its_parts_had() {
        let tiling = divided(
            Axis::Across,
            Vec::from([
                (0.5, Tiling::Tile(Tile::Home)),
                (
                    0.5,
                    divided(Axis::Down, Vec::from([(0.9, pinned(1)), (0.1, pinned(2))])),
                ),
            ]),
        );
        assert_eq!(
            rounded(&tiling.stepped(&Tile::Home, Side::Right, LEAST)),
            Vec::from([
                (Tile::Home, [0, 0, 100, 33]),
                (Tile::Pinned(terminal(1)), [0, 33, 100, 33]),
                (Tile::Pinned(terminal(2)), [0, 67, 100, 33]),
            ]),
        );
    }

    #[test]
    fn a_tile_passing_another_leaves_an_even_row_even() {
        let third = 1. / 3.;
        let tiling = divided(
            Axis::Across,
            Vec::from([
                (third, Tiling::Tile(Tile::Home)),
                (third, pinned(1)),
                (third, pinned(2)),
            ]),
        );
        let moved = Tile::Pinned(terminal(2));
        let stacked = tiling.stepped(&moved, Side::Left, LEAST);
        assert_eq!(
            rounded(&stacked.stepped(&moved, Side::Left, LEAST)),
            Vec::from([
                (Tile::Home, [0, 0, 33, 100]),
                (moved, [33, 0, 33, 100]),
                (Tile::Pinned(terminal(1)), [67, 0, 33, 100]),
            ]),
        );
    }

    #[test]
    fn a_step_into_a_division_goes_to_the_tile_it_meets_first() {
        let row = divided(
            Axis::Across,
            Vec::from([(0.5, pinned(1)), (0.5, pinned(2))]),
        );
        let column = divided(Axis::Down, Vec::from([(0.5, row), (0.5, pinned(3))]));
        let tiling = divided(
            Axis::Across,
            Vec::from([(0.5, column), (0.5, Tiling::Tile(Tile::Home))]),
        );
        assert_eq!(
            rounded(&tiling.stepped(&Tile::Home, Side::Left, LEAST)),
            Vec::from([
                (Tile::Pinned(terminal(1)), [0, 0, 50, 50]),
                (Tile::Home, [50, 0, 50, 25]),
                (Tile::Pinned(terminal(2)), [50, 25, 50, 25]),
                (Tile::Pinned(terminal(3)), [0, 50, 100, 50]),
            ]),
            "going left, that's the right of the row, not its left"
        );
    }

    #[test]
    fn a_step_out_of_a_column_lands_beside_it_in_the_row_around_it() {
        let tiling = divided(
            Axis::Across,
            Vec::from([
                (0.5, Tiling::Tile(Tile::Home)),
                (
                    0.5,
                    divided(Axis::Down, Vec::from([(0.5, pinned(1)), (0.5, pinned(2))])),
                ),
            ]),
        );
        assert_eq!(
            rounded(&tiling.stepped(&Tile::Pinned(terminal(2)), Side::Left, LEAST)),
            Vec::from([
                (Tile::Home, [0, 0, 33, 100]),
                (Tile::Pinned(terminal(2)), [33, 0, 33, 100]),
                (Tile::Pinned(terminal(1)), [67, 0, 33, 100]),
            ]),
            "all three share the row"
        );
    }

    #[test]
    fn a_step_past_the_end_of_a_row_comes_out_of_the_column_around_it() {
        let row = divided(
            Axis::Across,
            Vec::from([(0.5, Tiling::Tile(Tile::Home)), (0.5, pinned(1))]),
        );
        let tiling = divided(Axis::Down, Vec::from([(0.5, row), (0.5, pinned(2))]));
        assert_eq!(
            rounded(&tiling.stepped(&Tile::Pinned(terminal(1)), Side::Right, LEAST)),
            Vec::from([
                (Tile::Home, [0, 0, 50, 50]),
                (Tile::Pinned(terminal(2)), [0, 50, 50, 50]),
                (Tile::Pinned(terminal(1)), [50, 0, 50, 100]),
            ]),
        );
    }

    #[test]
    fn a_step_past_the_rooms_edge_changes_nothing() {
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, terminal(1));
        assert_eq!(
            tiling.stepped(&Tile::Pinned(terminal(1)), Side::Right, LEAST),
            tiling,
        );
    }

    #[test]
    fn a_tile_on_its_own_has_nowhere_to_step() {
        let tiling = Tiling::default();
        assert_eq!(tiling.stepped(&Tile::Home, Side::Left, LEAST), tiling);
    }

    #[test]
    fn a_row_inside_a_row_steps_as_one_row() {
        let row = divided(
            Axis::Across,
            Vec::from([(0.5, Tiling::Tile(Tile::Home)), (0.5, pinned(1))]),
        );
        let tiling = divided(Axis::Across, Vec::from([(0.5, row), (0.5, pinned(2))]));
        assert_eq!(
            rounded(&tiling.stepped(&Tile::Pinned(terminal(2)), Side::Left, LEAST)),
            Vec::from([
                (Tile::Home, [0, 0, 25, 100]),
                (Tile::Pinned(terminal(2)), [25, 0, 75, 50]),
                (Tile::Pinned(terminal(1)), [25, 50, 75, 50]),
            ]),
            "of three tiles in a row, it stacks on the one beside it rather than swapping"
        );
    }

    #[test]
    fn a_step_leaves_no_division_inside_one_going_the_same_way() {
        let row = divided(
            Axis::Across,
            Vec::from([(0.5, pinned(1)), (0.5, pinned(2))]),
        );
        let tiling = divided(
            Axis::Down,
            Vec::from([(0.5, Tiling::Tile(Tile::Home)), (0.5, row)]),
        );
        assert_eq!(
            tiling.stepped(&Tile::Home, Side::Left, LEAST),
            divided(
                Axis::Across,
                Vec::from([
                    (1. / 3., Tiling::Tile(Tile::Home)),
                    (1. / 3., pinned(1)),
                    (1. / 3., pinned(2))
                ]),
            ),
            "what's left folds to a row, which the tile's own row takes in"
        );
    }

    #[test]
    fn swapped_tiles_take_each_others_places_and_nothing_else_moves() {
        let column = divided(Axis::Down, Vec::from([(0.3, pinned(1)), (0.7, pinned(2))]));
        let tiling = divided(
            Axis::Across,
            Vec::from([
                (0.2, Tiling::Tile(Tile::Home)),
                (0.5, column),
                (0.3, pinned(3)),
            ]),
        );
        assert_eq!(
            rounded(&tiling.swapped(&Tile::Home, &Tile::Pinned(terminal(2)))),
            Vec::from([
                (Tile::Pinned(terminal(2)), [0, 0, 20, 100]),
                (Tile::Pinned(terminal(1)), [20, 0, 50, 30]),
                (Tile::Home, [20, 30, 50, 70]),
                (Tile::Pinned(terminal(3)), [70, 0, 30, 100]),
            ]),
        );
    }

    #[test]
    fn swapping_twice_puts_the_tiles_back() {
        let tiling = divided(
            Axis::Across,
            Vec::from([(0.7, Tiling::Tile(Tile::Home)), (0.3, pinned(1))]),
        );
        let (tile, other) = (Tile::Home, Tile::Pinned(terminal(1)));
        assert_eq!(tiling.swapped(&tile, &other).swapped(&tile, &other), tiling);
    }

    #[test]
    fn a_tilings_pinned_terminals_are_listed_in_the_order_they_are_laid_out() {
        let column = divided(Axis::Down, Vec::from([(0.5, pinned(2)), (0.5, pinned(3))]));
        let tiling = divided(
            Axis::Across,
            Vec::from([
                (0.3, pinned(1)),
                (0.4, Tiling::Tile(Tile::Home)),
                (0.3, column),
            ]),
        );
        assert_eq!(
            tiling.pinned_terminals().collect::<Vec<_>>(),
            Vec::from([TerminalId(1), TerminalId(2), TerminalId(3)]),
            "a division's are found too, and the home tile is the row's own"
        );
    }

    #[test]
    fn pinned_pages_are_not_pinned_terminals() {
        let branch = RowKey::Row(Selection::Branch("project".into(), None));
        let tiling = divided(
            Axis::Across,
            Vec::from([(0.5, Tiling::Tile(Tile::Pinned(branch))), (0.5, pinned(1))]),
        );
        assert_eq!(
            tiling.pinned_terminals().collect::<Vec<_>>(),
            Vec::from([TerminalId(1)]),
            "a branch's page has no status to show"
        );
    }

    fn commit(key: &str) -> RowKey {
        RowKey::Commit("project".into(), key.to_owned())
    }

    fn tiling_of(pinned: &[RowKey]) -> Tiling {
        let mut tiling = Tiling::default();
        for row in pinned {
            tiling.pin(&Tile::Home, Axis::Across, row.clone());
        }
        tiling
    }

    #[test]
    fn each_tile_gets_a_number_of_its_own() {
        let row = terminal(10);
        let tilings = HashMap::from([(row.clone(), tiling_of(&[terminal(1), terminal(2)]))]);
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        let home = ids.of(&row, &Tile::Home);
        let first = ids.of(&row, &Tile::Pinned(terminal(1)));
        let second = ids.of(&row, &Tile::Pinned(terminal(2)));
        assert!(
            home.is_some() && first.is_some() && second.is_some(),
            "every tile of the tiling is numbered"
        );
        assert!(
            home != first && first != second && home != second,
            "no two tiles share a number"
        );
    }

    #[test]
    fn a_tile_keeps_its_number_as_another_closes() {
        let row = terminal(10);
        let mut tilings = HashMap::from([(row.clone(), tiling_of(&[terminal(1), terminal(2)]))]);
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        let second = ids.of(&row, &Tile::Pinned(terminal(2)));
        tilings.insert(row.clone(), tiling_of(&[terminal(2)]));
        ids.sync(&tilings, Some(&row), &[]);
        assert_eq!(
            ids.of(&row, &Tile::Pinned(terminal(2))),
            second,
            "the tile that stays keeps its number"
        );
        assert_eq!(
            ids.of(&row, &Tile::Pinned(terminal(1))),
            None,
            "the closed tile's number is forgotten"
        );
    }

    #[test]
    fn a_tile_keeps_its_number_as_it_moves() {
        let row = terminal(10);
        let tiling = tiling_of(&[terminal(1), terminal(2)]);
        let mut tilings = HashMap::from([(row.clone(), tiling.clone())]);
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        let first = ids.of(&row, &Tile::Pinned(terminal(1)));
        let swapped = tiling.swapped(&Tile::Pinned(terminal(1)), &Tile::Pinned(terminal(2)));
        tilings.insert(row.clone(), swapped);
        ids.sync(&tilings, Some(&row), &[]);
        assert_eq!(
            ids.of(&row, &Tile::Pinned(terminal(1))),
            first,
            "moving a tile doesn't make it another"
        );
    }

    #[test]
    fn a_tile_pinned_again_gets_a_new_number() {
        let row = terminal(10);
        let mut tilings = HashMap::from([(row.clone(), tiling_of(&[terminal(1)]))]);
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        let before = ids.of(&row, &Tile::Pinned(terminal(1)));
        tilings.remove(&row);
        ids.sync(&tilings, Some(&row), &[]);
        tilings.insert(row.clone(), tiling_of(&[terminal(1)]));
        ids.sync(&tilings, Some(&row), &[]);
        let after = ids.of(&row, &Tile::Pinned(terminal(1)));
        assert!(after.is_some(), "the tile pinned again is numbered");
        assert_ne!(after, before, "a number is never used twice");
    }

    #[test]
    fn a_rows_home_tile_keeps_its_number_without_a_tiling() {
        let (row, other) = (commit("a"), commit("b"));
        let tilings = HashMap::new();
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        let home = ids.of(&row, &Tile::Home);
        assert!(
            home.is_some(),
            "a row with no tiling still shows its home tile"
        );
        ids.sync(&tilings, Some(&row), &[]);
        assert_eq!(
            ids.of(&row, &Tile::Home),
            home,
            "it keeps its number while the row stays selected"
        );
        ids.sync(&tilings, Some(&other), &[]);
        assert_eq!(
            ids.of(&row, &Tile::Home),
            home,
            "it keeps its number while another row is selected"
        );
    }

    #[test]
    fn a_listed_terminals_home_tile_is_numbered_without_being_selected() {
        let (listed, selected) = (terminal(10), commit("a"));
        let mut ids = TileIds::default();
        ids.sync(
            &HashMap::new(),
            Some(&selected),
            std::slice::from_ref(&listed),
        );
        assert!(
            ids.of(&listed, &Tile::Home).is_some(),
            "a terminal has its tile from the moment it opens"
        );
    }

    #[test]
    fn a_closed_terminals_home_tile_is_forgotten() {
        let (listed, selected) = (terminal(10), commit("a"));
        let tilings = HashMap::new();
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&selected), std::slice::from_ref(&listed));
        let home = ids.of(&listed, &Tile::Home).unwrap();
        ids.sync(&tilings, Some(&selected), &[]);
        assert_eq!(ids.find(home), None, "the tile goes with its terminal");
    }

    #[test]
    fn a_terminal_living_in_a_tile_has_no_home_tile() {
        let row = commit("a");
        let tilings = HashMap::from([(row.clone(), tiling_of(&[terminal(1)]))]);
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        assert!(
            ids.of(&row, &Tile::Pinned(terminal(1))).is_some(),
            "it has the tile it lives in"
        );
        assert_eq!(
            ids.of(&terminal(1), &Tile::Home),
            None,
            "the navigator doesn't list it, so it has no layout of its own"
        );
    }

    #[test]
    fn a_tile_closed_while_its_row_is_away_is_forgotten() {
        let (row, other) = (commit("a"), commit("b"));
        let mut tilings = HashMap::from([(row.clone(), tiling_of(&[terminal(1)]))]);
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        let home = ids.of(&row, &Tile::Home);
        tilings.remove(&row);
        ids.sync(&tilings, Some(&other), &[]);
        assert_eq!(
            ids.of(&row, &Tile::Pinned(terminal(1))),
            None,
            "the pinned tile closed with the tiling"
        );
        assert_eq!(
            ids.of(&row, &Tile::Home),
            home,
            "the row's home tile is still there"
        );
    }

    #[test]
    fn a_rows_tiles_keep_their_numbers_while_another_row_is_selected() {
        let (row, other) = (terminal(10), terminal(11));
        let tilings = HashMap::from([(row.clone(), tiling_of(&[terminal(1)]))]);
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        let home = ids.of(&row, &Tile::Home);
        let first = ids.of(&row, &Tile::Pinned(terminal(1)));
        ids.sync(&tilings, Some(&other), &[]);
        ids.sync(&tilings, Some(&row), &[]);
        assert_eq!(
            (
                ids.of(&row, &Tile::Home),
                ids.of(&row, &Tile::Pinned(terminal(1)))
            ),
            (home, first),
            "a tiling's tiles stay open while another row shows"
        );
    }

    #[test]
    fn a_terminal_taking_the_home_tiles_place_keeps_its_number() {
        let row = terminal(10);
        let heir = terminal(1);
        let mut tiling = tiling_of(&[heir.clone(), terminal(2)]);
        let mut tilings = HashMap::from([(row.clone(), tiling.clone())]);
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        let (promoted, second) = (
            ids.of(&row, &Tile::Pinned(heir.clone())),
            ids.of(&row, &Tile::Pinned(terminal(2))),
        );
        tiling.promote(&heir);
        tilings.remove(&row);
        tilings.insert(heir.clone(), tiling);
        ids.promote(&row, &heir);
        ids.sync(&tilings, Some(&heir), &[]);
        assert_eq!(
            ids.of(&heir, &Tile::Home),
            promoted,
            "the terminal in the home tile's place is the tile it was"
        );
        assert_eq!(
            ids.of(&heir, &Tile::Pinned(terminal(2))),
            second,
            "the tile beside it goes with the tiling"
        );
    }

    #[test]
    fn a_tile_is_found_by_its_number_while_another_row_is_selected() {
        let (row, other) = (terminal(10), terminal(11));
        let tilings = HashMap::from([(row.clone(), tiling_of(&[terminal(1)]))]);
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        let first = ids.of(&row, &Tile::Pinned(terminal(1))).unwrap();
        ids.sync(&tilings, Some(&other), &[]);
        assert_eq!(
            ids.find(first),
            Some((terminal(10), Tile::Pinned(terminal(1)))),
            "a tile out of sight is still there to reach"
        );
    }

    #[test]
    fn a_rekeyed_row_keeps_its_tiles_numbers() {
        let (row, to) = (terminal(10), terminal(20));
        let mut tilings = HashMap::from([(row.clone(), tiling_of(&[terminal(1)]))]);
        let mut ids = TileIds::default();
        ids.sync(&tilings, Some(&row), &[]);
        let (home, first) = (
            ids.of(&row, &Tile::Home),
            ids.of(&row, &Tile::Pinned(terminal(1))),
        );
        let tiling = tilings.remove(&row).unwrap();
        tilings.insert(to.clone(), tiling);
        ids.rekey_row(&row, &to);
        ids.sync(&tilings, Some(&to), &[]);
        assert_eq!(
            (
                ids.of(&to, &Tile::Home),
                ids.of(&to, &Tile::Pinned(terminal(1)))
            ),
            (home, first),
            "the tiles go by the row's new key with their numbers"
        );
    }
}
