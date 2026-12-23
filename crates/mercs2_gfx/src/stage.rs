//! The running movie: a tree of clips, each a timeline over a depth-sorted display list.
//!
//! A timeline object's depth is the tag's less [`TIMELINE_DEPTH`], so everything a script attaches at
//! depth 0 and up sits above the timeline, as `getDepth` reports in Flash.
//! A backward goto replays the frames up to its target to learn what should be on stage, and keeps an
//! object that is still wanted at the same depth with the same character, so a clip's own state
//! survives, as `GFxSprite`'s goto does.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use mercs2_formats::gfx_def::{Character, Control, Cxform, EditText, Fill, Line, Matrix, MovieDef, Place, Record, Shape, Timeline};

use crate::tess::{tessellate, tessellate_faded, tessellate_morph, tessellate_morph_faded, Part};

/// Whether the exe takes a draw for faded, and strokes its lines as translucent ones (`0x809080`): an alpha multiplier
/// under `[0xBEB53C]`, or a blend mode above 2.
fn is_faded(cxform: &Cxform, blend: u8) -> bool {
    cxform.mul[3] < f32::from_bits(0x3F7F_3B64) || blend > 2
}
use crate::text::{FontLib, ImageSub};

pub type ClipId = usize;

/// What a timeline depth is offset by.
pub const TIMELINE_DEPTH: i32 = 16384;

fn tag_depth(depth: u16) -> i32 {
    depth as i32 - TIMELINE_DEPTH
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Clip(ClipId),
    Shape,
    Morph,
    Text(String),
}

/// One object in a display list.
#[derive(Clone, Debug, PartialEq)]
pub struct Child {
    pub character: u16,
    pub matrix: Matrix,
    pub cxform: Cxform,
    pub ratio: u16,
    pub name: Option<String>,
    pub clip_depth: u16,
    pub blend: u8,
    pub visible: bool,
    /// Script has moved it, so the timeline leaves its transform alone.
    pub scripted: bool,
    /// Placed by a timeline, so a goto may take it away.
    pub timeline: bool,
    /// A text field's own box once a script sized it (`_width`, `_height`, `autoSize`), twips
    /// `[xmin, xmax, ymin, ymax]`; else its definition's.
    pub bounds: Option<[i32; 4]>,
    /// A text field's `setImageSubstitutions` images, in the order they went in.
    pub image_subs: Vec<ImageSub>,
    pub node: Node,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    /// The sprite character; `None` for a level's root.
    pub character: Option<u16>,
    /// The level whose movie defines it (`_level0`, `_level1`, …).
    pub level: u16,
    pub parent: Option<ClipId>,
    /// Zero-based current frame.
    pub frame: u16,
    pub playing: bool,
    pub children: BTreeMap<i32, Child>,
    /// Made by `createEmptyMovieClip`: no timeline.
    pub empty: bool,
    /// What the drawing API put in it, drawn under its children.
    pub drawing: Option<Drawing>,
}

/// A clip's drawing (`lineStyle`, `moveTo`, `lineTo`, `beginFill`, `endFill`) as shape records in the clip's twips, so
/// the shape tessellator draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct Drawing {
    pub shape: Shape,
    /// The pen, twips.
    pub pen: (i32, i32),
    /// Where the open fill began, while one is open.
    pub fill_start: Option<(i32, i32)>,
}

impl Default for Drawing {
    fn default() -> Self {
        Drawing { shape: Shape { bounds: [0; 4], fills: Vec::new(), lines: Vec::new(), records: Vec::new() }, pen: (0, 0), fill_start: None }
    }
}

impl Drawing {
    fn style(&mut self, move_to: Option<(i32, i32)>, fill1: Option<u32>, line: Option<u32>) {
        self.shape.records.push(Record::Style { move_to, fill0: None, fill1, line, styles: None });
    }

    /// `lineStyle`: a new line style from here on; `None` draws no line.
    pub fn line_style(&mut self, line: Option<Line>) {
        let index = line.map_or(0, |l| {
            self.shape.lines.push(l);
            self.shape.lines.len() as u32
        });
        self.style(None, None, Some(index));
    }

    /// `moveTo`, twips.
    pub fn move_to(&mut self, at: (i32, i32)) {
        self.pen = at;
        self.style(Some(at), None, None);
    }

    /// `lineTo`, twips.
    pub fn line_to(&mut self, to: (i32, i32)) {
        self.shape.records.push(Record::Line { dx: to.0 - self.pen.0, dy: to.1 - self.pen.1 });
        self.pen = to;
    }

    /// `beginFill`: an open fill is closed first; the new one starts at the pen.
    pub fn begin_fill(&mut self, fill: Fill) {
        self.end_fill();
        self.shape.fills.push(fill);
        let index = self.shape.fills.len() as u32;
        self.style(Some(self.pen), Some(index), None);
        self.fill_start = Some(self.pen);
    }

    /// `endFill`: the open fill is closed back to where it began.
    pub fn end_fill(&mut self) {
        let Some(start) = self.fill_start.take() else { return };
        if self.pen != start {
            self.line_to(start);
        }
        self.style(None, Some(0), None);
    }
}

/// A script to run: the clip it belongs to and its bytecode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub clip: ClipId,
    pub code: Vec<u8>,
}

/// One entry of the draw list, flat and back to front.
#[derive(Clone, Debug)]
pub enum Item {
    Draw(Draw),
    /// What follows up to [`Item::MaskEnd`] writes the mask rather than color.
    MaskBegin,
    MaskEnd,
    /// The mask stops applying; its draws repeat here so a stencil can be taken back down.
    MaskPop(Vec<Draw>),
}

