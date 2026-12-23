//! ActionScript 2: the AVM1 bytecode the movies carry.
//!
//! The opcode set is the one the retail movies use, as `GASActionBuffer::Execute` (`FUN_0076ab40`) reads
//! it. An opcode the exe has no handler for is skipped, as there; one the exe handles and this module does
//! not stops the script with an error, so a movie never runs on with part of its logic missing.
//! Identifiers are case sensitive (every movie is SWF 8).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use mercs2_formats::gfx_def::{Matrix, MovieDef};

use crate::stage::{Child, ClipId, Item, Movie, Node};

pub type Text = Rc<str>;

#[derive(Clone)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Str(Text),
    Object(Obj),
    Clip(ClipId),
    /// A text field or other non-clip child: its parent and depth.
    Field(ClipId, i32),
}

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Undefined => write!(f, "undefined"),
            Value::Null => write!(f, "null"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Number(n) => write!(f, "{n}"),
            Value::Str(s) => write!(f, "{s:?}"),
            Value::Object(_) => write!(f, "[object]"),
            Value::Clip(id) => write!(f, "[clip {id}]"),
            Value::Field(id, d) => write!(f, "[field {id}:{d}]"),
        }
    }
}

pub type Native = fn(&mut Player, &Value, &[Value]) -> Result<Value, String>;

/// A function written in ActionScript.
pub struct ScriptFn {
    code: Rc<Vec<u8>>,
    body: std::ops::Range<usize>,
    pool: Rc<Vec<Text>>,
    params: Vec<(u8, Text)>,
    /// `DefineFunction2` flags; `None` for a plain `DefineFunction`.
    flags: Option<u16>,
    registers: u8,
    /// The enclosing activations, innermost last.
    scope: Vec<Obj>,
    clip: ClipId,
}

pub enum Kind {
    Plain,
    Array(Vec<Value>),
    Script(Rc<ScriptFn>),
    Native(Native),
    /// Milliseconds since the epoch.
    Date(f64),
    /// A `flash.display.BitmapData`: the level whose movie exported it and the image character it
    /// holds (retail keeps the resource at `GASBitmapData +0x30`, `FUN_007b5990`).
    Bitmap(u16, u16),
}

pub struct ObjectData {
    pub props: HashMap<Text, Value>,
    /// Keys in the order they were first set, for `for … in`.
    pub order: Vec<Text>,
    pub proto: Option<Obj>,
    pub kind: Kind,
}

#[derive(Clone)]
pub struct Obj(pub Rc<RefCell<ObjectData>>);

impl Obj {
    pub fn new(proto: Option<Obj>, kind: Kind) -> Obj {
        Obj(Rc::new(RefCell::new(ObjectData { props: HashMap::new(), order: Vec::new(), proto, kind })))
    }

    pub fn set(&self, key: &str, value: Value) {
        let mut data = self.0.borrow_mut();
        let key: Text = key.into();
        if data.props.insert(key.clone(), value).is_none() {
            data.order.push(key);
        }
    }

    fn own(&self, key: &str) -> Option<Value> {
        self.0.borrow().props.get(key).cloned()
    }

    /// `key` here or up the prototype chain.
    pub fn get(&self, key: &str) -> Option<Value> {
        let mut at = Some(self.clone());
        while let Some(o) = at {
            if let Some(v) = o.own(key) {
                return Some(v);
            }
            at = o.0.borrow().proto.clone();
        }
        None
    }

    fn delete(&self, key: &str) -> bool {
        let mut data = self.0.borrow_mut();
        let had = data.props.remove(key).is_some();
        data.order.retain(|k| &**k != key);
        had
    }

    fn same(&self, other: &Obj) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// The number a display property is set to, or `None` when the set leaves it as it was, as GFx's
/// `SetStandardMember` (`FUN_0077e0b0`) decides: `undefined` and NaN (`FUN_00760410`) change nothing;
/// an infinity (`FUN_00760480` −, `FUN_00760450` +) puts `_x`/`_y` at 0, is ignored by
/// `_xscale`/`_yscale`, and on `_width`/`_height` −∞ is ignored and +∞ makes 0. Other properties take
/// the number as it is.
fn display_number(name: &str, value: &Value) -> Option<f64> {
    if matches!(value, Value::Undefined) {
        return None;
    }
    let n = to_number(value);
    if n.is_nan() {
        return None;
    }
    if n.is_infinite() {
        return match name {
            "_x" | "_y" => Some(0.0),
            "_xscale" | "_yscale" => None,
            "_width" | "_height" if n > 0.0 => Some(0.0),
            "_width" | "_height" => None,
            _ => Some(n),
        };
    }
    Some(n)
}

pub fn to_number(v: &Value) -> f64 {
    match v {
        Value::Undefined | Value::Null => f64::NAN,
        Value::Bool(b) => *b as i32 as f64,
        Value::Number(n) => *n,
        Value::Str(s) => {
            let t = s.trim();
            if t.is_empty() {
                return f64::NAN;
            }
            match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                Some(hex) => i64::from_str_radix(hex, 16).map_or(f64::NAN, |n| n as f64),
                None => t.parse().unwrap_or(f64::NAN),
            }
        }
        _ => f64::NAN,
    }
}

pub fn to_bool(v: &Value) -> bool {
    match v {
        Value::Undefined | Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => *n != 0.0 && !n.is_nan(),
        Value::Str(s) => !s.is_empty(),
        _ => true,
    }
}

fn number_text(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else if n == n.trunc() && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// A clip's display properties, in `GetProperty` index order.
const PROPERTIES: [&str; 22] = [
    "_x", "_y", "_xscale", "_yscale", "_currentframe", "_totalframes", "_alpha", "_visible", "_width", "_height",
    "_rotation", "_target", "_framesloaded", "_name", "_droptarget", "_url", "_highquality", "_focusrect",
    "_soundbuftime", "_quality", "_xmouse", "_ymouse",
];

/// The opcodes `GASActionBuffer::Execute` (`0x76AB40`) has no handler for: it steps over them without a log line and
/// runs on. Below `0x80` they are the entries of the table at `0x76F370` that point at `0x76DBB6` and everything above
/// `0x69`; from `0x80` up, `0x80`, the entries of the byte table at `0x76F584` that select `0x76F245`, and
/// everything above `0x9F`.
fn no_handler(op: u8) -> bool {
    matches!(
        op,
        0x01..=0x03 | 0x08 | 0x09 | 0x16 | 0x19..=0x1B | 0x1E | 0x1F | 0x2D..=0x2F | 0x38 | 0x39 | 0x56..=0x5F
            | 0x6A..=0x80 | 0x82 | 0x84..=0x86 | 0x89 | 0x90..=0x93 | 0x95 | 0x97 | 0x98 | 0x9C | 0xA0..=0xFF
    )
}

fn int32(n: f64) -> i32 {
    if n.is_finite() {
        n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
    } else {
        0
    }
}

/// A timer `setInterval` made.
struct Interval {
    id: u32,
    func: Value,
    this: Value,
    args: Vec<Value>,
    period: f64,
    due: f64,
}

/// One running function or frame script.
struct Activation {
    code: Rc<Vec<u8>>,
    pc: usize,
    end: usize,
    pool: Rc<Vec<Text>>,
    registers: Vec<Value>,
    /// Scope objects, outermost first; the last holds this call's locals.
    scope: Vec<Obj>,
    /// `true` when the last scope is a function's locals and not the clip's own variables.
    function: bool,
    this: Value,
    clip: ClipId,
}

const MAX_CALL_DEPTH: u32 = 256;
const MAX_ACTIONS: u64 = 20_000_000;

/// The frames a late `Advance` may catch up: the Flash widget's update passes 2 (`0x0061B6C3`).
const FRAME_CATCH_UP: u32 = 2;

pub struct Player {
    pub movie: Movie,
    pub global: Obj,
    object_proto: Obj,
    function_proto: Obj,
    array_proto: Obj,
    string_proto: Obj,
    clip_proto: Obj,
    field_proto: Obj,
    date_proto: Obj,
    clip_vars: HashMap<ClipId, Obj>,
    field_vars: HashMap<(ClipId, i32), Obj>,
    intervals: Vec<Interval>,
    next_interval: u32,
    /// Milliseconds of movie time.
    pub now: f64,
    /// Seconds toward the next frame (`GFxMovieRoot+0xD0`).
    frame_clock: f32,
    pub fscommands: Vec<(String, String)>,
    /// The host's FSCommand handler, run inside the `getURL` action that sends one.
    pub fscommand_hook: Option<FsCommandHook>,
    pub traces: Vec<String>,
    /// Methods scripts called that do not exist here, for the gate to report.
    pub missing: BTreeSet<String>,
    /// Methods scripts called on `undefined`, a target that did not resolve. Retail runs these as
    /// no-ops too, so they are listed apart from [`Self::missing`]: an unbuilt global such as
    /// `flash.display.BitmapData` shows up here, and so does a clip a host has not filled in.
    pub on_undefined: BTreeSet<String>,
    /// What the library writes to the movie's log, as retail's GFx does through `FUN_00773750`.
    pub log: Vec<String>,
    /// Names scripts read that nothing defined — no local, clip variable, child, display property or
    /// global — by where they were looked for (`_level0.menu_mc.sTitle`, or the path as written), and
    /// how often. What a host feeds a movie and has not: its reads come back `undefined`.
    pub unresolved: BTreeMap<String, u32>,
    /// Keys held, by Flash key code.
    pub keys: BTreeSet<u32>,
    last_key: u32,
    last_ascii: u32,
    /// Listeners of `Key`, `Stage` and `Mouse`, the objects to send `onKeyDown` and the like.
    key_listeners: Vec<Value>,
    stage_listeners: Vec<Value>,
    mouse_listeners: Vec<Value>,
    /// The pointer, in stage pixels.
    pub mouse: [f32; 2],
    /// The button clip under the pointer, and the one the button went down on.
    hover: Option<ClipId>,
    pressed: Option<ClipId>,
    depth: u32,
    budget: u64,
    random: u64,
    /// `loadMovie` requests waiting for the next advance: the level and the url, empty to unload.
    loads: Vec<(u16, String)>,
    /// The objects whose `toString` is running, outermost first: the guard of `0x771880`.
    stringing: Vec<Obj>,
    /// The level of the clip whose script is running, whose definition the natives read.
    pub level_now: u16,
}

/// A host's file opener: the movie definition a `loadMovie` url names.
pub type MovieOpener<'a> = &'a mut dyn FnMut(&str) -> Result<Rc<MovieDef>, String>;

/// The level a `loadMovie` target names: `_level<N>`.
fn level_target(target: &str) -> Option<u16> {
    target.strip_prefix("_level")?.parse().ok()
}

/// A text field on stage ([`Player::text_fields`]).
#[derive(Clone, Debug, PartialEq)]
pub struct FieldInfo {
    pub parent: ClipId,
    pub depth: i32,
    /// `_level0.menu_mc.title_txt`; a field with no instance name is `<depth N>`.
    pub path: String,
    /// What it holds now, string keys untranslated.
    pub text: String,
    /// What the movie's definition gives it.
    pub initial: String,
    /// The variable its definition binds it to, empty for none.
    pub variable: String,
}

/// A host's FSCommand handler: given the command and its argument, it answers with the movie
/// functions to call now (dotted paths from the root) and their arguments.
pub type FsCommandHook = Rc<dyn Fn(&str, &str) -> Result<Vec<(String, Vec<Value>)>, String>>;

/// The broadcasters a script registers listeners with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listeners {
    Key,
    Stage,
    Mouse,
}

impl Player {
    pub fn new(movie: Movie) -> Result<Player, String> {
        let object_proto = Obj::new(None, Kind::Plain);
        let mk = || Obj::new(Some(object_proto.clone()), Kind::Plain);
        let function_proto = mk();
        let array_proto = mk();
        let string_proto = mk();
        let clip_proto = mk();
        let field_proto = mk();
        let date_proto = mk();
        let global = mk();
        let mut player = Player {
            movie,
            global,
            object_proto,
            function_proto,
            array_proto,
            string_proto,
            clip_proto,
            field_proto,
            date_proto,
            clip_vars: HashMap::new(),
            field_vars: HashMap::new(),
            intervals: Vec::new(),
            next_interval: 1,
            now: 0.0,
            frame_clock: 0.0,
            fscommands: Vec::new(),
            fscommand_hook: None,
            traces: Vec::new(),
            missing: BTreeSet::new(),
            on_undefined: BTreeSet::new(),
            log: Vec::new(),
            unresolved: BTreeMap::new(),
            keys: BTreeSet::new(),
            last_key: 0,
            last_ascii: 0,
            key_listeners: Vec::new(),
            stage_listeners: Vec::new(),
            mouse_listeners: Vec::new(),
            mouse: [0.0; 2],
            hover: None,
            pressed: None,
            depth: 0,
            budget: MAX_ACTIONS,
            random: 0x2545_F491_4F6C_DD1D,
            loads: Vec::new(),
            stringing: Vec::new(),
            level_now: 0,
        };
        crate::builtins::install(&mut player);
        crate::natives::install(&mut player);
        player.install_conversions();
        player.run_queued()?;
        // The load event of the clips the first frame placed, after that frame's scripts have run: a
        // handler the scripts assigned (the round map's `onLoad` hides its tether ring) is sent.
        for clip in player.all_clips()? {
            player.clip_event(clip, "onLoad")?;
            player.run_queued()?;
        }
        Ok(player)
    }

    pub fn new_object(&self) -> Obj {
        Obj::new(Some(self.object_proto.clone()), Kind::Plain)
    }

    pub fn new_array(&self, items: Vec<Value>) -> Value {
        Value::Object(Obj::new(Some(self.array_proto.clone()), Kind::Array(items)))
    }

    pub fn native(&self, f: Native) -> Value {
        Value::Object(Obj::new(Some(self.function_proto.clone()), Kind::Native(f)))
    }

    pub fn protos(&self) -> [&Obj; 7] {
        [&self.object_proto, &self.function_proto, &self.array_proto, &self.string_proto, &self.clip_proto, &self.field_proto, &self.date_proto]
    }

    pub fn date_object(&self, ms: f64) -> Value {
        Value::Object(Obj::new(Some(self.date_proto.clone()), Kind::Date(ms)))
    }

