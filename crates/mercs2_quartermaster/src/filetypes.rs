//! The files each contribution's file fields take, by extension: one table, read by a file picker to
//! filter what it lists and by the Workshop's Depot to choose a kind for a dropped file.
//!
//! A field is named as [`Contribution::sources`](crate::manifest::Contribution::sources) names it.
//! The extensions are the ones the field's reader accepts; most readers decide by content, so the
//! extension is how a file is offered, not how it is checked:
//!
//! - models: glTF only (`.glb`, or `.gltf` with its buffers beside it); `mercs2_formats::mesh_import`
//!   has no other reader.
//! - images: PNG (`build::read_png_rgba`, `sprite`).
//! - waves: RIFF/WAVE PCM (`sound`).
//! - movies: `GFX`/`CFX`/`FWS`/`CWS` streams (`mercs2_formats::gfx_stream`).
//! - Lua: source text.
//! - animation: a Havok packfile clip, and the raw `trnm` and `evnt` bodies
//!   (`mercs2_formats::anim_container`).
//! - shaders: `asm:` is assembly text, `blob:` bytecode (`shader`); the manifest key, not the
//!   extension, says which, so a shader field offers [`SHADER_ASM`] or [`SHADER_BLOB`] by its key.
//! - effect forms and fx edits: the extension picks the parser (`effect::read_form`, `fx`).
//! - world, entity and states files: YAML (`world`, `states`); JSON reads as YAML.
//! - string tables: line files (`build::string_edit_line`, `build::text_pair_line`).
//! - `add_level` streams end in `.pws` (`level`); `native_hook` plugins in `.asi` (`build`).
//! - `place_file` and `raw` take any file (no extension listed).

/// One file field of one kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileField {
    pub kind: &'static str,
    /// The field, as `Contribution::sources` names it.
    pub field: &'static str,
    /// The extensions offered, lower case, without the dot. Empty: any file.
    pub extensions: &'static [&'static str],
    /// A file of these extensions, on its own, makes this kind: the field is the kind's main file.
    /// A field that is not (a model's textures, a clip's `trnm`) joins a kind's main file instead.
    pub main: bool,
}

const GLTF: &[&str] = &["glb", "gltf"];
const PNG: &[&str] = &["png"];
const WAV: &[&str] = &["wav"];
const MOVIE: &[&str] = &["gfx", "cfx", "swf"];
const LUA: &[&str] = &["lua"];
const FORM: &[&str] = &["yaml", "yml", "json", "toml"];
const YAML: &[&str] = &["yaml", "yml"];
const ENTITIES: &[&str] = &["yaml", "yml", "json"];
/// What a shader field's `asm:` offers.
pub const SHADER_ASM: &[&str] = &["asm", "txt"];
/// What a shader field's `blob:` offers.
pub const SHADER_BLOB: &[&str] = &["sho", "bin", "fxo"];
const SHADER: &[&str] = &["asm", "txt", "sho", "bin", "fxo"];

const fn f(kind: &'static str, field: &'static str, extensions: &'static [&'static str], main: bool) -> FileField {
    FileField { kind, field, extensions, main }
}