#[derive(Clone, Debug)]
pub struct Draw {
    pub parts: Arc<Vec<Part>>,
    /// Twips to stage pixels.
    pub matrix: Matrix,
    pub cxform: Cxform,
    pub blend: u8,
}

/// A movie loaded into a level: its definition, its root clip and the fonts it textured.
struct Level {
    def: Rc<MovieDef>,
    root: ClipId,
    local_fonts: HashMap<u16, Rc<FontLib>>,
}

/// The movies of one player: `_level0` is the movie it was made with ([`Self::def`], [`Self::root`]);
/// `loadMovie` puts others in higher levels, which share its clip ids and draw above it.
pub struct Movie {
    pub def: Rc<MovieDef>,
    clips: Vec<Option<Clip>>,
    /// The path each destroyed clip and text field had: what a value that still refers to it holds, as the exe's
    /// character handle keeps its `NamePath` (`+0xC`) after the character's destructor `0x77D520` clears its pointer
    /// (`0x77D540`).
    gone_clips: HashMap<ClipId, String>,
    gone_fields: HashMap<(ClipId, i32), String>,
    pub root: ClipId,
    pub actions: VecDeque<Action>,
    levels: BTreeMap<u16, Level>,
    meshes: HashMap<(u16, u16, u16, bool), Arc<Vec<Part>>>,
    /// What `gfxfontlib.swf` resolves to: retail's `FUN_0060e9c0` picks the language's font movie.
    pub font_lib: Option<Rc<FontLib>>,
    /// The string table `[0x…]` keys read from.
    pub strings: Option<Rc<HashMap<u32, String>>>,
    /// A field wanted a font nothing supplied.
    pub fontless: bool,
}

/// Twips to pixels, the root transform.
const STAGE: Matrix = Matrix { a: 0.05, b: 0.0, c: 0.0, d: 0.05, tx: 0.0, ty: 0.0 };

impl Movie {
    pub fn new(def: Rc<MovieDef>) -> Result<Movie, String> {
        let mut movie = Movie {
            def: def.clone(),
            clips: Vec::new(),
            gone_clips: HashMap::new(),
            gone_fields: HashMap::new(),
            root: 0,
            actions: VecDeque::new(),
            levels: BTreeMap::new(),
            meshes: HashMap::new(),
            font_lib: None,
            strings: None,
            fontless: false,
        };
        movie.root = movie.load(0, def)?;
        Ok(movie)
    }

    /// Put `def` in `level`, in place of the movie there, and place its first frame. The new root's id.
    pub fn load(&mut self, level: u16, def: Rc<MovieDef>) -> Result<ClipId, String> {
        self.unload(level)?;
        let local_fonts = FontLib::all_in(&def)?.into_iter().map(|(id, font)| (id, Rc::new(font))).collect();
        let root = self.clips.len();
        self.clips.push(Some(Clip { character: None, level, parent: None, frame: 0, playing: true, children: BTreeMap::new(), empty: false, drawing: None }));
        self.levels.insert(level, Level { def, root, local_fonts });
        self.meshes.retain(|(l, ..), _| *l != level);
        self.apply_frame(root, 0, true)?;
        Ok(root)
    }

    /// Take the movie in `level` away with everything it placed.
    pub fn unload(&mut self, level: u16) -> Result<(), String> {
        if let Some(old) = self.levels.remove(&level) {
            self.destroy(old.root, format!("_level{level}"))?;
        }
        Ok(())
    }

    /// The root clip of `level`, when a movie is loaded there.
    pub fn level_root(&self, level: u16) -> Option<ClipId> {
        self.levels.get(&level).map(|l| l.root)
    }

    /// The loaded levels, lowest first.
    pub fn level_numbers(&self) -> Vec<u16> {
        self.levels.keys().copied().collect()
    }

    /// The definition of the movie loaded in `level`.
    pub fn level_def(&self, level: u16) -> Option<Rc<MovieDef>> {
        self.levels.get(&level).map(|l| l.def.clone())
    }

    /// The level `clip` belongs to.
    pub fn level_of(&self, clip: ClipId) -> Result<u16, String> {
        Ok(self.clip(clip)?.level)
    }

    /// The root of the level `clip` belongs to: its `_root`.
    pub fn root_of(&self, clip: ClipId) -> Result<ClipId, String> {
        let level = self.level_of(clip)?;
        self.level_root(level).ok_or_else(|| format!("level {level} of clip {clip} is not loaded"))
    }

    /// The definition whose characters `clip` places.
    pub fn def_of(&self, clip: ClipId) -> Result<Rc<MovieDef>, String> {
        let level = self.level_of(clip)?;
        self.level_def(level).ok_or_else(|| format!("level {level} of clip {clip} is not loaded"))
    }

    pub fn clip(&self, id: ClipId) -> Result<&Clip, String> {
        self.clips.get(id).and_then(Option::as_ref).ok_or_else(|| format!("clip {id} is gone"))
    }

    pub fn clip_mut(&mut self, id: ClipId) -> Result<&mut Clip, String> {
        self.clips.get_mut(id).and_then(Option::as_mut).ok_or_else(|| format!("clip {id} is gone"))
    }

    pub fn exists(&self, id: ClipId) -> bool {
        self.clips.get(id).is_some_and(Option::is_some)
    }

    /// The timeline of `clip`, held through the definition so the clip can change while it is read.
    fn timeline(&self, clip: ClipId) -> Result<Rc<MovieDef>, String> {
        self.def_of(clip)
    }