    /// A pseudo random number below `limit`, for the `Random` opcode and `Math.random`.
    pub fn random_below(&mut self, limit: u32) -> u32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        if limit == 0 {
            0
        } else {
            (self.random % limit as u64) as u32
        }
    }

    pub fn to_text(&mut self, v: &Value) -> Result<Text, String> {
        Ok(match v {
            Value::Undefined => "undefined".into(),
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string().into(),
            Value::Number(n) => number_text(*n).into(),
            Value::Str(s) => s.clone(),
            // `0x760D95`: a character with no interface left is its handle's path.
            Value::Field(..) if self.on_stage(v) => "[object TextField]".into(),
            Value::Clip(_) | Value::Field(..) => self.character_path(v)?.unwrap_or_default().into(),
            Value::Object(o) => self.object_string(o)?,
        })
    }

    /// `ToString` of an object or function, `0x760AC0`. A function is `[type Function]` (the context's string `+0x11C`),
    /// with no member looked up. An object's `toString` member is called and the `ToString` of its result taken, under the
    /// guard `0x771880`: an object whose `toString` is already running is `[type Object]` (`+0x120`). Without the member it
    /// is the class's own text ([`class_text`]), else `[object Object]` (`+0x124`).
    fn object_string(&mut self, o: &Obj) -> Result<Text, String> {
        if matches!(o.0.borrow().kind, Kind::Script(_) | Kind::Native(_)) {
            return Ok("[type Function]".into());
        }
        if let Some(f) = o.get("toString") {
            if self.stringing.iter().any(|running| running.same(o)) {
                return Ok("[type Object]".into());
            }
            // A `toString` that answers a new object each time passes that guard, and `0x760AC0` calls itself
            // (`0x760CCF`) with no depth test. Here the script ends.
            if self.stringing.len() >= MAX_CALL_DEPTH as usize {
                return Err("toString recursion too deep".into());
            }
            self.stringing.push(o.clone());
            let text = self.call(&f, &Value::Object(o.clone()), &[]).and_then(|r| self.to_text(&r));
            self.stringing.pop();
            return text;
        }
        Ok(match self.class_text(o)? {
            Some(text) => text,
            None => "[object Object]".into(),
        })
    }

    /// The object interface's text, slot `+4` of its vtable (`[[obj+0x10]+4]`), `None` where the class answers NULL
    /// (`0x811D30`): an array's is its items joined (`0x78DE90`), a Date's is `"Date"` (`0x7B8870`, the string at
    /// `0xBBA238`). The exe's other two overrides, Number `0x784D40` and Boolean `0x78AF80`, and its String object's
    /// `0x7AF1D0`, belong to wrapper objects this player does not make: `new String` answers a plain object here (its
    /// native answers a string, which `new` drops).
    fn class_text(&mut self, o: &Obj) -> Result<Option<Text>, String> {
        let items = match &o.0.borrow().kind {
            Kind::Array(items) => items.clone(),
            Kind::Date(_) => return Ok(Some("Date".into())),
            _ => return Ok(None),
        };
        Ok(Some(self.joined(&items)?))
    }

    /// An array's items as `0x78C060` joins them with `","`: the `ToString` of each.
    fn joined(&mut self, items: &[Value]) -> Result<Text, String> {
        let mut parts = Vec::with_capacity(items.len());
        for item in items {
            parts.push(self.to_text(item)?.to_string());
        }
        Ok(parts.join(",").into())
    }

    /// The `valueOf` and `toString` members the built-in prototypes hold in the exe: `Object.prototype.valueOf`
    /// (`0x7871F0`) answers the object itself, `Array.prototype`'s `toString` and `valueOf` are one function (`0x78D830`,
    /// `0x78DA30` jumps to it), and `Date.prototype.valueOf` (`0x7B8EA0`) the time in milliseconds.
    fn install_conversions(&mut self) {
        let value_of = self.native(|_, this, _| Ok(this.clone()));
        self.object_proto.set("valueOf", value_of);
        let join = self.native(|p, this, _| {
            let Value::Object(o) = this else { return Err("Array.toString on something else".into()) };
            // `Array.prototype` is itself an empty array in the exe.
            if o.same(&p.array_proto) {
                return Ok(Value::Str("".into()));
            }
            let items = match &o.0.borrow().kind {
                Kind::Array(items) => items.clone(),
                _ => return Err("Array.toString on something else".into()),
            };
            Ok(Value::Str(p.joined(&items)?))
        });
        self.array_proto.set("toString", join.clone());
        self.array_proto.set("valueOf", join);
        let time = self.native(|_, this, _| {
            let Value::Object(o) = this else { return Err("Date.valueOf on something else".into()) };
            match o.0.borrow().kind {
                Kind::Date(ms) => Ok(Value::Number(ms)),
                _ => Err("Date.valueOf on something else".into()),
            }
        });
        self.date_proto.set("valueOf", time);
    }

    fn clip_path(&self, clip: ClipId) -> Result<String, String> {
        self.movie.path_of(clip)
    }

    /// Whether the clip or text field a character value refers to is still on stage.
    fn on_stage(&self, v: &Value) -> bool {
        match v {
            Value::Clip(id) => self.movie.exists(*id),
            Value::Field(parent, depth) => self.movie.clip(*parent).is_ok_and(|c| c.children.contains_key(depth)),
            _ => false,
        }
    }

    /// The character a character value stands for, `0x761370`: itself while it is on stage; else whatever its path
    /// names now (the handle's pointer is null, and the handle's path is looked up again, `0x771140`); else none.
    fn resolve_character(&mut self, v: &Value) -> Result<Option<Value>, String> {
        if self.on_stage(v) {
            return Ok(Some(v.clone()));
        }
        let Some(path) = self.character_path(v)? else { return Ok(None) };
        // An unnamed instance has no path that names it.
        if path.split('.').any(str::is_empty) {
            return Ok(None);
        }
        self.target_of(self.movie.root, &path)
    }

    pub fn vars(&mut self, clip: ClipId) -> Obj {
        if let Some(o) = self.clip_vars.get(&clip) {
            return o.clone();
        }
        let o = Obj::new(Some(self.clip_proto.clone()), Kind::Plain);
        self.clip_vars.insert(clip, o.clone());
        o
    }

    /// The variables a script keeps on a text field.
    pub fn field_vars_of(&mut self, parent: ClipId, depth: i32) -> Obj {
        if let Some(o) = self.field_vars.get(&(parent, depth)) {
            return o.clone();
        }
        let o = Obj::new(Some(self.field_proto.clone()), Kind::Plain);
        self.field_vars.insert((parent, depth), o.clone());
        o
    }

    pub fn field(&self, parent: ClipId, depth: i32) -> Result<&Child, String> {
        self.movie.clip(parent)?.children.get(&depth).ok_or_else(|| format!("no object at depth {depth}"))
    }

    pub(crate) fn field_mut(&mut self, parent: ClipId, depth: i32) -> Result<&mut Child, String> {
        self.movie.clip_mut(parent)?.children.get_mut(&depth).ok_or_else(|| format!("no object at depth {depth}"))
    }

    /// The child object of the clip that holds `target` — its transform lives in the parent's list.
    fn child_slot(&self, target: &Value) -> Result<Option<(ClipId, i32)>, String> {
        Ok(match target {
            Value::Clip(id) => self.movie.child_of(*id)?,
            Value::Field(p, d) => Some((*p, *d)),
            _ => None,
        })
    }

    fn display_get(&mut self, target: &Value, name: &str) -> Result<Option<Value>, String> {
        let slot = self.child_slot(target)?;
        let child = match slot {
            Some((p, d)) => Some(self.field(p, d)?.clone()),
            None => None,
        };
        let matrix = child.as_ref().map_or(Matrix::IDENTITY, |c| c.matrix);
        let scale = |a: f32, b: f32| ((a * a + b * b).sqrt() * 100.0) as f64;
        Ok(Some(match name {
            "_x" => Value::Number(matrix.tx as f64 / 20.0),
            "_y" => Value::Number(matrix.ty as f64 / 20.0),
            "_xscale" => Value::Number(scale(matrix.a, matrix.b)),
            "_yscale" => Value::Number(scale(matrix.c, matrix.d)),
            "_rotation" => Value::Number((matrix.b as f64).atan2(matrix.a as f64).to_degrees()),
            "_alpha" => Value::Number(child.as_ref().map_or(100.0, |c| c.cxform.mul[3] as f64 * 100.0)),
            "_visible" => Value::Bool(child.as_ref().is_none_or(|c| c.visible)),
            "_name" => Value::Str(child.and_then(|c| c.name).unwrap_or_default().into()),
            "_width" | "_height" => {
                let bounds = self.bounds(target)?;
                let wide = name == "_width";
                let [xmin, xmax, ymin, ymax] = bounds;
                let (lo, hi) = if wide { (xmin, xmax) } else { (ymin, ymax) };
                Value::Number(((hi - lo).max(0.0)) as f64 / 20.0)
            }
            "_parent" => match slot {
                Some((p, _)) => Value::Clip(p),
                None => Value::Undefined,
            },
            "_root" => match target {
                Value::Clip(id) => Value::Clip(self.movie.root_of(*id)?),
                Value::Field(p, _) => Value::Clip(self.movie.root_of(*p)?),
                _ => Value::Clip(self.movie.root),
            },
            "_global" => Value::Object(self.global.clone()),
            n if level_target(n).is_some() => self.level_value(n),
            "_xmouse" | "_ymouse" => {
                // `GFxASCharacter::GetStandardMember` `0x77F1E0` (cases at `0x77F747` and `0x77F7BA`): the mouse in twips
                // through `TransformByInverse` of the character's world matrix, the component times `[0xB98748]` = 0.05f32.
                let at = self.global_matrix(target)?.transform_by_inverse(self.mouse[0] * 20.0, self.mouse[1] * 20.0);
                Value::Number((at[(name == "_ymouse") as usize] * 0.05f32) as f64)
            }
            "_currentframe" | "_totalframes" | "_framesloaded" => {
                let Value::Clip(id) = target else { return Ok(None) };
                match name {
                    "_currentframe" => Value::Number(self.movie.clip(*id)?.frame as f64 + 1.0),
                    _ => Value::Number(self.movie.frame_count(*id)? as f64),
                }
            }
            "_target" => {
                let Value::Clip(id) = target else { return Ok(None) };
                let path = self.clip_path(*id)?;
                Value::Str(path.trim_start_matches("_level0").replace('.', "/").into())
            }
            _ => return Ok(None),
        }))
    }

    fn set_display(&mut self, target: &Value, name: &str, value: &Value) -> Result<bool, String> {
        if !matches!(name, "_x" | "_y" | "_xscale" | "_yscale" | "_rotation" | "_alpha" | "_visible" | "_width" | "_height" | "_name") {
            return Ok(false);
        }
        let number = match name {
            "_visible" | "_name" => 0.0,
            _ => match display_number(name, value) {
                Some(n) => n,
                None => return Ok(true),
            },
        };
        let Some((parent, depth)) = self.child_slot(target)? else { return Ok(true) };
        // A text field's size is its box: the text keeps its scale, the box's right or bottom edge moves.
        if (name == "_width" || name == "_height") && matches!(target, Value::Field(..)) {
            let child = self.field(parent, depth)?.clone();
            let mut box_ = self.movie.edit_text(parent, &child)?.bounds;
            let m = child.matrix;
            let (scale, lo, hi) = if name == "_width" { ((m.a * m.a + m.b * m.b).sqrt(), 0, 1) } else { ((m.c * m.c + m.d * m.d).sqrt(), 2, 3) };
            if scale > 0.0 {
                box_[hi] = box_[lo] + (number as f32 * 20.0 / scale).round() as i32;
            }
            self.field_mut(parent, depth)?.bounds = Some(box_);
            return Ok(true);
        }
        if name == "_width" || name == "_height" {
            let [xmin, xmax, ymin, ymax] = self.bounds(target)?;
            let (span, wide) = if name == "_width" { (xmax - xmin, true) } else { (ymax - ymin, false) };
            let child = self.field_mut(parent, depth)?;
            let m = &mut child.matrix;
            if span > 0.0 {
                let k = number as f32 * 20.0 / span;
                if wide {
                    m.a *= k;
                    m.b *= k;
                } else {
                    m.c *= k;
                    m.d *= k;
                }
            }
            child.scripted = true;
            return Ok(true);
        }
        if name == "_name" {
            let text = self.to_text(value)?.to_string();
            self.field_mut(parent, depth)?.name = Some(text);
            return Ok(true);
        }
        let child = self.field_mut(parent, depth)?;
        let m = &mut child.matrix;
        match name {
            "_x" => m.tx = number as f32 * 20.0,
            "_y" => m.ty = number as f32 * 20.0,
            "_xscale" | "_yscale" => {
                let (a, b) = if name == "_xscale" { (m.a, m.b) } else { (m.c, m.d) };
                let now = (a * a + b * b).sqrt();
                let want = number as f32 / 100.0;
                let (x, y) = if now == 0.0 { (want, 0.0) } else { (a / now * want, b / now * want) };
                if name == "_xscale" {
                    m.a = x;
                    m.b = y;
                } else {
                    // A zero scale keeps its axis: `c` is the skew term, `d` the scale.
                    if now == 0.0 {
                        m.d = want;
                    } else {
                        m.c = x;
                        m.d = y;
                    }
                }
            }
            "_rotation" => {
                let sx = (m.a * m.a + m.b * m.b).sqrt();
                let sy = (m.c * m.c + m.d * m.d).sqrt();
                let (s, c) = (number as f32).to_radians().sin_cos();
                m.a = c * sx;
                m.b = s * sx;
                m.c = -s * sy;
                m.d = c * sy;
            }
            "_alpha" => child.cxform.mul[3] = number as f32 / 100.0,
            // The timeline keeps moving a clip that script only shows or hides: SUPPORT's rows (`buttonHolderN_mc`,
            // `_visible` set by `initializeButtons`/`updateCategoryList`) fade in with the root's frames 5..9.
            "_visible" => {
                child.visible = to_bool(value);
                return Ok(true);
            }
            _ => {}
        }
        child.scripted = true;
        Ok(true)
    }

    /// Bounds of an object in its parent's space, twips, `[xmin, xmax, ymin, ymax]`.
    pub fn bounds(&mut self, target: &Value) -> Result<[f32; 4], String> {
        let (matrix, items) = match target {
            Value::Clip(id) => {
                let slot = self.movie.child_of(*id)?;
                let matrix = match slot {
                    Some((p, d)) => self.field(p, d)?.matrix,
                    None => Matrix::IDENTITY,
                };
                (matrix, self.movie.draw_of(*id)?)
            }
            Value::Field(p, d) => {
                let child = self.field(*p, *d)?.clone();
                match &child.node {
                    Node::Text(_) => {
                        let bounds = self.movie.edit_text(*p, &child)?.bounds;
                        let m = child.matrix;
                        let corners = [(bounds[0], bounds[2]), (bounds[1], bounds[3])].map(|(x, y)| m.apply(x as f32, y as f32));
                        return Ok([corners[0][0], corners[1][0], corners[0][1], corners[1][1]]);
                    }
                    _ => (child.matrix, Vec::new()),
                }
            }
            _ => return Ok([0.0; 4]),
        };
        let mut out = [f32::MAX, f32::MIN, f32::MAX, f32::MIN];
        for item in &items {
            if let Item::Draw(d) = item {
                for part in d.parts.iter() {
                    for [x, y] in &part.vertices {
                        let [px, py] = matrix.then(&d.matrix).apply(*x, *y);
                        out[0] = out[0].min(px);
                        out[1] = out[1].max(px);
                        out[2] = out[2].min(py);
                        out[3] = out[3].max(py);
                    }
                }
            }
        }
        if out[0] > out[1] {
            let (x, y) = (matrix.tx, matrix.ty);
            return Ok([x, x, y, y]);
        }
        Ok(out)
    }

    fn global_matrix(&self, target: &Value) -> Result<Matrix, String> {
        let mut out = Matrix::IDENTITY;
        let mut at = target.clone();
        while let Some((parent, depth)) = self.child_slot(&at)? {
            out = self.field(parent, depth)?.matrix.then(&out);
            at = Value::Clip(parent);
        }
        Ok(out)
    }

    fn global_to_local(&self, target: &Value) -> Result<Matrix, String> {
        self.global_matrix(target)?.inverse().ok_or_else(|| "a clip with a singular matrix".to_string())
    }

    /// A stage point in `target`'s space, in pixels.
    pub fn stage_to_local(&self, target: &Value, x: f32, y: f32) -> Result<[f32; 2], String> {
        let [lx, ly] = self.global_to_local(target)?.apply(x * 20.0, y * 20.0);
        Ok([lx / 20.0, ly / 20.0])
    }

    /// `target.name`, in the order Flash looks: display properties, named children, variables.
    pub fn get_member(&mut self, target: &Value, name: &str) -> Result<Value, String> {
        match target {
            Value::Clip(id) => {
                if let Some(v) = self.display_get(target, name)? {
                    return Ok(v);
                }
                if let Some(v) = self.vars(*id).own(name) {
                    return Ok(v);
                }
                if let Some((depth, child)) = self.movie.find_child(*id, name)? {
                    return Ok(match child.node {
                        Node::Clip(c) => Value::Clip(c),
                        _ => Value::Field(*id, depth),
                    });
                }
                Ok(self.vars(*id).get(name).unwrap_or(Value::Undefined))
            }
            Value::Field(p, d) => {
                if let Some(v) = self.display_get(target, name)? {
                    return Ok(v);
                }
                crate::builtins::field_get(self, *p, *d, name)
            }
            Value::Object(o) => {
                if name == "length" {
                    if let Kind::Array(items) = &o.0.borrow().kind {
                        return Ok(Value::Number(items.len() as f64));
                    }
                }
                if let Kind::Array(items) = &o.0.borrow().kind {
                    if let Ok(i) = name.parse::<usize>() {
                        return Ok(items.get(i).cloned().unwrap_or(Value::Undefined));
                    }
                }
                if name == "__proto__" {
                    return Ok(o.0.borrow().proto.clone().map_or(Value::Undefined, Value::Object));
                }
                Ok(o.get(name).unwrap_or(Value::Undefined))
            }
            Value::Str(s) => {
                if name == "length" {
                    return Ok(Value::Number(s.encode_utf16().count() as f64));
                }
                Ok(self.string_proto.get(name).unwrap_or(Value::Undefined))
            }
            Value::Number(_) | Value::Bool(_) => Ok(self.object_proto.get(name).unwrap_or(Value::Undefined)),
            Value::Undefined | Value::Null => Ok(Value::Undefined),
        }
    }

    pub fn set_member(&mut self, target: &Value, name: &str, value: Value) -> Result<(), String> {
        match target {
            Value::Clip(id) => {
                if !self.set_display(target, name, &value)? {
                    self.vars(*id).set(name, value);
                }
            }
            Value::Field(p, d) => {
                if !self.set_display(target, name, &value)? {
                    crate::builtins::field_set(self, *p, *d, name, value)?;
                }
            }
            Value::Object(o) => {
                if let Kind::Array(items) = &mut o.0.borrow_mut().kind {
                    if name == "length" {
                        items.resize(to_number(&value).max(0.0) as usize, Value::Undefined);
                        return Ok(());
                    }
                    if let Ok(i) = name.parse::<usize>() {
                        if i >= items.len() {
                            items.resize(i + 1, Value::Undefined);
                        }
                        items[i] = value;
                        return Ok(());
                    }
                }
                o.set(name, value);
            }
            // A property set on a primitive goes nowhere in Flash.
            _ => {}
        }
        Ok(())
    }

    /// `_level<N>`: the root of the movie in that level, `undefined` when none is loaded there.
    fn level_value(&self, name: &str) -> Value {
        match level_target(name).and_then(|n| self.movie.level_root(n)) {
            Some(root) => Value::Clip(root),
            None => Value::Undefined,
        }
    }

    /// The `_root` of a script running on `clip`: its level's root.
    fn root_for(&self, clip: ClipId) -> ClipId {
        self.movie.root_of(clip).unwrap_or(self.movie.root)
    }

    /// Resolve a `/a/b:c` or `a.b.c` path to the value it names.
    fn resolve_path(&mut self, frame: &Activation, path: &str) -> Result<Value, String> {
        if let Some(rest) = path.strip_prefix('/') {
            let mut at = Value::Clip(self.root_for(frame.clip));
            for part in rest.split(['/', ':', '.']).filter(|p| !p.is_empty()) {
                at = self.get_member(&at, part)?;
            }
            return Ok(at);
        }
        let mut parts = path.split(['.', ':', '/']);
        let first = parts.next().unwrap_or("");
        let mut at = self.lookup(frame, first)?;
        for part in parts {
            if part.is_empty() {
                continue;
            }
            at = if part == ".." {
                self.get_member(&at, "_parent")?
            } else {
                self.get_member(&at, part)?
            };
        }
        Ok(at)
    }

    /// A bare identifier through the scope chain: locals, the clip, then globals.
    fn lookup(&mut self, frame: &Activation, name: &str) -> Result<Value, String> {
        match name {
            "this" => return Ok(frame.this.clone()),
            "_global" => return Ok(Value::Object(self.global.clone())),
            "_root" => return Ok(Value::Clip(self.root_for(frame.clip))),
            n if level_target(n).is_some() => return Ok(self.level_value(n)),
            _ => {}
        }
        for scope in frame.scope.iter().rev() {
            if let Some(v) = scope.own(name) {
                return Ok(v);
            }
        }
        let clip = Value::Clip(frame.clip);
        if self.movie.exists(frame.clip) {
            let v = self.get_member(&clip, name)?;
            if !matches!(v, Value::Undefined) {
                return Ok(v);
            }
        }
        Ok(self.global.get(name).unwrap_or(Value::Undefined))
    }

    /// Whether `name` is defined anywhere [`Self::lookup`] looks, even as `undefined`: a local or a
    /// clip variable declared without a value is not a missing input.
    fn declared(&mut self, frame: &Activation, name: &str) -> bool {
        frame.scope.iter().any(|s| s.own(name).is_some())
            || (self.movie.exists(frame.clip) && self.vars(frame.clip).get(name).is_some())
            || self.global.get(name).is_some()
    }

    /// The functions the root timeline holds, in the order they were defined, each with its parameter
    /// names (none for a native): what a host's `Invoke` reaches by a bare name.
    pub fn root_functions(&mut self) -> Vec<(String, Vec<String>)> {
        let root = self.vars(self.movie.root);
        let data = root.0.borrow();
        data.order
            .iter()
            .filter_map(|k| {
                let Some(Value::Object(o)) = data.props.get(k) else { return None };
                match &o.0.borrow().kind {
                    Kind::Script(f) => Some((k.to_string(), f.params.iter().map(|(_, p)| p.to_string()).collect())),
                    Kind::Native(_) => Some((k.to_string(), Vec::new())),
                    _ => None,
                }
            })
            .collect()
    }

    /// Every text field on stage, in draw order, under clips that are visible.
    pub fn text_fields(&self) -> Result<Vec<FieldInfo>, String> {
        let mut out = Vec::new();
        self.collect_fields(self.movie.root, &mut out)?;
        Ok(out)
    }

    /// Every named clip on stage, parents before children, with its path (`_level0.menu_mc.item_mc`).
    pub fn named_clips(&self) -> Result<Vec<(ClipId, String)>, String> {
        let mut out = Vec::new();
        self.collect_clips(self.movie.root, &mut out)?;
        Ok(out)
    }

    fn collect_clips(&self, clip: ClipId, out: &mut Vec<(ClipId, String)>) -> Result<(), String> {
        for child in self.movie.clip(clip)?.children.values() {
            if let Node::Clip(c) = &child.node {
                if child.name.is_some() {
                    out.push((*c, self.clip_path(*c)?));
                }
                self.collect_clips(*c, out)?;
            }
        }
        Ok(())
    }

    fn collect_fields(&self, clip: ClipId, out: &mut Vec<FieldInfo>) -> Result<(), String> {
        let path = self.clip_path(clip)?;
        for (depth, child) in &self.movie.clip(clip)?.children {
            if !child.visible {
                continue;
            }
            match &child.node {
                Node::Clip(c) => self.collect_fields(*c, out)?,
                Node::Text(text) => {
                    let def = self.movie.edit_text(clip, child)?;
                    let name = child.name.clone().unwrap_or_else(|| format!("<depth {depth}>"));
                    out.push(FieldInfo {
                        parent: clip,
                        depth: *depth,
                        path: format!("{path}.{name}"),
                        text: text.clone(),
                        initial: def.text,
                        variable: def.variable,
                    });
                }
                Node::Shape | Node::Morph => {}
            }
        }
        Ok(())
    }

    /// Set a bare identifier where it already lives, else on the clip.
    fn assign(&mut self, frame: &Activation, name: &str, value: Value) -> Result<(), String> {
        for scope in frame.scope.iter().rev() {
            if scope.own(name).is_some() {
                scope.set(name, value);
                return Ok(());
            }
        }
        self.set_member(&Value::Clip(frame.clip), name, value)
    }

    /// Set a path: everything before the last separator names the object.
    fn assign_path(&mut self, frame: &Activation, path: &str, value: Value) -> Result<(), String> {
        match path.rfind(['.', ':', '/']) {
            Some(at) if at > 0 || path.starts_with('/') => {
                let owner = if at == 0 { Value::Clip(self.root_for(frame.clip)) } else { self.resolve_path(frame, &path[..at])? };
                self.set_member(&owner, &path[at + 1..], value)
            }
            _ => self.assign(frame, path, value),
        }
    }

    pub fn call(&mut self, func: &Value, this: &Value, args: &[Value]) -> Result<Value, String> {
        let Value::Object(o) = func else { return Ok(Value::Undefined) };
        let script = match &o.0.borrow().kind {
            Kind::Native(f) => Err(*f),
            Kind::Script(s) => Ok(s.clone()),
            _ => return Ok(Value::Undefined),
        };
        match script {
            Err(native) => native(self, this, args),
            Ok(script) => self.call_script(o, &script, this, args),
        }
    }

    fn call_script(&mut self, func: &Obj, script: &Rc<ScriptFn>, this: &Value, args: &[Value]) -> Result<Value, String> {
        if self.depth >= MAX_CALL_DEPTH {
            return Err("script recursion too deep".into());
        }
        let locals = self.new_object();
        let mut scope = script.scope.clone();
        scope.push(locals.clone());
        let this = if matches!(this, Value::Undefined) { Value::Clip(script.clip) } else { this.clone() };
        let mut frame = Activation {
            code: script.code.clone(),
            pc: script.body.start,
            end: script.body.end,
            pool: script.pool.clone(),
            registers: vec![Value::Undefined; script.registers.max(4) as usize],
            scope,
            function: true,
            this: this.clone(),
            clip: script.clip,
        };
        let arguments = self.new_array(args.to_vec());
        if let Value::Object(a) = &arguments {
            a.set("callee", Value::Object(func.clone()));
        }
        match script.flags {
            None => {
                locals.set("arguments", arguments);
                for (i, (_, name)) in script.params.iter().enumerate() {
                    locals.set(name, args.get(i).cloned().unwrap_or(Value::Undefined));
                }
            }
            Some(flags) => {
                let mut r = 1;
                let parent = self.get_member(&Value::Clip(script.clip), "_parent").unwrap_or(Value::Undefined);
                let root = Value::Clip(self.root_for(script.clip));
                let global = Value::Object(self.global.clone());
                // The register-preload order of `DefineFunction2`.
                let preload = [
                    (0x0001u16, this.clone()),
                    (0x0004, arguments.clone()),
                    (0x0010, Value::Undefined),
                    (0x0040, root),
                    (0x0080, parent),
                    (0x0100, global),
                ];
                for (bit, value) in preload {
                    if flags & bit != 0 {
                        frame.registers[r] = value;
                        r += 1;
                    }
                }
                if flags & 0x0002 == 0 {
                    locals.set("this", this.clone());
                }
                if flags & 0x0008 == 0 {
                    locals.set("arguments", arguments);
                }
                for (i, (reg, name)) in script.params.iter().enumerate() {
                    let value = args.get(i).cloned().unwrap_or(Value::Undefined);
                    if *reg == 0 {
                        locals.set(name, value);
                    } else {
                        frame.registers[*reg as usize] = value;
                    }
                }
            }
        }
        self.depth += 1;
        let result = self.run(&mut frame);
        self.depth -= 1;
        result
    }

    /// Run a frame's bytecode with `clip` as its target.
    pub fn run_action(&mut self, clip: ClipId, code: Rc<Vec<u8>>) -> Result<(), String> {
        let end = code.len();
        let mut frame = Activation {
            code,
            pc: 0,
            end,
            pool: Rc::new(Vec::new()),
            registers: vec![Value::Undefined; 4],
            scope: Vec::new(),
            function: false,
            this: Value::Clip(clip),
            clip,
        };
        self.run(&mut frame)?;
        Ok(())
    }

    /// Run the scripts the timelines queued, oldest first.
    pub fn run_queued(&mut self) -> Result<(), String> {
        while let Some(action) = self.movie.actions.pop_front() {
            if self.movie.exists(action.clip) {
                self.budget = MAX_ACTIONS;
                self.run_action(action.clip, Rc::new(action.code))?;
            }
        }
        Ok(())
    }

    fn pop(stack: &mut Vec<Value>) -> Value {
        stack.pop().unwrap_or(Value::Undefined)
    }

    /// The zero-based frame a goto target names, on `clip`.
    pub fn frame_of(&mut self, clip: ClipId, target: &Value) -> Result<Option<u16>, String> {
        Ok(match target {
            Value::Number(n) => Some((n.max(1.0) as u16).saturating_sub(1)),
            other => {
                let text = self.to_text(other)?;
                match text.parse::<f64>() {
                    Ok(n) => Some((n.max(1.0) as u16).saturating_sub(1)),
                    Err(_) => self.movie.label(clip, &text)?,
                }
            }
        })
    }

    fn call_method(&mut self, target: &Value, name: &str, args: &[Value]) -> Result<Value, String> {
        let func = self.get_member(target, name)?;
        if !matches!(func, Value::Object(_)) {
            let on = match target {
                Value::Clip(_) => "MovieClip",
                Value::Field(..) => "TextField",
                Value::Str(_) => "String",
                Value::Object(_) => "Object",
                _ => "undefined",
            };
            if on == "undefined" {
                self.on_undefined.insert(name.to_string());
            } else {
                self.missing.insert(format!("{on}.{name}"));
            }
            return Ok(Value::Undefined);
        }
        self.call(&func, target, args)
    }

    /// Make a function from its header; `at` is where its body starts. Returns it and the body's end.
    fn define_function(&mut self, frame: &Activation, body: &[u8], two: bool, at: usize) -> Result<(Value, usize), String> {
        let mut p = 0;
        let string = |p: &mut usize| -> Result<Text, String> {
            let rest = body.get(*p..).ok_or("eof in a function header")?;
            let len = rest.iter().position(|b| *b == 0).ok_or("unterminated function name")?;
            let out: Text = String::from_utf8_lossy(&rest[..len]).as_ref().into();
            *p += len + 1;
            Ok(out)
        };
        let word = |p: &mut usize| -> Result<u16, String> {
            let b = body.get(*p..*p + 2).ok_or("eof in a function header")?;
            *p += 2;
            Ok(u16::from_le_bytes([b[0], b[1]]))
        };
        let name = string(&mut p)?;
        let count = word(&mut p)?;
        let (mut registers, mut flags) = (4u8, None);
        if two {
            registers = *body.get(p).ok_or("eof in a function header")?;
            p += 1;
            flags = Some(word(&mut p)?);
        }
        let mut params = Vec::new();
        for _ in 0..count {
            let reg = if two {
                p += 1;
                body[p - 1]
            } else {
                0
            };
            params.push((reg, string(&mut p)?));
        }
        let size = word(&mut p)? as usize;
        let script = ScriptFn {
            code: frame.code.clone(),
            body: at..at + size,
            pool: frame.pool.clone(),
            params,
            flags,
            registers: registers.max(1),
            scope: frame.scope.clone(),
            clip: frame.clip,
        };
        let func = Obj::new(Some(self.function_proto.clone()), Kind::Script(Rc::new(script)));
        let proto = self.new_object();
        proto.set("constructor", Value::Object(func.clone()));
        func.set("prototype", Value::Object(proto));
        let value = Value::Object(func);
        if !name.is_empty() {
            if frame.function {
                frame.scope.last().expect("a function has locals").set(&name, value.clone());
            } else {
                self.set_member(&Value::Clip(frame.clip), &name, value.clone())?;
            }
        }
        Ok((value, at + size))
    }

    fn push_values(&mut self, frame: &Activation, body: &[u8], stack: &mut Vec<Value>) -> Result<(), String> {
        let mut p = 0;
        while p < body.len() {
            let kind = body[p];
            p += 1;
            let bytes = |n: usize, p: &mut usize| -> Result<&[u8], String> {
                let out = body.get(*p..*p + n).ok_or("eof in a Push")?;
                *p += n;
                Ok(out)
            };
            stack.push(match kind {
                0 => {
                    let rest = &body[p..];
                    let len = rest.iter().position(|b| *b == 0).ok_or("unterminated Push string")?;
                    let s: Text = String::from_utf8_lossy(&rest[..len]).as_ref().into();
                    p += len + 1;
                    Value::Str(s)
                }
                1 => {
                    let b = bytes(4, &mut p)?;
                    Value::Number(f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64)
                }
                2 => Value::Null,
                3 => Value::Undefined,
                4 => {
                    let r = bytes(1, &mut p)?[0] as usize;
                    frame.registers.get(r).cloned().unwrap_or(Value::Undefined)
                }
                5 => Value::Bool(bytes(1, &mut p)?[0] != 0),
                6 => {
                    // Doubles are stored with their two words swapped.
                    let b = bytes(8, &mut p)?;
                    Value::Number(f64::from_le_bytes([b[4], b[5], b[6], b[7], b[0], b[1], b[2], b[3]]))
                }
                7 => {
                    let b = bytes(4, &mut p)?;
                    Value::Number(i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64)
                }
                8 => {
                    let i = bytes(1, &mut p)?[0] as usize;
                    Value::Str(frame.pool.get(i).cloned().ok_or("constant pool index out of range")?)
                }
                9 => {
                    let b = bytes(2, &mut p)?;
                    let i = u16::from_le_bytes([b[0], b[1]]) as usize;
                    Value::Str(frame.pool.get(i).cloned().ok_or("constant pool index out of range")?)
                }
                other => return Err(format!("Push type {other}")),
            });
        }
        Ok(())
    }

    /// `GASValue::IsEqual`, `0x761820` (`this` = `a`, the argument = `b`; ActionScript `==`). `undefined` and `null` equal
    /// each other and nothing else. A boolean becomes its number first. A number against a number, string, boolean or
    /// character compares the two `ToNumber`s (`0x760E50`), and two NaNs are equal. A string against a number or boolean
    /// compares numbers; against a string or character it compares `ToString` (a character's is its path, so a character
    /// on the left of a string compares false: the exe reads the string's payload as a character handle). An object
    /// against a number, string or boolean is replaced by its `ToPrimitive` (`0x762090`), and the compare is made again when
    /// that is a null, boolean, number or string (`0x760290`), false otherwise: a plain object's `valueOf` answers the
    /// object, so it equals no number or string. Two objects are equal when they are the same object; two characters when
    /// their handles' path strings are the same. The exe compares two strings by node pointer (`0x761925`); its only node
    /// makers (`0x775CB0`, `0x775D80`, `0x775EC0`) look the bytes up before they make one, so that is equal text.
    fn equals(&mut self, a: &Value, b: &Value) -> Result<bool, String> {
        let nothing = |v: &Value| matches!(v, Value::Undefined | Value::Null);
        if nothing(a) || nothing(b) {
            return Ok(nothing(a) == nothing(b));
        }
        match a {
            Value::Bool(_) => self.equals(&Value::Number(to_number(a)), b),
            Value::Number(x) => match b {
                Value::Object(_) => self.equals_primitive_of(a, b, false),
                _ => {
                    let y = to_number(b);
                    Ok(if x.is_nan() { y.is_nan() } else { !y.is_nan() && *x == y })
                }
            },
            Value::Str(_) => match b {
                Value::Number(_) => self.equals(&Value::Number(to_number(a)), b),
                Value::Bool(_) => self.equals(a, &Value::Number(to_number(b))),
                Value::Object(_) => self.equals_primitive_of(a, b, false),
                Value::Str(y) => Ok(matches!(a, Value::Str(x) if x == y)),
                _ => {
                    let Some(path) = self.character_path(b)? else { return Ok(false) };
                    Ok(matches!(a, Value::Str(x) if **x == *path))
                }
            },
            Value::Object(x) => match b {
                Value::Number(_) | Value::Str(_) | Value::Bool(_) => self.equals_primitive_of(b, a, true),
                Value::Object(y) => Ok(x.same(y)),
                _ => Ok(false),
            },
            Value::Clip(_) | Value::Field(..) => match (self.character_path(a)?, self.character_path(b)?) {
                // The exe names every instance (`instance<N>`, `0x7C66F0`), so no two share a path. This player leaves
                // an unnamed one nameless: such a path is equal only to itself, the same clip or field.
                (Some(x), Some(y)) if x.split('.').any(str::is_empty) => Ok(x == y
                    && match (a, b) {
                        (Value::Clip(one), Value::Clip(other)) => one == other,
                        (Value::Field(one, at), Value::Field(other, there)) => one == other && at == there,
                        _ => false,
                    }),
                (Some(x), Some(y)) => Ok(x == y),
                _ => Ok(false),
            },
            Value::Undefined | Value::Null => Ok(false),
        }
    }

    /// The tail of `0x761820` that replaces the object `object` by its `ToPrimitive` and compares again with `other`
    /// (`object_is_left` keeps the exe's order: the object is `this` when it is the left operand).
    fn equals_primitive_of(&mut self, other: &Value, object: &Value, object_is_left: bool) -> Result<bool, String> {
        let primitive = self.primitive_of(object)?;
        if !matches!(primitive, Value::Null | Value::Bool(_) | Value::Number(_) | Value::Str(_)) {
            return Ok(false);
        }
        if object_is_left {
            self.equals(&primitive, other)
        } else {
            self.equals(other, &primitive)
        }
    }

    /// `ToPrimitive`, `0x762090`. A value that is no object, function or character is itself. Otherwise the answer is what
    /// its `valueOf` member returns when `GetMemberRaw` finds one, whatever that is (undefined when the member is no
    /// function). Without one it is a string: a character's path, else an object's class text ([`Player::class_text`]), else
    /// its `ToString` `0x760AC0` (which calls a script's `toString`). There is no recursion guard here; `0x760AC0` has one.
    ///
    /// A character that has left the stage is looked up by its path ([`Player::resolve_character`]); when that names
    /// nothing there is no member to ask for (`0x7620D6`) and the answer is the path its handle holds (`0x762162`).
    fn primitive_of(&mut self, v: &Value) -> Result<Value, String> {
        let (this, member) = match v {
            Value::Object(o) => (v.clone(), o.get("valueOf")),
            Value::Clip(_) | Value::Field(..) => match self.resolve_character(v)? {
                Some(this) => {
                    let found = self.get_member(&this, "valueOf")?;
                    // A member holding `undefined` is found all the same.
                    let held = match &this {
                        Value::Clip(id) => self.vars(*id).get("valueOf").is_some(),
                        Value::Field(parent, depth) => self.field_vars_of(*parent, *depth).get("valueOf").is_some(),
                        _ => false,
                    };
                    let member = (held || !matches!(found, Value::Undefined)).then_some(found);
                    (this, member)
                }
                None => (v.clone(), None),
            },
            _ => return Ok(v.clone()),
        };
        if let Some(f) = member {
            return self.call(&f, &this, &[]);
        }
        Ok(match v {
            Value::Object(o) => Value::Str(match self.class_text(o)? {
                Some(text) => text,
                None => self.object_string(o)?,
            }),
            _ => match self.character_path(v)? {
                Some(path) => Value::Str(path.into()),
                None => v.clone(),
            },
        })
    }

    /// The typed add `0x761640` (opcodes `0x47` and `0x50`): both sides through `ToPrimitive`, the left first; when either
    /// is then a string the two `ToString`s are joined, else the two numbers added.
    fn add(&mut self, a: &Value, b: &Value) -> Result<Value, String> {
        let a = self.primitive_of(a)?;
        let b = self.primitive_of(b)?;
        Ok(if matches!(a, Value::Str(_)) || matches!(b, Value::Str(_)) {
            let mut text = self.to_text(&a)?.to_string();
            text.push_str(&self.to_text(&b)?);
            Value::Str(text.into())
        } else {
            Value::Number(to_number(&a) + to_number(&b))
        })
    }

    /// A character's path string (its handle's `NamePath`, handle `+0xC`), `None` for a value that is not a character.
    /// One that has left the stage keeps the path it had.
    fn character_path(&mut self, v: &Value) -> Result<Option<String>, String> {
        let gone = match v {
            Value::Clip(id) if self.on_stage(v) => return Ok(Some(self.clip_path(*id)?)),
            Value::Field(parent, depth) if self.on_stage(v) => {
                let name = self.movie.clip(*parent)?.children[depth].name.clone().unwrap_or_default();
                return Ok(Some(format!("{}.{name}", self.clip_path(*parent)?)));
            }
            Value::Clip(id) => self.movie.gone_clip_path(*id),
            Value::Field(parent, depth) => self.movie.gone_field_path(*parent, *depth),
            _ => return Ok(None),
        };
        let path = gone.ok_or_else(|| format!("{v:?} was never on stage"))?;
        Ok(Some(path.to_string()))
    }

    fn strict_equals(&mut self, a: &Value, b: &Value) -> Result<bool, String> {
        Ok(match (a, b) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Undefined | Value::Null, _) | (_, Value::Undefined | Value::Null) => false,
            (Value::Number(x), Value::Number(y)) => x == y,
            (Value::Str(x), Value::Str(y)) => x == y,
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Object(x), Value::Object(y)) => x.same(y),
            (Value::Clip(x), Value::Clip(y)) => x == y,
            (Value::Field(x, c), Value::Field(y, d)) => x == y && c == d,
            _ => false,
        })
    }

    fn less(&mut self, a: &Value, b: &Value) -> Result<Value, String> {
        if let (Value::Str(x), Value::Str(y)) = (a, b) {
            return Ok(Value::Bool(x < y));
        }
        let (x, y) = (to_number(a), to_number(b));
        Ok(if x.is_nan() || y.is_nan() { Value::Undefined } else { Value::Bool(x < y) })
    }

    /// `getURL url target`: an FSCommand, or `loadMovieNum` into `_level<N>` (an empty url unloads that
    /// level). The load waits for the next [`Self::advance`], as GFx's load queue does. Any other
    /// target is not handled.
    fn get_url(&mut self, url: &str, target: &str) -> Result<bool, String> {
        if self.fscommand(url, target)? {
            return Ok(true);
        }
        let Some(level) = level_target(target) else { return Ok(false) };
        self.loads.push((level, url.to_string()));
        Ok(true)
    }

    /// Run the queued `loadMovieNum` requests: each level gets its movie, placed at its first frame with
    /// that frame's scripts run and its clips' `onLoad` sent. The levels loaded.
    fn process_loads(&mut self, open: MovieOpener) -> Result<Vec<u16>, String> {
        let mut loaded = Vec::new();
        for (level, url) in std::mem::take(&mut self.loads) {
            if url.is_empty() {
                self.movie.unload(level)?;
                continue;
            }
            let def = open(&url).map_err(|e| format!("loadMovie({url}, _level{level}): {e}"))?;
            let root = self.movie.load(level, def)?;
            self.run_queued()?;
            for clip in self.clips_under(root)? {
                self.clip_event(clip, "onLoad")?;
                self.run_queued()?;
            }
            loaded.push(level);
        }
        Ok(loaded)
    }

    /// `getURL "FSCommand:<command>" <argument>`. The host's handler runs here, inside the action, as
    /// GFx calls its `FSCommandHandler`: the functions it asks for run before the next action does.
    fn fscommand(&mut self, url: &str, target: &str) -> Result<bool, String> {
        let Some(command) = url.strip_prefix("FSCommand:") else { return Ok(false) };
        self.fscommands.push((command.to_string(), target.to_string()));
        if let Some(hook) = self.fscommand_hook.clone() {
            for (name, args) in hook(command, target)? {
                if self.available(&name)? {
                    self.call_path(&name, &args)?;
                }
            }
        }
        Ok(true)
    }

    fn type_of(v: &Value) -> &'static str {
        match v {
            Value::Undefined => "undefined",
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::Str(_) => "string",
            Value::Clip(_) => "movieclip",
            Value::Field(..) => "object",
            Value::Object(o) => match o.0.borrow().kind {
                Kind::Script(_) | Kind::Native(_) => "function",
                _ => "object",
            },
        }
    }

    fn construct(&mut self, func: &Value, args: &[Value]) -> Result<Value, String> {
        let Value::Object(f) = func else { return Ok(Value::Undefined) };
        let proto = match f.get("prototype") {
            Some(Value::Object(p)) => p,
            _ => self.object_proto.clone(),
        };
        let this = Value::Object(Obj::new(Some(proto), Kind::Plain));
        let made = self.call(func, &this, args)?;
        // A native constructor makes its own object.
        Ok(if matches!(made, Value::Object(_)) { made } else { this })
    }

    /// Run `frame` with the level of its clip as the one natives read definitions from.
    fn run(&mut self, frame: &mut Activation) -> Result<Value, String> {
        let outer = self.level_now;
        if let Ok(level) = self.movie.level_of(frame.clip) {
            self.level_now = level;
        }
        let result = self.run_frame(frame);
        self.level_now = outer;
        result
    }

    fn run_frame(&mut self, frame: &mut Activation) -> Result<Value, String> {
        let code = frame.code.clone();
        let mut stack: Vec<Value> = Vec::new();
        while frame.pc < frame.end {
            self.budget = self.budget.checked_sub(1).ok_or("a script ran past the action budget")?;
            let at = frame.pc;
            let op = code[at];
            frame.pc += 1;
            if op == 0 {
                break;
            }
            let body: &[u8] = if op >= 0x80 {
                let len = u16::from_le_bytes([code[frame.pc], code[frame.pc + 1]]) as usize;
                frame.pc += 2 + len;
                code.get(frame.pc - len..frame.pc).ok_or("an action overruns its block")?
            } else {
                &[]
            };
            match op {
                0x06 => self.movie.clip_mut(frame.clip)?.playing = true,
                0x07 => self.movie.clip_mut(frame.clip)?.playing = false,
                0x0B => {
                    let b = to_number(&Self::pop(&mut stack));
                    let a = to_number(&Self::pop(&mut stack));
                    stack.push(Value::Number(a - b));
                }
                0x0C => {
                    let b = to_number(&Self::pop(&mut stack));
                    let a = to_number(&Self::pop(&mut stack));
                    stack.push(Value::Number(a * b));
                }
                0x0D => {
                    let b = to_number(&Self::pop(&mut stack));
                    let a = to_number(&Self::pop(&mut stack));
                    stack.push(Value::Number(a / b));
                }
                0x12 => {
                    let v = Self::pop(&mut stack);
                    stack.push(Value::Bool(!to_bool(&v)));
                }
                // StringLength `0x76AFC5`: the top becomes the character count of its string (`ToString` `0x760E00`,
                // the UTF-8 count `0x775690` to the first NUL). Every shipped movie is SWF 8, where `undefined`
                // is the string "undefined".
                0x14 => {
                    let v = Self::pop(&mut stack);
                    let text = self.to_text(&v)?;
                    let count = text.split('\0').next().unwrap_or("").chars().count();
                    stack.push(Value::Number(count as f64));
                }
                0x17 => {
                    Self::pop(&mut stack);
                }
                0x1C => {
                    let name = Self::pop(&mut stack);
                    let name = self.to_text(&name)?;
                    let v = if name.contains(['.', ':', '/']) {
                        let v = self.resolve_path(frame, &name)?;
                        if matches!(v, Value::Undefined) {
                            *self.unresolved.entry(name.to_string()).or_default() += 1;
                        }
                        v
                    } else {
                        let v = self.lookup(frame, &name)?;
                        if matches!(v, Value::Undefined) && !self.declared(frame, &name) {
                            let at = if self.movie.exists(frame.clip) { format!("{}.{name}", self.clip_path(frame.clip)?) } else { name.to_string() };
                            *self.unresolved.entry(at).or_default() += 1;
                        }
                        v
                    };
                    stack.push(v);
                }
                0x1D => {
                    let value = Self::pop(&mut stack);
                    let name = Self::pop(&mut stack);
                    let name = self.to_text(&name)?;
                    if name.contains(['.', ':', '/']) {
                        self.assign_path(frame, &name, value)?;
                    } else {
                        self.assign(frame, &name, value)?;
                    }
                }
                0x22 => {
                    let index = to_number(&Self::pop(&mut stack)) as usize;
                    let target = Self::pop(&mut stack);
                    let target = self.path_target(frame, &target)?;
                    let name = PROPERTIES.get(index).ok_or_else(|| format!("GetProperty index {index}"))?;
                    stack.push(self.get_member(&target, name)?);
                }
                // RemoveSprite `0x76B6FE`: the popped clip, or the clip a target path names (`0x770A40`). A clip below
                // exe depth `0x4000` (this port's depth 0), or a root, is refused with a log line, and the refusal
                // ends the block (`0x76F2D3` runs into the epilogue at `0x76F2F1`).
                0x25 => {
                    let target = Self::pop(&mut stack);
                    let found = match &target {
                        Value::Str(path) => self.target_of(frame.clip, path)?,
                        Value::Clip(_) | Value::Field(..) => Some(target.clone()),
                        _ => {
                            self.log.push("Error: invalid path; neither string nor object".to_string());
                            None
                        }
                    };
                    if let Some(found) = found.filter(|v| !matches!(v, Value::Clip(id) if !self.movie.exists(*id))) {
                        match self.child_slot(&found)? {
                            Some((parent, depth)) if depth >= 0 => self.movie.remove(parent, depth)?,
                            slot => {
                                let name = match slot {
                                    Some((parent, depth)) => self.movie.clip(parent)?.children.get(&depth).and_then(|c| c.name.clone()),
                                    None => None,
                                };
                                self.log.push(format!("removeMovieClip(\"{}\") failed - depth must be >= 0", name.unwrap_or_default()));
                                return Ok(Value::Undefined);
                            }
                        }
                    }
                }
                0x26 => {
                    let v = Self::pop(&mut stack);
                    let text = self.to_text(&v)?;
                    self.traces.push(text.to_string());
                }
                0x30 => {
                    let limit = to_number(&Self::pop(&mut stack));
                    let n = self.random_below(limit.max(0.0) as u32);
                    stack.push(Value::Number(n as f64));
                }
                0x3A => {
                    let name = Self::pop(&mut stack);
                    let name = self.to_text(&name)?;
                    let target = Self::pop(&mut stack);
                    let removed = match &target {
                        Value::Object(o) => o.delete(&name),
                        Value::Clip(id) => self.vars(*id).delete(&name),
                        _ => false,
                    };
                    stack.push(Value::Bool(removed));
                }
                // Delete2 `0x76C09A`: the owner of the popped name is searched (`0x76FF40`: the `with` objects, of
                // which this port has none, then the current clip, then `_global`; no function locals) and the name
                // deleted from it (the owner's vtable `+0x18`, as Delete does). The result is pushed. A clip has a
                // member (`GetMember` `0x7804D0`) when it is a display property or a member of its script object,
                // prototype ones included; a child's name is not one.
                0x3B => {
                    let name = Self::pop(&mut stack);
                    let name = self.to_text(&name)?;
                    let removed = if !self.movie.exists(frame.clip) {
                        false
                    } else if PROPERTIES.contains(&&*name) || self.vars(frame.clip).get(&name).is_some() {
                        self.vars(frame.clip).delete(&name)
                    } else {
                        self.global.delete(&name)
                    };
                    stack.push(Value::Bool(removed));
                }
                0x3C => {
                    let value = Self::pop(&mut stack);
                    let name = Self::pop(&mut stack);
                    let name = self.to_text(&name)?;
                    if frame.function {
                        frame.scope.last().expect("a function has locals").set(&name, value);
                    } else {
                        self.set_member(&Value::Clip(frame.clip), &name, value)?;
                    }
                }
                0x3D => {
                    let name = Self::pop(&mut stack);
                    let name = self.to_text(&name)?;
                    let count = to_number(&Self::pop(&mut stack)) as usize;
                    let args: Vec<Value> = (0..count).map(|_| Self::pop(&mut stack)).collect();
                    let func = if name.contains(['.', ':', '/']) { self.resolve_path(frame, &name)? } else { self.lookup(frame, &name)? };
                    if !matches!(func, Value::Object(_)) {
                        self.missing.insert(format!("function {name}"));
                    }
                    let this = Value::Clip(frame.clip);
                    stack.push(self.call(&func, &this, &args)?);
                }
                0x3E => return Ok(Self::pop(&mut stack)),
                0x3F => {
                    let b = to_number(&Self::pop(&mut stack));
                    let a = to_number(&Self::pop(&mut stack));
                    stack.push(Value::Number(a % b));
                }
                0x40 => {
                    let name = Self::pop(&mut stack);
                    let name = self.to_text(&name)?;
                    let count = to_number(&Self::pop(&mut stack)) as usize;
                    let args: Vec<Value> = (0..count).map(|_| Self::pop(&mut stack)).collect();
                    let func = self.lookup(frame, &name)?;
                    if !matches!(func, Value::Object(_)) {
                        self.missing.insert(format!("class {name}"));
                    }
                    stack.push(self.construct(&func, &args)?);
                }
                0x41 => {
                    let name = Self::pop(&mut stack);
                    let name = self.to_text(&name)?;
                    if frame.function {
                        let locals = frame.scope.last().expect("a function has locals");
                        if locals.own(&name).is_none() {
                            locals.set(&name, Value::Undefined);
                        }
                    }
                }
                0x42 => {
                    let count = to_number(&Self::pop(&mut stack)) as usize;
                    let items: Vec<Value> = (0..count).map(|_| Self::pop(&mut stack)).collect();
                    let array = self.new_array(items);
                    stack.push(array);
                }
                0x43 => {
                    let count = to_number(&Self::pop(&mut stack)) as usize;
                    let object = self.new_object();
                    for _ in 0..count {
                        let value = Self::pop(&mut stack);
                        let name = Self::pop(&mut stack);
                        object.set(&self.to_text(&name)?, value);
                    }
                    stack.push(Value::Object(object));
                }
                0x44 => {
                    let v = Self::pop(&mut stack);
                    stack.push(Value::Str(Self::type_of(&v).into()));
                }
                0x47 => {
                    let b = Self::pop(&mut stack);
                    let a = Self::pop(&mut stack);
                    stack.push(self.add(&a, &b)?);
                }
                // `0x761B60`: both sides through `ToPrimitive`, the left first, for `<` and for `>`.
                0x48 => {
                    let b = Self::pop(&mut stack);
                    let a = Self::pop(&mut stack);
                    let (a, b) = (self.primitive_of(&a)?, self.primitive_of(&b)?);
                    stack.push(self.less(&a, &b)?);
                }
                0x49 => {
                    let b = Self::pop(&mut stack);
                    let a = Self::pop(&mut stack);
                    stack.push(Value::Bool(self.equals(&a, &b)?));
                }
                0x4A => {
                    let v = Self::pop(&mut stack);
                    stack.push(Value::Number(to_number(&v)));
                }
                0x4B => {
                    let v = Self::pop(&mut stack);
                    stack.push(Value::Str(self.to_text(&v)?));
                }
                0x4C => {
                    let v = stack.last().cloned().unwrap_or(Value::Undefined);
                    stack.push(v);
                }
                0x4E => {
                    let name = Self::pop(&mut stack);
                    let name = self.to_text(&name)?;
                    let target = Self::pop(&mut stack);
                    let v = self.get_member(&target, &name)?;
                    if let (Value::Undefined, Value::Clip(id)) = (&v, &target) {
                        if self.vars(*id).get(&name).is_none() {
                            let at = format!("{}.{name}", self.clip_path(*id)?);
                            *self.unresolved.entry(at).or_default() += 1;
                        }
                    }
                    stack.push(v);
                }
                0x4F => {
                    let value = Self::pop(&mut stack);
                    let name = Self::pop(&mut stack);
                    let name = self.to_text(&name)?;
                    let target = Self::pop(&mut stack);
                    self.set_member(&target, &name, value)?;
                }
                // Increment `0x76CEBD`: the typed add of the top and 1.0 (`0xBEA990`), so a string is joined with "1".
                0x50 => {
                    let v = Self::pop(&mut stack);
                    stack.push(self.add(&v, &Value::Number(1.0))?);
                }
                0x51 => {
                    let n = to_number(&Self::pop(&mut stack));
                    stack.push(Value::Number(n - 1.0));
                }
                0x52 => {
                    let name = Self::pop(&mut stack);
                    let target = Self::pop(&mut stack);
                    let count = to_number(&Self::pop(&mut stack)) as usize;
                    let args: Vec<Value> = (0..count).map(|_| Self::pop(&mut stack)).collect();
                    let result = match &name {
                        Value::Undefined => self.call(&target, &Value::Undefined, &args)?,
                        Value::Str(s) if s.is_empty() => self.call(&target, &Value::Undefined, &args)?,
                        _ => {
                            let name = self.to_text(&name)?;
                            self.call_method(&target, &name, &args)?
                        }
                    };
                    stack.push(result);
                }
                0x55 => {
                    let target = Self::pop(&mut stack);
                    stack.push(Value::Undefined);
                    let keys: Vec<Text> = match &target {
                        Value::Object(o) => {
                            let data = o.0.borrow();
                            match &data.kind {
                                Kind::Array(items) => (0..items.len()).map(|i| i.to_string().as_str().into()).collect(),
                                _ => data.order.clone(),
                            }
                        }
                        Value::Clip(id) => self.vars(*id).0.borrow().order.clone(),
                        _ => Vec::new(),
                    };
                    for key in keys.into_iter().rev() {
                        stack.push(Value::Str(key));
                    }
                }
                0x61 => {
                    let b = int32(to_number(&Self::pop(&mut stack)));
                    let a = int32(to_number(&Self::pop(&mut stack)));
                    stack.push(Value::Number((a | b) as f64));
                }
                0x66 => {
                    let b = Self::pop(&mut stack);
                    let a = Self::pop(&mut stack);
                    stack.push(Value::Bool(self.strict_equals(&a, &b)?));
                }
                0x67 => {
                    let b = Self::pop(&mut stack);
                    let a = Self::pop(&mut stack);
                    let (a, b) = (self.primitive_of(&a)?, self.primitive_of(&b)?);
                    stack.push(self.less(&b, &a)?);
                }
                0x81 => {
                    let frame_no = u16::from_le_bytes([body[0], body[1]]);
                    self.movie.goto(frame.clip, frame_no)?;
                    self.movie.clip_mut(frame.clip)?.playing = false;
                }
                0x83 => {
                    let mut parts = body.split(|b| *b == 0);
                    let url = String::from_utf8_lossy(parts.next().unwrap_or(&[])).into_owned();
                    let target = String::from_utf8_lossy(parts.next().unwrap_or(&[])).into_owned();
                    if !self.get_url(&url, &target)? {
                        return Err(format!("GetURL {url} {target}"));
                    }
                }
                0x87 => {
                    let r = body[0] as usize;
                    let v = stack.last().cloned().unwrap_or(Value::Undefined);
                    *frame.registers.get_mut(r).ok_or("StoreRegister out of range")? = v;
                }
                0x88 => {
                    let n = u16::from_le_bytes([body[0], body[1]]) as usize;
                    let mut pool = Vec::with_capacity(n);
                    let mut rest = &body[2..];
                    for _ in 0..n {
                        let len = rest.iter().position(|b| *b == 0).ok_or("unterminated pool string")?;
                        pool.push(String::from_utf8_lossy(&rest[..len]).as_ref().into());
                        rest = &rest[len + 1..];
                    }
                    frame.pool = Rc::new(pool);
                }
                0x8C => {
                    let len = body.iter().position(|b| *b == 0).unwrap_or(body.len());
                    let label = String::from_utf8_lossy(&body[..len]).into_owned();
                    if let Some(target) = self.movie.label(frame.clip, &label)? {
                        self.movie.goto(frame.clip, target)?;
                        self.movie.clip_mut(frame.clip)?.playing = false;
                    }
                }
                0x8E | 0x9B => {
                    let (func, end) = self.define_function(frame, body, op == 0x8E, frame.pc)?;
                    frame.pc = end;
                    let named = body.first().is_some_and(|b| *b != 0);
                    if !named {
                        stack.push(func);
                    }
                }
                0x96 => self.push_values(frame, body, &mut stack)?,
                0x99 => {
                    let offset = i16::from_le_bytes([body[0], body[1]]) as isize;
                    frame.pc = (frame.pc as isize + offset) as usize;
                }
                0x9A => {
                    let target = Self::pop(&mut stack);
                    let url = Self::pop(&mut stack);
                    let (url, target) = (self.to_text(&url)?, self.to_text(&target)?);
                    if !self.get_url(&url, &target)? {
                        return Err(format!("GetURL2 {url} {target}"));
                    }
                }
                0x9D => {
                    let offset = i16::from_le_bytes([body[0], body[1]]) as isize;
                    if to_bool(&Self::pop(&mut stack)) {
                        frame.pc = (frame.pc as isize + offset) as usize;
                    }
                }
                // GotoFrame2 `0x76F0BD`: flag bit 0 plays, bit 1 says a `u16` scene bias follows. A number is a
                // one-based frame of the current clip (`ftol` `0x9EE780`: NaN and out of range give `INT_MIN`, and
                // the subtraction wraps); a string is `[target:]frame`; any other value is only popped. The frame
                // is clamped to the timeline (`0x791630`), and only a goto that happens sets the play state.
                0x9F => {
                    let flags = body[0];
                    let bias = if flags & 2 != 0 { i32::from(u16::from_le_bytes([body[1], body[2]])) } else { 0 };
                    let found = match Self::pop(&mut stack) {
                        Value::Number(n) => {
                            let whole = if n > -2_147_483_649.0 && n < 2_147_483_648.0 { n as i32 } else { i32::MIN };
                            Some((frame.clip, whole.wrapping_add(bias).wrapping_sub(1)))
                        }
                        Value::Str(text) => self.labeled_target(frame.clip, &text)?.map(|(clip, at)| (clip, at.wrapping_add(bias))),
                        _ => None,
                    };
                    if let Some((clip, at)) = found.filter(|(clip, _)| self.movie.exists(*clip)) {
                        self.movie.goto(clip, at.clamp(0, i32::from(u16::MAX)) as u16)?;
                        self.movie.clip_mut(clip)?.playing = flags & 1 != 0;
                    }
                }
                // Skipped as the exe skips it; a long action's body was consumed above.
                other if no_handler(other) => {}
                // The exe runs this one and the port does not: the script stops.
                other => return Err(format!("opcode 0x{other:02X} at {at}")),
            }
        }
        Ok(Value::Undefined)
    }

    /// The clip and zero-based frame a GotoFrame2 string names (`0x76F0FC`..`0x76F1F9`). Each `:` is tried in turn
    /// until the text before it names a target; without a `:` the target is `clip`. `None` when nothing resolves or
    /// the target has no such frame.
    fn labeled_target(&mut self, clip: ClipId, text: &str) -> Result<Option<(ClipId, i32)>, String> {
        let mut found = Some((Value::Clip(clip), text));
        for (i, _) in text.match_indices(':') {
            found = self.target_of(clip, &text[..i])?.map(|target| (target, &text[i + 1..]));
            if found.is_some() {
                break;
            }
        }
        let Some((Value::Clip(target), label)) = found else { return Ok(None) };
        if !self.movie.exists(target) {
            return Ok(None);
        }
        Ok(self.labeled_frame(target, label)?.map(|at| (target, at)))
    }

    /// `GetLabeledFrame` with number translation, `0x7C0C20`: text of digits, spaces, tabs and leading signs is a
    /// one-based frame number, which `strtod` has to read to the end; any other text is a frame label.
    fn labeled_frame(&mut self, clip: ClipId, text: &str) -> Result<Option<i32>, String> {
        if text.is_empty() {
            return Ok(None);
        }
        let mut digit = false;
        let numeric = text.chars().all(|c| {
            digit |= c.is_ascii_digit();
            c.is_ascii_digit() || c == ' ' || c == '\t' || ((c == '+' || c == '-') && !digit)
        });
        if !numeric {
            return Ok(self.movie.label(clip, text)?.map(i32::from));
        }
        let Ok(number) = text.trim_start_matches([' ', '\t']).parse::<f64>() else { return Ok(None) };
        // `fistp qword` and the low word: `INT64_MIN`, whose low word is 0, when out of range.
        let whole = if number.abs() < 9_223_372_036_854_775_808.0 { number as i64 } else { i64::MIN };
        Ok(Some((whole as i32).wrapping_sub(1)))
    }

    /// The clip or text field a target path names from `clip`, `0x771140`: components separated by `/` or a single
    /// `.`, a leading `/` for the root, each one looked up by `GetRelativeTarget` `0x793420`, never through variables.
    /// An empty path names `clip`: the body behind the slot jump at `0x771153` answers the environment's target,
    /// `[env+0x74]` (bytes left at `0x77115A`; Xbox 360 `0x82701DF0`), or none when the invalid-target flag
    /// `[env+0x80]` is set, which only the unported `SetTarget` opcodes set.
    fn target_of(&mut self, clip: ClipId, path: &str) -> Result<Option<Value>, String> {
        if !self.movie.exists(clip) {
            return Ok(None);
        }
        let (mut at, mut rest) = match path.strip_prefix('/') {
            Some(rest) => (Value::Clip(self.root_for(clip)), rest),
            None => (Value::Clip(clip), path),
        };
        loop {
            let bytes = rest.as_bytes();
            let mut i = 0;
            while i < bytes.len() && bytes[i] != b'/' && !(bytes[i] == b'.' && bytes.get(i + 1) != Some(&b'.')) {
                i += if bytes[i] == b'.' { 2 } else { 1 };
            }
            let (part, next) = if i < bytes.len() { (&rest[..i], Some(&rest[i + 1..])) } else { (rest, None) };
            // An empty component leaves the target where it is: before a separator it is logged (`0x771320`), at the
            // end of the path nothing is looked up (`0x7712EC`).
            if part.is_empty() {
                if next.is_some() {
                    self.log.push(format!("Error: invalid path '{path}'"));
                }
                return Ok(Some(at));
            }
            let Value::Clip(here) = at else { return Ok(None) };
            at = match part {
                "this" => at,
                "_parent" | ".." => match self.movie.clip(here)?.parent {
                    Some(parent) => Value::Clip(parent),
                    None => return Ok(None),
                },
                "_root" => Value::Clip(self.root_for(here)),
                level if level_target(level).is_some() => self.level_value(level),
                name => match self.movie.find_child(here, name)? {
                    Some((depth, child)) => match child.node {
                        Node::Clip(id) => Value::Clip(id),
                        Node::Text(_) => Value::Field(here, depth),
                        _ => return Ok(None),
                    },
                    None => return Ok(None),
                },
            };
            if matches!(at, Value::Undefined) {
                return Ok(None);
            }
            match next {
                Some(next) => rest = next,
                None => return Ok(Some(at)),
            }
        }
    }

    /// What a `GetProperty` target string or value names.
    fn path_target(&mut self, frame: &Activation, target: &Value) -> Result<Value, String> {
        match target {
            Value::Str(s) if s.is_empty() => Ok(Value::Clip(frame.clip)),
            Value::Str(s) => {
                let s = s.clone();
                self.resolve_path(frame, &s)
            }
            other => Ok(other.clone()),
        }
    }

    fn interval_due(&mut self) -> Result<(), String> {
        let due: Vec<u32> = self.intervals.iter().filter(|i| i.due <= self.now).map(|i| i.id).collect();
        for id in due {
            let Some(at) = self.intervals.iter().position(|i| i.id == id) else { continue };
            let (func, this, args) = {
                let interval = &mut self.intervals[at];
                interval.due = self.now + interval.period.max(1.0);
                (interval.func.clone(), interval.this.clone(), interval.args.clone())
            };
            self.budget = MAX_ACTIONS;
            self.call(&func, &this, &args)?;
            self.run_queued()?;
        }
        Ok(())
    }

    pub fn set_interval(&mut self, func: Value, this: Value, period: f64, args: Vec<Value>) -> u32 {
        let id = self.next_interval;
        self.next_interval += 1;
        self.intervals.push(Interval { id, func, this, args, period, due: self.now + period });
        id
    }

    pub fn clear_interval(&mut self, id: u32) {
        self.intervals.retain(|i| i.id != id);
    }

    pub fn listeners(&mut self, of: Listeners) -> &mut Vec<Value> {
        match of {
            Listeners::Key => &mut self.key_listeners,
            Listeners::Stage => &mut self.stage_listeners,
            Listeners::Mouse => &mut self.mouse_listeners,
        }
    }

    /// Every live clip, back to front: a clip, then what it holds by depth.
    fn clips_back_to_front(&self, clip: ClipId, visible_only: bool, out: &mut Vec<ClipId>) -> Result<(), String> {
        out.push(clip);
        for child in self.movie.clip(clip)?.children.values() {
            if let Node::Clip(id) = child.node {
                if child.visible || !visible_only {
                    self.clips_back_to_front(id, visible_only, out)?;
                }
            }
        }
        Ok(())
    }

    /// Whether the stage point, in twips, falls on what `clip` draws.
    fn clip_hit(&mut self, clip: ClipId, x: f32, y: f32) -> Result<bool, String> {
        let to_stage = self.global_matrix(&Value::Clip(clip))?;
        for item in self.movie.draw_of(clip)? {
            let Item::Draw(draw) = item else { continue };
            let m = to_stage.then(&draw.matrix);
            for part in draw.parts.iter() {
                for tri in part.indices.chunks_exact(3) {
                    let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| {
                        let [vx, vy] = part.vertices[i as usize];
                        m.apply(vx, vy)
                    });
                    let side = |p: [f32; 2], q: [f32; 2]| (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0]);
                    let (d1, d2, d3) = (side(a, b), side(b, c), side(c, a));
                    let negative = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
                    let positive = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
                    if !(negative && positive) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    /// The topmost clip under the pointer that acts as a button: one with a press, release or roll
    /// handler.
    fn button_under_mouse(&mut self) -> Result<Option<ClipId>, String> {
        const HANDLERS: [&str; 6] = ["onPress", "onRelease", "onReleaseOutside", "onRollOver", "onRollOut", "onDragOut"];
        let mut order = Vec::new();
        for level in self.movie.level_numbers() {
            if let Some(root) = self.movie.level_root(level) {
                self.clips_back_to_front(root, true, &mut order)?;
            }
        }
        let [x, y] = [self.mouse[0] * 20.0, self.mouse[1] * 20.0];
        for clip in order.into_iter().rev() {
            let vars = self.vars(clip);
            if HANDLERS.iter().any(|h| vars.own(h).is_some()) && self.clip_hit(clip, x, y)? {
                return Ok(Some(clip));
            }
        }
        Ok(None)
    }

    fn every_clip_event(&mut self, name: &str) -> Result<(), String> {
        for clip in self.all_clips()? {
            self.clip_event(clip, name)?;
            self.run_queued()?;
        }
        Ok(())
    }

    /// The pointer moved to `(x, y)` in stage pixels.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> Result<(), String> {
        self.mouse = [x, y];
        self.notify(self.mouse_listeners.clone(), "onMouseMove")?;
        self.every_clip_event("onMouseMove")?;
        let now = self.button_under_mouse()?;
        if now != self.hover {
            let dragging = self.pressed.is_some();
            if let Some(old) = self.hover {
                self.clip_event(old, if dragging && self.pressed == Some(old) { "onDragOut" } else { "onRollOut" })?;
            }
            if let Some(new) = now {
                self.clip_event(new, if dragging && self.pressed == Some(new) { "onDragOver" } else { "onRollOver" })?;
            }
            self.hover = now;
            self.run_queued()?;
        }
        Ok(())
    }

    /// The primary button went down.
    pub fn mouse_down(&mut self) -> Result<(), String> {
        self.notify(self.mouse_listeners.clone(), "onMouseDown")?;
        self.every_clip_event("onMouseDown")?;
        self.pressed = self.hover;
        if let Some(clip) = self.pressed {
            self.clip_event(clip, "onPress")?;
            self.run_queued()?;
        }
        Ok(())
    }

    /// The primary button came up.
    pub fn mouse_up(&mut self) -> Result<(), String> {
        self.notify(self.mouse_listeners.clone(), "onMouseUp")?;
        self.every_clip_event("onMouseUp")?;
        if let Some(clip) = self.pressed.take() {
            self.clip_event(clip, if self.hover == Some(clip) { "onRelease" } else { "onReleaseOutside" })?;
            self.run_queued()?;
        }
        Ok(())
    }

    pub fn last_key(&self) -> (u32, u32) {
        (self.last_key, self.last_ascii)
    }

    /// Every live clip of every level, lowest level first, parents first.
    fn all_clips(&self) -> Result<Vec<ClipId>, String> {
        let mut out = Vec::new();
        for level in self.movie.level_numbers() {
            if let Some(root) = self.movie.level_root(level) {
                out.extend(self.clips_under(root)?);
            }
        }
        Ok(out)
    }

    /// `root` and every clip under it, parents first.
    fn clips_under(&self, root: ClipId) -> Result<Vec<ClipId>, String> {
        let mut out = vec![root];
        let mut i = 0;
        while i < out.len() {
            for child in self.movie.clip(out[i])?.children.values() {
                if let Node::Clip(id) = child.node {
                    out.push(id);
                }
            }
            i += 1;
        }
        Ok(out)
    }

    /// Send a clip's `name` handler, when it has one.
    fn clip_event(&mut self, clip: ClipId, name: &str) -> Result<(), String> {
        if !self.movie.exists(clip) {
            return Ok(());
        }
        let handler = self.vars(clip).own(name);
        if let Some(f) = handler {
            self.budget = MAX_ACTIONS;
            self.call(&f, &Value::Clip(clip), &[])?;
        }
        Ok(())
    }

    /// `GFxMovieRoot::Advance` (`FUN_007C9410`): `dt` milliseconds of movie time. The timeline steps at the
    /// movie's frame rate, `FRAME_CATCH_UP` + 1 frames at most per call; the action queue runs either way.
    pub fn advance(&mut self, dt: f64) -> Result<(), String> {
        self.advance_with(dt, &mut |_| Err("this host opens no movie files".to_string()))
    }

    /// [`Self::advance`], with `open` answering the `loadMovie` requests made since the last one; they
    /// load first, as GFx runs its load queue at the start of an advance.
    pub fn advance_with(&mut self, dt: f64, open: MovieOpener) -> Result<(), String> {
        let loaded = self.process_loads(open)?;
        let dt = dt.max(0.0);
        self.now += dt;
        self.interval_due()?;
        let frame_time = 1.0 / self.movie.def.frame_rate;
        self.frame_clock += (dt / 1000.0) as f32;
        self.run_queued()?;
        if self.frame_clock < frame_time {
            return Ok(());
        }
        let mut catch_up = FRAME_CATCH_UP;
        loop {
            self.frame_clock -= frame_time;
            self.movie.advance_except(&loaded)?;
            self.run_queued()?;
            for clip in self.all_clips()? {
                self.clip_event(clip, "onEnterFrame")?;
                self.run_queued()?;
            }
            if catch_up == 0 {
                break;
            }
            catch_up -= 1;
            if frame_time > self.frame_clock {
                break;
            }
        }
        Ok(())
    }

    fn notify(&mut self, listeners: Vec<Value>, name: &str) -> Result<(), String> {
        for listener in listeners {
            let f = self.get_member(&listener, name)?;
            if matches!(f, Value::Object(_)) {
                self.budget = MAX_ACTIONS;
                self.call(&f, &listener, &[])?;
                self.run_queued()?;
            }
        }
        Ok(())
    }

    /// A key went down: `code` is the Flash key code.
    pub fn key_down(&mut self, code: u32, ascii: u32) -> Result<(), String> {
        self.last_key = code;
        self.last_ascii = ascii;
        self.keys.insert(code);
        self.notify(self.key_listeners.clone(), "onKeyDown")
    }

    pub fn key_up(&mut self, code: u32) -> Result<(), String> {
        self.last_key = code;
        self.keys.remove(&code);
        self.notify(self.key_listeners.clone(), "onKeyUp")
    }

    /// Call the function a dotted path names, the way the host's `Invoke` does.
    pub fn invoke(&mut self, path: &str, args: &[Value]) -> Result<Value, String> {
        self.budget = MAX_ACTIONS;
        let result = self.call_path(path, args)?;
        self.run_queued()?;
        Ok(result)
    }

    /// Call method `name` of the clip `clip`, as [`Self::invoke`] does by path.
    pub fn invoke_on(&mut self, clip: ClipId, name: &str, args: &[Value]) -> Result<Value, String> {
        self.budget = MAX_ACTIONS;
        let result = self.call_method(&Value::Clip(clip), name, args)?;
        self.run_queued()?;
        Ok(result)
    }

    /// Call the function a dotted path names from the root, within whatever is running.
    fn call_path(&mut self, path: &str, args: &[Value]) -> Result<Value, String> {
        let root = self.movie.root;
        let frame = Activation {
            code: Rc::new(Vec::new()),
            pc: 0,
            end: 0,
            pool: Rc::new(Vec::new()),
            registers: Vec::new(),
            scope: Vec::new(),
            function: false,
            this: Value::Clip(root),
            clip: root,
        };
        let (owner, name) = match path.rfind('.') {
            Some(at) => (self.resolve_path(&frame, &path[..at])?, &path[at + 1..]),
            None => (Value::Clip(root), path),
        };
        self.call_method(&owner, name, args)
    }

    /// Whether a function can be called by this path, as the host's `IsAvailable`.
    pub fn available(&mut self, path: &str) -> Result<bool, String> {
        let root = self.movie.root;
        let frame = Activation {
            code: Rc::new(Vec::new()),
            pc: 0,
            end: 0,
            pool: Rc::new(Vec::new()),
            registers: Vec::new(),
            scope: Vec::new(),
            function: false,
            this: Value::Clip(root),
            clip: root,
        };
        let (owner, name) = match path.rfind('.') {
            Some(at) => (self.resolve_path(&frame, &path[..at])?, &path[at + 1..]),
            None => (Value::Clip(root), path),
        };
        Ok(!matches!(self.get_member(&owner, name)?, Value::Undefined))
    }

    /// Read a value by dotted path from the root, as the host's `GetVariable`.
    pub fn get_variable(&mut self, path: &str) -> Result<Value, String> {
        let root = self.movie.root;
        let frame = Activation {
            code: Rc::new(Vec::new()),
            pc: 0,
            end: 0,
            pool: Rc::new(Vec::new()),
            registers: Vec::new(),
            scope: Vec::new(),
            function: false,
            this: Value::Clip(root),
            clip: root,
        };
        let (owner, name) = match path.rfind('.') {
            Some(at) => (self.resolve_path(&frame, &path[..at])?, &path[at + 1..]),
            None => (Value::Clip(root), path),
        };
        self.get_member(&owner, name)
    }

    /// Set a variable by path, as the host's `SetVariable`.
    pub fn set_variable(&mut self, path: &str, value: Value) -> Result<(), String> {
        let root = self.movie.root;
        let frame = Activation {
            code: Rc::new(Vec::new()),
            pc: 0,
            end: 0,
            pool: Rc::new(Vec::new()),
            registers: Vec::new(),
            scope: Vec::new(),
            function: false,
            this: Value::Clip(root),
            clip: root,
        };
        self.assign_path(&frame, path, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_formats::gfx_def::{Character, Control, MovieDef, Place, Timeline};

    /// A little assembler: one `Push` of each value, then the bare opcodes.
    fn push_str(code: &mut Vec<u8>, s: &str) {
        let body = [&[0u8][..], s.as_bytes(), &[0]].concat();
        code.push(0x96);
        code.extend((body.len() as u16).to_le_bytes());
        code.extend(body);
    }

    fn push_num(code: &mut Vec<u8>, n: i32) {
        code.extend([0x96, 5, 0, 7]);
        code.extend(n.to_le_bytes());
    }

    fn player(frames: Vec<Vec<Control>>) -> Player {
        let mut def = MovieDef::default();
        def.stage = [0, 25600, 0, 14400];
        def.characters.insert(2, Character::Sprite(Timeline { declared_frames: 1, frames: vec![vec![]], ..Timeline::default() }));
        def.exports.insert("thing".into(), 2);
        def.timeline.frames = frames;
        def.timeline.labels.insert("there".into(), 1);
        Player::new(Movie::new(Rc::new(def)).expect("movie")).expect("player")
    }

    fn set_var(code: &mut Vec<u8>, name: &str, value: impl FnOnce(&mut Vec<u8>)) {
        push_str(code, name);
        value(code);
        code.push(0x1D);
    }

    fn get(p: &mut Player, name: &str) -> Value {
        p.get_member(&Value::Clip(0), name).expect("get")
    }

    fn num(v: Value) -> f64 {
        match v {
            Value::Number(n) => n,
            other => panic!("{other:?} is not a number"),
        }
    }

    #[test]
    fn a_frame_script_sets_a_variable() {
        let mut code = Vec::new();
        set_var(&mut code, "answer", |c| {
            push_num(c, 6);
            push_num(c, 7);
            c.push(0x0C);
        });
        let mut p = player(vec![vec![Control::Action(code)]]);
        assert_eq!(num(get(&mut p, "answer")), 42.0);
    }

    /// The round map's movie keeps its place as `list.pop(); list.push(place)` and reads `list[0]`.
    #[test]
    fn pop_and_shift_take_from_the_ends() {
        let mut p = player(vec![vec![]]);
        let list = p.new_array(vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)]);
        assert_eq!(num(p.call_method(&list, "pop", &[]).unwrap()), 3.0);
        assert_eq!(num(p.call_method(&list, "shift", &[]).unwrap()), 1.0);
        assert_eq!(num(p.call_method(&list, "pop", &[]).unwrap()), 2.0);
        assert!(matches!(p.call_method(&list, "pop", &[]).unwrap(), Value::Undefined));
        assert!(matches!(p.call_method(&list, "shift", &[]).unwrap(), Value::Undefined));
        p.call_method(&list, "push", &[Value::Number(4.0)]).unwrap();
        assert_eq!(num(p.get_member(&list, "0").unwrap()), 4.0);
    }

    #[test]
    fn a_listener_added_twice_is_held_once() {
        let mut p = player(vec![vec![]]);
        let key = p.global.get("Key").unwrap();
        let add = p.get_member(&key, "addListener").unwrap();
        let root = Value::Clip(p.movie.root);
        p.call(&add, &key, std::slice::from_ref(&root)).unwrap();
        p.call(&add, &key, std::slice::from_ref(&root)).unwrap();
        assert_eq!(p.listeners(Listeners::Key).len(), 1);
    }

    #[test]
    fn a_clip_with_a_press_handler_is_a_button_under_the_pointer() {
        use mercs2_formats::gfx_def::{Fill, Record, Shape};
        // A 100x100 px square (2000 twips) placed at depth 1 of the root as clip 2's only shape.
        let square = Shape {
            bounds: [0, 2000, 0, 2000],
            fills: vec![Fill::Solid([255, 0, 0, 255])],
            lines: Vec::new(),
            records: vec![
                Record::Style { move_to: Some((0, 0)), fill0: None, fill1: Some(1), line: None, styles: None },
                Record::Line { dx: 2000, dy: 0 },
                Record::Line { dx: 0, dy: 2000 },
                Record::Line { dx: -2000, dy: 0 },
                Record::Line { dx: 0, dy: -2000 },
            ],
        };
        let sprite = Timeline {
            declared_frames: 1,
            frames: vec![vec![Control::Place(Place { depth: 1, character: Some(1), ..Place::default() })]],
            ..Timeline::default()
        };
        let mut def = MovieDef { stage: [0, 12800, 0, 7200], frame_rate: 30.0, ..MovieDef::default() };
        def.characters.insert(1, Character::Shape(square));
        def.characters.insert(2, Character::Sprite(sprite));
        def.timeline = Timeline {
            declared_frames: 1,
            frames: vec![vec![Control::Place(Place { depth: 1, character: Some(2), name: Some("b".into()), ..Place::default() })]],
            ..Timeline::default()
        };
        let mut p = Player::new(Movie::new(Rc::new(def)).unwrap()).unwrap();
        let (_, child) = p.movie.find_child(p.movie.root, "b").unwrap().expect("the clip is placed");
        let Node::Clip(b) = child.node else { panic!("b is a clip") };
        let handler = p.global.get("isNaN").unwrap();
        p.vars(b).set("onPress", handler);
        p.mouse_move(50.0, 50.0).unwrap();
        assert_eq!(p.hover, Some(b));
        p.mouse_move(150.0, 50.0).unwrap();
        assert_eq!(p.hover, None);
    }

    #[test]
    fn add2_concatenates_when_either_side_is_a_string() {
        let mut code = Vec::new();
        set_var(&mut code, "a", |c| {
            push_str(c, "x");
            push_num(c, 1);
            c.push(0x47);
        });
        let mut p = player(vec![vec![Control::Action(code)]]);
        assert!(matches!(get(&mut p, "a"), Value::Str(s) if &*s == "x1"));
    }

    #[test]
    fn a_branch_jumps_by_its_offset() {
        let mut code = Vec::new();
        code.extend([0x96, 2, 0, 5, 1]); // push true
        code.extend([0x9D, 2, 0, 0, 0]); // if, offset filled in below
        let skip = code.len();
        let mut skipped = Vec::new();
        set_var(&mut skipped, "wrong", |c| push_num(c, 1));
        code[skip - 2..skip].copy_from_slice(&(skipped.len() as i16).to_le_bytes());
        code.extend(skipped);
        set_var(&mut code, "right", |c| push_num(c, 1));
        let mut p = player(vec![vec![Control::Action(code)]]);
        assert!(matches!(get(&mut p, "wrong"), Value::Undefined));
        assert_eq!(num(get(&mut p, "right")), 1.0);
    }

    #[test]
    fn a_defined_function_takes_its_arguments() {
        // function double(n) { return n * 2; }
        let mut body = Vec::new();
        push_str(&mut body, "n");
        body.push(0x1C);
        push_num(&mut body, 2);
        body.extend([0x0C, 0x3E]);
        let mut header = b"double\0".to_vec();
        header.extend(1u16.to_le_bytes());
        header.extend(b"n\0");
        header.extend((body.len() as u16).to_le_bytes());
        let mut code = vec![0x9B];
        code.extend((header.len() as u16).to_le_bytes());
        code.extend(header);
        code.extend(body);
        set_var(&mut code, "out", |c| {
            push_num(c, 21);
            push_num(c, 1);
            push_str(c, "double");
            c.push(0x3D);
        });
        let mut p = player(vec![vec![Control::Action(code)]]);
        assert_eq!(num(get(&mut p, "out")), 42.0);
    }

    #[test]
    fn stop_holds_the_timeline_and_goto_label_stops_there() {
        let mut code = Vec::new();
        code.push(0x07);
        let mut p = player(vec![vec![Control::Action(code)], vec![]]);
        p.advance(16.0).expect("advance");
        assert_eq!(p.movie.clip(0).expect("root").frame, 0);
        let mut label = vec![0x8C];
        let name = b"there\0";
        label.extend((name.len() as u16).to_le_bytes());
        label.extend(name);
        p.run_action(0, Rc::new(label)).expect("run");
        assert_eq!(p.movie.clip(0).expect("root").frame, 1);
        assert!(!p.movie.clip(0).expect("root").playing);
    }

    fn get_url(code: &mut Vec<u8>, url: &str, target: &str) {
        let body = [url.as_bytes(), &[0], target.as_bytes(), &[0]].concat();
        code.push(0x83);
        code.extend((body.len() as u16).to_le_bytes());
        code.extend(body);
    }

    /// The PDA's topbar loads each page into `_level1` and the page reads the topbar's variables through
    /// `_level0`: the load waits for the next advance, the page's `_root` is its own level, and an
    /// empty url takes the level away.
    #[test]
    fn a_movie_loaded_into_a_level_reads_level0_and_keeps_its_own_root() {
        let mut page = Vec::new();
        set_var(&mut page, "_level0.got", |c| {
            push_str(c, "_level0.v");
            c.push(0x1C);
        });
        set_var(&mut page, "_root.mine", |c| push_num(c, 1));
        let mut page_def = MovieDef::default();
        page_def.timeline.frames = vec![vec![Control::Action(page)]];
        let page_def = Rc::new(page_def);

        let mut code = Vec::new();
        set_var(&mut code, "v", |c| push_num(c, 7));
        get_url(&mut code, "page.swf", "_level1");
        set_var(&mut code, "seenEarly", |c| {
            push_str(c, "_level1");
            c.push(0x1C);
        });
        let mut p = player(vec![vec![Control::Action(code)]]);
        let mut asked = Vec::new();
        let mut open = |url: &str| {
            asked.push(url.to_string());
            Ok(page_def.clone())
        };
        assert!(matches!(get(&mut p, "seenEarly"), Value::Undefined), "the load waits for the next advance");
        assert_eq!(p.movie.level_root(1), None);

        p.advance_with(16.0, &mut open).expect("advance");
        assert_eq!(asked, ["page.swf"]);
        let page_root = p.movie.level_root(1).expect("the page is in _level1");
        assert_eq!(num(get(&mut p, "got")), 7.0, "the page read _level0.v");
        assert_eq!(num(p.get_member(&Value::Clip(page_root), "mine").unwrap()), 1.0, "its _root is _level1");
        assert!(matches!(get(&mut p, "mine"), Value::Undefined));
        assert_eq!(p.clip_path(page_root).unwrap(), "_level1");

        let mut unload = Vec::new();
        get_url(&mut unload, "", "_level1");
        let root = p.movie.root;
        p.run_action(root, Rc::new(unload)).expect("run");
        p.advance(16.0).expect("advance");
        assert_eq!(p.movie.level_root(1), None);
        assert!(!p.movie.exists(page_root));
    }

    #[test]
    fn a_load_with_no_file_opener_stops_the_advance() {
        let mut code = Vec::new();
        get_url(&mut code, "page.swf", "_level1");
        let mut p = player(vec![vec![Control::Action(code)]]);
        assert!(p.advance(16.0).is_err());
    }

    #[test]
    fn an_fscommand_reaches_the_host() {
        let mut code = vec![0x83];
        let body = b"FSCommand:hello\0world\0";
        code.extend((body.len() as u16).to_le_bytes());
        code.extend(body);
        let p = player(vec![vec![Control::Action(code)]]);
        assert_eq!(p.fscommands, [("hello".to_string(), "world".to_string())]);
    }

    /// The handler's calls land between the `getURL` and the action after it: here its `stop()`
    /// comes before the movie's own `play()`, so the clip ends up playing.
    #[test]
    fn an_fscommand_handler_runs_before_the_next_action() {
        let mut p = player(vec![vec![]]);
        p.fscommand_hook = Some(Rc::new(|command, _| Ok(if command == "halt" { vec![("stop".to_string(), Vec::new())] } else { Vec::new() })));
        let mut code = vec![0x83];
        let body = b"FSCommand:halt\0\0";
        code.extend((body.len() as u16).to_le_bytes());
        code.extend(body);
        code.push(0x06);
        let root = p.movie.root;
        p.run_action(root, Rc::new(code)).expect("run");
        assert!(p.movie.clip(root).expect("root").playing);
    }

    #[test]
    fn attach_movie_makes_a_named_clip_above_the_timeline() {
        let mut p = player(vec![vec![]]);
        let made = p.call_method(&Value::Clip(0), "attachMovie", &[Value::Str("thing".into()), Value::Str("one".into()), Value::Number(3.0)]).expect("call");
        let Value::Clip(id) = made else { panic!("a clip") };
        assert!(matches!(get(&mut p, "one"), Value::Clip(c) if c == id));
        assert_eq!(num(p.call_method(&Value::Clip(0), "getNextHighestDepth", &[]).expect("call")), 4.0);
    }

    #[test]
    fn display_properties_write_through_to_the_child() {
        let place = Place { depth: 1, character: Some(2), name: Some("kid".into()), ..Place::default() };
        let mut p = player(vec![vec![Control::Place(place)]]);
        let kid = get(&mut p, "kid");
        p.set_member(&kid, "_x", Value::Number(12.5)).expect("set");
        p.set_member(&kid, "_alpha", Value::Number(50.0)).expect("set");
        p.set_member(&kid, "_visible", Value::Bool(false)).expect("set");
        assert_eq!(num(p.get_member(&kid, "_x").expect("get")), 12.5);
        assert_eq!(num(p.get_member(&kid, "_alpha").expect("get")), 50.0);
        assert!(matches!(p.get_member(&kid, "_visible").expect("get"), Value::Bool(false)));
        assert!(matches!(p.get_member(&kid, "_parent").expect("get"), Value::Clip(0)));
    }

    /// SUPPORT's rows: script sets only `_visible`, and the timeline's next move still places the clip.
    #[test]
    fn showing_a_clip_leaves_it_to_the_timeline() {
        let place = Place { depth: 1, character: Some(2), name: Some("kid".into()), ..Place::default() };
        let moved = Place { depth: 1, is_move: true, matrix: Some(Matrix { tx: 800.0, ..Matrix::IDENTITY }), ..Place::default() };
        let mut p = player(vec![vec![Control::Place(place)], vec![Control::Place(moved)]]);
        let kid = get(&mut p, "kid");
        p.set_member(&kid, "_visible", Value::Bool(true)).expect("set");
        p.movie.advance().expect("advance");
        assert_eq!(num(p.get_member(&kid, "_x").expect("get")), 40.0);
    }

    #[test]
    fn a_text_fields_width_is_its_box_not_its_scale() {
        use mercs2_formats::gfx_def::EditText;
        let mut def = MovieDef::default();
        def.stage = [0, 25600, 0, 14400];
        let field = EditText { bounds: [-100, 4300, 0, 400], height: 240, text: "W".into(), ..EditText::default() };
        def.characters.insert(3, Character::EditText(field));
        def.timeline.frames = vec![vec![Control::Place(Place { depth: 1, character: Some(3), name: Some("t".into()), ..Place::default() })]];
        let mut p = Player::new(Movie::new(Rc::new(def)).expect("movie")).expect("player");
        let t = get(&mut p, "t");
        p.set_member(&t, "_width", Value::Number(25.0)).expect("set");
        assert_eq!(num(p.get_member(&t, "_width").expect("get")), 25.0);
        assert_eq!(num(p.get_member(&t, "_xscale").expect("get")), 100.0);
        let Value::Field(parent, depth) = t else { panic!("a field") };
        assert_eq!(p.field(parent, depth).expect("field").bounds, Some([-100, 400, 0, 400]));
    }

    #[test]
    fn an_interval_fires_when_its_time_comes() {
        let mut p = player(vec![vec![]]);
        fn tick(p: &mut Player, _: &Value, _: &[Value]) -> Result<Value, String> {
            p.traces.push("tick".into());
            Ok(Value::Undefined)
        }
        let f = p.native(tick);
        p.set_interval(f, Value::Undefined, 100.0, Vec::new());
        p.advance(50.0).expect("advance");
        assert!(p.traces.is_empty());
        p.advance(60.0).expect("advance");
        assert_eq!(p.traces, ["tick"]);
    }

    /// `FUN_007C9410`: a 30 frames a second movie steps once in two 60 Hz calls, and a long call steps at
    /// most three frames and keeps the rest of its time.
    #[test]
    fn the_timeline_steps_at_the_movies_frame_rate() {
        let def = MovieDef { frame_rate: 30.0, timeline: Timeline { frames: vec![vec![]; 10], ..Timeline::default() }, ..MovieDef::default() };
        let mut p = Player::new(Movie::new(Rc::new(def)).expect("movie")).expect("player");
        let frame = |p: &Player| p.movie.clip(0).expect("root").frame;
        p.advance(1000.0 / 60.0).expect("advance");
        assert_eq!(frame(&p), 0);
        p.advance(1000.0 / 60.0).expect("advance");
        assert_eq!(frame(&p), 1);
        p.advance(150.0).expect("advance");
        assert_eq!(frame(&p), 4, "three frames at most");
        p.advance(0.0).expect("advance");
        assert_eq!(frame(&p), 5, "the time left over steps the next call");
    }

    #[test]
    fn an_opcode_the_exe_has_no_handler_for_is_skipped() {
        let mut p = player(vec![vec![]]);
        // `0x02` has no handler (`0x76DBB6`); the `0x86` action with its two bytes has none either (`0x76F245`).
        let mut code = vec![0x02, 0x86, 2, 0, 0x07, 0x07];
        set_var(&mut code, "after", |c| push_num(c, 1));
        p.run_action(0, Rc::new(code)).expect("skipped");
        assert_eq!(num(get(&mut p, "after")), 1.0);
        assert!(p.movie.clip(0).expect("root").playing, "the bytes of a skipped action do not run");
    }

    #[test]
    fn an_opcode_the_exe_handles_and_the_port_lacks_stops_the_script() {
        let mut p = player(vec![vec![]]);
        // Throw, table entry `0x2A` at `0x76B9FD`.
        assert!(p.run_action(0, Rc::new(vec![0x2A])).is_err());
    }

    #[test]
    fn a_runaway_loop_stops_at_the_budget() {
        let mut p = player(vec![vec![]]);
        let code = vec![0x99, 2, 0, 0xFB, 0xFF]; // jump to itself
        assert!(p.run_action(0, Rc::new(code)).is_err());
    }

    #[test]
    fn a_method_nobody_wrote_is_reported() {
        let mut p = player(vec![vec![]]);
        p.call_method(&Value::Clip(0), "nope", &[]).expect("call");
        assert!(p.missing.contains("MovieClip.nope"));
    }

    #[test]
    fn a_method_called_on_undefined_is_listed_apart() {
        let mut p = player(vec![vec![]]);
        assert!(matches!(p.call_method(&Value::Undefined, "loadBitmap", &[]).expect("call"), Value::Undefined));
        assert!(p.on_undefined.contains("loadBitmap"));
        assert!(p.missing.is_empty());
    }

    /// A read nothing defines is listed where it was looked for; a variable that holds `undefined` is
    /// not, and the root's functions are what a host can call.
    #[test]
    fn reads_nothing_defines_are_listed_with_the_root_functions() {
        let mut code = Vec::new();
        set_var(&mut code, "held", |c| c.extend([0x96, 1, 0, 3]));
        for name in ["sTitle", "held", "_level0.sCash"] {
            set_var(&mut code, "out", |c| {
                push_str(c, name);
                c.push(0x1C);
            });
        }
        set_var(&mut code, "out", |c| {
            push_str(c, "_root");
            c.push(0x1C);
            push_str(c, "count");
            c.push(0x4E);
        });
        // `function setTitle() {}`
        code.extend([0x9B, 13, 0]);
        code.extend(b"setTitle\0");
        code.extend([0, 0, 0, 0]);
        let p = &mut player(vec![vec![Control::Action(code)]]);
        p.advance(33.0).expect("advance");
        let listed: Vec<(&str, u32)> = p.unresolved.iter().map(|(k, n)| (k.as_str(), *n)).collect();
        assert_eq!(listed, vec![("_level0.count", 1), ("_level0.sCash", 1), ("_level0.sTitle", 1)]);
        assert_eq!(p.root_functions(), vec![("setTitle".to_string(), Vec::new())]);
    }

    /// `FUN_0077e0b0`: `undefined` and NaN leave a position alone, an infinity puts it at 0; a scale
    /// ignores an infinity; `_width` takes +∞ as 0 and ignores −∞.
    #[test]
    fn a_display_property_keeps_its_value_for_nan_and_undefined() {
        assert_eq!(display_number("_x", &Value::Undefined), None);
        assert_eq!(display_number("_x", &Value::Number(f64::NAN)), None);
        assert_eq!(display_number("_y", &Value::Number(f64::NEG_INFINITY)), Some(0.0));
        assert_eq!(display_number("_xscale", &Value::Number(f64::INFINITY)), None);
        assert_eq!(display_number("_width", &Value::Number(f64::INFINITY)), Some(0.0));
        assert_eq!(display_number("_height", &Value::Number(f64::NEG_INFINITY)), None);
        assert_eq!(display_number("_alpha", &Value::Str("50".into())), Some(50.0));
    }

    /// `0x7A5790` reads the mouse through `TransformByInverse` (`0x75FB10`), which gives a singular world matrix an identity
    /// linear part and the translation `(-tx, -ty)`: a clip scaled to nothing answers `_xmouse` and `_ymouse`.
    #[test]
    fn a_clip_with_a_singular_matrix_answers_its_mouse_position() {
        let mut def = MovieDef { stage: [0, 12800, 0, 7200], frame_rate: 30.0, ..MovieDef::default() };
        def.characters.insert(2, Character::Sprite(Timeline { declared_frames: 1, frames: vec![vec![]], ..Timeline::default() }));
        let flat = Matrix { a: 0.0, d: 0.0, tx: 200.0, ty: 100.0, ..Matrix::IDENTITY };
        def.timeline = Timeline {
            declared_frames: 1,
            frames: vec![vec![Control::Place(Place { depth: 1, character: Some(2), name: Some("b".into()), matrix: Some(flat), ..Place::default() })]],
            ..Timeline::default()
        };
        let mut p = Player::new(Movie::new(Rc::new(def)).expect("movie")).expect("player");
        let (_, child) = p.movie.find_child(p.movie.root, "b").expect("find").expect("the clip is placed");
        let Node::Clip(b) = child.node else { panic!("b is a clip") };
        p.mouse = [30.0, 40.0];
        assert_eq!(num(p.get_member(&Value::Clip(b), "_xmouse").expect("_xmouse")), 30.0 - 10.0);
        assert_eq!(num(p.get_member(&Value::Clip(b), "_ymouse").expect("_ymouse")), 40.0 - 5.0);
    }

    /// `0x761820`: two NaN are equal; a plain object is not equal to a number or a string, for its `valueOf`
    /// (`0x7871F0`) answers the object itself.
    #[test]
    fn equals_follows_the_exe_for_nan_and_plain_objects() {
        let mut p = player(vec![vec![]]);
        assert!(p.equals(&Value::Number(f64::NAN), &Value::Number(f64::NAN)).unwrap());
        assert!(!p.equals(&Value::Number(f64::NAN), &Value::Number(1.0)).unwrap());
        let object = Value::Object(p.new_object());
        assert!(!p.equals(&object, &Value::Str("[object Object]".into())).unwrap());
        assert!(!p.equals(&Value::Number(0.0), &object).unwrap());
        assert!(p.equals(&object, &object.clone()).unwrap());
    }

    /// The built-in `valueOf`s: an array's is its join (`0x78DA30`), a Date's its time (`0x7B8EA0`), and a function's
    /// `ToString` is `[type Function]` (`0x760AC0`).
    #[test]
    fn built_in_value_of_and_to_string_follow_the_exe() {
        let mut p = player(vec![vec![]]);
        let array = p.new_array(vec![Value::Number(1.0), Value::Number(2.0)]);
        assert!(p.equals(&array, &Value::Str("1,2".into())).unwrap());
        let date = p.date_object(5.0);
        assert!(p.equals(&date, &Value::Number(5.0)).unwrap());
        let function = p.native(|_, _, _| Ok(Value::Undefined));
        assert_eq!(&*p.to_text(&function).unwrap(), "[type Function]");
    }

    /// `0x761640` joins the `ToPrimitive`s when either is a string, so Increment of the string "5" is "51"; `0x761B60`
    /// compares the `ToPrimitive`s.
    #[test]
    fn add_and_less_take_the_primitive_of_each_side() {
        let mut p = player(vec![vec![]]);
        let joined = p.add(&Value::Str("5".into()), &Value::Number(1.0)).unwrap();
        assert!(matches!(joined, Value::Str(s) if &*s == "51"));
        let array = p.new_array(vec![Value::Number(7.0)]);
        let text = p.add(&array, &Value::Number(1.0)).unwrap();
        assert!(matches!(text, Value::Str(s) if &*s == "71"));
        // A plain object stays an object, and its ToString is what joins.
        let object = Value::Object(p.new_object());
        let text = p.add(&object, &Value::Str("!".into())).unwrap();
        assert!(matches!(text, Value::Str(s) if &*s == "[object Object]!"));
    }

    /// A `toString` that answers its own object meets the guard of `0x771880`: the text is `[type Object]`.
    #[test]
    fn to_string_of_itself_is_type_object() {
        let mut p = player(vec![vec![]]);
        let object = p.new_object();
        let myself = p.native(|_, this, _| Ok(this.clone()));
        object.set("toString", myself);
        assert_eq!(&*p.to_text(&Value::Object(object)).unwrap(), "[type Object]");
        assert!(p.stringing.is_empty());
    }

    /// A `toString` that answers a new object with the same `toString` ends the script, not the stack.
    #[test]
    fn to_string_of_ever_new_objects_stops_the_script() {
        let mut p = player(vec![vec![]]);
        let object = p.new_object();
        let again = p.native(|p, this, _| {
            let Value::Object(this) = this else { return Err("not an object".into()) };
            let next = p.new_object();
            next.set("toString", this.get("toString").ok_or("no toString")?);
            Ok(Value::Object(next))
        });
        object.set("toString", again);
        let error = p.to_text(&Value::Object(object)).expect_err("the recursion is bounded");
        assert_eq!(error, "toString recursion too deep");
        assert!(p.stringing.is_empty());
    }

    #[test]
    fn number_text_is_flash_shaped() {
        assert_eq!(number_text(5.0), "5");
        assert_eq!(number_text(0.5), "0.5");
        assert_eq!(number_text(f64::NAN), "NaN");
    }
}