/// Every file field of every kind.
pub const FILE_FIELDS: &[FileField] = &[
    f("add_outfit", "model", GLTF, true),
    f("add_outfit", "textures.diffuse", PNG, false),
    f("add_outfit", "textures.normal", PNG, false),
    f("add_outfit", "textures.specular", PNG, false),
    f("add_model", "model", GLTF, true),
    f("add_model", "textures.diffuse", PNG, false),
    f("add_model", "textures.normal", PNG, false),
    f("add_model", "textures.specular", PNG, false),
    f("add_tiny_geometry", "model", GLTF, true),
    f("add_texture", "image", PNG, true),
    f("replace_texture", "image", PNG, true),
    f("add_fx_sprite", "image", PNG, true),
    f("add_sound", "cues[].wave", WAV, true),
    f("replace_sound_bank", "cues[].wave", WAV, true),
    f("replace_sound_cue", "cue.wave", WAV, true),
    f("replace_sound_wave", "wave", WAV, true),
    f("add_movie", "movie", MOVIE, true),
    f("add_ui", "movie", MOVIE, true),
    f("patch_lua", "append", LUA, true),
    f("add_script", "source", LUA, true),
    f("replace_lua", "source", LUA, true),
    f("add_shop_item", "behaviour.script", LUA, false),
    f("add_animation", "clip", &["hkx"], true),
    f("add_animation", "trnm", &["trnm", "bin"], false),
    f("add_animation", "events", &["evnt", "bin"], false),
    f("replace_animation", "clip", &["hkx"], true),
    f("replace_animation", "trnm", &["trnm", "bin"], false),
    f("replace_animation", "events", &["evnt", "bin"], false),
    f("add_shader", "shader", SHADER, false),
    f("add_shader", "shader_low", SHADER, false),
    f("replace_shader", "shader", SHADER, false),
    f("replace_shader", "shader_low", SHADER, false),
    f("add_fx", "effect", FORM, true),
    f("replace_fx", "edits", FORM, true),
    f("edit_state_machine", "states", YAML, true),
    f("edit_world", "edits", YAML, true),
    f("add_placement", "entity", ENTITIES, true),
    f("add_layer", "entities", ENTITIES, true),
    f("edit_stringdb", "strings", &["txt"], true),
    f("add_stringdb_keys", "strings", &["txt"], true),
    f("add_language", "strings", &["strings", "txt"], true),
    f("replace_stringdb_text", "pairs", &["pairs", "txt"], true),
    f("add_level", "streams", &["pws"], true),
    f("level_asset", "rungs", &["ucfx"], false),
    f("native_hook", "plugin", &["asi"], true),
    f("add_runtime_dll", "dll", &["dll"], true),
    f("replace_phy2", "phy2", &["phy2"], true),
    f("replace_terrain_cell", "cell", &["bin", "ucfx"], false),
    f("place_file", "file", &[], false),
    f("raw", "payload", &[], false),
];

/// The row of `kind`'s `field`.
pub fn field(kind: &str, field: &str) -> Option<&'static FileField> {
    FILE_FIELDS.iter().find(|f| f.kind == kind && f.field == field)
}

/// The extensions `kind`'s `field` offers; empty for any file. `None`: the kind has no such field.
pub fn extensions(kind: &str, name: &str) -> Option<&'static [&'static str]> {
    field(kind, name).map(|f| f.extensions)
}

/// Does `f` take a file with extension `ext` (any case)? A field with no extensions listed takes any.
pub fn takes(f: &FileField, ext: &str) -> bool {
    f.extensions.is_empty() || f.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))
}

/// The main fields that list `ext` (any case): the kinds a file of that extension makes on its own,
/// in table order. A field taking any file is not listed: it would name every file.
pub fn main_fields_for(ext: &str) -> Vec<&'static FileField> {
    FILE_FIELDS.iter().filter(|f| f.main && f.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))).collect()
}

/// `kind`'s fields other than its main one that list `ext`: where a file joins a kind's main file.
pub fn joining_fields(kind: &str, ext: &str) -> Vec<&'static FileField> {
    FILE_FIELDS
        .iter()
        .filter(|f| f.kind == kind && !f.main && f.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Contribution;

    #[test]
    fn every_kind_is_a_kind_and_no_field_is_listed_twice() {
        for (i, f) in FILE_FIELDS.iter().enumerate() {
            assert!(Contribution::ALL_KINDS.contains(&f.kind), "{} is not a kind", f.kind);
            assert!(FILE_FIELDS[..i].iter().all(|g| (g.kind, g.field) != (f.kind, f.field)), "{}.{} twice", f.kind, f.field);
        }
    }

    #[test]
    fn a_png_makes_three_kinds_and_a_trnm_joins_an_animation() {
        let kinds: Vec<&str> = main_fields_for("PNG").iter().map(|f| f.kind).collect();
        assert_eq!(kinds, ["add_texture", "replace_texture", "add_fx_sprite"]);
        assert!(main_fields_for("trnm").is_empty());
        assert_eq!(joining_fields("add_animation", "trnm").iter().map(|f| f.field).collect::<Vec<_>>(), ["trnm"]);
        assert_eq!(extensions("add_model", "model"), Some(&["glb", "gltf"][..]), "no reader takes .obj");
        assert!(takes(field("place_file", "file").unwrap(), "anything"));
    }
}