    /// The timeline of a clip; an empty clip's has no frames.
    fn line_of<'a>(def: &'a MovieDef, clip: &Clip) -> Result<&'a Timeline, String> {
        static NONE: std::sync::OnceLock<Timeline> = std::sync::OnceLock::new();
        if clip.empty {
            return Ok(NONE.get_or_init(Timeline::default));
        }
        Self::line(def, clip.character)
    }

    fn line<'a>(def: &'a MovieDef, character: Option<u16>) -> Result<&'a Timeline, String> {
        match character {
            None => Ok(&def.timeline),
            Some(id) => match def.characters.get(&id) {
                Some(Character::Sprite(line)) => Ok(line),
                _ => Err(format!("character {id} is not a sprite")),
            },
        }
    }

    /// The frames of a clip's timeline.
    pub fn frame_count(&self, clip: ClipId) -> Result<u16, String> {
        let def = self.def_of(clip)?;
        Ok(Self::line_of(&def, self.clip(clip)?)?.frames.len() as u16)
    }

    pub fn label(&self, clip: ClipId, label: &str) -> Result<Option<u16>, String> {
        let def = self.def_of(clip)?;
        let line = Self::line_of(&def, self.clip(clip)?)?;
        // Frame labels are case insensitive in AVM1.
        Ok(line.labels.iter().find(|(name, _)| name.eq_ignore_ascii_case(label)).map(|(_, f)| *f))
    }

    fn new_child(&mut self, parent: ClipId, depth: i32, place: &Place, character: u16) -> Result<(), String> {
        let def = self.def_of(parent)?;
        let level = self.level_of(parent)?;
        let node = match def.characters.get(&character) {
            Some(Character::Shape(_)) => Node::Shape,
            Some(Character::Morph(_)) => Node::Morph,
            Some(Character::Sprite(_)) => {
                let id = self.clips.len();
                self.clips.push(Some(Clip {
                    character: Some(character),
                    level,
                    parent: Some(parent),
                    frame: 0,
                    playing: true,
                    children: BTreeMap::new(),
                    empty: false,
                    drawing: None,
                }));
                self.apply_frame(id, 0, true)?;
                Node::Clip(id)
            }
            Some(Character::EditText(t)) => Node::Text(t.text.clone()),
            Some(other) => return Err(format!("character {character} cannot be placed: {other:?}")),
            None => return Err(format!("no character {character}")),
        };
        self.remove(parent, depth)?;
        let child = Child {
            character,
            matrix: place.matrix.unwrap_or(Matrix::IDENTITY),
            cxform: place.cxform.unwrap_or(Cxform::IDENTITY),
            ratio: place.ratio.unwrap_or(0),
            name: place.name.clone(),
            clip_depth: place.clip_depth.unwrap_or(0),
            blend: place.blend_mode.unwrap_or(0),
            visible: true,
            scripted: false,
            timeline: true,
            bounds: None,
            image_subs: Vec::new(),
            node,
        };
        self.clip_mut(parent)?.children.insert(depth, child);
        Ok(())
    }

    /// The child of `clip` called `name`.
    pub fn find_child(&self, clip: ClipId, name: &str) -> Result<Option<(i32, &Child)>, String> {
        Ok(self.clip(clip)?.children.iter().find(|(_, c)| c.name.as_deref() == Some(name)).map(|(d, c)| (*d, c)))
    }

    /// `attachMovie`: a new child of an exported symbol.
    pub fn attach(&mut self, parent: ClipId, symbol: &str, name: &str, depth: i32) -> Result<Option<ClipId>, String> {
        let Some(character) = self.def_of(parent)?.exports.get(symbol).copied() else { return Ok(None) };
        self.script_child(parent, character, name, depth, Matrix::IDENTITY, Cxform::IDENTITY)
    }

    /// A child placed by script rather than by a timeline.
    pub fn script_child(
        &mut self,
        parent: ClipId,
        character: u16,
        name: &str,
        depth: i32,
        matrix: Matrix,
        cxform: Cxform,
    ) -> Result<Option<ClipId>, String> {
        let place = Place { character: Some(character), matrix: Some(matrix), cxform: Some(cxform), name: Some(name.to_string()), ..Place::default() };
        self.new_child(parent, depth, &place, character)?;
        let child = self.clip_mut(parent)?.children.get_mut(&depth).ok_or("the new child is missing")?;
        child.timeline = false;
        Ok(match child.node {
            Node::Clip(id) => Some(id),
            _ => None,
        })
    }

    /// `createEmptyMovieClip`: a clip with no timeline at `depth` of `parent`, in place of what was there.
    pub fn empty_child(&mut self, parent: ClipId, name: &str, depth: i32) -> Result<ClipId, String> {
        let level = self.level_of(parent)?;
        self.remove(parent, depth)?;
        let id = self.clips.len();
        self.clips.push(Some(Clip { character: None, level, parent: Some(parent), frame: 0, playing: false, children: BTreeMap::new(), empty: true, drawing: None }));
        let child = Child {
            character: 0,
            matrix: Matrix::IDENTITY,
            cxform: Cxform::IDENTITY,
            ratio: 0,
            name: Some(name.to_string()),
            clip_depth: 0,
            blend: 0,
            visible: true,
            scripted: false,
            timeline: false,
            bounds: None,
            image_subs: Vec::new(),
            node: Node::Clip(id),
        };
        self.clip_mut(parent)?.children.insert(depth, child);
        Ok(id)
    }

    /// The clip's depth and place in its parent.
    pub fn child_of(&self, clip: ClipId) -> Result<Option<(ClipId, i32)>, String> {
        let Some(parent) = self.clip(clip)?.parent else { return Ok(None) };
        let found = self.clip(parent)?.children.iter().find(|(_, c)| c.node == Node::Clip(clip)).map(|(d, _)| (parent, *d));
        Ok(found)
    }

    /// The path of a clip on stage: `_level<N>` for a root, else its parent's path, a dot and its instance name.
    pub fn path_of(&self, clip: ClipId) -> Result<String, String> {
        match self.child_of(clip)? {
            None => Ok(format!("_level{}", self.level_of(clip)?)),
            Some((parent, depth)) => {
                let name = self.clip(parent)?.children[&depth].name.clone().unwrap_or_default();
                Ok(format!("{}.{name}", self.path_of(parent)?))
            }
        }
    }

    /// The path a destroyed clip had when it went.
    pub fn gone_clip_path(&self, clip: ClipId) -> Option<&str> {
        self.gone_clips.get(&clip).map(String::as_str)
    }

    /// The path the text field last removed from `depth` of `parent` had when it went.
    pub fn gone_field_path(&self, parent: ClipId, depth: i32) -> Option<&str> {
        self.gone_fields.get(&(parent, depth)).map(String::as_str)
    }

    /// Take the object at `depth` off a display list, with everything under it.
    pub fn remove(&mut self, parent: ClipId, depth: i32) -> Result<(), String> {
        if !self.clip(parent)?.children.contains_key(&depth) {
            return Ok(());
        }
        let parent_path = self.path_of(parent)?;
        if let Some(child) = self.clip_mut(parent)?.children.remove(&depth) {
            let path = format!("{parent_path}.{}", child.name.unwrap_or_default());
            match child.node {
                Node::Clip(id) => self.destroy(id, path)?,
                Node::Text(_) => {
                    self.gone_fields.insert((parent, depth), path);
                }
                Node::Shape | Node::Morph => {}
            }
        }
        Ok(())
    }

    /// Destroy the clip whose path was `path`, with everything under it.
    fn destroy(&mut self, id: ClipId, path: String) -> Result<(), String> {
        let clip = self.clips.get_mut(id).and_then(Option::take).ok_or_else(|| format!("clip {id} is gone"))?;
        for (depth, child) in clip.children {
            let inner = format!("{path}.{}", child.name.unwrap_or_default());
            match child.node {
                Node::Clip(clip) => self.destroy(clip, inner)?,
                Node::Text(_) => {
                    self.gone_fields.insert((id, depth), inner);
                }
                Node::Shape | Node::Morph => {}
            }
        }
        self.gone_clips.insert(id, path);
        Ok(())
    }

    fn update_child(&mut self, parent: ClipId, depth: i32, place: &Place) -> Result<(), String> {
        let Some(child) = self.clip_mut(parent)?.children.get_mut(&depth) else {
            return Err(format!("a move at empty depth {depth}"));
        };
        if !child.scripted {
            if let Some(m) = place.matrix {
                child.matrix = m;
            }
            if let Some(c) = place.cxform {
                child.cxform = c;
            }
        }
        if let Some(r) = place.ratio {
            child.ratio = r;
        }
        if let Some(n) = &place.name {
            child.name = Some(n.clone());
        }
        if let Some(c) = place.clip_depth {
            child.clip_depth = c;
        }
        if let Some(b) = place.blend_mode {
            child.blend = b;
        }
        Ok(())
    }

    fn place(&mut self, clip: ClipId, place: &Place) -> Result<(), String> {
        let depth = tag_depth(place.depth);
        let same = self.clip(clip)?.children.get(&depth).map(|c| c.character);
        match place.character {
            // A place of the character already there is a move, keeping its state.
            Some(character) if !place.is_move || same != Some(character) => self.new_child(clip, depth, place, character),
            _ => self.update_child(clip, depth, place),
        }
    }

    fn apply_frame(&mut self, clip: ClipId, frame: u16, actions: bool) -> Result<(), String> {
        let def = self.timeline(clip)?;
        let line = Self::line_of(&def, self.clip(clip)?)?;
        let Some(tags) = line.frames.get(frame as usize) else { return Ok(()) };
        for tag in tags {
            match tag {
                Control::Place(place) => self.place(clip, place)?,
                Control::Remove { depth } => self.remove(clip, tag_depth(*depth))?,
                Control::Action(code) if actions => self.actions.push_back(Action { clip, code: code.clone() }),
                Control::Action(_) => {}
            }
        }
        Ok(())
    }

    /// Move a clip's playhead to a zero-based frame.
    pub fn goto(&mut self, clip: ClipId, frame: u16) -> Result<(), String> {
        let last = self.frame_count(clip)?.saturating_sub(1);
        let target = frame.min(last);
        let current = self.clip(clip)?.frame;
        if target == current {
            return Ok(());
        }
        if target > current {
            for f in current + 1..=target {
                self.apply_frame(clip, f, f == target)?;
            }
        } else {
            self.rewind(clip, target)?;
        }
        self.clip_mut(clip)?.frame = target;
        Ok(())
    }

    /// Build what frame `target` shows by replaying from the first frame, then make the list match.
    fn rewind(&mut self, clip: ClipId, target: u16) -> Result<(), String> {
        let def = self.def_of(clip)?;
        let line = Self::line_of(&def, self.clip(clip)?)?;
        let mut wanted: BTreeMap<i32, Place> = BTreeMap::new();
        // An empty clip has no frame to go to.
        let Some(frames) = line.frames.get(..=target as usize) else { return Ok(()) };
        for tags in frames {
            for tag in tags {
                match tag {
                    Control::Place(p) => {
                        let depth = tag_depth(p.depth);
                        match wanted.get_mut(&depth) {
                            Some(have) if p.is_move && (p.character.is_none() || p.character == have.character) => {
                                have.matrix = p.matrix.or(have.matrix);
                                have.cxform = p.cxform.or(have.cxform);
                                have.ratio = p.ratio.or(have.ratio);
                                have.name = p.name.clone().or(have.name.take());
                                have.clip_depth = p.clip_depth.or(have.clip_depth);
                                have.blend_mode = p.blend_mode.or(have.blend_mode);
                            }
                            _ => {
                                wanted.insert(depth, p.clone());
                            }
                        }
                    }
                    Control::Remove { depth } => {
                        wanted.remove(&tag_depth(*depth));
                    }
                    Control::Action(_) => {}
                }
            }
        }
        let gone: Vec<i32> = self
            .clip(clip)?
            .children
            .iter()
            .filter(|(depth, c)| c.timeline && wanted.get(depth).and_then(|p| p.character) != Some(c.character))
            .map(|(depth, _)| *depth)
            .collect();
        for depth in gone {
            self.remove(clip, depth)?;
        }
        for (depth, place) in &wanted {
            if self.clip(clip)?.children.contains_key(depth) {
                // The whole state at the target, so a field the tags leave unset goes back to its default.
                let state = Place {
                    matrix: Some(place.matrix.unwrap_or(Matrix::IDENTITY)),
                    cxform: Some(place.cxform.unwrap_or(Cxform::IDENTITY)),
                    ratio: Some(place.ratio.unwrap_or(0)),
                    ..place.clone()
                };
                self.update_child(clip, *depth, &state)?;
            } else {
                let character = place.character.ok_or_else(|| format!("nothing placed at depth {depth}"))?;
                self.new_child(clip, *depth, place, character)?;
            }
        }
        let tags = &line.frames[target as usize];
        for tag in tags {
            if let Control::Action(code) = tag {
                self.actions.push_back(Action { clip, code: code.clone() });
            }
        }
        Ok(())
    }

    fn step(&mut self, clip: ClipId) -> Result<(), String> {
        let existing: Vec<ClipId> = self
            .clip(clip)?
            .children
            .values()
            .filter_map(|c| match c.node {
                Node::Clip(id) => Some(id),
                _ => None,
            })
            .collect();
        if self.clip(clip)?.playing {
            let frames = self.frame_count(clip)?;
            let current = self.clip(clip)?.frame;
            if frames > 1 {
                if current + 1 < frames {
                    self.goto(clip, current + 1)?;
                } else {
                    self.goto(clip, 0)?;
                }
            }
        }
        for id in existing {
            if self.exists(id) {
                self.step(id)?;
            }
        }
        Ok(())
    }

    /// One frame of every level, lowest first.
    pub fn advance(&mut self) -> Result<(), String> {
        self.advance_except(&[])
    }

    /// One frame of every level but those in `held`: a movie loaded this frame shows its first frame
    /// before it moves on, as a new clip does.
    pub fn advance_except(&mut self, held: &[u16]) -> Result<(), String> {
        for level in self.level_numbers() {
            if held.contains(&level) {
                continue;
            }
            if let Some(root) = self.level_root(level) {
                self.step(root)?;
            }
        }
        Ok(())
    }

    /// A shape's or a morph's mesh. A faded draw has its own, whose lines paint no place twice; both are kept.
    fn parts(&mut self, level: u16, character: u16, ratio: u16, faded: bool) -> Result<Arc<Vec<Part>>, String> {
        let def = self.level_def(level).ok_or_else(|| format!("level {level} is not loaded"))?;
        let key = match def.characters.get(&character) {
            Some(Character::Morph(_)) => (level, character, ratio, faded),
            _ => (level, character, 0, faded),
        };
        if let Some(parts) = self.meshes.get(&key) {
            return Ok(parts.clone());
        }
        let parts = Arc::new(match def.characters.get(&character) {
            Some(Character::Shape(s)) => {
                if faded { tessellate_faded(s) } else { tessellate(s) }.map_err(|e| format!("shape {character}: {e}"))?
            }
            Some(Character::Morph(m)) => {
                if faded { tessellate_morph_faded(m, ratio) } else { tessellate_morph(m, ratio) }
                    .map_err(|e| format!("morph {character}: {e}"))?
            }
            other => return Err(format!("character {character} has no shape: {other:?}")),
        });
        self.meshes.insert(key, parts.clone());
        Ok(parts)
    }

    /// Draw `child`, an object in `parent`'s list.
    fn draw_child(&mut self, parent: ClipId, child: &Child, matrix: Matrix, cxform: Cxform, blend: u8, out: &mut Vec<Item>) -> Result<(), String> {
        if !child.visible {
            return Ok(());
        }
        let matrix = matrix.then(&child.matrix);
        let cxform = cxform.then(&child.cxform);
        // A clip's blend mode reaches what it holds; 0 normal, 1 normal and 2 layer keep the one in force
        // (retail's push, `0x004AF70D`, only switches for a mode above 2).
        let blend = if child.blend > 2 { child.blend } else { blend };
        match &child.node {
            Node::Shape | Node::Morph => {
                let parts = self.parts(self.level_of(parent)?, child.character, child.ratio, is_faded(&cxform, blend))?;
                out.push(Item::Draw(Draw { parts, matrix, cxform, blend }));
            }
            Node::Clip(id) => self.draw_clip(*id, matrix, cxform, blend, out)?,
            Node::Text(text) => {
                let parts = self.text_parts(parent, child, text)?;
                if !parts.is_empty() {
                    out.push(Item::Draw(Draw { parts: Arc::new(parts), matrix, cxform, blend }));
                }
            }
        }
        Ok(())
    }

    /// The font a field in `parent` draws with: its own when its movie textured it, else the library.
    pub fn font_of(&self, parent: ClipId, field: &EditText) -> Result<Option<Rc<FontLib>>, String> {
        let level = self.level_of(parent)?;
        let local = self.levels.get(&level).and_then(|l| field.font.and_then(|id| l.local_fonts.get(&id)));
        if let Some(local) = local {
            return Ok(Some(local.clone()));
        }
        Ok(self.font_lib.clone())
    }

    /// The definition of the text field `child` placed in `parent`, with the box a script gave it.
    pub fn edit_text(&self, parent: ClipId, child: &Child) -> Result<EditText, String> {
        let def = self.def_of(parent)?;
        let Some(Character::EditText(field)) = def.characters.get(&child.character) else {
            return Err(format!("character {} is not a text field", child.character));
        };
        let mut field = field.clone();
        if let Some(bounds) = child.bounds {
            field.bounds = bounds;
        }
        Ok(field)
    }

    fn text_parts(&mut self, parent: ClipId, child: &Child, text: &str) -> Result<Vec<Part>, String> {
        let field = self.edit_text(parent, child)?;
        let Some(font) = self.font_of(parent, &field)? else {
            self.fontless = true;
            return Ok(Vec::new());
        };
        let shown = match &self.strings {
            Some(strings) => crate::text::translate(text, &|key| strings.get(&key).cloned()),
            None => text.to_string(),
        };
        Ok(crate::text::layout(&field, &shown, &font, &child.image_subs))
    }

    fn draw_clip(&mut self, clip: ClipId, matrix: Matrix, cxform: Cxform, blend: u8, out: &mut Vec<Item>) -> Result<(), String> {
        if let Some(drawing) = &self.clip(clip)?.drawing {
            let shape = &drawing.shape;
            let parts = if is_faded(&cxform, blend) { tessellate_faded(shape) } else { tessellate(shape) }
                .map_err(|e| format!("the drawing of clip {clip}: {e}"))?;
            if !parts.is_empty() {
                out.push(Item::Draw(Draw { parts: Arc::new(parts), matrix, cxform, blend }));
            }
        }
        let children: Vec<(i32, Child)> = self.clip(clip)?.children.iter().map(|(d, c)| (*d, c.clone())).collect();
        // Masks in force: the depth each ends at and its draws, to take back down.
        let mut masks: Vec<(i32, Vec<Draw>)> = Vec::new();
        for (depth, child) in &children {
            // The display list asks for visibility before anything else (`0x007E0460`), so an invisible
            // mask raises no stencil and what it would have masked draws unmasked.
            if !child.visible {
                continue;
            }
            while masks.last().is_some_and(|(end, _)| depth > end) {
                let (_, draws) = masks.pop().expect("checked");
                out.push(Item::MaskPop(draws));
            }
            if child.clip_depth != 0 {
                let mut mask = Vec::new();
                self.draw_child(clip, child, matrix, cxform, blend, &mut mask)?;
                let draws: Vec<Draw> = mask
                    .into_iter()
                    .filter_map(|item| match item {
                        Item::Draw(d) => Some(d),
                        _ => None,
                    })
                    .collect();
                out.push(Item::MaskBegin);
                out.extend(draws.iter().cloned().map(Item::Draw));
                out.push(Item::MaskEnd);
                masks.push((tag_depth(child.clip_depth), draws));
            } else {
                self.draw_child(clip, child, matrix, cxform, blend, out)?;
            }
        }
        while let Some((_, draws)) = masks.pop() {
            out.push(Item::MaskPop(draws));
        }
        Ok(())
    }

    /// What a clip draws in its own space, in twips.
    pub fn draw_of(&mut self, clip: ClipId) -> Result<Vec<Item>, String> {
        let mut out = Vec::new();
        self.draw_clip(clip, Matrix::IDENTITY, Cxform::IDENTITY, 0, &mut out)?;
        Ok(out)
    }

    /// `_level0`'s frame as a flat draw list, back to front, in stage pixels.
    pub fn draw(&mut self) -> Result<Vec<Item>, String> {
        let mut out = Vec::new();
        self.draw_clip(self.root, STAGE, Cxform::IDENTITY, 0, &mut out)?;
        Ok(out)
    }

    /// The frame of the movie in `level`, as [`Self::draw`]; empty when nothing is loaded there.
    pub fn draw_level(&mut self, level: u16) -> Result<Vec<Item>, String> {
        let Some(root) = self.level_root(level) else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        self.draw_clip(root, STAGE, Cxform::IDENTITY, 0, &mut out)?;
        Ok(out)
    }

    /// `clip` alone, where it stands on stage: its parents' transforms, colour and blend reach it, and
    /// nothing else draws, the masks over it included. Nothing at all when it or a parent is hidden.
    pub fn draw_only(&mut self, clip: ClipId) -> Result<Vec<Item>, String> {
        let mut chain = Vec::new();
        let mut at = clip;
        while let Some(slot) = self.child_of(at)? {
            chain.push(slot);
            at = slot.0;
        }
        chain.reverse();
        let Some((&(parent, depth), above)) = chain.split_last() else { return self.draw_level(self.level_of(clip)?) };
        let (mut matrix, mut cxform, mut blend) = (STAGE, Cxform::IDENTITY, 0u8);
        for &(p, d) in above {
            let c = &self.clip(p)?.children[&d];
            if !c.visible {
                return Ok(Vec::new());
            }
            matrix = matrix.then(&c.matrix);
            cxform = cxform.then(&c.cxform);
            if c.blend > 2 {
                blend = c.blend;
            }
        }
        let child = self.clip(parent)?.children[&depth].clone();
        let mut out = Vec::new();
        self.draw_child(parent, &child, matrix, cxform, blend, &mut out)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_formats::gfx_def::{Fill, Record, Shape};

    fn square() -> Character {
        Character::Shape(Shape {
            bounds: [0, 100, 0, 100],
            fills: vec![Fill::Solid([1, 2, 3, 255])],
            lines: Vec::new(),
            records: vec![
                Record::Style { move_to: Some((0, 0)), fill0: None, fill1: Some(1), line: None, styles: None },
                Record::Line { dx: 100, dy: 0 },
                Record::Line { dx: 0, dy: 100 },
                Record::Line { dx: -100, dy: 0 },
                Record::Line { dx: 0, dy: -100 },
            ],
        })
    }

    fn put(depth: u16, character: u16) -> Control {
        Control::Place(Place { depth, character: Some(character), ..Place::default() })
    }

    fn slide(depth: u16, x: f32) -> Control {
        Control::Place(Place {
            depth,
            is_move: true,
            matrix: Some(Matrix { tx: x, ..Matrix::IDENTITY }),
            ..Place::default()
        })
    }

    fn movie(frames: Vec<Vec<Control>>) -> Movie {
        let mut def = MovieDef::default();
        def.characters.insert(1, square());
        def.characters.insert(
            2,
            Character::Sprite(Timeline {
                declared_frames: 3,
                frames: vec![vec![put(1, 1)], vec![], vec![Control::Remove { depth: 1 }]],
                labels: BTreeMap::new(),
            }),
        );
        def.timeline.labels.insert("Later".into(), 1);
        def.timeline.frames = frames;
        Movie::new(Rc::new(def)).expect("movie")
    }

    fn draws(m: &mut Movie) -> usize {
        m.draw().expect("draw").iter().filter(|i| matches!(i, Item::Draw(_))).count()
    }

    /// An empty clip has no timeline, steps without one and draws what the drawing API put in it: a stroke and a fill.
    #[test]
    fn an_empty_clip_draws_its_drawing() {
        let mut m = movie(vec![vec![]]);
        let root = m.root;
        let line = m.empty_child(root, "myLine_mc", 2).expect("empty clip");
        m.advance().expect("an empty clip steps");
        assert_eq!(m.frame_count(line).expect("frames"), 0);
        assert_eq!(draws(&mut m), 0, "nothing drawn yet");
        let d = m.clip_mut(line).expect("clip").drawing.get_or_insert_with(Drawing::default);
        d.line_style(Some(Line { width: 100, color: [235, 235, 235, 191], start_cap: 0, end_cap: 0, join: 0, miter: 1.0, fill: None, no_close: false }));
        d.move_to((0, 0));
        d.line_to((2000, 1000));
        assert_eq!(draws(&mut m), 1);
        let d = m.clip_mut(line).expect("clip").drawing.as_mut().expect("drawing");
        d.begin_fill(Fill::Solid([1, 2, 3, 255]));
        d.line_to((2000, 0));
        d.end_fill();
        let items = m.draw().expect("draw");
        let Some(Item::Draw(draw)) = items.first() else { panic!("no draw") };
        assert!(draw.parts.len() >= 2, "the stroke and the fill: {:?}", draw.parts.len());
    }

    #[test]
    fn a_move_keeps_a_placed_object_and_changes_its_transform() {
        let mut m = movie(vec![vec![put(1, 1)], vec![slide(1, 40.0)]]);
        m.advance().expect("advance");
        assert_eq!(m.clip(m.root).expect("root").children[&(1 - TIMELINE_DEPTH)].matrix.tx, 40.0);
    }

    #[test]
    fn a_timeline_loops_to_its_first_frame() {
        let mut m = movie(vec![vec![put(1, 1)], vec![slide(1, 40.0)]]);
        m.advance().expect("advance");
        m.advance().expect("advance");
        let root = m.clip(m.root).expect("root");
        assert_eq!(root.frame, 0);
        assert_eq!(root.children[&(1 - TIMELINE_DEPTH)].matrix.tx, 0.0);
    }

    #[test]
    fn a_rewind_takes_off_what_the_later_frame_added() {
        let mut m = movie(vec![vec![put(1, 1)], vec![put(2, 1)], vec![]]);
        m.goto(m.root, 1).expect("goto");
        assert_eq!(draws(&mut m), 2);
        m.goto(m.root, 0).expect("goto");
        assert_eq!(draws(&mut m), 1);
    }

    #[test]
    fn a_rewind_keeps_a_clip_that_is_still_wanted() {
        let mut m = movie(vec![vec![put(1, 2)], vec![], vec![]]);
        let id = match m.clip(m.root).expect("root").children[&(1 - TIMELINE_DEPTH)].node {
            Node::Clip(id) => id,
            _ => panic!("a clip"),
        };
        m.goto(id, 1).expect("goto");
        m.goto(m.root, 2).expect("goto");
        m.goto(m.root, 0).expect("goto");
        assert_eq!(m.clip(id).expect("kept").frame, 1);
    }

    #[test]
    fn removing_a_clip_removes_its_children() {
        let mut m = movie(vec![vec![put(1, 2)], vec![Control::Remove { depth: 1 }]]);
        let id = match m.clip(m.root).expect("root").children[&(1 - TIMELINE_DEPTH)].node {
            Node::Clip(id) => id,
            _ => panic!("a clip"),
        };
        m.goto(m.root, 1).expect("goto");
        assert!(!m.exists(id));
    }

    #[test]
    fn a_new_clip_waits_a_frame_before_it_advances() {
        let mut m = movie(vec![vec![], vec![put(1, 2)]]);
        m.advance().expect("advance");
        let id = match m.clip(m.root).expect("root").children[&(1 - TIMELINE_DEPTH)].node {
            Node::Clip(id) => id,
            _ => panic!("a clip"),
        };
        assert_eq!(m.clip(id).expect("clip").frame, 0);
        m.clip_mut(m.root).expect("root").playing = false;
        m.advance().expect("advance");
        assert_eq!(m.clip(id).expect("clip").frame, 1);
    }

    #[test]
    fn a_script_moved_object_ignores_the_timeline() {
        let mut m = movie(vec![vec![put(1, 1)], vec![slide(1, 40.0)]]);
        let depth = 1 - TIMELINE_DEPTH;
        m.clip_mut(m.root).expect("root").children.get_mut(&depth).expect("child").scripted = true;
        m.advance().expect("advance");
        assert_eq!(m.clip(m.root).expect("root").children[&depth].matrix.tx, 0.0);
    }

    #[test]
    fn a_mask_wraps_the_depths_it_covers() {
        let mask = Control::Place(Place { depth: 1, character: Some(1), clip_depth: Some(2), ..Place::default() });
        let mut m = movie(vec![vec![mask, put(2, 1), put(3, 1)]]);
        let kinds: Vec<&str> = m
            .draw()
            .expect("draw")
            .iter()
            .map(|i| match i {
                Item::Draw(_) => "draw",
                Item::MaskBegin => "begin",
                Item::MaskEnd => "end",
                Item::MaskPop(_) => "pop",
            })
            .collect();
        assert_eq!(kinds, ["begin", "draw", "end", "draw", "pop", "draw"]);
    }

    #[test]
    fn a_clips_blend_mode_reaches_what_it_holds() {
        let place = Control::Place(Place { depth: 1, character: Some(2), blend_mode: Some(3), ..Place::default() });
        let mut m = movie(vec![vec![place]]);
        let items = m.draw().expect("draw");
        let Item::Draw(d) = &items[0] else { panic!("a draw") };
        assert_eq!(d.blend, 3);
    }

    #[test]
    fn a_layer_clip_keeps_no_mode_of_its_own() {
        let place = Control::Place(Place { depth: 1, character: Some(2), blend_mode: Some(2), ..Place::default() });
        let mut m = movie(vec![vec![place]]);
        let items = m.draw().expect("draw");
        let Item::Draw(d) = &items[0] else { panic!("a draw") };
        assert_eq!(d.blend, 0);
    }

    /// An opaque line of two 100 by 20 bars that cross: drawn plainly the crossing is painted twice, as the exe's
    /// triangles lie; drawn faded it is painted once. Each way's mesh is built once.
    #[test]
    fn a_faded_draw_paints_no_place_of_a_line_twice_and_both_meshes_are_kept() {
        let line = Line { width: 20, color: [9, 9, 9, 255], start_cap: 1, end_cap: 1, join: 1, miter: 3.0, fill: None, no_close: false };
        let shape = Character::Shape(Shape {
            bounds: [0, 100, 0, 100],
            fills: Vec::new(),
            lines: vec![line],
            records: vec![
                Record::Style { move_to: Some((0, 50)), fill0: None, fill1: None, line: Some(1), styles: None },
                Record::Line { dx: 100, dy: 0 },
                Record::Style { move_to: Some((50, 0)), fill0: None, fill1: None, line: None, styles: None },
                Record::Line { dx: 0, dy: 100 },
            ],
        });
        let placed = |alpha: f32, blend_mode| {
            let cxform = Cxform { mul: [1.0, 1.0, 1.0, alpha], add: [0.0; 4] };
            Control::Place(Place { depth: 1, character: Some(3), cxform: Some(cxform), blend_mode, ..Place::default() })
        };
        let mut def = MovieDef::default();
        def.characters.insert(3, shape);
        def.timeline.frames = vec![vec![placed(1.0, None)]];
        let mut m = Movie::new(Rc::new(def)).expect("movie");
        let mut mesh = |place: Control| {
            let Control::Place(place) = place else { unreachable!() };
            let root = m.root;
            let child = m.clip_mut(root).expect("root").children.get_mut(&(1 - TIMELINE_DEPTH)).expect("child");
            child.cxform = place.cxform.expect("cxform");
            child.blend = place.blend_mode.unwrap_or(0);
            let items = m.draw().expect("draw");
            let Item::Draw(draw) = &items[0] else { panic!("a draw") };
            draw.parts.clone()
        };
        // Every triangle's area added up: what lies on itself counts each time.
        let painted = |parts: &[Part]| -> f32 {
            parts[0]
                .indices
                .chunks(3)
                .map(|t| {
                    let [a, b, c] = [t[0], t[1], t[2]].map(|i| parts[0].vertices[i as usize]);
                    ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() / 2.0
                })
                .sum()
        };
        let plain = mesh(placed(1.0, None));
        let faded = mesh(placed(0.5, None));
        assert!((painted(&plain) - 4_000.0).abs() < 1.0, "the two bars as they lie: {}", painted(&plain));
        assert!((painted(&faded) - 3_600.0).abs() < 1.0, "the crossing once: {}", painted(&faded));
        assert!(Arc::ptr_eq(&faded, &mesh(placed(0.5, None))), "the faded mesh is kept");
        assert!(Arc::ptr_eq(&faded, &mesh(placed(0.25, None))), "every fade shares it");
        assert!(Arc::ptr_eq(&faded, &mesh(placed(1.0, Some(3)))), "a blend mode above 2 fades");
        assert!(Arc::ptr_eq(&plain, &mesh(placed(1.0, None))), "the plain mesh is kept");
        assert!(Arc::ptr_eq(&plain, &mesh(placed(0.998, Some(2)))), "the exe's limit is under 1");
    }

    #[test]
    fn labels_ignore_case() {
        let m = movie(vec![vec![], vec![]]);
        assert_eq!(m.label(m.root, "later").expect("label"), Some(1));
    }

    #[test]
    fn a_nested_transform_reaches_stage_pixels() {
        let mut m = movie(vec![vec![Control::Place(Place {
            depth: 1,
            character: Some(1),
            matrix: Some(Matrix { tx: 200.0, ..Matrix::IDENTITY }),
            ..Place::default()
        })]]);
        let items = m.draw().expect("draw");
        let Item::Draw(d) = &items[0] else { panic!("a draw") };
        assert_eq!(d.matrix.apply(0.0, 0.0), [10.0, 0.0]);
    }
}