/// `ToPrimitive` `0x762090` against the exe's own bytes, run on the running game's environment and on live or made
/// objects (the specs say which). Each row's inputs say what object it is; the port's value is built from them, and the
/// answer is compared with the exe's result value. The exe's answer strings are nodes of the live string table, named by
/// their address (read from the dump with `dump-read`: each node's first word points at the text given here).
///
/// Not built here, so their rows are skipped and counted: an object whose class text is a Boolean's or a String's (the
/// player makes no such wrapper object).
#[cfg(test)]
mod fn_vectors_flash_toprim {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};
    use mercs2_formats::gfx_def::{Control, MovieDef, Place, Timeline};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    const NODES: [(u32, &str); 8] = [
        (0x1EAC1A40, "valueOf"),
        (0x1EAC1A70, "toString"),
        (0x1EAC1AA0, "[object Object]"),
        (0x1EAC1B00, "[type Function]"),
        (0x1EAC1D58, "false"),
        (0x1EAC1D70, "true"),
        (0x1EAC1DA0, "undefined"),
        (0x1EAC2058, "Date"),
    ];
    /// The image's `GetTextValue` implementations a row's vtable holds.
    const NO_TEXT: u32 = 0x0081_1D30;
    const DATE_TEXT: u32 = 0x007B_8870;
    /// The stubs, in the specs' order.
    const FINDS_NOTHING: u32 = 0x0D20_0000;
    const FINDS_MEMBER: u32 = 0x0D20_0010;
    const FINDS_SECOND: u32 = 0x0D20_0020;

    fn word(block: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(block[at..at + 4].try_into().expect("a word is 4 bytes"))
    }

    fn text_of(node: u32) -> &'static str {
        NODES.iter().find(|(at, _)| *at == node).unwrap_or_else(|| panic!("an unknown string node {node:#x}")).1
    }

    /// A player with one clip, `_level0.b`.
    fn player() -> (Player, ClipId) {
        let mut def = MovieDef { stage: [0, 12800, 0, 7200], frame_rate: 30.0, ..MovieDef::default() };
        def.characters.insert(2, mercs2_formats::gfx_def::Character::Sprite(Timeline { declared_frames: 1, frames: vec![vec![]], ..Timeline::default() }));
        def.timeline = Timeline {
            declared_frames: 1,
            frames: vec![vec![Control::Place(Place { depth: 1, character: Some(2), name: Some("b".into()), ..Place::default() })]],
            ..Timeline::default()
        };
        let p = Player::new(Movie::new(Rc::new(def)).expect("movie")).expect("player");
        let (_, child) = p.movie.find_child(p.movie.root, "b").expect("find").expect("the clip is placed");
        let Node::Clip(b) = child.node else { panic!("b is a clip") };
        (p, b)
    }

    /// The port's answer must be the exe's result value; `object` is what an exe object answer stands for.
    fn same(port: &Value, exe: &[u8], object: Option<&Obj>, what: &str) {
        match (exe[0], port) {
            (0, Value::Undefined) | (1, Value::Null) => {}
            (2, Value::Bool(b)) => assert_eq!(*b, exe[4] != 0, "{what}"),
            (3, Value::Number(n)) => {
                assert_eq!(n.to_bits(), u64::from_le_bytes(exe[8..16].try_into().expect("a double is 8 bytes")), "{what}")
            }
            (4, Value::Str(s)) => assert_eq!(&**s, text_of(word(exe, 4)), "{what}"),
            (5, Value::Object(o)) => assert!(object.is_some_and(|want| want.same(o)), "{what}: another object"),
            (kind, port) => panic!("{what}: the exe answers type {kind}, the port {port:?}"),
        }
    }

    fn vectors(text: &str, cases: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00762090"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert_eq!(v.cases.len(), cases, "the rows of the spec");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returns");
        v
    }

    #[test]
    fn fn_00762090_live_copies_a_primitive_and_calls_a_live_objects_value_of() {
        let v = vectors(include_str!("../tests/fn_vectors/00762090_live.vec"), 10);
        let (mut p, _) = player();
        // `MovieClip.prototype` and `Object.prototype` of the running game (the spec's addresses).
        let (clip_proto, object_proto) = (p.clip_proto.clone(), p.object_proto.clone());
        let mut objects = 0;
        for c in v.cases.iter() {
            // Inputs in the spec's order: heap, v, pv, result, env.
            let value = c.inputs[1].as_slice();
            let what = format!("case {}: {value:02x?}", c.index);
            let (port, object) = match value[0] {
                0 => (Value::Undefined, None),
                1 => (Value::Null, None),
                2 => (Value::Bool(value[4] != 0), None),
                3 => (Value::Number(f64::from_bits(u64::from_le_bytes(value[8..16].try_into().expect("a double")))), None),
                4 => (Value::Str(text_of(word(value, 4)).into()), None),
                5 => {
                    objects += 1;
                    let o = match word(value, 4) {
                        0x1F29_3E40 => clip_proto.clone(),
                        0x1EC3_E2C0 => object_proto.clone(),
                        other => panic!("{what}: an unknown live object {other:#x}"),
                    };
                    (Value::Object(o.clone()), Some(o))
                }
                other => panic!("{what}: type {other}"),
            };
            let answer = p.primitive_of(&port).expect("to primitive");
            same(&answer, &c.outputs[0], object.as_ref(), &what);
        }
        assert_eq!(objects, 2);
    }

    #[test]
    fn fn_00762090_fall_takes_the_class_text_or_to_string_without_a_value_of() {
        let v = vectors(include_str!("../tests/fn_vectors/00762090_fall.vec"), 11);
        let (mut p, _) = player();
        let (mut compared, mut skipped) = (0, 0);
        for c in v.cases.iter() {
            // Inputs in the spec's order: heap, strings, vt, obj, v, pv, result, env.
            let (vt, value) = (c.inputs[2].as_slice(), c.inputs[4].as_slice());
            let (text, member, kind) = (word(vt, 4), word(vt, 0x2C), value[0]);
            let what = format!("case {}: type {kind}, text {text:#x}, member {member:#x}", c.index);
            if text != NO_TEXT && text != DATE_TEXT {
                skipped += 1;
                continue;
            }
            let object = match kind {
                5 if text == DATE_TEXT => Obj::new(None, Kind::Date(0.0)),
                5 => Obj::new(None, Kind::Plain),
                7 => Obj::new(None, Kind::Native(|_, _, _| Ok(Value::Undefined))),
                other => panic!("{what}: type {other}"),
            };
            match member {
                // A function's `toString` is never looked up: one that would answer otherwise is left unused.
                FINDS_NOTHING if kind == 7 => {
                    let other = p.native(|_, _, _| Ok(Value::Str("valueOf".into())));
                    object.set("toString", other);
                }
                FINDS_NOTHING => {}
                FINDS_MEMBER => object.set("valueOf", Value::Undefined),
                FINDS_SECOND => object.set("toString", Value::Undefined),
                other => panic!("{what}: an unknown stub {other:#x}"),
            }
            // The exe asks for `valueOf`, and for `toString` only for an object with neither a member nor a class text.
            let asked = 1 + usize::from(kind == 5 && member != FINDS_MEMBER && text == NO_TEXT);
            // A `calls` capture starts with their number.
            assert_eq!(word(&c.outputs[1], 0) as usize, asked, "{what}: members asked for");
            let answer = p.primitive_of(&Value::Object(object)).expect("to primitive");
            same(&answer, &c.outputs[0], None, &what);
            compared += 1;
        }
        assert_eq!((compared, skipped), (7, 4));
    }

    /// `00761820_live.vec`: `==` on the rows that need the environment (strings, objects against primitives).
    #[test]
    fn fn_00761820_live_strings_and_objects_with_the_live_environment() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/00761820_live.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00761820"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert_eq!(v.cases.len(), 15, "the rows of the spec");
        let (mut p, _) = player();
        let (clip_proto, object_proto) = (p.clip_proto.clone(), p.object_proto.clone());
        let value = |block: &[u8]| match block[0] {
            2 => Value::Bool(block[4] != 0),
            3 => Value::Number(f64::from_bits(u64::from_le_bytes(block[8..16].try_into().expect("a double")))),
            4 => Value::Str(text_of(word(block, 4)).into()),
            5 => Value::Object(match word(block, 4) {
                0x1F29_3E40 => clip_proto.clone(),
                0x1EC3_E2C0 => object_proto.clone(),
                other => panic!("an unknown live object {other:#x}"),
            }),
            other => panic!("type {other}"),
        };
        for c in v.cases.iter() {
            assert!(c.end == End::Returned, "case {} must return", c.index);
            // Inputs in the spec's order: heap, strings, locale, ecx, env, s1.
            let (left, right) = (value(&c.inputs[3]), value(&c.inputs[5]));
            let port = p.equals(&left, &right).expect("equals");
            assert_eq!(port, c.outputs[0][0] != 0, "case {}: {left:?} == {right:?}", c.index);
        }
    }

    /// What each opcode gives for a clip on stage and for one that has left it. A live clip's `valueOf` answers the
    /// clip, so it is no string and no number; a removed one has no interface (`0x7620D6`) and its `ToPrimitive` is
    /// the path its handle holds (`0x762162`), which `ToString` also gives (`0x760D95`) and `==` compares
    /// (`0x761AEF`); `ToNumber` of a character is NaN whether it is there or not (`0x760F09`).
    #[test]
    fn every_operator_on_a_live_and_on_a_removed_clip() {
        let (mut p, clip) = player();
        let live = Value::Clip(clip);
        let text = |s: &str| Value::Str(s.into());
        let undefined = |v: Value| assert!(matches!(v, Value::Undefined), "{v:?}");
        let is_true = |v: Value| assert!(matches!(v, Value::Bool(true)), "{v:?}");
        let is_text = |v: Value, want: &str| assert!(matches!(&v, Value::Str(s) if &**s == want), "{v:?}");
        let nan = |v: Value| assert!(matches!(v, Value::Number(n) if n.is_nan()), "{v:?}");
        let run = |p: &mut Player, a: &Value| {
            [
                operate(p, 0x48, a.clone(), Some(text("_level0.c"))),
                operate(p, 0x67, a.clone(), Some(text("_level0.a"))),
                operate(p, 0x48, a.clone(), Some(Value::Number(1.0))),
                operate(p, 0x67, a.clone(), Some(Value::Number(1.0))),
                operate(p, 0x50, a.clone(), None),
                operate(p, 0x47, a.clone(), Some(Value::Number(1.0))),
                operate(p, 0x47, a.clone(), Some(text("x"))),
                operate(p, 0x49, a.clone(), Some(text("_level0.b"))),
                operate(p, 0x49, text("_level0.b"), Some(a.clone())),
                operate(p, 0x49, a.clone(), Some(Value::Number(1.0))),
                operate(p, 0x49, a.clone(), Some(a.clone())),
                operate(p, 0x4B, a.clone(), None),
                operate(p, 0x4A, a.clone(), None),
            ]
        };

        let [less_text, more_text, less, more, increment, add, join, eq_text, text_eq, eq_one, same, string, number] =
            run(&mut p, &live);
        [less_text, more_text, less, more].into_iter().for_each(undefined);
        nan(increment);
        nan(add);
        is_text(join, "_level0.bx");
        // A character on the left reads the right's `+4` as a handle (`0x761AEF`), so a string there is unequal.
        assert!(matches!(eq_text, Value::Bool(false)));
        is_true(text_eq);
        assert!(matches!(eq_one, Value::Bool(false)));
        is_true(same);
        is_text(string, "_level0.b");
        nan(number);

        let (depth, _) = p.movie.find_child(p.movie.root, "b").expect("find").expect("the clip is placed");
        p.movie.remove(p.movie.root, depth).expect("remove");
        let [less_text, more_text, less, more, increment, add, join, eq_text, text_eq, eq_one, same, string, number] =
            run(&mut p, &live);
        is_true(less_text);
        is_true(more_text);
        undefined(less);
        undefined(more);
        is_text(increment, "_level0.b1");
        is_text(add, "_level0.b1");
        is_text(join, "_level0.bx");
        assert!(matches!(eq_text, Value::Bool(false)));
        is_true(text_eq);
        assert!(matches!(eq_one, Value::Bool(false)));
        is_true(same);
        is_text(string, "_level0.b");
        nan(number);

        // A new clip of the same name is what the handle's path then names, and it is asked for its `valueOf`.
        let next = p.movie.empty_child(p.movie.root, "b", depth).expect("a new clip");
        let five = p.native(|_, _, _| Ok(Value::Number(5.0)));
        p.vars(next).set("valueOf", five);
        assert!(matches!(p.primitive_of(&live), Ok(Value::Number(n)) if n == 5.0));
    }

    /// A removed text field, and a clip removed with its parent, keep their paths too.
    #[test]
    fn a_removed_field_and_a_removed_childs_child_keep_their_paths() {
        let (mut p, clip) = player();
        let inner = p.movie.empty_child(clip, "c", 1).expect("a clip in b");
        let (depth, _) = p.movie.find_child(p.movie.root, "b").expect("find").expect("the clip is placed");
        p.movie.remove(p.movie.root, depth).expect("remove");
        assert!(matches!(p.primitive_of(&Value::Clip(inner)), Ok(Value::Str(s)) if &*s == "_level0.b.c"));

        let mut def = MovieDef { stage: [0, 12800, 0, 7200], frame_rate: 30.0, ..MovieDef::default() };
        def.characters.insert(3, mercs2_formats::gfx_def::Character::EditText(Default::default()));
        def.timeline = Timeline {
            declared_frames: 1,
            frames: vec![vec![Control::Place(Place { depth: 1, character: Some(3), name: Some("t".into()), ..Place::default() })]],
            ..Timeline::default()
        };
        let mut p = Player::new(Movie::new(Rc::new(def)).expect("movie")).expect("player");
        let root = p.movie.root;
        let (depth, _) = p.movie.find_child(root, "t").expect("find").expect("the field is placed");
        let field = Value::Field(root, depth);
        p.movie.remove(root, depth).expect("remove");
        assert!(matches!(p.primitive_of(&field), Ok(Value::Str(s)) if &*s == "_level0.t"));
        assert_eq!(&*p.to_text(&field).expect("to string"), "_level0.t");
        let path = Value::Str("_level0.t".into());
        assert!(!p.equals(&field, &path).expect("a character on the left"));
        assert!(p.equals(&path, &field).expect("a string on the left"));
    }

    /// Two instances without a name are two characters, on stage and off it.
    #[test]
    fn unnamed_siblings_are_not_equal() {
        let (mut p, clip) = player();
        let one = Value::Clip(p.movie.empty_child(clip, "", 1).expect("a clip in b"));
        let two = Value::Clip(p.movie.empty_child(clip, "", 2).expect("another"));
        for removed in [false, true] {
            if removed {
                p.movie.remove(clip, 1).expect("remove");
                p.movie.remove(clip, 2).expect("remove");
            }
            assert!(!p.equals(&one, &two).expect("equals"), "removed {removed}");
            assert!(p.equals(&one, &one.clone()).expect("equals"), "removed {removed}");
        }
    }

    /// `00762090_gone.vec`: a handle whose character pointer is null and whose path names nothing answers that path,
    /// and no member is asked for.
    #[test]
    fn fn_00762090_gone_gives_a_removed_character_its_path() {
        let v = vectors(include_str!("../tests/fn_vectors/00762090_gone.vec"), 2);
        for c in v.cases.iter() {
            // Inputs in the spec's order: heap, strings, handle, v, pv, result, env.
            let path = word(&c.inputs[2], 0xC);
            assert_eq!((c.outputs[0][0], word(&c.outputs[0], 4)), (4, path), "case {}: the handle's path", c.index);
            assert_eq!(word(&c.outputs[1], 0), 0, "case {}: no member asked for", c.index);
            let (mut p, clip) = player();
            let (depth, _) = p.movie.find_child(p.movie.root, "b").expect("find").expect("the clip is placed");
            p.movie.remove(p.movie.root, depth).expect("remove");
            let answer = p.primitive_of(&Value::Clip(clip)).expect("to primitive");
            assert!(matches!(&answer, Value::Str(s) if &**s == "_level0.b"), "case {}: {answer:?}", c.index);
        }
    }

    /// Run the opcode `op` on `a` and `b` (`b` absent for a one-operand opcode) held in two clip variables, and hand
    /// back what it pushed.
    fn operate(p: &mut Player, op: u8, a: Value, b: Option<Value>) -> Value {
        fn push_name(code: &mut Vec<u8>, name: &str) {
            code.push(0x96);
            code.extend((name.len() as u16 + 2).to_le_bytes());
            code.push(0);
            code.extend(name.as_bytes());
            code.push(0);
        }
        let root = p.movie.root;
        let mut code = Vec::new();
        push_name(&mut code, "r");
        push_name(&mut code, "a");
        code.push(0x1C);
        p.vars(root).set("a", a);
        if let Some(b) = b {
            p.vars(root).set("b", b);
            push_name(&mut code, "b");
            code.push(0x1C);
        }
        code.extend([op, 0x1D]);
        p.run_action(root, Rc::new(code)).expect("the opcode runs");
        p.vars(root).get("r").expect("the result is stored")
    }

    /// A value of the specs' 16-byte blocks; `object_proto` stands for the exe's `Object.prototype`.
    fn value_of_block(block: &[u8], object_proto: &Obj) -> Value {
        match block[0] {
            0 => Value::Undefined,
            1 => Value::Null,
            2 => Value::Bool(block[4] != 0),
            3 => Value::Number(f64::from_bits(u64::from_le_bytes(block[8..16].try_into().expect("a double")))),
            4 => Value::Str(text_of(word(block, 4)).into()),
            5 => {
                assert_eq!(word(block, 4), 0x1EC3_E2C0, "the only live object of these specs");
                Value::Object(object_proto.clone())
            }
            other => panic!("type {other}"),
        }
    }

    /// The typed add `0x761640` through Add2 `0x47`, and through Increment `0x50` on the rows that add 1. Four rows
    /// leave the emulator (they allocate with `VirtualAlloc`, which it does not model) and are not compared. A joined
    /// string is a new node of the exe's table, so its text is taken from the two inputs.
    #[test]
    fn fn_00761640_live_add_and_increment_run_as_opcodes() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/00761640_live.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00761640"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert_eq!(v.cases.len(), 11, "the rows of the spec");
        let (mut p, _) = player();
        let object_proto = p.object_proto.clone();
        let (mut compared, mut increments) = (0, 0);
        for c in v.cases.iter().filter(|c| c.end == End::Returned) {
            // Inputs in the spec's order: heap, strings, locale, a, pa, env, b.
            let (a, b) = (value_of_block(&c.inputs[3], &object_proto), value_of_block(&c.inputs[6], &object_proto));
            let exe = c.outputs[0].as_slice();
            let mut answers = vec![operate(&mut p, 0x47, a.clone(), Some(b.clone()))];
            if matches!(b, Value::Number(n) if n == 1.0) {
                answers.push(operate(&mut p, 0x50, a.clone(), None));
                increments += 1;
            }
            for port in answers {
                match (exe[0], port) {
                    (3, Value::Number(n)) => {
                        let want = f64::from_bits(u64::from_le_bytes(exe[8..16].try_into().expect("a double")));
                        // The exe's default NaN and the port's differ in the sign bit.
                        assert!(n.to_bits() == want.to_bits() || (n.is_nan() && want.is_nan()), "case {}: {n} {want}", c.index);
                    }
                    (4, Value::Str(s)) => {
                        let want = format!("{}{}", p.to_text(&a).expect("left"), p.to_text(&b).expect("right"));
                        assert_eq!(&*s, want, "case {}", c.index);
                    }
                    (kind, port) => panic!("case {}: the exe answers type {kind}, the port {port:?}", c.index),
                }
            }
            compared += 1;
        }
        assert_eq!((compared, increments), (7, 5));
    }

    /// The compare `0x761B60` through Less2 `0x48` (flag -1) and Greater `0x67` (flag 1). The two rows with an object
    /// leave the emulator (`VirtualAlloc`) and are not compared.
    #[test]
    fn fn_00761b60_live_less_and_greater_run_as_opcodes() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/00761b60_live.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00761b60"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert_eq!(v.cases.len(), 18, "the rows of the spec");
        let (mut p, _) = player();
        let object_proto = p.object_proto.clone();
        let mut compared = 0;
        for c in v.cases.iter().filter(|c| c.end == End::Returned) {
            // Inputs in the spec's order: heap, strings, locale, left, right, flag, env, result.
            let (left, right) = (value_of_block(&c.inputs[3], &object_proto), value_of_block(&c.inputs[4], &object_proto));
            let op = if word(&c.inputs[5], 0) == 1 { 0x67 } else { 0x48 };
            let exe = c.outputs[0].as_slice();
            match (exe[0], operate(&mut p, op, left, Some(right))) {
                (0, Value::Undefined) => {}
                (2, Value::Bool(b)) => assert_eq!(b, exe[4] != 0, "case {}", c.index),
                (kind, port) => panic!("case {}: the exe answers type {kind}, the port {port:?}", c.index),
            }
            compared += 1;
        }
        assert_eq!(compared, 16);
    }

    #[test]
    fn fn_00762090_chr_gives_a_character_its_path() {
        let v = vectors(include_str!("../tests/fn_vectors/00762090_chr.vec"), 3);
        for c in v.cases.iter() {
            // Inputs in the spec's order: heap, vt, chr, handle, v, pv, result, env.
            let (member, path) = (word(&c.inputs[1], 0x2C), word(&c.inputs[3], 0xC));
            let (mut p, clip) = player();
            // The row's character finds no member or one holding undefined, through no prototype.
            assert!(p.object_proto.delete("valueOf"));
            if member == FINDS_MEMBER {
                p.vars(clip).set("valueOf", Value::Undefined);
            }
            let answer = p.primitive_of(&Value::Clip(clip)).expect("to primitive");
            match (c.outputs[0][0], answer) {
                (0, Value::Undefined) => assert_eq!(member, FINDS_MEMBER, "case {}", c.index),
                // The exe's answer is the handle's path node; the port's path is its own clip's.
                (4, Value::Str(s)) => {
                    assert_eq!(word(&c.outputs[0], 4), path, "case {}: the handle's path", c.index);
                    assert_eq!(&*s, "_level0.b", "case {}", c.index);
                }
                (kind, port) => panic!("case {}: the exe answers type {kind}, the port {port:?}", c.index),
            }
        }
    }
}

/// `0x00761820` `GASValue::IsEqual` against the exe's own bytes: each vectors file is the exe's code run on 16-byte values
/// (type byte at +0, a boolean's byte or an object's or character's pointer at +4, a number's double at +8) with a NULL
/// environment; the test builds the port's [`Value`]s from the same bytes and compares the answer (`al`).
///
/// What the rows cannot hold, and the test skips (counted, and asserted to be few): a type byte the port has no value for
/// (8 and up), a character whose handle is null, a character on the left against an object or function (the exe reads that
/// value's pointer as a handle), and an object against a function holding one pointer. What the NULL environment keeps out
/// of the rows: a string, and an object on one side with a number, string or boolean on the other (those call `ToString`
/// and `ToPrimitive` through the environment, `0x760AC0` and `0x762090`), so those branches are read from the
/// disassembly and not run here.
#[cfg(test)]
mod fn_vectors_flash_fix_1 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};
    use mercs2_formats::gfx_def::{Character, Control, MovieDef, Place, Timeline};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The root clip of the test's movie.
    const ROOT: ClipId = 0;

    fn word(block: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(block[at..at + 4].try_into().expect("a word is 4 bytes"))
    }

    fn player() -> (Player, ClipId) {
        let mut def = MovieDef { stage: [0, 12800, 0, 7200], frame_rate: 30.0, ..MovieDef::default() };
        def.characters.insert(2, Character::Sprite(Timeline { declared_frames: 1, frames: vec![vec![]], ..Timeline::default() }));
        def.timeline = Timeline {
            declared_frames: 1,
            frames: vec![vec![Control::Place(Place { depth: 1, character: Some(2), name: Some("b".into()), ..Place::default() })]],
            ..Timeline::default()
        };
        let p = Player::new(Movie::new(Rc::new(def)).expect("movie")).expect("player");
        let (_, child) = p.movie.find_child(p.movie.root, "b").expect("find").expect("the clip is placed");
        let Node::Clip(b) = child.node else { panic!("b is a clip") };
        (p, b)
    }

    /// The port's value for a 16-byte exe value: `None` when the port has none.
    fn value_of(block: &[u8], object: &Obj) -> Option<Value> {
        Some(match block[0] {
            0 => Value::Undefined,
            1 => Value::Null,
            2 => Value::Bool(block[4] != 0),
            3 => Value::Number(f64::from_bits(u64::from_le_bytes(block[8..16].try_into().expect("a double is 8 bytes")))),
            4 => Value::Str("x".into()),
            5 | 7 => Value::Object(object.clone()),
            _ => return None,
        })
    }

    /// Run one vectors file; `heaps` = the inputs index of the heap behind the left and the right value's pointer. Returns
    /// (rows compared, rows skipped, true answers, false answers).
    fn run(text: &str, name: &str, heaps: [Option<usize>; 2]) -> (usize, usize, usize, usize) {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00761820"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut p, child) = player();
        let (mut compared, mut skipped, mut trues, mut falses) = (0, 0, 0, 0);
        for c in v.cases.iter() {
            assert!(c.end == End::Returned, "{name} case {} must return", c.index);
            let (l, r) = (&c.inputs[0], &c.inputs[2]);
            let (lt, rt) = (l[0], r[0]);
            // Two pointer words make one object when they are the same word.
            let object = Obj::new(None, Kind::Plain);
            let other = if word(l, 4) == word(r, 4) { object.clone() } else { Obj::new(None, Kind::Plain) };
            let same_pointer = word(l, 4) == word(r, 4);
            let unreal = (lt == 6 && !matches!(rt, 0..=3 | 6)) || (matches!((lt, rt), (5, 7) | (7, 5)) && same_pointer);
            // A character's handle word: the +0xC word of the heap its pointer names. A file without a heap for the side
            // has no character payload (the other value is undefined or null, and the exe reads nothing).
            let handle = |side: usize, block: &[u8]| -> Option<u32> {
                if block[0] != 6 {
                    return None;
                }
                match heaps[side] {
                    None => Some(0),
                    Some(i) if word(block, 4) != 0 => Some(word(&c.inputs[i], 12)),
                    Some(_) => None,
                }
            };
            let char_of = |side: usize, block: &[u8], other_side: Option<u32>| -> Option<Value> {
                // Two characters are the same when their handle words are; the second takes the child when they differ.
                let mine = handle(side, block)?;
                Some(Value::Clip(if side == 1 && other_side != Some(mine) { child } else { ROOT }))
            };
            let (left, right) = (
                if lt == 6 { char_of(0, l, None) } else { value_of(l, &object) },
                if rt == 6 { char_of(1, r, handle(0, l)) } else { value_of(r, &other) },
            );
            let (Some(left), Some(right)) = (left, right) else {
                skipped += 1;
                continue;
            };
            if unreal {
                skipped += 1;
                continue;
            }
            let port = p.equals(&left, &right).expect("equals");
            let exe = word(&c.outputs[0], 0) & 0xFF != 0;
            assert_eq!(port, exe, "{name} case {}: types {lt} {rt}, left {l:02x?}, right {r:02x?}", c.index);
            compared += 1;
            trues += usize::from(exe);
            falses += usize::from(!exe);
        }
        (compared, skipped, trues, falses)
    }

    /// Run one file and require that at least `percent` of its rows were compared (the rest hold a type byte of 8 and up, a
    /// state the port has no value for) and that both answers occurred (`some_true` / `some_false`: whether the file's
    /// rows can hold that answer at all).
    fn check(name: &str, text: &str, heaps: [Option<usize>; 2], percent: usize, some_true: bool, some_false: bool) {
        let rows = Vectors::parse(text).expect("parses").cases.len();
        let (compared, skipped, trues, falses) = run(text, name, heaps);
        assert!(compared * 100 >= rows * percent, "{name}: {compared} compared, {skipped} skipped of {rows}");
        assert!(!some_true || trues > 0, "{name}: no true row");
        assert!(!some_false || falses > 0, "{name}: no false row");
    }

    #[test]
    fn fn_00761820_num_undefined_null_boolean_number() {
        check("num", include_str!("../tests/fn_vectors/00761820_num.vec"), [None, None], 90, true, true);
    }

    #[test]
    fn fn_00761820_chr_number_or_boolean_against_a_character() {
        check("chr", include_str!("../tests/fn_vectors/00761820_chr.vec"), [None, Some(3)], 90, false, true);
    }

    #[test]
    fn fn_00761820_chl_a_character_against_a_number_or_boolean() {
        check("chl", include_str!("../tests/fn_vectors/00761820_chl.vec"), [Some(3), None], 90, false, true);
    }

    #[test]
    fn fn_00761820_obj_objects_functions_characters_distinct_pointers() {
        check("obj", include_str!("../tests/fn_vectors/00761820_obj.vec"), [Some(3), Some(4)], 70, false, true);
    }

    #[test]
    fn fn_00761820_same_objects_functions_characters_one_pointer() {
        check("same", include_str!("../tests/fn_vectors/00761820_same.vec"), [Some(3), Some(3)], 70, true, true);
    }

    #[test]
    fn fn_00761820_objn_two_objects_by_pointer_word() {
        check("objn", include_str!("../tests/fn_vectors/00761820_objn.vec"), [None, None], 90, true, true);
    }

    #[test]
    fn fn_00761820_fnn_two_functions_by_pointer_word() {
        check("fnn", include_str!("../tests/fn_vectors/00761820_fnn.vec"), [None, None], 90, true, true);
    }

    #[test]
    fn fn_00761820_nul_undefined_or_null_on_the_left() {
        check("nul", include_str!("../tests/fn_vectors/00761820_nul.vec"), [None, None], 10, true, true);
    }

    #[test]
    fn fn_00761820_nur_undefined_or_null_on_the_right() {
        check("nur", include_str!("../tests/fn_vectors/00761820_nur.vec"), [None, None], 10, true, true);
    }
}

/// `tests/fn_vectors/0076ab40.vec`: the exe's `GASActionBuffer::Execute` run on small action blocks (the spec says
/// what the environment is made of), and `007c0c20.vec`: its `GetLabeledFrame` with number translation. Each test
/// gives the port the same values and the same action bytes and compares what is left on the stack and what was
/// asked of the movie. The `movie_*` tests run the byte sequences of shipped movies.
#[cfg(test)]
mod fn_vectors_flash_ops {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_formats::gfx_def::{Character, Control, Cxform, MovieDef, Place, Timeline};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// Where the spec puts the value stack; the environment's top pointer is compared with it.
    const STACK: u32 = 0x019F_1300;
    /// The frames of the test movie's root.
    const FRAMES: u16 = 10;

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("a word is 4 bytes"))
    }

    fn vectors(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returns");
        v
    }

    /// The bytes of the input argument `name`.
    fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let at = v.header("args").expect("args header").split(',').position(|a| a.split(':').next() == Some(name));
        &c.inputs[at.expect("a named argument")]
    }

    /// One recorded call: the stub's name and each argument's word and the bytes behind it.
    type Call = (String, Vec<(u32, Vec<u8>)>);

    /// The `calls` output, laid out by the `# stub:` header lines.
    fn calls(v: &Vectors, output: &[u8]) -> Vec<Call> {
        let stubs: Vec<(String, Vec<usize>)> = v
            .header
            .iter()
            .filter(|(key, _)| key == "stub")
            .map(|(_, line)| {
                let name = line.split_whitespace().nth(1).expect("a stub's name").to_string();
                let args = line.split("args=").nth(1).unwrap_or("");
                let sizes = args.split(',').filter(|a| !a.is_empty()).map(|a| a.rsplit(':').next().and_then(|n| n.parse().ok()).unwrap_or(0));
                (name, sizes.collect())
            })
            .collect();
        let count = word(output, 0);
        assert!(count <= 64, "a row records a handful of calls");
        let mut at = 4;
        (0..count)
            .map(|_| {
                let (name, sizes) = &stubs[word(output, at) as usize];
                at += 8;
                let args = sizes
                    .iter()
                    .map(|&size| {
                        let out = (word(output, at), output[at + 4..at + 4 + size].to_vec());
                        at += 4 + size;
                        out
                    })
                    .collect();
                (name.clone(), args)
            })
            .collect()
    }

    fn player(frames: Vec<Control>, labels: &[(&str, u16)]) -> Player {
        let mut def = MovieDef { stage: [0, 12800, 0, 7200], frame_rate: 30.0, ..MovieDef::default() };
        let frames_of_thing = (0..FRAMES).map(|_| Vec::new()).collect();
        def.characters.insert(2, Character::Sprite(Timeline { declared_frames: FRAMES, frames: frames_of_thing, ..Timeline::default() }));
        def.exports.insert("thing".into(), 2);
        def.timeline.frames = (0..FRAMES).map(|_| Vec::new()).collect();
        def.timeline.frames[0] = frames;
        def.timeline.labels = labels.iter().map(|(name, at)| (name.to_string(), *at)).collect();
        Player::new(Movie::new(Rc::new(def)).expect("movie")).expect("player")
    }

    fn placed(depth: u16, name: &str) -> Control {
        Control::Place(Place { depth, character: Some(2), name: Some(name.into()), ..Place::default() })
    }

    fn push(code: &mut Vec<u8>, kind: u8, data: &[u8]) {
        code.push(0x96);
        code.extend((data.len() as u16 + 1).to_le_bytes());
        code.push(kind);
        code.extend(data);
    }

    fn push_str(code: &mut Vec<u8>, s: &str) {
        push(code, 0, &[s.as_bytes(), &[0]].concat());
    }

    fn push_int(code: &mut Vec<u8>, n: i32) {
        push(code, 7, &n.to_le_bytes());
    }

    /// Run `code` on the root's timeline with `register1` in register 1, as a frame script does.
    fn run(p: &mut Player, register1: Value, code: Vec<u8>) -> Value {
        run_with(p, register1, Value::Undefined, code)
    }

    fn run_with(p: &mut Player, register1: Value, register2: Value, code: Vec<u8>) -> Value {
        let end = code.len();
        let clip = p.movie.root;
        let mut frame = Activation {
            code: Rc::new(code),
            pc: 0,
            end,
            pool: Rc::new(Vec::new()),
            registers: vec![Value::Undefined, register1, register2, Value::Undefined],
            scope: Vec::new(),
            function: false,
            this: Value::Clip(clip),
            clip,
        };
        p.run(&mut frame).expect("the block runs")
    }

    /// One row of `0076ab40.vec`: the action bytes without their `End`, the string the spec made, what the exe left.
    struct Row {
        index: u32,
        actions: Vec<u8>,
        text: String,
        top: Vec<u8>,
        /// The values the exe left on the stack, and the top one.
        depth: u32,
        left: Vec<u8>,
        calls: Vec<Call>,
    }

    fn rows(select: impl Fn(u8) -> bool) -> (Vectors, Vec<(Row, usize)>) {
        let v = vectors(include_str!("../tests/fn_vectors/0076ab40.vec"), "0x0076ab40");
        let mut out = Vec::new();
        for (i, c) in v.cases.iter().enumerate() {
            let length = word(input(&v, c, "a_len"), 0) as usize;
            assert!((1..=16).contains(&length), "case {i}: the code buffer holds 16 bytes");
            let code = &input(&v, c, "code")[..length];
            if !select(code[0]) {
                continue;
            }
            let size = word(input(&v, c, "strobj"), 20) as usize;
            assert!(size <= 32, "case {i}: the chars buffer holds 32 bytes");
            let pointer = word(&c.outputs[1], 0);
            assert!(pointer == STACK + 0x10 || pointer == STACK + 0x20, "case {i}: the stack holds one or two values");
            let at = (pointer - STACK) as usize;
            let row = Row {
                index: c.index,
                actions: code[..length - 1].to_vec(),
                text: String::from_utf8(input(&v, c, "chars")[..size].to_vec()).expect("the case's string is UTF-8"),
                top: input(&v, c, "top").to_vec(),
                depth: (pointer - STACK) / 0x10,
                left: c.outputs[2][at..at + 16].to_vec(),
                calls: calls(&v, &c.outputs[0]),
            };
            out.push((row, i));
        }
        (v, out)
    }

    /// The port's stack after `row`'s actions, top first and ending in the sentinel; `top` is pushed by `push_top`.
    /// `Value::Undefined` when the block ended before the tail ran.
    fn stack_after(p: &mut Player, row: &Row, register1: Value, push_top: impl FnOnce(&mut Vec<u8>)) -> Value {
        let mut code = Vec::new();
        push_str(&mut code, "sentinel");
        // The string comes from register 2: a pushed string cannot hold a NUL.
        push(&mut code, 4, &[2]);
        push_top(&mut code);
        code.extend(&row.actions);
        push_int(&mut code, row.depth as i32 + 1);
        code.extend([0x42, 0x3E]);
        run_with(p, register1, Value::Str(row.text.as_str().into()), code)
    }

    /// The stack array's items; checks the port holds as many values as the exe did.
    fn items(row: &Row, stack: &Value) -> Vec<Value> {
        let Value::Object(o) = stack else { panic!("case {}: the block ran to its end, got no array", row.index) };
        let items = match &o.0.borrow().kind {
            Kind::Array(items) => items.clone(),
            _ => panic!("case {}: an array", row.index),
        };
        assert!(matches!(items.last(), Some(Value::Str(s)) if &**s == "sentinel"), "case {}: the stack's depth differs", row.index);
        items
    }

    fn number(v: &Value) -> f64 {
        match v {
            Value::Number(n) => *n,
            _ => panic!("not a number"),
        }
    }

    #[test]
    fn fn_0076ab40_string_length() {
        let (_, rows) = rows(|op| op == 0x14);
        assert_eq!(rows.len(), 6);
        for (row, _) in &rows {
            assert_eq!((row.left[0], !row.calls.is_empty()), (3, true), "case {}: the exe leaves a number", row.index);
            let mut p = player(vec![], &[]);
            let undefined = row.top[0] == 0;
            let stack = stack_after(&mut p, row, Value::Undefined, |code| {
                if undefined {
                    push(code, 3, &[]);
                } else {
                    push(code, 4, &[2]);
                }
            });
            let exe = f64::from_le_bytes(row.left[8..16].try_into().expect("a double"));
            assert_eq!(number(&items(row, &stack)[0]), exe, "case {}: length of {:?}", row.index, row.text);
        }
    }

    #[test]
    fn fn_0076ab40_no_handler() {
        let (_, rows) = rows(no_handler);
        assert_eq!(rows.len(), 25);
        for (row, _) in &rows {
            let mut p = player(vec![], &[]);
            let stack = stack_after(&mut p, row, Value::Undefined, |code| push(code, 4, &[2]));
            let exe = f64::from_le_bytes(row.left[8..16].try_into().expect("a double"));
            assert_eq!(row.left[0], 3, "case {}: the StringLength behind it ran", row.index);
            assert_eq!(number(&items(row, &stack)[0]), exe, "case {}: opcode 0x{:02X}", row.index, row.actions[0]);
        }
    }

    /// The strings the exe hashed, in order: each component and substring it cut.
    fn hashed(calls: &[Call]) -> Vec<String> {
        calls
            .iter()
            .filter(|(name, _)| name == "hash")
            .map(|(_, a)| {
                let length = a[1].0 as usize;
                assert!(length <= a[0].1.len(), "a recorded string fits the 16 recorded bytes");
                String::from_utf8(a[0].1[..length].to_vec()).expect("UTF-8")
            })
            .collect()
    }

    /// The argument word `at` of the call to `stub`, when the row made one.
    fn argument(calls: &[Call], stub: &str, at: usize) -> Option<u32> {
        calls.iter().find(|(name, _)| name == stub).map(|(_, a)| a[at].0)
    }

    #[test]
    fn fn_0076ab40_goto_frame2_of_a_string() {
        /// The exe's address of the clip every path lookup answers.
        const LOOKED_UP: u32 = 0x019F_0300;
        let (_, rows) = rows(|op| op == 0x9F);
        let rows: Vec<_> = rows.into_iter().filter(|(row, _)| row.top[0] == 4).collect();
        assert_eq!(rows.len(), 5);
        for (row, _) in &rows {
            let flags = row.actions[3];
            let bias = if flags & 2 != 0 { u32::from(u16::from_le_bytes([row.actions[4], row.actions[5]])) } else { 0 };
            let this = argument(&row.calls, "labeled_frame", 0).expect("the label is asked for");
            // The stubbed `GetLabeledFrame` leaves frame 0, so the exe's frame is the bias.
            assert_eq!(argument(&row.calls, "goto_frame", 1), Some(bias), "case {}", row.index);
            let state = argument(&row.calls, "set_play_state", 1).expect("a goto sets the state");
            let frame_text = row.text.rsplit(':').next().expect("a frame text");
            if row.text.contains(':') {
                assert_eq!(hashed(&row.calls).last().map(String::as_str), Some(frame_text), "case {}", row.index);
            }
            let mut p = player(vec![], &[]);
            let root = p.movie.root;
            let a = p.movie.attach(root, "thing", "a", 1).expect("attach").expect("a clip");
            let target = if this == LOOKED_UP && !row.text.starts_with('/') { a } else { root };
            let other = if target == a { root } else { a };
            p.movie.clip_mut(target).expect("target").playing = state != 0;
            let stack = stack_after(&mut p, row, Value::Undefined, |code| push(code, 4, &[2]));
            assert!(matches!(&items(row, &stack)[0], Value::Str(s) if **s == *row.text), "case {}: pop", row.index);
            let clip = p.movie.clip(target).expect("target");
            // "3" is frame 2; the bias the exe added is added here too.
            assert_eq!((clip.frame, clip.playing), (2 + bias as u16, state == 0), "case {}: {}", row.index, row.text);
            assert_eq!(p.movie.clip(other).expect("other").frame, 0, "case {}: {}", row.index, row.text);
        }
    }

    #[test]
    fn fn_0076ab40_remove_sprite_of_a_path() {
        let (v, rows) = rows(|op| op == 0x25);
        let rows: Vec<_> = rows.into_iter().filter(|(row, _)| row.top[0] == 4).collect();
        assert_eq!(rows.len(), 4);
        let (mut removed, mut refused) = (0, 0);
        for (row, i) in &rows {
            let depth = word(input(&v, &v.cases[*i], "sprite"), 0x18) as i32;
            let mut p = if (0..0x4000).contains(&depth) { player(vec![placed(depth as u16, "a")], &[]) } else { player(vec![], &[]) };
            let root = p.movie.root;
            if depth >= 0x4000 {
                p.movie.script_child(root, 2, "a", depth - 0x4000, Matrix::IDENTITY, Cxform::IDENTITY).expect("child");
            }
            let stack = stack_after(&mut p, row, Value::Undefined, |code| push(code, 4, &[2]));
            let child = p.movie.find_child(root, "a").expect("find").is_some();
            if argument(&row.calls, "remove_clip", 0).is_some() {
                assert!(!child, "case {}: {} is removed", row.index, row.text);
                let exe = f64::from_le_bytes(row.left[8..16].try_into().expect("a double"));
                assert_eq!(number(&items(row, &stack)[0]), exe, "case {}: the block goes on", row.index);
                removed += 1;
            } else {
                assert!(row.calls.iter().any(|(name, _)| name == "log_clip"), "case {}", row.index);
                assert_eq!(child, depth >= 0, "case {}: nothing is removed", row.index);
                assert!(matches!(stack, Value::Undefined), "case {}: the block ends", row.index);
                assert!(p.log.iter().any(|l| l.contains("depth must be >= 0")), "case {}", row.index);
                refused += 1;
            }
        }
        assert_eq!((removed, refused), (2, 2));
    }

    /// `00771140.vec`: the exe's target path function on paths, its lookups answering every name, or none.
    #[test]
    fn fn_00771140_path_components() {
        let v = vectors(include_str!("../tests/fn_vectors/00771140.vec"), "0x00771140");
        const START: u32 = 0x019F_0100;
        const ROOT_CLIP: u32 = 0x019F_0180;
        const FOUND: u32 = 0x019F_0200;
        assert_eq!(v.cases.len(), 23);
        for c in &v.cases {
            let size = word(input(&v, c, "strobj"), 0x14) as usize;
            assert!(size <= 32, "case {}: the path buffer holds 32 bytes", c.index);
            let path = std::str::from_utf8(&input(&v, c, "path")[..size]).expect("UTF-8");
            let exe = word(&c.outputs[0], 0);
            let calls = calls(&v, &c.outputs[1]);
            // Every component the exe looked up: the hashed string just before each lookup.
            let mut names = Vec::new();
            let mut last = String::new();
            for call in &calls {
                match call.0.as_str() {
                    "hash" => last = hashed(std::slice::from_ref(call)).remove(0),
                    "relative_found" | "relative_nothing" => names.push(last.clone()),
                    _ => {}
                }
            }
            let logged = calls.iter().filter(|(name, _)| name == "log_error").count();
            let mut p = player(vec![], &[]);
            let root = p.movie.root;
            let start = p.movie.empty_child(root, "s", 0).expect("start");
            // The port's clips: the chain of names the exe looked up, none of them when the lookups answer nothing.
            let mut end = if path.starts_with('/') { root } else { start };
            if exe != 0 {
                for (depth, name) in names.iter().enumerate() {
                    end = p.movie.empty_child(end, name, depth as i32 + 1).expect("a component");
                }
            }
            let got = p.target_of(start, path).expect("target_of");
            let expected = match exe {
                0 => None,
                START => Some(start),
                ROOT_CLIP => Some(root),
                FOUND => Some(end),
                other => panic!("case {}: target {other:#x}", c.index),
            };
            assert!(
                matches!((&got, expected), (None, None)) || matches!((&got, expected), (Some(Value::Clip(g)), Some(e)) if *g == e),
                "case {}: {path:?} with lookups {names:?}",
                c.index
            );
            assert_eq!(p.log.len(), logged, "case {}: {path:?} logs", c.index);
        }
    }

    /// The path branches no vector reaches, read from the exe: the empty path (`0x77115A`, the current target), and
    /// `this`, `_parent`, `..`, `_root`, `_levelN` and a text field, which `GetRelativeTarget` `0x793420` answers.
    #[test]
    fn target_names_read_from_the_exe() {
        let mut p = player(vec![], &[]);
        let root = p.movie.root;
        let a = p.movie.empty_child(root, "a", 0).expect("a");
        let b = p.movie.empty_child(a, "b", 0).expect("b");
        for (path, expected) in [("", b), ("this", b), ("_parent", a), ("_root", root), ("_level0", root), ("_parent/_parent", root)] {
            let got = p.target_of(b, path).expect("target_of");
            assert!(matches!(got, Some(Value::Clip(g)) if g == expected), "{path:?}");
        }
        assert!(p.target_of(root, "_parent").expect("target_of").is_none());
        // ".." is one component: its two dots are not separators.
        assert!(matches!(p.target_of(b, "..").expect("target_of"), Some(Value::Clip(g)) if g == a));
    }

    /// An empty path names the current clip: `":label"` moves it and `RemoveSprite ""` acts on it.
    #[test]
    fn an_empty_path_is_the_current_clip() {
        let mut p = player(vec![], &[("there", 4)]);
        let root = p.movie.root;
        let mut code = Vec::new();
        push_str(&mut code, ":there");
        code.extend([0x9F, 1, 0, 0]);
        run(&mut p, Value::Undefined, code);
        assert_eq!(p.movie.clip(root).expect("root").frame, 4);
        // The current clip is the root, which RemoveSprite refuses, ending the block.
        let mut code = Vec::new();
        push_str(&mut code, "");
        code.push(0x25);
        push_str(&mut code, "after");
        code.push(0x3E);
        assert!(matches!(run(&mut p, Value::Undefined, code), Value::Undefined));
        assert!(p.log.iter().any(|l| l.contains("depth must be >= 0")));
    }

    #[test]
    fn fn_0076ab40_goto_frame2() {
        let (_, rows) = rows(|op| op == 0x9F);
        let rows: Vec<_> = rows.into_iter().filter(|(row, _)| row.top[0] != 4).collect();
        assert_eq!(rows.len(), 20);
        let (mut gone, mut popped) = (0, 0);
        for (row, _) in &rows {
            let flags = row.actions[3];
            let goto = row.calls.iter().find(|(name, _)| name == "goto_frame").map(|(_, a)| a[1].0 as i32);
            let state = row.calls.iter().find(|(name, _)| name == "set_play_state").map(|(_, a)| a[1].0);
            assert_eq!(goto.is_some(), state.is_some());
            let mut p = player(vec![], &[]);
            let root = p.movie.root;
            // Start in the state the call would change.
            let before = flags & 1 == 0;
            p.movie.clip_mut(root).expect("root").playing = before;
            let (kind, value) = (row.top[0], f64::from_le_bytes(row.top[8..16].try_into().expect("a double")));
            let stack = stack_after(&mut p, row, Value::Undefined, |code| match kind {
                // A pushed double has its words swapped.
                3 => {
                    let b = value.to_le_bytes();
                    push(code, 6, &[b[4], b[5], b[6], b[7], b[0], b[1], b[2], b[3]]);
                }
                2 => push(code, 5, &[row.top[4]]),
                1 => push(code, 2, &[]),
                _ => push(code, 3, &[]),
            });
            // The slot below the popped value is what is left on top.
            assert!(matches!(&items(row, &stack)[0], Value::Str(s) if **s == *row.text), "case {}: pop", row.index);
            let clip = p.movie.clip(root).expect("root");
            match (goto, state) {
                (Some(frame), Some(state)) => {
                    // `GFxSprite::GotoFrame` 0x791630 clamps the signed frame to the timeline.
                    let expected = frame.clamp(0, i32::from(FRAMES) - 1) as u16;
                    assert_eq!((clip.frame, clip.playing), (expected, state == 0), "case {}: {value}", row.index);
                    gone += 1;
                }
                _ => {
                    assert_eq!((clip.frame, clip.playing), (0, before), "case {}: nothing happens", row.index);
                    popped += 1;
                }
            }
        }
        assert_eq!((gone, popped), (17, 3));
    }

    #[test]
    fn fn_0076ab40_remove_sprite() {
        let (v, rows) = rows(|op| op == 0x25);
        let rows: Vec<_> = rows.into_iter().filter(|(row, _)| row.top[0] != 4).collect();
        assert_eq!(rows.len(), 6);
        let (mut removed, mut refused, mut invalid) = (0, 0, 0);
        for (row, i) in &rows {
            let called = |stub: &str| row.calls.iter().any(|(name, _)| name == stub);
            let depth = word(input(&v, &v.cases[*i], "sprite"), 0x18) as i32;
            let clip_target = row.top[0] == 6;
            // Exe depth 0x4000 is the port's depth 0; -1 is the root's.
            let mut p = if (0..0x4000).contains(&depth) { player(vec![placed(depth as u16, "c")], &[]) } else { player(vec![], &[]) };
            let root = p.movie.root;
            if clip_target && depth >= 0x4000 {
                p.movie.script_child(root, 2, "c", depth - 0x4000, Matrix::IDENTITY, Cxform::IDENTITY).expect("child");
            }
            let target = if !clip_target {
                Value::Undefined
            } else if depth == -1 {
                Value::Clip(root)
            } else {
                let (_, child) = p.movie.find_child(root, "c").expect("find").expect("the clip is placed");
                let Node::Clip(id) = child.node else { panic!("a clip") };
                Value::Clip(id)
            };
            let kept = target.clone();
            let stack = stack_after(&mut p, row, target, |code| {
                if clip_target {
                    push(code, 4, &[1]);
                } else {
                    push_int(code, 4);
                }
            });
            if called("remove_clip") {
                let Value::Clip(id) = kept else { panic!("a clip") };
                assert!(!p.movie.exists(id), "case {}: removed", row.index);
                assert_eq!(row.left[0], 3);
                assert_eq!(number(&items(row, &stack)[0]), 3.0, "case {}: the block goes on", row.index);
                removed += 1;
            } else if called("log_clip") {
                let Value::Clip(id) = kept else { panic!("a clip") };
                assert!(p.movie.exists(id), "case {}: kept", row.index);
                // The exe's StringLength never ran: the value below is still the string, the target still above it.
                assert_eq!((row.depth, row.left[0]), (2, 6), "case {}", row.index);
                assert!(matches!(stack, Value::Undefined), "case {}: the block ends", row.index);
                let format = &row.calls.iter().find(|(name, _)| name == "log_clip").expect("logged").1[0].1;
                let format = String::from_utf8_lossy(format);
                let head = format.split('%').next().expect("a format");
                assert!(p.log.iter().any(|l| l.starts_with(head) && l.contains("depth must be >= 0")), "case {}: {:?}", row.index, p.log);
                refused += 1;
            } else {
                assert!(called("log_error"), "case {}", row.index);
                assert_eq!(number(&items(row, &stack)[0]), 3.0, "case {}: the block goes on", row.index);
                assert!(p.log.iter().any(|l| l.starts_with("Error: invalid path; neither string nor object")));
                invalid += 1;
            }
        }
        assert_eq!((removed, refused, invalid), (2, 3, 1));
    }

    #[test]
    fn fn_0076ab40_delete2() {
        let (v, rows) = rows(|op| op == 0x3B);
        assert_eq!(rows.len(), 3);
        for (row, i) in &rows {
            let case = &v.cases[*i];
            let has = word(input(&v, case, "target"), 0x64) == 0x019F_0A00;
            let deletes = word(input(&v, case, "sprite"), 0x64) == 0x019F_0D00;
            assert_eq!(row.left[0], 2, "case {}: the exe leaves a boolean", row.index);
            // Found and deletable: a variable of the clip. Found and kept: a member of the clip's prototype, which
            // its own delete cannot take. Not found: nothing.
            let mut p = player(vec![], &[]);
            let root = p.movie.root;
            if has && deletes {
                p.vars(root).set(&row.text, Value::Number(1.0));
            } else if has {
                p.clip_proto.set(&row.text, Value::Number(1.0));
                p.global.set(&row.text, Value::Number(2.0));
            }
            let mut code = Vec::new();
            push_str(&mut code, &row.text);
            code.extend(&row.actions);
            code.push(0x3E);
            let got = run(&mut p, Value::Undefined, code);
            assert!(matches!(got, Value::Bool(b) if b == (row.left[4] != 0)), "case {}: delete {}", row.index, row.text);
            assert_eq!(p.vars(root).get(&row.text).is_some(), has && !deletes, "case {}: what is left", row.index);
            assert_eq!(p.global.get(&row.text).is_some(), has && !deletes, "case {}: _global is not reached", row.index);
        }
    }

    /// A child's name is not a member of its clip (`GetMember` `0x7804D0` reads no display list), so `delete` of a
    /// name that a child and `_global` share takes the global one.
    #[test]
    fn delete2_passes_a_child_by_to_global() {
        let mut p = player(vec![placed(1, "kid")], &[]);
        let root = p.movie.root;
        p.global.set("kid", Value::Number(1.0));
        let mut code = Vec::new();
        push_str(&mut code, "kid");
        code.extend([0x3B, 0x3E]);
        assert!(matches!(run(&mut p, Value::Undefined, code), Value::Bool(true)));
        assert!(p.global.get("kid").is_none());
        assert!(p.movie.find_child(root, "kid").expect("find").is_some());
    }

    #[test]
    fn fn_007c0c20_labeled_frame() {
        let v = vectors(include_str!("../tests/fn_vectors/007c0c20.vec"), "0x007c0c20");
        let (mut numbers, mut labels, mut none) = (0, 0, 0);
        for c in &v.cases {
            let bytes = input(&v, c, "text");
            let length = bytes.iter().position(|b| *b == 0).expect("a terminated string");
            let text = std::str::from_utf8(&bytes[..length]).expect("UTF-8");
            let found = c.outputs[0][0] != 0;
            let looked_up = calls(&v, &c.outputs[1]).iter().any(|(name, _)| name == "find_label");
            // The movie has a label spelt as the text, at frame 7: the port finds it when it takes the label path.
            let mut p = player(vec![], &[(text, 7)]);
            let root = p.movie.root;
            let got = p.labeled_frame(root, text).expect("labeled frame");
            let expected = if looked_up {
                assert!(!found, "case {}: the stubbed lookup finds nothing", c.index);
                labels += 1;
                Some(7)
            } else if found {
                numbers += 1;
                Some(word(&c.outputs[2], 0) as i32)
            } else {
                none += 1;
                None
            };
            assert_eq!(got, expected, "case {}: {text:?}", c.index);
        }
        assert_eq!(numbers + labels + none, 31);
        assert!(numbers > 0 && labels > 0 && none > 0);
    }

    /// Database.gfx builds a label and plays from it: `... Add2, Push "back", Add2, GotoFrame2` with flags 1
    /// (43 sites, bytes `47 9F 01 00 01`).
    #[test]
    fn movie_database_goto_frame2_of_a_built_label() {
        let mut p = player(vec![], &[("_category2_3back", 6)]);
        let root = p.movie.root;
        p.movie.clip_mut(root).expect("root").playing = false;
        let mut code = Vec::new();
        push_str(&mut code, "_category2_");
        push_int(&mut code, 3);
        code.push(0x47);
        push_str(&mut code, "back");
        code.extend([0x47, 0x9F, 1, 0, 1]);
        run(&mut p, Value::Undefined, code);
        let clip = p.movie.clip(root).expect("root");
        assert_eq!((clip.frame, clip.playing), (6, true));
    }

    /// The same opcode with a target path before the frame.
    #[test]
    fn goto_frame2_takes_a_target_before_a_colon() {
        let mut p = player(vec![placed(1, "c")], &[("there", 4)]);
        let root = p.movie.root;
        for (text, at) in [("c:1", 0), ("_root:there", 4), ("_level0:3", 2), ("nobody:2", 0), ("c/..:2", 1)] {
            p.movie.goto(root, 0).expect("back");
            let mut code = Vec::new();
            push_str(&mut code, text);
            code.extend([0x9F, 1, 0, 0]);
            run(&mut p, Value::Undefined, code);
            assert_eq!(p.movie.clip(root).expect("root").frame, at, "{text}");
        }
    }

    /// fanfare_contract.gfx ends its count with `Push "onEnterFrame", Delete2, Pop` inside that handler.
    #[test]
    fn movie_fanfare_delete2_of_on_enter_frame() {
        let mut p = player(vec![], &[]);
        let root = p.movie.root;
        p.vars(root).set("onEnterFrame", Value::Number(1.0));
        let mut code = Vec::new();
        push_str(&mut code, "onEnterFrame");
        code.extend([0x3B, 0x17]);
        run(&mut p, Value::Undefined, code);
        assert!(p.vars(root).get("onEnterFrame").is_none());
    }

    /// fanfare_contract.gfx measures an array element: `GetMember, StringLength, DefineLocal`.
    #[test]
    fn movie_fanfare_string_length_of_a_description() {
        let mut p = player(vec![], &[]);
        let list = p.new_array(vec![Value::Str("Capture the officer.".into())]);
        let mut code = Vec::new();
        push_str(&mut code, "descriptionLength");
        push(&mut code, 4, &[1]);
        push_int(&mut code, 0);
        code.extend([0x4E, 0x14, 0x3C]);
        run(&mut p, list, code);
        let root = Value::Clip(p.movie.root);
        assert_eq!(number(&p.get_member(&root, "descriptionLength").expect("get")), 20.0);
    }

    /// store.gfx removes an attached icon by its clip value: `GetMember "icon_mc", RemoveSprite`.
    #[test]
    fn movie_store_remove_sprite_of_an_attached_icon() {
        let mut p = player(vec![placed(1, "iconholder_new2_mc")], &[]);
        let root = p.movie.root;
        let (_, holder) = p.movie.find_child(root, "iconholder_new2_mc").expect("find").expect("placed");
        let Node::Clip(holder) = holder.node else { panic!("a clip") };
        let icon = p.movie.attach(holder, "thing", "icon_mc", 1).expect("attach").expect("a clip");
        let mut code = Vec::new();
        push_str(&mut code, "iconholder_new2_mc");
        code.push(0x1C);
        push_str(&mut code, "icon_mc");
        code.extend([0x4E, 0x25]);
        run(&mut p, Value::Undefined, code);
        assert!(!p.movie.exists(icon));
        assert!(p.movie.exists(holder));
    }

    /// The string form of RemoveSprite resolves a path as `FindTarget` does, not through variables.
    #[test]
    fn remove_sprite_takes_a_target_path() {
        let mut p = player(vec![], &[]);
        let root = p.movie.root;
        let a = p.movie.empty_child(root, "a", 0).expect("a");
        let b = p.movie.empty_child(a, "b", 0).expect("b");
        p.vars(root).set("alias", Value::Clip(b));
        let mut code = Vec::new();
        push_str(&mut code, "alias");
        code.push(0x25);
        run(&mut p, Value::Undefined, code);
        assert!(p.movie.exists(b));
        let mut code = Vec::new();
        push_str(&mut code, "/a.b");
        code.push(0x25);
        run(&mut p, Value::Undefined, code);
        assert!(!p.movie.exists(b) && p.movie.exists(a));
    }
}
